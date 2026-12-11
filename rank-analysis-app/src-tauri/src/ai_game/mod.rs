//! # 局内 / 选人 AI 分析（子项目 3c-1：TS `services/ai/prompts/` + `index.ts` 分析函数迁 Rust）
//!
//! 设计见 `docs/superpowers/specs/2026-12-11-ai-game-rust-design.md`。
//!
//! - `prompt`：局内整队 / 选人期提示词与共用片段
//! - `synthetic`：合成会话构造器（单测与对拍共用）

pub mod prompt;
pub mod synthetic;
