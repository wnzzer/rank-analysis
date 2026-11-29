//! # 复活时间估算（P2-F2，P3 落地）
//!
//! 时间线没有复活事件，阵亡玩家的帧坐标停在倒地处（规格待办 (d) 的实测：阵亡后首帧 55% 仍在倒地点 300 码内），
//! 「下一帧出现在泉水」推不出复活，只能按「等级 × 游戏时间」估算：复活等待 = 基础等待(等级) × (1 + 时间影响系数)。
//! 常数取英雄联盟 wiki「Death」页的现行口径，**经 `examples/respawn_check` 在真实时间线上核实**（估算区间内不应有本人的主动事件）。
//! 等级取阵亡时刻之前（含）最后一帧里该玩家的 `level`，帧缺该玩家时按 1 级。

use super::geometry::{dist, position_at};
use super::RosterPlayer;
use crate::lcu::api::timeline::{SlimEvent, SlimTimeline};

/// 基础复活等待（秒），下标 = 等级 − 1
pub const BASE_RESPAWN_SECONDS: [f64; 18] = [
    6.0, 6.0, 8.0, 8.0, 10.0, 12.0, 16.0, 21.0, 26.0, 32.5, 35.0, 37.5, 40.0, 42.5, 45.0, 47.5,
    50.0, 52.5,
];

/// 时间影响系数（游戏分钟 → 加成比例）：15 分钟前 0；之后每过半分钟（向上取整）递增，15–30 分钟每步 0.425%、
/// 30–45 分钟每步 0.30%（自 12.75% 起）、45–55 分钟每步 1.45%（自 21.75% 起）；封顶 50%
pub fn time_impact_factor(minutes: f64) -> f64 {
    let tif = if minutes < 15.0 {
        0.0
    } else if minutes < 30.0 {
        (2.0 * (minutes - 15.0)).ceil() * 0.00425
    } else if minutes < 45.0 {
        0.1275 + (2.0 * (minutes - 30.0)).ceil() * 0.003
    } else if minutes < 55.0 {
        0.2175 + (2.0 * (minutes - 45.0)).ceil() * 0.0145
    } else {
        0.5
    };
    tif.min(0.5)
}

/// 在 `at_ms` 时刻以 `level` 级阵亡的估算复活等待（毫秒）；等级截到 1..=18
pub fn respawn_ms(level: i64, at_ms: i64) -> f64 {
    let idx = (level.clamp(1, 18) - 1) as usize;
    BASE_RESPAWN_SECONDS[idx] * 1000.0 * (1.0 + time_impact_factor(at_ms as f64 / 60000.0))
}

/// `ms` 时刻之前（含）最后一帧里该玩家的等级；没有这样的帧时为 1
pub fn level_at(tl: &SlimTimeline, pid: i64, ms: i64) -> i64 {
    tl.frames
        .iter()
        .rev()
        .filter(|f| f.timestamp <= ms)
        .find_map(|f| f.players.iter().find(|p| p.participant_id == pid))
        .map_or(1, |p| p.level)
}

/// 一次阵亡的估算阵亡区间 `[start, end)`（毫秒）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeadInterval {
    pub participant_id: i64,
    pub start: i64,
    pub end: f64,
}

/// 时间线里每次英雄阵亡（victimId > 0）的估算阵亡区间，按事件顺序
pub fn dead_intervals(tl: &SlimTimeline) -> Vec<DeadInterval> {
    tl.events
        .iter()
        .filter_map(|e| match e {
            SlimEvent::ChampionKill {
                timestamp,
                victim_id,
                ..
            } if *victim_id > 0 => Some(DeadInterval {
                participant_id: *victim_id,
                start: *timestamp,
                end: *timestamp as f64
                    + respawn_ms(level_at(tl, *victim_id, *timestamp), *timestamp),
            }),
            _ => None,
        })
        .collect()
}

/// `pid` 在 `ms` 时刻是否处于某个估算阵亡区间（`start ≤ ms < end`；同一时刻被击杀算已倒）
pub fn is_down(intervals: &[DeadInterval], pid: i64, ms: i64) -> bool {
    intervals
        .iter()
        .any(|d| d.participant_id == pid && d.start <= ms && (ms as f64) < d.end)
}

/// 阵亡时刻的队友处境（P2-F2）
///
/// - `nearest_alive`: 未倒队友里离 (x, y) 最近者的距离（帧插值，约值）；没有未倒且有位置的队友时为 `None`
/// - `down`: 此刻处于估算阵亡区间的队友数（不论有无位置）
/// - `any_position`: 是否有任何队友有帧位置（全无时与 TS `nearestAllyDistance` 返回 null 同义）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AllyProximity {
    pub nearest_alive: Option<f64>,
    pub down: usize,
    pub any_position: bool,
}

/// 计算阵亡时刻的队友处境（P2-F2 死亡卡用；阵亡归责的同类改动推迟，见规格待办）
pub fn ally_proximity(
    tl: &SlimTimeline,
    roster: &[RosterPlayer],
    victim: &RosterPlayer,
    x: i64,
    y: i64,
    ms: i64,
    intervals: &[DeadInterval],
) -> AllyProximity {
    let mut out = AllyProximity {
        nearest_alive: None,
        down: 0,
        any_position: false,
    };
    for ally in roster {
        if ally.team_id != victim.team_id || ally.participant_id == victim.participant_id {
            continue;
        }
        let down = is_down(intervals, ally.participant_id, ms);
        if down {
            out.down += 1;
        }
        let Some(p) = position_at(tl, ally.participant_id, ms) else {
            continue;
        };
        out.any_position = true;
        if down {
            continue;
        }
        let d = dist(p.x, p.y, x as f64, y as f64);
        if out.nearest_alive.is_none_or(|n| d < n) {
            out.nearest_alive = Some(d);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::SlimPlayerFrame;
    use crate::match_analysis::timeline::test_helpers::{at, frame, pf, roster, timeline};

    const MIN: i64 = 60000;

    fn kill(timestamp: i64, victim_id: i64) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id: 6,
            victim_id,
            assisting: vec![],
            x: 7000,
            y: 7000,
            bounty: 300,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    #[test]
    fn should_use_base_respawn_by_level_before_15_minutes() {
        assert_eq!(respawn_ms(1, 0), 6000.0);
        assert_eq!(respawn_ms(6, 10 * MIN), 12000.0);
        assert_eq!(respawn_ms(18, 14 * MIN), 52500.0);
        assert_eq!(respawn_ms(0, 0), 6000.0);
        assert_eq!(respawn_ms(30, 0), 52500.0);
    }

    #[test]
    fn should_step_time_impact_factor_every_half_minute_and_cap_at_half() {
        assert_eq!(time_impact_factor(14.99), 0.0);
        assert_eq!(time_impact_factor(15.0), 0.0);
        assert!((time_impact_factor(15.01) - 0.00425).abs() < 1e-12);
        assert!((time_impact_factor(30.0) - 0.1275).abs() < 1e-12);
        assert!((time_impact_factor(30.2) - 0.1305).abs() < 1e-12);
        assert!((time_impact_factor(45.0) - 0.2175).abs() < 1e-12);
        assert_eq!(time_impact_factor(54.9), 0.5);
        assert_eq!(time_impact_factor(70.0), 0.5);
        assert!((respawn_ms(16, 30 * MIN) - 47500.0 * 1.1275).abs() < 1e-6);
    }

    #[test]
    fn should_take_level_from_last_frame_at_or_before_death() {
        let tl = timeline(
            vec![
                frame(0, vec![]),
                frame(MIN, vec![SlimPlayerFrame { level: 3, ..pf(1) }]),
                frame(2 * MIN, vec![SlimPlayerFrame { level: 5, ..pf(1) }]),
            ],
            vec![],
        );
        assert_eq!(level_at(&tl, 1, MIN), 3);
        assert_eq!(level_at(&tl, 1, MIN + 59000), 3);
        assert_eq!(level_at(&tl, 1, 5 * MIN), 5);
        assert_eq!(level_at(&tl, 99, MIN), 1);
    }

    #[test]
    fn should_mark_down_from_kill_until_estimated_respawn() {
        let tl = timeline(
            vec![frame(0, vec![])],
            vec![kill(5 * MIN, 1), kill(5 * MIN, 0)],
        );
        let iv = dead_intervals(&tl);
        assert_eq!(iv.len(), 1, "victimId 0 不产出区间");
        assert_eq!(
            iv[0],
            DeadInterval {
                participant_id: 1,
                start: 5 * MIN,
                end: (5 * MIN) as f64 + 6000.0
            }
        );
        assert!(!is_down(&iv, 1, 5 * MIN - 1));
        assert!(is_down(&iv, 1, 5 * MIN));
        assert!(is_down(&iv, 1, 5 * MIN + 5999));
        assert!(!is_down(&iv, 1, 5 * MIN + 6000));
        assert!(!is_down(&iv, 2, 5 * MIN));
    }

    #[test]
    fn should_find_nearest_alive_ally_and_count_downed() {
        // 2 号刚在 (7000,7000) 倒下且离 3 号最近；4 号活着在 1000 码外
        let tl = timeline(
            vec![frame(
                20 * MIN,
                vec![at(2, 7000, 7000), at(3, 7000, 7000), at(4, 8000, 7000)],
            )],
            vec![kill(20 * MIN - 2000, 2)],
        );
        let iv = dead_intervals(&tl);
        let r = roster();
        let p = ally_proximity(&tl, &r, &r[2], 7000, 7000, 20 * MIN, &iv);
        assert_eq!(p.down, 1);
        assert!(p.any_position);
        assert_eq!(p.nearest_alive, Some(1000.0));
    }

    #[test]
    fn should_report_no_alive_ally_when_all_positioned_allies_are_down() {
        let tl = timeline(
            vec![frame(10 * MIN, vec![])],
            vec![
                kill(10 * MIN - 1000, 1),
                kill(10 * MIN - 1000, 2),
                kill(10 * MIN - 1000, 4),
                kill(10 * MIN - 1000, 5),
            ],
        );
        let iv = dead_intervals(&tl);
        let r = roster();
        let p = ally_proximity(&tl, &r, &r[2], 7000, 7000, 10 * MIN, &iv);
        assert_eq!((p.nearest_alive, p.down, p.any_position), (None, 4, true));
        let empty = timeline(vec![], vec![]);
        let q = ally_proximity(&empty, &r, &r[2], 7000, 7000, 10 * MIN, &[]);
        assert_eq!((q.nearest_alive, q.down, q.any_position), (None, 0, false));
    }
}
