//! # AI 复盘离线评测（子项目 3b-2：TS `scripts/ai-eval/` 迁 Rust）
//!
//! 设计见 `docs/superpowers/specs/2026-12-06-ai-eval-rust-design.md`。程序在 `examples/ai_eval_*`（不进安装包）。
//!
//! - `blind`：盲评配对（确定性随机数）与揭盲（TS `blind.eval.ts` / `unblind.eval.ts`）
//! - `corpus`：语料读写（格式同 TS `capture.mjs`）与 scratchpad 导入
//! - `metrics`：自动硬指标（TS `metrics.ts`）
//! - `results`：结果 jsonl（`results/<变体>.jsonl`）的读写
//! - `summary`：汇总与通过线 → `summary.md`（TS `summary.eval.ts`）
//!
//! 隐私：语料与结果只放 `scripts/ai-eval/{fixtures,results}`（不入库）；本模块不打印玩家名、puuid、gameId。

pub mod blind;
pub mod corpus;
pub mod metrics;
pub mod results;
pub mod summary;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// 评测程序（`examples/ai_eval_*`）的命令行：`--键 值` 与布尔开关 `--开关`，未知参数报错。
/// 报错不回显参数原文（可能是用户手敲的 gameId）
#[derive(Debug, Default, Clone)]
pub struct CliArgs {
    values: HashMap<String, String>,
    flags: HashSet<String>,
}

impl CliArgs {
    /// 解析；`value_keys` / `flag_keys` 不带 `--`
    pub fn parse(args: &[String], value_keys: &[&str], flag_keys: &[&str]) -> Result<Self, String> {
        let mut out = CliArgs::default();
        let mut it = args.iter().enumerate();
        while let Some((i, a)) = it.next() {
            let Some(key) = a.strip_prefix("--") else {
                return Err(format!("无法识别第 {} 个参数（应以 -- 开头）", i + 1));
            };
            if flag_keys.contains(&key) {
                out.flags.insert(key.to_string());
            } else if value_keys.contains(&key) {
                let (_, v) = it.next().ok_or_else(|| format!("--{key} 缺少取值"))?;
                if v.starts_with("--") {
                    return Err(format!("--{key} 缺少取值"));
                }
                out.values.insert(key.to_string(), v.clone());
            } else {
                return Err(format!("未知参数：--{key}"));
            }
        }
        Ok(out)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn flag(&self, key: &str) -> bool {
        self.flags.contains(key)
    }

    pub fn path_or(&self, key: &str, default: &str) -> PathBuf {
        PathBuf::from(self.get(key).unwrap_or(default))
    }

    pub fn usize_or(&self, key: &str, default: usize) -> Result<usize, String> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => v
                .trim()
                .parse()
                .map_err(|_| format!("--{key} 需要非负整数")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_values_and_flags() {
        let a = CliArgs::parse(
            &args(&["--runs", "3", "--fresh", "--tag", "b2"]),
            &["runs", "tag", "limit"],
            &["fresh"],
        )
        .unwrap();
        assert_eq!(a.get("tag"), Some("b2"));
        assert!(a.flag("fresh"));
        assert_eq!(a.usize_or("runs", 2).unwrap(), 3);
        assert_eq!(a.usize_or("limit", 1000).unwrap(), 1000);
        assert_eq!(a.path_or("out", "../x"), PathBuf::from("../x"));
    }

    #[test]
    fn rejects_unknown_and_missing_values() {
        assert!(CliArgs::parse(&args(&["--nope"]), &["runs"], &[]).is_err());
        assert!(CliArgs::parse(&args(&["--runs"]), &["runs"], &[]).is_err());
        assert!(CliArgs::parse(&args(&["--runs", "--fresh"]), &["runs"], &["fresh"]).is_err());
        let e = CliArgs::parse(&args(&["301234567890"]), &["runs"], &[]).unwrap_err();
        assert!(!e.contains("301234567890"), "报错不回显参数原文：{e}");
        let a = CliArgs::parse(&args(&["--runs", "x"]), &["runs"], &[]).unwrap();
        assert!(a.usize_or("runs", 1).is_err());
    }
}
