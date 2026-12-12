//! # 对局分析核心（子项目 1：TS `src/services/ai/shared/` 迁移到 Rust）
//!
//! 设计见 `docs/superpowers/specs/2026-11-28-rust-match-analysis-design.md`。P1 落地的子模块：
//!
//! - `js`：复刻 JS 取整行为（`Math.round` / `toFixed`）
//! - `mode`：模式判定（TS `modeContext.ts`）
//! - `position`：分路（TS `positionInfer.ts` / `positionAssign.ts` / `snapshot.ts` 分路部分）
//! - `lane_facts`：对位差值与位置基准（TS `laneFacts.ts`）
//! - `input`：中立输入 `MatchInput` 与 LCU / SGP 适配层（含时间线 puuid remap）
//! - `snapshot`：快照的玩家 / 队伍部分，P1 对外入口 `build_snapshot`
//! - `timeline`：时间线事实卡片、队伍上下文、阵亡归责与时间线指标（入口 `build_snapshot_timeline`）
//! - `scoring`：评分（指标、阵亡归责、分项、基准、标签、打分主流程）；最终入口 [`analyze`]
//! - `baseline_build`：国服大盘基准的构建侧（子项目 3a，只被 examples 用）
//!

pub mod baseline_build;
pub mod input;
pub mod js;
pub mod lane_facts;
pub mod mode;
pub mod position;
pub mod scoring;
pub mod snapshot;
pub mod timeline;

pub use input::{from_lcu, from_sgp, MatchInput, NameTable};
pub use scoring::score::PlayerScore;
pub use snapshot::{build_snapshot, MatchSnapshot};
pub use timeline::{build_snapshot_timeline, SnapshotTimeline};

use serde::{Deserialize, Serialize};

use scoring::baseline::{ScoringData, DEFAULT_SCORING_DATA};
use scoring::score::score_snapshot_with;

/// 一局完整分析（TS `MatchSnapshot`（含 `timeline`）+ `PlayerScore[]`）：快照字段拍平在顶层，
/// `timeline` 为卡片 / 队伍上下文 / 阵亡归责 / 时间线指标（无时间线或卡片为空时 `None`），`scores` 顺序同 `players`
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MatchAnalysis {
    #[serde(flatten)]
    pub snapshot: MatchSnapshot,
    pub timeline: Option<SnapshotTimeline>,
    pub scores: Vec<PlayerScore>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelMode {
    Current,
    Legacy,
}

/// 子项目 1 的对外入口：中立输入 → 快照 + 时间线段 + 打分（入库基准与阈值），全部修复打开。
///
/// # 示例
/// ```
/// use rank_analysis_lib::match_analysis::{analyze, from_lcu, NameTable};
/// use rank_analysis_lib::match_analysis::input::LcuGame;
/// let game: LcuGame = serde_json::from_str(r#"{"gameId":1,"queueId":450,"gameMode":"ARAM"}"#).unwrap();
/// let a = analyze(&from_lcu(&game, None, &NameTable::default(), None));
/// assert!(a.timeline.is_none());
/// assert_eq!(a.scores.len(), a.snapshot.players.len());
/// ```
pub fn analyze(input: &MatchInput) -> MatchAnalysis {
    analyze_with_data(input, &DEFAULT_SCORING_DATA)
}

pub fn analyze_with_data(input: &MatchInput, data: &ScoringData) -> MatchAnalysis {
    analyze_for_comparison(input, LabelMode::Current, data)
}

pub fn analyze_for_comparison(
    input: &MatchInput,
    labels: LabelMode,
    data: &ScoringData,
) -> MatchAnalysis {
    let snapshot = build_snapshot(input);
    let timeline = build_snapshot_timeline(input, &snapshot);
    let scores = score_snapshot_with(&snapshot, timeline.as_ref(), data, labels);
    MatchAnalysis {
        snapshot,
        timeline,
        scores,
    }
}

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::match_analysis::scoring::baseline::{ScoringData, DEFAULT_SCORING_DATA};
    use crate::match_analysis::scoring::score::score_snapshot;
    use crate::match_analysis::test_support::regression_fixture;

    fn regression_input(with_timeline: bool) -> MatchInput {
        let (game, slim) = regression_fixture('a');
        from_lcu(
            &game,
            with_timeline.then_some(&slim),
            &NameTable::default(),
            game.queried_puuid(),
        )
    }

    #[test]
    fn should_compose_snapshot_timeline_and_scores() {
        let input = regression_input(true);
        let a = analyze(&input);
        let snap = build_snapshot(&input);
        let tl = build_snapshot_timeline(&input, &snap);
        assert_eq!(a.snapshot, snap);
        assert_eq!(a.timeline, tl);
        assert_eq!(
            a.scores,
            score_snapshot(&snap, tl.as_ref(), &DEFAULT_SCORING_DATA)
        );
        let t = a.timeline.as_ref().expect("回归局 A 有时间线");
        assert!(!t.deaths.is_empty());
        assert_eq!(t.metrics.len(), a.snapshot.players.len());
    }

    #[test]
    fn should_score_without_timeline() {
        let a = analyze(&regression_input(false));
        assert!(a.timeline.is_none());
        assert_eq!(a.scores.len(), a.snapshot.players.len());
        assert!(a.scores.iter().all(|s| s.deaths.is_none()));
    }

    /// JSON 形状同 TS `MatchSnapshot`（快照字段在顶层、`timeline` 四段）+ `scores`
    #[test]
    fn should_flatten_snapshot_fields_in_json() {
        let v = serde_json::to_value(analyze(&regression_input(true))).unwrap();
        assert!(v.get("snapshot").is_none());
        assert!(v["players"].is_array() && v["modeContext"].is_object());
        assert!(v["timeline"]["cards"].is_array() && v["timeline"]["teamContext"].is_object());
        assert!(v["timeline"]["deaths"].is_array());
        assert!(v["timeline"]["metrics"]["1"].is_object());
        assert!(v["scores"][0]["label"].is_string());
    }

    #[test]
    fn should_analyze_with_given_scoring_data() {
        let input = regression_input(true);
        assert_eq!(
            analyze_with_data(&input, &DEFAULT_SCORING_DATA),
            analyze(&input)
        );
        let empty = analyze_with_data(&input, &ScoringData::default());
        assert_eq!(empty.snapshot, analyze(&input).snapshot);
        assert_ne!(empty.scores, analyze(&input).scores, "换打分数据应改变分数");
    }
}
