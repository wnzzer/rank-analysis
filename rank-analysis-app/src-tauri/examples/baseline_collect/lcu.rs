//! 本机 LCU 凭据与客户端（从 `baseline_collect/main.rs` 原样抽出；`ai_eval_capture` 用 `#[path]` 共用）。
//! **token 任何时候都不打印、不落盘**；错误信息不含 URL 与 token。

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rank_analysis_lib::lcu::util::token::get_auth;
use regex::Regex;
use serde_json::Value;

/// 与 `lcu/util/http.rs` 的 `SGP_USER_AGENT` 保持一致（SGP 网关会校验 UA）
pub const SGP_USER_AGENT: &str = "LeagueOfLegendsClient/15.0.0.0 (rcp-be-lol-match-history)";
/// 请求超时（同 mjs `TIMEOUT_MS`）
pub const TIMEOUT: Duration = Duration::from_secs(15);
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
pub struct Lcu {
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

    pub async fn get_retry(&self, path: &str) -> Result<Value, String> {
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

    pub async fn entitlements_token(&self) -> Result<String, String> {
        let v = self.get_retry("entitlements/v1/token").await?;
        v["accessToken"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "entitlements accessToken 为空（客户端未就绪？）".to_string())
    }
}

/// 逐个凭据候选实测 `current-summoner`，返回第一个连得上的客户端与本人信息
pub async fn connect_lcu() -> Result<(Lcu, Value), String> {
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
