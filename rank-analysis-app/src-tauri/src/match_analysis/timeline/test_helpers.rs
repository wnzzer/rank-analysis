//! # 卡片单测构造器（TS `timeline/__tests__/helpers.ts`，测试专用）
//!
//! 10 人名册、单玩家帧、整帧、时间线的默认值，各用例只覆盖关心的字段。

use std::collections::{BTreeMap, HashMap};

use super::{CardInput, RosterPlayer};
use crate::lcu::api::timeline::{SlimEvent, SlimFrame, SlimPlayerFrame, SlimTimeline};
use crate::match_analysis::position::TeamPosition;
use crate::match_analysis::Fixes;

const BLUE: [&str; 5] = ["剑魔", "盲僧", "发条", "卡莎", "锤石"];
const RED: [&str; 5] = ["诺手", "皇子", "妖姬", "EZ", "璐璐"];
const POS: [TeamPosition; 5] = [
    TeamPosition::Top,
    TeamPosition::Jungle,
    TeamPosition::Middle,
    TeamPosition::Bottom,
    TeamPosition::Utility,
];

/// 10 人名册：1-5 蓝方、6-10 红方，按槽位上/野/中/下/辅；名字 `玩家<pid>`
pub(crate) fn roster() -> Vec<RosterPlayer> {
    (0..10_usize)
        .map(|i| RosterPlayer {
            participant_id: i as i64 + 1,
            team_id: if i < 5 { 100 } else { 200 },
            team_position: POS[i % 5],
            champion: (if i < 5 { BLUE } else { RED })[i % 5].to_string(),
            name: format!("玩家{}", i + 1),
        })
        .collect()
}

/// 单个玩家帧（默认站在 (0,0)、等级 1、其余全 0）；覆盖字段用结构体更新语法
pub(crate) fn pf(participant_id: i64) -> SlimPlayerFrame {
    SlimPlayerFrame {
        participant_id,
        total_gold: 0,
        xp: 0,
        level: 1,
        cs: 0,
        jungle_cs: 0,
        x: 0,
        y: 0,
        damage_to_champions: 0,
    }
}

/// 站在 (x, y) 的玩家帧（TS `pf(pid, { x, y })`）
pub(crate) fn at(participant_id: i64, x: i64, y: i64) -> SlimPlayerFrame {
    SlimPlayerFrame {
        x,
        y,
        ..pf(participant_id)
    }
}

/// 一帧：未指定的玩家用默认帧补齐 10 人，按名册顺序
pub(crate) fn frame(timestamp: i64, players: Vec<SlimPlayerFrame>) -> SlimFrame {
    let by_id: HashMap<i64, SlimPlayerFrame> =
        players.into_iter().map(|p| (p.participant_id, p)).collect();
    SlimFrame {
        timestamp,
        players: roster()
            .iter()
            .map(|r| {
                by_id
                    .get(&r.participant_id)
                    .cloned()
                    .unwrap_or_else(|| pf(r.participant_id))
            })
            .collect(),
    }
}

/// 时间线（TS `input({ frames, events }).tl`）：gameId 1、帧间隔 60000、无参与者与物品
pub(crate) fn timeline(frames: Vec<SlimFrame>, events: Vec<SlimEvent>) -> SlimTimeline {
    SlimTimeline {
        game_id: 1,
        frame_interval_ms: 60000,
        participants: vec![],
        frames,
        events,
        items: BTreeMap::new(),
        win_probability: None,
    }
}

/// 提取器输入（TS `input(over, opts)` 的默认值：召唤师峡谷、有分路、有出装、10 人名册）。
/// 需要改开关时对返回值直接赋字段，如 `i.has_lanes = false`
/// （修复开关全开，同生产；用例需要 TS 纯行为时对返回值赋 `i.fixes = Fixes::NONE`）
pub(crate) fn input(tl: SlimTimeline) -> CardInput {
    CardInput {
        tl,
        roster: roster(),
        has_lanes: true,
        has_item_build: true,
        map_id: 11,
        fixes: Fixes::ALL,
    }
}
