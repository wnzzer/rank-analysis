//! # 对局特征提取（TS `tagSuggest/featureExtract.ts` 逐行移植）
//!
//! 输入是「前端看到的战绩 JSON」（`get_match_history_by_puuid` 序列化后的形状），按 TS `RawGame`
//! 宽松反序列化，所有字段可缺省。生产中 `teamPosition` / `timeline` / `visionScore` 不存在、
//! `participants` 通常只有本人——TS 既有缺陷，原样迁移（计划决定 14）。

use std::collections::HashMap;

use serde::Deserialize;

use super::jsjson::JsJson;
use crate::ai_search::prompt::ModeEntry;
use crate::ai_search::schema::exact_i64;
use crate::match_analysis::js::js_round;
use crate::match_analysis::position::{infer_team_position, PositionInferInput, TeamPosition};

/// TS `RawParticipantStats`
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RawStats {
    pub win: Option<bool>,
    pub kills: Option<f64>,
    pub deaths: Option<f64>,
    pub assists: Option<f64>,
    pub total_damage_dealt_to_champions: Option<f64>,
    pub total_damage_taken: Option<f64>,
    pub gold_earned: Option<f64>,
    pub total_minions_killed: Option<f64>,
    pub neutral_minions_killed: Option<f64>,
    pub vision_score: Option<f64>,
    pub double_kills: Option<f64>,
    pub triple_kills: Option<f64>,
    pub quadra_kills: Option<f64>,
    pub penta_kills: Option<f64>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct RawTimeline {
    pub lane: Option<String>,
}

/// TS `RawParticipant`
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RawParticipant {
    pub champion_id: Option<f64>,
    pub team_id: Option<f64>,
    pub team_position: Option<String>,
    pub spell1_id: Option<f64>,
    pub spell2_id: Option<f64>,
    pub stats: Option<RawStats>,
    pub timeline: Option<RawTimeline>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct RawPlayer {
    pub puuid: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct RawIdentity {
    pub player: Option<RawPlayer>,
}

/// TS `RawGame`
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RawGame {
    pub queue_id: f64,
    /// 秒
    pub game_duration: f64,
    pub participants: Vec<RawParticipant>,
    pub participant_identities: Vec<RawIdentity>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Kda {
    pub k: f64,
    pub d: f64,
    pub a: f64,
    pub ratio: f64,
}

/// 一局的特征（TS `GameFeature`；数值都是 JS number）
#[derive(Debug, Clone, PartialEq)]
pub struct GameFeature {
    pub win: bool,
    pub champion_id: f64,
    pub queue_id: f64,
    pub queue_name: String,
    pub duration_min: f64,
    pub kda: Kda,
    pub damage: f64,
    pub gold: f64,
    pub cs: f64,
    pub kill_participation: f64,
    pub damage_share: f64,
    pub damage_taken_share: f64,
    pub ward_score: f64,
    pub multi_kills_max: u8,
    pub dpm: f64,
    pub gpm: f64,
    pub csm: f64,
    pub lane: String,
    pub team_position: &'static str,
}

impl GameFeature {
    /// 序列化成 TS 对象字面量的键序（阶段 1 提示词 `JSON.stringify(wins)` 用）
    pub fn to_js(&self) -> JsJson {
        use JsJson::{Bool, Num, Str};
        JsJson::obj(vec![
            ("win", Bool(self.win)),
            ("championId", Num(self.champion_id)),
            ("queueId", Num(self.queue_id)),
            ("queueName", Str(self.queue_name.clone())),
            ("durationMin", Num(self.duration_min)),
            (
                "kda",
                JsJson::obj(vec![
                    ("k", Num(self.kda.k)),
                    ("d", Num(self.kda.d)),
                    ("a", Num(self.kda.a)),
                    ("ratio", Num(self.kda.ratio)),
                ]),
            ),
            ("damage", Num(self.damage)),
            ("gold", Num(self.gold)),
            ("cs", Num(self.cs)),
            ("killParticipation", Num(self.kill_participation)),
            ("damageShare", Num(self.damage_share)),
            ("damageTakenShare", Num(self.damage_taken_share)),
            ("wardScore", Num(self.ward_score)),
            ("multiKillsMax", Num(f64::from(self.multi_kills_max))),
            ("dpm", Num(self.dpm)),
            ("gpm", Num(self.gpm)),
            ("csm", Num(self.csm)),
            ("lane", Str(self.lane.clone())),
            ("teamPosition", Str(self.team_position.to_string())),
        ])
    }
}

/// `get_game_modes` → 队列名表（TS `getQueueNameMap`：跳过 0 与空名，后者覆盖前者）
pub fn queue_name_map(modes: &[ModeEntry]) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    for m in modes {
        if m.value != 0 && !m.label.is_empty() {
            map.insert(m.value, m.label.clone());
        }
    }
    map
}

/// TS `queueIdToName`
pub fn queue_id_to_name(id: f64, names: &HashMap<i64, String>) -> String {
    let int = exact_i64(id);
    if let Some(name) = int.and_then(|i| names.get(&i)) {
        return name.clone();
    }
    match int {
        Some(420 | 440) => "排位模式".to_string(),
        Some(430 | 480 | 490) => "匹配模式".to_string(),
        _ => "娱乐模式".to_string(),
    }
}

/// 2 位小数的每分钟值（TS `safePerMinute`）
fn safe_per_minute(value: f64, duration_sec: f64) -> f64 {
    if duration_sec <= 0.0 {
        return 0.0;
    }
    js_round((value / (duration_sec / 60.0)) * 100.0) / 100.0
}

/// JS 里非整数的 id 永远不在整数集合里：映射成不可能命中的值
fn js_int(x: f64) -> i64 {
    exact_i64(x).unwrap_or(i64::MIN)
}

fn position_str(p: TeamPosition) -> &'static str {
    match p {
        TeamPosition::Top => "TOP",
        TeamPosition::Jungle => "JUNGLE",
        TeamPosition::Middle => "MIDDLE",
        TeamPosition::Bottom => "BOTTOM",
        TeamPosition::Utility => "UTILITY",
        TeamPosition::Unknown => "UNKNOWN",
    }
}

/// 一局 → 特征（TS `gameToFeature`）；本人不在这局为 `None`
pub fn game_to_feature(
    game: &RawGame,
    my_puuid: &str,
    names: &HashMap<i64, String>,
) -> Option<GameFeature> {
    let idx = game
        .participant_identities
        .iter()
        .position(|i| i.player.as_ref().and_then(|p| p.puuid.as_deref()) == Some(my_puuid))?;
    let me = game.participants.get(idx)?;
    let empty = RawStats::default();
    let s = me.stats.as_ref().unwrap_or(&empty);
    let n = |x: Option<f64>| x.unwrap_or(0.0);

    let (k, d, a) = (n(s.kills), n(s.deaths), n(s.assists));
    let d_for_ratio = if d == 0.0 { 1.0 } else { d };
    let cs = n(s.total_minions_killed) + n(s.neutral_minions_killed);
    let damage = n(s.total_damage_dealt_to_champions);
    let gold = n(s.gold_earned);
    let taken = n(s.total_damage_taken);

    let my_team = me.team_id.unwrap_or(100.0);
    let (mut team_kills, mut team_damage, mut team_taken) = (0.0, 0.0, 0.0);
    for p in &game.participants {
        if p.team_id.unwrap_or(100.0) == my_team {
            let ps = p.stats.as_ref().unwrap_or(&empty);
            team_kills += n(ps.kills);
            team_damage += n(ps.total_damage_dealt_to_champions);
            team_taken += n(ps.total_damage_taken);
        }
    }
    // 参团率夹到 [0,1]（低击杀局助攻会重复计数）
    let kp_raw = if team_kills == 0.0 {
        0.0
    } else {
        (k + a) / team_kills
    };
    let kill_participation = kp_raw.clamp(0.0, 1.0);
    let damage_share = if team_damage == 0.0 {
        0.0
    } else {
        damage / team_damage
    };
    let damage_taken_share = if team_taken == 0.0 {
        0.0
    } else {
        taken / team_taken
    };

    let champion_id = n(me.champion_id);
    let spells = [js_int(n(me.spell1_id)), js_int(n(me.spell2_id))];
    let team_position = infer_team_position(&PositionInferInput {
        team_position: me.team_position.as_deref().unwrap_or(""),
        spell_ids: &spells,
        champion_id: js_int(champion_id),
    });
    let multi_kills_max = if n(s.penta_kills) > 0.0 {
        5
    } else if n(s.quadra_kills) > 0.0 {
        4
    } else if n(s.triple_kills) > 0.0 {
        3
    } else if n(s.double_kills) > 0.0 {
        2
    } else {
        0
    };

    Some(GameFeature {
        win: s.win.unwrap_or(false),
        champion_id,
        queue_id: game.queue_id,
        queue_name: queue_id_to_name(game.queue_id, names),
        duration_min: js_round(game.game_duration / 60.0),
        kda: Kda {
            k,
            d,
            a,
            ratio: (k + a) / d_for_ratio,
        },
        damage,
        gold,
        cs,
        kill_participation: js_round(kill_participation * 10.0) / 10.0,
        damage_share: js_round(damage_share * 100.0) / 100.0,
        damage_taken_share: js_round(damage_taken_share * 100.0) / 100.0,
        ward_score: n(s.vision_score),
        multi_kills_max,
        dpm: safe_per_minute(damage, game.game_duration),
        gpm: safe_per_minute(gold, game.game_duration),
        csm: safe_per_minute(cs, game.game_duration),
        lane: me
            .timeline
            .as_ref()
            .and_then(|t| t.lane.clone())
            .unwrap_or_default(),
        team_position: position_str(team_position),
    })
}

/// 按胜负拆分（TS `splitWinsLosses`，保持原序）
pub fn split_wins_losses(features: &[GameFeature]) -> (Vec<GameFeature>, Vec<GameFeature>) {
    features.iter().cloned().partition(|f| f.win)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// TS featureExtract.spec 的 `rawGame()` 夹具；`edit` 在默认值上改字段
    fn raw_game(edit: impl FnOnce(&mut Value)) -> RawGame {
        let mut g = json!({
            "gameId": 1, "queueId": 420, "gameDuration": 1800,
            "participants": [
                { "championId": 64, "teamId": 100, "teamPosition": "JUNGLE", "spell1Id": 4, "spell2Id": 11,
                  "stats": { "win": true, "kills": 10, "deaths": 5, "assists": 15,
                    "totalDamageDealtToChampions": 30000, "goldEarned": 15000, "totalMinionsKilled": 150,
                    "neutralMinionsKilled": 50, "totalDamageTaken": 20000, "visionScore": 24,
                    "doubleKills": 1, "tripleKills": 0, "quadraKills": 0, "pentaKills": 0 } },
                { "championId": 86, "teamId": 100, "teamPosition": "TOP", "spell1Id": 4, "spell2Id": 12,
                  "stats": { "win": true, "kills": 5, "deaths": 3, "assists": 10,
                    "totalDamageDealtToChampions": 20000, "goldEarned": 12000, "totalMinionsKilled": 200,
                    "neutralMinionsKilled": 0, "totalDamageTaken": 30000, "visionScore": 18,
                    "doubleKills": 0, "tripleKills": 0, "quadraKills": 0, "pentaKills": 0 } }
            ],
            "participantIdentities": [ { "player": { "puuid": "me" } }, { "player": { "puuid": "mate1" } } ]
        });
        edit(&mut g);
        serde_json::from_value(g).unwrap()
    }

    fn feat(g: &RawGame) -> GameFeature {
        game_to_feature(g, "me", &HashMap::new()).unwrap()
    }

    fn me_stat(key: &str, v: Value) -> impl FnOnce(&mut Value) + '_ {
        move |g: &mut Value| g["participants"][0]["stats"][key] = v
    }

    // ---- basic ----

    #[test]
    fn returns_existing_fields() {
        let f = feat(&raw_game(|_| {}));
        assert!(f.win);
        assert_eq!(
            (f.champion_id, f.queue_id, f.duration_min),
            (64.0, 420.0, 30.0)
        );
        assert_eq!(
            f.kda,
            Kda {
                k: 10.0,
                d: 5.0,
                a: 15.0,
                ratio: 5.0
            }
        );
        assert_eq!((f.damage, f.gold), (30000.0, 15000.0));
    }

    #[test]
    fn none_when_puuid_not_in_game() {
        assert!(game_to_feature(&raw_game(|_| {}), "ghost", &HashMap::new()).is_none());
    }

    // ---- aggregate ----

    #[test]
    fn cs_sums_minions_and_monsters() {
        assert_eq!(feat(&raw_game(|_| {})).cs, 200.0);
    }

    #[test]
    fn kill_participation_is_capped() {
        // team kills 15；我 k+a = 25 → 1.67 → 夹到 1
        assert_eq!(feat(&raw_game(|_| {})).kill_participation, 1.0);
    }

    #[test]
    fn damage_share_over_team() {
        assert_eq!(feat(&raw_game(|_| {})).damage_share, 0.6);
    }

    #[test]
    fn damage_taken_share_over_team() {
        assert_eq!(feat(&raw_game(|_| {})).damage_taken_share, 0.4);
    }

    #[test]
    fn ward_score_reads_vision_score() {
        assert_eq!(feat(&raw_game(|_| {})).ward_score, 24.0);
    }

    #[test]
    fn multi_kills_max_takes_highest() {
        assert_eq!(
            feat(&raw_game(me_stat("doubleKills", json!(1)))).multi_kills_max,
            2
        );
        assert_eq!(
            feat(&raw_game(me_stat("tripleKills", json!(1)))).multi_kills_max,
            3
        );
        assert_eq!(
            feat(&raw_game(me_stat("quadraKills", json!(1)))).multi_kills_max,
            4
        );
        assert_eq!(
            feat(&raw_game(me_stat("pentaKills", json!(1)))).multi_kills_max,
            5
        );
        assert_eq!(
            feat(&raw_game(me_stat("doubleKills", json!(0)))).multi_kills_max,
            0
        );
    }

    // ---- per-minute ----

    #[test]
    fn dpm_is_damage_per_minute() {
        assert_eq!(feat(&raw_game(|_| {})).dpm, 1000.0);
    }

    #[test]
    fn gpm_is_gold_per_minute() {
        assert_eq!(feat(&raw_game(|_| {})).gpm, 500.0);
    }

    #[test]
    fn csm_rounds_to_two_decimals() {
        assert_eq!(feat(&raw_game(|_| {})).csm, 6.67);
    }

    #[test]
    fn zero_duration_gives_zero_per_minute() {
        let f = feat(&raw_game(|g| g["gameDuration"] = json!(0)));
        assert_eq!((f.dpm, f.gpm, f.csm), (0.0, 0.0, 0.0));
    }

    // ---- position ----

    #[test]
    fn passes_through_real_team_position() {
        let f = feat(&raw_game(|g| {
            g["participants"][0]["teamPosition"] = json!("MIDDLE")
        }));
        assert_eq!(f.team_position, "MIDDLE");
    }

    #[test]
    fn none_position_falls_back_to_smite_jungle() {
        let f = feat(&raw_game(|g| {
            g["participants"][0]["teamPosition"] = json!("NONE")
        }));
        assert_eq!(f.team_position, "JUNGLE");
    }

    #[test]
    fn empty_position_and_unknown_champion_is_unknown() {
        let f = feat(&raw_game(|g| {
            g["participants"][0]["teamPosition"] = json!("");
            g["participants"][0]["spell2Id"] = json!(14);
            g["participants"][0]["championId"] = json!(9_999_999);
        }));
        assert_eq!(f.team_position, "UNKNOWN");
    }

    #[test]
    fn lane_defaults_to_empty() {
        assert_eq!(feat(&raw_game(|_| {})).lane, "");
        let f = feat(&raw_game(|g| {
            g["participants"][0]["timeline"] = json!({ "lane": "MIDDLE" })
        }));
        assert_eq!(f.lane, "MIDDLE");
    }

    // ---- 口径补充 ----

    #[test]
    fn to_js_matches_ts_json_stringify() {
        let s = feat(&raw_game(|_| {})).to_js().stringify();
        assert_eq!(
            s,
            r#"{"win":true,"championId":64,"queueId":420,"queueName":"排位模式","durationMin":30,"kda":{"k":10,"d":5,"a":15,"ratio":5},"damage":30000,"gold":15000,"cs":200,"killParticipation":1,"damageShare":0.6,"damageTakenShare":0.4,"wardScore":24,"multiKillsMax":2,"dpm":1000,"gpm":500,"csm":6.67,"lane":"","teamPosition":"JUNGLE"}"#
        );
    }

    #[test]
    fn queue_names_prefer_modes_then_fallbacks() {
        let names = queue_name_map(&[
            ModeEntry {
                label: "全部".into(),
                value: 0,
            },
            ModeEntry {
                label: "单双排位".into(),
                value: 420,
            },
            ModeEntry {
                label: "".into(),
                value: 450,
            },
        ]);
        assert_eq!(queue_id_to_name(420.0, &names), "单双排位");
        assert_eq!(queue_id_to_name(440.0, &names), "排位模式");
        assert_eq!(queue_id_to_name(490.0, &names), "匹配模式");
        assert_eq!(queue_id_to_name(450.0, &names), "娱乐模式");
        assert_eq!(queue_id_to_name(420.5, &names), "娱乐模式");
    }

    #[test]
    fn split_keeps_order() {
        let w = feat(&raw_game(|_| {}));
        let l = feat(&raw_game(me_stat("win", json!(false))));
        let (wins, losses) = split_wins_losses(&[w.clone(), l.clone(), w.clone()]);
        assert_eq!((wins.len(), losses.len()), (2, 1));
        assert!(!losses[0].win);
    }

    #[test]
    fn production_shape_without_optional_fields() {
        // 生产 JSON：没有 teamPosition / timeline / visionScore，participants 只有本人
        let g: RawGame = serde_json::from_value(json!({
            "queueId": 450, "gameDuration": 600, "gameMode": "ARAM",
            "participants": [{ "participantId": 1, "teamId": 100, "championId": 51, "spell1Id": 4, "spell2Id": 7,
                "stats": { "win": false, "kills": 2, "deaths": 0, "assists": 3,
                  "totalDamageDealtToChampions": 9000, "goldEarned": 4000, "totalMinionsKilled": 20,
                  "totalDamageTaken": 7000, "damageDealtToObjectives": null } }],
            "participantIdentities": [{ "player": { "puuid": "me", "gameName": "x" } }]
        }))
        .unwrap();
        let f = feat(&g);
        assert_eq!(
            (f.lane.as_str(), f.ward_score, f.team_position),
            ("", 0.0, "BOTTOM")
        );
        assert_eq!(
            (f.kill_participation, f.damage_share, f.damage_taken_share),
            (1.0, 1.0, 1.0)
        );
        assert_eq!(f.kda.ratio, 5.0);
    }
}
