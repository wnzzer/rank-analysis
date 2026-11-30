//! # 死亡卡 D（TS `timeline/cards/death.ts`）
//!
//! 每次英雄阵亡一张：时间、区域、击杀者、伤害来源、最近队友距离（帧插值，约值）、
//! 之后 60 秒内己方丢失的资源 / 建筑、送出的终结赏金。
//! `nearest_ally_distance` / `losses_after_death` / `gains_after_death` 也是 P3 阵亡归责的依赖。
//! P2-F2（P3 落地）：`input.fixes.p2_f2` 打开时「最近队友」只看未倒队友并写出先倒人数（见 [`ally_text_p2_f2`]）。

use std::collections::HashMap;

use super::geometry::{dist, fmt_time, position_at};
use super::labels::{building_label, monster_label, slot_label, zone_of};
use super::respawn::{ally_proximity, dead_intervals, AllyProximity};
use super::{CardDraft, CardInput, CardKind, RosterPlayer};
use crate::lcu::api::timeline::{SlimEvent, SlimTimeline};
use crate::match_analysis::js::{js_int_string, js_round};

/// 死后多久内的资源 / 建筑丢失算作"后果"（毫秒）
const CONSEQUENCE_WINDOW_MS: i64 = 60000;

/// 阵亡时刻最近队友的距离（TS `nearestAllyDistance`，帧插值，约值）；无任何队友位置数据时为 `None`
pub fn nearest_ally_distance(
    tl: &SlimTimeline,
    roster: &[RosterPlayer],
    victim: &RosterPlayer,
    x: i64,
    y: i64,
    ms: i64,
) -> Option<f64> {
    let mut nearest: Option<f64> = None;
    for ally in roster {
        if ally.team_id != victim.team_id || ally.participant_id == victim.participant_id {
            continue;
        }
        let Some(p) = position_at(tl, ally.participant_id, ms) else {
            continue;
        };
        let d = dist(p.x, p.y, x as f64, y as f64);
        if nearest.is_none_or(|n| d < n) {
            nearest = Some(d);
        }
    }
    nearest
}

/// 阵亡后 (ms, ms+60s] 内己方丢失的资源 / 建筑中文名，按事件顺序（TS `lossesAfterDeath`）
pub fn losses_after_death(tl: &SlimTimeline, victim_team_id: i64, ms: i64) -> Vec<String> {
    let mut losses = Vec::new();
    for later in &tl.events {
        let t = later.timestamp();
        if t <= ms || t > ms + CONSEQUENCE_WINDOW_MS {
            continue;
        }
        match later {
            SlimEvent::EliteMonsterKill {
                killer_team_id,
                monster_type,
                ..
            } if *killer_team_id != victim_team_id => losses.push(monster_label(monster_type)),
            SlimEvent::BuildingKill {
                team_id,
                building_type,
                tower_type,
                lane_type,
                ..
            } if *team_id == victim_team_id => {
                losses.push(building_label(building_type, tower_type, lane_type));
            }
            _ => {}
        }
    }
    losses
}

/// 阵亡后同一窗口内己方拿到的资源 / 建筑数（TS `gainsAfterDeath`：己方拿的大型野怪、对面被推的建筑）。
/// 与 `losses_after_death` 按事件类型互补，但不构成划分：`killer_team_id` 既非己方也非对方（中立 / 未知）的大型野怪，对 losses 记一次、对 gains 不记（同 TS）
/// 用于 P3 识别「被多人包抄、队友趁机换资源」；卡片层自己不用
pub fn gains_after_death(tl: &SlimTimeline, victim_team_id: i64, ms: i64) -> usize {
    let mut n = 0;
    for later in &tl.events {
        let t = later.timestamp();
        if t <= ms || t > ms + CONSEQUENCE_WINDOW_MS {
            continue;
        }
        match later {
            SlimEvent::EliteMonsterKill { killer_team_id, .. }
                if *killer_team_id == victim_team_id =>
            {
                n += 1;
            }
            SlimEvent::BuildingKill { team_id, .. } if *team_id != victim_team_id => n += 1,
            _ => {}
        }
    }
    n
}

/// 距离按百码取整的文字（TS `Math.round(n / 100) * 100`）
fn hundred_yards(n: f64) -> String {
    js_int_string(js_round(n / 100.0) * 100.0)
}

/// P2-F2 死亡卡「队友」片段：无人先倒时与旧文本逐字相同
///
/// - 无任何队友位置：`队友位置未知`
/// - 无人先倒：`最近队友约 N 码`
/// - 有人先倒、有未倒队友：`最近存活队友约 N 码（K 名队友已先倒）`
/// - 有人先倒、有位置的队友都已倒：`存活队友：无（K 名队友已先倒）`
pub(crate) fn ally_text_p2_f2(p: &AllyProximity) -> String {
    if !p.any_position {
        return "队友位置未知".to_string();
    }
    match (p.nearest_alive, p.down) {
        (Some(n), 0) => format!("最近队友约 {} 码", hundred_yards(n)),
        (Some(n), k) => format!("最近存活队友约 {} 码（{k} 名队友已先倒）", hundred_yards(n)),
        (None, k) => format!("存活队友：无（{k} 名队友已先倒）"),
    }
}

/// 生成死亡卡（TS `buildDeathCards`）：每次阵亡一张；weight = 1 + 有后果 2 + 送终结 1
pub fn build_death_cards(input: &CardInput) -> Vec<CardDraft> {
    let (tl, roster, map_id) = (&input.tl, &input.roster, input.map_id);
    // TS `new Map(roster.map(...))`：pid 重复时后者覆盖
    let by_id: HashMap<i64, &RosterPlayer> = roster.iter().map(|r| (r.participant_id, r)).collect();
    let mut out = Vec::new();
    // P2-F2：估算阵亡区间每局只算一次
    let intervals = if input.fixes.p2_f2 {
        dead_intervals(tl)
    } else {
        Vec::new()
    };

    for e in &tl.events {
        let SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting,
            x,
            y,
            shutdown_bounty,
            damage_received,
            ..
        } = e
        else {
            continue;
        };
        let Some(victim) = by_id.get(victim_id).copied() else {
            continue;
        };

        // 终结者与助攻分开写：塔/小兵终结（killerId 0）时助攻者不能冒充击杀者
        let killer_champ = by_id.get(killer_id).map(|r| r.champion.as_str());
        // TS `.filter((n): n is string => !!n)`：空串英雄名也被滤掉（击杀者用 `??`，空串保留）
        let assist_names: Vec<&str> = assisting
            .iter()
            .filter_map(|id| by_id.get(id).map(|r| r.champion.as_str()))
            .filter(|n| !n.is_empty())
            .collect();
        let assist_suffix = if assist_names.is_empty() {
            String::new()
        } else {
            format!("（助攻：{}）", assist_names.join("+"))
        };
        let killer_text = format!("{}{assist_suffix}", killer_champ.unwrap_or("防御塔/小兵"));

        let total_dmg: i64 = damage_received.iter().map(|d| d.total).sum();
        let sources: Vec<String> = damage_received
            .iter()
            .take(2)
            .map(|d| {
                let champ = by_id
                    .get(&d.participant_id)
                    .map_or("未知", |r| r.champion.as_str());
                let pct = if total_dmg > 0 {
                    js_round(d.total as f64 / total_dmg as f64 * 100.0)
                } else {
                    0.0
                };
                let slot = slot_label(d.top_slot);
                if slot == "其他" {
                    format!("{champ}{}%", js_int_string(pct))
                } else {
                    format!("{champ}{}%（{slot}为主）", js_int_string(pct))
                }
            })
            .collect();
        let source_text = if sources.is_empty() {
            "无明细".to_string()
        } else {
            sources.join("、")
        };

        let ally_text = if input.fixes.p2_f2 {
            ally_text_p2_f2(&ally_proximity(
                tl, roster, victim, *x, *y, *timestamp, &intervals,
            ))
        } else {
            match nearest_ally_distance(tl, roster, victim, *x, *y, *timestamp) {
                None => "队友位置未知".to_string(),
                Some(n) => format!("最近队友约 {} 码", hundred_yards(n)),
            }
        };

        let losses = losses_after_death(tl, victim.team_id, *timestamp);
        let joined_losses = losses.join("、");
        let loss_text = if joined_losses.is_empty() {
            "无".to_string()
        } else {
            joined_losses
        };

        let shutdown = if *shutdown_bounty > 0 {
            format!("｜送出终结赏金 {shutdown_bounty}")
        } else {
            String::new()
        };
        let mut subjects = vec![*victim_id, *killer_id];
        subjects.extend(assisting.iter().copied());
        subjects.retain(|id| *id > 0);
        let loss_weight = if losses.is_empty() { 0.0 } else { 2.0 };
        let shutdown_weight = if *shutdown_bounty > 0 { 1.0 } else { 0.0 };
        out.push(CardDraft {
            kind: CardKind::Death,
            subjects,
            minute: *timestamp as f64 / 60000.0,
            weight: 1.0 + loss_weight + shutdown_weight,
            text: format!(
                "{} {}({}) 死于{}｜击杀：{killer_text}｜伤害来源：{source_text}｜{ally_text}｜之后 {} 秒内己方丢失：{loss_text}{shutdown}",
                fmt_time(*timestamp as f64),
                victim.champion,
                victim.name,
                zone_of(*x as f64, *y as f64, map_id),
                CONSEQUENCE_WINDOW_MS / 1000
            ),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::{DamageSource, SlimFrame};
    use crate::match_analysis::timeline::test_helpers::{at, frame, input, timeline};

    /// TS：t=0 与 t=60000 两帧，站位相同
    fn frames() -> Vec<SlimFrame> {
        [0, 60000]
            .into_iter()
            .map(|t| {
                frame(
                    t,
                    vec![
                        at(4, 9000, 4000),
                        at(5, 9000, 5000),
                        at(1, 1000, 12000),
                        at(2, 3000, 3000),
                        at(3, 6000, 6000),
                    ],
                )
            })
            .collect()
    }

    /// 一次击杀；bounty 不参与卡片计算，取 TS 夹具值 300
    fn kill(
        killer_id: i64,
        victim_id: i64,
        assisting: &[i64],
        (x, y): (i64, i64),
        shutdown_bounty: i64,
        damage_received: Vec<DamageSource>,
    ) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp: 30000,
            killer_id,
            victim_id,
            assisting: assisting.to_vec(),
            x,
            y,
            bounty: 300,
            shutdown_bounty,
            damage_received,
        }
    }

    fn dragon(killer_id: i64, killer_team_id: i64) -> SlimEvent {
        SlimEvent::EliteMonsterKill {
            timestamp: 50000,
            killer_id,
            killer_team_id,
            monster_type: "DRAGON".to_string(),
            monster_sub_type: "FIRE_DRAGON".to_string(),
            x: 9866,
            y: 4414,
        }
    }

    fn dmg(participant_id: i64, total: i64, top_slot: i64) -> DamageSource {
        DamageSource {
            participant_id,
            total,
            top_slot,
        }
    }

    #[test]
    fn should_describe_death_with_killers_damage_sources_nearest_ally_and_losses() {
        let cards = build_death_cards(&input(timeline(
            frames(),
            vec![
                kill(
                    7,
                    4,
                    &[8],
                    (9866, 4414),
                    0,
                    vec![dmg(7, 600, 3), dmg(8, 400, 0)],
                ),
                dragon(7, 200),
            ],
        )));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].kind, CardKind::Death);
        assert_eq!(cards[0].subjects, vec![4, 7, 8]);
        assert_eq!(cards[0].weight, 3.0);
        assert_eq!(
            cards[0].text,
            "0:30 卡莎(玩家4) 死于小龙坑｜击杀：皇子（助攻：妖姬）｜伤害来源：皇子60%（R为主）、妖姬40%（Q为主）｜最近队友约 1000 码｜之后 60 秒内己方丢失：小龙"
        );
    }

    #[test]
    fn should_note_shutdown_and_tower_kill_without_champion_killer() {
        let cards = build_death_cards(&input(timeline(
            frames(),
            vec![
                kill(0, 4, &[], (9000, 4000), 450, vec![]),
                SlimEvent::BuildingKill {
                    timestamp: 70000,
                    killer_id: 9,
                    team_id: 100,
                    building_type: "TOWER_BUILDING".to_string(),
                    tower_type: "OUTER_TURRET".to_string(),
                    lane_type: "BOT_LANE".to_string(),
                },
            ],
        )));
        let text = &cards[0].text;
        assert!(text.contains("击杀：防御塔/小兵"), "{text}");
        assert!(text.contains("伤害来源：无明细"), "{text}");
        assert!(text.contains("之后 60 秒内己方丢失：下路一塔"), "{text}");
        assert!(text.contains("｜送出终结赏金 450"), "{text}");
        assert_eq!(cards[0].subjects, vec![4]);
    }

    #[test]
    fn should_omit_the_slot_suffix_when_the_top_damage_slot_is_unknown() {
        let cards = build_death_cards(&input(timeline(
            frames(),
            vec![kill(
                7,
                4,
                &[],
                (9000, 4000),
                0,
                vec![dmg(7, 800, 99), dmg(8, 200, 0)],
            )],
        )));
        assert!(
            cards[0]
                .text
                .contains("伤害来源：皇子80%、妖姬20%（Q为主）"),
            "{}",
            cards[0].text
        );
    }

    #[test]
    fn should_not_present_a_tower_minion_kill_assister_as_the_killer() {
        let cards = build_death_cards(&input(timeline(
            frames(),
            vec![kill(0, 4, &[8], (9000, 4000), 0, vec![])],
        )));
        assert!(
            cards[0].text.contains("击杀：防御塔/小兵（助攻：妖姬）"),
            "{}",
            cards[0].text
        );
        assert_eq!(cards[0].subjects, vec![4, 8]);
    }

    #[test]
    fn should_report_losses_from_an_enemy_taken_dragon_within_the_window() {
        let cards = build_death_cards(&input(timeline(
            frames(),
            vec![kill(4, 9, &[], (9000, 4000), 0, vec![]), dragon(4, 100)],
        )));
        assert!(
            cards[0].text.ends_with("之后 60 秒内己方丢失：小龙"),
            "{}",
            cards[0].text
        );
    }

    #[test]
    fn should_report_no_losses_when_the_victim_team_takes_the_dragon() {
        let cards = build_death_cards(&input(timeline(
            frames(),
            vec![kill(4, 9, &[], (9000, 4000), 0, vec![]), dragon(9, 200)],
        )));
        assert!(
            cards[0].text.ends_with("之后 60 秒内己方丢失：无"),
            "{}",
            cards[0].text
        );
    }

    /// Rust 新增（P3 依赖）：gains / losses 同窗口 (ms, ms+60000]，按事件类型互补（非划分，见 `gains_after_death` 文档）
    #[test]
    fn should_count_gains_and_losses_in_the_same_window() {
        let elite =
            |timestamp: i64, killer_team_id: i64, monster_type: &str| SlimEvent::EliteMonsterKill {
                timestamp,
                killer_id: 1,
                killer_team_id,
                monster_type: monster_type.to_string(),
                monster_sub_type: String::new(),
                x: 0,
                y: 0,
            };
        let building = |timestamp: i64,
                        team_id: i64,
                        building_type: &str,
                        tower_type: &str,
                        lane_type: &str| {
            SlimEvent::BuildingKill {
                timestamp,
                killer_id: 1,
                team_id,
                building_type: building_type.to_string(),
                tower_type: tower_type.to_string(),
                lane_type: lane_type.to_string(),
            }
        };
        let tl = timeline(
            vec![],
            vec![
                elite(30000, 200, "DRAGON"),
                elite(50000, 100, "DRAGON"),
                building(60000, 200, "TOWER_BUILDING", "OUTER_TURRET", "BOT_LANE"),
                elite(70000, 200, "BARON_NASHOR"),
                building(80000, 100, "INHIBITOR_BUILDING", "", "MID_LANE"),
                elite(95000, 100, "DRAGON"),
            ],
        );
        // 阵亡时刻 30000：同一时刻的事件不算（窗口左开），95000 > 90000 也不算
        assert_eq!(gains_after_death(&tl, 100, 30000), 2);
        assert_eq!(
            losses_after_death(&tl, 100, 30000),
            vec!["大龙".to_string(), "中路水晶".to_string()]
        );
    }

    /// Rust 新增（P3 依赖）：窗口上界闭、下界开；中立 killer_team_id 的野怪只计 losses
    #[test]
    fn should_use_closed_upper_and_open_lower_window_bounds() {
        let elite = |timestamp: i64, killer_team_id: i64| SlimEvent::EliteMonsterKill {
            timestamp,
            killer_id: 1,
            killer_team_id,
            monster_type: "DRAGON".to_string(),
            monster_sub_type: String::new(),
            x: 0,
            y: 0,
        };
        // 恰在 ms + 60000：窗口内
        let tl = timeline(vec![], vec![elite(90000, 100), elite(90000, 200)]);
        assert_eq!(gains_after_death(&tl, 100, 30000), 1);
        assert_eq!(
            losses_after_death(&tl, 100, 30000),
            vec!["小龙".to_string()]
        );
        // 恰在 ms：窗口外
        let tl = timeline(vec![], vec![elite(30000, 100), elite(30000, 200)]);
        assert_eq!(gains_after_death(&tl, 100, 30000), 0);
        assert!(losses_after_death(&tl, 100, 30000).is_empty());
        // 中立 / 未知队伍：losses 记、gains 不记
        let tl = timeline(vec![], vec![elite(40000, 0)]);
        assert_eq!(gains_after_death(&tl, 100, 30000), 0);
        assert_eq!(losses_after_death(&tl, 100, 30000).len(), 1);
    }

    // ═════ P2-F2：最近存活队友 ═════
    use crate::match_analysis::Fixes;

    fn champ_kill(timestamp: i64, victim_id: i64, killer_id: i64, x: i64, y: i64) -> SlimEvent {
        SlimEvent::ChampionKill {
            timestamp,
            killer_id,
            victim_id,
            assisting: vec![],
            x,
            y,
            bounty: 300,
            shutdown_bounty: 0,
            damage_received: vec![],
        }
    }

    /// 3 号（中单）在 (7000,7000) 阵亡；2 号 2 秒前死在旁边，4 号活着在 1000 码外
    fn downed_teammate_cards(fixes: Fixes) -> Vec<CardDraft> {
        let mut i = input(timeline(
            vec![frame(
                1_200_000,
                vec![at(2, 7000, 7000), at(3, 7000, 7000), at(4, 8000, 7000)],
            )],
            vec![
                champ_kill(1_198_000, 2, 7, 7000, 7000),
                champ_kill(1_200_000, 3, 8, 7000, 7000),
            ],
        ));
        i.fixes = fixes;
        build_death_cards(&i)
    }

    #[test]
    fn should_skip_downed_teammates_and_count_them_under_p2_f2() {
        let cards = downed_teammate_cards(Fixes::ALL);
        let mid = cards.iter().find(|c| c.subjects[0] == 3).unwrap();
        assert!(
            mid.text
                .contains("｜最近存活队友约 1000 码（1 名队友已先倒）｜"),
            "{}",
            mid.text
        );
        // 修复关闭：与 TS 相同，2 号虽已倒仍算最近队友（0 码）
        let pure = downed_teammate_cards(Fixes::NONE);
        let mid = pure.iter().find(|c| c.subjects[0] == 3).unwrap();
        assert!(mid.text.contains("｜最近队友约 0 码｜"), "{}", mid.text);
    }

    #[test]
    fn should_keep_old_text_when_nobody_is_down_under_p2_f2() {
        let cards = downed_teammate_cards(Fixes::ALL);
        let first = cards.iter().find(|c| c.subjects[0] == 2).unwrap();
        let pure = downed_teammate_cards(Fixes::NONE);
        let first_pure = pure.iter().find(|c| c.subjects[0] == 2).unwrap();
        assert_eq!(first.text, first_pure.text);
    }

    #[test]
    fn should_write_no_alive_teammate_when_all_are_down_under_p2_f2() {
        let mut events: Vec<SlimEvent> = [1, 2, 4, 5]
            .into_iter()
            .map(|v| champ_kill(1_199_000, v, 7, 7000, 7000))
            .collect();
        events.push(champ_kill(1_200_000, 3, 8, 7000, 7000));
        let cards = build_death_cards(&input(timeline(vec![frame(1_200_000, vec![])], events)));
        let mid = cards.iter().find(|c| c.subjects[0] == 3).unwrap();
        assert!(
            mid.text.contains("｜存活队友：无（4 名队友已先倒）｜"),
            "{}",
            mid.text
        );
    }
}
