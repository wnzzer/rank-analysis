//! # 加点卡 S（TS `timeline/cards/skill.ts`）
//!
//! 主 / 副升级顺序（先满 5 级的为主），大招是否在 6/11/16 点。
//! 首个大招早于第 6 点的英雄（1 级可学大招）不检查大招时机。

use super::{CardDraft, CardInput, CardKind};
use crate::lcu::api::timeline::SlimEvent;
use crate::match_analysis::js::js_sort_order;

/// 槽位 → 键位（下标 1-4）
const SLOT: [&str; 5] = ["", "Q", "W", "E", "R"];
/// 大招应点的等级
const ULT_LEVELS: [usize; 3] = [6, 11, 16];

/// 生成加点卡（TS `buildSkillCards`）；weight：大招晚点或漏点为 1，否则 0.3
pub fn build_skill_cards(input: &CardInput) -> Vec<CardDraft> {
    let mut out = Vec::new();
    for me in &input.roster {
        let seq: Vec<i64> = input
            .tl
            .events
            .iter()
            .filter_map(|e| match e {
                SlimEvent::SkillLevelUp {
                    participant_id,
                    skill_slot,
                    level_up_type,
                    ..
                } if *participant_id == me.participant_id && level_up_type == "NORMAL" => {
                    Some(*skill_slot)
                }
                _ => None,
            })
            .collect();
        if seq.is_empty() {
            continue;
        }

        // 主副顺序：先到 5 级的排前；没满的按点数降序，同分按 Q/W/E 顺序
        let mut count = [0_i64; 4];
        let mut maxed_at = [f64::INFINITY; 4];
        for (i, &slot) in seq.iter().enumerate() {
            if !(1..=3).contains(&slot) {
                continue;
            }
            let s = slot as usize;
            count[s] += 1;
            if count[s] == 5 {
                maxed_at[s] = (i + 1) as f64;
            }
        }
        let mut order = [1_usize, 2, 3];
        order.sort_by(|&a, &b| {
            js_sort_order(maxed_at[a] - maxed_at[b])
                .then_with(|| count[b].cmp(&count[a]))
                .then_with(|| a.cmp(&b))
        });

        // 没有任何 Q/W/E 点满 5 级时，主副顺序只是按当前点数估计（maxed_at[0] 恒为无穷，同 TS）
        let provisional = if !maxed_at.iter().any(|v| v.is_finite()) {
            "（未满级，按点数）"
        } else {
            ""
        };

        // 大招检查覆盖序列已到达的等级（seq 长度约等于最终等级），未学或晚点都要报出
        let ult_idx: Vec<usize> = seq
            .iter()
            .enumerate()
            .filter(|&(_, &s)| s == 4)
            .map(|(i, _)| i + 1)
            .collect();
        let mut ult_text = "大招 未学".to_string();
        let mut late = false;
        if !ult_idx.is_empty() && ult_idx[0] < ULT_LEVELS[0] {
            ult_text = "大招 1 级可学，不检查时机".to_string();
        } else {
            let reached: Vec<usize> = ULT_LEVELS
                .iter()
                .copied()
                .filter(|&l| l <= seq.len())
                .collect();
            if !reached.is_empty() {
                let mut parts: Vec<String> = Vec::new();
                for (k, &lv) in reached.iter().enumerate() {
                    match ult_idx.get(k) {
                        None => parts.push(format!("第{}次未学", k + 1)),
                        Some(&idx) if idx > lv => {
                            parts.push(format!("第{}次晚 {} 级", k + 1, idx - lv));
                        }
                        Some(_) => {}
                    }
                }
                late = !parts.is_empty();
                ult_text = if late {
                    format!("大招 {}", parts.join("、"))
                } else {
                    let levels: Vec<String> = reached.iter().map(|l| l.to_string()).collect();
                    format!("大招 按时（{} 级）", levels.join("/"))
                };
            }
        }

        out.push(CardDraft {
            kind: CardKind::Skill,
            subjects: vec![me.participant_id],
            minute: 0.0,
            weight: if late { 1.0 } else { 0.3 },
            text: format!(
                "{} 加点｜主{} 副{}{provisional}｜{ult_text}",
                me.champion, SLOT[order[0]], SLOT[order[1]]
            ),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::timeline::test_helpers::{input, timeline};

    /// TS `ups(pid, slots)`：第 i 次升级在 i*1000 毫秒，NORMAL
    fn ups(pid: i64, slots: &[i64]) -> Vec<SlimEvent> {
        slots
            .iter()
            .enumerate()
            .map(|(i, &skill_slot)| SlimEvent::SkillLevelUp {
                timestamp: i as i64 * 1000,
                participant_id: pid,
                skill_slot,
                level_up_type: "NORMAL".to_string(),
            })
            .collect()
    }

    fn cards_for(events: Vec<SlimEvent>) -> Vec<CardDraft> {
        build_skill_cards(&input(timeline(vec![], events)))
    }

    #[test]
    fn should_derive_max_order_and_on_time_ult() {
        let cards = cards_for(ups(
            1,
            &[1, 2, 3, 1, 1, 4, 1, 1, 3, 3, 4, 3, 3, 2, 2, 4, 2, 2],
        ));
        assert_eq!(cards[0].subjects, vec![1]);
        assert_eq!(cards[0].weight, 0.3);
        assert_eq!(cards[0].text, "剑魔 加点｜主Q 副E｜大招 按时（6/11/16 级）");
    }

    #[test]
    fn should_flag_late_ult() {
        let cards = cards_for(ups(2, &[1, 2, 3, 1, 1, 1, 4, 1]));
        assert_eq!(cards[0].subjects, vec![2]);
        assert_eq!(cards[0].weight, 1.0);
        assert_eq!(cards[0].text, "盲僧 加点｜主Q 副W｜大招 第1次晚 1 级");
    }

    #[test]
    fn should_flag_unlearned_second_ult_at_level_12_plus() {
        let cards = cards_for(ups(3, &[1, 2, 3, 1, 1, 4, 1, 1, 3, 3, 2, 2]));
        assert_eq!(cards[0].subjects, vec![3]);
        assert_eq!(cards[0].weight, 1.0);
        assert!(
            cards[0].text.contains("大招 第2次未学"),
            "{}",
            cards[0].text
        );
    }

    #[test]
    fn should_mark_order_as_provisional_when_no_slot_reached_5_points() {
        let cards = cards_for(ups(9, &[1, 1, 2, 3, 1]));
        assert_eq!(cards[0].subjects, vec![9]);
        assert_eq!(cards[0].weight, 0.3);
        assert_eq!(
            cards[0].text,
            "EZ 加点｜主Q 副W（未满级，按点数）｜大招 未学"
        );
    }
}
