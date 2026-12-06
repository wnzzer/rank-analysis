//! # 汇总与通过线（TS `scripts/ai-eval/summary.eval.ts` 移植）
//!
//! `results/*.jsonl` → 每个变体一组指标 → `summary.md`（表格 + 门槛）。`summary.md` 与 TS 逐字节一致；
//! 失败行与坏行数由调用方打印，不进 md（计划决定 6）。

use std::cmp::Ordering;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use super::metrics::{
    bogus_tag_count, citation_errors, fabricated_number_rate, label_agreement, percentile,
    rendered_citation_errors, score_jargon_count, specificity, uncited_process_sentences,
    CitationTally, Fabricated, Specificity,
};
use super::results::{load_rows, results_file, variant_names, ResultRow};
use crate::match_analysis::js::js_to_fixed;

/// 一个变体的指标（顺序同 TS `summarize` 返回对象，即表格行序）
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VariantStats {
    pub n: f64,
    pub ok_rows: f64,
    pub empty_outputs: f64,
    pub fabricated_rate: f64,
    pub raw_citation_error_rate: f64,
    pub rendered_citation_error_rate: f64,
    pub uncited_process_per_doc: f64,
    pub bogus_tags_per_doc: f64,
    pub score_jargon_per_doc: f64,
    pub distinct_cards_per_doc: f64,
    pub advice_cited_ratio: f64,
    pub stage1_fail_rate: f64,
    pub stage2_fail_rate: f64,
    pub stage1_retry_rate: f64,
    pub label_agreement: f64,
    pub win_reason_cited_ratio: f64,
    pub p50_ms: f64,
    pub p90_ms: f64,
    pub avg_prompt_chars: f64,
}

impl VariantStats {
    /// `(TS 键名, 值)`，顺序同 TS
    pub fn entries(&self) -> [(&'static str, f64); 19] {
        [
            ("n", self.n),
            ("okRows", self.ok_rows),
            ("emptyOutputs", self.empty_outputs),
            ("fabricatedRate", self.fabricated_rate),
            ("rawCitationErrorRate", self.raw_citation_error_rate),
            (
                "renderedCitationErrorRate",
                self.rendered_citation_error_rate,
            ),
            ("uncitedProcessPerDoc", self.uncited_process_per_doc),
            ("bogusTagsPerDoc", self.bogus_tags_per_doc),
            ("scoreJargonPerDoc", self.score_jargon_per_doc),
            ("distinctCardsPerDoc", self.distinct_cards_per_doc),
            ("adviceCitedRatio", self.advice_cited_ratio),
            ("stage1FailRate", self.stage1_fail_rate),
            ("stage2FailRate", self.stage2_fail_rate),
            ("stage1RetryRate", self.stage1_retry_rate),
            ("labelAgreement", self.label_agreement),
            ("winReasonCitedRatio", self.win_reason_cited_ratio),
            ("p50Ms", self.p50_ms),
            ("p90Ms", self.p90_ms),
            ("avgPromptChars", self.avg_prompt_chars),
        ]
    }
}

/// TS `/\[(T|F)\d+\]/`
static WIN_REASON_CITE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(T|F)[0-9]+\]").expect("合法正则"));

/// 分母为 0 时为 NaN（门槛显示 n/a 而不是空判通过）
fn ratio(num: f64, den: f64) -> f64 {
    if den > 0.0 {
        num / den
    } else {
        f64::NAN
    }
}

/// 从 0 起左折叠（同 JS `reduce((s, x) => s + x, 0)`；std `sum` 空集为 -0.0）
fn fsum(it: impl Iterator<Item = f64>) -> f64 {
    it.fold(0.0, |s, x| s + x)
}

/// 一个变体的全部指标（TS `summarize`）
pub fn summarize(rows: &[ResultRow]) -> VariantStats {
    let ok: Vec<&ResultRow> = rows
        .iter()
        .filter(|r| r.ok && !r.output_str().is_empty())
        .collect();
    let n_ok = ok.len() as f64;
    let fab: Vec<Fabricated> = ok
        .iter()
        .map(|r| fabricated_number_rate(r.output_str(), r.prompt_str()))
        .collect();
    let cit: Vec<CitationTally> = ok
        .iter()
        .map(|r| citation_errors(r.output_str(), r.cards_slice()))
        .collect();
    let rendered: Vec<CitationTally> = ok
        .iter()
        .map(|r| rendered_citation_errors(r.output_str(), r.cards_slice()))
        .collect();
    let spec: Vec<Specificity> = ok.iter().map(|r| specificity(r.output_str())).collect();
    let overview: Vec<&ResultRow> = rows.iter().filter(|r| r.mode == "overview").collect();
    let attribution_stage = |r: &ResultRow| r.stage.as_deref() == Some("attribution");
    let s1_fail = overview
        .iter()
        .filter(|r| !r.ok && attribution_stage(r))
        .count();
    // Stage 1 成功的行；其中 ok:false 即 Stage 2 失败
    let s1_passed: Vec<&ResultRow> = rows.iter().filter(|r| !attribution_stage(r)).collect();
    let s2_fail = s1_passed.iter().filter(|r| !r.ok).count();
    // 同 JS Map：按首次出现的 gameId 排，组内按文件顺序
    let mut runs_by_game: Vec<(i64, Vec<&ResultRow>)> = Vec::new();
    for &r in overview.iter().filter(|r| r.ok && r.attribution.is_some()) {
        match runs_by_game.iter_mut().find(|(g, _)| *g == r.game_id) {
            Some((_, rs)) => rs.push(r),
            None => runs_by_game.push((r.game_id, vec![r])),
        }
    }
    let agreements: Vec<f64> = runs_by_game
        .iter()
        .filter(|(_, rs)| rs.len() >= 2)
        .map(|(_, rs)| label_agreement(&rs[0].votes(), &rs[1].votes()))
        .collect();
    let with_tl: Vec<&ResultRow> = overview
        .iter()
        .copied()
        .filter(|r| r.ok && !r.cards_slice().is_empty())
        .collect();
    let latency: Vec<f64> = ok
        .iter()
        .map(|r| r.s1_ms.unwrap_or(0.0) + r.s2_ms.unwrap_or(0.0))
        .collect();
    VariantStats {
        n: rows.len() as f64,
        ok_rows: n_ok,
        empty_outputs: rows
            .iter()
            .filter(|r| r.ok && r.output_str().is_empty())
            .count() as f64,
        fabricated_rate: ratio(
            fsum(fab.iter().map(|f| f.fabricated as f64)),
            fsum(fab.iter().map(|f| f.total as f64)),
        ),
        raw_citation_error_rate: ratio(
            fsum(cit.iter().map(|c| c.errors as f64)),
            fsum(cit.iter().map(|c| c.total as f64)),
        ),
        rendered_citation_error_rate: ratio(
            fsum(rendered.iter().map(|c| c.errors as f64)),
            fsum(rendered.iter().map(|c| c.total as f64)),
        ),
        uncited_process_per_doc: ratio(
            fsum(
                ok.iter()
                    .map(|r| uncited_process_sentences(r.output_str()) as f64),
            ),
            n_ok,
        ),
        bogus_tags_per_doc: ratio(
            fsum(ok.iter().map(|r| bogus_tag_count(r.output_str()) as f64)),
            n_ok,
        ),
        score_jargon_per_doc: ratio(
            fsum(ok.iter().map(|r| score_jargon_count(r.output_str()) as f64)),
            n_ok,
        ),
        distinct_cards_per_doc: ratio(fsum(spec.iter().map(|s| s.distinct_cards as f64)), n_ok),
        advice_cited_ratio: ratio(
            fsum(spec.iter().map(|s| s.advice_cited as f64)),
            fsum(spec.iter().map(|s| s.advice_total as f64)),
        ),
        stage1_fail_rate: ratio(s1_fail as f64, overview.len() as f64),
        stage2_fail_rate: ratio(s2_fail as f64, s1_passed.len() as f64),
        stage1_retry_rate: ratio(
            overview
                .iter()
                .filter(|r| r.s1_retried == Some(true))
                .count() as f64,
            overview.len() as f64,
        ),
        label_agreement: ratio(fsum(agreements.iter().copied()), agreements.len() as f64),
        win_reason_cited_ratio: ratio(
            with_tl
                .iter()
                .filter(|r| {
                    WIN_REASON_CITE
                        .is_match(r.attribution.as_ref().map_or("", |a| a.win_reason.as_str()))
                })
                .count() as f64,
            with_tl.len() as f64,
        ),
        p50_ms: if ok.is_empty() {
            f64::NAN
        } else {
            percentile(&latency, 50.0)
        },
        p90_ms: if ok.is_empty() {
            f64::NAN
        } else {
            percentile(&latency, 90.0)
        },
        avg_prompt_chars: ratio(fsum(ok.iter().map(|r| r.prompt_chars.unwrap_or(0.0))), n_ok),
    }
}

/// 表格数字（TS `fmt`）：有限数 |x| < 10 三位小数，否则整数；非有限为「—」
pub fn fmt_num(x: f64) -> String {
    if x.is_finite() {
        if x.abs() < 10.0 {
            js_to_fixed(x, 3)
        } else {
            js_to_fixed(x, 0)
        }
    } else {
        "—".to_string()
    }
}

/// 注：ASCII 标点按码点序，与 ICU 标点序不完全一致；变体名限定字母数字（计划决定 7），不受影响。
/// ICU 根排序（Node `localeCompare` 无参）在 ASCII 字母数字上的复刻：主键（标点 < 数字 < 字母，字母不分大小写），
/// 主键全同再比大小写（小写在前），最后按码点（计划决定 7）
fn locale_compare(a: &str, b: &str) -> Ordering {
    fn primary(c: char) -> (u8, u32) {
        if c.is_ascii_digit() {
            (1, c as u32)
        } else if c.is_ascii_alphabetic() {
            (2, c.to_ascii_lowercase() as u32)
        } else if c.is_ascii() {
            (0, c as u32)
        } else {
            (3, c as u32)
        }
    }
    let pa: Vec<(u8, u32)> = a.chars().map(primary).collect();
    let pb: Vec<(u8, u32)> = b.chars().map(primary).collect();
    pa.cmp(&pb)
        .then_with(|| {
            for (x, y) in a.chars().zip(b.chars()) {
                if x != y && x.is_ascii_lowercase() != y.is_ascii_lowercase() {
                    return if x.is_ascii_lowercase() {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    };
                }
            }
            Ordering::Equal
        })
        .then_with(|| a.cmp(b))
}

/// 变体排序（TS：`V0` 最前，其余 `localeCompare`）
pub fn variant_order(a: &str, b: &str) -> Ordering {
    match (a == "V0", b == "V0") {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => locale_compare(a, b),
    }
}

/// 输入含 NaN（无成功样本）时为 n/a，而不是 ✅ / ❌
fn mark(inputs: &[f64], pass: bool) -> &'static str {
    if inputs.iter().any(|x| x.is_nan()) {
        "⚠️ n/a（无成功样本）"
    } else if pass {
        "✅"
    } else {
        "❌"
    }
}

/// 表格 + 门槛（TS `summary.md` 的拼法，逐字节一致）。`variants` 已排好序且非空，与 `stats` 一一对应
pub fn render_markdown(variants: &[String], stats: &[VariantStats]) -> String {
    let mut lines = vec![
        format!("| 指标 | {} |", variants.join(" | ")),
        format!("|---|{}|", vec!["---"; variants.len()].join("|")),
    ];
    for (i, (k, _)) in stats[0].entries().iter().enumerate() {
        let cells: Vec<String> = stats.iter().map(|s| fmt_num(s.entries()[i].1)).collect();
        lines.push(format!("| {k} | {} |", cells.join(" | ")));
    }
    let v0 = variants.iter().position(|v| v == "V0").map(|i| stats[i]);
    let gates: Vec<String> = match v0 {
        Some(v0) if v0.ok_rows != 0.0 => variants
            .iter()
            .zip(stats)
            .filter(|(v, _)| v.as_str() != "V0")
            .map(|(v, s)| {
                let checks = [
                    (
                        "编造数字率不高于V0",
                        mark(
                            &[s.fabricated_rate, v0.fabricated_rate],
                            s.fabricated_rate <= v0.fabricated_rate,
                        ),
                    ),
                    (
                        "引用错误率不高于2",
                        mark(
                            &[s.rendered_citation_error_rate],
                            s.rendered_citation_error_rate <= 0.02,
                        ),
                    ),
                    (
                        "无引用过程句每篇不超过1",
                        mark(
                            &[s.uncited_process_per_doc],
                            s.uncited_process_per_doc <= 1.0,
                        ),
                    ),
                    (
                        "Stage1失败率不高于V0",
                        mark(
                            &[s.stage1_fail_rate, v0.stage1_fail_rate],
                            s.stage1_fail_rate <= v0.stage1_fail_rate,
                        ),
                    ),
                    (
                        "Stage2失败率不高于V0",
                        mark(
                            &[s.stage2_fail_rate, v0.stage2_fail_rate],
                            s.stage2_fail_rate <= v0.stage2_fail_rate,
                        ),
                    ),
                    (
                        "P50耗时增幅不超过50",
                        mark(&[s.p50_ms, v0.p50_ms], s.p50_ms <= v0.p50_ms * 1.5),
                    ),
                ];
                let body: Vec<String> = checks.iter().map(|(k, m)| format!("- {m} {k}")).collect();
                format!("### {v}\n{}", body.join("\n"))
            })
            .collect(),
        _ => vec!["⚠️ V0 无成功样本，无法判定门槛".to_string()],
    };
    format!(
        "# A/B 自动指标\n\n{}\n\n## 门槛\n\n{}\n",
        lines.join("\n"),
        gates.join("\n\n")
    )
}

/// 一次汇总的结果
#[derive(Debug, Clone)]
pub struct SummaryReport {
    /// 排好序的变体名
    pub variants: Vec<String>,
    pub stats: Vec<VariantStats>,
    pub markdown: String,
    /// 所有结果文件的坏行总数（已跳过）
    pub bad_lines: usize,
    /// `ok:false` 的行数
    pub failed_rows: usize,
}

/// 汇总结果目录下全部 `*.jsonl`（TS `summary.eval.ts` 的主体）；没有任何结果文件为错误
pub fn summarize_dir(dir: &Path) -> Result<SummaryReport, String> {
    let mut variants = variant_names(dir)?;
    if variants.is_empty() {
        return Err("results/ 下没有任何 *.jsonl，先跑 npm run eval:run".to_string());
    }
    variants.sort_by(|a, b| variant_order(a, b));
    let mut stats = Vec::with_capacity(variants.len());
    let (mut bad_lines, mut failed_rows) = (0, 0);
    for v in &variants {
        let loaded = load_rows(&results_file(dir, v))?;
        bad_lines += loaded.bad_lines;
        failed_rows += loaded.rows.iter().filter(|r| !r.ok).count();
        stats.push(summarize(&loaded.rows));
    }
    let markdown = render_markdown(&variants, &stats);
    Ok(SummaryReport {
        variants,
        stats,
        markdown,
        bad_lines,
        failed_rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_review::eval::metrics::CardRef;
    use crate::ai_review::eval::results::{RowAttribution, RowVerdict};

    fn verdict(pid: f64, label: &str) -> RowVerdict {
        RowVerdict {
            participant_id: pid,
            name: String::new(),
            label: label.into(),
        }
    }

    /// 三行：两条整局（同局两轮）+ 一条单人失败
    fn rows() -> Vec<ResultRow> {
        vec![
            ResultRow {
                game_id: 1,
                mode: "overview".into(),
                run: 1,
                ok: true,
                s1_ms: Some(10.0),
                s1_retried: Some(true),
                s2_ms: Some(100.0),
                prompt_chars: Some(5.0),
                prompt: Some("14 32".into()),
                output: Some("- [D2] 14:32 死于小龙坑。".into()),
                attribution: Some(RowAttribution {
                    win_reason: "[T1] 推进".into(),
                    verdicts: vec![verdict(1.0, "Carry")],
                }),
                cards: Some(vec![CardRef {
                    id: "D2".into(),
                    text: "14:32 卡莎 死于小龙坑".into(),
                }]),
                ..Default::default()
            },
            ResultRow {
                game_id: 1,
                mode: "overview".into(),
                run: 2,
                ok: true,
                s1_ms: Some(0.0),
                s2_ms: Some(300.0),
                prompt_chars: Some(7.0),
                prompt: Some(String::new()),
                output: Some("参团 25%。".into()),
                attribution: Some(RowAttribution {
                    win_reason: String::new(),
                    verdicts: vec![verdict(1.0, "Carry"), verdict(2.0, "尽力")],
                }),
                cards: Some(vec![]),
                ..Default::default()
            },
            ResultRow {
                game_id: 1,
                mode: "player".into(),
                run: 1,
                ok: false,
                error: Some("HTTP 500".into()),
                output: Some(String::new()),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn summarize_matches_hand_computed_values() {
        let s = summarize(&rows());
        assert_eq!((s.n, s.ok_rows, s.empty_outputs), (3.0, 2.0, 0.0));
        assert!((s.fabricated_rate - 1.0 / 3.0).abs() < 1e-12);
        assert_eq!(s.raw_citation_error_rate, 0.0);
        assert_eq!(s.rendered_citation_error_rate, 0.0);
        assert_eq!(s.uncited_process_per_doc, 0.0);
        assert_eq!(s.distinct_cards_per_doc, 0.5);
        assert!(s.advice_cited_ratio.is_nan());
        assert_eq!(s.stage1_fail_rate, 0.0);
        assert!((s.stage2_fail_rate - 1.0 / 3.0).abs() < 1e-12);
        assert_eq!(s.stage1_retry_rate, 0.5);
        assert_eq!(s.label_agreement, 0.5);
        assert_eq!(s.win_reason_cited_ratio, 1.0);
        assert_eq!((s.p50_ms, s.p90_ms), (110.0, 300.0));
        assert_eq!(s.avg_prompt_chars, 6.0);
    }

    #[test]
    fn render_markdown_formats_like_ts() {
        let md = render_markdown(&["S".to_string()], &[summarize(&rows())]);
        let want = "# A/B 自动指标\n\n| 指标 | S |\n|---|---|\n| n | 3.000 |\n| okRows | 2.000 |\n| emptyOutputs | 0.000 |\n| fabricatedRate | 0.333 |\n| rawCitationErrorRate | 0.000 |\n| renderedCitationErrorRate | 0.000 |\n| uncitedProcessPerDoc | 0.000 |\n| bogusTagsPerDoc | 0.000 |\n| scoreJargonPerDoc | 0.000 |\n| distinctCardsPerDoc | 0.500 |\n| adviceCitedRatio | — |\n| stage1FailRate | 0.000 |\n| stage2FailRate | 0.333 |\n| stage1RetryRate | 0.500 |\n| labelAgreement | 0.500 |\n| winReasonCitedRatio | 1.000 |\n| p50Ms | 110 |\n| p90Ms | 300 |\n| avgPromptChars | 6.000 |\n\n## 门槛\n\n⚠️ V0 无成功样本，无法判定门槛\n";
        assert_eq!(md, want);
    }

    #[test]
    fn gates_compare_against_v0() {
        let v0 = VariantStats {
            ok_rows: 10.0,
            fabricated_rate: 0.1,
            rendered_citation_error_rate: 0.01,
            uncited_process_per_doc: 0.5,
            stage1_fail_rate: 0.0,
            stage2_fail_rate: 0.1,
            p50_ms: 1000.0,
            ..Default::default()
        };
        let s = VariantStats {
            ok_rows: 10.0,
            fabricated_rate: 0.05,
            rendered_citation_error_rate: 0.03,
            uncited_process_per_doc: 2.0,
            stage1_fail_rate: 0.0,
            stage2_fail_rate: 0.1,
            p50_ms: f64::NAN,
            ..Default::default()
        };
        let md = render_markdown(&["V0".to_string(), "S".to_string()], &[v0, s]);
        assert!(md.ends_with("## 门槛\n\n### S\n- ✅ 编造数字率不高于V0\n- ❌ 引用错误率不高于2\n- ❌ 无引用过程句每篇不超过1\n- ✅ Stage1失败率不高于V0\n- ✅ Stage2失败率不高于V0\n- ⚠️ n/a（无成功样本） P50耗时增幅不超过50\n"), "{md}");
        let empty_v0 = VariantStats::default();
        let md = render_markdown(&["V0".to_string(), "S".to_string()], &[empty_v0, s]);
        assert!(md.ends_with("## 门槛\n\n⚠️ V0 无成功样本，无法判定门槛\n"));
    }

    #[test]
    fn gates_pass_at_exact_boundaries() {
        let v0 = VariantStats {
            ok_rows: 10.0,
            fabricated_rate: 0.1,
            stage1_fail_rate: 0.0,
            stage2_fail_rate: 0.1,
            p50_ms: 1000.0,
            ..Default::default()
        };
        let s = VariantStats {
            ok_rows: 10.0,
            fabricated_rate: 0.1,
            rendered_citation_error_rate: 0.02,
            uncited_process_per_doc: 1.0,
            stage1_fail_rate: 0.0,
            stage2_fail_rate: 0.1,
            p50_ms: 1500.0,
            ..Default::default()
        };
        let md = render_markdown(&["V0".to_string(), "S".to_string()], &[v0, s]);
        assert!(md.ends_with("## 门槛\n\n### S\n- ✅ 编造数字率不高于V0\n- ✅ 引用错误率不高于2\n- ✅ 无引用过程句每篇不超过1\n- ✅ Stage1失败率不高于V0\n- ✅ Stage2失败率不高于V0\n- ✅ P50耗时增幅不超过50\n"), "{md}");
    }

    #[test]
    fn v0_only_yields_empty_gate_list() {
        let v0 = VariantStats {
            ok_rows: 3.0,
            ..Default::default()
        };
        let md = render_markdown(&["V0".to_string()], &[v0]);
        assert!(md.ends_with("## 门槛\n\n\n"), "{md}");
    }

    #[test]
    fn summarize_empty_input_is_all_nan() {
        let s = summarize(&[]);
        assert_eq!((s.n, s.ok_rows, s.empty_outputs), (0.0, 0.0, 0.0));
        for (k, v) in s.entries().iter().skip(3) {
            assert!(v.is_nan(), "{k}");
            assert_eq!(fmt_num(*v), "—");
        }
    }

    #[test]
    fn fmt_num_uses_js_to_fixed_half_up() {
        assert_eq!(fmt_num(0.0625), "0.063");
        assert_eq!(fmt_num(12.5), "13");
        assert_eq!(fmt_num(9.9996), "10.000");
        assert_eq!(fmt_num(-0.0001), "-0.000");
        assert_eq!(fmt_num(f64::NAN), "—");
        assert_eq!(fmt_num(f64::INFINITY), "—");
    }

    #[test]
    fn variant_order_puts_v0_first_then_icu_like_order() {
        let mut v: Vec<String> = ["s1", "V1pre", "S", "V0", "S0", "V1b", "S9"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        v.sort_by(|a, b| variant_order(a, b));
        // Node：['V0','S','S0','s1','S9','V1b','V1pre']（字节序会把 s1 排到最后）
        assert_eq!(v, ["V0", "S", "S0", "s1", "S9", "V1b", "V1pre"]);
        assert_eq!(variant_order("sA", "Sa"), std::cmp::Ordering::Less);
    }

    #[test]
    fn summarize_dir_counts_bad_lines_and_failures() {
        let d = std::env::temp_dir().join(format!("aie-summary-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert!(summarize_dir(&d).is_err());
        std::fs::write(
            d.join("S.jsonl"),
            "{\"mode\":\"overview\",\"ok\":true,\"output\":\"a\",\"prompt\":\"\"}\n{\"ok\":false,\"error\":\"x\"}\n{坏行\n",
        )
        .unwrap();
        let r = summarize_dir(&d).unwrap();
        assert_eq!(r.variants, vec!["S".to_string()]);
        assert_eq!((r.bad_lines, r.failed_rows), (1, 1));
        assert_eq!(r.stats[0].n, 2.0);
        assert!(r.markdown.starts_with("# A/B 自动指标\n\n| 指标 | S |"));
    }
}
#[cfg(test)]
mod golden {
    use super::*;
    use serde::Deserialize;
    use std::collections::BTreeMap;

    const GOLDEN: &str = include_str!("../../../tests/fixtures/ai-eval/summary.golden.json");

    #[derive(Deserialize)]
    struct Golden {
        version: u32,
        kind: String,
        scenarios: Vec<Scenario>,
    }

    #[derive(Deserialize)]
    struct Scenario {
        name: String,
        files: BTreeMap<String, String>,
        variants: Vec<String>,
        stats: BTreeMap<String, BTreeMap<String, Option<f64>>>,
        markdown: String,
    }

    #[test]
    fn summary_matches_ts_golden() {
        let g: Golden = serde_json::from_str(GOLDEN).expect("黄金可解析");
        assert_eq!((g.version, g.kind.as_str()), (1, "ai-eval-summary"));
        assert_eq!(g.scenarios.len(), 6);
        for sc in &g.scenarios {
            let dir = std::env::temp_dir().join(format!(
                "aie-summary-golden-{}-{}",
                sc.name,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (v, text) in &sc.files {
                std::fs::write(dir.join(format!("{v}.jsonl")), text).unwrap();
            }
            let r = summarize_dir(&dir).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(r.variants, sc.variants, "场景 {} 变体顺序", sc.name);
            assert_eq!(r.bad_lines, 0, "场景 {}", sc.name);
            for (v, stats) in r.variants.iter().zip(&r.stats) {
                let want = &sc.stats[v];
                assert_eq!(want.len(), 19, "场景 {} 变体 {v} 键数", sc.name);
                for (k, got) in stats.entries() {
                    match want[k] {
                        None => assert!(got.is_nan(), "场景 {} {v}.{k}: {got} 应为 NaN", sc.name),
                        Some(e) => assert!(
                            (got - e).abs() <= 1e-9,
                            "场景 {} {v}.{k}: {got} vs {e}",
                            sc.name
                        ),
                    }
                }
            }
            assert_eq!(r.markdown, sc.markdown, "场景 {} summary.md", sc.name);
        }
    }
}
