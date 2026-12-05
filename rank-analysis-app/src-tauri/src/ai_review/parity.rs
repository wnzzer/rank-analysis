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

fn parse<T: serde::de::DeserializeOwned>(v: &Value, what: &str) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| format!("{what} 解析失败: {e}"))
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
    let expected = &g["expected"];
    let mut diffs: Vec<String> = Vec::new();
    if let Some(d) = first_json_diff(
        "attribution",
        &expected["attribution"],
        &serde_json::to_value(&att).map_err(|e| e.to_string())?,
    ) {
        diffs.push(d);
    }
    let facts = build_entity_facts(&an.snapshot, an.timeline.as_ref());
    if let Some(d) = first_json_diff(
        "entities",
        &expected["entities"],
        &serde_json::to_value(&facts).map_err(|e| e.to_string())?,
    ) {
        diffs.push(d);
    }
    let m = PromptMaterial {
        snapshot: &an.snapshot,
        timeline: an.timeline.as_ref(),
        profiles: &profiles,
    };
    for (i, c) in expected["cases"]
        .as_array()
        .ok_or("expected.cases 缺失")?
        .iter()
        .enumerate()
    {
        let mode = if c["mode"] == "player" {
            ReviewMode::Player
        } else {
            ReviewMode::Overview
        };
        let pid = c["participantId"].as_i64();
        let label = format!(
            "cases[{i}]({}/{})",
            c["mode"].as_str().unwrap_or("?"),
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
            &c["visibleCardIds"],
            &serde_json::to_value(&visible).unwrap(),
        ) {
            diffs.push(d);
        }
        let user = build_user_prompt(&att, &m, mode, pid, &[]);
        if let Some(d) = first_text_diff(c["user"].as_str().unwrap_or(""), &user) {
            diffs.push(format!("{label}.user {d}"));
        }
        if let Some(d) = first_text_diff(c["system"].as_str().unwrap_or(""), STAGE2_SYSTEM_PROMPT) {
            diffs.push(format!("{label}.system {d}"));
        }
        if let Some(d) = first_json_diff(
            &format!("{label}.allowedNumbers"),
            &c["allowedNumbers"],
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
    for (name, c) in g["contexts"].as_object().ok_or("contexts 缺失")? {
        let entities: Option<MisattributionMaterial> = if c["entities"].is_null() {
            None
        } else {
            Some(parse(&c["entities"], "entities")?)
        };
        contexts.insert(
            name.clone(),
            CleanContext {
                verdicts: parse::<Vec<SectionVerdict>>(&c["verdicts"], "verdicts")?,
                allowed: parse::<Vec<f64>>(&c["allowedNumbers"], "allowedNumbers")?,
                cards: parse::<Vec<TimelineCard>>(&c["cards"], "cards")?,
                entities,
            },
        );
    }
    let mut diffs = Vec::new();
    for c in g["cases"].as_array().ok_or("cases 缺失")? {
        let id = c["id"].as_str().unwrap_or("?");
        let ctx = contexts
            .get(c["context"].as_str().unwrap_or(""))
            .ok_or(format!("{id}: 未知上下文"))?;
        let md = c["markdown"].as_str().unwrap_or("");
        if let Some(d) =
            first_text_diff(c["expected"].as_str().unwrap_or(""), &clean_report(md, ctx))
        {
            diffs.push(format!("{id} 整段 {d}"));
        }
        for chunk in c["chunks"].as_array().into_iter().flatten() {
            let scheme = chunk["scheme"].as_str().unwrap_or("?");
            for p in chunk["prefixes"].as_array().into_iter().flatten() {
                let len = p["len"].as_u64().unwrap_or(0) as usize;
                let prefix: String = md.chars().take(len).collect();
                if let Some(d) = first_text_diff(
                    p["expected"].as_str().unwrap_or(""),
                    &clean_report(&prefix, ctx),
                ) {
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
        }
    }
}
