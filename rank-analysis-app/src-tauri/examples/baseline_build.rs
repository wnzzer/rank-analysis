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
    now_iso, peak_memory_mb, to_js_json, DEFAULT_DATA_DIR, DEFAULT_RAW_DIR,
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

/// 失败的种类：退出码与「闸门不过」要能在测试里区分
#[derive(Debug, PartialEq)]
enum Failure {
    Usage(String),
    /// 读取、序列化或写文件失败
    Io(String),
    /// 闸门不过（一个文件都没写）
    Gate(Vec<String>),
}

/// 两份产物先全部写成 `<path>.tmp`，都成功后再统一改名；任一份写临时文件失败就删掉所有临时文件、不改名
fn write_all_atomic(files: &[(PathBuf, String)]) -> Result<(), String> {
    let tmp_of = |p: &PathBuf| {
        let mut t = p.as_os_str().to_owned();
        t.push(".tmp");
        PathBuf::from(t)
    };
    let cleanup = || {
        for (p, _) in files {
            let _ = std::fs::remove_file(tmp_of(p));
        }
    };
    for (path, text) in files {
        let step = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(tmp_of(path), text));
        if let Err(e) = step {
            cleanup();
            return Err(format!("写 {} 失败: {e}", path.display()));
        }
    }
    for (i, (path, _)) in files.iter().enumerate() {
        if let Err(e) = std::fs::rename(tmp_of(path), path) {
            cleanup();
            return Err(format!(
                "改名 {} 失败（前 {i} 份已落盘）: {e}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn run(args: &[String]) -> i32 {
    match execute(args) {
        Ok(()) => 0,
        Err(Failure::Usage(e)) => {
            eprintln!("{e}\n{USAGE}");
            2
        }
        Err(Failure::Io(e)) => {
            eprintln!("{e}");
            1
        }
        Err(Failure::Gate(errors)) => {
            for e in &errors {
                eprintln!("[闸门] {e}");
            }
            eprintln!("闸门未通过，未写任何文件");
            1
        }
    }
}

fn execute(args: &[String]) -> Result<(), Failure> {
    let a = parse_args(args).map_err(Failure::Usage)?;
    let t0 = Instant::now();
    let corpus = load_corpus(&a.raw, a.input, &LoadOptions::default()).map_err(Failure::Io)?;
    println!("{}", corpus.stats.describe());
    let built_at = now_iso();
    let out = build_all(&corpus.games, a.input.labels(), &built_at);
    drop(corpus);
    println!("{}", out.summary_line());
    let errors = gate_errors(&out);
    if !errors.is_empty() {
        println!("{}", out.sanity.markdown());
        return Err(Failure::Gate(errors));
    }
    let texts = [
        ("baseline.json", serde_json::to_value(&out.baseline)),
        ("thresholds.json", serde_json::to_value(&out.thresholds)),
    ];
    let mut files = Vec::new();
    for (name, value) in texts {
        let v = value.map_err(|e| Failure::Io(format!("序列化 {name} 失败: {e}")))?;
        files.push((a.out_dir.join(name), to_js_json(&v)));
    }
    write_all_atomic(&files).map_err(Failure::Io)?;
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
    Ok(())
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

    /// 闸门不过（空语料：格子数为 0）时走 `Failure::Gate`（而不是读取失败），且一个文件都不写
    #[test]
    fn should_refuse_to_write_when_gates_fail() {
        let root = std::env::temp_dir().join(format!("bb-build-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("raw")).unwrap();
        std::fs::write(root.join("raw/games.jsonl"), "").unwrap();
        let out = root.join("out");
        let result = execute(&args(&[
            "--raw",
            &root.join("raw").to_string_lossy(),
            "--out-dir",
            &out.to_string_lossy(),
            "--input",
            "ts-compat",
        ]));
        let wrote = out.exists();
        let _ = std::fs::remove_dir_all(&root);
        match result {
            Err(Failure::Gate(errors)) => assert!(
                errors.contains(&"基准格子数为 0".to_string()),
                "闸门消息不对: {errors:?}"
            ),
            other => panic!("应走闸门失败路径，实际 {other:?}"),
        }
        assert!(!wrote, "闸门不过不得写文件（连输出目录都不建）");
    }

    /// 第二份临时文件写不了：第一份的临时文件被清掉，两份都不改名
    #[test]
    fn should_write_nothing_when_a_temp_file_fails() {
        let root = std::env::temp_dir().join(format!("bb-build-tmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("b.json.tmp")).unwrap(); // 目录占位：写该临时文件必失败
        let files = [
            (root.join("a.json"), "A".to_string()),
            (root.join("b.json"), "B".to_string()),
        ];
        let err = write_all_atomic(&files).unwrap_err();
        let leftovers = (
            root.join("a.json").exists(),
            root.join("a.json.tmp").exists(),
            root.join("b.json").exists(),
        );
        let _ = std::fs::remove_dir_all(&root);
        assert!(err.contains("b.json"), "{err}");
        assert_eq!(leftovers, (false, false, false));
    }

    #[test]
    fn should_rename_both_after_writing_both() {
        let root = std::env::temp_dir().join(format!("bb-build-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let files = [
            (root.join("a.json"), "A".to_string()),
            (root.join("b.json"), "B".to_string()),
        ];
        write_all_atomic(&files).unwrap();
        let got = (
            std::fs::read_to_string(root.join("a.json")).unwrap(),
            std::fs::read_to_string(root.join("b.json")).unwrap(),
            root.join("a.json.tmp").exists() || root.join("b.json.tmp").exists(),
        );
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(got, ("A".to_string(), "B".to_string(), false));
    }
}
