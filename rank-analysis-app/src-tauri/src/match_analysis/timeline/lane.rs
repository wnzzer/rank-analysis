//! # 对线卡 L（TS `timeline/cards/lane.ts`）
//!
//! 有分路模式下，每位玩家与同分路对位在 5/10/14 分钟的经济 / 经验 / 补刀差，
//! 外加对线期（<14 分钟）镀层、单杀与首次死亡时间。

use super::geometry::{fmt_time, frame_at_minute};
use super::{CardDraft, CardInput, CardKind, RosterPlayer};
use crate::lcu::api::timeline::SlimEvent;
use crate::match_analysis::position::TeamPosition;

/// 检查点（分钟）
const CHECKPOINTS: [i64; 3] = [5, 10, 14];
/// 对线期截止（毫秒）
const LANE_PHASE_MS: i64 = 14 * 60000;

/// TS `LANES.has(teamPosition)`：五个真实分路（快照里分路不是这五个就是 `UNKNOWN`）
fn is_lane(position: TeamPosition) -> bool {
    position != TeamPosition::Unknown
}

/// 同分路的对面玩家（TS `laneOpponent`）：名册里找不到本人、本人无真实分路、缺对位时为 `None`；
/// 多个同分路对手取名册里第一个
pub fn lane_opponent(roster: &[RosterPlayer], pid: i64) -> Option<&RosterPlayer> {
    let me = roster.iter().find(|r| r.participant_id == pid)?;
    if !is_lane(me.team_position) {
        return None;
    }
    roster
        .iter()
        .find(|r| r.team_id != me.team_id && r.team_position == me.team_position)
}

/// TS `signed`：非负数带 `+`
fn signed(n: i64) -> String {
    if n >= 0 {
        format!("+{n}")
    } else {
        n.to_string()
    }
}

/// 生成对线卡（TS `buildLaneCards`）；weight = 最后一个有数据的检查点经济差绝对值 / 500
pub fn build_lane_cards(input: &CardInput) -> Vec<CardDraft> {
    if !input.has_lanes {
        return Vec::new();
    }
    let (tl, roster) = (&input.tl, &input.roster);
    let mut out = Vec::new();
    for me in roster {
        let Some(opp) = lane_opponent(roster, me.participant_id) else {
            continue;
        };
        let mut parts: Vec<String> = Vec::new();
        let mut last_gold_diff = 0_i64;
        for m in CHECKPOINTS {
            let f = frame_at_minute(tl, m);
            let a = f.and_then(|f| {
                f.players
                    .iter()
                    .find(|p| p.participant_id == me.participant_id)
            });
            let b = f.and_then(|f| {
                f.players
                    .iter()
                    .find(|p| p.participant_id == opp.participant_id)
            });
            let (Some(a), Some(b)) = (a, b) else {
                continue;
            };
            last_gold_diff = a.total_gold - b.total_gold;
            parts.push(format!(
                "{m}分钟 经济{} 经验{} 补刀{}",
                signed(last_gold_diff),
                signed(a.xp - b.xp),
                signed(a.cs - b.cs)
            ));
        }
        if parts.is_empty() {
            continue;
        }

        let mut plates = 0;
        let mut solo = 0;
        let mut first_death: Option<i64> = None;
        for e in &tl.events {
            if e.timestamp() >= LANE_PHASE_MS {
                break;
            }
            if let SlimEvent::TurretPlateDestroyed { killer_id, .. } = e {
                if *killer_id == me.participant_id {
                    plates += 1;
                }
            }
            if let SlimEvent::ChampionKill {
                timestamp,
                killer_id,
                victim_id,
                assisting,
                ..
            } = e
            {
                if *killer_id == me.participant_id
                    && *victim_id == opp.participant_id
                    && assisting.is_empty()
                {
                    solo += 1;
                }
                if *victim_id == me.participant_id && first_death.is_none() {
                    first_death = Some(*timestamp);
                }
            }
        }
        let first_death_text = match first_death {
            None => "14分钟前未死亡".to_string(),
            Some(ts) => fmt_time(ts as f64),
        };
        out.push(CardDraft {
            kind: CardKind::Lane,
            subjects: vec![me.participant_id, opp.participant_id],
            minute: 0.0,
            weight: (last_gold_diff as f64).abs() / 500.0,
            text: format!(
                "{} 对线（对位 {}）｜对位差值（正=领先）：{}｜镀层 {plates}｜单杀 {solo} 次｜首次死亡 {first_death_text}",
                me.champion,
                opp.champion,
                parts.join("｜")
            ),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::{SlimFrame, SlimPlayerFrame};
    use crate::match_analysis::timeline::test_helpers::{frame, input, pf, roster, timeline};

    fn lane_frames() -> Vec<SlimFrame> {
        vec![
            frame(
                300000,
                vec![
                    SlimPlayerFrame {
                        total_gold: 1600,
                        xp: 1500,
                        cs: 40,
                        ..pf(4)
                    },
                    SlimPlayerFrame {
                        total_gold: 1500,
                        xp: 1400,
                        cs: 35,
                        ..pf(9)
                    },
                ],
            ),
            frame(
                600000,
                vec![
                    SlimPlayerFrame {
                        total_gold: 3500,
                        xp: 4000,
                        cs: 80,
                        ..pf(4)
                    },
                    SlimPlayerFrame {
                        total_gold: 3600,
                        xp: 4100,
                        cs: 85,
                        ..pf(9)
                    },
                ],
            ),
            frame(
                840000,
                vec![
                    SlimPlayerFrame {
                        total_gold: 5200,
                        xp: 6000,
                        cs: 120,
                        ..pf(4)
                    },
                    SlimPlayerFrame {
                        total_gold: 5000,
                        xp: 5800,
                        cs: 110,
                        ..pf(9)
                    },
                ],
            ),
        ]
    }

    fn plate(timestamp: i64) -> SlimEvent {
        SlimEvent::TurretPlateDestroyed {
            timestamp,
            killer_id: 4,
            team_id: 200,
            lane_type: "BOT_LANE".to_string(),
        }
    }

    fn kill(timestamp: i64, killer_id: i64, victim_id: i64, assisting: &[i64]) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting: assisting.to_vec(),
            x: 0,
            y: 0,
            bounty: 300,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    #[test]
    fn should_compare_against_lane_opponent_at_5_10_14_with_plates_solo_kills_first_death() {
        let cards = build_lane_cards(&input(timeline(
            lane_frames(),
            vec![
                plate(280000),
                plate(290000),
                kill(400000, 4, 9, &[]),
                kill(700000, 9, 4, &[10]),
            ],
        )));
        let kaisa = cards
            .iter()
            .find(|c| c.subjects[0] == 4)
            .expect("卡莎有对线卡");
        assert_eq!(kaisa.kind, CardKind::Lane);
        assert_eq!(kaisa.subjects, vec![4, 9]);
        assert_eq!(
            kaisa.text,
            "卡莎 对线（对位 EZ）｜对位差值（正=领先）：5分钟 经济+100 经验+100 补刀+5｜10分钟 经济-100 经验-100 补刀-5｜14分钟 经济+200 经验+200 补刀+10｜镀层 2｜单杀 1 次｜首次死亡 11:40"
        );
        let ez = cards
            .iter()
            .find(|c| c.subjects[0] == 9)
            .expect("EZ 有对线卡");
        assert!(ez.text.contains("首次死亡 6:40"), "{}", ez.text);
    }

    #[test]
    fn should_produce_nothing_without_lanes() {
        let mut i = input(timeline(lane_frames(), vec![]));
        i.has_lanes = false;
        assert!(build_lane_cards(&i).is_empty());
    }

    /// Rust 新增：分路未知的玩家没有对位；正常分路找对面同分路
    #[test]
    fn should_find_lane_opponent_only_for_real_lanes() {
        let mut r = roster();
        assert_eq!(lane_opponent(&r, 4).map(|o| o.participant_id), Some(9));
        assert!(lane_opponent(&r, 99).is_none());
        r[0].team_position = TeamPosition::Unknown;
        assert!(lane_opponent(&r, 1).is_none());
    }
}
