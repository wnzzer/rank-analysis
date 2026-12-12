//! # 检索条件的提取、校验与确定性修正（TS `schema.ts` + `parse.ts` 的 `extractJson` 与两条钳制）
//!
//! 模型输出不可信：字段可能缺失、类型可能错、英雄 / 队列 id 可能编造。策略「宁可少筛不误筛」——
//! 非法字段降级为空 / any，校验本身从不失败。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::date::{civil_from_days, days_from_civil};
use crate::match_analysis::js::js_trim;

/// 时间窗（`YYYY-MM-DD`；`None` = 该侧不设限；`to` 含当日整天）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct TimeRange {
    pub from: Option<String>,
    pub to: Option<String>,
}

/// 胜负条件
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MatchResult {
    Win,
    Loss,
    Any,
}

/// 意图：列出对局 / 统计与 `player_names` 的相遇次数
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueryIntent {
    List,
    CountEncounters,
}

/// 自然语言解析出的战绩检索条件（TS `ParsedMatchQuery`，序列化键与键序相同）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMatchQuery {
    pub time_range: TimeRange,
    pub self_champion_ids: Vec<i64>,
    pub ally_champion_ids: Vec<i64>,
    pub enemy_champion_ids: Vec<i64>,
    pub my_team_champion_ids: Vec<i64>,
    pub result: MatchResult,
    pub queue_ids: Vec<i64>,
    pub player_names: Vec<String>,
    pub self_positions: Vec<String>,
    pub intent: QueryIntent,
}

/// 全空查询：不筛任何维度（TS `emptyQuery`）
pub fn empty_query() -> ParsedMatchQuery {
    ParsedMatchQuery {
        time_range: TimeRange::default(),
        self_champion_ids: vec![],
        ally_champion_ids: vec![],
        enemy_champion_ids: vec![],
        my_team_champion_ids: vec![],
        result: MatchResult::Any,
        queue_ids: vec![],
        player_names: vec![],
        self_positions: vec![],
        intent: QueryIntent::List,
    }
}

/// 五个真实分路（TS `POSITIONS`）
const POSITIONS: [&str; 5] = ["TOP", "JUNGLE", "MIDDLE", "BOTTOM", "UTILITY"];

/// 原文里的位置词（TS `/上单|上路|打野|中单|中路|下路|辅助|射手|ADC?/i`；`ADC?` 等价于「含 AD」）
const POSITION_WORDS: [&str; 8] = [
    "上单", "上路", "打野", "中单", "中路", "下路", "辅助", "射手",
];

/// 整数值 double → `i64`（JS 里 `51.0 === 51`）；非整数 / 超出安全整数为 `None`
pub fn exact_i64(x: f64) -> Option<i64> {
    (x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0).then_some(x as i64)
}

/// 从模型输出里提取 JSON（TS `extractJson`：先整体解析，失败再取第一个 `{` 到最后一个 `}`）
///
/// 解析结果为 `null` 视同失败（TS `direct !== null`）。
pub fn extract_json(content: &str) -> Option<Value> {
    let try_parse = |s: &str| {
        serde_json::from_str::<Value>(s)
            .ok()
            .filter(|v| !v.is_null())
    };
    if let Some(v) = try_parse(js_trim(content)) {
        return Some(v);
    }
    let start = content.find('{')?;
    let end = content.rfind('}')?;
    if end <= start {
        return None;
    }
    try_parse(&content[start..=end])
}

/// 数字数组按白名单过滤（去重、丢非数字与清单外 id；TS `idArray`）
fn id_array(raw: Option<&Value>, valid: &HashSet<i64>) -> Vec<i64> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return vec![];
    };
    let mut out = vec![];
    for v in arr {
        if let Some(id) = v.as_f64().and_then(exact_i64) {
            if valid.contains(&id) && !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// 规范化为纯日期（TS `isoDateOrNull`）：trim → 前 10 字符 → `\d{4}-\d{2}-\d{2}` → 真实存在的日历日
///
/// 修掉 V8「日 1–31 即合法」的宽松口径：`2026-02-30`、`2026-04-31`、平年 `02-29` 一律为 `None`，
/// 闰年 `2024-02-29` 合法（计划主控修订 R2）。
fn iso_date_or_null(raw: Option<&Value>) -> Option<String> {
    let s: String = js_trim(raw?.as_str()?).chars().take(10).collect();
    let b = s.as_bytes();
    let shape = b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        });
    if !shape {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: i64 = s[5..7].parse().ok()?;
    let day: i64 = s[8..10].parse().ok()?;
    // 月日越界时 days_from_civil 会顺延，往返不等即不是真实日期
    let real = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && civil_from_days(days_from_civil(year, month, day)) == (year, month, day);
    real.then_some(s)
}

/// 把模型原始 JSON 净化为合法条件（TS `validateParsedQuery`）
///
/// # 参数
/// - `champions` / `queues`: 合法英雄 / 队列 id 白名单（队列已滤掉 0）
pub fn validate_parsed_query(
    raw: &Value,
    champions: &HashSet<i64>,
    queues: &HashSet<i64>,
) -> ParsedMatchQuery {
    let mut q = empty_query();
    // 数组在 TS 里也过 `typeof === 'object'`，但取不到任何字段，结果同样是空条件
    let Some(r) = raw.as_object() else {
        return q;
    };

    let tr = r.get("timeRange").and_then(Value::as_object);
    let from = iso_date_or_null(tr.and_then(|t| t.get("from")));
    let to = iso_date_or_null(tr.and_then(|t| t.get("to")));
    // from > to 说明模型日期算错了，整个时间窗作废比错误截断更安全
    let inverted = matches!((&from, &to), (Some(f), Some(t)) if f > t);
    q.time_range = if inverted {
        TimeRange::default()
    } else {
        TimeRange { from, to }
    };

    q.self_champion_ids = id_array(r.get("selfChampionIds"), champions);
    q.ally_champion_ids = id_array(r.get("allyChampionIds"), champions);
    q.enemy_champion_ids = id_array(r.get("enemyChampionIds"), champions);
    q.my_team_champion_ids = id_array(r.get("myTeamChampionIds"), champions);
    q.queue_ids = id_array(r.get("queueIds"), queues);

    q.result = match r.get("result").and_then(Value::as_str) {
        Some("win") => MatchResult::Win,
        Some("loss") => MatchResult::Loss,
        _ => MatchResult::Any,
    };

    if let Some(arr) = r.get("playerNames").and_then(Value::as_array) {
        let mut names: Vec<String> = vec![];
        for v in arr {
            if let Some(s) = v.as_str() {
                let name = js_trim(s);
                if !name.is_empty() && !names.iter().any(|n| n == name) {
                    names.push(name.to_string());
                }
            }
        }
        q.player_names = names;
    }

    if let Some(arr) = r.get("selfPositions").and_then(Value::as_array) {
        let mut out: Vec<String> = vec![];
        for v in arr {
            if let Some(s) = v.as_str() {
                if POSITIONS.contains(&s) && !out.iter().any(|p| p == s) {
                    out.push(s.to_string());
                }
            }
        }
        q.self_positions = out;
    }

    if r.get("intent").and_then(Value::as_str) == Some("count_encounters") {
        q.intent = QueryIntent::CountEncounters;
    }
    q
}

/// 原文是否含位置词（ASCII 的 `ad` 不分大小写；JS 非 Unicode 模式 `/i` 不会把非 ASCII 折成 a / d）
pub fn has_position_word(text: &str) -> bool {
    POSITION_WORDS.iter().any(|w| text.contains(w))
        || text
            .as_bytes()
            .windows(2)
            .any(|w| w[0].eq_ignore_ascii_case(&b'a') && w[1].eq_ignore_ascii_case(&b'd'))
}

/// 两条确定性修正（TS `parseMatchQuery` 末尾）
///
/// - `to` 在未来 = 「至今」，置空；`from` 在未来则整个时间窗不可信，作废
/// - 原文没有位置词时清空位置条件（模型爱从英雄名脑补位置）
///
/// `today` 为本地今天 `YYYY-MM-DD`（计划主控修订 R1）。
pub fn apply_clamps(q: &mut ParsedMatchQuery, text: &str, today: &str) {
    if q.time_range.to.as_deref().is_some_and(|to| to > today) {
        q.time_range.to = None;
    }
    if q.time_range.from.as_deref().is_some_and(|f| f > today) {
        q.time_range = TimeRange::default();
    }
    if !q.self_positions.is_empty() && !has_position_word(text) {
        q.self_positions.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn champs() -> HashSet<i64> {
        [51, 222, 36, 64].into_iter().collect()
    }

    fn queues() -> HashSet<i64> {
        [420, 440, 450].into_iter().collect()
    }

    fn v(raw: Value) -> ParsedMatchQuery {
        validate_parsed_query(&raw, &champs(), &queues())
    }

    // ---- TS schema.spec ----

    #[test]
    fn empty_query_filters_nothing() {
        let q = empty_query();
        assert_eq!(
            q.time_range,
            TimeRange {
                from: None,
                to: None
            }
        );
        assert!(q.self_champion_ids.is_empty() && q.ally_champion_ids.is_empty());
        assert!(q.enemy_champion_ids.is_empty() && q.my_team_champion_ids.is_empty());
        assert_eq!(q.result, MatchResult::Any);
        assert!(q.queue_ids.is_empty() && q.player_names.is_empty() && q.self_positions.is_empty());
        assert_eq!(q.intent, QueryIntent::List);
    }

    #[test]
    fn legal_input_passes_through() {
        let q = v(json!({
            "timeRange": { "from": "2026-08-01", "to": "2026-08-31" },
            "selfChampionIds": [51], "allyChampionIds": [222], "enemyChampionIds": [36],
            "myTeamChampionIds": [], "result": "win", "queueIds": [420],
            "playerNames": ["某人#12345"], "intent": "count_encounters"
        }));
        assert_eq!(q.self_champion_ids, vec![51]);
        assert_eq!(q.ally_champion_ids, vec![222]);
        assert_eq!(q.result, MatchResult::Win);
        assert_eq!(q.queue_ids, vec![420]);
        assert_eq!(q.intent, QueryIntent::CountEncounters);
        assert_eq!(q.time_range.from.as_deref(), Some("2026-08-01"));
        assert_eq!(q.time_range.to.as_deref(), Some("2026-08-31"));
    }

    #[test]
    fn unknown_and_non_numeric_ids_are_dropped() {
        let q = v(json!({ "selfChampionIds": [51, 99999, "64", null], "allyChampionIds": [1] }));
        assert_eq!(q.self_champion_ids, vec![51]);
        assert!(q.ally_champion_ids.is_empty());
    }

    #[test]
    fn datetime_strings_are_cut_to_dates() {
        let q = v(
            json!({ "timeRange": { "from": "2026-08-01T00:00:00Z", "to": "2026-08-31T15:30:00.000Z" } }),
        );
        assert_eq!(q.time_range.from.as_deref(), Some("2026-08-01"));
        assert_eq!(q.time_range.to.as_deref(), Some("2026-08-31"));
    }

    #[test]
    fn invalid_and_inverted_dates_become_null() {
        let bad = v(json!({ "timeRange": { "from": "abc", "to": "2026-08-01" } }));
        assert_eq!(bad.time_range.from, None);
        assert_eq!(bad.time_range.to.as_deref(), Some("2026-08-01"));
        let inverted = v(json!({ "timeRange": { "from": "2026-08-31", "to": "2026-08-01" } }));
        assert_eq!(inverted.time_range, TimeRange::default());
    }

    #[test]
    fn invalid_enums_degrade() {
        let q = v(json!({ "result": "DRAW", "intent": "summarize" }));
        assert_eq!(q.result, MatchResult::Any);
        assert_eq!(q.intent, QueryIntent::List);
    }

    #[test]
    fn unknown_queue_ids_are_dropped() {
        assert_eq!(v(json!({ "queueIds": [420, 9999] })).queue_ids, vec![420]);
    }

    #[test]
    fn player_names_are_trimmed_deduped_and_typed() {
        let q = v(json!({ "playerNames": [" 某人#123 ", "某人#123", "", 42, null] }));
        assert_eq!(q.player_names, vec!["某人#123".to_string()]);
    }

    #[test]
    fn non_object_gives_empty_query() {
        assert_eq!(v(Value::Null), empty_query());
        assert_eq!(v(json!("gibberish")), empty_query());
        assert_eq!(v(json!([1, 2])), empty_query());
    }

    #[test]
    fn positions_keep_legal_values_in_first_seen_order() {
        let q = v(json!({ "selfPositions": ["UTILITY", "JUNGLE", "MID", 42, "UTILITY"] }));
        assert_eq!(
            q.self_positions,
            vec!["UTILITY".to_string(), "JUNGLE".to_string()]
        );
    }

    #[test]
    fn positions_default_to_empty() {
        assert!(empty_query().self_positions.is_empty());
    }

    // ---- TS parse.spec 的 extractJson ----

    #[test]
    fn extract_json_bare() {
        assert_eq!(extract_json(r#"{"a":1}"#), Some(json!({ "a": 1 })));
    }

    #[test]
    fn extract_json_tolerates_fences_and_chatter() {
        assert_eq!(
            extract_json("好的,结果如下:\n```json\n{\"a\":1}\n```\n请查收"),
            Some(json!({ "a": 1 }))
        );
    }

    #[test]
    fn extract_json_none_without_json() {
        assert_eq!(extract_json("我不知道"), None);
        assert_eq!(extract_json("null"), None);
        assert_eq!(extract_json("} 反了 {"), None);
    }

    // ---- 口径补充 ----

    #[test]
    fn dates_must_exist_on_the_calendar() {
        // 计划主控修订 R2：不再透传 V8 接受的 2026-02-30
        let q = v(json!({ "timeRange": { "from": "2026-02-30", "to": "2026-13-01" } }));
        assert_eq!(q.time_range, TimeRange::default());
        for bad in [
            "2026-04-31",
            "2026-02-29",
            "2100-02-29",
            "2026-01-00",
            "2026-1-01",
        ] {
            assert_eq!(
                v(json!({ "timeRange": { "from": bad } })).time_range.from,
                None,
                "{bad}"
            );
        }
        for good in [
            "2024-02-29",
            "2000-02-29",
            "2026-01-31",
            "2026-04-30",
            "2026-12-31",
        ] {
            assert_eq!(
                v(json!({ "timeRange": { "from": good } }))
                    .time_range
                    .from
                    .as_deref(),
                Some(good),
                "{good}"
            );
        }
        assert_eq!(
            v(json!({ "timeRange": ["2026-08-01"] })).time_range,
            TimeRange::default()
        );
    }

    #[test]
    fn integral_floats_count_as_ids() {
        let q = validate_parsed_query(
            &serde_json::from_str(r#"{"selfChampionIds":[51.0, 51, 64.5]}"#).unwrap(),
            &champs(),
            &queues(),
        );
        assert_eq!(q.self_champion_ids, vec![51]);
    }

    #[test]
    fn clamps_drop_future_dates() {
        let mut q = v(json!({ "timeRange": { "from": "2020-01-01", "to": "2999-12-31" } }));
        apply_clamps(&mut q, "to 在未来", "2026-09-01");
        assert_eq!(
            q.time_range,
            TimeRange {
                from: Some("2020-01-01".into()),
                to: None
            }
        );
        let mut q = v(json!({ "timeRange": { "from": "2999-01-01", "to": "2999-12-31" } }));
        apply_clamps(&mut q, "from 在未来", "2026-09-01");
        assert_eq!(q.time_range, TimeRange::default());
    }

    #[test]
    fn clamps_need_a_position_word() {
        let mut q = v(json!({ "selfChampionIds": [51], "selfPositions": ["TOP"] }));
        apply_clamps(&mut q, "上周我玩女警的大乱斗", "2026-09-01");
        assert!(q.self_positions.is_empty());
        let mut q = v(json!({ "selfPositions": ["JUNGLE"] }));
        apply_clamps(&mut q, "我打野赢的那把", "2026-09-01");
        assert_eq!(q.self_positions, vec!["JUNGLE".to_string()]);
    }

    #[test]
    fn position_word_detection() {
        for yes in ["我玩ad的", "ADC 位", "我打 aD", "辅助", "射手"] {
            assert!(has_position_word(yes), "{yes}");
        }
        for no in ["我玩亚索", "ａｄ", "a d", "大乱斗"] {
            assert!(!has_position_word(no), "{no}");
        }
    }
}
