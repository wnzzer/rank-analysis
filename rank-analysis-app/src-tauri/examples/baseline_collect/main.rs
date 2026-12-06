//! 国服大盘基准采集（替代 `node scripts/baseline/collect.mjs`），跑在用户自己的账号上，需客户端已登录。
//!
//! 用法（在 src-tauri/ 下）：
//!   cargo run --release --example baseline_collect -- [--raw <dir>] [--target-queues 420,440] [--max-target-games N]
//!                                                       [--max-games N] [--max-details N]
//!
//! - 给了 `--target-queues`：只从目标队列的局扩散 BFS，`--max-games` 默认不封顶，停止条件看 `--max-target-games`
//! - 没给：同 mjs 旧行为（目标 420,440；总量上限默认 2000；所有局都扩散）
//! - 凭据：环境变量 `LCU_PORT` / `LCU_TOKEN` → app 的 lockfile / 进程参数解析 → WeGame `*_LeagueClientUx.log`；逐个实测连通
//! - **token 任何时候都不打印、不落盘**；日志只有计数、请求类别与状态码
//!
//! 退出码：0 达到目标或队列耗尽；1 凭据 / 大区 / 启动失败；2 连续失败等非正常停止（状态已保存，可续采）；130 Ctrl-C

mod crawl;
mod lcu;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crawl::{parse_args, Crawler, Net, NetError};
use lcu::{connect_lcu, Lcu, SGP_USER_AGENT, TIMEOUT};
use rank_analysis_lib::constant::game::get_sgp_host;
use tokio::sync::Notify;

/// 真实网络层
struct RealNet {
    sgp: reqwest::Client,
    host: String,
    token: String,
    lcu: Lcu,
    interrupted: Arc<AtomicBool>,
    wake: Arc<Notify>,
    t0: Instant,
}

impl Net for RealNet {
    async fn sgp_get(&mut self, path: &str) -> Result<String, NetError> {
        let classify = |e: reqwest::Error| {
            if e.is_timeout() {
                NetError::Timeout
            } else {
                NetError::Network
            }
        };
        let r = self
            .sgp
            .get(format!("https://{}/{}", self.host, path))
            .bearer_auth(&self.token)
            .header(reqwest::header::USER_AGENT, SGP_USER_AGENT)
            .send()
            .await
            .map_err(classify)?;
        let status = r.status().as_u16();
        let body = r.text().await.map_err(classify)?;
        if (200..300).contains(&status) {
            Ok(body)
        } else {
            Err(NetError::Status(status))
        }
    }

    async fn refresh_token(&mut self) -> Result<(), String> {
        self.token = self.lcu.entitlements_token().await?;
        Ok(())
    }

    async fn sleep_ms(&mut self, ms: u64) {
        if self.interrupted() {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(ms)) => {}
            _ = self.wake.notified() => {}
        }
    }

    fn now_ms(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::SeqCst)
    }
}

#[tokio::main]
async fn main() {
    std::process::exit(run().await);
}

async fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (params, raw) = match parse_args(&args) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let (lcu, me) = match connect_lcu().await {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let Some(puuid) = me["puuid"].as_str().map(str::to_string) else {
        eprintln!("current-summoner 没有 puuid");
        return 1;
    };
    // 冷 puuid 的首个请求区间会钉死 LCU 缓存大小，必须是 0-49（记忆「LCU 战绩端点冷缓存特性」）
    let mh = match lcu
        .get_retry(&format!(
            "lol-match-history/v1/products/lol/{puuid}/matches?begIndex=0&endIndex=49"
        ))
        .await
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("读本人战绩失败（取大区用）：{e}");
            return 1;
        }
    };
    let platform = mh["platformId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| mh["games"]["games"][0]["platformId"].as_str())
        .unwrap_or_default()
        .to_string();
    let Some(host) = get_sgp_host(&platform) else {
        eprintln!("未知大区 {platform}");
        return 1;
    };
    let token = match lcu.entitlements_token().await {
        Ok(t) => t,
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
    let interrupted = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(Notify::new());
    {
        let (flag, wake) = (interrupted.clone(), wake.clone());
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                flag.store(true, Ordering::SeqCst);
                wake.notify_one();
                eprintln!("收到 Ctrl-C，保存状态后退出");
            }
        });
    }
    let net = RealNet {
        sgp,
        host: host.to_string(),
        token,
        lcu,
        interrupted,
        wake,
        t0: Instant::now(),
    };
    let mut crawler = match Crawler::new(net, params, raw, platform, puuid) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let out = crawler.run().await;
    println!("{}", crawler.summary(&out));
    out.exit_code
}
