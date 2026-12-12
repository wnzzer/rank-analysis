//! 标签分布（替代 TS `scripts/baseline/distribution.eval.ts`；`--freq` 为原 `examples/label_freq`）。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example baseline_dist -- [--raw <dir>] [--data-dir <dir>] [--input app|ts-compat] [--out <json>]
//!       420 语料分有 / 无时间线的标签分布（JSON 形状同 TS `res`），打印并可写到 --out。
//!       ts-compat 的标签为 TS 原判定（`Fixes::NONE`，R₀ 对拍）；app 为生产（`Fixes::ALL`）
//!   cargo run --release --example baseline_dist -- --freq [--games <N，默认 3000>] [--raw <dir>] [--data-dir <dir>]
//!       P3-L1 大盘频率核对：前 N 局有 DETAILS 的 420（ts-compat 输入）与规格频率表比较（每局人数 ±0.02、占比 ±2 个百分点），
//!       并检查旧 → 新标签转移都在规格白名单内
//!
//! 默认 `--data-dir ../src/data/baseline`。退出码：0 正常（--freq 时为与规格一致）；1 读取失败或 --freq 不一致；2 用法错误

use std::path::PathBuf;

use rank_analysis_lib::match_analysis::baseline_build::corpus::{
    load_corpus, InputMode, LoadOptions,
};
use rank_analysis_lib::match_analysis::baseline_build::report::{
    label_distribution, label_freq, DEFAULT_FREQ_GAMES, PER_GAME_TOL, SHARE_TOL,
};
use rank_analysis_lib::match_analysis::baseline_build::{
    to_js_json, write_atomic, DEFAULT_DATA_DIR, DEFAULT_RAW_DIR,
};
use rank_analysis_lib::match_analysis::scoring::baseline::ScoringData;

const USAGE: &str = "用法：baseline_dist [--raw <dir>] [--data-dir <dir>] [--input app|ts-compat] [--out <json>]\n      baseline_dist --freq [--games <N>] [--raw <dir>] [--data-dir <dir>]";

struct Args {
    raw: PathBuf,
    data_dir: PathBuf,
    input: InputMode,
    out: Option<PathBuf>,
    freq: bool,
    games: usize,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        raw: PathBuf::from(DEFAULT_RAW_DIR),
        data_dir: PathBuf::from(DEFAULT_DATA_DIR),
        input: InputMode::App,
        out: None,
        freq: false,
        games: DEFAULT_FREQ_GAMES,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        if flag == "--freq" {
            a.freq = true;
            continue;
        }
        let mut value = || it.next().cloned().ok_or_else(|| format!("{flag} 缺值"));
        match flag.as_str() {
            "--raw" => a.raw = PathBuf::from(value()?),
            "--data-dir" => a.data_dir = PathBuf::from(value()?),
            "--input" => {
                let v = value()?;
                a.input = InputMode::parse(&v).ok_or_else(|| format!("未知 --input {v}"))?;
            }
            "--out" => a.out = Some(PathBuf::from(value()?)),
            "--games" => {
                let v = value()?;
                a.games = v.parse().map_err(|_| format!("--games 不是数字：{v}"))?;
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
    let data = match ScoringData::from_dir(&a.data_dir) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if a.freq {
        return freq(&a, &data);
    }
    let opts = LoadOptions {
        queues: Some(vec![420]),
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
    let text = to_js_json(&label_distribution(&corpus.games, &data, a.input.labels()));
    println!("{text}");
    if let Some(out) = &a.out {
        if let Err(e) = write_atomic(out, &text) {
            eprintln!("写 {} 失败: {e}", out.display());
            return 1;
        }
    }
    0
}

fn freq(a: &Args, data: &ScoringData) -> i32 {
    let opts = LoadOptions {
        queues: Some(vec![420]),
        require_details: true,
        limit: Some(a.games),
        ..LoadOptions::default()
    };
    let corpus = match load_corpus(&a.raw, InputMode::TsCompat, &opts) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    println!("{}", corpus.stats.describe());
    let run = label_freq(&corpus.games, data);
    println!("{}", run.render());
    let bad = run.problems(a.games);
    if bad.is_empty() {
        println!("与规格频率表一致（每局人数 ±{PER_GAME_TOL}，占比 ±{SHARE_TOL} 个百分点），转换全在规格清单内");
        0
    } else {
        for b in &bad {
            eprintln!("[失败] {b}");
        }
        1
    }
}
