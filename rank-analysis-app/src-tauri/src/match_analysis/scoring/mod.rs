//! # 评分（TS `src/services/ai/shared/scoring/`）
//!
//! 一局玩家打分：每个指标查国服大盘基准（英雄格 → 位置格 → 队列格，查不到用本局相对统计）→ z →
//! 七个分项 → 按位置权重加总 → 队友对线分 + 本人阵亡归责得减责证据 → 阈值格 → 标签。
//! 逐行复刻 TS，与 `scripts/parity/golden.eval.ts` / `sgpGolden.eval.ts` 的 v3 黄金对拍。
//!
//! 子模块：
//! - `metrics`：指标名、终局指标、时间线指标（TS `metrics.ts`）
//! - `sub_scores`：分项分与权重（TS `subScores.ts` + `weights.ts`）
//! - `baseline`：基准 / 阈值查询、分位数、z 归一化、入库数据（TS `baseline.ts` / `thresholds.ts` / `normalize.ts` / `data.ts`）
//! - `death_attribution`：阵亡归责（TS `deathAttribution.ts`）
//! - `labels`：减责证据与标签（TS `labels.ts`）
//! - `score`：打分主流程、快照适配、点名名单、SGP 打分输入（TS `scorePlayers.ts` / `match.ts`、`scripts/baseline/corpus.ts#toScoringInputs`）

pub mod baseline;
pub mod death_attribution;
pub mod labels;
pub mod metrics;
pub mod score;
pub mod sub_scores;
#[cfg(test)]
pub(crate) mod test_helpers;
