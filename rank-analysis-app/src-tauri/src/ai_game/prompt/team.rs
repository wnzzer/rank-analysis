//! # 局内整队提示词（TS `prompts/team.ts`）与玩家画像（TS `player-insight.ts`）
//!
//! 玩家画像按 TS `JSON.stringify` 的键序手写（决定 8）；数字口径走 `match_analysis::js`。

use std::collections::HashMap;

use super::shared::{
    assigned_position_cn, champion_name, find_counter_hints, hints_text, metric_name_rule,
    patch_notes_block, position_segment, tier_label, win_rate_text, LANE_RULE_IN_GAME,
    PATCH_NOTES_SECTION_HEADER, RULE_NO_FABRICATED_MECHANICS, RULE_NO_ROLE_TAGS, RULE_SIDE_PREFIX,
    RULE_TOP_CHAMPS_NOT_CURRENT,
};
use super::{json_arr, JsObj, OpggMode, PromptData};
use crate::command::session::{SessionData, SessionSummoner, Subteam};
use crate::lcu::api::match_history::Game;
use crate::lcu::api::model::Stats;
use crate::match_analysis::js::{js_round, js_sort_order, js_to_fixed};

/// 常用英雄（TS `extractTopChampions` 的元素）
#[derive(Debug, Clone, PartialEq)]
pub struct TopChampion {
    pub champion: String,
    pub games: u32,
    pub win_rate: f64,
    pub avg_kda: String,
    pub avg_damage: f64,
}

#[derive(Debug, Default)]
struct ChampAgg {
    count: u32,
    wins: u32,
    total_kda: f64,
    total_damage: f64,
}

/// 单局 KDA：`(k + a) / max(d, 1)`
fn game_kda(s: &Stats) -> f64 {
    f64::from(s.kills + s.assists) / f64::from(s.deaths.max(1))
}

/// TS `s || fallback`（空串取兜底）
fn or_fallback(s: &str, fallback: &str) -> String {
    if s.is_empty() {
        fallback.to_string()
    } else {
        s.to_string()
    }
}

/// TS `aggregateChampionStats` 再 `Object.entries`：正整数键升序在前，其余按插入序
fn aggregate_champion_stats(games: &[Game]) -> Vec<(i32, ChampAgg)> {
    let mut order: Vec<i32> = Vec::new();
    let mut stats: HashMap<i32, ChampAgg> = HashMap::new();
    for g in games {
        let Some(p) = g.participants.first() else {
            continue;
        };
        if p.champion_id == 0 {
            continue;
        }
        let s = stats.entry(p.champion_id).or_insert_with(|| {
            order.push(p.champion_id);
            ChampAgg::default()
        });
        s.count += 1;
        if p.stats.win {
            s.wins += 1;
        }
        s.total_kda += game_kda(&p.stats);
        s.total_damage += f64::from(p.stats.total_damage_dealt_to_champions);
    }
    let (mut index_keys, rest): (Vec<i32>, Vec<i32>) = order.into_iter().partition(|id| *id > 0);
    index_keys.sort_unstable();
    index_keys
        .into_iter()
        .chain(rest)
        .map(|id| {
            let s = stats.remove(&id).expect("键来自同一张表");
            (id, s)
        })
        .collect()
}

/// TS `extractTopChampions`：按场次降序（稳定），取前 `limit`
pub fn extract_top_champions(
    games: &[Game],
    names: &HashMap<i64, String>,
    limit: usize,
) -> Vec<TopChampion> {
    let mut stats = aggregate_champion_stats(games);
    stats.sort_by(|a, b| js_sort_order(f64::from(b.1.count) - f64::from(a.1.count)));
    stats
        .into_iter()
        .take(limit)
        .map(|(id, s)| {
            let n = f64::from(s.count);
            TopChampion {
                champion: champion_name(names, i64::from(id)),
                games: s.count,
                win_rate: js_round(f64::from(s.wins) / n * 100.0),
                avg_kda: js_to_fixed(s.total_kda / n, 2),
                avg_damage: js_round(s.total_damage / n),
            }
        })
        .collect()
}

/// TS `extractMainPosition`（用户修订：主位置未知时整体省略）
///
/// Rust `Participant` 不序列化 `timeline` / `selectedPosition`，没有可信分路数据，
/// 因此恒为 `None`：玩家 JSON 不出现 `mainPosition` 键、文案不出现主位置
pub fn extract_main_position(_games: &[Game]) -> Option<&'static str> {
    None
}

/// TS `recentGamePreview`；没有本人 participant 的局跳过（TS 会抛错，决定 6）
fn recent_game_preview(
    g: &Game,
    include_economy: bool,
    names: &HashMap<i64, String>,
) -> Option<String> {
    let p = g.participants.first()?;
    let s = &p.stats;
    let obj = JsObj::open()
        .str("champion", &champion_name(names, i64::from(p.champion_id)))
        .bool("win", s.win)
        .num("kills", f64::from(s.kills))
        .num("deaths", f64::from(s.deaths))
        .num("assists", f64::from(s.assists))
        .str("kda", &js_to_fixed(game_kda(s), 2))
        .str("queue", &g.queue_name);
    let obj = if include_economy {
        obj.num("damage", f64::from(s.total_damage_dealt_to_champions))
            .num("gold", f64::from(s.gold_earned))
    } else {
        obj
    };
    Some(obj.end())
}

/// 玩家画像（TS `extractPlayerInsight` 的返回对象）
///
/// - `detail`: 场均 击杀 / 死亡 / 助攻（`toFixed(1)`），仅我方（`detailed`）有
/// - `user_note`: 备注速览；为 `None` 时 JSON 不含该键
/// - `recent_games`: 近 10 局预览（已序列化的 JSON 片段）
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerInsight {
    pub name: String,
    pub current_champion: String,
    pub tier: String,
    pub level: i32,
    pub wins: i32,
    pub losses: i32,
    pub win_rate: f64,
    pub kda: String,
    pub group_rate: i32,
    pub damage_rate: i32,
    pub detail: Option<[String; 3]>,
    pub top_champions: Vec<TopChampion>,
    /// 主位置；未知为 `None`（整体省略）
    pub main_position: Option<&'static str>,
    pub tags: Vec<(String, String, bool)>,
    pub user_note: Option<String>,
    pub recent_games: Vec<String>,
}

/// TS `extractPlayerInsight`
///
/// # 参数
/// - `detailed`: 我方队伍为 true（多给场均击杀 / 死亡 / 助攻与预览里的伤害 / 金币）
/// - `note_brief`: 备注速览；空串视同没有（TS 真值判断）
pub fn extract_player_insight(
    p: &SessionSummoner,
    detailed: bool,
    note_brief: Option<&str>,
    names: &HashMap<i64, String>,
) -> PlayerInsight {
    let games = &p.match_history.games.games;
    let r = &p.user_tag.recent_data;
    // 用户修订：有场次就按实际胜率算（5 胜 0 负 = 100）
    let win_rate = if r.select_wins + r.select_losses > 0 {
        js_round(f64::from(r.select_wins) / f64::from(r.select_wins + r.select_losses) * 100.0)
    } else {
        0.0
    };
    PlayerInsight {
        name: or_fallback(&p.summoner.game_name, "未知"),
        current_champion: champion_name(names, i64::from(p.champion_id)),
        tier: or_fallback(&p.rank.queue_map.ranked_solo_5x5.tier_cn, "无段位"),
        level: p.summoner.summoner_level,
        wins: r.select_wins,
        losses: r.select_losses,
        win_rate,
        kda: js_to_fixed(r.kda, 2),
        group_rate: r.group_rate,
        damage_rate: r.damage_dealt_to_champions_rate,
        detail: detailed.then(|| {
            [
                js_to_fixed(r.kills, 1),
                js_to_fixed(r.deaths, 1),
                js_to_fixed(r.assists, 1),
            ]
        }),
        top_champions: extract_top_champions(games, names, 5),
        main_position: extract_main_position(games),
        tags: p
            .user_tag
            .tag
            .iter()
            .map(|t| (t.tag_name.clone(), t.tag_desc.clone(), t.good))
            .collect(),
        user_note: note_brief.filter(|s| !s.is_empty()).map(str::to_string),
        recent_games: games
            .iter()
            .take(10)
            .filter_map(|g| recent_game_preview(g, detailed, names))
            .collect(),
    }
}

impl PlayerInsight {
    /// `JSON.stringify({ ...extractPlayerInsight(p), currentLane })` 的单人对象
    pub fn to_json(&self, current_lane: &str) -> String {
        let mut stats = JsObj::open()
            .num("wins", f64::from(self.wins))
            .num("losses", f64::from(self.losses))
            .num("winRate", self.win_rate)
            .str("kda", &self.kda)
            .num("groupRate", f64::from(self.group_rate))
            .num("damageRate", f64::from(self.damage_rate));
        if let Some([k, d, a]) = &self.detail {
            stats = stats.str("kills", k).str("deaths", d).str("assists", a);
        }
        let top = json_arr(self.top_champions.iter().map(|c| {
            JsObj::open()
                .str("champion", &c.champion)
                .num("games", f64::from(c.games))
                .num("winRate", c.win_rate)
                .str("avgKda", &c.avg_kda)
                .num("avgDamage", c.avg_damage)
                .end()
        }));
        let tags = json_arr(self.tags.iter().map(|(name, desc, good)| {
            JsObj::open()
                .str("name", name)
                .str("desc", desc)
                .bool("isGood", *good)
                .end()
        }));
        let mut obj = JsObj::open()
            .str("name", &self.name)
            .str("currentChampion", &self.current_champion)
            .str("tier", &self.tier)
            .num("level", f64::from(self.level))
            .raw("recentStats", &stats.end())
            .raw("topChampions", &top);
        if let Some(pos) = self.main_position {
            obj = obj.str("mainPosition", pos);
        }
        obj = obj.raw("tags", &tags);
        if let Some(note) = &self.user_note {
            obj = obj.str("userNote", note);
        }
        obj.raw(
            "recentGamesPreview",
            &json_arr(self.recent_games.iter().cloned()),
        )
        .str("currentLane", current_lane)
        .end()
    }
}

/// 敌我前缀（CLASSIC 二分；CHERRY 非我方统称敌方）
fn side_of(subteam_id: i32, my: i32) -> &'static str {
    if subteam_id == my {
        "我方"
    } else {
        "敌方"
    }
}

/// 【预组队情报】（TS `buildPreGroupBlock`）
fn pre_group_block(subteams: &[Subteam], my: i32) -> String {
    let mut lines: Vec<String> = Vec::new();
    for st in subteams {
        let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
        for p in &st.players {
            let name = p.pre_group_markers.name.as_str();
            if name.is_empty() {
                continue;
            }
            let member = or_fallback(&p.summoner.game_name, "未知");
            match groups.iter_mut().find(|(g, _)| *g == name) {
                Some((_, list)) => list.push(member),
                None => groups.push((name, vec![member])),
            }
        }
        for (group, members) in groups {
            if members.len() < 2 {
                continue;
            }
            lines.push(format!(
                "- {}：{group}（{}）",
                side_of(st.subteam_id, my),
                members.join("、")
            ));
        }
    }
    if lines.is_empty() {
        "未检测到预组队。".to_string()
    } else {
        lines.join("\n")
    }
}

/// 【遇见过的玩家】（TS `buildMeetGamesBlock`）
fn meet_games_block(subteams: &[Subteam], my: i32) -> String {
    let mut lines: Vec<String> = Vec::new();
    for st in subteams {
        for p in &st.players {
            let total = p.meet_games.len();
            if total == 0 {
                continue;
            }
            let same = p.meet_games.iter().filter(|m| m.is_my_team).count();
            lines.push(format!(
                "- {}{}：遇见过 {total} 次（同队 {same}，对阵 {}）",
                side_of(st.subteam_id, my),
                or_fallback(&p.summoner.game_name, "未知"),
                total - same
            ));
        }
    }
    if lines.is_empty() {
        "本局没有遇见过的玩家。".to_string()
    } else {
        lines.join("\n")
    }
}

/// 【敌方英雄版本情报】正文（TS `buildEnemyIntelBlock`）
fn enemy_intel_block(
    enemies: &[&SessionSummoner],
    my_ids: &[i32],
    mode: OpggMode,
    data: &PromptData,
) -> String {
    let mut ids: Vec<i32> = Vec::new();
    for p in enemies {
        if p.champion_id > 0 && !ids.contains(&p.champion_id) {
            ids.push(p.champion_id);
        }
    }
    if ids.is_empty() {
        return "敌方英雄信息暂未获取。".to_string();
    }
    let with_hints = mode == OpggMode::Ranked && !my_ids.is_empty();
    ids.iter()
        .map(|&id| {
            let meta = data.metas.get(&id);
            let hints = if with_hints {
                find_counter_hints(id, my_ids, &data.counters)
            } else {
                Vec::new()
            };
            format!(
                "- 敌方{}｜{}/胜率{}{}{}",
                champion_name(&data.names, i64::from(id)),
                tier_label(meta.map(|m| m.tier)),
                win_rate_text(meta),
                position_segment(meta.map(|m| m.position.as_str())),
                hints_text(&hints, &data.names)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 局内整队分析提示词（TS `buildTeamAnalysisPrompt`）
///
/// # 参数
/// - `opgg_mode`: 未提供时省略【敌方英雄版本情报】（生产恒有，见决定 2）
/// - `data.note_briefs`: `Some` 时给每名玩家注入 `userNote`（隐私开关由编排层判断）
pub fn build_team_prompt(
    session: &SessionData,
    opgg_mode: Option<OpggMode>,
    data: &PromptData,
) -> String {
    let is_multi = session.is_multi_team;
    let my = session.my_subteam_id;
    let subteams = &session.subteams;

    let blocks: Vec<String> = subteams
        .iter()
        .map(|st| {
            let detailed = st.subteam_id == my;
            let players: Vec<String> = st
                .players
                .iter()
                .map(|p| {
                    let brief = data
                        .note_briefs
                        .as_ref()
                        .and_then(|b| b.get(&p.summoner.puuid))
                        .map(String::as_str);
                    extract_player_insight(p, detailed, brief, &data.names)
                        .to_json(assigned_position_cn(&p.assigned_position))
                })
                .collect();
            let label = if is_multi {
                format!(
                    "队伍 {}{}",
                    st.subteam_id,
                    if st.subteam_id == my {
                        "（我方）"
                    } else {
                        ""
                    }
                )
            } else if st.subteam_id == my {
                "我方队伍".to_string()
            } else {
                "敌方队伍".to_string()
            };
            format!("【{label}数据】\n{}", json_arr(players))
        })
        .collect();
    let blocks = blocks.join("\n\n");

    let my_players: &[SessionSummoner] = subteams
        .iter()
        .find(|st| st.subteam_id == my)
        .map(|st| st.players.as_slice())
        .unwrap_or(&[]);
    let enemy_players: Vec<&SessionSummoner> = subteams
        .iter()
        .filter(|st| st.subteam_id != my)
        .flat_map(|st| st.players.iter())
        .collect();
    let my_ids: Vec<i32> = my_players
        .iter()
        .map(|p| p.champion_id)
        .filter(|id| *id > 0)
        .collect();

    let pre_group = pre_group_block(subteams, my);
    let meet = meet_games_block(subteams, my);
    let entries: Vec<(&str, i32)> = my_players
        .iter()
        .filter(|p| p.champion_id > 0)
        .map(|p| ("我方", p.champion_id))
        .chain(
            enemy_players
                .iter()
                .filter(|p| p.champion_id > 0)
                .map(|p| ("敌方", p.champion_id)),
        )
        .collect();
    let patch = patch_notes_block(&entries, &data.patch_notes, &data.names);
    let enemy_intel = match opgg_mode {
        Some(mode) => format!(
            "【敌方英雄版本情报】（OP.GG 版本统计；主分路为推测，非本局实际分路）\n{}\n\n",
            enemy_intel_block(&enemy_players, &my_ids, mode, data)
        ),
        None => String::new(),
    };
    let type_cn = if session.type_cn.is_empty() {
        "未知"
    } else {
        session.type_cn.as_str()
    };
    let prelude = if is_multi {
        format!(
            "你是LOL资深分析师，本局为 {} 队混战（{type_cn}），请详细分析这局比赛：",
            subteams.len()
        )
    } else {
        format!("你是LOL资深分析师，请从以下三个维度详细分析这局比赛：\n\n【对局信息】\n模式：{type_cn}")
    };
    let opp = if is_multi { "其它小队" } else { "对面" };
    let metric = metric_name_rule("玩家画像里的胜率/KDA/场次");

    format!(
        r#"{prelude}

{blocks}

【预组队情报】（同 name 即同一预组队；开黑队伍配合度显著更高，是开局强情报）
{pre_group}

【遇见过的玩家】（使用者近期与其同局过的玩家）
{meet}

{enemy_intel}{PATCH_NOTES_SECTION_HEADER}
{patch}

===== 分析纪律（硬规则，必须遵守）=====
- {RULE_SIDE_PREFIX}
- {LANE_RULE_IN_GAME}
- {RULE_NO_FABRICATED_MECHANICS}
- {RULE_NO_ROLE_TAGS}
- {metric}
- {RULE_TOP_CHAMPS_NOT_CURRENT}
- 玩家数据里的 userNote 是使用者主观历史备注（[色档] 文本），仅供参考，不作为事实依据。

===== 输出要求 =====
基于上面的数据，给一份**对开局有用**的速读分析（总长控制在 ~400 字内）。
严格按下面 markdown 模板，章节标题与顺序不可改；每条要点用
`- 名字：一句话判断 — 数字依据` 的格式，数字必须来自上面的数据
（胜率 / KDA / 伤害占比 / 参团率 / 英雄胜率与场次等），不要编造新数字。

## 一句话判断
{{一句话点明这局关键看点：哪边阵容/状态更稳、该围绕谁打。要有网感、别空泛}}

## 优势点
- {{我方值得依靠的点：状态好 / 英雄熟练 / 预组队配合 / 版本加强，带数字}}
- 没有明显亮点时写"我方无明显强点，得靠运营和团队"

## 风险点
- {{我方隐患：状态差 / 在补位 / 英雄不熟 / 版本削弱 / 负面标签，带数字}}
- 没有明显隐患时写"我方无明显短板"

## 重点盯防
- {{{opp}最该提防的玩家或英雄：状态火热 / 高威胁 / 预组队 / 版本加强，带数字}}
- 信息不足时给基于位置/英雄的常识性提醒（用"通常"软化）

## 建议
- 3 条以内，针对上面的优势/风险/盯防给出**可执行**的打法或心态建议

【语气】像懂哥开黑前的速读：简洁、戏谑、有梗；不辱骂、不地域黑、不人身攻击；
只用给定数据里的数字，缺数据就说"数据不足"而不是编。"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_game::synthetic::{
        counter, game, meet, meta, names, patch, player, pre_group, session, set_recent, set_tier,
        tag,
    };
    use crate::fandom::patch_notes::ChangeDirection;

    /// TS team.spec.ts 的 makePlayer
    fn team_player(name: &str, puuid: &str, champ: i32, pos: &str) -> SessionSummoner {
        let mut p = player(name, puuid, champ);
        p.summoner.summoner_level = 100;
        set_tier(&mut p, "铂金II");
        set_recent(&mut p, 6, 4, 3.0, (0.0, 0.0, 0.0), 0, 0);
        p.assigned_position = pos.to_string();
        p
    }

    /// TS team.spec.ts 的 makeSessionData
    fn team_session() -> SessionData {
        let p1 = team_player("我方甲", "p1", 103, "MIDDLE");
        let mut p2 = team_player("我方乙", "p2", 64, "JUNGLE");
        pre_group(&mut p2, "队伍1");
        let mut p3 = team_player("我方丙", "p3", 21, "BOTTOM");
        pre_group(&mut p3, "队伍1");
        let mut e1 = team_player("敌方甲", "e1", 157, "MIDDLE");
        e1.meet_games = vec![meet(true, true), meet(false, false)];
        session(
            "InProgress",
            420,
            "单双排位",
            "CLASSIC",
            1,
            vec![(1, vec![p1, p2, p3]), (2, vec![e1])],
        )
    }

    fn team_data() -> PromptData {
        PromptData {
            names: names(&[
                (64, "盲僧"),
                (103, "阿狸"),
                (157, "疾风剑豪"),
                (21, "赏金猎人"),
            ]),
            metas: HashMap::from([(157, meta(157, "MIDDLE", 4, 0.48))]),
            ..Default::default()
        }
    }

    fn ranked(s: &SessionData, d: &PromptData) -> String {
        build_team_prompt(s, Some(OpggMode::Ranked), d)
    }

    // ── team.spec.ts ──

    #[test]
    fn includes_both_teams_and_mode() {
        let p = ranked(&team_session(), &team_data());
        assert!(p.contains("单双排位"));
        assert!(p.contains("我方甲"));
        assert!(p.contains("敌方甲"));
    }

    #[test]
    fn includes_current_lane_from_assigned_position() {
        let p = ranked(&team_session(), &team_data());
        assert!(p.contains("\"currentLane\":\"中单\""));
        assert!(p.contains("\"currentLane\":\"打野\""));
    }

    #[test]
    fn includes_pre_group_block_grouped_by_marker() {
        let p = ranked(&team_session(), &team_data());
        assert!(p.contains("【预组队情报】"));
        assert!(p.contains("我方：队伍1（我方乙、我方丙）"));
    }

    #[test]
    fn shows_fixed_sentence_without_markers() {
        let mut s = team_session();
        for st in &mut s.subteams {
            for p in &mut st.players {
                p.pre_group_markers.name.clear();
            }
        }
        assert!(ranked(&s, &team_data()).contains("未检测到预组队"));
    }

    #[test]
    fn includes_meet_games_with_split_counts() {
        let p = ranked(&team_session(), &team_data());
        assert!(p.contains("【遇见过的玩家】"));
        assert!(p.contains("敌方甲：遇见过 2 次（同队 1，对阵 1）"));
    }

    #[test]
    fn includes_enemy_opgg_intel() {
        let p = ranked(&team_session(), &team_data());
        assert!(p.contains("【敌方英雄版本情报】"));
        assert!(p.contains("疾风剑豪｜T4/胜率48.0%"));
        assert!(p.contains("主分路中单（推测）"));
    }

    #[test]
    fn omits_enemy_intel_without_opgg_mode() {
        let p = build_team_prompt(&team_session(), None, &team_data());
        assert!(!p.contains("【敌方英雄版本情报】"));
    }

    #[test]
    fn includes_patch_notes_with_side_prefix() {
        let mut d = team_data();
        d.patch_notes = HashMap::from([(157, patch(ChangeDirection::Nerf, &["Q 冷却 4→5"]))]);
        let p = ranked(&team_session(), &d);
        assert!(p.contains("【本版本英雄改动】"));
        assert!(p.contains("敌方疾风剑豪｜削弱：Q 冷却 4→5"));
    }

    #[test]
    fn includes_discipline_rules() {
        let p = ranked(&team_session(), &team_data());
        assert!(p.contains("必须带\"我方/敌方\"前缀"));
        assert!(p.contains("主分路≠职能"));
        assert!(p.contains("唯一例外"));
        assert!(p.contains("currentLane"));
    }

    // ── noteBrief.spec.ts 的 extractPlayerInsight 两条 ──

    #[test]
    fn insight_has_no_user_note_field_without_brief() {
        let p = team_player("我方甲", "p1", 103, "MIDDLE");
        let json = extract_player_insight(&p, true, None, &HashMap::new()).to_json("");
        assert!(!json.contains("\"userNote\""));
    }

    #[test]
    fn insight_carries_user_note_with_brief() {
        let p = team_player("我方甲", "p1", 103, "MIDDLE");
        let json =
            extract_player_insight(&p, true, Some("[拉黑] 演员"), &HashMap::new()).to_json("");
        assert!(json.contains("\"userNote\":\"[拉黑] 演员\""));
    }

    #[test]
    fn prompt_injects_notes_only_when_briefs_present() {
        let mut d = team_data();
        d.note_briefs = Some(HashMap::from([("e1".to_string(), "[小心]".to_string())]));
        assert!(ranked(&team_session(), &d).contains("\"userNote\":\"[小心]\""));
        assert!(!ranked(&team_session(), &team_data()).contains("\"userNote\":"));
    }

    // ── player-insight.ts 的口径 ──

    #[test]
    fn insight_json_matches_ts_key_order_and_number_format() {
        let mut p = player("甲", "p", 103);
        p.summoner.summoner_level = 100;
        set_tier(&mut p, "铂金II");
        set_recent(&mut p, 6, 4, 3.0, (7.25, 3.05, 8.95), 63, 28);
        p.user_tag.tag = vec![tag(true, "连胜", "近期\"稳\"")];
        p.match_history.games.games = vec![game(103, true, (10, 2, 8), 25000, 13000, "单双排位")];
        let n = names(&[(103, "阿狸")]);
        assert_eq!(
            extract_player_insight(&p, true, None, &n).to_json("中单"),
            r#"{"name":"甲","currentChampion":"阿狸","tier":"铂金II","level":100,"recentStats":{"wins":6,"losses":4,"winRate":60,"kda":"3.00","groupRate":63,"damageRate":28,"kills":"7.3","deaths":"3.0","assists":"8.9"},"topChampions":[{"champion":"阿狸","games":1,"winRate":100,"avgKda":"9.00","avgDamage":25000}],"tags":[{"name":"连胜","desc":"近期\"稳\"","isGood":true}],"recentGamesPreview":[{"champion":"阿狸","win":true,"kills":10,"deaths":2,"assists":8,"kda":"9.00","queue":"单双排位","damage":25000,"gold":13000}],"currentLane":"中单"}"#
        );
    }

    #[test]
    fn top_champions_order_ties_by_ascending_id_and_limit_five() {
        let games: Vec<Game> = [238, 103, 238, 103, 64, 55, 7, 266]
            .iter()
            .map(|&c| game(c, true, (1, 1, 1), 1000, 1000, "单双排位"))
            .collect();
        let top = extract_top_champions(&games, &HashMap::new(), 5);
        let got: Vec<&str> = top.iter().map(|c| c.champion.as_str()).collect();
        assert_eq!(got, vec!["英雄103", "英雄238", "英雄7", "英雄55", "英雄64"]);
    }

    #[test]
    fn insight_quirks_follow_ts() {
        let mut p = player("", "p", 0);
        set_recent(&mut p, 5, 0, 0.0, (0.0, 0.0, 0.0), 0, 0);
        let i = extract_player_insight(&p, false, None, &HashMap::new());
        assert_eq!(i.name, "未知");
        assert_eq!(i.tier, "无段位");
        assert_eq!(i.win_rate, 100.0, "用户修订：5 胜 0 负按实际算 = 100");
        assert_eq!(i.kda, "0.00");
        assert_eq!(i.main_position, None, "用户修订：主位置未知时省略");
        assert!(i.detail.is_none());
        assert_eq!(
            extract_main_position(&[game(1, true, (0, 0, 0), 0, 0, "")]),
            None
        );
        assert_eq!(extract_main_position(&[]), None);
        assert!(!i.to_json("").contains("mainPosition"));
    }

    #[test]
    fn win_rate_uses_actual_wins_and_losses() {
        let rate = |w, l| {
            let mut p = player("甲", "p", 103);
            set_recent(&mut p, w, l, 0.0, (0.0, 0.0, 0.0), 0, 0);
            extract_player_insight(&p, false, None, &HashMap::new()).win_rate
        };
        assert_eq!(rate(5, 0), 100.0);
        assert_eq!(rate(0, 4), 0.0);
        assert_eq!(rate(0, 0), 0.0);
        assert_eq!(rate(6, 4), 60.0);
    }

    #[test]
    fn preview_takes_ten_games_and_economy_only_when_detailed() {
        let mut p = player("甲", "p", 103);
        p.match_history.games.games = (0..12)
            .map(|_| game(103, false, (1, 0, 1), 500, 600, "单双排位"))
            .collect();
        let brief = extract_player_insight(&p, false, None, &HashMap::new());
        assert_eq!(brief.recent_games.len(), 10);
        assert!(!brief.recent_games[0].contains("damage"));
        let full = extract_player_insight(&p, true, None, &HashMap::new());
        assert!(full.recent_games[0].ends_with(",\"damage\":500,\"gold\":600}"));
        assert!(
            full.recent_games[0].contains("\"kda\":\"2.00\""),
            "死亡 0 按 1 计"
        );
    }

    #[test]
    fn multi_team_prelude_and_labels() {
        let s = session(
            "InProgress",
            1700,
            "斗魂竞技场",
            "CHERRY",
            2,
            vec![
                (1, vec![player("一", "a", 157)]),
                (2, vec![player("二", "b", 103)]),
                (3, vec![player("三", "c", 0)]),
            ],
        );
        let p = ranked(&s, &team_data());
        assert!(p.starts_with("你是LOL资深分析师，本局为 3 队混战（斗魂竞技场），请详细分析这局比赛：\n\n【队伍 1数据】\n["));
        assert!(p.contains("【队伍 2（我方）数据】"));
        assert!(p.contains("## 重点盯防\n- {其它小队最该提防的玩家或英雄"));
    }

    #[test]
    fn enemy_intel_has_counter_hints_and_fallback_sentence() {
        let mut d = team_data();
        d.counters = HashMap::from([(157, vec![counter(103, "MIDDLE", 0.45, 1200)])]);
        let p = ranked(&team_session(), &d);
        assert!(p.contains("- 敌方疾风剑豪｜T4/胜率48.0%｜主分路中单（推测）｜怕我方阿狸（55%）\n"));

        let mut s = team_session();
        s.subteams[1].players[0].champion_id = 0;
        assert!(ranked(&s, &d).contains("【敌方英雄版本情报】（OP.GG 版本统计；主分路为推测，非本局实际分路）\n敌方英雄信息暂未获取。\n\n【本版本英雄改动】"));
    }

    #[test]
    fn template_frame_matches_ts() {
        let p = ranked(&team_session(), &team_data());
        assert!(p.starts_with("你是LOL资深分析师，请从以下三个维度详细分析这局比赛：\n\n【对局信息】\n模式：单双排位\n\n【我方队伍数据】\n["));
        assert!(p.contains("\n\n===== 输出要求 =====\n基于上面的数据"));
        assert!(p.contains("\n`- 名字：一句话判断 — 数字依据` 的格式"));
        assert!(p.contains("## 重点盯防\n- {对面最该提防的玩家或英雄"));
        assert!(p.ends_with("只用给定数据里的数字，缺数据就说\"数据不足\"而不是编。"));
        let mut s = team_session();
        s.type_cn.clear();
        assert!(ranked(&s, &team_data()).contains("模式：未知\n"));
    }
}
