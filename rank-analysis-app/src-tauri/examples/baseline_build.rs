//! 基准构建：raw → `baseline.json` / `thresholds.json`（替代 TS `scripts/baseline/build.eval.ts`）。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example baseline_build -- [--raw <dir>] [--out-dir <dir>] [--input app|ts-compat]
//!
//! - 默认 `--raw ../scripts/baseline/raw`、`--out-dir ../src/data/baseline`（入库位置）、`--input app`
//! - `--input ts-compat`：TS `toScoringInputs` 镜像，R₀ 对拍用；`app`：`from_sgp` + 快照装配（规格 R₁）
//! - 闸门（规格「出错处理」）：基准格子数为 0、阈值缺 `*|*|tl` / `*|*|notl`、合理性检查（同 `baseline_check`）不通过 →
//!   一个文件都不写
//!
//! 退出码：0 已写出；1 读取失败或闸门不过；2 用法错误

use std::path::PathBuf;
use std::time::Instant;

use rank_analysis_lib::match_analysis::baseline_build::corpus::{
    load_corpus, InputMode, LoadOptions,
};
use rank_analysis_lib::match_analysis::baseline_build::pipeline::{build_all, gate_errors};
use rank_analysis_lib::match_analysis::baseline_build::{
    now_iso, peak_memory_mb, to_js_json, write_atomic, DEFAULT_DATA_DIR, DEFAULT_RAW_DIR,
};
use rank_analysis_lib::match_analysis::js::js_to_fixed;

const USAGE: &str = "用法：baseline_build [--raw <dir>] [--out-dir <dir>] [--input app|ts-compat]";

struct Args {
    raw: PathBuf,
    out_dir: PathBuf,
    input: InputMode,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        raw: PathBuf::from(DEFAULT_RAW_DIR),
        out_dir: PathBuf::from(DEFAULT_DATA_DIR),
        input: InputMode::App,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{flag} 缺值"));
        match flag.as_str() {
            "--raw" => a.raw = PathBuf::from(value()?),
            "--out-dir" => a.out_dir = PathBuf::from(value()?),
            "--input" => {
                let v = value()?;
                a.input = InputMode::parse(&v).ok_or_else(|| format!("未知 --input {v}"))?;
            }
            other => return Err(format!("未知参数 {other}")),
        }
    }
    Ok(a)
}

fn main() {
    std::process::exit(run(&std::env::args().skip(1).collect::<Vec<_>>()));
}

fn run(args: &[String]) -> i32 {
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    let t0 = Instant::now();
    let corpus = match load_corpus(&a.raw, a.input, &LoadOptions::default()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    println!("{}", corpus.stats.describe());
    let built_at = now_iso();
    let out = build_all(&corpus.games, a.input.fixes(), &built_at);
    drop(corpus);
    println!("{}", out.summary_line());
    let errors = gate_errors(&out);
    if !errors.is_empty() {
        println!("{}", out.sanity.markdown());
        for e in &errors {
            eprintln!("[闸门] {e}");
        }
        eprintln!("闸门未通过，未写任何文件");
        return 1;
    }
    let files = [
        ("baseline.json", serde_json::to_value(&out.baseline)),
        ("thresholds.json", serde_json::to_value(&out.thresholds)),
    ];
    for (name, value) in files {
        let text = match value {
            Ok(v) => to_js_json(&v),
            Err(e) => {
                eprintln!("序列化 {name} 失败: {e}");
                return 1;
            }
        };
        if let Err(e) = write_atomic(&a.out_dir.join(name), &text) {
            eprintln!("写 {name} 失败: {e}");
            return 1;
        }
    }
    let peak = peak_memory_mb().map_or_else(
        || "未知".to_string(),
        |m| format!("{} MB", js_to_fixed(m, 0)),
    );
    println!(
        "口径 {}，已写出 {}，耗时 {}s，峰值内存 {peak}",
        a.input.as_str(),
        a.out_dir.display(),
        t0.elapsed().as_secs()
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn should_reject_unknown_flags_and_bad_input_mode() {
        assert_eq!(run(&args(&["--bogus"])), 2);
        assert_eq!(run(&args(&["--input", "ts"])), 2);
        assert_eq!(run(&args(&["--raw"])), 2);
    }

    /// 闸门不过（空语料：格子数为 0）时退出码 1，且一个文件都不写
    #[test]
    fn should_refuse_to_write_when_gates_fail() {
        let root = std::env::temp_dir().join(format!("bb-build-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("raw")).unwrap();
        std::fs::write(root.join("raw/games.jsonl"), "").unwrap();
        let out = root.join("out");
        let code = run(&args(&[
            "--raw",
            &root.join("raw").to_string_lossy(),
            "--out-dir",
            &out.to_string_lossy(),
            "--input",
            "ts-compat",
        ]));
        let wrote = out.join("baseline.json").exists() || out.join("thresholds.json").exists();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(code, 1);
        assert!(!wrote, "闸门不过不得写文件");
    }
}
