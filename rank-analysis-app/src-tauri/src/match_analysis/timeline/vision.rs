//! # 视野卡 V（TS `timeline/cards/vision.ts`）
//!
//! 有分路模式下，每位玩家每 10 分钟的插眼 / 排眼数与真眼总数。
//! `wardType=UNDEFINED`（非真实守卫，如部分英雄召唤物）不计。

use super::{CardDraft, CardInput, CardKind};
use crate::lcu::api::timeline::SlimEvent;

/// 分桶宽度（毫秒）
const BUCKET_MS: i64 = 600000;

/// TS `arr[b]++`。b 只会是负数（时间戳为负的事件）或合法下标；负数时 JS 写到数组的 "-1" 属性上，
/// 不进 `map` 输出，这里直接跳过
fn bump(buckets: &mut [i64], b: i64) {
    if b >= 0 {
        buckets[b as usize] += 1;
    }
}

/// 生成视野卡（TS `buildVisionCards`）：名册里每人一张，weight 固定 0.5。
///
/// 登记差异 P2-F1：名册里在任何帧都没出现、且没有任何插眼 / 排眼事件的玩家不出卡
/// （LCU remap 失配时事件被记成 id 0，计数必为 0）；
/// TS 会给这种玩家出一张全 0 的视野卡，模型会把它当成「全场没插眼」。
/// 帧里缺席但有插眼事件的玩家仍出卡（数据是真的）
pub fn build_vision_cards(input: &CardInput) -> Vec<CardDraft> {
    if !input.has_lanes {
        return Vec::new();
    }
    let (tl, roster) = (&input.tl, &input.roster);
    let last_ts = tl.frames.last().map_or(0, |f| f.timestamp);
    let buckets = 1_i64.max((last_ts as f64 / BUCKET_MS as f64).ceil() as i64);
    let in_frames = |pid: i64| {
        tl.frames
            .iter()
            .any(|f| f.players.iter().any(|p| p.participant_id == pid))
    };
    let has_ward_events = |pid: i64| {
        tl.events.iter().any(|e| match e {
            SlimEvent::WardPlaced {
                creator_id,
                ward_type,
                ..
            } => *creator_id == pid && ward_type != "UNDEFINED",
            SlimEvent::WardKill { killer_id, .. } => *killer_id == pid,
            _ => false,
        })
    };
    roster
        .iter()
        .filter(|me| in_frames(me.participant_id) || has_ward_events(me.participant_id))
        .map(|me| {
            let mut placed = vec![0_i64; buckets as usize];
            let mut killed = vec![0_i64; buckets as usize];
            let mut control = 0;
            for e in &tl.events {
                let b = (buckets - 1).min((e.timestamp() as f64 / BUCKET_MS as f64).floor() as i64);
                match e {
                    SlimEvent::WardPlaced {
                        creator_id,
                        ward_type,
                        ..
                    } if *creator_id == me.participant_id && ward_type != "UNDEFINED" => {
                        bump(&mut placed, b);
                        if ward_type == "CONTROL_WARD" {
                            control += 1;
                        }
                    }
                    SlimEvent::WardKill { killer_id, .. } if *killer_id == me.participant_id => {
                        bump(&mut killed, b);
                    }
                    _ => {}
                }
            }
            let parts: Vec<String> = placed
                .iter()
                .enumerate()
                .map(|(i, p)| format!("{}-{}分钟 插眼{p} 排眼{}", i * 10, (i + 1) * 10, killed[i]))
                .collect();
            CardDraft {
                kind: CardKind::Vision,
                subjects: vec![me.participant_id],
                minute: 0.0,
                weight: 0.5,
                text: format!("{} 视野｜{}｜真眼 {control}", me.champion, parts.join("｜")),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcu::api::timeline::SlimFrame;
    use crate::match_analysis::timeline::test_helpers::{frame, input, timeline};

    fn ward(timestamp: i64, ward_type: &str) -> SlimEvent {
        SlimEvent::WardPlaced {
            timestamp,
            creator_id: 5,
            ward_type: ward_type.to_string(),
        }
    }

    #[test]
    fn should_bucket_wards_per_10_minutes() {
        let cards = build_vision_cards(&input(timeline(
            vec![frame(0, vec![]), frame(1200000, vec![])],
            vec![
                ward(100000, "YELLOW_TRINKET"),
                ward(200000, "CONTROL_WARD"),
                SlimEvent::WardKill {
                    timestamp: 300000,
                    killer_id: 5,
                    ward_type: "YELLOW_TRINKET".to_string(),
                },
                ward(700000, "SIGHT_WARD"),
                ward(710000, "UNDEFINED"),
            ],
        )));
        let thresh = cards
            .iter()
            .find(|c| c.subjects[0] == 5)
            .expect("锤石有视野卡");
        assert_eq!(
            thresh.text,
            "锤石 视野｜0-10分钟 插眼2 排眼1｜10-20分钟 插眼1 排眼0｜真眼 1"
        );
        assert_eq!(
            cards
                .iter()
                .find(|c| c.subjects[0] == 1)
                .map(|c| c.text.as_str()),
            Some("剑魔 视野｜0-10分钟 插眼0 排眼0｜10-20分钟 插眼0 排眼0｜真眼 0")
        );
    }

    /// P2-F1：remap 失配的玩家（帧里一次都没出现）不出全 0 视野卡，其他玩家的卡不变
    #[test]
    fn should_skip_vision_card_for_player_without_frames() {
        let without_3 = |timestamp: i64| SlimFrame {
            timestamp,
            players: frame(timestamp, vec![])
                .players
                .into_iter()
                .filter(|p| p.participant_id != 3)
                .collect(),
        };
        let events = vec![ward(100000, "YELLOW_TRINKET")];
        let full = build_vision_cards(&input(timeline(
            vec![frame(0, vec![]), frame(1200000, vec![])],
            events.clone(),
        )));
        let cards = build_vision_cards(&input(timeline(
            vec![without_3(0), without_3(1200000)],
            events,
        )));
        assert!(cards.iter().all(|c| c.subjects[0] != 3), "{cards:?}");
        let others: Vec<&CardDraft> = full.iter().filter(|c| c.subjects[0] != 3).collect();
        assert_eq!(cards.iter().collect::<Vec<_>>(), others);
        assert_eq!(cards.len(), 9);
    }

    /// 帧里缺席但有插眼事件的玩家仍出卡（只有「缺席且计数全 0」才摘）
    #[test]
    fn should_keep_vision_card_for_absent_player_with_ward_events() {
        let without_3 = |timestamp: i64| SlimFrame {
            timestamp,
            players: frame(timestamp, vec![])
                .players
                .into_iter()
                .filter(|p| p.participant_id != 3)
                .collect(),
        };
        let ev = SlimEvent::WardPlaced {
            timestamp: 100000,
            creator_id: 3,
            ward_type: "YELLOW_TRINKET".to_string(),
        };
        let cards = build_vision_cards(&input(timeline(
            vec![without_3(0), without_3(1200000)],
            vec![ev],
        )));
        let c = cards
            .iter()
            .find(|c| c.subjects[0] == 3)
            .expect("有事件仍出卡");
        assert!(c.text.contains("插眼1"), "{}", c.text);
        assert_eq!(cards.len(), 10);
    }
}
