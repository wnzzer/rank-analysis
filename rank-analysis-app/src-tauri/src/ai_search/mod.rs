//! # 对局搜索：自然语言 → 结构化检索条件（子项目 3c-2：TS `matchSearch/{prompt,parse,schema}.ts` 迁 Rust）
//!
//! - `date`：日期计算（日历算术与时区无关；「今天」由调用方传入本地日期）
//! - `prompt`：提示词（逐字移植）
//! - `schema`：JSON 提取、校验、两条确定性修正

pub mod date;
pub mod prompt;
pub mod schema;
