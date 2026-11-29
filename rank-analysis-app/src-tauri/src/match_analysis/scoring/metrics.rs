//! # 评分指标（TS `scoring/metrics.ts`）
//!
//! - 终局指标：来自战绩终局数据，输入形状见 [`EndStatsInput`]（LCU 快照与 SGP SUMMARY 都能映射成它）
//! - 时间线指标：来自已 remap 的裁剪时间线，只在有时间线时有值（`timeline_metrics`）
//!
//! 任何指标拿不到时为 `None`（不当 0 用），由评分层跳过。「越低越好」指标（死亡类 / 缺席类）的符号统一在
//! `sub_scores::LOWER_IS_BETTER` 处理，这里只算原值。

use serde::{Deserialize, Serialize};

/// 指标名（TS `MetricName`）；[`Metric::as_str`] 即基准 JSON `cells[*].metrics` 的键
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Metric {
    Dpm,
    Gpm,
    Csm,
    Kda,
    KillParticipation,
    DeathsPerMin,
    VisionPerMin,
    DamagePerGold,
    ObjectiveDamagePerMin,
    CcPerMin,
    GoldDiff14,
    XpDiff14,
    CsDiff14,
    DeathCostPerMin,
    LaneDeathResponsibility,
    FightAbsenceRate,
    FightFirstDeathRate,
    ObjectiveParticipation,
    ControlWardsPerMin,
    GankKills,
    RoamKills,
    PartnerAbsences,
}

impl Metric {
    /// TS 指标名（camelCase）
    pub fn as_str(self) -> &'static str {
        match self {
            Metric::Dpm => "dpm",
            Metric::Gpm => "gpm",
            Metric::Csm => "csm",
            Metric::Kda => "kda",
            Metric::KillParticipation => "killParticipation",
            Metric::DeathsPerMin => "deathsPerMin",
            Metric::VisionPerMin => "visionPerMin",
            Metric::DamagePerGold => "damagePerGold",
            Metric::ObjectiveDamagePerMin => "objectiveDamagePerMin",
            Metric::CcPerMin => "ccPerMin",
            Metric::GoldDiff14 => "goldDiff14",
            Metric::XpDiff14 => "xpDiff14",
            Metric::CsDiff14 => "csDiff14",
            Metric::DeathCostPerMin => "deathCostPerMin",
            Metric::LaneDeathResponsibility => "laneDeathResponsibility",
            Metric::FightAbsenceRate => "fightAbsenceRate",
            Metric::FightFirstDeathRate => "fightFirstDeathRate",
            Metric::ObjectiveParticipation => "objectiveParticipation",
            Metric::ControlWardsPerMin => "controlWardsPerMin",
            Metric::GankKills => "gankKills",
            Metric::RoamKills => "roamKills",
            Metric::PartnerAbsences => "partnerAbsences",
        }
    }

    /// 是否终局指标（TS `END_METRICS` 成员）
    pub fn is_end(self) -> bool {
        END_METRICS.contains(&self)
    }
}

/// 终局指标名单（TS `END_METRICS`，顺序同 TS）
pub const END_METRICS: [Metric; 10] = [
    Metric::Dpm,
    Metric::Gpm,
    Metric::Csm,
    Metric::Kda,
    Metric::KillParticipation,
    Metric::DeathsPerMin,
    Metric::VisionPerMin,
    Metric::DamagePerGold,
    Metric::ObjectiveDamagePerMin,
    Metric::CcPerMin,
];

/// 时间线指标名单（TS `TIMELINE_METRICS`，顺序同 TS）
pub const TIMELINE_METRICS: [Metric; 12] = [
    Metric::GoldDiff14,
    Metric::XpDiff14,
    Metric::CsDiff14,
    Metric::DeathCostPerMin,
    Metric::LaneDeathResponsibility,
    Metric::FightAbsenceRate,
    Metric::FightFirstDeathRate,
    Metric::ObjectiveParticipation,
    Metric::ControlWardsPerMin,
    Metric::GankKills,
    Metric::RoamKills,
    Metric::PartnerAbsences,
];

/// 终局指标值（TS `EndMetricValues`）；`kill_participation` 为 0~1 小数（不是百分比）
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct EndMetricValues {
    pub dpm: Option<f64>,
    pub gpm: Option<f64>,
    pub csm: Option<f64>,
    pub kda: Option<f64>,
    pub kill_participation: Option<f64>,
    pub deaths_per_min: Option<f64>,
    pub vision_per_min: Option<f64>,
    pub damage_per_gold: Option<f64>,
    pub objective_damage_per_min: Option<f64>,
    pub cc_per_min: Option<f64>,
}

impl EndMetricValues {
    /// 按指标名取值；`m` 不是终局指标时为 `None`
    pub fn get(&self, m: Metric) -> Option<f64> {
        match m {
            Metric::Dpm => self.dpm,
            Metric::Gpm => self.gpm,
            Metric::Csm => self.csm,
            Metric::Kda => self.kda,
            Metric::KillParticipation => self.kill_participation,
            Metric::DeathsPerMin => self.deaths_per_min,
            Metric::VisionPerMin => self.vision_per_min,
            Metric::DamagePerGold => self.damage_per_gold,
            Metric::ObjectiveDamagePerMin => self.objective_damage_per_min,
            Metric::CcPerMin => self.cc_per_min,
            _ => None,
        }
    }
}

/// 时间线指标值（TS `TimelineMetricValues`）；计数类（`gankKills` 等）也存成 f64（JSON 数字）
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct TimelineMetricValues {
    #[serde(rename = "goldDiff14")]
    pub gold_diff14: Option<f64>,
    #[serde(rename = "xpDiff14")]
    pub xp_diff14: Option<f64>,
    #[serde(rename = "csDiff14")]
    pub cs_diff14: Option<f64>,
    pub death_cost_per_min: Option<f64>,
    pub lane_death_responsibility: Option<f64>,
    pub fight_absence_rate: Option<f64>,
    pub fight_first_death_rate: Option<f64>,
    pub objective_participation: Option<f64>,
    pub control_wards_per_min: Option<f64>,
    pub gank_kills: Option<f64>,
    pub roam_kills: Option<f64>,
    pub partner_absences: Option<f64>,
}

impl TimelineMetricValues {
    /// 按指标名取值；`m` 不是时间线指标时为 `None`
    pub fn get(&self, m: Metric) -> Option<f64> {
        match m {
            Metric::GoldDiff14 => self.gold_diff14,
            Metric::XpDiff14 => self.xp_diff14,
            Metric::CsDiff14 => self.cs_diff14,
            Metric::DeathCostPerMin => self.death_cost_per_min,
            Metric::LaneDeathResponsibility => self.lane_death_responsibility,
            Metric::FightAbsenceRate => self.fight_absence_rate,
            Metric::FightFirstDeathRate => self.fight_first_death_rate,
            Metric::ObjectiveParticipation => self.objective_participation,
            Metric::ControlWardsPerMin => self.control_wards_per_min,
            Metric::GankKills => self.gank_kills,
            Metric::RoamKills => self.roam_kills,
            Metric::PartnerAbsences => self.partner_absences,
            _ => None,
        }
    }
}

/// 终局指标输入（TS `EndStatsInput`，LCU 与 SGP SUMMARY 都能映射成它；全部按 JS number 存 f64）
///
/// - `team_kills`: 本队总击杀（参团率分母）
/// - `cs`: 小兵 + 野怪
/// - `vision_score` / `objective_damage` / `cc_seconds`: 拿不到时为 `None`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EndStatsInput {
    pub duration_sec: f64,
    pub kills: f64,
    pub deaths: f64,
    pub assists: f64,
    pub team_kills: f64,
    pub damage_to_champions: f64,
    pub gold: f64,
    pub cs: f64,
    pub vision_score: Option<f64>,
    pub objective_damage: Option<f64>,
    pub cc_seconds: Option<f64>,
}

/// 计算终局指标（TS `endMetrics`）：每分钟类在时长 ≤ 0 时为 `None`；0 死亡 KDA 按 1 死计；队伍 0 击杀参团率按 1 计
pub fn end_metrics(s: &EndStatsInput) -> EndMetricValues {
    let min = s.duration_sec / 60.0;
    let per_min = |v: Option<f64>| -> Option<f64> {
        match v {
            Some(v) if min > 0.0 => Some(v / min),
            _ => None,
        }
    };
    EndMetricValues {
        dpm: per_min(Some(s.damage_to_champions)),
        gpm: per_min(Some(s.gold)),
        csm: per_min(Some(s.cs)),
        kda: Some((s.kills + s.assists) / s.deaths.max(1.0)),
        kill_participation: Some((s.kills + s.assists) / s.team_kills.max(1.0)),
        deaths_per_min: per_min(Some(s.deaths)),
        vision_per_min: per_min(s.vision_score),
        damage_per_gold: if s.gold > 0.0 {
            Some(s.damage_to_champions / s.gold)
        } else {
            None
        },
        objective_damage_per_min: per_min(s.objective_damage),
        cc_per_min: per_min(s.cc_seconds),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ═════ metrics.spec.ts：endMetrics ═════
    #[test]
    fn should_compute_end_metrics_of_a_30_minute_game() {
        let m = end_metrics(&EndStatsInput {
            duration_sec: 1800.0,
            kills: 6.0,
            deaths: 3.0,
            assists: 9.0,
            team_kills: 30.0,
            damage_to_champions: 24000.0,
            gold: 12000.0,
            cs: 210.0,
            vision_score: Some(30.0),
            objective_damage: Some(6000.0),
            cc_seconds: Some(45.0),
        });
        assert_eq!(
            m,
            EndMetricValues {
                dpm: Some(800.0),
                gpm: Some(400.0),
                csm: Some(7.0),
                kda: Some(5.0),
                kill_participation: Some(0.5),
                deaths_per_min: Some(0.1),
                vision_per_min: Some(1.0),
                damage_per_gold: Some(2.0),
                objective_damage_per_min: Some(200.0),
                cc_per_min: Some(1.5),
            }
        );
    }

    #[test]
    fn should_null_missing_fields_and_floor_deaths_and_team_kills_at_one() {
        let m = end_metrics(&EndStatsInput {
            duration_sec: 600.0,
            kills: 0.0,
            deaths: 0.0,
            assists: 0.0,
            team_kills: 0.0,
            damage_to_champions: 0.0,
            gold: 0.0,
            cs: 0.0,
            vision_score: None,
            objective_damage: None,
            cc_seconds: None,
        });
        assert_eq!(m.kda, Some(0.0));
        assert_eq!(m.kill_participation, Some(0.0));
        assert_eq!(m.vision_per_min, None);
        assert_eq!(m.objective_damage_per_min, None);
        assert_eq!(m.cc_per_min, None);
        assert_eq!(m.damage_per_gold, None);
    }

    // ═════ Rust 新增 ═════
    /// 22 个指标名与 TS 一致、互不重复，且入库基准 JSON 里出现的每个指标键都在名单内
    #[test]
    fn should_name_metrics_like_ts_and_cover_baseline_json_keys() {
        use crate::match_analysis::scoring::baseline::DEFAULT_SCORING_DATA;
        use std::collections::HashSet;
        let names: HashSet<&str> = END_METRICS
            .iter()
            .chain(TIMELINE_METRICS.iter())
            .map(|m| m.as_str())
            .collect();
        assert_eq!(names.len(), 22);
        assert!(END_METRICS.iter().all(|m| m.is_end()));
        assert!(TIMELINE_METRICS.iter().all(|m| !m.is_end()));
        for cell in DEFAULT_SCORING_DATA.baseline.cells.values() {
            for key in cell.metrics.keys() {
                assert!(names.contains(key.as_str()), "基准里有未知指标 {key}");
            }
        }
        assert_eq!(Metric::GoldDiff14.as_str(), "goldDiff14");
        assert_eq!(Metric::CcPerMin.as_str(), "ccPerMin");
    }
}
