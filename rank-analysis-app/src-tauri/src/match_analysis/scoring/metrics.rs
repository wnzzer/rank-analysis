//! # 评分指标（TS `scoring/metrics.ts`）
//!
//! - 终局指标：来自战绩终局数据，输入形状见 [`EndStatsInput`]（LCU 快照与 SGP SUMMARY 都能映射成它）
//! - 时间线指标：来自已 remap 的裁剪时间线，只在有时间线时有值（[`timeline_metrics`]）
//!
//! 任何指标拿不到时为 `None`（不当 0 用），由评分层跳过。「越低越好」指标（死亡类 / 缺席类）的符号统一在
//! `sub_scores::LOWER_IS_BETTER` 处理，这里只算原值。

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::death_attribution::{blame_of, in_own_lane_area, AttributedDeath, LANE_PHASE_MS};
use crate::lcu::api::timeline::SlimEvent;
use crate::match_analysis::timeline::fight::{cluster_fights, fight_presence};
use crate::match_analysis::timeline::geometry::{dist, position_at};
use crate::match_analysis::timeline::labels::zone_of;
use crate::match_analysis::timeline::lane::lane_opponent;
use crate::match_analysis::timeline::team_context::lane_check_frame;
use crate::match_analysis::timeline::CardInput;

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

/// 野区判定（TS `isJungleZone`）：`zone_of` 的野区名都以「野区」结尾
fn is_jungle_zone(zone: &str) -> bool {
    zone.ends_with("野区")
}

/// 野怪参与：距野怪坑 ≤2500 码算在场
const OBJECTIVE_RADIUS: f64 = 2500.0;

/// 大型野怪击杀的取值视图（TS `Elite`）
struct EliteView {
    timestamp: i64,
    killer_id: i64,
    killer_team_id: i64,
    x: i64,
    y: i64,
}

/// 对线期英雄击杀的取值视图（TS `Kill`，只用到这几项）
struct LaneKill<'a> {
    killer_id: i64,
    victim_id: i64,
    assisting: &'a [i64],
    x: i64,
    y: i64,
}

/// 计算名册内每位玩家的时间线指标（TS `timelineMetrics`）。
///
/// - `deaths`: [`attribute_deaths`](super::death_attribution::attribute_deaths) 的结果
/// - `duration_sec`: 对局时长（秒）；≤ 0 时每分钟类指标为 `None`
///
/// 返回 participantId → 指标；名册 pid 重复时后者覆盖（同 TS `out[pid] = …`）
pub fn timeline_metrics(
    input: &CardInput,
    deaths: &[AttributedDeath],
    duration_sec: i64,
) -> BTreeMap<i64, TimelineMetricValues> {
    let (tl, roster, has_lanes) = (&input.tl, &input.roster, input.has_lanes);
    let minutes = duration_sec as f64 / 60.0;
    let per_min = |v: f64| -> Option<f64> {
        if minutes > 0.0 {
            Some(v / minutes)
        } else {
            None
        }
    };
    let frame = if has_lanes {
        lane_check_frame(input)
    } else {
        None
    };
    let fights = cluster_fights(input);
    let presence: Vec<Vec<i64>> = fights.iter().map(|f| fight_presence(input, f)).collect();
    // TS `new Map(roster.map(...))`：pid 重复时后者覆盖
    let team_of: HashMap<i64, i64> = roster
        .iter()
        .map(|r| (r.participant_id, r.team_id))
        .collect();
    let elites: Vec<EliteView> = tl
        .events
        .iter()
        .filter_map(|e| match e {
            SlimEvent::EliteMonsterKill {
                timestamp,
                killer_id,
                killer_team_id,
                x,
                y,
                ..
            } => Some(EliteView {
                timestamp: *timestamp,
                killer_id: *killer_id,
                killer_team_id: *killer_team_id,
                x: *x,
                y: *y,
            }),
            _ => None,
        })
        .collect();
    let lane_kills: Vec<LaneKill<'_>> = if has_lanes {
        tl.events
            .iter()
            .filter_map(|e| match e {
                SlimEvent::ChampionKill {
                    timestamp,
                    killer_id,
                    victim_id,
                    assisting,
                    x,
                    y,
                    ..
                } if *timestamp < LANE_PHASE_MS => Some(LaneKill {
                    killer_id: *killer_id,
                    victim_id: *victim_id,
                    assisting,
                    x: *x,
                    y: *y,
                }),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    let n_fights = fights.len() as f64;
    let mut out = BTreeMap::new();

    for me in roster {
        let pid = me.participant_id;
        let (mut gold_diff14, mut xp_diff14, mut cs_diff14) = (None, None, None);
        if let Some(f) = frame {
            let opp = lane_opponent(roster, pid);
            let a = f.players.iter().find(|p| p.participant_id == pid);
            let b = opp.and_then(|o| {
                f.players
                    .iter()
                    .find(|p| p.participant_id == o.participant_id)
            });
            if let (Some(a), Some(b)) = (a, b) {
                gold_diff14 = Some((a.total_gold - b.total_gold) as f64);
                xp_diff14 = Some((a.xp - b.xp) as f64);
                cs_diff14 = Some((a.cs - b.cs) as f64);
            }
        }

        // 本人阵亡 + 作为缺位搭档分担的阵亡（blame_of 对无关阵亡返回 0）
        let cost = deaths
            .iter()
            .fold(0.0, |s, d| s + blame_of(d, pid) * d.consequence);

        // 对线期（< 14 分钟）阵亡责任之和：作为基线指标，让「正常死 1~2 次」不被扣分
        let lane_death_responsibility = deaths
            .iter()
            .filter(|d| d.timestamp < LANE_PHASE_MS)
            .fold(0.0, |s, d| s + blame_of(d, pid));

        let own_elites: Vec<&EliteView> = elites
            .iter()
            .filter(|e| e.killer_team_id == me.team_id)
            .collect();
        let at_objective = own_elites
            .iter()
            .filter(|e| {
                e.killer_id == pid
                    || position_at(tl, pid, e.timestamp)
                        .is_some_and(|p| dist(p.x, p.y, e.x as f64, e.y as f64) <= OBJECTIVE_RADIUS)
            })
            .count();

        // 职责指标（第 2 层）：对线期本人参与（击杀或助攻）的敌方阵亡
        let joined: Vec<&LaneKill<'_>> = lane_kills
            .iter()
            .filter(|k| {
                team_of.get(&k.victim_id).is_some_and(|t| *t != me.team_id)
                    && (k.killer_id == pid || k.assisting.contains(&pid))
            })
            .collect();
        // 抓人：发生在野区以外（三路与河道）——打野去线上的收益
        let gank_kills = has_lanes.then(|| {
            joined
                .iter()
                .filter(|k| !is_jungle_zone(&zone_of(k.x as f64, k.y as f64, input.map_id)))
                .count() as f64
        });
        // 游走：发生在本人分路区域以外——中单 / 辅助离线支援的收益
        let roam_kills = has_lanes.then(|| {
            joined
                .iter()
                .filter(|k| !in_own_lane_area(me, k.x as f64, k.y as f64, input.map_id))
                .count() as f64
        });
        // 搭档缺位：职责表里「该在身边却不在」的次数
        let partner_absences = has_lanes.then(|| {
            deaths
                .iter()
                .filter(|d| d.absent_partner.is_some_and(|a| a.participant_id == pid))
                .count() as f64
        });

        let control_wards = tl
            .events
            .iter()
            .filter(|e| {
                matches!(e, SlimEvent::WardPlaced { creator_id, ward_type, .. }
                    if *creator_id == pid && ward_type.as_str() == "CONTROL_WARD")
            })
            .count();

        out.insert(
            pid,
            TimelineMetricValues {
                gold_diff14,
                xp_diff14,
                cs_diff14,
                death_cost_per_min: per_min(cost),
                lane_death_responsibility: Some(lane_death_responsibility),
                fight_absence_rate: (!fights.is_empty()).then(|| {
                    presence.iter().filter(|set| !set.contains(&pid)).count() as f64 / n_fights
                }),
                fight_first_death_rate: (!fights.is_empty()).then(|| {
                    fights
                        .iter()
                        .filter(|f| {
                            f.kills
                                .iter()
                                .find(|k| team_of.get(&k.victim_id) == Some(&me.team_id))
                                .is_some_and(|k| k.victim_id == pid)
                        })
                        .count() as f64
                        / n_fights
                }),
                objective_participation: if own_elites.is_empty() {
                    None
                } else {
                    Some(at_objective as f64 / own_elites.len() as f64)
                },
                control_wards_per_min: per_min(control_wards as f64),
                gank_kills,
                roam_kills,
                partner_absences,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::{SlimEvent, SlimPlayerFrame, SlimTimeline};
    use crate::match_analysis::scoring::death_attribution::{
        AbsentPartner, AttributedDeath, DeathKind,
    };
    use crate::match_analysis::scoring::test_helpers::assert_close;
    use crate::match_analysis::timeline::test_helpers::{at, frame, input, pf, timeline};
    use std::collections::BTreeMap;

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

    // ═════ metrics.spec.ts：timelineMetrics ═════
    const MIN: i64 = 60000;
    const T20: i64 = 20 * MIN;

    /// TS `kill(timestamp, victimId, killerId)`：无助攻、坐标 (7000, 7000)
    fn kill(timestamp: i64, victim_id: i64, killer_id: i64) -> SlimEvent {
        kill_at(timestamp, victim_id, killer_id, &[], 7000, 7000)
    }

    fn kill_at(
        timestamp: i64,
        victim_id: i64,
        killer_id: i64,
        assisting: &[i64],
        x: i64,
        y: i64,
    ) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting: assisting.to_vec(),
            x,
            y,
            bounty: 300,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    fn ward(timestamp: i64, creator_id: i64, ward_type: &str) -> SlimEvent {
        SlimEvent::WardPlaced {
            timestamp,
            creator_id,
            ward_type: ward_type.to_string(),
        }
    }

    /// TS `fightPos`：1/2/3/6/7/8 在中路，9/10 在红方基地，4/5 缺省 (0, 0)
    fn fight_pos() -> Vec<SlimPlayerFrame> {
        let mut v: Vec<SlimPlayerFrame> = [1, 2, 3, 6, 7, 8]
            .into_iter()
            .map(|id| at(id, 7000, 7000))
            .collect();
        v.push(at(9, 14000, 14000));
        v.push(at(10, 14000, 14000));
        v
    }

    /// TS `tl`：14 分钟对位帧、20/21 分钟团战帧，3 次眼、3 次连续击杀与一条小龙
    fn tl() -> SlimTimeline {
        timeline(
            vec![
                frame(
                    14 * MIN,
                    vec![
                        SlimPlayerFrame {
                            total_gold: 6000,
                            xp: 7000,
                            cs: 110,
                            ..pf(1)
                        },
                        SlimPlayerFrame {
                            total_gold: 5000,
                            xp: 6500,
                            cs: 100,
                            ..pf(6)
                        },
                    ],
                ),
                frame(T20, fight_pos()),
                frame(21 * MIN, fight_pos()),
            ],
            vec![
                ward(MIN, 5, "CONTROL_WARD"),
                ward(2 * MIN, 5, "CONTROL_WARD"),
                ward(3 * MIN, 5, "SIGHT_WARD"),
                kill(T20, 6, 1),
                kill(T20 + 5000, 7, 2),
                kill(T20 + 10000, 8, 3),
                SlimEvent::EliteMonsterKill {
                    timestamp: T20 + 30000,
                    killer_id: 2,
                    killer_team_id: 100,
                    monster_type: "DRAGON".to_string(),
                    monster_sub_type: String::new(),
                    x: 9866,
                    y: 4414,
                },
            ],
        )
    }

    fn death(
        victim_id: i64,
        timestamp: i64,
        kind: DeathKind,
        responsibility: f64,
        consequence: f64,
    ) -> AttributedDeath {
        AttributedDeath {
            victim_id,
            timestamp,
            kind,
            responsibility,
            enemies: 1,
            allies: 1,
            absent_partner: None,
            consequence,
            traded: None,
        }
    }

    /// TS `deaths`：6 号 20 分钟团战阵亡，责任 0.6、后果 2
    fn deaths() -> Vec<AttributedDeath> {
        vec![death(6, T20, DeathKind::Fight, 0.6, 2.0)]
    }

    /// TS describe 级的 `m = timelineMetrics(input(tl), deaths, 1500)`
    fn m() -> BTreeMap<i64, TimelineMetricValues> {
        timeline_metrics(&input(tl()), &deaths(), 1500)
    }

    #[test]
    fn should_diff_gold_xp_cs_against_lane_opponent_at_14() {
        let m = m();
        assert_eq!(
            [m[&1].gold_diff14, m[&1].xp_diff14, m[&1].cs_diff14],
            [Some(1000.0), Some(500.0), Some(10.0)]
        );
        assert_eq!(
            [m[&6].gold_diff14, m[&6].xp_diff14, m[&6].cs_diff14],
            [Some(-1000.0), Some(-500.0), Some(-10.0)]
        );
        assert_eq!(m[&2].gold_diff14, Some(0.0));
    }

    #[test]
    fn should_sum_responsibility_times_consequence_per_minute() {
        let m = m();
        assert_close(m[&6].death_cost_per_min.unwrap(), 0.048, 2);
        assert_eq!(m[&1].death_cost_per_min, Some(0.0));
    }

    #[test]
    fn should_sum_lane_phase_responsibility_only() {
        let mut all = deaths();
        all.push(death(1, 5 * MIN, DeathKind::Solo, 1.0, 1.0));
        all.push(death(1, 10 * MIN, DeathKind::Ganked, 0.5, 1.0));
        all.push(death(1, 20 * MIN, DeathKind::Solo, 1.0, 1.0));
        let e = timeline_metrics(&input(tl()), &all, 1500);
        assert_close(e[&1].lane_death_responsibility.unwrap(), 1.5, 2);
        assert_eq!(e[&6].lane_death_responsibility, Some(0.0));
    }

    #[test]
    fn should_charge_absent_partner_share() {
        let roam = AttributedDeath {
            victim_id: 4,
            timestamp: 6 * MIN,
            kind: DeathKind::Isolated,
            responsibility: 0.7,
            enemies: 2,
            allies: 1,
            absent_partner: Some(AbsentPartner {
                participant_id: 5,
                share: 0.3,
            }),
            consequence: 2.0,
            traded: None,
        };
        let e = timeline_metrics(&input(tl()), &[roam], 1500);
        assert_close(e[&4].death_cost_per_min.unwrap(), (0.7 * 2.0) / 25.0, 2);
        assert_close(e[&5].death_cost_per_min.unwrap(), (0.3 * 2.0) / 25.0, 2);
        assert_close(e[&5].lane_death_responsibility.unwrap(), 0.3, 2);
        assert_eq!(e[&3].death_cost_per_min, Some(0.0));
    }

    #[test]
    fn should_rate_fight_absence_and_first_death() {
        let m = m();
        assert_eq!(m[&1].fight_absence_rate, Some(0.0));
        assert_eq!(m[&4].fight_absence_rate, Some(1.0));
        assert_eq!(m[&9].fight_absence_rate, Some(1.0));
        assert_eq!(m[&6].fight_first_death_rate, Some(1.0));
        assert_eq!(m[&7].fight_first_death_rate, Some(0.0));
        assert_eq!(m[&1].fight_first_death_rate, Some(0.0));
    }

    #[test]
    fn should_rate_objective_participation_or_null() {
        let m = m();
        assert_eq!(m[&2].objective_participation, Some(1.0));
        assert_eq!(m[&1].objective_participation, Some(0.0));
        assert_eq!(m[&6].objective_participation, None);
    }

    #[test]
    fn should_count_control_wards_per_minute() {
        let m = m();
        assert_close(m[&5].control_wards_per_min.unwrap(), 0.08, 2);
        assert_eq!(m[&1].control_wards_per_min, Some(0.0));
    }

    #[test]
    fn should_null_lane_diffs_without_lanes() {
        let mut i = input(tl());
        i.has_lanes = false;
        assert_eq!(timeline_metrics(&i, &deaths(), 1500)[&1].gold_diff14, None);
    }

    #[test]
    fn should_null_fight_rates_without_fights() {
        let quiet = timeline_metrics(&input(timeline(tl().frames, vec![])), &[], 1500);
        assert_eq!(quiet[&1].fight_absence_rate, None);
        assert_eq!(quiet[&1].fight_first_death_rate, None);
    }

    // ═════ metrics.spec.ts：职责指标（第 2 层） ═════
    fn duty_events() -> Vec<SlimEvent> {
        vec![
            kill_at(5 * MIN, 6, 1, &[2], 1000, 10000), // 上路：打野 2 来抓
            kill_at(6 * MIN, 9, 4, &[3, 5], 13000, 2000), // 下路：中单 3 游走、辅助 5 在线上
            kill_at(7 * MIN, 8, 3, &[5], 7000, 7000),  // 中路：辅助 5 游走
            kill_at(8 * MIN, 7, 2, &[], 4000, 6500),   // 蓝方野区：打野 2 反野，不算抓人
            kill_at(15 * MIN, 6, 2, &[3], 1000, 10000), // 过了对线期，不计
            kill_at(9 * MIN, 2, 7, &[], 1000, 10000),  // 己方阵亡，不计
        ]
    }

    fn absent() -> AttributedDeath {
        AttributedDeath {
            victim_id: 4,
            timestamp: 10 * MIN,
            kind: DeathKind::Isolated,
            responsibility: 0.7,
            enemies: 2,
            allies: 1,
            absent_partner: Some(AbsentPartner {
                participant_id: 5,
                share: 0.3,
            }),
            consequence: 1.0,
            traded: None,
        }
    }

    fn duty_m() -> BTreeMap<i64, TimelineMetricValues> {
        timeline_metrics(&input(timeline(vec![], duty_events())), &[absent()], 1500)
    }

    #[test]
    fn should_count_lane_phase_kills_outside_jungle_as_ganks() {
        let m = duty_m();
        assert_eq!(m[&2].gank_kills, Some(1.0));
        assert_eq!(m[&3].gank_kills, Some(2.0));
    }

    #[test]
    fn should_count_lane_phase_kills_outside_own_lane_as_roams() {
        let m = duty_m();
        assert_eq!(m[&3].roam_kills, Some(1.0));
        assert_eq!(m[&5].roam_kills, Some(1.0));
        assert_eq!(m[&1].roam_kills, Some(0.0));
        assert_eq!(m[&2].roam_kills, Some(1.0));
    }

    #[test]
    fn should_count_partner_absences_on_absent_support_only() {
        let m = duty_m();
        assert_eq!(m[&5].partner_absences, Some(1.0));
        assert_eq!(m[&4].partner_absences, Some(0.0));
    }

    #[test]
    fn should_null_duty_metrics_without_lanes() {
        let mut i = input(timeline(vec![], duty_events()));
        i.has_lanes = false;
        let n = timeline_metrics(&i, &[absent()], 1500);
        assert_eq!(
            [n[&2].gank_kills, n[&3].roam_kills, n[&5].partner_absences],
            [None, None, None]
        );
    }

    // ═════ Rust 新增 ═════
    /// JSON 以 pid 字符串为键（TS `Record<number, …>`），字段名与 TS 一致
    #[test]
    fn should_key_metrics_by_pid_and_name_fields_like_ts() {
        let v = serde_json::to_value(m()).unwrap();
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 10);
        assert_eq!(v["1"]["goldDiff14"], serde_json::json!(1000.0));
        assert!(v["6"]["objectiveParticipation"].is_null());
        assert!(v["1"].get("laneDeathResponsibility").is_some());
    }
}
