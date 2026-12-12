//! 评分合理性检查（替代 TS `scripts/baseline/sanity.eval.ts`）：用基准给语料重打分，
//! 每个「队列 × 位置 × 模式」胜方均分须比败方高 0.3 以上（排位 420 / 440、n ≥ 200 的格子不达标即失败，其他只告警）；
//! 分项与胜负负相关只告警。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example baseline_check -- [--raw <dir>] [--data-dir <dir>] [--input app|ts-compat] [--min-version 16.14] [--report <path>]
//!
//! - 默认 `--data-dir ../src/data/baseline`（磁盘上的入库文件，同 TS `DATA_DIR`）、`--input app`
//! - `--min-version`：只统计该版本及以后（TS 环境变量 `BASELINE_MIN_VERSION`），默认报告名随之变为 `sanity-<ver>.md`
//! - 报告默认写 `<raw>/sanity.md`（不入库）并打印
//!
//! 退出码：0 通过；1 有排位格子不达标或读取失败；2 用法错误

use std::path::PathBuf;

use rank_analysis_lib::match_analysis::baseline_build::corpus::{
    load_corpus, InputMode, LoadOptions,
};
use rank_analysis_lib::match_analysis::baseline_build::pipeline::{score_pass, SanityAcc};
use rank_analysis_lib::match_analysis::baseline_build::{
    write_atomic, DEFAULT_DATA_DIR, DEFAULT_RAW_DIR,
};
use rank_analysis_lib::match_analysis::scoring::baseline::ScoringData;

const USAGE: &str = "用法：baseline_check [--raw <dir>] [--data-dir <dir>] [--input app|ts-compat] [--min-version <v>] [--report <path>]";

struct Args {
    raw: PathBuf,
    data_dir: PathBuf,
    input: InputMode,
    min_version: Option<String>,
    report: Option<PathBuf>,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        raw: PathBuf::from(DEFAULT_RAW_DIR),
        data_dir: PathBuf::from(DEFAULT_DATA_DIR),
        input: InputMode::App,
        min_version: None,
        report: None,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{flag} 缺值"));
        match flag.as_str() {
            "--raw" => a.raw = PathBuf::from(value()?),
            "--data-dir" => a.data_dir = PathBuf::from(value()?),
            "--input" => {
                let v = value()?;
                a.input = InputMode::parse(&v).ok_or_else(|| format!("未知 --input {v}"))?;
            }
            "--min-version" => a.min_version = Some(value()?),
            "--report" => a.report = Some(PathBuf::from(value()?)),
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
    let data = match ScoringData::from_dir(&a.data_dir) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let opts = LoadOptions {
        min_version: a.min_version.clone(),
        ..LoadOptions::default()
    };
    let corpus = match load_corpus(&a.raw, a.input, &opts) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    println!("{}", corpus.stats.describe());
    let mut acc = SanityAcc::default();
    score_pass(
        &corpus.games,
        &data.baseline,
        a.input.labels(),
        |c, i, s, tl| acc.add_game(c, i, s, tl),
    );
    let rep = acc.finish();
    let md = rep.markdown();
    let report = a.report.unwrap_or_else(|| {
        a.raw.join(match &a.min_version {
            Some(v) => format!("sanity-{v}.md"),
            None => "sanity.md".to_string(),
        })
    });
    if let Err(e) = write_atomic(&report, &md) {
        eprintln!("写 {} 失败: {e}", report.display());
        return 1;
    }
    println!("{md}");
    if rep.passed() {
        println!("合理性检查通过（口径 {}）", a.input.as_str());
        0
    } else {
        for f in &rep.failures {
            eprintln!("[失败] {f}");
        }
        1
    }
}
