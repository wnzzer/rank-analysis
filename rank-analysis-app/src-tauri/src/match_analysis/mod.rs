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
//! - `parity`：与 TS 黄金输出对拍、预期差异登记表
//!
//! 本模块暂无调用方（子项目 2 才接 command），线上行为不变。

pub mod baseline_build;
pub mod input;
pub mod js;
pub mod lane_facts;
pub mod mode;
pub mod parity;
pub mod position;
pub mod scoring;
pub mod snapshot;
pub mod timeline;

pub use input::{from_lcu, from_sgp, MatchInput, NameTable};
pub use scoring::score::PlayerScore;
pub use snapshot::{build_snapshot, MatchSnapshot};
pub use timeline::{build_snapshot_timeline, build_snapshot_timeline_with, SnapshotTimeline};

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

/// 经登记表落地、需要分阶段对拍的行为修复开关（P3 起，登记见 `parity::STAGED_FIXES`）。
///
/// 生产路径默认 [`Fixes::ALL`]（[`analyze`] 与各模块不带 `_with` 的入口）；例外：AI 复盘用
/// `ai_review::AI_REVIEW_FIXES`（= [`Fixes::NONE`]），与仍由 TS 计算的复盘页标签一致，子项目 2 切评分时改为 `ALL`。
/// 其余关掉某项的用法只给 `parity` 的分阶段对拍与 `examples/label_agreement` 的修复前后复测用。子项目 2 删除对拍时一并删除这些开关（把 `ALL` 的分支内联）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fixes {
    /// P3-L1 新标签体系（`scoring::labels::decide_label_p3`）
    pub p3_l1: bool,
    /// P2-F2 死亡卡「最近队友」只看未倒队友并写出先倒人数（`timeline::respawn`、死亡卡；阵亡归责不看此开关）
    pub p2_f2: bool,
}

impl Fixes {
    /// 全部修复打开（生产）
    pub const ALL: Fixes = Fixes {
        p3_l1: true,
        p2_f2: true,
    };
    /// 全部关闭：评分层逐字段等于 TS（P3a 纯移植）
    pub const NONE: Fixes = Fixes {
        p3_l1: false,
        p2_f2: false,
    };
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
    analyze_with(input, Fixes::ALL)
}

/// 同 [`analyze`]，修复开关由调用方给（对拍 / 复测专用）
pub fn analyze_with(input: &MatchInput, fixes: Fixes) -> MatchAnalysis {
    analyze_with_data(input, fixes, &DEFAULT_SCORING_DATA)
}

/// 同 [`analyze_with`]，打分数据也由调用方给（基准复测：`label_agreement --scoring-data`）
pub fn analyze_with_data(input: &MatchInput, fixes: Fixes, data: &ScoringData) -> MatchAnalysis {
    let snapshot = build_snapshot(input);
    let timeline = build_snapshot_timeline_with(input, &snapshot, fixes);
    let scores = score_snapshot_with(&snapshot, timeline.as_ref(), data, fixes);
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
            analyze_with_data(&input, Fixes::ALL, &DEFAULT_SCORING_DATA),
            analyze(&input)
        );
        let empty = analyze_with_data(&input, Fixes::ALL, &ScoringData::default());
        assert_eq!(empty.snapshot, analyze(&input).snapshot);
        assert_ne!(empty.scores, analyze(&input).scores, "换打分数据应改变分数");
    }
}
