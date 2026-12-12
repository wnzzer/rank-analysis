//! # Stage 2 失败兜底（TS `matchDetail/critiqueTemplate.ts`）
//!
//! 把归因结果转成与正式输出同 5 段标题的简版 markdown，不调用 AI。

use crate::ai_review::prompt::attribution::{
    label_str, Attribution, EvidenceMetric, MitigatingFactor, MitigatingFactorKind, Verdict,
};
use crate::match_analysis::js::js_num_string;
use crate::match_analysis::scoring::labels::VerdictLabel;

/// 兜底报告（TS `renderFallbackCritique`）
pub fn render_fallback_critique(a: &Attribution) -> String {
    use VerdictLabel::*;
    // Carry 排在「谁打得好」第一位（稳定排序）
    let mut efforts: Vec<&Verdict> = a
        .verdicts
        .iter()
        .filter(|v| matches!(v.label, Carry | Dominant | Tried))
        .collect();
    efforts.sort_by_key(|v| v.label != Carry);
    let criminals: Vec<&Verdict> = a
        .verdicts
        .iter()
        .filter(|v| matches!(v.label, Crime | Tethered))
        .collect();
    let negatives: Vec<&Verdict> = a
        .verdicts
        .iter()
        .filter(|v| matches!(v.label, Stomped | Blameless | Dragged))
        .collect();
    let block = |list: &[&Verdict], empty: &str| {
        if list.is_empty() {
            empty.to_string()
        } else {
            list.iter()
                .map(|v| render_verdict_line(v))
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    format!(
        "> Stage 2 AI 不可用，已切换简版报告。\n\n## 一句话定论\n{}\n\n## 谁打得好\n{}\n\n## 谁要背锅\n{}\n\n## 谁被打爆 / 甩锅\n{}\n\n## 关键证据\n{}\n",
        a.win_reason,
        block(&efforts, "- 本局都是混子局，没人称得上扛把子"),
        block(&criminals, "- 本局没人能甩锅，混战自有命数"),
        block(&negatives, "- 无明显被针对者"),
        collect_key_evidence(a)
    )
}

fn render_verdict_line(v: &Verdict) -> String {
    let evidence = v
        .evidence_metrics
        .iter()
        .take(2)
        .map(format_metric)
        .collect::<Vec<_>>()
        .join("，");
    let mitigation = render_mitigations(&v.mitigating_factors);
    let tail = if mitigation.is_empty() {
        String::new()
    } else {
        format!(" {mitigation}")
    };
    format!(
        "- {}（{}）：{} — {}{}",
        v.name,
        label_str(v.label),
        v.final_call,
        evidence,
        tail
    )
}

fn render_mitigations(factors: &[MitigatingFactor]) -> String {
    factors
        .iter()
        .map(|f| match f.factor {
            MitigatingFactorKind::OffRole => "（在补位）",
            MitigatingFactorKind::FirstTimeChampion => "（首次玩此英雄）",
            MitigatingFactorKind::TeamCollapse => "（队友连锁崩盘）",
            MitigatingFactorKind::Targeted => "（被针对）",
        })
        .collect()
}

fn format_metric(m: &EvidenceMetric) -> String {
    let rank = m
        .team_rank
        .filter(|r| *r != 0)
        .map(|r| format!("(队内 #{r})"))
        .unwrap_or_default();
    format!("{}={}{}", m.metric, js_num_string(m.value), rank)
}

fn collect_key_evidence(a: &Attribution) -> String {
    let mut lines: Vec<String> = Vec::new();
    'outer: for v in &a.verdicts {
        for m in &v.evidence_metrics {
            if let Some(r @ (1 | 5)) = m.team_rank {
                let note = m
                    .note
                    .as_deref()
                    .filter(|n| !n.is_empty())
                    .map(|n| format!("，{n}"))
                    .unwrap_or_default();
                lines.push(format!(
                    "- {} {}={} (队内 #{r}){note}",
                    v.name,
                    m.metric,
                    js_num_string(m.value)
                ));
                if lines.len() >= 5 {
                    break 'outer;
                }
            }
        }
    }
    if lines.is_empty() {
        for v in a.verdicts.iter().take(5) {
            if let Some(m) = v.evidence_metrics.first() {
                lines.push(format!(
                    "- {} {}={}",
                    v.name,
                    m.metric,
                    js_num_string(m.value)
                ));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_review::prompt::attribution::{
        EvidenceMetric, MitigatingFactor, MitigatingFactorKind, Verdict,
    };
    use crate::match_analysis::scoring::labels::VerdictLabel;

    fn m(metric: &str, value: f64, rank: Option<i64>) -> EvidenceMetric {
        EvidenceMetric {
            metric: metric.into(),
            value,
            team_rank: rank,
            note: None,
            card_id: None,
        }
    }

    fn v(
        pid: i64,
        name: &str,
        label: VerdictLabel,
        ev: Vec<EvidenceMetric>,
        mf: Vec<MitigatingFactor>,
        call: &str,
    ) -> Verdict {
        Verdict {
            participant_id: pid,
            name: name.into(),
            label,
            evidence_metrics: ev,
            mitigating_factors: mf,
            final_call: call.into(),
            champion: None,
            team_position: None,
            team_result: None,
        }
    }

    fn sample() -> Attribution {
        Attribution {
            win_reason: "蓝方运营优势滚雪球，红方下路 10 分钟崩盘".into(),
            verdicts: vec![
                v(
                    1,
                    "主玩A",
                    VerdictLabel::Tried,
                    vec![m("kda", 5.2, Some(1)), m("damageShare", 32.0, None)],
                    vec![],
                    "伤害 32% 参团 75% 扛起整局",
                ),
                v(
                    2,
                    "主玩B",
                    VerdictLabel::Crime,
                    vec![m("kda", 0.8, Some(5)), m("killParticipation", 22.0, None)],
                    vec![],
                    "KDA 0.8 参团 22% 拖了整局",
                ),
                v(
                    3,
                    "主玩C",
                    VerdictLabel::Stomped,
                    vec![m("deaths", 11.0, None)],
                    vec![MitigatingFactor {
                        factor: MitigatingFactorKind::OffRole,
                        support: "isOffRole=true".into(),
                    }],
                    "死 11 次，但在补位",
                ),
            ],
            scores: None,
        }
    }

    fn section<'a>(md: &'a str, marker: &str) -> &'a str {
        md.split(marker)
            .nth(1)
            .unwrap_or("")
            .split("## ")
            .next()
            .unwrap_or("")
    }

    #[test]
    fn contains_five_sections_and_win_reason() {
        let md = render_fallback_critique(&sample());
        for h in [
            "## 一句话定论",
            "## 谁打得好",
            "## 谁要背锅",
            "## 谁被打爆",
            "## 关键证据",
        ] {
            assert!(md.contains(h), "{h}");
        }
        assert!(md.contains("蓝方运营优势滚雪球"));
        assert!(md.len() > 80);
    }

    #[test]
    fn verdicts_go_to_their_sections() {
        let md = render_fallback_critique(&sample());
        assert!(section(&md, "## 谁打得好").contains("主玩A"));
        assert!(section(&md, "## 谁要背锅").contains("主玩B"));
        assert!(section(&md, "## 谁被打爆").contains("主玩C"));
        assert!(md.contains("补位"));
    }

    #[test]
    fn effort_filler_when_nobody_tried() {
        let mut a = sample();
        a.verdicts.retain(|v| v.label != VerdictLabel::Tried);
        let md = render_fallback_critique(&a);
        assert!(section(&md, "## 谁打得好").contains("没人称得上"));
    }

    #[test]
    fn exact_layout_matches_ts_template() {
        assert_eq!(
            render_fallback_critique(&sample()),
            "> Stage 2 AI 不可用，已切换简版报告。\n\n## 一句话定论\n蓝方运营优势滚雪球，红方下路 10 分钟崩盘\n\n## 谁打得好\n- 主玩A（尽力）：伤害 32% 参团 75% 扛起整局 — kda=5.2(队内 #1)，damageShare=32\n\n## 谁要背锅\n- 主玩B（犯罪）：KDA 0.8 参团 22% 拖了整局 — kda=0.8(队内 #5)，killParticipation=22\n\n## 谁被打爆 / 甩锅\n- 主玩C（被爆）：死 11 次，但在补位 — deaths=11 （在补位）\n\n## 关键证据\n- 主玩A kda=5.2 (队内 #1)\n- 主玩B kda=0.8 (队内 #5)\n"
        );
    }
}
