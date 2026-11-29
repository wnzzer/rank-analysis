//! # 队伍上下文（TS `timeline/teamContext.ts`）
//!
//! 单人复盘需要知道"队友是不是先崩了"，否则模型会把全队的问题算在本人头上。
//! 从时间线与名册算出每位玩家的 14 分钟对线经济差、阵亡总数，以及"队友先倒"的阵亡次数。

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::geometry::frame_at_minute;
use super::lane::lane_opponent;
use super::CardInput;
use crate::lcu::api::timeline::{SlimEvent, SlimFrame};

/// 队友先倒的统计窗口（毫秒）
const TEAMMATES_DOWN_WINDOW_MS: i64 = 30000;
/// 触发"被连累"的最少先倒队友数
const TEAMMATES_DOWN_MIN: usize = 2;
/// 对线检查时刻（毫秒）
const LANE_CHECK_MS: i64 = 14 * 60000;

/// 单个玩家的团队处境（TS `PlayerTeamContext`）
///
/// - `lane_gold_diff14`: 14 分钟（无该帧则取最后一个 ≤14 分钟的帧）与对位的经济差，正=领先；无分路 / 无对位 / 无数据为 `None`
/// - `deaths`: 本人阵亡总数（时间线口径）
/// - `deaths_after_teammates_down`: 本人阵亡前 30 秒内（含同一时刻）已有 ≥2 名队友阵亡的次数
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayerTeamContext {
    #[serde(rename = "laneGoldDiff14")]
    pub lane_gold_diff14: Option<i64>,
    pub deaths: i64,
    pub deaths_after_teammates_down: i64,
}

/// 对线检查帧（TS `laneCheckFrame`）：优先与 14 分钟相差 ≤30s 的最近帧，否则退回最后一个 ≤14 分钟的帧。
/// 队伍上下文与 P3 评分指标共用，保证两处对线差口径一致。
pub fn lane_check_frame(input: &CardInput) -> Option<&SlimFrame> {
    if let Some(near) = frame_at_minute(&input.tl, 14) {
        return Some(near);
    }
    let mut last: Option<&SlimFrame> = None;
    for f in &input.tl.frames {
        if f.timestamp <= LANE_CHECK_MS && last.is_none_or(|l| f.timestamp > l.timestamp) {
            last = Some(f);
        }
    }
    last
}

/// 为名册中每位玩家计算团队处境（TS `buildTeamContext`）；名册 pid 重复时后者覆盖（同 TS 对象赋值）
pub fn build_team_context(input: &CardInput) -> BTreeMap<i64, PlayerTeamContext> {
    let (tl, roster) = (&input.tl, &input.roster);
    // (timestamp, victimId)，按事件顺序
    let kills: Vec<(i64, i64)> = tl
        .events
        .iter()
        .filter_map(|e| match e {
            SlimEvent::ChampionKill {
                timestamp,
                victim_id,
                ..
            } => Some((*timestamp, *victim_id)),
            _ => None,
        })
        .collect();
    let frame = if input.has_lanes {
        lane_check_frame(input)
    } else {
        None
    };
    let mut out = BTreeMap::new();

    for me in roster {
        let mut lane_gold_diff14 = None;
        if let Some(frame) = frame {
            let opp = lane_opponent(roster, me.participant_id);
            let a = frame
                .players
                .iter()
                .find(|p| p.participant_id == me.participant_id);
            let b = opp.and_then(|o| {
                frame
                    .players
                    .iter()
                    .find(|p| p.participant_id == o.participant_id)
            });
            if let (Some(a), Some(b)) = (a, b) {
                lane_gold_diff14 = Some(a.total_gold - b.total_gold);
            }
        }

        let teammate_ids: HashSet<i64> = roster
            .iter()
            .filter(|r| r.team_id == me.team_id && r.participant_id != me.participant_id)
            .map(|r| r.participant_id)
            .collect();
        let my_deaths: Vec<i64> = kills
            .iter()
            .filter(|(_, victim)| *victim == me.participant_id)
            .map(|(t, _)| *t)
            .collect();
        let mut deaths_after_teammates_down = 0;
        for d in &my_deaths {
            let down: HashSet<i64> = kills
                .iter()
                .filter(|(t, victim)| {
                    teammate_ids.contains(victim) && *t >= d - TEAMMATES_DOWN_WINDOW_MS && *t <= *d
                })
                .map(|(_, victim)| *victim)
                .collect();
            if down.len() >= TEAMMATES_DOWN_MIN {
                deaths_after_teammates_down += 1;
            }
        }

        out.insert(
            me.participant_id,
            PlayerTeamContext {
                lane_gold_diff14,
                deaths: my_deaths.len() as i64,
                deaths_after_teammates_down,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::SlimPlayerFrame;
    use crate::match_analysis::timeline::test_helpers::{frame, input, pf, timeline};

    /// TS `kill(timestamp, victimId, killerId = 6)`
    fn kill(timestamp: i64, victim_id: i64, killer_id: i64) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting: vec![],
            x: 0,
            y: 0,
            bounty: 0,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    fn gold(pid: i64, total_gold: i64) -> SlimPlayerFrame {
        SlimPlayerFrame {
            total_gold,
            ..pf(pid)
        }
    }

    #[test]
    fn should_be_positive_when_ahead_of_lane_opponent_at_14_minutes() {
        // 玩家 4（下路）对位玩家 9
        let ctx = build_team_context(&input(timeline(
            vec![frame(840000, vec![gold(4, 6000), gold(9, 5000)])],
            vec![],
        )));
        assert_eq!(ctx[&4].lane_gold_diff14, Some(1000));
        assert_eq!(ctx[&9].lane_gold_diff14, Some(-1000));
    }

    #[test]
    fn should_fall_back_to_last_frame_at_or_before_14_minutes_when_none_is_near() {
        let ctx = build_team_context(&input(timeline(
            vec![
                frame(600000, vec![gold(4, 3000), gold(9, 3500)]),
                frame(1200000, vec![gold(4, 9000), gold(9, 1)]),
            ],
            vec![],
        )));
        assert_eq!(ctx[&4].lane_gold_diff14, Some(-500));
    }

    #[test]
    fn should_be_null_with_no_frame_at_or_before_14_minutes() {
        let ctx = build_team_context(&input(timeline(vec![frame(1200000, vec![])], vec![])));
        assert_eq!(ctx[&4].lane_gold_diff14, None);
    }

    #[test]
    fn should_be_null_for_everyone_without_lanes() {
        let mut i = input(timeline(vec![frame(840000, vec![gold(4, 6000)])], vec![]));
        i.has_lanes = false;
        let ctx = build_team_context(&i);
        assert!(ctx.values().all(|c| c.lane_gold_diff14.is_none()));
    }

    #[test]
    fn should_count_death_with_2_teammates_down_within_30s_same_instant_included() {
        let ctx = build_team_context(&input(timeline(
            vec![],
            vec![kill(100000, 1, 6), kill(110000, 2, 6), kill(120000, 4, 6)],
        )));
        assert_eq!(ctx[&4].deaths, 1);
        assert_eq!(ctx[&4].deaths_after_teammates_down, 1);
        let same = build_team_context(&input(timeline(
            vec![],
            vec![kill(100000, 1, 6), kill(120000, 2, 6), kill(120000, 4, 6)],
        )));
        assert_eq!(same[&4].deaths_after_teammates_down, 1);
    }

    #[test]
    fn should_not_count_when_only_1_teammate_is_down() {
        let ctx = build_team_context(&input(timeline(
            vec![],
            vec![kill(110000, 2, 6), kill(120000, 4, 6)],
        )));
        assert_eq!(ctx[&4].deaths, 1);
        assert_eq!(ctx[&4].deaths_after_teammates_down, 0);
    }

    #[test]
    fn should_not_count_a_teammate_who_died_31s_earlier() {
        let ctx = build_team_context(&input(timeline(
            vec![],
            vec![kill(89000, 1, 6), kill(110000, 2, 6), kill(120000, 4, 6)],
        )));
        assert_eq!(ctx[&4].deaths_after_teammates_down, 0);
    }

    #[test]
    fn should_ignore_enemy_deaths_and_the_player_own_earlier_death() {
        let ctx = build_team_context(&input(timeline(
            vec![],
            vec![
                kill(100000, 6, 1),
                kill(105000, 7, 1),
                kill(110000, 4, 6),
                kill(120000, 4, 6),
            ],
        )));
        assert_eq!(ctx[&4].deaths, 2);
        assert_eq!(ctx[&4].deaths_after_teammates_down, 0);
    }

    /// Rust 新增：serde 字段名与 TS 一致（`laneGoldDiff14` 显式 rename）
    #[test]
    fn should_serialize_team_context_like_ts() {
        let c = PlayerTeamContext {
            lane_gold_diff14: None,
            deaths: 2,
            deaths_after_teammates_down: 1,
        };
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            serde_json::json!({ "laneGoldDiff14": null, "deaths": 2, "deathsAfterTeammatesDown": 1 })
        );
    }
}
