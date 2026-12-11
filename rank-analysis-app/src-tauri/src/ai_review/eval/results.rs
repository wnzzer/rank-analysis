//! # 评测结果文件 `results/<变体>.jsonl`
//!
//! 每行一条，字段与 TS `run.eval.ts` 一致：[`RunRow`] 写、[`ResultRow`] 读。读时坏行（如 Ctrl-C 截断的半行）跳过并计数。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::metrics::{CardRef, LabelVote};
use crate::ai_review::prompt::attribution::Attribution;

/// 写入用的结果行（与 TS `rows.push({...})` 一一对应；`error` 只在失败时出现，同 TS `undefined` 不序列化）
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunRow {
    /// 变体名 + tag（TS `${variant}${TAG}`）
    pub variant: String,
    pub game_id: i64,
    pub queue_id: i64,
    pub run: u32,
    /// 快照全部卡片编号
    pub card_ids: Vec<String>,
    /// `overview` / `player`
    pub mode: String,
    pub model: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 归因骨架耗时（毫秒）
    pub s1_ms: u64,
    /// 恒 false（Stage 1 已删，字段保留给汇总兼容旧结果）
    pub s1_retried: bool,
    /// 模型调用耗时（毫秒）
    pub s2_ms: u64,
    /// 提示词 UTF-16 长度（JS `prompt.length`）
    pub prompt_chars: usize,
    pub attribution: Attribution,
    pub prompt: String,
    /// 模型原文；失败为空串
    pub output: String,
    /// 模型可见（可引用）的卡片
    pub cards: Vec<CardRef>,
}

/// 读取用的结果行：全部字段缺省可空（兼容旧版本 TS 写出的 `V0` / `V1pre` 等）
#[derive(Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ResultRow {
    pub variant: String,
    pub game_id: i64,
    pub queue_id: i64,
    pub mode: String,
    pub run: i64,
    pub ok: bool,
    /// 产出该行的模型（续跑据此拒绝混模型）
    pub model: Option<String>,
    pub error: Option<String>,
    /// 旧两阶段管线：`attribution` 表示 Stage 1 失败
    pub stage: Option<String>,
    pub s1_ms: Option<f64>,
    pub s1_retried: Option<bool>,
    pub s2_ms: Option<f64>,
    pub prompt_chars: Option<f64>,
    pub prompt: Option<String>,
    pub output: Option<String>,
    pub attribution: Option<RowAttribution>,
    pub cards: Option<Vec<CardRef>>,
}

/// 结果行里汇总 / 盲评用到的归因字段
#[derive(Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RowAttribution {
    pub win_reason: String,
    pub verdicts: Vec<RowVerdict>,
}

/// 名单上的一名玩家（只读三个字段）
#[derive(Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RowVerdict {
    pub participant_id: f64,
    pub name: String,
    pub label: String,
}

impl ResultRow {
    /// 模型输出；缺失为空串
    pub fn output_str(&self) -> &str {
        self.output.as_deref().unwrap_or("")
    }

    /// 提示词；缺失为空串
    pub fn prompt_str(&self) -> &str {
        self.prompt.as_deref().unwrap_or("")
    }

    /// 可引用卡片；缺失为空（TS `r.cards ?? []`）
    pub fn cards_slice(&self) -> &[CardRef] {
        self.cards.as_deref().unwrap_or(&[])
    }

    /// 点名（标签一致率用）
    pub fn votes(&self) -> Vec<LabelVote> {
        self.attribution
            .as_ref()
            .map(|a| {
                a.verdicts
                    .iter()
                    .map(|v| LabelVote {
                        participant_id: v.participant_id,
                        label: v.label.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// 一个结果文件读到的行与坏行数
#[derive(Debug, Clone, Default)]
pub struct LoadedRows {
    pub rows: Vec<ResultRow>,
    pub bad_lines: usize,
}

/// `results/<变体>.jsonl`
pub fn results_file(dir: &Path, variant: &str) -> PathBuf {
    dir.join(format!("{variant}.jsonl"))
}

/// 读一个结果文件；文件不存在为空（TS `load` 同）。空行忽略（TS `filter(Boolean)`），解析失败计坏行
pub fn load_rows(path: &Path) -> Result<LoadedRows, String> {
    // 宽松 UTF-8（同 Node utf8 读取）：截断在多字节字符中间时变 U+FFFD，该半行解析失败计坏行
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LoadedRows::default()),
        Err(e) => return Err(format!("读结果文件 {} 失败：{e}", path.display())),
    };
    let mut out = LoadedRows::default();
    for line in text.split('\n').filter(|l| !l.is_empty()) {
        match serde_json::from_str::<ResultRow>(line) {
            Ok(r) => out.rows.push(r),
            Err(_) => out.bad_lines += 1,
        }
    }
    Ok(out)
}

/// 目录下全部 `*.jsonl` 的文件名主干（未排序）
pub fn variant_names(dir: &Path) -> Result<Vec<String>, String> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(format!("读结果目录 {} 失败：{e}", dir.display())),
    };
    Ok(rd
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".jsonl"))
                .map(str::to_string)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aie-results-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn row(ok: bool) -> RunRow {
        RunRow {
            variant: "St".into(),
            game_id: 1,
            queue_id: 420,
            run: 1,
            card_ids: vec!["D1".into()],
            mode: "overview".into(),
            model: "m".into(),
            ok,
            error: if ok { None } else { Some("HTTP 500".into()) },
            s1_ms: 3,
            s1_retried: false,
            s2_ms: 1200,
            prompt_chars: 5,
            attribution: Attribution {
                win_reason: "x".into(),
                verdicts: vec![],
                scores: None,
            },
            prompt: "提示".into(),
            output: if ok { "输出".into() } else { String::new() },
            cards: vec![CardRef {
                id: "D1".into(),
                text: "01:00".into(),
            }],
        }
    }

    #[test]
    fn run_row_serializes_ts_field_names() {
        let v = serde_json::to_value(row(true)).unwrap();
        let keys: std::collections::BTreeSet<&str> =
            v.as_object().unwrap().keys().map(String::as_str).collect();
        let want: std::collections::BTreeSet<&str> = [
            "variant",
            "gameId",
            "queueId",
            "run",
            "cardIds",
            "mode",
            "model",
            "ok",
            "s1Ms",
            "s1Retried",
            "s2Ms",
            "promptChars",
            "attribution",
            "prompt",
            "output",
            "cards",
        ]
        .into_iter()
        .collect();
        assert_eq!(keys, want);
        assert_eq!(v["attribution"]["winReason"], "x");
    }

    #[test]
    fn run_row_includes_error_only_on_failure() {
        let v = serde_json::to_value(row(false)).unwrap();
        assert_eq!(v["error"], "HTTP 500");
        assert_eq!(v["ok"], false);
        // 写出的行能被读端读回
        let back: ResultRow = serde_json::from_value(v).unwrap();
        assert!(!back.ok);
        assert_eq!(back.error.as_deref(), Some("HTTP 500"));
        assert_eq!(back.s2_ms, Some(1200.0));
    }

    #[test]
    fn load_rows_skips_bad_lines_and_missing_file() {
        let d = tmp("load");
        assert_eq!(load_rows(&d.join("nope.jsonl")).unwrap().rows.len(), 0);
        let good = serde_json::to_string(&row(true)).unwrap();
        std::fs::write(
            results_file(&d, "S"),
            format!("{good}\n{{\"variant\":\n\n{good}\n"),
        )
        .unwrap();
        let l = load_rows(&results_file(&d, "S")).unwrap();
        assert_eq!((l.rows.len(), l.bad_lines), (2, 1));
        assert_eq!(l.rows[0].cards_slice().len(), 1);
        assert_eq!(l.rows[0].output_str(), "输出");
    }

    #[test]
    fn load_rows_tolerates_truncated_utf8_tail() {
        let d = tmp("utf8");
        let good = serde_json::to_string(&row(true)).unwrap();
        let mut bytes = format!("{good}\n{{\"output\":\"").into_bytes();
        bytes.push(0xE6); // “提” 的首字节，被截断
        std::fs::write(results_file(&d, "S"), bytes).unwrap();
        let l = load_rows(&results_file(&d, "S")).unwrap();
        assert_eq!((l.rows.len(), l.bad_lines), (1, 1));
    }

    #[test]
    fn variant_names_lists_jsonl_stems() {
        let d = tmp("names");
        for f in ["S.jsonl", "V0.jsonl", "summary.md", "blind-key.json"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        let mut names = variant_names(&d).unwrap();
        names.sort();
        assert_eq!(names, vec!["S".to_string(), "V0".to_string()]);
    }
}
