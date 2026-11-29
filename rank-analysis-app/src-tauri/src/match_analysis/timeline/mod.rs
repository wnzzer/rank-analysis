//! # 时间线事实卡片（TS `src/services/ai/shared/timeline/`）
//!
//! 从已 remap 成 LCU participantId 的裁剪时间线生成七类事实卡片：对线 L、死亡 D、出装 I、加点 S、
//! 视野 V、团战 F、转折 T，统一编号、提取数字、按复盘模式选卡，并算每名玩家的队伍上下文。
//! 逐行复刻 TS，与 `scripts/parity/golden.eval.ts` 的 v2 黄金对拍。
//!
//! 子模块：
//! - `geometry`：时间格式、距离、插值位置、取帧（TS `geometry.ts`）
//! - `labels`：阵营 / 区域 / 野怪 / 建筑 / 技能槽中文（TS `labels.ts`）
//! - `team_context`：队伍上下文（TS `teamContext.ts`）
//! - `lane` `death` `fight` `item` `skill` `vision` `turn`：七类卡片（TS `cards/*.ts`）
//!
//! 不移植：`rawWindow.ts`（无任何调用方）、`fetch.ts`（IO，留在 TS 到子项目 2）、`remap.ts`（P1 已在 `input.rs`）。
//!
//! `position_at`、`cluster_fights`、`lane_check_frame` 等辅助函数也是 P3 `scoring/` 的依赖，保持 `pub`。

use serde::{Deserialize, Serialize};

use super::position::TeamPosition;
use super::snapshot::SnapshotPlayer;
use crate::lcu::api::timeline::SlimTimeline;

pub mod death;
pub mod fight;
pub mod geometry;
pub mod item;
pub mod labels;
pub mod lane;
pub mod skill;
pub mod team_context;
#[cfg(test)]
pub(crate) mod test_helpers;
pub mod turn;
pub mod vision;

/// 卡片类别（TS `CardKind`），序列化为小写
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum CardKind {
    Lane,
    Death,
    Item,
    Skill,
    Vision,
    Fight,
    Turn,
}

impl CardKind {
    /// 编号前缀（TS `PREFIX`）：L / D / I / S / V / F / T
    pub fn prefix(self) -> &'static str {
        match self {
            CardKind::Lane => "L",
            CardKind::Death => "D",
            CardKind::Item => "I",
            CardKind::Skill => "S",
            CardKind::Vision => "V",
            CardKind::Fight => "F",
            CardKind::Turn => "T",
        }
    }

    /// 团队级卡片（无"主人"，TS `TEAM_KINDS`）：团战与转折
    pub fn is_team(self) -> bool {
        matches!(self, CardKind::Fight | CardKind::Turn)
    }
}

/// 事实卡片（TS `TimelineCard`）：从时间线算好的一行事实，模型只能转述并用 `[id]` 引用。
///
/// - `id`: 前缀 + 序号，如 `D3`
/// - `subjects`: 涉及玩家；`subjects[0]` 是卡片"主人"（死者 / 出装者等），F / T 卡无主人语义
/// - `minute`: 事件分钟（浮点，排序用）
/// - `numbers`: `text` 中出现的全部数字（去重、按首次出现顺序）
/// - `weight`: 重要度，选卡排序用（越大越重要）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TimelineCard {
    pub id: String,
    pub kind: CardKind,
    pub subjects: Vec<i64>,
    pub minute: f64,
    pub text: String,
    pub numbers: Vec<f64>,
    pub weight: f64,
}

/// 提取器产物（TS `CardDraft`）：编号与数字由 `build_timeline_cards` 统一补
#[derive(Debug, Clone, PartialEq)]
pub struct CardDraft {
    pub kind: CardKind,
    pub subjects: Vec<i64>,
    pub minute: f64,
    pub text: String,
    pub weight: f64,
}

/// 卡片需要的玩家最小信息（TS `RosterPlayer`，快照玩家行的结构子集）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RosterPlayer {
    pub participant_id: i64,
    pub team_id: i64,
    pub team_position: TeamPosition,
    pub champion: String,
    pub name: String,
}

impl From<&SnapshotPlayer> for RosterPlayer {
    fn from(p: &SnapshotPlayer) -> Self {
        RosterPlayer {
            participant_id: p.participant_id,
            team_id: p.team_id,
            team_position: p.team_position,
            champion: p.champion.clone(),
            name: p.name.clone(),
        }
    }
}

/// 提取器输入（TS `CardInput`）
///
/// - `tl`: 已 remap 的裁剪时间线
/// - `roster`: 名册，顺序同快照 `players`
/// - `has_lanes` / `has_item_build`: 快照 `modeContext` 的同名字段
/// - `map_id`: 地图（11 召唤师峡谷 / 12 嚎哭深渊）
#[derive(Debug, Clone, PartialEq)]
pub struct CardInput {
    pub tl: SlimTimeline,
    pub roster: Vec<RosterPlayer>,
    pub has_lanes: bool,
    pub has_item_build: bool,
    pub map_id: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Rust 新增：卡片与名册的 serde 形状与 TS 一致
    #[test]
    fn should_serialize_card_types_like_ts() {
        let card = TimelineCard {
            id: "V1".to_string(),
            kind: CardKind::Vision,
            subjects: vec![5],
            minute: 0.0,
            text: "锤石 视野".to_string(),
            numbers: vec![],
            weight: 0.5,
        };
        assert_eq!(
            serde_json::to_value(&card).unwrap(),
            json!({ "id": "V1", "kind": "vision", "subjects": [5], "minute": 0.0,
                    "text": "锤石 视野", "numbers": [], "weight": 0.5 })
        );
        let r = RosterPlayer {
            participant_id: 4,
            team_id: 100,
            team_position: TeamPosition::Bottom,
            champion: "卡莎".to_string(),
            name: "玩家4".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({ "participantId": 4, "teamId": 100, "teamPosition": "BOTTOM",
                    "champion": "卡莎", "name": "玩家4" })
        );
        let prefixes: String = [
            CardKind::Lane,
            CardKind::Death,
            CardKind::Item,
            CardKind::Skill,
            CardKind::Vision,
            CardKind::Fight,
            CardKind::Turn,
        ]
        .iter()
        .map(|k| k.prefix())
        .collect();
        assert_eq!(prefixes, "LDISVFT");
        assert!(CardKind::Fight.is_team() && CardKind::Turn.is_team());
        assert!(!CardKind::Death.is_team());
    }
}
