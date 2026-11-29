//! # 减责证据与标签判定（TS `scoring/labels.ts`，2026-11-07 用户确认的拆分）
//!
//! 按顺序取第一个命中：Carry（胜方本队唯一最高且 ≥P90）→ 尽力（胜方 ≥P80）→
//! 被连累（败方且 ≥P70，或本队唯一最高且 ≥P40；不需要证据）→ 被爆（<P70、对线或死亡质量 ≤P10、有证据）→
//! 犯罪（败方、无证据；有时间线 ≤P30、无时间线 ≤P20，且须是本队最低分，非最低分要 ≤P10）→
//! 缚地灵（团战 ≤P10 且发育 ≥P60）→ 正常。减责证据只给低分玩家减责，不参与高分玩家的判定。

use serde::{Deserialize, Serialize};

use super::baseline::{decile_at, ThresholdCell};
use super::death_attribution::{AttributedDeath, DeathKind};
use super::sub_scores::{SubScoreKey, SubScores};

/// 标签（TS `VerdictLabel`，定义在 `matchDetail/types.ts`），序列化为 TS 的中文字符串
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VerdictLabel {
    #[serde(rename = "Carry")]
    Carry,
    #[serde(rename = "尽力")]
    Tried,
    #[serde(rename = "犯罪")]
    Crime,
    #[serde(rename = "被爆")]
    Stomped,
    #[serde(rename = "被连累")]
    Dragged,
    #[serde(rename = "缚地灵")]
    Tethered,
    #[serde(rename = "正常")]
    Normal,
}

impl VerdictLabel {
    /// TS 标签字符串（与 serde 一致）
    pub fn as_str(self) -> &'static str {
        match self {
            VerdictLabel::Carry => "Carry",
            VerdictLabel::Tried => "尽力",
            VerdictLabel::Crime => "犯罪",
            VerdictLabel::Stomped => "被爆",
            VerdictLabel::Dragged => "被连累",
            VerdictLabel::Tethered => "缚地灵",
            VerdictLabel::Normal => "正常",
        }
    }
}

/// 证据 1：被抓 + 队友先崩（含搭档缺位、牵制换资源）占本人阵亡的比例下限
pub const MITIGATION_DEATH_SHARE: f64 = 0.5;
/// 证据 2：对线崩盘的队友对线分上限（严格小于）
pub const LANE_COLLAPSE_SCORE: f64 = -1.0;
/// 证据 2：对线崩盘的队友人数下限
pub const LANE_COLLAPSE_MIN_TEAMMATES: usize = 2;
/// 犯罪线（总分百分位）：有时间线时能取到减责证据，「无证据」才有分量，放宽到 P30
pub const CRIME_PERCENTILE_TIMELINE: u32 = 30;
/// 犯罪线：无时间线时无从取得减责证据，只能凭终局数据定罪，必须更严
pub const CRIME_PERCENTILE_NO_TIMELINE: u32 = 20;
/// 非本队最低分的败方玩家，总分要低到这个百分位才判犯罪（2026-11-14 用户真机标注：只追主责）
pub const CRIME_PERCENTILE_NOT_WORST: u32 = 10;
/// Carry 线：胜方本队唯一最高分，且总分 ≥ 同位置该百分位（2026-11-14 用户要求加赞扬标签）
pub const CARRY_PERCENTILE: u32 = 90;

/// 减责证据（TS `Mitigation`）；`reasons` 是成立的证据（中文人话，喂模型用；不含分数）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Mitigation {
    pub mitigated: bool,
    pub reasons: Vec<String>,
}

/// 减责证据（TS `mitigationEvidence`）。
///
/// - `deaths`: 本人阵亡归责；无时间线为 `None`
/// - `teammate_lane_scores`: 同队其他人的对线分项
pub fn mitigation_evidence(
    deaths: Option<&[AttributedDeath]>,
    teammate_lane_scores: &[Option<f64>],
) -> Mitigation {
    let mut reasons: Vec<String> = Vec::new();
    if let Some(deaths) = deaths.filter(|d| !d.is_empty()) {
        // 搭档缺位、牵制换资源与被抓、队友先崩同属「不全是自己的锅」，同一次阵亡只计一次
        let excused: Vec<&AttributedDeath> = deaths
            .iter()
            .filter(|x| {
                x.kind == DeathKind::Ganked
                    || x.kind == DeathKind::Collapse
                    || x.absent_partner.is_some()
                    || x.traded == Some(true)
            })
            .collect();
        if excused.len() as f64 / deaths.len() as f64 >= MITIGATION_DEATH_SHARE {
            let mut why: Vec<&str> = vec!["被抓", "队友先倒下"];
            if excused.iter().any(|x| x.absent_partner.is_some()) {
                why.push("搭档不在身边");
            }
            if excused.iter().any(|x| x.traded == Some(true)) {
                why.push("被多人包抄换来了资源");
            }
            let tail = match why.split_last() {
                Some((last, head)) if why.len() > 2 => format!("{}或{last}", head.join("、")),
                _ => why.join("或"),
            };
            reasons.push(format!(
                "阵亡 {} 次中 {} 次是{tail}",
                deaths.len(),
                excused.len()
            ));
        }
    }
    let collapsed = teammate_lane_scores
        .iter()
        .filter(|s| s.is_some_and(|v| v < LANE_COLLAPSE_SCORE))
        .count();
    if collapsed >= LANE_COLLAPSE_MIN_TEAMMATES {
        reasons.push(format!("{collapsed} 名队友对线明显落后"));
    }
    Mitigation {
        mitigated: !reasons.is_empty(),
        reasons,
    }
}

/// 判定输入（TS `LabelInput`）
///
/// - `has_timeline`: 该玩家打分是否带时间线（决定犯罪线；与阈值格选择同一标志）
/// - `team_best` / `team_worst`: 总分严格高于 / 低于每名队友（`score_players` 计算；无队友时为假）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelInput<'a> {
    pub win: bool,
    pub total: f64,
    pub sub: SubScores,
    pub thresholds: &'a ThresholdCell,
    pub mitigated: bool,
    pub has_timeline: bool,
    pub team_best: bool,
    pub team_worst: bool,
}

/// 由分数与证据判标签（TS `decideLabel`）；分项阈值缺失时该分项条件不成立
pub fn decide_label(i: &LabelInput<'_>) -> VerdictLabel {
    let t = i.thresholds;
    let sub_cut =
        |k: SubScoreKey, p: u32| -> Option<f64> { t.sub_deciles(k).map(|d| decile_at(d, p)) };
    let low = |k: SubScoreKey| -> bool {
        matches!((sub_cut(k, 10), i.sub.get(k)), (Some(cut), Some(v)) if v <= cut)
    };
    let high = |k: SubScoreKey| -> bool {
        matches!((sub_cut(k, 60), i.sub.get(k)), (Some(cut), Some(v)) if v >= cut)
    };
    let p70 = decile_at(&t.total, 70);

    if i.win && i.team_best && i.total >= decile_at(&t.total, CARRY_PERCENTILE) {
        return VerdictLabel::Carry;
    }
    if i.win && i.total >= decile_at(&t.total, 80) {
        return VerdictLabel::Tried;
    }
    if !i.win && (i.total >= p70 || (i.team_best && i.total >= decile_at(&t.total, 40))) {
        return VerdictLabel::Dragged;
    }
    if i.total < p70 && i.mitigated && (low(SubScoreKey::Lane) || low(SubScoreKey::DeathQuality)) {
        return VerdictLabel::Stomped;
    }
    let crime_cut = if i.has_timeline {
        CRIME_PERCENTILE_TIMELINE
    } else {
        CRIME_PERCENTILE_NO_TIMELINE
    };
    let crime_line = if i.team_worst {
        crime_cut
    } else {
        crime_cut.min(CRIME_PERCENTILE_NOT_WORST)
    };
    if !i.win && i.total <= decile_at(&t.total, crime_line) && !i.mitigated {
        return VerdictLabel::Crime;
    }
    if low(SubScoreKey::Teamfight) && high(SubScoreKey::Growth) {
        return VerdictLabel::Tethered;
    }
    VerdictLabel::Normal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::scoring::death_attribution::{AbsentPartner, DeathKind};
    use crate::match_analysis::scoring::test_helpers::label_threshold_cell;
    use std::collections::HashMap;

    /// TS `d(kind)`：victim 1、时刻 0、全责、1v1、后果 1
    fn d(kind: DeathKind) -> AttributedDeath {
        AttributedDeath {
            victim_id: 1,
            timestamp: 0,
            kind,
            responsibility: 1.0,
            enemies: 1,
            allies: 1,
            absent_partner: None,
            consequence: 1.0,
            traded: None,
        }
    }

    fn partner() -> Option<AbsentPartner> {
        Some(AbsentPartner {
            participant_id: 5,
            share: 0.3,
        })
    }

    // ═════ mitigationEvidence ═════
    #[test]
    fn should_mitigate_when_ganked_or_collapse_share_reaches_half() {
        let m = mitigation_evidence(
            Some(&[
                d(DeathKind::Ganked),
                d(DeathKind::Collapse),
                d(DeathKind::Solo),
                d(DeathKind::Solo),
            ]),
            &[],
        );
        assert!(m.mitigated);
        assert_eq!(m.reasons, vec!["阵亡 4 次中 2 次是被抓或队友先倒下"]);
    }

    #[test]
    fn should_count_absent_partner_deaths_once_with_ganked_overlap() {
        let absent = AttributedDeath {
            absent_partner: partner(),
            ..d(DeathKind::Isolated)
        };
        let both = AttributedDeath {
            absent_partner: partner(),
            ..d(DeathKind::Ganked)
        };
        let m = mitigation_evidence(
            Some(&[absent, both, d(DeathKind::Solo), d(DeathKind::Solo)]),
            &[],
        );
        assert!(m.mitigated);
        assert_eq!(
            m.reasons,
            vec!["阵亡 4 次中 2 次是被抓、队友先倒下或搭档不在身边"]
        );
    }

    #[test]
    fn should_count_traded_deaths_and_mention_them() {
        let traded = AttributedDeath {
            enemies: 4,
            traded: Some(true),
            ..d(DeathKind::Other)
        };
        let m = mitigation_evidence(
            Some(&[traded, d(DeathKind::Ganked), d(DeathKind::Solo)]),
            &[],
        );
        assert!(m.mitigated);
        assert_eq!(
            m.reasons,
            vec!["阵亡 3 次中 2 次是被抓、队友先倒下或被多人包抄换来了资源"]
        );
    }

    #[test]
    fn should_not_mitigate_below_half() {
        let m = mitigation_evidence(
            Some(&[d(DeathKind::Ganked), d(DeathKind::Solo), d(DeathKind::Solo)]),
            &[],
        );
        assert!(!m.mitigated);
    }

    #[test]
    fn should_mitigate_when_two_teammates_lost_lane_badly() {
        let m = mitigation_evidence(None, &[Some(-1.2), Some(-1.5), Some(0.3), None]);
        assert!(m.mitigated);
        assert_eq!(m.reasons, vec!["2 名队友对线明显落后"]);
        assert!(!mitigation_evidence(None, &[Some(-1.2), Some(0.3)]).mitigated);
    }

    #[test]
    fn should_not_mitigate_without_deaths_or_timeline() {
        assert!(!mitigation_evidence(Some(&[]), &[]).mitigated);
        assert!(!mitigation_evidence(None, &[]).mitigated);
    }

    // ═════ decideLabel ═════
    /// TS `base`：败方、有时间线、总分 0、分项全空、无减责、非队内最高、是队内最低
    fn base(th: &ThresholdCell) -> LabelInput<'_> {
        LabelInput {
            win: false,
            has_timeline: true,
            total: 0.0,
            sub: SubScores::default(),
            thresholds: th,
            mitigated: false,
            team_best: false,
            team_worst: true,
        }
    }

    fn label(i: LabelInput<'_>) -> &'static str {
        decide_label(&i).as_str()
    }

    fn lane(v: f64) -> SubScores {
        SubScores {
            lane: Some(v),
            ..SubScores::default()
        }
    }

    fn death_quality(v: f64) -> SubScores {
        SubScores {
            death_quality: Some(v),
            ..SubScores::default()
        }
    }

    #[test]
    fn should_label_winner_at_p80_as_tried() {
        let th = label_threshold_cell();
        let b = base(&th);
        assert_eq!(
            label(LabelInput {
                win: true,
                total: 0.6,
                ..b
            }),
            "尽力"
        );
        assert_eq!(
            label(LabelInput {
                win: true,
                total: 0.4,
                ..b
            }),
            "正常"
        );
    }

    #[test]
    fn should_label_loser_at_p70_as_dragged_without_evidence() {
        let th = label_threshold_cell();
        let b = base(&th);
        assert_eq!(label(LabelInput { total: 0.35, ..b }), "被连累");
        assert_eq!(
            label(LabelInput {
                total: 0.35,
                mitigated: true,
                sub: lane(-2.0),
                ..b
            }),
            "被连累"
        );
        assert_eq!(label(LabelInput { total: 0.2, ..b }), "正常");
    }

    #[test]
    fn should_label_lone_best_loser_at_p40_as_dragged() {
        let th = label_threshold_cell();
        let b = base(&th);
        assert_eq!(
            label(LabelInput {
                total: -0.05,
                team_best: true,
                ..b
            }),
            "被连累"
        );
        assert_eq!(
            label(LabelInput {
                total: -0.2,
                team_best: true,
                ..b
            }),
            "正常"
        );
        assert_eq!(
            label(LabelInput {
                total: 0.2,
                team_best: false,
                ..b
            }),
            "正常"
        );
        assert_eq!(
            label(LabelInput {
                total: 0.35,
                team_best: false,
                ..b
            }),
            "被连累"
        );
        assert_eq!(
            label(LabelInput {
                win: true,
                total: -0.05,
                team_best: true,
                ..b
            }),
            "正常"
        );
    }

    #[test]
    fn should_label_outclassed_with_low_lane_or_death_quality_and_evidence() {
        let th = label_threshold_cell();
        let b = base(&th);
        assert_eq!(
            label(LabelInput {
                total: -0.9,
                mitigated: true,
                sub: lane(-2.0),
                ..b
            }),
            "被爆"
        );
        assert_eq!(
            label(LabelInput {
                win: true,
                total: 0.0,
                mitigated: true,
                sub: death_quality(-1.5),
                ..b
            }),
            "被爆"
        );
    }

    #[test]
    fn should_label_crime_for_low_loser_without_evidence() {
        let th = label_threshold_cell();
        let b = base(&th);
        assert_eq!(label(LabelInput { total: -0.6, ..b }), "犯罪");
        assert_eq!(label(LabelInput { total: -0.2, ..b }), "正常");
    }

    #[test]
    fn should_label_normal_for_mitigated_low_scorer_without_low_sub() {
        let th = label_threshold_cell();
        let b = base(&th);
        assert_eq!(
            label(LabelInput {
                total: -0.9,
                mitigated: true,
                sub: lane(-1.0),
                ..b
            }),
            "正常"
        );
    }

    #[test]
    fn should_label_tethered_for_low_teamfight_and_high_growth() {
        let th = label_threshold_cell();
        let b = base(&th);
        let sub = SubScores {
            teamfight: Some(-1.3),
            growth: Some(0.5),
            ..SubScores::default()
        };
        assert_eq!(
            label(LabelInput {
                win: true,
                total: 0.1,
                sub,
                ..b
            }),
            "缚地灵"
        );
    }

    #[test]
    fn should_ignore_sub_conditions_without_sub_thresholds() {
        let bare = ThresholdCell {
            sub: HashMap::new(),
            ..label_threshold_cell()
        };
        let b = base(&bare);
        assert_eq!(
            label(LabelInput {
                total: -0.6,
                mitigated: true,
                sub: lane(-3.0),
                ..b
            }),
            "正常"
        );
    }

    // ═════ 标签边界与规则互斥 ═════
    #[test]
    fn should_label_tried_exactly_at_p80() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                win: true,
                total: 0.5,
                ..base(&th)
            }),
            "尽力"
        );
    }

    #[test]
    fn should_label_dragged_exactly_at_p70() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                total: 0.3,
                ..base(&th)
            }),
            "被连累"
        );
    }

    #[test]
    fn should_not_label_outclassed_for_winner_exactly_at_p70() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                win: true,
                total: 0.3,
                mitigated: true,
                sub: lane(-1.5),
                ..base(&th)
            }),
            "正常"
        );
    }

    #[test]
    fn should_label_dragged_for_lone_best_exactly_at_p40() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                total: -0.1,
                team_best: true,
                ..base(&th)
            }),
            "被连累"
        );
    }

    #[test]
    fn should_use_p30_crime_line_with_timeline() {
        let th = label_threshold_cell();
        let b = base(&th);
        assert_eq!(label(LabelInput { total: -0.3, ..b }), "犯罪");
        assert_eq!(label(LabelInput { total: -0.29, ..b }), "正常");
        assert_eq!(label(LabelInput { total: -0.31, ..b }), "犯罪");
    }

    #[test]
    fn should_use_p20_crime_line_without_timeline() {
        let th = label_threshold_cell();
        let nt = LabelInput {
            has_timeline: false,
            ..base(&th)
        };
        assert_eq!(label(LabelInput { total: -0.5, ..nt }), "犯罪");
        assert_eq!(label(LabelInput { total: -0.49, ..nt }), "正常");
        assert_eq!(label(LabelInput { total: -0.51, ..nt }), "犯罪");
        assert_eq!(label(LabelInput { total: -0.3, ..nt }), "正常");
    }

    #[test]
    fn should_treat_lane_exactly_p10_as_low() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                total: -0.9,
                mitigated: true,
                sub: lane(-1.5),
                ..base(&th)
            }),
            "被爆"
        );
    }

    #[test]
    fn should_treat_death_quality_exactly_p10_as_low() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                total: -0.9,
                mitigated: true,
                sub: death_quality(-1.4),
                ..base(&th)
            }),
            "被爆"
        );
    }

    #[test]
    fn should_label_tethered_exactly_at_p10_and_p60() {
        let th = label_threshold_cell();
        let sub = SubScores {
            teamfight: Some(-1.2),
            growth: Some(0.3),
            ..SubScores::default()
        };
        assert_eq!(
            label(LabelInput {
                total: 0.0,
                sub,
                ..base(&th)
            }),
            "缚地灵"
        );
    }

    #[test]
    fn should_require_strictly_below_minus_one_for_lane_collapse() {
        assert!(!mitigation_evidence(None, &[Some(-1.0), Some(-1.0), Some(0.3)]).mitigated);
        assert!(mitigation_evidence(None, &[Some(-1.01), Some(-1.5), Some(-1.0)]).mitigated);
    }

    #[test]
    fn should_label_normal_for_winner_between_p70_and_p80_even_if_outclassed() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                win: true,
                total: 0.4,
                mitigated: true,
                sub: lane(-2.0),
                ..base(&th)
            }),
            "正常"
        );
    }

    #[test]
    fn should_never_label_winner_as_crime() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                win: true,
                total: -0.3,
                mitigated: false,
                ..base(&th)
            }),
            "正常"
        );
    }

    #[test]
    fn should_label_normal_for_mid_loser_with_low_lane_without_evidence() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                total: -0.2,
                sub: lane(-1.5),
                ..base(&th)
            }),
            "正常"
        );
    }

    #[test]
    fn should_require_both_tethered_conditions() {
        let th = label_threshold_cell();
        let b = base(&th);
        let tf = SubScores {
            teamfight: Some(-1.2),
            ..SubScores::default()
        };
        let gr = SubScores {
            growth: Some(0.3),
            ..SubScores::default()
        };
        assert_eq!(
            label(LabelInput {
                total: 0.0,
                sub: tf,
                ..b
            }),
            "正常"
        );
        assert_eq!(
            label(LabelInput {
                total: 0.0,
                sub: gr,
                ..b
            }),
            "正常"
        );
    }

    #[test]
    fn should_prefer_dragged_over_outclassed_for_lone_best() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                total: -0.05,
                team_best: true,
                mitigated: true,
                sub: lane(-2.0),
                ..base(&th)
            }),
            "被连累"
        );
    }

    // ═════ 犯罪只追主责（2026-11-14 真机标注） ═════
    #[test]
    fn should_not_label_non_worst_above_p10_as_crime() {
        let th = label_threshold_cell();
        let b = LabelInput {
            team_worst: false,
            ..base(&th)
        };
        assert_eq!(label(LabelInput { total: -0.6, ..b }), "正常");
        assert_eq!(label(LabelInput { total: -0.3, ..b }), "正常");
    }

    #[test]
    fn should_label_non_worst_at_or_below_p10_as_crime() {
        let th = label_threshold_cell();
        let b = LabelInput {
            team_worst: false,
            ..base(&th)
        };
        assert_eq!(label(LabelInput { total: -0.8, ..b }), "犯罪");
        assert_eq!(label(LabelInput { total: -1.2, ..b }), "犯罪");
    }

    #[test]
    fn should_use_crime_line_for_team_worst() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                team_worst: true,
                total: -0.3,
                ..base(&th)
            }),
            "犯罪"
        );
    }

    #[test]
    fn should_require_p10_for_non_worst_without_timeline() {
        let th = label_threshold_cell();
        let nt = LabelInput {
            has_timeline: false,
            team_worst: false,
            ..base(&th)
        };
        assert_eq!(label(LabelInput { total: -0.5, ..nt }), "正常");
        assert_eq!(label(LabelInput { total: -0.8, ..nt }), "犯罪");
    }

    // ═════ Carry（赞扬标签） ═════
    #[test]
    fn should_label_lone_best_winner_at_p90_as_carry() {
        let th = label_threshold_cell();
        let b = LabelInput {
            win: true,
            team_best: true,
            ..base(&th)
        };
        assert_eq!(label(LabelInput { total: 0.8, ..b }), "Carry");
        assert_eq!(label(LabelInput { total: 1.5, ..b }), "Carry");
    }

    #[test]
    fn should_label_non_best_winner_as_tried() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                win: true,
                team_best: false,
                total: 1.5,
                ..base(&th)
            }),
            "尽力"
        );
    }

    #[test]
    fn should_label_best_winner_below_p90_as_tried() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                win: true,
                team_best: true,
                total: 0.6,
                ..base(&th)
            }),
            "尽力"
        );
    }

    #[test]
    fn should_never_label_loser_as_carry() {
        let th = label_threshold_cell();
        assert_eq!(
            label(LabelInput {
                win: false,
                team_best: true,
                total: 1.5,
                ..base(&th)
            }),
            "被连累"
        );
    }

    // ═════ Rust 新增 ═════
    #[test]
    fn should_serialize_verdict_labels_as_ts_strings() {
        let all = [
            VerdictLabel::Carry,
            VerdictLabel::Tried,
            VerdictLabel::Crime,
            VerdictLabel::Stomped,
            VerdictLabel::Dragged,
            VerdictLabel::Tethered,
            VerdictLabel::Normal,
        ];
        let json: Vec<String> = all
            .iter()
            .map(|l| {
                serde_json::to_value(l)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            json,
            ["Carry", "尽力", "犯罪", "被爆", "被连累", "缚地灵", "正常"]
        );
        for l in all {
            assert_eq!(serde_json::to_value(l).unwrap(), l.as_str());
            assert_eq!(
                serde_json::from_value::<VerdictLabel>(l.as_str().into()).unwrap(),
                l
            );
        }
    }
}
