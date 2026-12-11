//! 汇总（替代 TS `scripts/ai-eval/summary.eval.ts`）：`results/*.jsonl` → `results/summary.md`（指标表 + 门槛）。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example ai_eval_summary -- [--results <dir>]
//!
//! `summary.md` 与 TS 逐字节一致；失败行与坏行数只打印（计划决定 6）。退出码：0 成功；1 无结果 / 读写失败；2 用法错误

use rank_analysis_lib::ai_review::eval::corpus::DEFAULT_RESULTS_DIR;
use rank_analysis_lib::ai_review::eval::summary::summarize_dir;
use rank_analysis_lib::ai_review::eval::CliArgs;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}

fn run(args: &[String]) -> i32 {
    let cli = match CliArgs::parse(args, &["results"], &[]) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n用法：ai_eval_summary [--results <dir>]");
            return 2;
        }
    };
    let dir = cli.path_or("results", DEFAULT_RESULTS_DIR);
    let r = match summarize_dir(&dir) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}（{}）", dir.display());
            return 1;
        }
    };
    if let Err(e) = std::fs::write(dir.join("summary.md"), &r.markdown) {
        eprintln!("写 summary.md 失败：{e}");
        return 1;
    }
    println!("{}", r.markdown);
    println!(
        "失败行 {}（ok:false，已计入 stage2FailRate）；坏行 {}（已跳过）",
        r.failed_rows, r.bad_lines
    );
    0
}
