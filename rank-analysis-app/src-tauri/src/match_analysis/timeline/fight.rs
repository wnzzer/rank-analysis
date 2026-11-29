//! # 团战卡 F（TS `timeline/cards/fight.ts`）
//!
//! 把 20 秒内、2500 码内的连续击杀聚成一场团战（≥3 个击杀才算），记录时间、区域、人头交换、
//! 参战 / 缺席名单（帧插值近似）与团后 90 秒的资源。`cluster_fights` / `fight_presence` 也是 P3 的依赖。

use std::collections::{HashMap, HashSet};

use super::geometry::{dist, fmt_time, position_at};
use super::labels::{building_label, monster_label, side_label, zone_of};
use super::{CardDraft, CardInput, CardKind, RosterPlayer};
use crate::lcu::api::timeline::SlimEvent;
use crate::match_analysis::js::{js_int_string, js_round};

/// 同一场团战里相邻两次击杀的最大间隔（毫秒）
const CHAIN_GAP_MS: i64 = 20000;
/// 击杀离当前质心的最大距离 / 参战判定半径（码）
const FIGHT_RADIUS: f64 = 2500.0;
/// 成团的最少击杀数
const MIN_KILLS: usize = 3;
/// 团后资源统计窗口（毫秒）
const AFTERMATH_MS: i64 = 90000;

/// 一次英雄击杀（`CHAMPION_KILL` 的取值视图）
///
/// - `event_index`: 它在 `tl.events` 里的下标，供 P3 判断「这次击杀是否属于某场团战」（TS 用对象身份 `Set<Kill>`）
#[derive(Debug, Clone, PartialEq)]
pub struct Kill {
    pub event_index: usize,
    pub timestamp: i64,
    pub killer_id: i64,
    pub victim_id: i64,
    pub assisting: Vec<i64>,
    pub x: i64,
    pub y: i64,
}

impl Kill {
    fn from_event(event_index: usize, e: &SlimEvent) -> Option<Self> {
        match e {
            SlimEvent::ChampionKill {
                timestamp,
                killer_id,
                victim_id,
                assisting,
                x,
                y,
                ..
            } => Some(Kill {
                event_index,
                timestamp: *timestamp,
                killer_id: *killer_id,
                victim_id: *victim_id,
                assisting: assisting.clone(),
                x: *x,
                y: *y,
            }),
            _ => None,
        }
    }
}

/// 聚类后的团战（TS `Fight`）；`x` / `y` 是击杀坐标质心
#[derive(Debug, Clone, PartialEq)]
pub struct Fight {
    pub start: i64,
    pub end: i64,
    pub x: f64,
    pub y: f64,
    pub kills: Vec<Kill>,
}

/// 击杀坐标质心（TS `centroid`：先求和后除以个数）
fn centroid(ks: &[Kill]) -> (f64, f64) {
    let n = ks.len() as f64;
    (
        ks.iter().fold(0.0, |s, k| s + k.x as f64) / n,
        ks.iter().fold(0.0, |s, k| s + k.y as f64) / n,
    )
}

/// TS `flush`：当前链 ≥3 杀成团，然后清空
fn flush(cur: &mut Vec<Kill>, fights: &mut Vec<Fight>) {
    if cur.len() >= MIN_KILLS {
        let (x, y) = centroid(cur);
        fights.push(Fight {
            start: cur[0].timestamp,
            end: cur[cur.len() - 1].timestamp,
            x,
            y,
            kills: std::mem::take(cur),
        });
    } else {
        cur.clear();
    }
}

/// 击杀聚类（TS `clusterFights`：时间链式 + 质心距离）；返回击杀数 ≥3 的团战，按时间升序
pub fn cluster_fights(input: &CardInput) -> Vec<Fight> {
    let kills: Vec<Kill> = input
        .tl
        .events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| Kill::from_event(i, e))
        .collect();
    let mut fights = Vec::new();
    let mut cur: Vec<Kill> = Vec::new();
    for k in kills {
        let split = cur.last().is_some_and(|last| {
            let (cx, cy) = centroid(&cur);
            k.timestamp - last.timestamp > CHAIN_GAP_MS
                || dist(k.x as f64, k.y as f64, cx, cy) > FIGHT_RADIUS
        });
        if split {
            flush(&mut cur, &mut fights);
        }
        cur.push(k);
    }
    flush(&mut cur, &mut fights);
    fights
}

/// 参战名单（TS `fightPresence`，近似）：参与任一击杀的人 + 团战开始时距质心 ≤2500 码的人（帧插值）。
/// 返回名册顺序、去重的 participantId（TS `Set` 的插入序）
pub fn fight_presence(input: &CardInput, f: &Fight) -> Vec<i64> {
    let mut involved: HashSet<i64> = HashSet::new();
    for k in &f.kills {
        involved.insert(k.killer_id);
        involved.insert(k.victim_id);
        involved.extend(k.assisting.iter().copied());
    }
    let mut out: Vec<i64> = Vec::new();
    for r in &input.roster {
        let present = involved.contains(&r.participant_id)
            || position_at(&input.tl, r.participant_id, f.start)
                .is_some_and(|p| dist(p.x, p.y, f.x, f.y) <= FIGHT_RADIUS);
        if present && !out.contains(&r.participant_id) {
            out.push(r.participant_id);
        }
    }
    out
}

/// 生成团战卡（TS `buildFightCards`）；weight = 击杀数 + 团后资源数 × 2
pub fn build_fight_cards(input: &CardInput) -> Vec<CardDraft> {
    let (tl, roster, map_id) = (&input.tl, &input.roster, input.map_id);
    let by_id: HashMap<i64, &RosterPlayer> = roster.iter().map(|r| (r.participant_id, r)).collect();
    cluster_fights(input)
        .into_iter()
        .map(|f| {
            let present_set = fight_presence(input, &f);
            let mut present = present_set.clone();
            present.sort();
            // TS `.join('、') || '无'`
            let names = |team: i64, in_fight: bool| -> String {
                let joined = roster
                    .iter()
                    .filter(|r| {
                        r.team_id == team && present_set.contains(&r.participant_id) == in_fight
                    })
                    .map(|r| r.champion.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                if joined.is_empty() {
                    "无".to_string()
                } else {
                    joined
                }
            };

            let victim_team = |k: &Kill| by_id.get(&k.victim_id).map(|r| r.team_id);
            let blue_kills = f.kills.iter().filter(|&k| victim_team(k) == Some(200)).count();
            let red_kills = f.kills.iter().filter(|&k| victim_team(k) == Some(100)).count();

            let mut after: Vec<String> = Vec::new();
            for e in &tl.events {
                let t = e.timestamp();
                if t <= f.end || t > f.end + AFTERMATH_MS {
                    continue;
                }
                match e {
                    SlimEvent::EliteMonsterKill {
                        killer_team_id,
                        monster_type,
                        ..
                    } => after.push(format!(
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
                    } => after.push(format!(
                        "{}推掉{}{}",
                        side_label(if *team_id == 100 { 200 } else { 100 }),
                        side_label(*team_id),
                        building_label(building_type, tower_type, lane_type)
                    )),
                    _ => {}
                }
            }
            let joined_after = after.join("、");
            let after_text = if joined_after.is_empty() {
                "无资源变动".to_string()
            } else {
                joined_after
            };

            CardDraft {
                kind: CardKind::Fight,
                subjects: present,
                minute: f.start as f64 / 60000.0,
                weight: (f.kills.len() + after.len() * 2) as f64,
                text: format!(
                    "{} {}团战（{} 秒）｜人头 蓝方{blue_kills}:{red_kills}红方｜参战（约）：蓝方 {} / 红方 {}｜缺席（约）：蓝方 {} / 红方 {}｜团后 90 秒：{after_text}",
                    fmt_time(f.start as f64),
                    zone_of(js_round(f.x), js_round(f.y), map_id),
                    js_int_string(js_round((f.end - f.start) as f64 / 1000.0)),
                    names(100, true),
                    names(200, true),
                    names(100, false),
                    names(200, false)
                ),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::SlimFrame;
    use crate::match_analysis::timeline::test_helpers::{at, frame, input, timeline};

    fn kill(timestamp: i64, killer_id: i64, victim_id: i64, assisting: &[i64]) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting: assisting.to_vec(),
            x: 5007,
            y: 10471,
            bounty: 300,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    fn frames() -> Vec<SlimFrame> {
        [60000, 120000]
            .into_iter()
            .map(|t| {
                frame(
                    t,
                    vec![at(2, 5000, 9000), at(6, 14000, 14000), at(10, 14000, 14000)],
                )
            })
            .collect()
    }

    #[test]
    fn should_cluster_3_plus_kills_into_one_fight_with_presence_and_aftermath() {
        let cards = build_fight_cards(&input(timeline(
            frames(),
            vec![
                kill(100000, 7, 4, &[]),
                kill(105000, 1, 9, &[]),
                kill(110000, 8, 5, &[7]),
                SlimEvent::EliteMonsterKill {
                    timestamp: 150000,
                    killer_id: 7,
                    killer_team_id: 200,
                    monster_type: "BARON_NASHOR".to_string(),
                    monster_sub_type: String::new(),
                    x: 5007,
                    y: 10471,
                },
            ],
        )));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].kind, CardKind::Fight);
        assert_eq!(cards[0].subjects, vec![1, 2, 4, 5, 7, 8, 9]);
        assert_eq!(cards[0].weight, 5.0);
        assert_eq!(
            cards[0].text,
            "1:40 大龙坑团战（10 秒）｜人头 蓝方1:2红方｜参战（约）：蓝方 剑魔、盲僧、卡莎、锤石 / 红方 皇子、妖姬、EZ｜缺席（约）：蓝方 发条 / 红方 诺手、璐璐｜团后 90 秒：红方拿下大龙"
        );
    }

    #[test]
    fn should_ignore_skirmishes_under_3_kills_and_split_far_apart_kills() {
        let cards = build_fight_cards(&input(timeline(
            frames(),
            vec![
                kill(100000, 7, 4, &[]),
                kill(105000, 1, 9, &[]),
                kill(200000, 8, 5, &[]),
            ],
        )));
        assert!(cards.is_empty());
    }

    /// Rust 新增（P3 依赖）：Kill 记下事件下标，代替 TS `Set<Kill>` 的对象身份
    #[test]
    fn should_record_event_indices_of_clustered_kills() {
        let fights = cluster_fights(&input(timeline(
            frames(),
            vec![
                SlimEvent::WardPlaced {
                    timestamp: 90000,
                    creator_id: 1,
                    ward_type: "YELLOW_TRINKET".to_string(),
                },
                kill(100000, 7, 4, &[]),
                kill(105000, 1, 9, &[]),
                kill(110000, 8, 5, &[7]),
            ],
        )));
        assert_eq!(fights.len(), 1);
        let idx: Vec<usize> = fights[0].kills.iter().map(|k| k.event_index).collect();
        assert_eq!(idx, vec![1, 2, 3]);
        assert_eq!((fights[0].start, fights[0].end), (100000, 110000));
        assert_eq!((fights[0].x, fights[0].y), (5007.0, 10471.0));
    }

    /// 全员远离 (0,0)，仅 `near` 指定的玩家站到给定坐标
    fn far_frames(near: &[(i64, i64, i64)]) -> Vec<SlimFrame> {
        [60000, 120000]
            .into_iter()
            .map(|t| {
                let mut ps: Vec<_> = (1..=10).map(|p| at(p, 14000, 14000)).collect();
                for &(pid, x, y) in near {
                    ps[(pid - 1) as usize] = at(pid, x, y);
                }
                frame(t, ps)
            })
            .collect()
    }

    fn kill_at(timestamp: i64, victim_id: i64, x: i64, y: i64) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id: 1,
            victim_id,
            assisting: vec![],
            x,
            y,
            bounty: 300,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    /// Rust 新增（P3 依赖）：相邻击杀恰隔 20000ms 不拆链
    #[test]
    fn should_not_split_when_kill_gap_is_exactly_chain_gap() {
        let fights = cluster_fights(&input(timeline(
            frames(),
            vec![
                kill_at(100000, 6, 0, 0),
                kill_at(120000, 7, 0, 0),
                kill_at(140000, 8, 0, 0),
            ],
        )));
        assert_eq!(fights.len(), 1);
        assert_eq!(fights[0].kills.len(), 3);
    }

    /// Rust 新增（P3 依赖）：击杀距质心恰 2500 不拆（(1500,2000) 偏移，hypot 恰为 2500）
    #[test]
    fn should_not_split_when_centroid_distance_is_exactly_fight_radius() {
        let fights = cluster_fights(&input(timeline(
            frames(),
            vec![
                kill_at(100000, 6, 0, 0),
                kill_at(105000, 7, 0, 0),
                kill_at(110000, 8, 1500, 2000),
            ],
        )));
        assert_eq!(fights.len(), 1);
        assert_eq!(fights[0].kills.len(), 3);
    }

    /// Rust 新增（P3 依赖）：距质心恰 2500 的名册玩家算参战；略远（约 2500.4）算缺席
    #[test]
    fn should_count_a_roster_player_exactly_at_fight_radius_as_present() {
        let i = input(timeline(
            far_frames(&[(3, 1500, 2000), (4, 1501, 2000)]),
            vec![
                kill_at(100000, 6, 0, 0),
                kill_at(105000, 7, 0, 0),
                kill_at(110000, 8, 0, 0),
            ],
        ));
        let fights = cluster_fights(&i);
        assert_eq!(fights.len(), 1);
        let present = fight_presence(&i, &fights[0]);
        assert!(present.contains(&3), "{present:?}");
        assert!(!present.contains(&4), "{present:?}");
    }
}
