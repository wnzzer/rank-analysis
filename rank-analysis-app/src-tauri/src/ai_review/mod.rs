//! # AI 复盘（子项目 3b-1：TS `services/ai/matchDetail/` 迁 Rust）
//!
//! 设计见 `docs/superpowers/specs/2026-12-04-ai-review-rust-design.md`。
//!
//! - `grounding`：数字白名单、后处理、张冠李戴、兜底文案
//! - `prompt`：评分归因骨架、人话评分、事实卡、整局 / 单人提示词、近期画像与备注
//! - `cache`：复盘文本缓存（app 数据目录 JSON，100 条 LRU）
//! - `io`：生产 IO 后端
//! - `parity`：与 TS 黄金逐字对拍（子项目 2 删除）

pub mod grounding;
pub mod parity;
pub mod prompt;

use crate::match_analysis::Fixes;

/// AI 复盘的评分修复开关：本期 `NONE`（与 TS 复盘页同口径，计划决定 1）；子项目 2 切评分时改为 `ALL`
pub const AI_REVIEW_FIXES: Fixes = Fixes::NONE;
