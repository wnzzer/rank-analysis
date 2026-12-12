//! # 阶段 1 / 阶段 2 输出校验（TS `tagSuggest/validator.ts` + `types.ts` 的白名单）
//!
//! 阶段 1：候选 metric 白名单、好 / 坏候选各 ≥ 4 个；阶段 2：名字 2–7 字、永久禁用词，
//! 不合法的命名条目静默丢弃。候选对象原样保留（`good_raw` / `bad_raw`）供阶段 2 提示词使用（计划决定 12）。

use super::jsjson::JsJson;
use crate::match_analysis::js::{js_is_space, js_trim};

/// 候选 metric 白名单（TS `ALLOWED_METRICS`）
pub const ALLOWED_METRICS: [&str; 15] = [
    "kda",
    "kills",
    "deaths",
    "damage",
    "dpm",
    "gold",
    "gpm",
    "cs",
    "csm",
    "killParticipation",
    "damageShare",
    "damageTakenShare",
    "wardScore",
    "multiKillsMax",
    "streak",
];

/// TS `isAllowedMetric`
pub fn is_allowed_metric(s: &str) -> bool {
    ALLOWED_METRICS.contains(&s)
}

/// 永久禁用的俗套名（子串命中即丢）
pub const PERMANENT_BANNED_NAMES: [&str; 4] = ["送葬人", "carry王", "演员王", "送人头"];

const MIN_CANDIDATES: usize = 4;
const NAME_MIN_LEN: usize = 2;
const NAME_MAX_LEN: usize = 7;
const VALID_OPERATORS: [&str; 6] = [">", ">=", "<", "<=", "==", "!="];
const VALID_STREAK_DIRECTIONS: [&str; 2] = ["win", "loss"];

/// 一条候选（拼条件用到的字段；数字保持 JS number）
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub metric: String,
    pub queue_ids: Vec<f64>,
    /// 数值型 metric 为运算符；`streak` 为 `win` / `loss`
    pub direction: String,
    pub threshold: f64,
    pub count_min: f64,
}

/// 阶段 1 结果
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSummary {
    pub style_summary: String,
    pub good_candidates: Vec<Candidate>,
    pub bad_candidates: Vec<Candidate>,
    /// 模型给的 `goodCandidates` 数组原样（键序 / 多余字段都保留）
    pub good_raw: JsJson,
    pub bad_raw: JsJson,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NamingEntry {
    pub id: String,
    pub name: String,
    pub desc: String,
}

/// 阶段 2 结果
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NamingResult {
    pub good: Vec<NamingEntry>,
    pub bad: Vec<NamingEntry>,
    pub skipped: Vec<String>,
}

/// TS `/```(?:json)?\s*([\s\S]*?)\s*```/i` 的捕获组（线性实现）
///
/// 最左匹配：第一个 ``` 之后只要还有另一个 ``` 就在此匹配；可选的 `json`（ASCII 不分大小写）贪婪取，
/// 随后的空白全跳过；捕获到下一个 ``` 为止并去掉其前的空白。
fn fenced_body(s: &str) -> Option<&str> {
    let open = s.find("```")?;
    s[open + 3..].find("```")?;
    let mut start = open + 3;
    if s[start..]
        .get(..4)
        .is_some_and(|w| w.eq_ignore_ascii_case("json"))
    {
        start += 4;
    }
    let rest = &s[start..];
    start += rest.len() - rest.trim_start_matches(js_is_space).len();
    let close = start + s[start..].find("```")?;
    Some(s[start..close].trim_end_matches(js_is_space))
}

/// TS `stripJsonFences`：trim → 取围栏内容（若有）→ 取第一个 `{` 到最后一个 `}`（若有）
pub fn strip_json_fences(raw: &str) -> &str {
    let trimmed = js_trim(raw);
    let candidate = fenced_body(trimmed).unwrap_or(trimmed);
    match (candidate.find('{'), candidate.rfind('}')) {
        (Some(s), Some(e)) if e > s => &candidate[s..=e],
        _ => candidate,
    }
}

fn try_parse(raw: &str) -> Result<JsJson, String> {
    JsJson::parse(strip_json_fences(raw)).map_err(|e| format!("JSON parse failed: {e}"))
}

fn all_numbers(v: Option<&JsJson>) -> Option<Vec<f64>> {
    v?.as_array()?.iter().map(JsJson::as_f64).collect()
}

fn all_strings(v: Option<&JsJson>) -> bool {
    v.and_then(JsJson::as_array)
        .is_some_and(|a| a.iter().all(|x| x.as_str().is_some()))
}

fn is_mode_breakdown(v: &JsJson) -> bool {
    all_numbers(v.get("queueIds")).is_some()
        && v.get("queueName").and_then(JsJson::as_str).is_some()
        && all_strings(v.get("winSignals"))
        && all_strings(v.get("lossSignals"))
        && v.get("sampleSize").and_then(JsJson::as_f64).is_some()
}

/// TS `isCandidate` + 取字段
fn candidate_of(v: &JsJson) -> Option<Candidate> {
    let id = v.get("id")?.as_str().filter(|s| !s.is_empty())?;
    let metric = v.get("metric")?.as_str().filter(|m| is_allowed_metric(m))?;
    let queue_ids = all_numbers(v.get("queueIds"))?;
    let direction = v.get("direction")?.as_str()?;
    let direction_ok = if metric == "streak" {
        VALID_STREAK_DIRECTIONS.contains(&direction)
    } else {
        VALID_OPERATORS.contains(&direction)
    };
    if !direction_ok {
        return None;
    }
    let threshold = v.get("threshold")?.as_f64()?;
    let count_min = v.get("countMin")?.as_f64().filter(|c| *c >= 1.0)?;
    v.get("evidence")?.as_str()?;
    if !all_strings(v.get("vibe")) {
        return None;
    }
    Some(Candidate {
        id: id.to_string(),
        metric: metric.to_string(),
        queue_ids,
        direction: direction.to_string(),
        threshold,
        count_min,
    })
}

/// 解析并校验阶段 1 输出（TS `parseStage1`；错误文本只用于区分，不展示）
pub fn parse_stage1(raw: &str) -> Result<ProfileSummary, String> {
    let root = try_parse(raw)?;
    if !matches!(root, JsJson::Obj(_)) {
        return Err("Stage 1 root is not an object".into());
    }
    let style = root
        .get("styleSummary")
        .and_then(JsJson::as_str)
        .ok_or("styleSummary missing or not a string")?;
    let modes = root
        .get("modeBreakdown")
        .and_then(JsJson::as_array)
        .ok_or("modeBreakdown missing or not an array")?;
    if !modes.iter().all(is_mode_breakdown) {
        return Err("modeBreakdown entry invalid".into());
    }
    let good = root
        .get("goodCandidates")
        .and_then(JsJson::as_array)
        .filter(|a| a.len() >= MIN_CANDIDATES)
        .ok_or_else(|| format!("goodCandidates must be ≥ {MIN_CANDIDATES}"))?;
    let bad = root
        .get("badCandidates")
        .and_then(JsJson::as_array)
        .filter(|a| a.len() >= MIN_CANDIDATES)
        .ok_or_else(|| format!("badCandidates must be ≥ {MIN_CANDIDATES}"))?;
    let good_candidates = good
        .iter()
        .map(candidate_of)
        .collect::<Option<Vec<_>>>()
        .ok_or("goodCandidate entry invalid")?;
    let bad_candidates = bad
        .iter()
        .map(candidate_of)
        .collect::<Option<Vec<_>>>()
        .ok_or("badCandidate entry invalid")?;
    Ok(ProfileSummary {
        style_summary: style.to_string(),
        good_candidates,
        bad_candidates,
        good_raw: JsJson::Arr(good.to_vec()),
        bad_raw: JsJson::Arr(bad.to_vec()),
    })
}

/// TS `isNamingEntry` + 去首尾空白
fn naming_entry(v: &JsJson) -> Option<NamingEntry> {
    let id = v.get("id")?.as_str().filter(|s| !s.is_empty())?;
    let name = js_trim(v.get("name")?.as_str()?);
    let len = name.chars().count();
    if !(NAME_MIN_LEN..=NAME_MAX_LEN).contains(&len)
        || PERMANENT_BANNED_NAMES.iter().any(|b| name.contains(b))
    {
        return None;
    }
    let desc = js_trim(v.get("desc")?.as_str()?);
    if desc.is_empty() {
        return None;
    }
    Some(NamingEntry {
        id: id.to_string(),
        name: name.to_string(),
        desc: desc.to_string(),
    })
}

/// 解析并校验阶段 2 输出（TS `parseStage2`）：只有 JSON 不可解析或 good / bad 不是数组才失败
pub fn parse_stage2(raw: &str) -> Result<NamingResult, String> {
    let root = try_parse(raw)?;
    if !matches!(root, JsJson::Obj(_)) {
        return Err("Stage 2 root is not an object".into());
    }
    let good = root
        .get("good")
        .and_then(JsJson::as_array)
        .ok_or("good must be an array")?;
    let bad = root
        .get("bad")
        .and_then(JsJson::as_array)
        .ok_or("bad must be an array")?;
    let skipped = root
        .get("skipped")
        .and_then(JsJson::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(NamingResult {
        good: good.iter().filter_map(naming_entry).collect(),
        bad: bad.iter().filter_map(naming_entry).collect(),
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn good_candidate() -> Value {
        json!({ "id": "g1", "metric": "kda", "queueIds": [420, 440], "direction": ">=", "threshold": 4.5,
                "countMin": 5, "evidence": "排位 KDA≥4.5 共 6 局", "vibe": ["carry"] })
    }

    fn bad_candidate() -> Value {
        json!({ "id": "b1", "metric": "streak", "queueIds": [420, 440], "direction": "loss", "threshold": 0,
                "countMin": 3, "evidence": "近 3 场连败", "vibe": ["暮气"] })
    }

    fn with(base: Value, key: &str, v: Value) -> Value {
        let mut o = base;
        o[key] = v;
        o
    }

    fn four(base: Value, prefix: &str) -> Value {
        Value::Array(
            (1..=4)
                .map(|i| with(base.clone(), "id", json!(format!("{prefix}{i}"))))
                .collect(),
        )
    }

    fn profile(edit: impl FnOnce(&mut Value)) -> String {
        let mut p = json!({
            "styleSummary": "该玩家擅长野区控制",
            "modeBreakdown": [{ "queueIds": [420, 440], "queueName": "单双排位", "winSignals": ["KDA 高"],
                                "lossSignals": ["对线崩"], "sampleSize": 12 }],
            "goodCandidates": four(good_candidate(), "g"),
            "badCandidates": four(bad_candidate(), "b")
        });
        edit(&mut p);
        p.to_string()
    }

    fn naming(edit: impl FnOnce(&mut Value)) -> String {
        let mut n = json!({
            "good": [
                { "id": "g1", "name": "雕花匠", "desc": "排位 KDA≥4.5 至少 5 局" },
                { "id": "g2", "name": "夜枭", "desc": "大乱斗伤害高 至少 5 局" },
                { "id": "g3", "name": "佛系输出位", "desc": "排位高输出 至少 5 局" }
            ],
            "bad": [
                { "id": "b1", "name": "暮气", "desc": "排位近 3 场连败" },
                { "id": "b2", "name": "咸鱼", "desc": "大乱斗参团率低 至少 5 局" },
                { "id": "b3", "name": "翻车王", "desc": "排位高死亡 至少 5 局" }
            ],
            "skipped": ["g4", "b4"]
        });
        edit(&mut n);
        n.to_string()
    }

    fn three_good(first: Value) -> Value {
        json!([first, { "id": "g2", "name": "夜枭", "desc": "x" }, { "id": "g3", "name": "雕花匠", "desc": "x" }])
    }

    // ---- TS validator.spec · parseStage1 ----

    #[test]
    fn stage1_parses_valid_profile() {
        let p = parse_stage1(&profile(|_| {})).unwrap();
        assert_eq!((p.good_candidates.len(), p.bad_candidates.len()), (4, 4));
    }

    #[test]
    fn stage1_strips_json_fences() {
        assert!(parse_stage1(&format!("```json\n{}\n```", profile(|_| {}))).is_ok());
    }

    #[test]
    fn stage1_fails_on_non_json() {
        assert!(parse_stage1("hello world").is_err());
    }

    #[test]
    fn stage1_needs_four_good() {
        assert!(
            parse_stage1(&profile(|p| p["goodCandidates"] = json!([good_candidate()]))).is_err()
        );
    }

    #[test]
    fn stage1_needs_four_bad() {
        assert!(parse_stage1(&profile(|p| p["badCandidates"] = json!([bad_candidate()]))).is_err());
    }

    #[test]
    fn stage1_rejects_unknown_metric() {
        assert!(parse_stage1(&profile(
            |p| p["goodCandidates"][0]["metric"] = json!("bogus")
        ))
        .is_err());
    }

    #[test]
    fn stage1_needs_mode_breakdown() {
        assert!(parse_stage1(&profile(|p| {
            p.as_object_mut().unwrap().remove("modeBreakdown");
        }))
        .is_err());
    }

    #[test]
    fn stage1_accepts_streak_loss() {
        let p = parse_stage1(&profile(|_| {})).unwrap();
        assert_eq!(p.bad_candidates[0].direction, "loss");
    }

    #[test]
    fn stage1_rejects_operator_on_streak() {
        assert!(parse_stage1(&profile(
            |p| p["badCandidates"] = four(with(bad_candidate(), "direction", json!(">=")), "b")
        ))
        .is_err());
    }

    #[test]
    fn stage1_count_min_at_least_one() {
        assert!(parse_stage1(&profile(|p| p["goodCandidates"][0]["countMin"] = json!(0))).is_err());
    }

    #[test]
    fn stage1_rejects_exactly_three_good() {
        assert!(parse_stage1(&profile(|p| {
            p["goodCandidates"].as_array_mut().unwrap().pop();
        }))
        .is_err());
    }

    #[test]
    fn stage1_rejects_exactly_three_bad() {
        assert!(parse_stage1(&profile(|p| {
            p["badCandidates"].as_array_mut().unwrap().pop();
        }))
        .is_err());
    }

    #[test]
    fn stage1_accepts_count_min_one() {
        let p = parse_stage1(&profile(|p| p["goodCandidates"][0]["countMin"] = json!(1))).unwrap();
        assert_eq!(p.good_candidates[0].count_min, 1.0);
    }

    // ---- TS validator.spec · parseStage2 ----

    #[test]
    fn stage2_parses_valid_naming() {
        let n = parse_stage2(&naming(|_| {})).unwrap();
        assert_eq!((n.good.len(), n.bad.len()), (3, 3));
        assert_eq!(n.skipped, vec!["g4".to_string(), "b4".to_string()]);
    }

    #[test]
    fn banned_list_matches_spec() {
        for b in ["送葬人", "carry王", "演员王", "送人头"] {
            assert!(PERMANENT_BANNED_NAMES.contains(&b));
        }
    }

    #[test]
    fn stage2_drops_banned_substring() {
        let n = parse_stage2(&naming(|n| {
            n["good"] = three_good(json!({ "id": "g1", "name": "排位送葬人", "desc": "x" }))
        }))
        .unwrap();
        assert_eq!(n.good.len(), 2);
    }

    #[test]
    fn stage2_drops_too_short_name() {
        let n = parse_stage2(&naming(|n| {
            n["good"] = three_good(json!({ "id": "g1", "name": "王", "desc": "x" }))
        }))
        .unwrap();
        assert_eq!(n.good.len(), 2);
    }

    #[test]
    fn stage2_drops_too_long_name() {
        let n = parse_stage2(&naming(|n| {
            n["good"] = three_good(json!({ "id": "g1", "name": "排位顶级独行侠王", "desc": "x" }))
        }))
        .unwrap();
        assert_eq!(n.good.len(), 2);
    }

    #[test]
    fn stage2_keeps_seven_code_point_name() {
        // 𠮷 是辅助平面字符（UTF-16 占 2 个码元）：长度按码点数，同 TS `Array.from(name).length`
        for name in ["排位顶级独行侠", "𠮷排位顶级独行"] {
            let n = parse_stage2(&naming(|n| {
                n["good"] = three_good(json!({ "id": "g1", "name": name, "desc": "x" }))
            }))
            .unwrap();
            assert_eq!(n.good.len(), 3, "{name}");
            assert_eq!(n.good[0].name, name);
        }
    }

    #[test]
    fn stage2_drops_eight_code_point_name() {
        let n = parse_stage2(&naming(|n| {
            n["good"] = three_good(json!({ "id": "g1", "name": "𠮷排位顶级独行侠", "desc": "x" }))
        }))
        .unwrap();
        assert_eq!(n.good.len(), 2);
    }

    #[test]
    fn stage2_drops_empty_desc() {
        let n = parse_stage2(&naming(|n| {
            n["good"] = three_good(json!({ "id": "g1", "name": "雕花匠", "desc": "" }))
        }))
        .unwrap();
        assert_eq!(n.good.len(), 2);
    }

    #[test]
    fn stage2_fails_on_non_json() {
        assert!(parse_stage2("definitely not json").is_err());
    }

    #[test]
    fn stage2_fails_when_good_not_array() {
        assert!(parse_stage2(r#"{"good":{},"bad":[],"skipped":[]}"#).is_err());
    }

    #[test]
    fn stage2_strips_json_fences() {
        assert!(parse_stage2(&format!("```json\n{}\n```", naming(|_| {}))).is_ok());
    }

    #[test]
    fn stage2_missing_skipped_is_empty() {
        let n = parse_stage2(&naming(|n| {
            n.as_object_mut().unwrap().remove("skipped");
        }))
        .unwrap();
        assert!(n.skipped.is_empty());
    }

    // ---- TS types.spec（其余 7 条是 TS 类型编译断言，由 Rust 类型系统代替） ----

    #[test]
    fn allowed_metrics_whitelist() {
        assert_eq!(ALLOWED_METRICS.len(), 15);
        for m in [
            "kda",
            "kills",
            "deaths",
            "damage",
            "dpm",
            "gold",
            "gpm",
            "cs",
            "csm",
            "killParticipation",
            "damageShare",
            "damageTakenShare",
            "wardScore",
            "multiKillsMax",
            "streak",
        ] {
            assert!(ALLOWED_METRICS.contains(&m), "{m}");
        }
    }

    #[test]
    fn is_allowed_metric_narrows() {
        assert!(is_allowed_metric("kda"));
        assert!(!is_allowed_metric("bogus"));
    }

    // ---- 口径补充 ----

    #[test]
    fn fence_body_follows_js_regex() {
        assert_eq!(
            strip_json_fences("前言\n```JSON\n  {\"a\":1}  \n```\n后记"),
            "{\"a\":1}"
        );
        assert_eq!(fenced_body("``````"), Some(""));
        assert_eq!(fenced_body("````x```"), Some("`x"));
        assert_eq!(fenced_body("```json```"), Some(""));
        assert_eq!(fenced_body("``` a ``` b ```"), Some("a"));
        assert_eq!(fenced_body("```只有开头"), None);
        assert_eq!(strip_json_fences("  } 反 { "), "} 反 {");
    }

    #[test]
    fn stage1_keeps_raw_candidates_verbatim() {
        let raw = profile(|p| {
            p["goodCandidates"][0]["extra"] = json!({ "k": [1, 2.5] });
        });
        let p = parse_stage1(&raw).unwrap();
        let first = &p.good_raw.as_array().unwrap()[0];
        assert!(first.get("extra").is_some(), "多余字段保留");
        assert_eq!(p.good_candidates[0].threshold, 4.5);
        assert_eq!(p.good_candidates[0].queue_ids, vec![420.0, 440.0]);
    }

    #[test]
    fn stage2_trims_name_and_desc() {
        let n =
            parse_stage2(r#"{"good":[{"id":"g1","name":" 雕花匠 ","desc":"  描述 "}],"bad":[]}"#)
                .unwrap();
        assert_eq!(
            n.good[0],
            NamingEntry {
                id: "g1".into(),
                name: "雕花匠".into(),
                desc: "描述".into()
            }
        );
    }
}
