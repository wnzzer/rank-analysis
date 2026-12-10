//! # 近期画像与使用者备注
//!
//! - 画像聚合：TS `shared/recentProfile.ts` 的 `buildRecentProfile`
//! - 画像请求：composable `useMatchAIAnalysis#ensureProfiles` 与 `recentProfile.batch#rawMatchToRecentGame`，
//!   在 JSON 层逐行复刻（含 JS 严格相等语义）。现有数据下请求恒为空，属 TS 既有缺陷，见计划决定 9
//! - 备注速览：TS `shared/noteBrief.ts` + `injectNoteBriefs`

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::attribution::position_str;
use crate::match_analysis::input::NameTable;
use crate::match_analysis::js::js_trim;
use crate::match_analysis::position::TeamPosition;

/// 近期位置分布的一项
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PositionShare {
    pub pos: TeamPosition,
    pub ratio: f64,
    pub games: i64,
}

/// 近期英雄分布的一项
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChampionShare {
    pub champion_id: i64,
    pub name: String,
    pub games: i64,
    pub win_rate: f64,
    pub avg_kda: f64,
}

/// 本局英雄的近期熟练度
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Mastery {
    pub games_in_recent: i64,
    pub win_rate: f64,
    pub avg_kda: f64,
    pub is_onetrick: bool,
    pub is_first_time_in_recent: bool,
}

/// 连胜 / 连败（`kind` 为 `win` / `loss`）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Streak {
    pub kind: String,
    pub count: i64,
}

/// 近期画像（TS `RecentPlayerProfile`）
///
/// - `main_position`: 占比 ≥ 0.4 的位置（`TOP` …），否则 `UNCLEAR`
/// - `off_role_severity`: `none` / `mild` / `severe`
/// - `note`: 使用者备注速览（`[色档] 文本`），开关关闭或无备注时没有
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecentProfile {
    pub position_distribution: Vec<PositionShare>,
    pub main_position: String,
    pub current_lane_played_ratio: f64,
    pub champion_distribution: Vec<ChampionShare>,
    pub current_champion_mastery: Option<Mastery>,
    pub recent_win_rate: f64,
    pub recent_kda: f64,
    pub streak: Option<Streak>,
    pub is_off_role: bool,
    pub off_role_severity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 一场近期对局的最小信息（TS `RecentGameRaw`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentGameRaw {
    pub team_position: String,
    pub champion_id: i64,
    pub win: bool,
    pub kills: i64,
    pub deaths: i64,
    pub assists: i64,
}

/// 单局 KDA：死亡为 0 按 1
fn game_kda(g: &RecentGameRaw) -> f64 {
    (g.kills + g.assists) as f64 / if g.deaths == 0 { 1.0 } else { g.deaths as f64 }
}

/// 单玩家近期对局聚合（TS `buildRecentProfile`）
///
/// # 参数
/// - `current_position`: 本局位置原值（`TOP` … / `UNKNOWN` / 其他任意串，只和分布里的位置名比较）
/// - `current_champion_id`: 本局英雄；`None` 永远匹配不上（TS `undefined`）
pub fn build_recent_profile(
    current_position: &str,
    current_champion_id: Option<i64>,
    games: &[RecentGameRaw],
    names: &NameTable,
) -> RecentProfile {
    let total = games.len();
    // 位置分布：插入序，按占比降序稳定排序
    let mut pos_count: Vec<(TeamPosition, i64)> = Vec::new();
    for g in games {
        let pos = TeamPosition::parse_lane(&g.team_position).unwrap_or(TeamPosition::Unknown);
        match pos_count.iter_mut().find(|(p, _)| *p == pos) {
            Some((_, n)) => *n += 1,
            None => pos_count.push((pos, 1)),
        }
    }
    let mut position_distribution: Vec<PositionShare> = pos_count
        .into_iter()
        .map(|(pos, n)| PositionShare {
            pos,
            ratio: if total > 0 {
                n as f64 / total as f64
            } else {
                0.0
            },
            games: n,
        })
        .collect();
    position_distribution
        .sort_by(|a, b| crate::match_analysis::js::js_sort_order(b.ratio - a.ratio));
    let main_position = match position_distribution.first() {
        Some(p) if p.ratio >= 0.4 => position_str(p.pos).to_string(),
        _ => "UNCLEAR".to_string(),
    };
    let current_lane_played_ratio = position_distribution
        .iter()
        .find(|p| position_str(p.pos) == current_position)
        .map_or(0.0, |p| p.ratio);
    // 空对局视为"无判定依据"，不算 off-role
    let is_off_role = total > 0 && current_lane_played_ratio < 0.2;
    let off_role_severity = if total == 0 {
        "none"
    } else if current_lane_played_ratio < 0.2 {
        "severe"
    } else if current_lane_played_ratio < 0.4 {
        "mild"
    } else {
        "none"
    }
    .to_string();

    // 英雄分布：插入序，按场次降序稳定排序，取前 5
    let mut champs: Vec<(i64, i64, i64, f64)> = Vec::new(); // (id, games, wins, kdaSum)
    for g in games {
        let i = match champs.iter().position(|c| c.0 == g.champion_id) {
            Some(i) => i,
            None => {
                champs.push((g.champion_id, 0, 0, 0.0));
                champs.len() - 1
            }
        };
        let c = &mut champs[i];
        c.1 += 1;
        if g.win {
            c.2 += 1;
        }
        c.3 += game_kda(g);
    }
    let mut champion_distribution: Vec<ChampionShare> = champs
        .iter()
        .map(|c| ChampionShare {
            champion_id: c.0,
            name: names.champion_name(c.0),
            games: c.1,
            win_rate: c.2 as f64 / c.1 as f64,
            avg_kda: c.3 / c.1 as f64,
        })
        .collect();
    champion_distribution.sort_by_key(|b| std::cmp::Reverse(b.games));
    champion_distribution.truncate(5);

    let current = current_champion_id.and_then(|id| champs.iter().find(|c| c.0 == id));
    let current_champion_mastery = if total == 0 {
        None
    } else {
        Some(match current {
            Some(c) => Mastery {
                games_in_recent: c.1,
                win_rate: c.2 as f64 / c.1 as f64,
                avg_kda: c.3 / c.1 as f64,
                is_onetrick: c.1 as f64 / total as f64 > 0.5,
                is_first_time_in_recent: false,
            },
            None => Mastery {
                games_in_recent: 0,
                win_rate: 0.0,
                avg_kda: 0.0,
                is_onetrick: false,
                is_first_time_in_recent: true,
            },
        })
    };

    let wins = games.iter().filter(|g| g.win).count();
    let recent_win_rate = if total > 0 {
        wins as f64 / total as f64
    } else {
        0.0
    };
    let kda_sum = games.iter().fold(0.0, |acc, g| acc + game_kda(g));
    let recent_kda = if total > 0 {
        kda_sum / total as f64
    } else {
        0.0
    };
    let streak = games.first().map(|first| Streak {
        kind: if first.win { "win" } else { "loss" }.to_string(),
        count: games.iter().take_while(|g| g.win == first.win).count() as i64,
    });

    RecentProfile {
        position_distribution,
        main_position,
        current_lane_played_ratio,
        champion_distribution,
        current_champion_mastery,
        recent_win_rate,
        recent_kda,
        streak,
        is_off_role,
        off_role_severity,
        note: None,
    }
}

/// 一名玩家的画像请求（TS `ProfileRequest`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRequest {
    pub puuid: String,
    pub team_position: String,
    pub champion_id: Option<i64>,
}

/// JS `a === b`（两边都缺失视为相等，即 `undefined === undefined`）
fn js_strict_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x == y,
        (Some(Value::Null), Some(Value::Null)) => true,
        _ => false,
    }
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// composable `ensureProfiles` 的请求构造：顶层 `participantIdentities` × 顶层 `participants`
pub fn profile_requests(game: &Value) -> Vec<ProfileRequest> {
    let participants = arr(game, "participants");
    arr(game, "participantIdentities")
        .iter()
        .filter_map(|idn| {
            let pid = idn.get("participantId");
            let p = participants
                .iter()
                .find(|pp| js_strict_eq(pp.get("participantId"), pid))?;
            let puuid = idn
                .get("player")?
                .get("puuid")?
                .as_str()
                .filter(|s| !s.is_empty())?;
            let team_position = p
                .get("teamPosition")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("UNKNOWN");
            Some(ProfileRequest {
                puuid: puuid.to_string(),
                team_position: team_position.to_string(),
                champion_id: p.get("championId").and_then(Value::as_i64),
            })
        })
        .collect()
}

/// 战绩列表里的一局 → 该玩家的近期对局（TS `rawMatchToRecentGame`）
pub fn raw_match_to_recent_game(m: &Value, puuid: &str) -> Option<RecentGameRaw> {
    let identity = arr(m, "participantIdentities").iter().find(|i| {
        i.get("player")
            .and_then(|p| p.get("puuid"))
            .and_then(Value::as_str)
            == Some(puuid)
    })?;
    let participant = arr(m, "participants")
        .iter()
        .find(|p| js_strict_eq(p.get("participantId"), identity.get("participantId")))?;
    let stats = participant.get("stats");
    let int = |k: &str| {
        stats
            .and_then(|s| s.get(k))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    Some(RecentGameRaw {
        team_position: participant
            .get("teamPosition")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        champion_id: participant
            .get("championId")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        win: stats
            .and_then(|s| s.get("win"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        kills: int("kills"),
        deaths: int("deaths"),
        assists: int("assists"),
    })
}

/// 画像缓存有效期（同 TS `CACHE_TTL_MS`）
pub const PROFILE_TTL: Duration = Duration::from_secs(10 * 60);

/// puuid → 画像的 TTL 缓存（只缓存非空画像，同 TS）
#[derive(Default)]
pub struct ProfileCache {
    map: Mutex<HashMap<String, (RecentProfile, Instant)>>,
}

impl ProfileCache {
    /// 未过期则命中
    pub fn get(&self, puuid: &str, now: Instant) -> Option<RecentProfile> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.get(puuid)
            .filter(|(_, t)| now.duration_since(*t) < PROFILE_TTL)
            .map(|(p, _)| p.clone())
    }

    /// 写入（覆盖）
    pub fn put(&self, puuid: &str, profile: RecentProfile, now: Instant) {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(puuid.to_string(), (profile, now));
    }
}

/// 备注注入 prompt 时的最大长度（UTF-16 码元）
const MAX_NOTE_UNITS: usize = 50;

/// 备注色档 → 中文（TS `NOTE_LABELS`，未知值按「一般」）
fn note_label_text(label: &str) -> &'static str {
    match label {
        "friendly" => "友好",
        "careful" => "小心",
        "blacklist" => "拉黑",
        _ => "一般",
    }
}

/// JS `s.slice(0, n)`（按 UTF-16 码元；切在代理对中间时整个字符不要，见决定 12）
fn slice_units(s: &str, n: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        used += c.len_utf16();
        if used > n {
            return &s[..i];
        }
    }
    s
}

/// 一条备注 → `[色档] 文本` / `[色档]`；墓碑为 `None`（TS `buildNoteBrief`）
pub fn note_brief(note: &Value) -> Option<String> {
    if note.get("deleted").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let label = format!(
        "[{}]",
        note_label_text(note.get("label").and_then(Value::as_str).unwrap_or(""))
    );
    let text = slice_units(
        js_trim(note.get("note").and_then(Value::as_str).unwrap_or("")),
        MAX_NOTE_UNITS,
    );
    Some(if text.is_empty() {
        label
    } else {
        format!("{label} {text}")
    })
}

/// 配置 `playerNotes`（puuid → 备注）→ puuid → 速览
pub fn note_briefs(notes: &Value) -> HashMap<String, String> {
    notes
        .as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| note_brief(v).map(|b| (k.clone(), b)))
                .collect()
        })
        .unwrap_or_default()
}

/// 按隐私开关注入备注（TS `injectNoteBriefs`）：`briefs` 为 `None` 表示开关关闭，原样返回；
/// 只给非空画像注入，无备注不加字段
pub fn inject_note_briefs(
    profiles: HashMap<String, Option<RecentProfile>>,
    briefs: Option<&HashMap<String, String>>,
) -> HashMap<String, Option<RecentProfile>> {
    let Some(briefs) = briefs else {
        return profiles;
    };
    profiles
        .into_iter()
        .map(|(puuid, p)| {
            let p = p.map(|mut p| {
                if let Some(b) = briefs.get(&puuid) {
                    p.note = Some(b.clone());
                }
                p
            });
            (puuid, p)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn g(pos: &str, champ: i64, win: bool) -> RecentGameRaw {
        RecentGameRaw {
            team_position: pos.into(),
            champion_id: champ,
            win,
            kills: 5,
            deaths: 3,
            assists: 7,
        }
    }

    fn rep(n: usize, game: RecentGameRaw) -> Vec<RecentGameRaw> {
        vec![game; n]
    }

    fn build(pos: &str, champ: i64, games: Vec<RecentGameRaw>) -> RecentProfile {
        build_recent_profile(pos, Some(champ), &games, &NameTable::default())
    }

    // ── recentProfile.spec.ts ──

    #[test]
    fn main_position_needs_40_percent() {
        let p = build(
            "JUNGLE",
            64,
            [rep(14, g("JUNGLE", 64, true)), rep(6, g("TOP", 86, false))].concat(),
        );
        assert_eq!(p.main_position, "JUNGLE");
        let p = build(
            "JUNGLE",
            64,
            [
                rep(6, g("JUNGLE", 64, true)),
                rep(6, g("TOP", 86, false)),
                rep(6, g("MIDDLE", 1, true)),
            ]
            .concat(),
        );
        assert_eq!(p.main_position, "UNCLEAR");
    }

    #[test]
    fn position_distribution_sorted_by_ratio_desc() {
        let p = build(
            "JUNGLE",
            64,
            [
                rep(10, g("JUNGLE", 64, true)),
                rep(7, g("TOP", 86, false)),
                rep(3, g("MIDDLE", 1, true)),
            ]
            .concat(),
        );
        let order: Vec<TeamPosition> = p.position_distribution.iter().map(|x| x.pos).collect();
        assert_eq!(
            order,
            [
                TeamPosition::Jungle,
                TeamPosition::Top,
                TeamPosition::Middle
            ]
        );
    }

    #[test]
    fn off_role_severity_by_current_lane_ratio() {
        let p = build(
            "JUNGLE",
            64,
            [rep(14, g("JUNGLE", 64, true)), rep(6, g("TOP", 86, false))].concat(),
        );
        assert_eq!(
            (p.is_off_role, p.off_role_severity.as_str()),
            (false, "none")
        );
        let p = build(
            "TOP",
            86,
            [rep(2, g("TOP", 86, true)), rep(18, g("JUNGLE", 64, true))].concat(),
        );
        assert_eq!(
            (p.is_off_role, p.off_role_severity.as_str()),
            (true, "severe")
        );
        let p = build(
            "TOP",
            86,
            [rep(6, g("TOP", 86, true)), rep(14, g("JUNGLE", 64, true))].concat(),
        );
        assert_eq!(
            (p.is_off_role, p.off_role_severity.as_str()),
            (false, "mild")
        );
    }

    #[test]
    fn champion_mastery_onetrick_and_first_time() {
        let p = build(
            "JUNGLE",
            64,
            [
                rep(12, g("JUNGLE", 64, true)),
                rep(8, g("JUNGLE", 1, false)),
            ]
            .concat(),
        );
        let m = p.current_champion_mastery.unwrap();
        assert_eq!((m.games_in_recent, m.is_onetrick), (12, true));
        let p = build("MIDDLE", 9999, rep(20, g("JUNGLE", 1, true)));
        let m = p.current_champion_mastery.unwrap();
        assert_eq!((m.games_in_recent, m.is_first_time_in_recent), (0, true));
    }

    #[test]
    fn streak_counts_leading_run() {
        let games = [rep(4, g("JUNGLE", 1, false)), rep(1, g("JUNGLE", 1, true))].concat();
        assert_eq!(
            build("MIDDLE", 1, games).streak,
            Some(Streak {
                kind: "loss".into(),
                count: 4
            })
        );
        let games = vec![g("JUNGLE", 1, true), g("JUNGLE", 1, false)];
        assert_eq!(
            build("MIDDLE", 1, games).streak,
            Some(Streak {
                kind: "win".into(),
                count: 1
            })
        );
    }

    #[test]
    fn recent_rates_and_empty_history() {
        let p = build(
            "MIDDLE",
            1,
            [rep(6, g("JUNGLE", 1, true)), rep(4, g("JUNGLE", 1, false))].concat(),
        );
        assert!((p.recent_win_rate - 0.6).abs() < 0.005);
        let p = build("MIDDLE", 1, vec![]);
        assert_eq!((p.recent_win_rate, p.recent_kda), (0.0, 0.0));
        assert_eq!(p.main_position, "UNCLEAR");
        assert!(!p.is_off_role);
        assert!(p.current_champion_mastery.is_none());
        assert!(p.streak.is_none());
    }

    #[test]
    fn serializes_like_ts_profile() {
        let mut p = build("JUNGLE", 64, rep(3, g("JUNGLE", 64, true)));
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["positionDistribution"][0]["pos"], "JUNGLE");
        assert_eq!(v["championDistribution"][0]["name"], "英雄64");
        assert!(v.get("note").is_none());
        p.note = Some("[拉黑] 演员".into());
        let back: RecentProfile =
            serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }

    // ── composable ensureProfiles / recentProfile.batch 的 JSON 层逻辑 ──

    #[test]
    fn production_shaped_game_yields_no_requests() {
        // Rust ParticipantIdentity 只序列化 player（无 participantId）：TS 找不到参与者 → 零请求（决定 9）
        let game = json!({
            "participantIdentities": [{ "player": { "puuid": "p1", "gameName": "A" } }],
            "participants": [{ "participantId": 1, "championId": 10, "stats": {} }]
        });
        assert!(profile_requests(&game).is_empty());
    }

    #[test]
    fn requests_follow_ts_lookup_when_ids_present() {
        let game = json!({
            "participantIdentities": [
                { "participantId": 1, "player": { "puuid": "p1" } },
                { "participantId": 2, "player": { "puuid": "" } },
                { "participantId": 3, "player": { "puuid": "p3" } }
            ],
            "participants": [
                { "participantId": 1, "championId": 10, "teamPosition": "TOP" },
                { "participantId": 2, "championId": 20 },
                { "participantId": 3, "championId": 30, "teamPosition": "" }
            ]
        });
        assert_eq!(
            profile_requests(&game),
            vec![
                ProfileRequest {
                    puuid: "p1".into(),
                    team_position: "TOP".into(),
                    champion_id: Some(10)
                },
                ProfileRequest {
                    puuid: "p3".into(),
                    team_position: "UNKNOWN".into(),
                    champion_id: Some(30)
                },
            ]
        );
        assert!(profile_requests(&json!({})).is_empty());
    }

    #[test]
    fn raw_match_mapping_uses_strict_equality_like_js() {
        let with_ids = json!({
            "participantIdentities": [{ "participantId": 1, "player": { "puuid": "p1" } }],
            "participants": [{ "participantId": 1, "championId": 64, "teamPosition": "JUNGLE", "stats": { "win": true, "kills": 5, "deaths": 3, "assists": 7 } }]
        });
        assert_eq!(
            raw_match_to_recent_game(&with_ids, "p1"),
            Some(g("JUNGLE", 64, true))
        );
        assert_eq!(raw_match_to_recent_game(&with_ids, "other"), None);
        // 生产形状：身份没有 participantId → 参与者对不上（number !== undefined）
        let prod = json!({
            "participantIdentities": [{ "player": { "puuid": "p1" } }],
            "participants": [{ "participantId": 1, "championId": 64, "stats": { "win": true, "kills": 1, "deaths": 1, "assists": 1 } }]
        });
        assert_eq!(raw_match_to_recent_game(&prod, "p1"), None);
        // 两边都缺 participantId：JS undefined === undefined 为真
        let both_missing = json!({
            "participantIdentities": [{ "player": { "puuid": "p1" } }],
            "participants": [{ "championId": 64, "stats": { "win": false, "kills": 0, "deaths": 2, "assists": 1 } }]
        });
        assert_eq!(
            raw_match_to_recent_game(&both_missing, "p1").map(|r| r.team_position),
            Some(String::new())
        );
    }

    #[test]
    fn profile_cache_expires_after_ttl() {
        let cache = ProfileCache::default();
        let t0 = Instant::now();
        let p = build("MIDDLE", 1, vec![]);
        cache.put("p1", p.clone(), t0);
        assert_eq!(cache.get("p1", t0 + Duration::from_secs(9 * 60)), Some(p));
        assert_eq!(cache.get("p1", t0 + Duration::from_secs(11 * 60)), None);
    }

    // ── noteBrief.spec.ts / injectNoteBriefs ──

    #[test]
    fn note_brief_formats_label_and_truncates_to_50_units() {
        assert_eq!(
            note_brief(&json!({ "note": "x".repeat(80), "label": "blacklist" })),
            Some(format!("[拉黑] {}", "x".repeat(50)))
        );
        assert_eq!(
            note_brief(&json!({ "note": "", "label": "friendly" })),
            Some("[友好]".into())
        );
        assert_eq!(
            note_brief(&json!({ "note": "   ", "label": "careful" })),
            Some("[小心]".into())
        );
        assert_eq!(
            note_brief(&json!({ "note": "a", "label": "weird" })),
            Some("[一般] a".into())
        );
        assert_eq!(
            note_brief(&json!({ "note": "a", "label": "normal", "deleted": true })),
            None
        );
        // 第 50 个码元落在代理对中间：整个字符丢掉（决定 12）
        let s = format!("{}😀", "x".repeat(49));
        assert_eq!(
            note_brief(&json!({ "note": s, "label": "normal" })),
            Some(format!("[一般] {}", "x".repeat(49)))
        );
    }

    #[test]
    fn note_briefs_read_config_map() {
        let notes = json!({ "p1": { "note": "演员", "label": "blacklist" }, "p2": { "note": "x", "label": "normal", "deleted": true } });
        let b = note_briefs(&notes);
        assert_eq!(b.get("p1").map(String::as_str), Some("[拉黑] 演员"));
        assert!(!b.contains_key("p2"));
        assert!(note_briefs(&json!(null)).is_empty());
    }

    #[test]
    fn inject_adds_note_only_when_switch_on_and_profile_present() {
        let p = build("MIDDLE", 1, vec![]);
        let clean: HashMap<String, Option<RecentProfile>> = [
            ("p1".to_string(), Some(p.clone())),
            ("p2".to_string(), Some(p.clone())),
            ("p3".to_string(), None),
        ]
        .into_iter()
        .collect();
        let briefs: HashMap<String, String> = [
            ("p1".to_string(), "[拉黑] 演员".to_string()),
            ("p3".to_string(), "[友好]".to_string()),
        ]
        .into_iter()
        .collect();
        let on = inject_note_briefs(clean.clone(), Some(&briefs));
        assert_eq!(
            on["p1"].as_ref().unwrap().note.as_deref(),
            Some("[拉黑] 演员")
        );
        assert!(on["p2"].as_ref().unwrap().note.is_none());
        assert!(on["p3"].is_none());
        let off = inject_note_briefs(clean.clone(), None);
        assert!(off["p1"].as_ref().unwrap().note.is_none());
        assert!(clean["p1"].as_ref().unwrap().note.is_none(), "入参不被修改");
    }
}
