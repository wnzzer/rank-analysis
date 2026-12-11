//! A/B 运行器（替代 TS `scripts/ai-eval/run.eval.ts`）：语料 × {整局, 单人} × 变体（S 带时间线 / S0 不带）× 轮次，
//! 调 Stage 2 模型，结果逐行追加到 `results/<变体><tag>.jsonl`（字段同 TS）。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example ai_eval_run -- [--variants S,S0] [--runs 2] [--limit N] [--tag T] [--model M]
//!       [--fixtures <dir>] [--results <dir>] [--fresh] [--worker-url <url>]
//!
//! - 提示词口径同生产（`AI_REVIEW_FIXES`、入库基准）；模型按生产规则从 `../../data/ai-config.json` 解析，`--model` 覆盖
//! - 设了 `DASHSCOPE_API_KEY` 直连 DashScope（3b-1 `stream_chat`，超时放宽到 120s），否则 worker 中转（同 TS `worker.ts`）
//! - 并发 3；续跑：已有成功行的「局 × 模式 × 变体 × 轮次」跳过，失败行 / 坏行开跑前移除并重跑；`--fresh` 清空重跑
//! - 只打印序号与计数，不打印 gameId、玩家名、密钥
//!
//! 退出码：0 跑完（含部分失败）；1 语料 / 结果文件读写失败；2 用法错误或结果文件混了其他模型

mod runner;
mod worker;

use futures::future::BoxFuture;
use futures::FutureExt;
use rank_analysis_lib::ai_review::eval::CliArgs;
use rank_analysis_lib::command::ai::{stream_chat, ChatOptions, ChatTarget, Provider};

use runner::{
    check_resume_models, config_from_args, run_eval, stats_line, EvalModel, FLAG_KEYS, USAGE,
    VALUE_KEYS,
};

/// 真实模型后端
enum Backend {
    DashScope,
    Worker {
        client: reqwest::Client,
        url: String,
    },
}

impl EvalModel for Backend {
    fn call<'a>(
        &'a self,
        model: &'a str,
        system: &'a str,
        user: &'a str,
    ) -> BoxFuture<'a, Result<String, String>> {
        match self {
            Backend::DashScope => async move {
                // api_key 留空：stream_chat 自己按运行时 DASHSCOPE_API_KEY 解析，本程序不持有密钥
                let target = ChatTarget {
                    provider: Provider::DashScope,
                    model: model.to_string(),
                    api_key: None,
                    base_url: None,
                };
                let opts = ChatOptions {
                    request_timeout: Some(worker::REQUEST_TIMEOUT),
                    ..ChatOptions::default()
                };
                stream_chat(&target, system, user, &opts, &mut |_: &str| {})
                    .await
                    .map_err(|e| e.message().to_string())
            }
            .boxed(),
            Backend::Worker { client, url } => {
                worker::worker_chat(client, url, model, system, user).boxed()
            }
        }
    }
}

fn dashscope_key_set() -> bool {
    std::env::var("DASHSCOPE_API_KEY").is_ok_and(|k| !k.trim().is_empty())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args).await);
}

async fn run(args: &[String]) -> i32 {
    let cli = match CliArgs::parse(args, VALUE_KEYS, FLAG_KEYS) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    let cfg = match config_from_args(&cli) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    if let Err(e) = check_resume_models(&cfg) {
        eprintln!("{e}");
        return 2;
    }
    let backend = if dashscope_key_set() {
        println!("模型后端：DashScope 直连");
        Backend::DashScope
    } else {
        println!("模型后端：worker 中转（未设 DASHSCOPE_API_KEY）");
        Backend::Worker {
            client: worker::worker_client(),
            url: cli
                .get("worker-url")
                .unwrap_or(worker::WORKER_URL)
                .to_string(),
        }
    };
    println!(
        "模型：{}；变体 {}{}；{} 轮；最多 {} 局",
        cfg.model,
        cfg.variants.join(","),
        if cfg.tag.is_empty() {
            String::new()
        } else {
            format!("（tag {}）", cfg.tag)
        },
        cfg.runs,
        cfg.limit
    );
    match run_eval(&cfg, &backend, &|line: String| println!("{line}")).await {
        Ok(s) => {
            println!("{}", stats_line(&s));
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
