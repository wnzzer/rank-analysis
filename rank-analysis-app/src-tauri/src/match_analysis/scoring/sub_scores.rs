//! # 分项分与权重（TS `scoring/subScores.ts` + `scoring/weights.ts`）
//!
//! 各分项为若干 z 的均值（缺失的 z 跳过），再按位置权重加总成总分。单位均为「基准标准差」，
//! 0 = 同英雄同位置的平均水平。权重是手工设定的可调常量（2026-11-07 用户决定：不做逻辑回归），
//! 每组和为 1；某分项缺失时其权重在 [`combine_sub_scores`] 里按比例分摊给其余分项。

use serde::{Deserialize, Serialize};

use super::metrics::Metric;
use crate::match_analysis::position::TeamPosition;

/// 分项名（TS `SubScoreKey`），序列化为 camelCase
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum SubScoreKey {
    Lane,
    Teamfight,
    DeathQuality,
    Growth,
    Resources,
    Vision,
    Duty,
}

impl SubScoreKey {
    /// TS 键名（阈值 JSON `cells[*].sub` 的键）
    pub fn as_str(self) -> &'static str {
        match self {
            SubScoreKey::Lane => "lane",
            SubScoreKey::Teamfight => "teamfight",
            SubScoreKey::DeathQuality => "deathQuality",
            SubScoreKey::Growth => "growth",
            SubScoreKey::Resources => "resources",
            SubScoreKey::Vision => "vision",
            SubScoreKey::Duty => "duty",
        }
    }

    /// 中文名（TS `SUB_SCORE_CN`）
    pub fn cn(self) -> &'static str {
        match self {
            SubScoreKey::Lane => "对线",
            SubScoreKey::Teamfight => "团战",
            SubScoreKey::DeathQuality => "死亡质量",
            SubScoreKey::Growth => "发育",
            SubScoreKey::Resources => "资源",
            SubScoreKey::Vision => "视野",
            SubScoreKey::Duty => "职责",
        }
    }
}

/// 七个分项，顺序同 TS `SUB_SCORE_KEYS`（加总与分摊按这个顺序进行）
pub const SUB_SCORE_KEYS: [SubScoreKey; 7] = [
    SubScoreKey::Lane,
    SubScoreKey::Teamfight,
    SubScoreKey::DeathQuality,
    SubScoreKey::Growth,
    SubScoreKey::Resources,
    SubScoreKey::Vision,
    SubScoreKey::Duty,
];

/// 一组权重（TS `WeightProfile`）：只列该位置有的分项，没列的权重视为 0
pub type WeightProfile = [(SubScoreKey, f64)];

/// 上单
pub const WEIGHTS_TOP: &WeightProfile = &[
    (SubScoreKey::Lane, 0.3),
    (SubScoreKey::Teamfight, 0.2),
    (SubScoreKey::DeathQuality, 0.25),
    (SubScoreKey::Growth, 0.15),
    (SubScoreKey::Resources, 0.1),
];
/// 打野：「对线」= 与对面打野的经济 / 经验 / 补刀差（cs 含野怪，即野区资源差）；「职责」= 线上抓人
pub const WEIGHTS_JUNGLE: &WeightProfile = &[
    (SubScoreKey::Lane, 0.1),
    (SubScoreKey::Teamfight, 0.2),
    (SubScoreKey::DeathQuality, 0.2),
    (SubScoreKey::Growth, 0.1),
    (SubScoreKey::Resources, 0.25),
    (SubScoreKey::Duty, 0.15),
];
/// 中单：「职责」= 离线支援；有分路但位置未知时也用这一组
pub const WEIGHTS_MIDDLE: &WeightProfile = &[
    (SubScoreKey::Lane, 0.25),
    (SubScoreKey::Teamfight, 0.2),
    (SubScoreKey::DeathQuality, 0.2),
    (SubScoreKey::Growth, 0.15),
    (SubScoreKey::Resources, 0.1),
    (SubScoreKey::Duty, 0.1),
];
/// 下路
pub const WEIGHTS_BOTTOM: &WeightProfile = &[
    (SubScoreKey::Lane, 0.2),
    (SubScoreKey::Teamfight, 0.35),
    (SubScoreKey::DeathQuality, 0.2),
    (SubScoreKey::Growth, 0.15),
    (SubScoreKey::Resources, 0.1),
];
/// 辅助：「视野」= 每分钟视野分与每分钟控制守卫，「职责」= 游走收益。
/// 2026-11-09 对线 / 团战 / 死亡质量各挪 0.05 给职责（用户要求辅助阵亡减责）；
/// 2026-11-28 补发育 0.15 后整组除以 1.15 取两位小数（摆烂辅助的经济痕迹进总分，106 条标注上一致率持平）
pub const WEIGHTS_UTILITY: &WeightProfile = &[
    (SubScoreKey::Lane, 0.13),
    (SubScoreKey::Teamfight, 0.22),
    (SubScoreKey::DeathQuality, 0.17),
    (SubScoreKey::Growth, 0.13),
    (SubScoreKey::Resources, 0.09),
    (SubScoreKey::Vision, 0.13),
    (SubScoreKey::Duty, 0.13),
];
/// 无分路（大乱斗 / 海斗）：「发育」= 伤害 / 经济比
pub const WEIGHTS_NO_LANES: &WeightProfile = &[
    (SubScoreKey::Teamfight, 0.5),
    (SubScoreKey::DeathQuality, 0.3),
    (SubScoreKey::Growth, 0.2),
];

/// 全部权重组（TS `WEIGHTS` 的键值对）
pub const WEIGHT_PROFILES: [(&str, &WeightProfile); 6] = [
    ("TOP", WEIGHTS_TOP),
    ("JUNGLE", WEIGHTS_JUNGLE),
    ("MIDDLE", WEIGHTS_MIDDLE),
    ("BOTTOM", WEIGHTS_BOTTOM),
    ("UTILITY", WEIGHTS_UTILITY),
    ("NO_LANES", WEIGHTS_NO_LANES),
];

/// 对线分项的阵亡惩罚：对线 = mean(z 对位差) + 本系数 × goodness(对线期阵亡责任)
pub const LANE_DEATH_PENALTY: f64 = 0.5;

/// 某分项的权重（TS `profile[k] ?? 0`）
pub fn weight_of(profile: &WeightProfile, k: SubScoreKey) -> f64 {
    profile
        .iter()
        .find(|(key, _)| *key == k)
        .map_or(0.0, |(_, w)| *w)
}

/// 取某位置的权重组（TS `weightProfile`）：无分路用 [`WEIGHTS_NO_LANES`]；有分路但位置未知按中单组
pub fn weight_profile(position: TeamPosition, has_lanes: bool) -> &'static WeightProfile {
    if !has_lanes {
        return WEIGHTS_NO_LANES;
    }
    match position {
        TeamPosition::Top => WEIGHTS_TOP,
        TeamPosition::Jungle => WEIGHTS_JUNGLE,
        TeamPosition::Middle => WEIGHTS_MIDDLE,
        TeamPosition::Bottom => WEIGHTS_BOTTOM,
        TeamPosition::Utility => WEIGHTS_UTILITY,
        TeamPosition::Unknown => WEIGHTS_MIDDLE,
    }
}

/// 七个分项（TS `SubScores`）；不适用或无数据为 `None`
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SubScores {
    pub lane: Option<f64>,
    pub teamfight: Option<f64>,
    pub death_quality: Option<f64>,
    pub growth: Option<f64>,
    pub resources: Option<f64>,
    pub vision: Option<f64>,
    pub duty: Option<f64>,
}

impl SubScores {
    /// 按分项名取值
    pub fn get(&self, k: SubScoreKey) -> Option<f64> {
        match k {
            SubScoreKey::Lane => self.lane,
            SubScoreKey::Teamfight => self.teamfight,
            SubScoreKey::DeathQuality => self.death_quality,
            SubScoreKey::Growth => self.growth,
            SubScoreKey::Resources => self.resources,
            SubScoreKey::Vision => self.vision,
            SubScoreKey::Duty => self.duty,
        }
    }

    /// 按分项名写值
    pub fn set(&mut self, k: SubScoreKey, v: Option<f64>) {
        match k {
            SubScoreKey::Lane => self.lane = v,
            SubScoreKey::Teamfight => self.teamfight = v,
            SubScoreKey::DeathQuality => self.death_quality = v,
            SubScoreKey::Growth => self.growth = v,
            SubScoreKey::Resources => self.resources = v,
            SubScoreKey::Vision => self.vision = v,
            SubScoreKey::Duty => self.duty = v,
        }
    }
}

/// 「越低越好」的指标（TS `LOWER_IS_BETTER`）：分项里取这些指标时一律取负，符号只在本文件处理
pub const LOWER_IS_BETTER: [Metric; 5] = [
    Metric::DeathsPerMin,
    Metric::DeathCostPerMin,
    Metric::LaneDeathResponsibility,
    Metric::FightAbsenceRate,
    Metric::FightFirstDeathRate,
];

/// 有效值（非 None 且有限）的均值；全无为 `None`（TS `mean`：先和后除，按原顺序累加）
fn mean(xs: &[Option<f64>]) -> Option<f64> {
    let v: Vec<f64> = xs
        .iter()
        .flatten()
        .copied()
        .filter(|x| x.is_finite())
        .collect();
    if v.is_empty() {
        None
    } else {
        Some(v.iter().fold(0.0, |s, x| s + x) / v.len() as f64)
    }
}

/// 「职责」分项（第 2 层，TS `dutyScore`）：打野 = 抓人，中单 / 辅助 = 游走；其他位置为 `None`。
/// 只记收益：缺位的代价已经作为责任经 `blame_of` 进了死亡质量与对线期阵亡责任，这里再扣就是重复计罚
fn duty_score(position: TeamPosition, goodness: &impl Fn(Metric) -> Option<f64>) -> Option<f64> {
    match position {
        TeamPosition::Jungle => goodness(Metric::GankKills),
        TeamPosition::Middle => goodness(Metric::RoamKills),
        TeamPosition::Utility => goodness(Metric::RoamKills),
        _ => None,
    }
}

/// 计算七个分项（TS `computeSubScores`）；`z` 为某指标的 z（无值 / 无基准为 `None`）
pub fn compute_sub_scores(
    has_lanes: bool,
    position: TeamPosition,
    z: impl Fn(Metric) -> Option<f64>,
) -> SubScores {
    // 「越高越好」化的 z：LOWER_IS_BETTER 里的指标取负
    let goodness = |m: Metric| -> Option<f64> {
        match z(m) {
            Some(v) if LOWER_IS_BETTER.contains(&m) => Some(-v),
            other => other,
        }
    };
    let diffs = if has_lanes {
        mean(&[
            goodness(Metric::GoldDiff14),
            goodness(Metric::XpDiff14),
            goodness(Metric::CsDiff14),
        ])
    } else {
        None
    };
    SubScores {
        // 对线期阵亡相对基准的惩罚：z 经 goodness 翻号（比同位置平均死得少 = 加分）；无 z 时只看三差
        lane: diffs.map(|d| {
            d + LANE_DEATH_PENALTY * goodness(Metric::LaneDeathResponsibility).unwrap_or(0.0)
        }),
        teamfight: mean(&[
            goodness(Metric::KillParticipation),
            goodness(Metric::FightAbsenceRate),
            goodness(Metric::FightFirstDeathRate),
            goodness(Metric::DamagePerGold),
        ]),
        death_quality: goodness(Metric::DeathCostPerMin).or_else(|| goodness(Metric::DeathsPerMin)),
        growth: if has_lanes {
            mean(&[goodness(Metric::Gpm), goodness(Metric::Csm)])
        } else {
            goodness(Metric::DamagePerGold)
        },
        resources: mean(&[
            goodness(Metric::ObjectiveDamagePerMin),
            goodness(Metric::ObjectiveParticipation),
        ]),
        vision: mean(&[
            goodness(Metric::VisionPerMin),
            goodness(Metric::ControlWardsPerMin),
        ]),
        duty: if has_lanes {
            duty_score(position, &goodness)
        } else {
            None
        },
    }
}

/// 加总结果（TS `Combined`）；`contributions` 只有参与加总的分项有值（有效权重 × 分项）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Combined {
    pub total: f64,
    pub contributions: SubScores,
}

/// 按权重加总（TS `combineSubScores`）：缺失分项的权重按比例分摊给其余分项（有效权重 = w / Σ 可用 w）；
/// 无任何可用分项时 total = 0
pub fn combine_sub_scores(sub: &SubScores, profile: &WeightProfile) -> Combined {
    let avail: Vec<SubScoreKey> = SUB_SCORE_KEYS
        .iter()
        .copied()
        .filter(|&k| weight_of(profile, k) > 0.0 && sub.get(k).is_some())
        .collect();
    let w_sum = avail.iter().fold(0.0, |s, &k| s + weight_of(profile, k));
    if w_sum <= 0.0 {
        return Combined {
            total: 0.0,
            contributions: SubScores::default(),
        };
    }
    let mut contributions = SubScores::default();
    let mut total = 0.0;
    for k in avail {
        let Some(v) = sub.get(k) else {
            continue;
        };
        let c = (weight_of(profile, k) / w_sum) * v;
        contributions.set(k, Some(c));
        total += c;
    }
    Combined {
        total,
        contributions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::position::TeamPosition;
    use crate::match_analysis::scoring::metrics::Metric;
    use crate::match_analysis::scoring::test_helpers::assert_close;

    /// TS 用例的 z 表（未列出的指标为 null）
    fn z(m: Metric) -> Option<f64> {
        match m {
            Metric::GoldDiff14 => Some(1.0),
            Metric::XpDiff14 => Some(0.5),
            Metric::CsDiff14 => Some(0.0),
            Metric::KillParticipation => Some(1.0),
            Metric::FightAbsenceRate => Some(0.5),
            Metric::DamagePerGold => Some(0.2),
            Metric::DeathCostPerMin => Some(1.2),
            Metric::LaneDeathResponsibility => Some(1.5),
            Metric::DeathsPerMin => Some(2.0),
            Metric::Gpm => Some(0.4),
            Metric::Csm => Some(-0.2),
            Metric::ObjectiveDamagePerMin => Some(0.6),
            Metric::VisionPerMin => Some(-1.0),
            _ => None,
        }
    }

    /// 职责用例的 z 表（TS `dz`）
    fn zz(m: Metric) -> Option<f64> {
        match m {
            Metric::GankKills => Some(1.2),
            Metric::RoamKills => Some(0.8),
            Metric::PartnerAbsences => Some(1.0),
            _ => None,
        }
    }

    fn has(profile: &WeightProfile, k: SubScoreKey) -> bool {
        profile.iter().any(|(key, _)| *key == k)
    }

    // ═════ weights ═════
    #[test]
    fn should_sum_every_weight_profile_to_one() {
        for (name, profile) in WEIGHT_PROFILES {
            let sum = profile.iter().fold(0.0, |s, (_, w)| s + w);
            assert!((sum - 1.0).abs() < 0.005, "{name} 权重和 {sum}");
        }
    }

    #[test]
    fn should_use_middle_profile_for_unknown_and_no_lanes_profile_without_lanes() {
        assert_eq!(weight_profile(TeamPosition::Unknown, true), WEIGHTS_MIDDLE);
        assert_eq!(weight_profile(TeamPosition::Top, false), WEIGHTS_NO_LANES);
    }

    #[test]
    fn should_keep_lane_death_penalty_at_half() {
        assert_eq!(LANE_DEATH_PENALTY, 0.5);
    }

    // ═════ LOWER_IS_BETTER ═════
    #[test]
    fn should_register_lower_is_better_metrics_in_one_place() {
        let mut got: Vec<&str> = LOWER_IS_BETTER.iter().map(|m| m.as_str()).collect();
        got.sort();
        let mut want = vec![
            "deathCostPerMin",
            "deathsPerMin",
            "fightAbsenceRate",
            "fightFirstDeathRate",
            "laneDeathResponsibility",
        ];
        want.sort();
        assert_eq!(got, want);
    }

    // ═════ computeSubScores ═════
    #[test]
    fn should_average_z_per_sub_score_with_lanes() {
        let s = compute_sub_scores(true, TeamPosition::Top, z);
        assert_close(s.lane.unwrap(), -0.25, 2);
        assert_close(s.teamfight.unwrap(), 0.23333, 4);
        assert_close(s.death_quality.unwrap(), -1.2, 2);
        assert_close(s.growth.unwrap(), 0.1, 2);
        assert_close(s.resources.unwrap(), 0.6, 2);
        assert_close(s.vision.unwrap(), -1.0, 2);
    }

    #[test]
    fn should_not_penalize_lane_when_lane_deaths_match_baseline() {
        let s = compute_sub_scores(true, TeamPosition::Top, |m| {
            if m == Metric::LaneDeathResponsibility {
                Some(0.0)
            } else {
                z(m)
            }
        });
        assert_close(s.lane.unwrap(), 0.5, 2);
    }

    #[test]
    fn should_add_half_for_fewer_lane_deaths_and_ignore_missing_z() {
        let fewer = compute_sub_scores(true, TeamPosition::Top, |m| {
            if m == Metric::LaneDeathResponsibility {
                Some(-1.0)
            } else {
                z(m)
            }
        });
        assert_close(fewer.lane.unwrap(), 1.0, 2);
        let missing = compute_sub_scores(true, TeamPosition::Top, |m| {
            if m == Metric::LaneDeathResponsibility {
                None
            } else {
                z(m)
            }
        });
        assert_close(missing.lane.unwrap(), 0.5, 2);
    }

    #[test]
    fn should_drop_lane_and_use_damage_per_gold_for_growth_without_lanes() {
        let s = compute_sub_scores(false, TeamPosition::Top, z);
        assert_eq!(s.lane, None);
        assert_close(s.growth.unwrap(), 0.2, 2);
    }

    #[test]
    fn should_fall_back_to_deaths_per_min_without_death_cost() {
        let s = compute_sub_scores(true, TeamPosition::Top, |m| {
            if m == Metric::DeathCostPerMin {
                None
            } else {
                z(m)
            }
        });
        assert_close(s.death_quality.unwrap(), -2.0, 2);
    }

    // ═════ 职责分项（第 2 层） ═════
    #[test]
    fn should_score_jungle_duty_by_ganks_and_middle_by_roams() {
        assert_close(
            compute_sub_scores(true, TeamPosition::Jungle, zz)
                .duty
                .unwrap(),
            1.2,
            2,
        );
        assert_close(
            compute_sub_scores(true, TeamPosition::Middle, zz)
                .duty
                .unwrap(),
            0.8,
            2,
        );
    }

    #[test]
    fn should_score_support_duty_by_roams_only() {
        assert_close(
            compute_sub_scores(true, TeamPosition::Utility, zz)
                .duty
                .unwrap(),
            0.8,
            2,
        );
    }

    #[test]
    fn should_have_no_duty_for_top_bottom_and_no_lanes() {
        assert_eq!(compute_sub_scores(true, TeamPosition::Top, zz).duty, None);
        assert_eq!(
            compute_sub_scores(true, TeamPosition::Bottom, zz).duty,
            None
        );
        assert_eq!(
            compute_sub_scores(false, TeamPosition::Jungle, zz).duty,
            None
        );
    }

    #[test]
    fn should_weight_duty_only_for_jungle_middle_and_support() {
        assert!(weight_of(WEIGHTS_JUNGLE, SubScoreKey::Duty) > 0.0);
        assert!(weight_of(WEIGHTS_MIDDLE, SubScoreKey::Duty) > 0.0);
        assert!(weight_of(WEIGHTS_UTILITY, SubScoreKey::Duty) > 0.0);
        assert!(!has(WEIGHTS_TOP, SubScoreKey::Duty));
        assert!(!has(WEIGHTS_BOTTOM, SubScoreKey::Duty));
    }

    // ═════ 辅助的经济计入总分 ═════
    fn soraka() -> SubScores {
        SubScores {
            lane: Some(-1.36),
            teamfight: Some(-1.64),
            death_quality: Some(1.28),
            growth: Some(-2.09),
            resources: Some(-1.0),
            vision: Some(-2.25),
            duty: Some(-1.23),
        }
    }

    fn corki() -> SubScores {
        SubScores {
            lane: Some(-1.98),
            teamfight: Some(-1.71),
            death_quality: Some(1.15),
            growth: Some(-1.28),
            resources: Some(-1.21),
            vision: Some(-1.15),
            duty: None,
        }
    }

    #[test]
    fn should_include_growth_in_support_profile() {
        assert!(weight_of(WEIGHTS_UTILITY, SubScoreKey::Growth) > 0.0);
    }

    #[test]
    fn should_score_afk_support_below_dragged_adc() {
        let sup = combine_sub_scores(&soraka(), WEIGHTS_UTILITY).total;
        let adc = combine_sub_scores(&corki(), WEIGHTS_BOTTOM).total;
        assert!(sup < adc, "{sup} 应低于 {adc}");
    }

    // ═════ combineSubScores ═════
    fn sub() -> SubScores {
        SubScores {
            lane: Some(-0.25),
            teamfight: Some(0.7 / 3.0),
            death_quality: Some(-1.2),
            growth: Some(0.1),
            resources: Some(0.6),
            vision: Some(-1.0),
            duty: None,
        }
    }

    #[test]
    fn should_sum_weighted_sub_scores_for_top() {
        let c = combine_sub_scores(&sub(), WEIGHTS_TOP);
        assert_close(c.total, -0.253333, 5);
        assert_close(c.contributions.lane.unwrap(), -0.075, 2);
        assert_eq!(c.contributions.vision, None);
    }

    #[test]
    fn should_redistribute_missing_lane_weight() {
        let c = combine_sub_scores(
            &SubScores {
                lane: None,
                ..sub()
            },
            WEIGHTS_TOP,
        );
        assert_close(c.total, -0.254762, 5);
        assert_close(c.contributions.death_quality.unwrap(), -0.428571, 5);
    }

    #[test]
    fn should_total_zero_when_all_missing() {
        assert_eq!(
            combine_sub_scores(&SubScores::default(), WEIGHTS_TOP),
            Combined {
                total: 0.0,
                contributions: SubScores::default(),
            }
        );
    }

    // ═════ Rust 新增 ═════
    #[test]
    fn should_serialize_sub_scores_with_ts_keys() {
        let v = serde_json::to_value(sub()).unwrap();
        assert_eq!(v["deathQuality"], serde_json::json!(-1.2));
        assert!(v["duty"].is_null());
        assert_eq!(SubScoreKey::DeathQuality.as_str(), "deathQuality");
        assert_eq!(SubScoreKey::DeathQuality.cn(), "死亡质量");
        assert_eq!(
            SUB_SCORE_KEYS.map(|k| k.as_str()),
            [
                "lane",
                "teamfight",
                "deathQuality",
                "growth",
                "resources",
                "vision",
                "duty"
            ]
        );
    }
}
