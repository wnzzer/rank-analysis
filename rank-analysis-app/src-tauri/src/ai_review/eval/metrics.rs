//! # A/B 评测自动硬指标（TS `scripts/ai-eval/metrics.ts` 移植）
//!
//! 全是纯函数。口径同 TS：除 [`bogus_tag_count`] / [`score_jargon_count`] 按模型原文统计外，
//! 都先 [`normalize_citations`] 规整引用（`[ d2 ]` → `[D2]`、去掉发明的纯字母标记）再匹配。
//!
//! 本模块自有模式一律用 `regex` crate（有限自动机，线性时间），JS `\s` / `\d` 展开为
//! [`JS_WS`] / `[0-9]`：长空白输入不会二次回溯（3b-1 教训）。`CitationSegment::index` 是字节偏移，
//! 本模块只用 `id` / `segment`，不碰下标。

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub use crate::ai_review::grounding::postprocess::bogus_tag_count;
use crate::ai_review::grounding::postprocess::{
    citation_segments, is_score_jargon, normalize_citations, repair_citations,
    strip_invalid_citations, time_tokens,
};
use crate::ai_review::grounding::{
    extract_numbers, number_tokens, split_bullet, split_sentences, JS_WS,
};
use crate::match_analysis::js::{js_num_string, js_sort_order, js_trim};
use crate::match_analysis::timeline::{CardKind, TimelineCard};

/// 结果行里的一张可引用卡片（TS `{ id, text }`）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CardRef {
    pub id: String,
    pub text: String,
}

/// 一条点名（TS `{ participantId, label }`）。`participant_id` 按 JS 数字读，拼键时用 JS 数字字符串
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LabelVote {
    pub participant_id: f64,
    pub label: String,
}

/// 编造数字：不在 prompt 白名单里的数字个数 / 数字总数
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Fabricated {
    pub fabricated: usize,
    pub total: usize,
}

/// 引用错误数 / 引用总数
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CitationTally {
    pub errors: usize,
    pub total: usize,
}

/// 具体度：不同卡片数、改进建议里带引用的条数 / 总条数
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Specificity {
    pub distinct_cards: usize,
    pub advice_cited: usize,
    pub advice_total: usize,
}

/// TS `CITE = /\[([LDISVFT]\d+)\]/g`
static CITE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([LDISVFT][0-9]+)\]").expect("CITE 是合法正则"));

/// TS `PROCESS_RE`：具体过程断言（时间点、阵亡地点、资源归属、被抓 / 越塔、具体区域）。
/// 刻意不含泛化词「团战 / 开团 / 游走」（同 TS 注释）
static PROCESS_RE: LazyLock<Regex> = LazyLock::new(|| {
    let s = format!("[{JS_WS}]");
    Regex::new(&format!(
        "([0-9]{{1,2}}:[0-9]{{2}}|第{s}*[0-9]+{s}*分钟|[0-9]+{s}*分钟(时|左右|前后)|死于|拿下?(小龙|大龙|先锋|虚空|男爵)|被抓|越塔|蹲草|龙坑|河道|野区|高地|塔下|对线(被压|压制))"
    ))
    .expect("PROCESS_RE 是合法正则")
});

/// TS `sentences`：按行切，去掉空行与标题行，再按句末标点切，去首尾空白与空段
fn sentences(md: &str) -> Vec<&str> {
    md.split('\n')
        .filter(|l| {
            let t = js_trim(l);
            !t.is_empty() && !t.starts_with('#')
        })
        .flat_map(split_sentences)
        .map(js_trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// 结果行卡片 → 清洗函数要的 `TimelineCard`（只有 `id` / `text` 有意义，同 TS blind 的占位写法）
pub fn timeline_cards(cards: &[CardRef]) -> Vec<TimelineCard> {
    cards
        .iter()
        .map(|c| TimelineCard {
            id: c.id.clone(),
            kind: CardKind::Death,
            subjects: vec![],
            minute: 0.0,
            text: c.text.clone(),
            numbers: vec![],
            weight: 0.0,
        })
        .collect()
}

/// 输出中不在 prompt 数字白名单里的数字（容差 0.05）；卡片引用编号先剔除（TS `fabricatedNumberRate`）
pub fn fabricated_number_rate(output: &str, prompt: &str) -> Fabricated {
    let allowed = extract_numbers(prompt);
    let normalized = normalize_citations(output);
    let stripped = CITE.replace_all(&normalized, "");
    let toks = number_tokens(&stripped);
    let fabricated = toks
        .iter()
        .filter(|&&n| !allowed.iter().any(|&a| (a - n).abs() <= 0.05))
        .count();
    Fabricated {
        fabricated,
        total: toks.len(),
    }
}

/// 引用错误：卡片不存在，或该引用所辖段里的 mm:ss 不在被引卡片文本中（TS `citationErrors`）
pub fn citation_errors(output: &str, cards: &[CardRef]) -> CitationTally {
    // 同 JS `new Map(...)`：同 id 后者覆盖
    let by_id: HashMap<&str, &str> = cards
        .iter()
        .map(|c| (c.id.as_str(), c.text.as_str()))
        .collect();
    let normalized = normalize_citations(output);
    let mut t = CitationTally::default();
    for s in sentences(&normalized) {
        for seg in citation_segments(s) {
            t.total += 1;
            let bad = match by_id.get(seg.id) {
                None => true,
                Some(text) => time_tokens(seg.segment)
                    .iter()
                    .any(|tm| !text.contains(*tm)),
            };
            if bad {
                t.errors += 1;
            }
        }
    }
    t
}

/// 渲染后引用错误：先走线上同款 normalize → repair → strip，再按 [`citation_errors`] 统计；
/// 无卡片时退回原文口径（TS `renderedCitationErrors`）
pub fn rendered_citation_errors(output: &str, cards: &[CardRef]) -> CitationTally {
    if cards.is_empty() {
        return citation_errors(output, cards);
    }
    let ids: HashSet<String> = cards.iter().map(|c| c.id.clone()).collect();
    let rendered = strip_invalid_citations(
        &repair_citations(&normalize_citations(output), &timeline_cards(cards)),
        &ids,
    );
    citation_errors(&rendered, cards)
}

/// 含过程描述但没有任何卡片引用的句子数（TS `uncitedProcessSentences`）
pub fn uncited_process_sentences(output: &str) -> usize {
    let normalized = normalize_citations(output);
    sentences(&normalized)
        .into_iter()
        .filter(|s| PROCESS_RE.is_match(s) && !CITE.is_match(s))
        .count()
}

/// 具体度（TS `specificity`）：「改进建议」取第一个该标题之后、下一个 `\n## ` 之前
pub fn specificity(output: &str) -> Specificity {
    let output = normalize_citations(output);
    let distinct: HashSet<&str> = CITE
        .captures_iter(&output)
        .filter_map(|c| c.get(1))
        .map(|m| m.as_str())
        .collect();
    let advice = output
        .split("## 改进建议")
        .nth(1)
        .map_or("", |s| s.split("\n## ").next().unwrap_or(""));
    let bullets: Vec<&str> = advice
        .split('\n')
        .filter(|l| split_bullet(l).is_some())
        .collect();
    Specificity {
        distinct_cards: distinct.len(),
        advice_cited: bullets.iter().filter(|b| CITE.is_match(b)).count(),
        advice_total: bullets.len(),
    }
}

/// 含评分黑话的句子数，按模型原文统计（TS `scoreJargonCount`）
pub fn score_jargon_count(output: &str) -> usize {
    sentences(output)
        .into_iter()
        .filter(|s| is_score_jargon(s))
        .count()
}

/// 两次运行的点名一致率：`{participantId}:{label}` 集合的 Jaccard；都为空时为 1（TS `labelAgreement`）
pub fn label_agreement(a: &[LabelVote], b: &[LabelVote]) -> f64 {
    let key = |v: &LabelVote| format!("{}:{}", js_num_string(v.participant_id), v.label);
    let sa: HashSet<String> = a.iter().map(key).collect();
    let sb: HashSet<String> = b.iter().map(key).collect();
    let inter = sa.iter().filter(|x| sb.contains(*x)).count();
    let union = sa.union(&sb).count();
    if union == 0 {
        1.0
    } else {
        inter as f64 / union as f64
    }
}

/// 最近秩百分位（TS `percentile`）；空样本为 0
pub fn percentile(xs: &[f64], p: f64) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut s = xs.to_vec();
    // 同 JS `sort((a, b) => a - b)`（稳定）；调用方只喂有限数
    s.sort_by(|a, b| js_sort_order(a - b));
    let n = s.len() as f64;
    let idx = ((p / 100.0) * n).ceil() - 1.0;
    s[idx.max(0.0).min(n - 1.0) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, text: &str) -> CardRef {
        CardRef {
            id: id.into(),
            text: text.into(),
        }
    }

    fn cards() -> Vec<CardRef> {
        vec![
            card("D2", "14:32 卡莎 死于小龙坑"),
            card("F1", "20:10 大龙坑团战"),
        ]
    }

    fn fab(fabricated: usize, total: usize) -> Fabricated {
        Fabricated { fabricated, total }
    }

    fn tally(errors: usize, total: usize) -> CitationTally {
        CitationTally { errors, total }
    }

    fn vote(pid: f64, label: &str) -> LabelVote {
        LabelVote {
            participant_id: pid,
            label: label.into(),
        }
    }

    #[test]
    fn fabricated_number_rate_counts_numbers_absent_from_prompt() {
        assert_eq!(
            fabricated_number_rate("死了 9 次，参团 25%", "死亡 9 参团 50"),
            fab(1, 2)
        );
    }

    #[test]
    fn fabricated_number_rate_ignores_card_citation_ids() {
        assert_eq!(
            fabricated_number_rate("[D12] 死了 9 次，参团 25%", "死亡 9 参团 50"),
            fab(1, 2)
        );
    }

    #[test]
    fn edge_cases_on_empty_input() {
        assert_eq!(fabricated_number_rate("", "x"), fab(0, 0));
        assert_eq!(percentile(&[], 50.0), 0.0);
        assert_eq!(specificity(""), Specificity::default());
    }

    #[test]
    fn citation_errors_flags_unknown_ids_and_time_mismatches() {
        let out = "- [D2] 14:32 被集火。\n- [D9] 乱引。\n- [F1] 21:00 大龙团。";
        assert_eq!(citation_errors(out, &cards()), tally(2, 3));
    }

    #[test]
    fn citation_errors_accepts_spaced_and_lowercase_citations() {
        assert_eq!(
            citation_errors("- [ D2 ] 14:32 被集火。\n- [d2] 14:32 又被集火。", &cards()),
            tally(0, 2)
        );
    }

    #[test]
    fn citation_errors_checks_each_time_only_against_its_nearest_citation() {
        assert_eq!(
            citation_errors("[D2] 14:32 被集火，[F1] 14:32 团战。", &cards()),
            tally(1, 2)
        );
        assert_eq!(
            citation_errors("[D2] 14:32 被集火，[F1] 20:10 团战。", &cards()),
            tally(0, 2)
        );
        // 首个引用前的时间归第一个引用
        assert_eq!(
            citation_errors("14:32 被集火 [D2]，随后 [F1] 20:10 团战。", &cards()),
            tally(0, 2)
        );
    }

    #[test]
    fn rendered_citation_errors_counts_what_the_user_sees_after_repair() {
        let mut cs = cards();
        cs.push(card("D3", "15:00 另一次死亡"));
        let out = [
            "- 15:00 死了 [D2]。",
            "- 99:00 乱写 [D2]。",
            "- [D9] 乱引。",
            "- [F1] 20:10 团战。",
        ]
        .join("\n");
        assert_eq!(citation_errors(&out, &cs), tally(3, 4));
        assert_eq!(rendered_citation_errors(&out, &cs), tally(0, 2));
    }

    #[test]
    fn rendered_citation_errors_falls_back_to_the_raw_rate_without_cards() {
        assert_eq!(rendered_citation_errors("[D2] 14:32。", &[]), tally(1, 1));
    }

    #[test]
    fn specificity_normalizes_spaced_citations() {
        let md = "## 关键时刻\n- [ d2 ] a\n## 改进建议\n- 多参团 [ F1 ]";
        assert_eq!(
            specificity(md),
            Specificity {
                distinct_cards: 2,
                advice_cited: 1,
                advice_total: 1
            }
        );
    }

    #[test]
    fn bogus_tag_count_counts_letter_only_bracket_tags() {
        assert_eq!(
            bogus_tag_count("a [TS] b [ ts ] c [D2] [链接](x) [ab](y)"),
            2
        );
        assert_eq!(bogus_tag_count(""), 0);
    }

    #[test]
    fn uncited_process_sentences_finds_process_talk_without_citation() {
        assert_eq!(
            uncited_process_sentences("他 14:32 死于龙坑。[D2] 14:32 死于龙坑。参团 50%。"),
            1
        );
    }

    #[test]
    fn uncited_process_sentences_ignores_generic_teamfight_advice() {
        assert_eq!(
            uncited_process_sentences("团战别当隐身人，31.4%参团率太低。几乎每次开团都有他。"),
            0
        );
        assert_eq!(uncited_process_sentences("他在河道被抓了两次。"), 1);
    }

    #[test]
    fn specificity_counts_distinct_cards_and_cited_advice_ratio() {
        let md = "## 关键时刻\n- [D2] a\n- [D2] b\n## 改进建议\n- 多参团 [F1]\n- 少单带";
        assert_eq!(
            specificity(md),
            Specificity {
                distinct_cards: 2,
                advice_cited: 1,
                advice_total: 2
            }
        );
    }

    #[test]
    fn label_agreement_compares_two_runs() {
        let a = [vote(1.0, "犯罪"), vote(2.0, "尽力")];
        let b = [vote(1.0, "犯罪"), vote(3.0, "尽力")];
        assert!((label_agreement(&a, &b) - 1.0 / 3.0).abs() < 1e-12);
        assert_eq!(label_agreement(&[], &[]), 1.0);
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 50.0), 2.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 90.0), 4.0);
        assert_eq!(percentile(&[4.0, 1.0, 3.0, 2.0], 0.0), 1.0);
    }

    #[test]
    fn score_jargon_count_counts_sentences_with_raw_score_jargon() {
        let out = [
            "## 定论",
            "- 甲：总分-0.2（P30~P40）。对线落后 1209 经济。",
            "- 乙：对线 -1.9，团战+1.1。",
            "- 丙：补刀差 39。",
        ]
        .join("\n");
        assert_eq!(score_jargon_count(&out), 2);
        assert_eq!(score_jargon_count(""), 0);
    }

    #[test]
    fn metrics_stay_fast_on_long_whitespace() {
        let s = format!(
            "{}[ D2 ] 14:32 死于龙坑{}[TS]。{}{}分钟时被抓。",
            " ".repeat(10_000),
            "\u{3000}".repeat(10_000),
            "1".repeat(3_000),
            " ".repeat(10_000)
        );
        let t0 = std::time::Instant::now();
        let _ = fabricated_number_rate(&s, "14 32");
        let _ = citation_errors(&s, &cards());
        let _ = rendered_citation_errors(&s, &cards());
        let _ = uncited_process_sentences(&s);
        let _ = specificity(&s);
        let _ = score_jargon_count(&s);
        let _ = bogus_tag_count(&s);
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            t0.elapsed()
        );
    }
}
#[cfg(test)]
mod golden {
    use super::*;

    const GOLDEN: &str = include_str!("../../../tests/fixtures/ai-eval/metrics.golden.json");

    #[derive(Deserialize)]
    struct Golden {
        version: u32,
        kind: String,
        cases: Vec<Case>,
        #[serde(rename = "labelAgreement")]
        label_agreement: Vec<AgreementCase>,
        percentile: Vec<PercentileCase>,
    }

    #[derive(Deserialize)]
    struct Case {
        output: String,
        prompt: String,
        cards: Vec<CardRef>,
        expected: Expected,
    }

    #[derive(Deserialize, Debug, PartialEq)]
    struct Expected {
        fabricated: Fabricated,
        citation: CitationTally,
        rendered: CitationTally,
        uncited: usize,
        specificity: Specificity,
        bogus: usize,
        jargon: usize,
    }

    #[derive(Deserialize)]
    struct AgreementCase {
        a: Vec<LabelVote>,
        b: Vec<LabelVote>,
        expected: f64,
    }

    #[derive(Deserialize)]
    struct PercentileCase {
        xs: Vec<f64>,
        p: f64,
        expected: f64,
    }

    fn golden() -> Golden {
        let g: Golden = serde_json::from_str(GOLDEN).expect("黄金可解析");
        assert_eq!((g.version, g.kind.as_str()), (1, "ai-eval-metrics"));
        g
    }

    #[test]
    fn metrics_match_ts_golden() {
        let g = golden();
        assert!(g.cases.len() >= 440, "用例太少：{}", g.cases.len());
        for (i, c) in g.cases.iter().enumerate() {
            let got = Expected {
                fabricated: fabricated_number_rate(&c.output, &c.prompt),
                citation: citation_errors(&c.output, &c.cards),
                rendered: rendered_citation_errors(&c.output, &c.cards),
                uncited: uncited_process_sentences(&c.output),
                specificity: specificity(&c.output),
                bogus: bogus_tag_count(&c.output),
                jargon: score_jargon_count(&c.output),
            };
            assert_eq!(got, c.expected, "metrics 用例 #{i}");
        }
    }

    #[test]
    fn label_agreement_and_percentile_match_ts_golden() {
        let g = golden();
        assert!(g.label_agreement.len() >= 200 && g.percentile.len() >= 200);
        for (i, c) in g.label_agreement.iter().enumerate() {
            let got = label_agreement(&c.a, &c.b);
            assert!(
                (got - c.expected).abs() <= 1e-9,
                "labelAgreement #{i}: {got} vs {}",
                c.expected
            );
        }
        for (i, c) in g.percentile.iter().enumerate() {
            let got = percentile(&c.xs, c.p);
            assert!(
                (got - c.expected).abs() <= 1e-9,
                "percentile #{i}: {got} vs {}",
                c.expected
            );
        }
    }
}
