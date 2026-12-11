//! 评测语料导入（新增，TS 无对应）：把 `{ game, slim }` 目录（如本人 50 局 `scratchpad/parity-corpus/`）
//! 转成评测语料，不开客户端也能跑评测。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example ai_eval_import -- --src <语料目录> [--out <fixtures 目录>]
//!
//! 只打印聚合数字（局数、队列分布），不打印 gameId / 玩家名。
//! 退出码：0 成功；1 读写失败；2 用法错误

use std::path::PathBuf;

use rank_analysis_lib::ai_review::eval::corpus::{import_corpus, Corpus, DEFAULT_FIXTURES_DIR};
use rank_analysis_lib::ai_review::eval::CliArgs;

const USAGE: &str = "用法：ai_eval_import --src <语料目录> [--out <fixtures 目录>]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}

fn run(args: &[String]) -> i32 {
    let cli = match CliArgs::parse(args, &["src", "out"], &[]) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    let Some(src) = cli.get("src") else {
        eprintln!("{USAGE}");
        return 2;
    };
    let out = Corpus::new(cli.path_or("out", DEFAULT_FIXTURES_DIR));
    match import_corpus(&PathBuf::from(src), &out) {
        Ok(s) => {
            let queues: Vec<String> = s.queues.iter().map(|(q, n)| format!("{q}: {n}")).collect();
            println!(
                "导入 {} 局（队列 {}；带时间线 {}），跳过短局 {}、坏文件 {} → {}",
                s.imported,
                queues.join("，"),
                s.with_timeline,
                s.skipped_short,
                s.skipped_bad,
                out.dir().display()
            );
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
