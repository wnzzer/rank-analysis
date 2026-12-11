//! 揭盲（替代 TS `scripts/ai-eval/unblind.eval.ts`）：读 `results/blind-key.json` 与盲评页导出的 `blind-result.json`，
//! 胜率 = (新版胜 + 0.5 × 差不多) / 已投对数，≥ 65% 达标；写 `results/blind-summary.md`。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example ai_eval_unblind -- --result <blind-result.json 路径> [--results <dir>]
//!
//! 退出码：0 成功；1 读写失败；2 用法错误

use rank_analysis_lib::ai_review::eval::blind::{unblind_report, BlindKey, Vote};
use rank_analysis_lib::ai_review::eval::corpus::DEFAULT_RESULTS_DIR;
use rank_analysis_lib::ai_review::eval::CliArgs;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}

fn read<T: serde::de::DeserializeOwned>(path: &std::path::Path, what: &str) -> Result<T, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("读{what}失败：{:?}", e.kind()))?;
    serde_json::from_str(&text).map_err(|_| format!("{what}不是合法 JSON 或格式不符"))
}

fn run(args: &[String]) -> i32 {
    let cli = match CliArgs::parse(args, &["result", "results"], &[]) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let Some(result) = cli.get("result") else {
        eprintln!("请传 --result <blind-result.json 路径>");
        return 2;
    };
    let dir = cli.path_or("results", DEFAULT_RESULTS_DIR);
    let key: BlindKey = match read(&dir.join("blind-key.json"), " blind-key.json ") {
        Ok(k) => k,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let votes: Vec<Vote> = match read(std::path::Path::new(result), "投票结果") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let report = unblind_report(&key, &votes);
    if report.unknown > 0 {
        eprintln!(
            "⚠ {} 票的 pairId 不在 blind-key.json 中，已跳过",
            report.unknown
        );
    }
    let text = report.lines.join("\n");
    if let Err(e) = std::fs::write(dir.join("blind-summary.md"), &text) {
        eprintln!("写 blind-summary.md 失败：{e}");
        return 1;
    }
    println!("{text}");
    0
}
