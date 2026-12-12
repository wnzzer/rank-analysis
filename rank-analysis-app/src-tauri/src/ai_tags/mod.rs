//! # 标签建议（子项目 3c-2：TS `services/ai/tagSuggest/` 与 `shared/twoStage.ts` 迁 Rust）
//!
//! - `jsjson`：保序 JSON（JS `JSON.parse` / `JSON.stringify` 语义）
//! - `features`：对局特征提取
//! - `vocab` / `vocab_words`：词库、抽样与反重复
//! - `validator`：阶段 1 / 阶段 2 输出校验与 metric 白名单
//! - `condition`：候选 → 标签条件（模板拼接）
//! - `prompt`：两阶段提示词

pub mod condition;
pub mod features;
pub mod jsjson;
pub mod prompt;
pub mod validator;
pub mod vocab;
pub mod vocab_words;
