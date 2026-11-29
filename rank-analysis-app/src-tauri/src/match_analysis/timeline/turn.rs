//! # 转折卡 T（TS `timeline/cards/turn.ts`）
//!
//! 两队经济差逐分钟曲线里，2 分钟窗口内变化最大的至多 3 段（|变化| ≥1500，互不重叠），
//! 并列出窗口内的击杀比与资源 / 建筑变动。

use std::collections::HashMap;

use super::geometry::fmt_time;
use super::labels::{building_label, monster_label, side_label};
use super::{CardDraft, CardInput, CardKind};
use crate::lcu::api::timeline::SlimEvent;

/// 窗口跨几帧（帧间隔 1 分钟）
const WINDOW_FRAMES: usize = 2;
/// 最小经济摆动
const MIN_SWING: i64 = 1500;
/// 最多几张
const MAX_CARDS: usize = 3;

/// TS `lead`：持平 / 蓝方领先 N / 红方领先 N
fn lead(diff: i64) -> String {
    if diff == 0 {
        "持平".to_string()
    } else if diff > 0 {
        format!("蓝方领先 {diff}")
    } else {
        format!("红方领先 {}", -diff)
    }
}

/// 生成转折卡（TS `buildTurnCards`）；weight 固定 3。
/// 经济差 = 名册里蓝方（teamId 100）总经济 − 名册里其余玩家总经济（同 TS）。
///
/// 登记差异 P2-F3：帧里查不到队伍的 participantId（名册外）两边都不计；TS 把它算进红方（`teamOf.get(pid) === 100 ? + : -`）
pub fn build_turn_cards(input: &CardInput) -> Vec<CardDraft> {
    let (tl, roster) = (&input.tl, &input.roster);
    let team_of: HashMap<i64, i64> = roster
        .iter()
        .map(|r| (r.participant_id, r.team_id))
        .collect();
    let diffs: Vec<i64> = tl
        .frames
        .iter()
        .map(|f| {
            f.players.iter().fold(0_i64, |s, p| {
                s + match team_of.get(&p.participant_id) {
                    Some(100) => p.total_gold,
                    Some(_) => -p.total_gold,
                    None => 0,
                }
            })
        })
        .collect();
    // TS `for (i = 0; i + 2 < diffs.length; i++)`
    let mut windows: Vec<(usize, i64)> = diffs
        .windows(WINDOW_FRAMES + 1)
        .enumerate()
        .map(|(i, w)| (i, w[WINDOW_FRAMES] - w[0]))
        .collect();
    // TS `sort((a, b) => |b.delta| - |a.delta|)`，稳定：同幅度保持时间顺序
    windows.sort_by_key(|w| std::cmp::Reverse(w.1.abs()));
    let mut picked: Vec<(usize, i64)> = Vec::new();
    for &w in &windows {
        if picked.len() >= MAX_CARDS || w.1.abs() < MIN_SWING {
            break;
        }
        if picked
            .iter()
            .any(|p| w.0 < p.0 + WINDOW_FRAMES && p.0 < w.0 + WINDOW_FRAMES)
        {
            continue;
        }
        picked.push(w);
    }
    picked.sort_by_key(|p| p.0);

    picked
        .into_iter()
        .map(|(i, delta)| {
            let from = tl.frames[i].timestamp;
            let to = tl.frames[i + WINDOW_FRAMES].timestamp;
            let mut blue = 0;
            let mut red = 0;
            let mut objectives: Vec<String> = Vec::new();
            for e in &tl.events {
                let t = e.timestamp();
                if t < from || t > to {
                    continue;
                }
                match e {
                    SlimEvent::ChampionKill { victim_id, .. } => {
                        if team_of.get(victim_id) == Some(&200) {
                            blue += 1;
                        }
                        if team_of.get(victim_id) == Some(&100) {
                            red += 1;
                        }
                    }
                    SlimEvent::EliteMonsterKill {
                        killer_team_id,
                        monster_type,
                        ..
                    } => objectives.push(format!(
                        "{}拿下{}",
                        side_label(*killer_team_id),
                        monster_label(monster_type)
                    )),
                    SlimEvent::BuildingKill {
                        team_id,
                        building_type,
                        tower_type,
                        lane_type,
                        ..
                    } => objectives.push(format!(
                        "{}推掉{}{}",
                        side_label(if *team_id == 100 { 200 } else { 100 }),
                        side_label(*team_id),
                        building_label(building_type, tower_type, lane_type)
                    )),
                    _ => {}
                }
            }
            let during = std::iter::once(format!("击杀 蓝方{blue}:{red}红方"))
                .chain(objectives)
                .collect::<Vec<_>>()
                .join("；");
            CardDraft {
                kind: CardKind::Turn,
                subjects: vec![],
                minute: from as f64 / 60000.0,
                weight: 3.0,
                text: format!(
                    "{}-{} 经济转折：{} → {}（{} +{}）｜期间：{during}",
                    fmt_time(from as f64),
                    fmt_time(to as f64),
                    lead(diffs[i]),
                    lead(diffs[i + WINDOW_FRAMES]),
                    if delta > 0 { "蓝方" } else { "红方" },
                    delta.abs()
                ),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::{SlimFrame, SlimPlayerFrame};
    use crate::match_analysis::timeline::test_helpers::{frame, input, pf, timeline};

    /// 玩家 1 的逐分钟经济（其余 9 人为 0）
    fn gold_frames(gold: &[i64]) -> Vec<SlimFrame> {
        gold.iter()
            .enumerate()
            .map(|(m, &g)| {
                frame(
                    m as i64 * 60000,
                    vec![SlimPlayerFrame {
                        total_gold: g,
                        ..pf(1)
                    }],
                )
            })
            .collect()
    }

    #[test]
    fn should_find_the_largest_non_overlapping_2_minute_gold_swing_and_its_events() {
        let cards = build_turn_cards(&input(timeline(
            gold_frames(&[0, 0, 200, 2200, 2500, 2600, 2700]),
            vec![
                SlimEvent::ChampionKill {
                    timestamp: 150000,
                    killer_id: 1,
                    victim_id: 6,
                    assisting: vec![],
                    x: 0,
                    y: 0,
                    bounty: 300,
                    shutdown_bounty: 0,
                    damage_received: vec![],
                },
                SlimEvent::BuildingKill {
                    timestamp: 200000,
                    killer_id: 1,
                    team_id: 200,
                    building_type: "TOWER_BUILDING".to_string(),
                    tower_type: "OUTER_TURRET".to_string(),
                    lane_type: "TOP_LANE".to_string(),
                },
            ],
        )));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].kind, CardKind::Turn);
        assert!(cards[0].subjects.is_empty());
        assert_eq!(cards[0].weight, 3.0);
        assert_eq!(
            cards[0].text,
            "2:00-4:00 经济转折：蓝方领先 200 → 蓝方领先 2500（蓝方 +2300）｜期间：击杀 蓝方1:0红方；蓝方推掉红方上路一塔"
        );
    }

    /// P2-F3：帧里查不到队伍的 participantId（名册外）既不算蓝方也不算红方，经济差与转折卡不受其影响
    #[test]
    fn should_ignore_frame_players_missing_from_roster() {
        let gold = [0, 0, 200, 2200, 2500, 2600, 2700];
        let extra = [0, 0, 0, 0, 3000, 6000, 6000];
        let with_extra: Vec<SlimFrame> = gold_frames(&gold)
            .into_iter()
            .zip(extra)
            .map(|(mut f, g)| {
                f.players.push(SlimPlayerFrame {
                    total_gold: g,
                    ..pf(11)
                });
                f
            })
            .collect();
        let base = build_turn_cards(&input(timeline(gold_frames(&gold), vec![])));
        assert_eq!(base.len(), 1);
        assert_eq!(build_turn_cards(&input(timeline(with_extra, vec![]))), base);
    }

    #[test]
    fn should_skip_swings_under_1500() {
        let cards = build_turn_cards(&input(timeline(gold_frames(&[0, 100, 300]), vec![])));
        assert!(cards.is_empty());
    }
}
