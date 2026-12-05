//! # AI 复盘对拍（只给 `examples/ai_review_parity.rs` 与测试用，子项目 2 删除）
//!
//! 黄金由 `scripts/parity/aiReviewGolden.eval.ts` 用现有 TS 生成，格式见计划 Task 8。
//! 比对没有登记表、没有容差：提示词 / 系统提示词 / 清洗结果逐字节；归因、实体事实、可见卡片编号、
//! 数字白名单严格 JSON 比较（键集合相同、数字按 f64 相等）。差异只报路径与行号，不带正文（个人黄金不外泄）。

use std::collections::HashMap;

use serde_json::Value;

use super::grounding::misattribution::MisattributionMaterial;
use super::grounding::postprocess::SectionVerdict;
use super::grounding::{clean_report, extract_numbers, CleanContext};
use super::prompt::attribution::build_scored_attribution;
use super::prompt::profile::RecentProfile;
use super::prompt::{build_user_prompt, PromptMaterial, STAGE2_SYSTEM_PROMPT};
use super::AI_REVIEW_FIXES;
use crate::ai_review::grounding::misattribution::build_entity_facts;
use crate::lcu::api::timeline::SlimTimeline;
use crate::match_analysis::input::LcuGame;
use crate::match_analysis::scoring::baseline::DEFAULT_SCORING_DATA;
use crate::match_analysis::timeline::{visible_cards, ReviewMode, TimelineCard};
use crate::match_analysis::{analyze_with, from_lcu, NameTable};

/// 黄金格式版本（与生成器 `VERSION` 同步）
pub const GOLDEN_VERSION: u64 = 1;

/// 严格 JSON 比较，返回第一处差异的路径
pub fn first_json_diff(path: &str, expected: &Value, actual: &Value) -> Option<String> {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            if e.len() != a.len() || e.keys().any(|k| !a.contains_key(k)) {
                return Some(format!("{path}（键集合不同）"));
            }
            e.iter()
                .find_map(|(k, ev)| first_json_diff(&format!("{path}.{k}"), ev, &a[k]))
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                return Some(format!("{path}（长度 {} ≠ {}）", e.len(), a.len()));
            }
            e.iter()
                .zip(a)
                .enumerate()
                .find_map(|(i, (ev, av))| first_json_diff(&format!("{path}[{i}]"), ev, av))
        }
        (Value::Number(e), Value::Number(a)) => {
            (e.as_f64() != a.as_f64()).then(|| path.to_string())
        }
        _ => (expected != actual).then(|| path.to_string()),
    }
}

/// 文本第一处不同所在的行（1 基）；相同为 `None`
pub fn first_text_diff(expected: &str, actual: &str) -> Option<String> {
    if expected == actual {
        return None;
    }
    let e: Vec<&str> = expected.split('\n').collect();
    let a: Vec<&str> = actual.split('\n').collect();
    let line = (0..e.len().max(a.len()))
        .find(|i| e.get(*i) != a.get(*i))
        .unwrap_or(0);
    Some(format!("第 {} 行", line + 1))
}

/// 解析子结构；错误只报字段名与错误类别，不带 serde 原文（可能引用个人黄金里的值）
fn parse<T: serde::de::DeserializeOwned>(v: &Value, what: &str) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| format!("{what} 解析失败（{:?}）", e.classify()))
}

/// 必填字段：缺失即错误（黄金残缺不能当作空值放过）
fn field<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a Value, String> {
    v.get(key).ok_or_else(|| format!("{what}.{key} 缺失"))
}

fn req_str<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a str, String> {
    field(v, key, what)?
        .as_str()
        .ok_or_else(|| format!("{what}.{key} 不是字符串"))
}

fn req_arr<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a Vec<Value>, String> {
    field(v, key, what)?
        .as_array()
        .ok_or_else(|| format!("{what}.{key} 不是数组"))
}

/// 比一份提示词黄金：返回全部差异（空 = 一致）
pub fn check_prompt_golden(g: &Value) -> Result<Vec<String>, String> {
    let input = &g["input"];
    let game: LcuGame = parse(&input["game"], "input.game")?;
    let slim: Option<SlimTimeline> = if input["slim"].is_null() {
        None
    } else {
        Some(parse(&input["slim"], "input.slim")?)
    };
    let champions: HashMap<i64, String> = input["championNames"]
        .as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let inp = from_lcu(
        &game,
        slim.as_ref(),
        &NameTable::new(champions),
        game.queried_puuid(),
    );
    let an = analyze_with(&inp, AI_REVIEW_FIXES);
    let att = build_scored_attribution(&an, &DEFAULT_SCORING_DATA);
    let mut profiles: HashMap<i64, RecentProfile> = HashMap::new();
    for p in &inp.players {
        if let Some(v) = input["profiles"].get(&p.puuid).filter(|v| !v.is_null()) {
            profiles.insert(p.participant_id, parse(v, "input.profiles")?);
        }
    }
    let expected = field(g, "expected", "golden")?;
    let cases = req_arr(expected, "cases", "expected")?;
    // 用例数必须是「玩家数 + 1」，且整局恰 1 份、每名玩家恰 1 份，防止删用例 / 清空用例后空跑通过
    if cases.len() != inp.players.len() + 1 {
        return Err(format!(
            "expected.cases 数量 {} ≠ 玩家数 {} + 1",
            cases.len(),
            inp.players.len()
        ));
    }
    let overview_n = cases
        .iter()
        .filter(|c| c.get("mode").and_then(Value::as_str) == Some("overview"))
        .count();
    if overview_n != 1 {
        return Err(format!("整局用例应恰有 1 份，实际 {overview_n}"));
    }
    for p in &inp.players {
        let n = cases
            .iter()
            .filter(|c| {
                c.get("mode").and_then(Value::as_str) == Some("player")
                    && c.get("participantId").and_then(Value::as_i64) == Some(p.participant_id)
            })
            .count();
        if n != 1 {
            return Err(format!(
                "参与者 {} 的单人用例应恰有 1 份，实际 {n}",
                p.participant_id
            ));
        }
    }
    let mut diffs: Vec<String> = Vec::new();
    if let Some(d) = first_json_diff(
        "attribution",
        field(expected, "attribution", "expected")?,
        &serde_json::to_value(&att).map_err(|e| e.to_string())?,
    ) {
        diffs.push(d);
    }
    let facts = build_entity_facts(&an.snapshot, an.timeline.as_ref());
    if let Some(d) = first_json_diff(
        "entities",
        field(expected, "entities", "expected")?,
        &serde_json::to_value(&facts).map_err(|e| e.to_string())?,
    ) {
        diffs.push(d);
    }
    let m = PromptMaterial {
        snapshot: &an.snapshot,
        timeline: an.timeline.as_ref(),
        profiles: &profiles,
    };
    for (i, c) in cases.iter().enumerate() {
        let case_what = format!("cases[{i}]");
        let mode_str = req_str(c, "mode", &case_what)?;
        let mode = match mode_str {
            "player" => ReviewMode::Player,
            "overview" => ReviewMode::Overview,
            _ => return Err(format!("{case_what}.mode 取值非法")),
        };
        let pid = c.get("participantId").and_then(Value::as_i64);
        if (mode == ReviewMode::Player) != pid.is_some() {
            return Err(format!("{case_what}.participantId 与 mode 不符"));
        }
        let expected_visible = field(c, "visibleCardIds", &case_what)?;
        let expected_user = req_str(c, "user", &case_what)?;
        let expected_system = req_str(c, "system", &case_what)?;
        let expected_numbers = field(c, "allowedNumbers", &case_what)?;
        if !expected_numbers.is_array() {
            return Err(format!("{case_what}.allowedNumbers 不是数组"));
        }
        let label = format!(
            "cases[{i}]({}/{})",
            mode_str,
            pid.map_or("-".to_string(), |p| p.to_string())
        );
        let visible: Option<Vec<String>> = an.timeline.as_ref().map(|t| {
            visible_cards(&t.cards, mode, pid, Some(&att.win_reason))
                .iter()
                .map(|c: &&TimelineCard| c.id.clone())
                .collect()
        });
        if let Some(d) = first_json_diff(
            &format!("{label}.visibleCardIds"),
            expected_visible,
            &serde_json::to_value(&visible).unwrap(),
        ) {
            diffs.push(d);
        }
        let user = build_user_prompt(&att, &m, mode, pid, &[]);
        if let Some(d) = first_text_diff(expected_user, &user) {
            diffs.push(format!("{label}.user {d}"));
        }
        if let Some(d) = first_text_diff(expected_system, STAGE2_SYSTEM_PROMPT) {
            diffs.push(format!("{label}.system {d}"));
        }
        if let Some(d) = first_json_diff(
            &format!("{label}.allowedNumbers"),
            expected_numbers,
            &serde_json::to_value(extract_numbers(&user)).unwrap(),
        ) {
            diffs.push(d);
        }
    }
    Ok(diffs)
}

/// 比一份后处理黄金（整段 + 每个逐块前缀）
pub fn check_postprocess_golden(g: &Value) -> Result<Vec<String>, String> {
    let mut contexts: HashMap<String, CleanContext> = HashMap::new();
    let ctx_obj = field(g, "contexts", "golden")?
        .as_object()
        .ok_or("contexts 不是对象")?;
    for (name, c) in ctx_obj {
        let entities: Option<MisattributionMaterial> =
            if field(c, "entities", "contexts")?.is_null() {
                None
            } else {
                Some(parse(&c["entities"], "entities")?)
            };
        contexts.insert(
            name.clone(),
            CleanContext {
                verdicts: parse::<Vec<SectionVerdict>>(
                    field(c, "verdicts", "contexts")?,
                    "verdicts",
                )?,
                allowed: parse::<Vec<f64>>(
                    field(c, "allowedNumbers", "contexts")?,
                    "allowedNumbers",
                )?,
                cards: parse::<Vec<TimelineCard>>(field(c, "cards", "contexts")?, "cards")?,
                entities,
            },
        );
    }
    let cases = req_arr(g, "cases", "golden")?;
    if cases.is_empty() {
        return Err("cases 为空".to_string());
    }
    let mut diffs = Vec::new();
    for (ci, c) in cases.iter().enumerate() {
        let what = format!("cases[{ci}]");
        let id = req_str(c, "id", &what)?;
        let ctx = contexts
            .get(req_str(c, "context", &what)?)
            .ok_or(format!("{id}: 未知上下文"))?;
        let md = req_str(c, "markdown", &what)?;
        let expected = req_str(c, "expected", &what)?;
        if let Some(d) = first_text_diff(expected, &clean_report(md, ctx)) {
            diffs.push(format!("{id} 整段 {d}"));
        }
        let chunks = req_arr(c, "chunks", &what)?;
        if chunks.is_empty() {
            return Err(format!("{what}.chunks 为空"));
        }
        for chunk in chunks {
            let scheme = req_str(chunk, "scheme", &what)?;
            let prefixes = req_arr(chunk, "prefixes", &what)?;
            if prefixes.is_empty() {
                return Err(format!("{what} 的 {scheme} 前缀列表为空"));
            }
            for p in prefixes {
                let len = field(p, "len", &what)?
                    .as_u64()
                    .ok_or_else(|| format!("{what}.len 不是非负整数"))?
                    as usize;
                let want = req_str(p, "expected", &what)?;
                let prefix: String = md.chars().take(len).collect();
                if let Some(d) = first_text_diff(want, &clean_report(&prefix, ctx)) {
                    diffs.push(format!("{id} {scheme}@{len} {d}"));
                    break;
                }
            }
        }
    }
    Ok(diffs)
}

/// 按 `kind` 分派；版本不符为错误
pub fn check_golden(g: &Value) -> Result<Vec<String>, String> {
    if g["version"].as_u64() != Some(GOLDEN_VERSION) {
        return Err(format!("黄金版本不是 {GOLDEN_VERSION}"));
    }
    match g["kind"].as_str() {
        Some("ai-review-prompt") => check_prompt_golden(g),
        Some("ai-review-postprocess") => check_postprocess_golden(g),
        other => Err(format!("未知 kind: {other:?}")),
    }
}

/// 匿名黄金（可打印文件名与正文差异）：回归局、合成局、后处理
///
/// 约定：个人对局的黄金（文件名是 gameId 等）绝不能以 `regression*`、`synthetic*`、`postprocess*` 命名，
/// 否则会被当作匿名而被打印。
pub fn is_anonymous(stem: &str) -> bool {
    stem.starts_with("regression") || stem.starts_with("synthetic") || stem == "postprocess"
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_diff_is_strict_on_keys_and_exact_on_numbers() {
        assert_eq!(
            first_json_diff(
                "r",
                &json!({ "a": 1, "b": [1.5] }),
                &json!({ "a": 1.0, "b": [1.5] })
            ),
            None
        );
        assert!(first_json_diff("r", &json!({ "a": 1 }), &json!({ "a": 1, "b": null })).is_some());
        assert!(first_json_diff("r", &json!([0.1]), &json!([0.10000000000000002])).is_some());
        assert_eq!(
            first_json_diff("r", &json!({ "x": "s" }), &json!({ "x": "t" })).as_deref(),
            Some("r.x")
        );
    }

    #[test]
    fn text_diff_reports_line_only() {
        assert_eq!(first_text_diff("a\nb", "a\nb"), None);
        assert_eq!(
            first_text_diff("a\nb\nc", "a\nX\nc").as_deref(),
            Some("第 2 行")
        );
        assert_eq!(first_text_diff("a", "a\n").as_deref(), Some("第 2 行"));
    }

    fn load(name: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/ai-review")
            .join(format!("{name}.golden.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// 变异后的黄金必须被判为错误（Err）或有差异，绝不能「空跑通过」
    fn assert_rejected(g: &Value, why: &str) {
        match check_golden(g) {
            Err(_) => {}
            Ok(diffs) => assert!(!diffs.is_empty(), "变异未被发现：{why}"),
        }
    }

    #[test]
    fn committed_goldens_match_byte_for_byte() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ai-review");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("黄金目录")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with(".golden.json"))
            .collect();
        files.sort();
        assert_eq!(files.len(), 7, "入库黄金应为 7 份");
        let (mut prompt_files, mut prompt_cases) = (0, 0);
        let (mut pp_cases, mut pp_prefixes) = (0, 0);
        for f in files {
            let g: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            let diffs = check_golden(&g).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
            assert!(
                diffs.is_empty(),
                "{}: {:?}",
                f.display(),
                &diffs[..diffs.len().min(5)]
            );
            if g["kind"] == "ai-review-prompt" {
                prompt_files += 1;
                prompt_cases += g["expected"]["cases"].as_array().unwrap().len();
            } else {
                let cases = g["cases"].as_array().unwrap();
                pp_cases += cases.len();
                for c in cases {
                    for ch in c["chunks"].as_array().unwrap() {
                        pp_prefixes += ch["prefixes"].as_array().unwrap().len();
                    }
                }
            }
        }
        assert_eq!(prompt_files, 6);
        assert_eq!(prompt_cases, 6 * 11);
        assert!(pp_cases >= 20, "后处理用例 {pp_cases}");
        assert!(pp_prefixes >= 200, "后处理前缀 {pp_prefixes}");
    }

    #[test]
    fn prompt_golden_rejects_hollow_or_partial() {
        let base = load("regression-a");
        assert!(check_golden(&base).unwrap().is_empty());

        let mut g = base.clone();
        g["expected"]["cases"].as_array_mut().unwrap().pop();
        assert_rejected(&g, "删一个用例");

        let mut g = base.clone();
        g["expected"]["cases"] = json!([]);
        assert_rejected(&g, "cases 清空");

        // 重复一个用例顶替另一个：数量不变但覆盖不全
        let mut g = base.clone();
        let arr = g["expected"]["cases"].as_array_mut().unwrap();
        let dup = arr[1].clone();
        let last = arr.len() - 1;
        arr[last] = dup;
        assert_rejected(&g, "用例重复、覆盖缺失");

        // 把整局用例换成单人用例
        let mut g = base.clone();
        g["expected"]["cases"][0]["mode"] = json!("player");
        assert_rejected(&g, "无整局用例");

        for key in ["system", "user", "allowedNumbers", "mode", "visibleCardIds"] {
            let mut g = base.clone();
            g["expected"]["cases"][1]
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert_rejected(&g, key);
        }
        for key in ["attribution", "entities"] {
            let mut g = base.clone();
            g["expected"].as_object_mut().unwrap().remove(key);
            assert_rejected(&g, key);
        }
    }

    #[test]
    fn postprocess_golden_rejects_hollow_or_partial() {
        let base = load("postprocess");
        assert!(check_golden(&base).unwrap().is_empty());

        let mut g = base.clone();
        g["cases"] = json!([]);
        assert_rejected(&g, "cases 清空");

        let mut g = base.clone();
        for c in g["cases"].as_array_mut().unwrap() {
            c.as_object_mut().unwrap().remove("chunks");
        }
        assert_rejected(&g, "所有 chunks 删除");

        for key in ["markdown", "expected", "chunks", "id", "context"] {
            let mut g = base.clone();
            g["cases"][0].as_object_mut().unwrap().remove(key);
            assert_rejected(&g, key);
        }

        let mut g = base.clone();
        g["cases"][0]["chunks"] = json!([]);
        assert_rejected(&g, "chunks 为空数组");

        let mut g = base.clone();
        g["cases"][0]["chunks"][0]["prefixes"] = json!([]);
        assert_rejected(&g, "prefixes 为空数组");

        for key in ["len", "expected"] {
            let mut g = base.clone();
            g["cases"][0]["chunks"][0]["prefixes"][0]
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert_rejected(&g, key);
        }
    }
}
