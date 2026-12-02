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

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crawl::{parse_args, Crawler, Net, NetError};
use rank_analysis_lib::constant::game::get_sgp_host;
use rank_analysis_lib::lcu::util::token::get_auth;
use regex::Regex;
use serde_json::Value;
use tokio::sync::Notify;

/// 与 `lcu/util/http.rs` 的 `SGP_USER_AGENT` 保持一致（SGP 网关会校验 UA）
const SGP_USER_AGENT: &str = "LeagueOfLegendsClient/15.0.0.0 (rcp-be-lol-match-history)";
/// 请求超时（同 mjs `TIMEOUT_MS`）
const TIMEOUT: Duration = Duration::from_secs(15);
/// 本地 LCU 首个请求常瞬时失败：1.5s 间隔试 6 次
const LCU_TRIES: u32 = 6;
const LCU_RETRY_GAP: Duration = Duration::from_millis(1500);
/// WeGame 安装根目录（Ux 日志兜底用）
const WEGAME_ROOT: &str = "C:/WeGameApps";

/// LCU 凭据；`Debug` 不输出 token
#[derive(Clone)]
struct Creds {
    port: String,
    token: String,
}

impl std::fmt::Debug for Creds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Creds")
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// 凭据候选（来源名, 凭据）：给了环境变量就只用它；否则 app 解析 + Ux 日志
fn creds_candidates() -> Vec<(&'static str, Creds)> {
    if let (Ok(port), Ok(token)) = (std::env::var("LCU_PORT"), std::env::var("LCU_TOKEN")) {
        if !port.is_empty() && !token.is_empty() {
            return vec![("环境变量", Creds { port, token })];
        }
    }
    let mut out = Vec::new();
    if let Ok((token, port)) = get_auth() {
        out.push(("lockfile / 进程参数", Creds { port, token }));
    }
    if let Some(c) = ux_log_creds(Path::new(WEGAME_ROOT)) {
        out.push(("Ux 日志", c));
    }
    out
}

/// 从最新的 `*_LeagueClientUx.log` 里取 `--app-port` / `--remoting-auth-token`（同 `lib.mjs#findCreds`）
fn ux_log_creds(root: &Path) -> Option<Creds> {
    let mut logs: Vec<(SystemTime, PathBuf)> = Vec::new();
    for d in std::fs::read_dir(root).ok()?.filter_map(Result::ok) {
        let Ok(it) = std::fs::read_dir(d.path().join("LeagueClient")) else {
            continue;
        };
        for f in it.filter_map(Result::ok) {
            if f.file_name()
                .to_string_lossy()
                .ends_with("_LeagueClientUx.log")
            {
                let mtime = f
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                logs.push((mtime, f.path()));
            }
        }
    }
    logs.sort_by_key(|b| std::cmp::Reverse(b.0));
    let port_re = Regex::new(r"--app-port=(\d+)").expect("正则合法");
    let token_re = Regex::new(r#"--remoting-auth-token=([^\s"]+)"#).expect("正则合法");
    for (_, path) in logs {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        if let (Some(p), Some(t)) = (port_re.captures(&text), token_re.captures(&text)) {
            return Some(Creds {
                port: p[1].to_string(),
                token: t[1].to_string(),
            });
        }
    }
    None
}

/// 本地 LCU 客户端（自签证书、绕过代理、Basic 鉴权；错误信息不含 URL 与 token）
struct Lcu {
    client: reqwest::Client,
    creds: Creds,
}

impl Lcu {
    fn new(creds: Creds) -> Result<Lcu, String> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .danger_accept_invalid_certs(true)
            .timeout(TIMEOUT)
            .build()
            .map_err(|e| format!("建 LCU 客户端失败：{}", e.without_url()))?;
        Ok(Lcu { client, creds })
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        let url = format!(
            "https://127.0.0.1:{}/{}",
            self.creds.port,
            path.trim_start_matches('/')
        );
        let r = self
            .client
            .get(&url)
            .basic_auth("riot", Some(&self.creds.token))
            .send()
            .await
            .map_err(|e| format!("LCU 请求失败：{}", e.without_url()))?;
        let status = r.status();
        if !status.is_success() {
            return Err(format!("LCU HTTP {}", status.as_u16()));
        }
        r.json::<Value>()
            .await
            .map_err(|e| format!("LCU 响应解析失败：{}", e.without_url()))
    }

    async fn get_retry(&self, path: &str) -> Result<Value, String> {
        let mut last = String::new();
        for i in 0..LCU_TRIES {
            match self.get(path).await {
                Ok(v) => return Ok(v),
                Err(e) => last = e,
            }
            if i + 1 < LCU_TRIES {
                tokio::time::sleep(LCU_RETRY_GAP).await;
            }
        }
        Err(last)
    }

    async fn entitlements_token(&self) -> Result<String, String> {
        let v = self.get_retry("entitlements/v1/token").await?;
        v["accessToken"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "entitlements accessToken 为空（客户端未就绪？）".to_string())
    }
}

/// 逐个凭据候选实测 `current-summoner`，返回第一个连得上的客户端与本人信息
async fn connect_lcu() -> Result<(Lcu, Value), String> {
    let mut tried = Vec::new();
    for (source, creds) in creds_candidates() {
        let lcu = Lcu::new(creds)?;
        match lcu.get_retry("lol-summoner/v1/current-summoner").await {
            Ok(me) => {
                println!("LCU 凭据来源：{source}");
                return Ok((lcu, me));
            }
            Err(e) => tried.push(format!("{source}：{e}")),
        }
    }
    Err(format!(
        "连不上 LCU（{}）；请确认客户端已登录，或设置 LCU_PORT / LCU_TOKEN 环境变量",
        if tried.is_empty() {
            "没有任何凭据候选".to_string()
        } else {
            tried.join("；")
        }
    ))
}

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
                wake.notify_waiters();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_creds_from_ux_log() {
        let root = std::env::temp_dir().join(format!("bc-uxlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("英雄联盟").join("LeagueClient");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("other.log"),
            "--app-port=1 --remoting-auth-token=nope",
        )
        .unwrap();
        std::fs::write(
            dir.join("2026-01-01T00-00-00_1_2_LeagueClientUx.log"),
            "x \"--remoting-auth-token=abcDEF_-123\" y --app-port=54321 z",
        )
        .unwrap();
        let c = ux_log_creds(&root).expect("应读到凭据");
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(c.port, "54321");
        assert_eq!(c.token, "abcDEF_-123");
    }

    #[test]
    fn should_not_reveal_token_in_debug_output() {
        let c = Creds {
            port: "1".into(),
            token: "secret-token".into(),
        };
        let s = format!("{c:?}");
        assert!(!s.contains("secret-token"), "{s}");
        assert!(s.contains("<redacted>"));
    }
}
