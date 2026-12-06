//! # AI 复盘离线评测（子项目 3b-2：TS `scripts/ai-eval/` 迁 Rust）
//!
//! 设计见 `docs/superpowers/specs/2026-12-06-ai-eval-rust-design.md`。程序在 `examples/ai_eval_*`（不进安装包）。
//!
//! - `blind`：盲评配对（确定性随机数）与揭盲（TS `blind.eval.ts` / `unblind.eval.ts`）
//! - `metrics`：自动硬指标（TS `metrics.ts`）
//! - `results`：结果 jsonl（`results/<变体>.jsonl`）的读写
//! - `summary`：汇总与通过线 → `summary.md`（TS `summary.eval.ts`）
//!
//! 隐私：语料与结果只放 `scripts/ai-eval/{fixtures,results}`（不入库）；本模块不打印玩家名、puuid、gameId。

pub mod blind;
pub mod metrics;
pub mod results;
pub mod summary;
