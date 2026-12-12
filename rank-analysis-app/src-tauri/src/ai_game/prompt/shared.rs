//! # 两个提示词共用的片段
//!
//! TS 来源：`prompts/shared/discipline.ts`（纪律硬规则，措辞经 Qwen A/B 实测固定，逐字照搬）、
//! `prompts/shared/opggIntel.ts`、`prompts/shared/patchNotes.ts`、`champion-names.ts#getChampionName`、
//! `services/opgg.ts#findCounterHints`。

use std::collections::HashMap;

use crate::fandom::patch_notes::{ChampionPatchNote, ChangeDirection};
use crate::match_analysis::js::{js_sort_order, js_to_fixed};
use crate::opgg::data::{ChampionMeta, LaneCounter};

/// 敌我前缀纪律
pub const RULE_SIDE_PREFIX: &str = "全文（包括建议）提到任何英雄或玩家都必须带\"我方/敌方\"前缀，禁止省略——严禁把敌方写成我方、把我方写成敌方。";

/// 禁编造英雄机制；唯一例外是【本版本英雄改动】里的官方原文
pub const RULE_NO_FABRICATED_MECHANICS: &str = concat!(
    "禁止编造英雄的技能、被动机制、连招或数值——材料里没给出的机制信息一律不许提。",
    "唯一例外：【本版本英雄改动】里明确给出的技能名与数值可以原样引用，禁止改写或外推；",
    "改动只能用来说明强弱趋势（被加强/被削弱），禁止把\"→\"左边的旧数值当成现状。"
);

/// 禁职能标签
pub const RULE_NO_ROLE_TAGS: &str = "禁止给英雄贴\"坦克/刺客/法师/射手\"等职能标签或基于职能给玩法建议——材料未提供英雄职能信息，主分路≠职能。";

/// 常用英雄战绩 ≠ 本局英雄熟练度
pub const RULE_TOP_CHAMPS_NOT_CURRENT: &str = "\"近期常用英雄\"战绩 ≠ 本局英雄：本局英雄不在其常用列表时，只能如实说\"本局英雄非其常用，风格未知\"，不能当成不熟练的证据。";

/// 分路纪律（对局中版）
pub const LANE_RULE_IN_GAME: &str = concat!(
    "分路只认材料：玩家数据里的 currentLane 是本局权威分路（空表示该模式无分路概念）；",
    "敌方英雄版本情报里的\"主分路（推测）\"只是 OP.GG 统计。拼对线关系以 currentLane 为准，",
    "禁止同一英雄/玩家在不同章节出现不同分路；currentLane 为空时不提分路。"
);

/// 分路纪律（选人期版）
pub const LANE_RULE_CHAMP_SELECT: &str = concat!(
    "分路只认材料字段：我方玩家的\"本局分路\"是官方分配的权威数据；敌方\"主分路（推测）\"只是 OP.GG 版本统计，不是本局实际分路。",
    "拼对线关系必须以我方\"本局分路\"为锚，敌方对位只能说\"推测对位\"；",
    "禁止同一英雄在不同章节出现不同分路；材料没给分路的英雄一律不提分路。"
);

/// 【本版本英雄改动】的标题行
pub const PATCH_NOTES_SECTION_HEADER: &str =
    "【本版本英雄改动】（数据源：国服更新公告；只列有改动的英雄，未列出=本版本无改动）";

/// 单英雄改动条目上限
pub const PATCH_LINES_MAX: usize = 8;

/// 指标名纪律（TS `metricNameRule`）
///
/// # 参数
/// - `player_data_desc`: 该场景下「玩家个人数据」在材料里的呈现方式
pub fn metric_name_rule(player_data_desc: &str) -> String {
    format!(
        "材料中的每个数字都有明确的指标名：敌方英雄的\"胜率\"是 OP.GG 版本胜率；{player_data_desc}是该玩家个人近期数据，不是英雄的版本数据。禁止使用材料中不存在的指标名（如\"出场率\"\"ban率\"——材料未提供），禁止把玩家个人数据说成英雄版本数据。"
    )
}

/// 英雄中文名（TS `championNameMap[id] || \`英雄${id}\``：缺失或空名都走兜底）
pub fn champion_name(names: &HashMap<i64, String>, id: i64) -> String {
    names
        .get(&id)
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("英雄{id}"))
}

/// 分路（大写 LCU / OP.GG 命名）→ 中文（TS `POSITION_CN`）
fn position_cn(upper: &str) -> Option<&'static str> {
    match upper {
        "TOP" => Some("上单"),
        "JUNGLE" => Some("打野"),
        "MIDDLE" => Some("中单"),
        "BOTTOM" => Some("下路"),
        "UTILITY" => Some("辅助"),
        _ => None,
    }
}

/// OP.GG 主分路片段（TS `positionSegment`：按原样查表，不转大写；空串不展示）
pub fn position_segment(position: Option<&str>) -> String {
    position
        .filter(|p| !p.is_empty())
        .and_then(position_cn)
        .map(|cn| format!("｜主分路{cn}（推测）"))
        .unwrap_or_default()
}

/// LCU 本局分路片段（TS `assignedPositionSegment`：转大写查表）
pub fn assigned_position_segment(position: &str) -> String {
    position_cn(&position.to_uppercase())
        .map(|cn| format!("｜本局分路{cn}"))
        .unwrap_or_default()
}

/// LCU 本局分路纯中文（TS `assignedPositionCn`，无数据为空串）
pub fn assigned_position_cn(position: &str) -> &'static str {
    position_cn(&position.to_uppercase()).unwrap_or("")
}

/// T 级文案（TS `tierLabel`：0 / 缺失为「无数据」）
pub fn tier_label(tier: Option<i32>) -> String {
    match tier {
        Some(t) if t != 0 => format!("T{t}"),
        _ => "无数据".to_string(),
    }
}

/// 版本胜率文案（TS `meta?.winRate ? \`${(winRate*100).toFixed(1)}%\` : '--'`）
pub fn win_rate_text(meta: Option<&ChampionMeta>) -> String {
    match meta {
        Some(m) if m.win_rate != 0.0 && !m.win_rate.is_nan() => {
            format!("{}%", js_to_fixed(m.win_rate * 100.0, 1))
        }
        _ => "--".to_string(),
    }
}

/// 克制提示（TS `CounterHint`）
#[derive(Debug, Clone, PartialEq)]
pub struct CounterHint {
    pub my_champion_id: i32,
    pub my_win_rate: f64,
}

/// TS `Map` 的 upsert：键已存在时只在 play 更大时原位覆盖（保持首次插入的位置）
fn upsert_hint(hints: &mut Vec<(i32, CounterHint, i64)>, key: i32, hint: CounterHint, play: i64) {
    match hints.iter_mut().find(|(k, _, _)| *k == key) {
        Some(entry) => {
            if entry.2 < play {
                entry.1 = hint;
                entry.2 = play;
            }
        }
        None => hints.push((key, hint, play)),
    }
}

/// 克制提示（TS `findCounterHints`）：按我方英雄去重（保留样本更大者）、按 |0.5 − 胜率| 降序（稳定）、最多 2 条
pub fn find_counter_hints(
    enemy_id: i32,
    my_ids: &[i32],
    counters: &HashMap<i32, Vec<LaneCounter>>,
) -> Vec<CounterHint> {
    let mut hints: Vec<(i32, CounterHint, i64)> = Vec::new();
    // 情况 1：敌方英雄最怕的对手里有我方英雄
    if let Some(list) = counters.get(&enemy_id) {
        for c in list {
            if my_ids.contains(&c.opponent_id) {
                let hint = CounterHint {
                    my_champion_id: c.opponent_id,
                    my_win_rate: 1.0 - c.subject_win_rate,
                };
                upsert_hint(&mut hints, c.opponent_id, hint, c.play);
            }
        }
    }
    // 情况 2：我方英雄最怕的对手里有该敌方英雄
    for &my in my_ids {
        if let Some(list) = counters.get(&my) {
            for c in list {
                if c.opponent_id == enemy_id {
                    let hint = CounterHint {
                        my_champion_id: my,
                        my_win_rate: c.subject_win_rate,
                    };
                    upsert_hint(&mut hints, my, hint, c.play);
                }
            }
        }
    }
    let mut out: Vec<CounterHint> = hints.into_iter().map(|(_, h, _)| h).collect();
    out.sort_by(|a, b| js_sort_order((0.5 - b.my_win_rate).abs() - (0.5 - a.my_win_rate).abs()));
    out.truncate(2);
    out
}

/// 克制提示文案（TS `counterHintText`）
pub fn counter_hint_text(my_win_rate: f64, my_name: &str) -> String {
    if my_win_rate >= 0.5 {
        format!(
            "怕我方{my_name}（{}%）",
            js_to_fixed(my_win_rate * 100.0, 0)
        )
    } else {
        format!(
            "克制我方{my_name}（{}%）",
            js_to_fixed((1.0 - my_win_rate) * 100.0, 0)
        )
    }
}

/// 克制提示整段：空为空串，否则 `｜` + 用「，」连接
pub fn hints_text(hints: &[CounterHint], names: &HashMap<i64, String>) -> String {
    if hints.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = hints
        .iter()
        .map(|h| {
            counter_hint_text(
                h.my_win_rate,
                &champion_name(names, i64::from(h.my_champion_id)),
            )
        })
        .collect();
    format!("｜{}", parts.join("，"))
}

/// 改动方向中文（TS `DIRECTION_CN`）
pub fn direction_cn(d: ChangeDirection) -> &'static str {
    match d {
        ChangeDirection::Buff => "加强",
        ChangeDirection::Nerf => "削弱",
        ChangeDirection::Adjusted => "调整",
    }
}

/// 【本版本英雄改动】正文（TS `buildPatchNotesBlock`，不含标题行）
///
/// # 参数
/// - `entries`: (敌我前缀, 英雄 id)，顺序即输出顺序
pub fn patch_notes_block(
    entries: &[(&str, i32)],
    notes: &HashMap<i32, ChampionPatchNote>,
    names: &HashMap<i64, String>,
) -> String {
    let lines: Vec<String> = entries
        .iter()
        .filter_map(|(side, id)| {
            let note = notes.get(id)?;
            let mut body = note
                .lines
                .iter()
                .take(PATCH_LINES_MAX)
                .cloned()
                .collect::<Vec<_>>()
                .join("；");
            if note.lines.len() > PATCH_LINES_MAX {
                body.push('…');
            }
            Some(format!(
                "- {side}{}｜{}：{body}",
                champion_name(names, i64::from(*id)),
                direction_cn(note.direction)
            ))
        })
        .collect();
    if lines.is_empty() {
        "双方英雄本版本均无官方改动。".to_string()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_game::synthetic::{counter, meta, names, patch};

    #[test]
    fn champion_name_falls_back_like_ts_or() {
        let n = names(&[(103, "阿狸"), (99, "")]);
        assert_eq!(champion_name(&n, 103), "阿狸");
        assert_eq!(champion_name(&n, 99), "英雄99", "空名按 || 走兜底");
        assert_eq!(champion_name(&n, 412), "英雄412");
        assert_eq!(champion_name(&n, 0), "英雄0");
    }

    #[test]
    fn position_helpers_follow_ts() {
        assert_eq!(position_segment(Some("JUNGLE")), "｜主分路打野（推测）");
        assert_eq!(
            position_segment(Some("jungle")),
            "",
            "OP.GG 主分路按原样查表，不转大写"
        );
        assert_eq!(position_segment(Some("")), "");
        assert_eq!(position_segment(None), "");
        assert_eq!(assigned_position_segment("middle"), "｜本局分路中单");
        assert_eq!(assigned_position_segment("UTILITY"), "｜本局分路辅助");
        assert_eq!(assigned_position_segment(""), "");
        assert_eq!(assigned_position_cn("bottom"), "下路");
        assert_eq!(assigned_position_cn("NONE"), "");
        assert_eq!(assigned_position_cn(""), "");
    }

    #[test]
    fn tier_and_win_rate_text_follow_ts_truthiness() {
        assert_eq!(tier_label(Some(4)), "T4");
        assert_eq!(tier_label(Some(0)), "无数据");
        assert_eq!(tier_label(None), "无数据");
        assert_eq!(win_rate_text(Some(&meta(1, "TOP", 1, 0.48))), "48.0%");
        assert_eq!(win_rate_text(Some(&meta(1, "TOP", 1, 0.532))), "53.2%");
        assert_eq!(win_rate_text(Some(&meta(1, "TOP", 1, 0.0))), "--");
        assert_eq!(win_rate_text(None), "--");
    }

    #[test]
    fn counter_hint_text_splits_at_half() {
        assert_eq!(counter_hint_text(0.56, "剑魔"), "怕我方剑魔（56%）");
        assert_eq!(counter_hint_text(0.44, "剑魔"), "克制我方剑魔（56%）");
        assert_eq!(counter_hint_text(0.5, "剑魔"), "怕我方剑魔（50%）");
    }

    #[test]
    fn find_counter_hints_dedupes_by_play_sorts_by_deviation_and_keeps_two() {
        let counters = HashMap::from([
            (
                55,
                vec![
                    counter(21, "TOP", 0.6, 200),
                    counter(412, "TOP", 0.3, 100),
                    counter(64, "TOP", 0.52, 50),
                ],
            ),
            (21, vec![counter(55, "BOTTOM", 0.38, 300)]),
        ]);
        let hints = find_counter_hints(55, &[103, 64, 21, 412], &counters);
        let ids: Vec<i32> = hints.iter().map(|h| h.my_champion_id).collect();
        assert_eq!(ids, vec![412, 21], "偏离 50% 越大越靠前，最多 2 条");
        assert!((hints[0].my_win_rate - 0.7).abs() < 1e-12);
        assert!(
            (hints[1].my_win_rate - 0.38).abs() < 1e-12,
            "play 更大的情况 2 覆盖情况 1"
        );
    }

    #[test]
    fn find_counter_hints_overrides_in_place_and_ignores_strangers() {
        let counters = HashMap::from([
            (
                157,
                vec![
                    counter(103, "MIDDLE", 0.45, 1200),
                    counter(103, "MIDDLE", 0.40, 800),
                ],
            ),
            (103, vec![counter(157, "MIDDLE", 0.47, 1500)]),
        ]);
        let h = find_counter_hints(157, &[103], &counters);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].my_champion_id, 103);
        assert!((h[0].my_win_rate - 0.47).abs() < 1e-12);
        assert!(find_counter_hints(1, &[103], &counters).is_empty());
        assert!(find_counter_hints(157, &[], &counters).is_empty());
    }

    #[test]
    fn hints_text_prefixes_bar_and_joins_with_comma() {
        let n = names(&[(103, "阿狸"), (64, "李青")]);
        let hints = vec![
            CounterHint {
                my_champion_id: 103,
                my_win_rate: 0.55,
            },
            CounterHint {
                my_champion_id: 64,
                my_win_rate: 0.44,
            },
        ];
        assert_eq!(
            hints_text(&hints, &n),
            "｜怕我方阿狸（55%），克制我方李青（56%）"
        );
        assert_eq!(hints_text(&[], &n), "");
    }

    #[test]
    fn patch_notes_block_lists_changed_only_in_entry_order_and_truncates() {
        let n = names(&[(238, "劫"), (103, "阿狸")]);
        let notes = HashMap::from([
            (
                238,
                patch(
                    ChangeDirection::Adjusted,
                    &[
                        "条1", "条2", "条3", "条4", "条5", "条6", "条7", "条8", "条9", "条10",
                    ],
                ),
            ),
            (
                103,
                patch(
                    ChangeDirection::Buff,
                    &["W - 妖异狐火", "冷却时间：9秒 → 8秒"],
                ),
            ),
        ]);
        assert_eq!(
            patch_notes_block(&[("我方", 103), ("我方", 64), ("敌方", 238)], &notes, &n),
            "- 我方阿狸｜加强：W - 妖异狐火；冷却时间：9秒 → 8秒\n- 敌方劫｜调整：条1；条2；条3；条4；条5；条6；条7；条8…"
        );
        assert_eq!(
            patch_notes_block(&[("我方", 64)], &notes, &n),
            "双方英雄本版本均无官方改动。"
        );
        assert_eq!(
            patch_notes_block(&[], &notes, &n),
            "双方英雄本版本均无官方改动。"
        );
        assert_eq!(direction_cn(ChangeDirection::Nerf), "削弱");
    }

    #[test]
    fn metric_name_rule_embeds_player_data_desc() {
        let r = metric_name_rule("玩家画像里的胜率/KDA/场次");
        assert!(r.contains("；玩家画像里的胜率/KDA/场次是该玩家个人近期数据，不是英雄的版本数据。"));
        assert!(r.ends_with("禁止把玩家个人数据说成英雄版本数据。"));
    }
}
