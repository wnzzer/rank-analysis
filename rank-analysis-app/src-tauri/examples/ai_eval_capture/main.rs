//! 评测语料采集（替代 TS `scripts/ai-eval/capture.mjs`）。需客户端已登录**且在大厅**（gameflow phase 为 None / Lobby）。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example ai_eval_capture -- (--auto | --ids <id,id,...>) [--max N] [--out <fixtures 目录>]
//!
//! - 凭据同 `baseline_collect`：`LCU_PORT` / `LCU_TOKEN` → lockfile / 进程参数 → WeGame Ux 日志；token 不打印、不落盘
//! - `index.json` 是**合并**写入的（保留仍有对局文件的旧项、同 id 以新采集为准），重复 `--auto` 会累积；`ai_eval_import` 才是整体替换
//! - 重采时 DETAILS 失败不覆盖已有的更完整数据
//! - 写 `games/<id>.json`（`{ platformId, game, details }`）、`slim/<id>.json`、`index.json`、`champions.json`、`items.json`
//! - 只打印序号与计数，不打印 gameId / 玩家名
//!
//! 退出码：0 成功；1 连不上客户端 / 读写失败；2 用法错误；3 客户端不在大厅

mod capture;
#[path = "../baseline_collect/lcu.rs"]
mod lcu;

use futures::future::BoxFuture;
use futures::FutureExt;
use serde_json::Value;

use capture::{capture, CaptureError, CaptureNet, CaptureOptions};
use lcu::{connect_lcu, Lcu, SGP_USER_AGENT, TIMEOUT};
use rank_analysis_lib::ai_review::eval::corpus::{Corpus, DEFAULT_FIXTURES_DIR};
use rank_analysis_lib::ai_review::eval::CliArgs;
use rank_analysis_lib::constant::game::get_sgp_host;

const USAGE: &str =
    "用法：ai_eval_capture (--auto | --ids <id,id,...>) [--max N（>=1）] [--out <fixtures 目录>]
注意：index.json 是合并写入的，重复 --auto 会累积（import 才是整体替换）";

/// 真实网络层（错误信息不含 URL / token）
struct RealNet {
    lcu: Lcu,
    sgp: reqwest::Client,
    host: Option<&'static str>,
    token: Option<String>,
}

impl CaptureNet for RealNet {
    fn lcu<'a>(&'a mut self, path: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        async move { self.lcu.get_retry(path).await }.boxed()
    }

    fn connect_sgp<'a>(&'a mut self, platform: &'a str) -> BoxFuture<'a, Result<(), String>> {
        async move {
            let host = get_sgp_host(platform).ok_or_else(|| format!("未知大区 {platform}"))?;
            self.token = Some(self.lcu.entitlements_token().await?);
            self.host = Some(host);
            Ok(())
        }
        .boxed()
    }

    fn sgp<'a>(&'a mut self, path: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        async move {
            let (Some(host), Some(token)) = (self.host, self.token.as_deref()) else {
                return Err("SGP 未连接".to_string());
            };
            let r = self
                .sgp
                .get(format!("https://{host}/{path}"))
                .bearer_auth(token)
                .header(reqwest::header::USER_AGENT, SGP_USER_AGENT)
                .send()
                .await
                .map_err(|e| format!("SGP 请求失败：{}", e.without_url()))?;
            let status = r.status();
            if !status.is_success() {
                return Err(format!("SGP HTTP {}", status.as_u16()));
            }
            r.json::<Value>()
                .await
                .map_err(|e| format!("SGP 响应解析失败：{}", e.without_url()))
        }
        .boxed()
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args).await);
}

async fn run(args: &[String]) -> i32 {
    let cli = match CliArgs::parse(args, &["ids", "max", "out"], &["auto"]) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    let ids: Vec<i64> = match cli.get("ids") {
        None => vec![],
        Some(s) => match s.split(',').map(|x| x.trim().parse::<i64>()).collect() {
            Ok(v) => v,
            Err(_) => {
                eprintln!("--ids 需要逗号分隔的数字\n{USAGE}");
                return 2;
            }
        },
    };
    let max = match cli.get("max").map(|m| m.trim().parse::<usize>()) {
        None => None,
        Some(Ok(n)) if n >= 1 => Some(n),
        Some(_) => {
            eprintln!("--max 需要不小于 1 的整数\n{USAGE}");
            return 2;
        }
    };
    if ids.is_empty() && !cli.flag("auto") {
        eprintln!("{USAGE}");
        return 2;
    }
    let corpus = Corpus::new(cli.path_or("out", DEFAULT_FIXTURES_DIR));
    let (lcu, _me) = match connect_lcu().await {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    // SGP 是有效公网证书：正常校验 TLS；与 Node fetch 一样不走环境代理
    let sgp = match reqwest::Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("建 SGP 客户端失败：{}", e.without_url());
            return 1;
        }
    };
    let mut net = RealNet {
        lcu,
        sgp,
        host: None,
        token: None,
    };
    let opts = CaptureOptions {
        ids,
        auto: cli.flag("auto"),
        max,
    };
    match capture(&mut net, &opts, &corpus, &mut |line: String| {
        println!("{line}")
    })
    .await
    {
        Ok(r) => {
            if r.item_table_failed {
                println!("警告：物品表解析失败，时间线装备信息缺失");
            }
            if !r.quota_left.is_empty() {
                println!("配额剩余（>0 表示该类不足）：{:?}", r.quota_left);
            }
            println!(
                "采集 {} / {} 局（无时间线 {}、无分路 {}、找不到本人 {}、失败 {}）→ {}",
                r.captured,
                r.ids.len(),
                r.no_timeline,
                r.no_positions,
                r.not_found,
                r.failed,
                corpus.dir().display()
            );
            0
        }
        Err(CaptureError::Phase(p)) => {
            eprintln!("客户端当前阶段为 {p}，只在大厅（None / Lobby）时采集；请回到大厅后重试");
            3
        }
        Err(CaptureError::Other(e)) => {
            eprintln!("{e}");
            1
        }
    }
}
