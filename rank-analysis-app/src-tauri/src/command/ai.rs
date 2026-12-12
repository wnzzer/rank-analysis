//! # AI 分析命令模块
//!
//! 提供流式 AI 分析功能，三个 provider：
//!
//! ## 主要功能
//!
//! - **流式 AI 请求**: 通过 Tauri Channel 实现 SSE 流式输出到前端
//! - **DashScope (阿里云，默认 DeepSeek)**: 直连 OpenAI 兼容端点，密钥在 Rust 层解析（见 resolve_api_key）
//! - **自定义**: 用户在设置里填的 OpenAI 兼容接入点（地址 + 密钥），协议与 DashScope 相同；
//!   阿里云专有参数只在目标主机是阿里云时才带（见 [`is_dashscope_host`]）
//! - **Claude**: 经 Oracle 中转（`relay/claude-relay`）。客户端不内置 Anthropic key，
//!   中转按出口 IP 做区域门控（见 [`check_claude_region`]），并把 Anthropic 流转成与
//!   DashScope 相同的 SSE 行格式，故两者共用同一套流解析
//!
//! ## 使用示例
//!
//! ```ts
//! // 前端调用（参数为 camelCase，与 AiStreamRequest 的 serde rename 对应）
//! const channel = new Channel<AiStreamEvent>()
//! channel.onmessage = (e) => { /* e.event: 'chunk' | 'done' | 'error' */ }
//! await invoke('stream_ai_analysis', {
//!   request: { prompt: '分析这段战绩...', systemPrompt: '你是LOL分析师...' },
//!   onEvent: channel
//! })
//! ```

use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tauri::ipc::Channel;
use tokio::sync::watch;

/// DashScope OpenAI 兼容接入点（到 `/v1` 为止）。内置服务用它；设置页也把它显示给用户看。
/// 与前端 `services/ai/endpoint.ts` 的 `DASHSCOPE_BASE_URL` 保持一致。
pub(crate) const DASHSCOPE_BASE_URL: &str = "https://dashscope.aliyuncs.com/compatible-mode/v1";

/// 接入点地址 → chat 端点。`base` 须已经过 [`validate_base_url`]（末尾无 `/`）。
pub(crate) fn chat_url(base: &str) -> String {
    format!("{}/chat/completions", base)
}

/// 校验并规整用户填的接入点地址。纯函数，便于单测。
///
/// - 必须是 `https://`；主机是本机（`localhost` / `127.0.0.1` / `::1`）时允许 `http://`，
///   给本地模型（Ollama 等）用。其余 `http://` 一律拒绝：密钥和对局数据会明文过网
/// - 去掉首尾空白与末尾 `/`；用户把完整的 `.../chat/completions` 粘进来时自动截掉
///
/// # 返回
/// 规整后的地址（到 `/v1` 为止，末尾无 `/`）
pub(crate) fn validate_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let trimmed = trimmed
        .strip_suffix("/chat/completions")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("未填写接入点地址".to_string());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|_| "接入点地址格式不正确".to_string())?;
    let host = url.host_str().unwrap_or_default();
    if host.is_empty() {
        return Err("接入点地址格式不正确".to_string());
    }
    let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1");
    match url.scheme() {
        "https" => Ok(trimmed.to_string()),
        "http" if local => Ok(trimmed.to_string()),
        "http" => Err("接入点地址必须以 https:// 开头（本机地址除外）".to_string()),
        _ => Err("接入点地址必须以 https:// 开头".to_string()),
    }
}

/// 接入点是否是阿里云 DashScope（含国际站 `dashscope-intl`）。
///
/// 阿里云专有参数（`enable_thinking`）只发给它：别家不认识的参数会直接回 400。
pub(crate) fn is_dashscope_host(base: &str) -> bool {
    reqwest::Url::parse(base)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| h.starts_with("dashscope") && h.ends_with(".aliyuncs.com"))
}

/// Claude 中转默认地址：Oracle 上 Caddy 终结 TLS（443 被 xray 占用故走 8443）。
/// 用域名而非 IP：换服务器只改 DNS，收不到更新的老版本也不受影响。
/// 可被编译期 / 运行时 `CLAUDE_RELAY_URL` 覆盖，方便本地起中转调试。
const DEFAULT_CLAUDE_RELAY_URL: &str = "https://oracle.nuliyangguang.top:8443";

/// 中转地址：运行时环境变量 > 编译期注入 > 默认值（末尾 `/` 去掉）
fn claude_relay_url() -> String {
    std::env::var("CLAUDE_RELAY_URL")
        .ok()
        .or_else(|| option_env!("CLAUDE_RELAY_URL").map(str::to_string))
        .unwrap_or_else(|| DEFAULT_CLAUDE_RELAY_URL.to_string())
        .trim_end_matches('/')
        .to_string()
}

/// 发往 Claude 中转的 User-Agent。中转只放行 `rank-analysis/` 前缀，挡掉浏览器 / 脚本随手扫来的请求
/// （UA 可伪造，只是第一道筛子；真正的鉴权靠 `CLAUDE_RELAY_TOKEN`）
const RELAY_USER_AGENT: &str = concat!("rank-analysis/", env!("CARGO_PKG_VERSION"));

/// 进程内共享的 HTTP 客户端。
///
/// 连接池挂在 `Client` 实例上：每次请求新建 `Client` 等于每次拿一个空池、用完即丢，
/// 永远在重新握手（到美东中转一次 TCP+TLS 握手就是数百毫秒）。共享后空闲连接留在池里
/// 复用，配合 [`prewarm_claude_relay`] 在用户点「AI 分析」前就把连接建好。
/// 超时按请求设（`RequestBuilder::timeout`），不同 provider 不必各建一个客户端。
pub(crate) fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(RELAY_USER_AGENT)
            // 略短于中转端连接空闲超时（server.py 的 Handler.timeout = 120s），
            // 避免复用一条对端刚关掉的连接
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .expect("build reqwest client")
    })
}

/// AI 服务提供方
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    DashScope,
    Claude,
    /// 用户自填的 OpenAI 兼容接入点
    Custom,
}

impl Provider {
    /// 前端传 `"claude"` 走 Claude、`"custom"` 走自定义接入点，其余（含缺省）都走 DashScope，
    /// 老前端不受影响
    pub fn parse(s: Option<&str>) -> Self {
        match s {
            Some("claude") => Provider::Claude,
            Some("custom") => Provider::Custom,
            _ => Provider::DashScope,
        }
    }

    /// 总请求超时。Opus 5.5 思考恒开、输出也更长，60s 会截断长复盘；
    /// 自定义接入点不知道对面是什么模型（可能是本机慢推理），给宽一些
    fn request_timeout(self) -> Duration {
        Duration::from_secs(match self {
            Provider::DashScope => REQUEST_TIMEOUT_SECS,
            Provider::Claude => 180,
            Provider::Custom => 180,
        })
    }

    /// 首字看门狗时长。自定义接入点可能要先加载模型（本机 Ollama 冷启动），给宽一些
    fn first_token_timeout(self) -> Duration {
        Duration::from_secs(match self {
            Provider::Custom => 60,
            _ => FIRST_TOKEN_TIMEOUT_SECS,
        })
    }
}

/// 前端未指定 model 时的兜底：与远程模型配置的编译期默认一致（选型依据见 `ai_config`）。
const DEFAULT_MODEL: &str = crate::ai_config::DEFAULT_MODEL;

/// 按优先级解析 DashScope 密钥：用户覆盖 > 运行时环境变量 > 编译期注入。
/// 空白串视同未配置。纯函数，便于单测。
fn resolve_api_key(
    override_key: Option<&str>,
    runtime_env: Option<&str>,
    baked: Option<&str>,
) -> Result<String, String> {
    for k in [override_key, runtime_env, baked].into_iter().flatten() {
        let trimmed = k.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    Err("未配置 DashScope 密钥（设置 DASHSCOPE_API_KEY 环境变量，或在设置中填入）".to_string())
}

/// 解析最终密钥：用户覆盖 → 运行时环境变量（测试/开发）→ `option_env!` 编译期注入（线上）。
/// 线上由 CI 在构建时设 `DASHSCOPE_API_KEY`，明文密钥不进源码 / git。
pub(crate) fn api_key(override_key: Option<&str>) -> Result<String, String> {
    let runtime = std::env::var("DASHSCOPE_API_KEY").ok();
    resolve_api_key(
        override_key,
        runtime.as_deref(),
        option_env!("DASHSCOPE_API_KEY"),
    )
}

/// 从一行 SSE 文本提取增量 token。接受带或不带 `data: ` 前缀的行；
/// `[DONE]`、坏 JSON、缺 `choices[0].delta.content` 均返回 `None`。
fn extract_delta_content(line: &str) -> Option<String> {
    let data = line.trim();
    let data = data.strip_prefix("data: ").unwrap_or(data).trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(data).ok()?;
    let content = json
        .get("choices")?
        .get(0)?
        .get("delta")?
        .get("content")?
        .as_str()?;
    if content.is_empty() {
        None
    } else {
        Some(content.to_string())
    }
}

/// 从一行 SSE 提取流内错误（Claude 中转在流已开始后出错时发
/// `data: {"error":{"message":"..."}}`）。其余行返回 `None`。纯函数，便于单测。
fn extract_stream_error(line: &str) -> Option<String> {
    let data = line.trim().strip_prefix("data: ")?.trim();
    let json: serde_json::Value = serde_json::from_str(data).ok()?;
    json.get("error")?
        .get("message")?
        .as_str()
        .map(str::to_string)
}

/// 非 2xx 响应体转成给用户看的错误：`{"error":{"message":"..."}}` 形态（中转 / DashScope
/// 都是）取 message，否则原样带上状态码与正文。纯函数，便于单测。
pub(crate) fn format_http_error(status: u16, body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("error")?.get("message")?.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("API error ({}): {}", status, body))
}

/// 总请求超时（含流式全程）。qwen-flash 实测总耗时 ~12s，60s 足够覆盖慢响应，
/// 又不至于像原来的 120s 那样长时间"假死"。
const REQUEST_TIMEOUT_SECS: u64 = 60;

/// 首字看门狗：发起后多久没等到首个响应字节就判这次尝试失败（专治长时间转圈）。
const FIRST_TOKEN_TIMEOUT_SECS: u64 = 20;

/// 首块到达前的最大尝试次数（含首次）。仅在"流尚未开始"时重试，避免重复输出。
const MAX_ATTEMPTS: u32 = 2;

/// 构建 OpenAI 兼容的 chat 请求体（DashScope 与自定义接入点共用）。纯函数，便于单测。
///
/// `response_format` 为 `Some` 时附加 OpenAI 兼容的 `response_format: {"type": ...}`
/// 字段（如 `json_object` 强制 JSON 输出）；`None` 时不带该字段，保持普通文本输出。
///
/// `dashscope` 为 true（目标是阿里云）时带 `enable_thinking: false`：deepseek-v4.1 / qwen3.8
/// 等混合思考模型默认先吐一段 reasoning_content（实测），而 `extract_delta_content` 只转发
/// content，用户会干等推理结束才见首字。非混合模型（如 qwen-flash）DashScope 忽略该字段。
/// 发给别家时不能带：OpenAI 官方等遇到不认识的参数直接 400。
fn build_request_body(
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
    response_format: Option<&str>,
    dashscope: bool,
) -> serde_json::Value {
    let mut body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt }
        ],
        "stream": true
    });
    if dashscope {
        body["enable_thinking"] = json!(false);
    }
    if let Some(fmt) = response_format {
        body["response_format"] = json!({ "type": fmt });
    }
    body
}

/// 构建 Claude 中转请求体（中转接口见 `relay/claude-relay/server.py`）。纯函数，便于单测。
///
/// 中转只收原始 prompt，Anthropic 侧参数（effort / max_tokens / fallbacks）由服务端统一定，
/// 调参不用发客户端版本。`json_mode` 时中转在 system 末尾追加「只输出 JSON」约束。
fn build_claude_relay_body(
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
    json_mode: bool,
) -> serde_json::Value {
    json!({
        "model": model,
        "system": system_prompt,
        "prompt": user_prompt,
        "jsonMode": json_mode
    })
}

/// 接入点是否因为不支持 `response_format` 而拒绝了请求。纯函数，便于单测。
///
/// 不少 OpenAI 兼容服务（部分本地模型、旧网关）不认这个字段。判据是 4xx 且错误正文提到了
/// 字段名——提到就说明问题出在它身上，去掉重发即可；JSON 格式改由提示词约束。
fn rejects_response_format(status: u16, body: &str) -> bool {
    (400..500).contains(&status) && body.contains("response_format")
}

/// HTTP 状态码是否值得重试：仅 429（限流）与 5xx（服务端错误）。纯函数，便于单测。
fn is_retryable_status(status: u16) -> bool {
    status == 429 || (500..=599).contains(&status)
}

/// 首块前重试的退避时长（`attempt` 为 1 基的尝试序号）。纯函数，便于单测。
fn backoff_delay(attempt: u32) -> Duration {
    Duration::from_millis(match attempt {
        1 => 800,
        _ => 2000,
    })
}

/// AI 请求参数
///
/// `rename_all = "camelCase"`：前端 invoke 传 `systemPrompt` / `apiKey`（camelCase），
/// 必须与 Rust snake_case 字段对齐，否则 serde 反序列化失败。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStreamRequest {
    pub prompt: String,
    pub system_prompt: Option<String>,
    /// 模型名（如 `qwen-plus`）；缺省用 `DEFAULT_MODEL`
    pub model: Option<String>,
    /// 用户在设置中填的覆盖密钥；空 / 缺省时用 env / 编译期注入
    pub api_key: Option<String>,
    /// OpenAI 兼容 `response_format.type`（如 `json_object`，强制模型输出合法 JSON）。
    /// 缺省不传该字段（普通文本/markdown 输出）。Claude 下转为中转的 `jsonMode`。
    pub response_format: Option<String>,
    /// `"claude"` 走 Claude 中转；`"custom"` 走 `base_url` 指向的自定义接入点；缺省 / 其他值走 DashScope
    pub provider: Option<String>,
    /// 自定义接入点地址（到 `/v1` 为止）。`provider` 为 `custom` 时必填，其余忽略
    pub base_url: Option<String>,
}

/// 手写 `Debug`：密钥不进日志 / panic 信息
impl std::fmt::Debug for AiStreamRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiStreamRequest")
            .field("prompt", &self.prompt)
            .field("system_prompt", &self.system_prompt)
            .field("model", &self.model)
            .field("api_key", &redacted(&self.api_key))
            .field("response_format", &self.response_format)
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .finish()
    }
}

/// AI 流式响应事件
#[derive(Debug, Clone, Serialize)]
pub struct AiStreamEvent {
    /// 事件类型: "chunk" | "done" | "error"
    pub event: String,
    /// 数据内容（chunk 时为文本，error 时为错误信息）
    pub data: Option<String>,
}

/// `stream_ai_analysis` 缺省 systemPrompt 时的兜底（canonical 提示词在前端 `stream.ts`）
const FALLBACK_SYSTEM_PROMPT: &str =
    "你是一个LOL游戏分析师，擅长分析玩家战绩和给出游戏建议。请用简洁、专业、直接的中文回复。";

/// 一次流式对话发往哪里（TS `stream.ts` 的 `RequestTarget`）。
///
/// - `api_key`: 用户自己的密钥；DashScope 留空走 env / 编译期注入，Claude 留空用中转内置 key，自定义留空不带
/// - `base_url`: 仅自定义接入点使用（到 `/v1` 为止，由 [`stream_chat`] 校验）
#[derive(Clone, PartialEq, Eq)]
pub struct ChatTarget {
    pub provider: Provider,
    pub model: String,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
}

/// 手写 `Debug`：密钥不进日志 / panic 信息
impl std::fmt::Debug for ChatTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatTarget")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("api_key", &redacted(&self.api_key))
            .field("base_url", &self.base_url)
            .finish()
    }
}

/// `Debug` 输出里代替密钥的占位
fn redacted(key: &Option<String>) -> Option<&'static str> {
    key.as_ref().map(|_| "<redacted>")
}

/// 流式对话失败的原因
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiError {
    /// 没成：配置缺失、HTTP 错误、首字超时、流中断。文本即给用户看的错误
    Failed(String),
    /// 请求头含非法字符（密钥 / 设备 ID / 中转 token）：`stream_ai_analysis` 沿用原 `?` 行为让命令 reject
    Rejected(String),
    /// 被 [`cancel_ai_stream`] 取消
    Cancelled,
}

impl AiError {
    /// 给用户看的文本；取消为空串
    pub fn message(&self) -> &str {
        match self {
            AiError::Failed(m) | AiError::Rejected(m) => m,
            AiError::Cancelled => "",
        }
    }
}

/// 取消信号：[`register_stream`] 发出，[`cancel_stream`] 置位
#[derive(Clone, Debug, Default)]
pub struct CancelSignal(Option<watch::Receiver<bool>>);

impl CancelSignal {
    /// 永不取消
    pub fn never() -> Self {
        CancelSignal(None)
    }

    /// 是否已被取消
    pub fn is_cancelled(&self) -> bool {
        self.0.as_ref().is_some_and(|rx| *rx.borrow())
    }

    /// 等到被取消；永不取消（或发送端已注销）时永远挂起
    pub async fn cancelled(&self) {
        if let Some(rx) = &self.0 {
            let mut rx = rx.clone();
            if rx.wait_for(|v| *v).await.is_ok() {
                return;
            }
        }
        std::future::pending::<()>().await
    }
}

/// 流式对话的可选项
#[derive(Clone, Debug, Default)]
pub struct ChatOptions {
    /// OpenAI 兼容 `response_format.type`（如 `json_object`）；Claude 下转为中转的 `jsonMode`
    pub response_format: Option<String>,
    /// 取消信号；缺省永不取消
    pub cancel: CancelSignal,
    /// 覆盖首字看门狗时长；缺省按 provider（20s / 自定义 60s）。主要给测试缩短等待
    pub first_token_timeout: Option<Duration>,
    /// 覆盖总请求超时；缺省按 provider（60s / 180s）。主要给测试缩短等待
    pub request_timeout: Option<Duration>,
}

/// requestId → (代际号, 取消发送端)
type Registry = HashMap<String, (u64, watch::Sender<bool>)>;
static STREAMS: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// 登记守卫：drop 时只注销自己那一代（同 id 被后来者覆盖时不误删）
pub struct StreamRegistration {
    id: String,
    generation: u64,
}

impl Drop for StreamRegistration {
    fn drop(&mut self) {
        let mut map = STREAMS.lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(&self.id)
            .is_some_and(|(g, _)| *g == self.generation)
        {
            map.remove(&self.id);
        }
    }
}

/// 登记一个进行中的请求，返回取消信号与登记守卫（守卫存活期间请求可被取消）
///
/// # 已知边界（有意保留）
/// - 同一 `request_id` 重复登记：新登记覆盖旧发送端，旧信号再也收不到取消（旧守卫 drop 不会误删新登记）
/// - 先 `cancel_stream` 后 `register_stream`：取消落空（返回 false），不会预先标记；
///   调用方须保证先登记再让前端拿到 requestId
pub fn register_stream(request_id: &str) -> (CancelSignal, StreamRegistration) {
    let (tx, rx) = watch::channel(false);
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    STREAMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(request_id.to_string(), (generation, tx));
    (
        CancelSignal(Some(rx)),
        StreamRegistration {
            id: request_id.to_string(),
            generation,
        },
    )
}

/// 取消一个进行中的请求；返回是否找到
pub fn cancel_stream(request_id: &str) -> bool {
    let map = STREAMS.lock().unwrap_or_else(|e| e.into_inner());
    match map.get(request_id) {
        Some((_, tx)) => {
            tx.send_replace(true);
            true
        }
        None => false,
    }
}

/// 取消进行中的 AI 请求（`analyze_match_ai`、`analyze_game_ai` 与 `suggest_tags` 登记）。被取消的请求不推终止事件、不写缓存。
///
/// # 返回
/// 是否找到该请求（已结束或从未登记为 false）
#[tauri::command]
pub async fn cancel_ai_stream(request_id: String) -> bool {
    cancel_stream(&request_id)
}

/// 等 `fut`，期间被取消则返回 [`AiError::Cancelled`]（取消优先）
async fn or_cancel<T>(
    cancel: &CancelSignal,
    fut: impl std::future::Future<Output = T>,
) -> Result<T, AiError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AiError::Cancelled),
        v = fut => Ok(v),
    }
}

/// 一次流式对话：建请求 → 首块前重试 → 首字看门狗 → 逐行解析 SSE，每个增量调一次 `on_chunk`。
///
/// # 返回
/// - `Ok(全文)`：流正常结束（各增量按序拼接）
/// - `Err(Failed)`：配置缺失 / HTTP 错误 / 超时 / 流中断 / 流内错误；文本与改造前 `stream_ai_analysis` 的 error 事件逐字相同
/// - `Err(Rejected)`：请求头非法（改造前在这些地方 `?` 直接 reject 命令）
/// - `Err(Cancelled)`：`opts.cancel` 被置位（每个等待点都检查）
///
/// # 示例
/// ```ignore
/// let text = stream_chat(&target, "sys", "user", &ChatOptions::default(), &mut |c| print!("{c}")).await?;
/// ```
pub async fn stream_chat(
    target: &ChatTarget,
    system_prompt: &str,
    user_prompt: &str,
    opts: &ChatOptions,
    on_chunk: &mut (dyn FnMut(&str) + Send),
) -> Result<String, AiError> {
    stream_chat_with(
        http_client(),
        None,
        target,
        system_prompt,
        user_prompt,
        opts,
        on_chunk,
    )
    .await
}

/// [`stream_chat`] 的可注入版本：`client` 可换成无代理客户端（测试用），
/// `relay` 为 `(中转地址, 设备 ID)`，覆盖 Claude 中转的两项来源（缺省读 `CLAUDE_RELAY_URL` 配置与本机设备 ID）
async fn stream_chat_with(
    client: &reqwest::Client,
    relay: Option<(&str, &str)>,
    target: &ChatTarget,
    system_prompt: &str,
    user_prompt: &str,
    opts: &ChatOptions,
    on_chunk: &mut (dyn FnMut(&str) + Send),
) -> Result<String, AiError> {
    use futures::StreamExt;

    let provider = target.provider;
    let model = target.model.as_str();
    let cancel = &opts.cancel;
    let bad_key = |e: reqwest::header::InvalidHeaderValue| {
        AiError::Rejected(format!("Invalid API key: {}", e))
    };

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    let (url, mut body) = match provider {
        Provider::Custom => {
            let base = validate_base_url(target.base_url.as_deref().unwrap_or_default())
                .map_err(AiError::Failed)?;
            if model.trim().is_empty() {
                return Err(AiError::Failed("未填写模型名".to_string()));
            }
            // 密钥可空：本机模型（Ollama 等）不需要
            if let Some(k) = target
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                headers.insert(
                    AUTHORIZATION,
                    HeaderValue::from_str(&format!("Bearer {}", k)).map_err(bad_key)?,
                );
            }
            let body = build_request_body(
                model,
                system_prompt,
                user_prompt,
                opts.response_format.as_deref(),
                is_dashscope_host(&base),
            );
            (chat_url(&base), body)
        }
        Provider::DashScope => {
            let key = api_key(target.api_key.as_deref()).map_err(AiError::Failed)?;
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {}", key)).map_err(bad_key)?,
            );
            let body = build_request_body(
                model,
                system_prompt,
                user_prompt,
                opts.response_format.as_deref(),
                true,
            );
            (chat_url(DASHSCOPE_BASE_URL), body)
        }
        Provider::Claude => {
            headers.insert(
                "X-Device-ID",
                HeaderValue::from_str(
                    &relay.map_or_else(crate::observability::current_device_id, |(_, id)| {
                        id.to_string()
                    }),
                )
                .map_err(|e| AiError::Rejected(format!("Invalid device ID: {}", e)))?,
            );
            // 用户自带 key 则随请求带给中转（不占内置额度）；留空用中转持有的官方 key
            if let Some(k) = target
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                headers.insert("X-User-Key", HeaderValue::from_str(k).map_err(bad_key)?);
            }
            // 中转鉴权 token 编译期注入（CI 读仓库 Secret）
            if let Some(token) = option_env!("CLAUDE_RELAY_TOKEN") {
                headers.insert(
                    "X-Relay-Token",
                    HeaderValue::from_str(token).map_err(|e| AiError::Rejected(e.to_string()))?,
                );
            }
            let body = build_claude_relay_body(
                model,
                system_prompt,
                user_prompt,
                opts.response_format.is_some(),
            );
            (
                format!(
                    "{}/v1/chat",
                    relay.map_or_else(claude_relay_url, |(b, _)| b
                        .trim_end_matches('/')
                        .to_string())
                ),
                body,
            )
        }
    };

    let request_timeout = opts
        .request_timeout
        .unwrap_or_else(|| provider.request_timeout());
    let first_token_timeout = opts
        .first_token_timeout
        .unwrap_or_else(|| provider.first_token_timeout());

    // 首块到达前可重试：建连失败 / 可重试状态码 / 首字看门狗超时都算"流未开始"。
    // 拿到首个响应字节后不再重试，避免重复输出
    let (mut stream, first_bytes) = {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let request = client
                .post(&url)
                .timeout(request_timeout)
                .headers(headers.clone())
                .json(&body)
                .send();
            let response = match or_cancel(cancel, request).await? {
                Ok(resp) => resp,
                Err(e) => {
                    if attempt < MAX_ATTEMPTS {
                        or_cancel(cancel, tokio::time::sleep(backoff_delay(attempt))).await?;
                        continue;
                    }
                    return Err(AiError::Failed(format!("HTTP request failed: {}", e)));
                }
            };

            if !response.status().is_success() {
                let status = response.status();
                // 中转的 429 是它自己的限流（上游 429 SDK 已重试过），再试只会多扣一次额度
                let relay_limited = provider == Provider::Claude && status.as_u16() == 429;
                if is_retryable_status(status.as_u16()) && !relay_limited && attempt < MAX_ATTEMPTS
                {
                    or_cancel(cancel, tokio::time::sleep(backoff_delay(attempt))).await?;
                    continue;
                }
                let error_text = or_cancel(cancel, response.text())
                    .await?
                    .unwrap_or_else(|_| "Unknown error".to_string());
                // 接入点不认 response_format：去掉重发一次（不占重试次数）。此时流尚未开始
                if body.get("response_format").is_some()
                    && rejects_response_format(status.as_u16(), &error_text)
                {
                    if let Some(obj) = body.as_object_mut() {
                        obj.remove("response_format");
                    }
                    attempt -= 1;
                    continue;
                }
                return Err(AiError::Failed(format_http_error(
                    status.as_u16(),
                    &error_text,
                )));
            }

            // 首字看门狗：等首个响应字节，超时 / 流即报错 / 空流都判这次尝试失败
            let mut s = response.bytes_stream();
            let first = tokio::time::timeout(first_token_timeout, s.next());
            match or_cancel(cancel, first).await? {
                Ok(Some(Ok(bytes))) => break (s, bytes),
                _ => {
                    if attempt < MAX_ATTEMPTS {
                        or_cancel(cancel, tokio::time::sleep(backoff_delay(attempt))).await?;
                        continue;
                    }
                    return Err(AiError::Failed(format!(
                        "首响应超时或为空（{}s 内无数据）",
                        first_token_timeout.as_secs()
                    )));
                }
            }
        }
    };

    // 消费流：先吃掉看门狗已取到的首块，再继续读后续
    let mut full = String::new();
    let mut buffer: Vec<u8> = Vec::new();
    let mut pending = Some(first_bytes);
    loop {
        let bytes = match pending.take() {
            Some(b) => b,
            None => match or_cancel(cancel, stream.next()).await? {
                Some(Ok(b)) => b,
                Some(Err(e)) => return Err(AiError::Failed(format!("Stream error: {}", e))),
                None => break,
            },
        };
        // 按字节缓冲、按行再解码：多字节字符可能被切在两个网络块之间
        buffer.extend_from_slice(&bytes);
        while let Some(line_end) = buffer.iter().position(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(&buffer[..line_end])
                .trim()
                .to_string();
            buffer.drain(..=line_end);
            if let Some(err) = extract_stream_error(&line) {
                return Err(AiError::Failed(err));
            }
            if let Some(content) = extract_delta_content(&line) {
                if cancel.is_cancelled() {
                    return Err(AiError::Cancelled);
                }
                on_chunk(&content);
                full.push_str(&content);
            }
        }
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
    }
    Ok(full)
}

/// `stream_chat` 的结果 → `stream_ai_analysis` 的终止事件与命令返回值（纯函数，便于单测）
fn finish_event(result: Result<String, AiError>) -> (Option<AiStreamEvent>, Result<(), String>) {
    match result {
        Ok(_) => (
            Some(AiStreamEvent {
                event: "done".to_string(),
                data: None,
            }),
            Ok(()),
        ),
        Err(AiError::Failed(msg)) => (
            Some(AiStreamEvent {
                event: "error".to_string(),
                data: Some(msg),
            }),
            Ok(()),
        ),
        Err(AiError::Rejected(msg)) => (None, Err(msg)),
        Err(AiError::Cancelled) => (None, Ok(())),
    }
}

/// 流式 AI 分析命令（选人建议、对局中分析、战绩搜索、标签等仍走它；AI 复盘改走 `analyze_match_ai`）
///
/// # 参数
/// - `request`: AI 请求参数（包含 prompt 和可选的 system_prompt）
/// - `on_event`: Tauri Channel，事件 `chunk` / `done` / `error`
///
/// # 返回值
/// 失败以 `error` 事件告知（命令 Ok）；仅请求头非法时 `Err`（沿用原行为）
#[tauri::command]
pub async fn stream_ai_analysis(
    request: AiStreamRequest,
    on_event: Channel<AiStreamEvent>,
) -> Result<(), String> {
    let target = ChatTarget {
        provider: Provider::parse(request.provider.as_deref()),
        model: request
            .model
            .clone()
            .unwrap_or_else(|| DEFAULT_MODEL.to_string()),
        api_key: request.api_key.clone(),
        base_url: request.base_url.clone(),
    };
    let system_prompt = request
        .system_prompt
        .clone()
        .unwrap_or_else(|| FALLBACK_SYSTEM_PROMPT.to_string());
    let opts = ChatOptions {
        response_format: request.response_format.clone(),
        cancel: CancelSignal::never(),
        ..ChatOptions::default()
    };
    let mut on_chunk = |c: &str| {
        let _ = on_event.send(AiStreamEvent {
            event: "chunk".to_string(),
            data: Some(c.to_string()),
        });
    };
    let result = stream_chat(
        &target,
        &system_prompt,
        &request.prompt,
        &opts,
        &mut on_chunk,
    )
    .await;
    let (event, ret) = finish_event(result);
    if let Some(e) = event {
        let _ = on_event.send(e);
    }
    ret
}

/// Claude 区域检测结果（由中转按本机出口 IP 判定）
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeRegion {
    /// ISO 国家码；中转查不到 / 请求失败时为 `None`
    pub country: Option<String>,
    /// 是否可用 Claude
    pub allowed: bool,
    /// 检测失败原因（中转不可达等）；成功判定时为 `None`
    pub error: Option<String>,
}

/// 区域检测成功结果的缓存时长：出口 IP 很少变，切 VPN 后用户可在设置里手动重测
const REGION_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

static REGION_CACHE: std::sync::Mutex<Option<(std::time::Instant, ClaudeRegion)>> =
    std::sync::Mutex::new(None);

async fn fetch_claude_region() -> ClaudeRegion {
    #[derive(Deserialize)]
    struct Resp {
        country: Option<String>,
        allowed: bool,
    }
    let fail = |e: String| ClaudeRegion {
        country: None,
        allowed: false,
        error: Some(e),
    };
    match http_client()
        .get(format!("{}/v1/region", claude_relay_url()))
        .header("X-Device-ID", crate::observability::current_device_id())
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        Ok(resp) => match resp.json::<Resp>().await {
            Ok(r) => ClaudeRegion {
                country: r.country,
                allowed: r.allowed,
                error: None,
            },
            Err(e) => fail(format!("区域检测响应异常: {}", e)),
        },
        Err(e) => fail(format!("连接 Claude 中转失败: {}", e)),
    }
}

/// 检测当前网络能否使用 Claude（Anthropic 未提供服务的地区不可用）。
///
/// 判定在 Oracle 中转做（按请求出口 IP 查国家），与真正发请求时中转的门控同一口径。
/// 成功结果缓存 [`REGION_CACHE_TTL`]；失败不缓存，下次调用重试。
///
/// # 参数
/// - `force`: true 时跳过缓存重新检测（设置页「重新检测」按钮）
#[tauri::command]
pub async fn check_claude_region(force: Option<bool>) -> ClaudeRegion {
    if !force.unwrap_or(false) {
        if let Some((at, cached)) = REGION_CACHE.lock().unwrap().as_ref() {
            if at.elapsed() < REGION_CACHE_TTL {
                return cached.clone();
            }
        }
    }
    let region = fetch_claude_region().await;
    let mut cache = REGION_CACHE.lock().unwrap();
    *cache = region
        .error
        .is_none()
        .then(|| (std::time::Instant::now(), region.clone()));
    region
}

/// 预热到 Claude 中转的连接：打一下 `/healthz`，把建好的连接留在共享连接池里，
/// 用户随后点「AI 分析」时直接复用、省掉握手。
///
/// 前端在打开含 AI 分析入口的页面时调用（仅用户选了 Claude 时）。失败静默忽略——
/// 预热只是优化，真正请求时会照常建连。
#[tauri::command]
pub async fn prewarm_claude_relay() {
    let _ = http_client()
        .get(format!("{}/healthz", claude_relay_url()))
        .timeout(Duration::from_secs(8))
        .send()
        .await;
}

/// 取远程 AI 模型配置（场景 → 模型名）。
///
/// 永不失败：拉取 / 校验失败时返回最后已知配置或编译期默认值（见 `ai_config` 降级链）。
/// 前端按场景取模型，缺省回落 `default`。
#[tauri::command]
pub async fn get_ai_config() -> crate::ai_config::AiConfig {
    (*crate::ai_config::get_or_fetch().await).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_prefers_override_then_env_then_baked() {
        assert_eq!(
            resolve_api_key(Some("ov"), Some("env"), Some("baked")).unwrap(),
            "ov"
        );
        assert_eq!(
            resolve_api_key(None, Some("env"), Some("baked")).unwrap(),
            "env"
        );
        assert_eq!(resolve_api_key(None, None, Some("baked")).unwrap(), "baked");
    }

    #[test]
    fn resolve_treats_blank_as_unset() {
        // 覆盖为空白时应跳到下一优先级，而不是用空 key
        assert_eq!(
            resolve_api_key(Some("  "), Some("env"), None).unwrap(),
            "env"
        );
        assert_eq!(
            resolve_api_key(Some(""), None, Some("baked")).unwrap(),
            "baked"
        );
    }

    #[test]
    fn resolve_errors_when_all_unset() {
        assert!(resolve_api_key(None, None, None).is_err());
        assert!(resolve_api_key(Some(" "), Some(""), None).is_err());
    }

    #[test]
    fn extract_pulls_delta_content() {
        let line = r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#;
        assert_eq!(extract_delta_content(line), Some("你好".to_string()));
    }

    #[test]
    fn extract_handles_done_and_garbage() {
        assert_eq!(extract_delta_content("data: [DONE]"), None);
        assert_eq!(extract_delta_content("data: {not json"), None);
        assert_eq!(extract_delta_content(""), None);
        // 有结构但无 content 字段（如仅 role 的首包）
        assert_eq!(
            extract_delta_content(r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#),
            None
        );
    }

    #[test]
    fn body_omits_response_format_by_default() {
        let body = build_request_body("qwen-flash", "sys", "user", None, true);
        assert!(body.get("response_format").is_none());
        assert_eq!(body["model"], "qwen-flash");
        assert_eq!(body["stream"], true);
        assert_eq!(body["messages"][0]["content"], "sys");
        assert_eq!(body["messages"][1]["content"], "user");
    }

    #[test]
    fn body_disables_thinking_for_dashscope() {
        // 混合思考模型不关思考会先输出整段推理，首字延迟成倍增加
        let body = build_request_body("deepseek-v4.1-flash-1017", "sys", "user", None, true);
        assert_eq!(body["enable_thinking"], false);
    }

    #[test]
    fn body_omits_dashscope_params_for_other_hosts() {
        // 别家不认识 enable_thinking，带上会直接 400
        let body = build_request_body("gpt-x", "sys", "user", Some("json_object"), false);
        assert!(body.get("enable_thinking").is_none());
        assert_eq!(body["response_format"]["type"], "json_object");
    }

    #[test]
    fn base_url_requires_https_except_localhost() {
        assert_eq!(
            validate_base_url("https://api.example.com/v1").unwrap(),
            "https://api.example.com/v1"
        );
        assert_eq!(
            validate_base_url("http://localhost:11434/v1").unwrap(),
            "http://localhost:11434/v1"
        );
        assert_eq!(
            validate_base_url("http://127.0.0.1:1234/v1").unwrap(),
            "http://127.0.0.1:1234/v1"
        );
        assert!(validate_base_url("http://[::1]:8080/v1").is_ok());
        // 非本机的明文地址：密钥会明文过网
        assert!(validate_base_url("http://api.example.com/v1").is_err());
        assert!(validate_base_url("http://192.168.1.5:8000/v1").is_err());
        // 主机名里带 localhost 字样不算本机
        assert!(validate_base_url("http://localhost.evil.com/v1").is_err());
        assert!(validate_base_url("ftp://example.com").is_err());
        assert!(validate_base_url("not a url").is_err());
        assert!(validate_base_url("   ").is_err());
    }

    #[test]
    fn base_url_is_normalized() {
        // 末尾斜杠、首尾空白、误粘的完整端点都规整掉
        assert_eq!(
            validate_base_url("  https://api.example.com/v1/  ").unwrap(),
            "https://api.example.com/v1"
        );
        assert_eq!(
            validate_base_url("https://api.example.com/v1/chat/completions").unwrap(),
            "https://api.example.com/v1"
        );
        assert_eq!(
            chat_url(&validate_base_url("https://api.example.com/v1/").unwrap()),
            "https://api.example.com/v1/chat/completions"
        );
    }

    #[test]
    fn builtin_base_url_passes_its_own_validation() {
        assert_eq!(
            validate_base_url(DASHSCOPE_BASE_URL).unwrap(),
            DASHSCOPE_BASE_URL
        );
        assert!(is_dashscope_host(DASHSCOPE_BASE_URL));
    }

    #[test]
    fn dashscope_host_detection() {
        assert!(is_dashscope_host(
            "https://dashscope-intl.aliyuncs.com/compatible-mode/v1"
        ));
        assert!(!is_dashscope_host("https://api.openai.com/v1"));
        assert!(!is_dashscope_host("https://api.deepseek.com"));
        // 路径或子域里出现 dashscope 字样不算
        assert!(!is_dashscope_host(
            "https://evil.com/dashscope.aliyuncs.com/v1"
        ));
        assert!(!is_dashscope_host(
            "https://dashscope.aliyuncs.com.evil.com/v1"
        ));
        assert!(!is_dashscope_host("garbage"));
    }

    #[test]
    fn response_format_rejection_is_detected() {
        assert!(rejects_response_format(
            400,
            r#"{"error":{"message":"Unknown parameter: 'response_format'"}}"#
        ));
        assert!(rejects_response_format(
            422,
            "response_format is not supported"
        ));
        // 别的 400、鉴权失败、服务端错误都不该触发去字段重发
        assert!(!rejects_response_format(400, "model not found"));
        assert!(!rejects_response_format(401, "invalid api key"));
        assert!(!rejects_response_format(500, "response_format exploded"));
    }

    #[test]
    fn custom_provider_gets_longer_timeouts() {
        assert!(Provider::Custom.request_timeout() > Provider::DashScope.request_timeout());
        assert!(Provider::Custom.first_token_timeout() > Provider::DashScope.first_token_timeout());
    }

    #[test]
    fn body_includes_response_format_when_requested() {
        let body = build_request_body("qwen-flash", "sys", "user", Some("json_object"), true);
        assert_eq!(body["response_format"]["type"], "json_object");
    }

    #[test]
    fn relay_user_agent_has_app_prefix() {
        // 与 relay/claude-relay/server.py 的 REQUIRED_UA_PREFIX 对应，改一边要同步另一边
        assert!(RELAY_USER_AGENT.starts_with("rank-analysis/"));
    }

    #[test]
    fn provider_parse_defaults_to_dashscope() {
        assert_eq!(Provider::parse(Some("claude")), Provider::Claude);
        assert_eq!(Provider::parse(Some("custom")), Provider::Custom);
        assert_eq!(Provider::parse(Some("dashscope")), Provider::DashScope);
        assert_eq!(Provider::parse(None), Provider::DashScope);
        assert_eq!(Provider::parse(Some("whatever")), Provider::DashScope);
    }

    #[test]
    fn claude_body_carries_prompt_and_json_mode() {
        let body = build_claude_relay_body("claude-opus-5-5", "sys", "user", true);
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["system"], "sys");
        assert_eq!(body["prompt"], "user");
        assert_eq!(body["jsonMode"], true);
    }

    #[test]
    fn stream_error_line_is_extracted() {
        let line = r#"data: {"error": {"message": "Claude API Key 无效"}}"#;
        assert_eq!(
            extract_stream_error(line),
            Some("Claude API Key 无效".to_string())
        );
        // 正常增量 / 结束 / 注释行都不是错误
        assert_eq!(
            extract_stream_error(r#"data: {"choices":[{"delta":{"content":"x"}}]}"#),
            None
        );
        assert_eq!(extract_stream_error("data: [DONE]"), None);
        assert_eq!(extract_stream_error(": started"), None);
    }

    #[test]
    fn http_error_prefers_json_message() {
        assert_eq!(
            format_http_error(
                403,
                r#"{"error": {"message": "当前地区（CN）不在 Claude 服务范围内"}}"#
            ),
            "当前地区（CN）不在 Claude 服务范围内"
        );
        assert_eq!(
            format_http_error(502, "bad gateway"),
            "API error (502): bad gateway"
        );
    }

    #[test]
    fn retryable_only_on_5xx_and_429() {
        // 服务端错误 / 限流 → 可重试
        assert!(is_retryable_status(500));
        assert!(is_retryable_status(502));
        assert!(is_retryable_status(503));
        assert!(is_retryable_status(429));
        // 客户端错误 / 成功 → 不重试（重试也没用）
        assert!(!is_retryable_status(400));
        assert!(!is_retryable_status(401));
        assert!(!is_retryable_status(404));
        assert!(!is_retryable_status(200));
    }

    #[test]
    fn backoff_grows_with_attempt() {
        assert!(backoff_delay(2) > backoff_delay(1));
        assert!(backoff_delay(1) >= std::time::Duration::from_millis(1));
    }

    // ═════ stream_chat / 取消（本机假接入点） ═════

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 读完一个 HTTP 请求（头 + Content-Length 指定的体）
    async fn read_request(sock: &mut tokio::net::TcpStream) -> Vec<u8> {
        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = sock.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                return buf;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + len {
                    return buf;
                }
            }
        }
    }

    /// 本机假接入点：按顺序给每个连接回一段原始 HTTP 响应；`hold` 为 true 时发完不关连接（模拟流未结束）。
    /// 返回可直接当 `base_url` 用的 `http://127.0.0.1:<port>/v1`（本机地址允许 http）
    async fn mock_endpoint(responses: Vec<(String, bool)>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            for (resp, hold) in responses {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                read_request(&mut sock).await;
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.flush().await;
                if hold {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            }
        });
        format!("http://127.0.0.1:{port}/v1")
    }

    fn sse_line(content: &str) -> String {
        format!(
            "data: {}\n\n",
            serde_json::json!({ "choices": [{ "delta": { "content": content } }] })
        )
    }

    const SSE_HEAD: &str =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

    fn sse(chunks: &[&str]) -> String {
        let body: String = chunks.iter().map(|c| sse_line(c)).collect();
        format!("{SSE_HEAD}{body}data: [DONE]\n\n")
    }

    fn custom(base: &str) -> ChatTarget {
        ChatTarget {
            provider: Provider::Custom,
            model: "m".to_string(),
            api_key: None,
            base_url: Some(base.to_string()),
        }
    }

    #[tokio::test]
    async fn stream_chat_should_forward_chunks_and_return_full_text() {
        let base = mock_endpoint(vec![(sse(&["你", "好"]), false)]).await;
        let mut got: Vec<String> = Vec::new();
        let mut on = |c: &str| got.push(c.to_string());
        let r = chat(
            &custom(&base),
            "sys",
            "user",
            &ChatOptions::default(),
            &mut on,
        )
        .await;
        assert_eq!(r, Ok("你好".to_string()));
        assert_eq!(got, vec!["你".to_string(), "好".to_string()]);
    }

    #[tokio::test]
    async fn stream_chat_should_map_http_error_body() {
        let body = r#"{"error":{"message":"bad req"}}"#;
        let resp = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let base = mock_endpoint(vec![(resp, false)]).await;
        let mut on = |_: &str| {};
        let r = chat(&custom(&base), "s", "u", &ChatOptions::default(), &mut on).await;
        assert_eq!(r, Err(AiError::Failed("bad req".to_string())));
    }

    #[tokio::test]
    async fn stream_chat_should_retry_once_on_5xx_before_stream_starts() {
        let busy =
            "HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
        let base = mock_endpoint(vec![(busy.to_string(), false), (sse(&["ok"]), false)]).await;
        let mut on = |_: &str| {};
        let r = chat(&custom(&base), "s", "u", &ChatOptions::default(), &mut on).await;
        assert_eq!(r, Ok("ok".to_string()));
    }

    #[tokio::test]
    async fn stream_chat_should_fail_without_request_when_custom_target_incomplete() {
        let mut on = |_: &str| {};
        let mut t = custom("");
        t.base_url = None;
        let r = chat(&t, "s", "u", &ChatOptions::default(), &mut on).await;
        assert_eq!(r, Err(AiError::Failed("未填写接入点地址".to_string())));
        let mut t = custom("http://127.0.0.1:9/v1");
        t.model = "  ".to_string();
        let r = chat(&t, "s", "u", &ChatOptions::default(), &mut on).await;
        assert_eq!(r, Err(AiError::Failed("未填写模型名".to_string())));
    }

    #[tokio::test]
    async fn stream_chat_should_stop_promptly_when_cancelled_mid_stream() {
        // 只发一块、不关连接：不取消会一直挂着
        let base = mock_endpoint(vec![(format!("{SSE_HEAD}{}", sse_line("半")), true)]).await;
        let (cancel, _reg) = register_stream("t-cancel-mid");
        let opts = ChatOptions {
            response_format: None,
            cancel,
            ..ChatOptions::default()
        };
        let mut got = String::new();
        let mut on = |c: &str| {
            got.push_str(c);
            cancel_stream("t-cancel-mid");
        };
        let r = tokio::time::timeout(
            Duration::from_secs(5),
            chat(&custom(&base), "s", "u", &opts, &mut on),
        )
        .await
        .expect("取消后应在 5 秒内返回");
        assert_eq!(r, Err(AiError::Cancelled));
        assert_eq!(got, "半");
    }

    #[tokio::test]
    async fn cancel_registry_should_signal_and_unregister_on_drop() {
        let (sig, reg) = register_stream("t-reg");
        assert!(!sig.is_cancelled());
        assert!(cancel_stream("t-reg"));
        assert!(sig.is_cancelled());
        tokio::time::timeout(Duration::from_secs(1), sig.cancelled())
            .await
            .expect("已取消的信号应立即就绪");
        drop(reg);
        assert!(!cancel_stream("t-reg"), "守卫 drop 后应注销");
        assert!(!CancelSignal::never().is_cancelled());
    }

    #[test]
    fn re_registering_same_id_should_not_be_removed_by_old_guard() {
        let (_old_sig, old) = register_stream("t-dup");
        let (new_sig, _new) = register_stream("t-dup");
        drop(old);
        assert!(cancel_stream("t-dup"), "旧守卫不应删掉新登记");
        assert!(new_sig.is_cancelled());
    }

    #[test]
    fn finish_event_maps_results_like_the_old_command() {
        let pair = |e: Option<AiStreamEvent>| e.map(|e| (e.event, e.data));
        let (e, r) = finish_event(Ok("x".to_string()));
        assert_eq!(pair(e), Some(("done".to_string(), None)));
        assert_eq!(r, Ok(()));
        let (e, r) = finish_event(Err(AiError::Failed("boom".to_string())));
        assert_eq!(
            pair(e),
            Some(("error".to_string(), Some("boom".to_string())))
        );
        assert_eq!(r, Ok(()));
        let (e, r) = finish_event(Err(AiError::Rejected("Invalid API key: x".to_string())));
        assert!(e.is_none());
        assert_eq!(r, Err("Invalid API key: x".to_string()));
        let (e, r) = finish_event(Err(AiError::Cancelled));
        assert!(e.is_none());
        assert_eq!(r, Ok(()));
        assert_eq!(AiError::Failed("m".into()).message(), "m");
        assert_eq!(AiError::Cancelled.message(), "");
    }

    // ═════ 无代理客户端 + 脚本化假接入点 ═════

    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::Instant;

    /// 测试用客户端：不读 HTTP(S)_PROXY，请求不会离开本机
    fn test_client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    async fn chat(
        target: &ChatTarget,
        system_prompt: &str,
        user_prompt: &str,
        opts: &ChatOptions,
        on_chunk: &mut (dyn FnMut(&str) + Send),
    ) -> Result<String, AiError> {
        stream_chat_with(
            &test_client(),
            None,
            target,
            system_prompt,
            user_prompt,
            opts,
            on_chunk,
        )
        .await
    }

    /// 连接脚本的一步
    enum Act {
        Write(Vec<u8>),
        Sleep(u64),
        /// 挂住连接（模拟流未结束）
        Hold,
    }

    fn w(s: &str) -> Act {
        Act::Write(s.as_bytes().to_vec())
    }

    struct Mock {
        /// `http://127.0.0.1:<port>`（无 `/v1`）
        root: String,
        /// 已接受的连接数
        count: Arc<AtomicUsize>,
        /// 每个连接收到的原始请求
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl Mock {
        fn attempts(&self) -> usize {
            self.count.load(Ordering::SeqCst)
        }
        fn v1(&self) -> String {
            format!("{}/v1", self.root)
        }
    }

    /// 脚本化假接入点：第 i 个连接执行第 i 段脚本（读完请求后），脚本跑完即断开；
    /// 超出脚本数量的连接立即断开（但会计数）
    async fn mock_script(scripts: Vec<Vec<Act>>) -> Mock {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let count = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (c, r) = (count.clone(), requests.clone());
        tokio::spawn(async move {
            let mut scripts = scripts.into_iter();
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                c.fetch_add(1, Ordering::SeqCst);
                let script = scripts.next().unwrap_or_default();
                let r = r.clone();
                tokio::spawn(async move {
                    let _ = sock.set_nodelay(true);
                    let req = read_request(&mut sock).await;
                    r.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&req).to_string());
                    for act in script {
                        match act {
                            Act::Write(b) => {
                                let _ = sock.write_all(&b).await;
                                let _ = sock.flush().await;
                            }
                            Act::Sleep(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
                            Act::Hold => tokio::time::sleep(Duration::from_secs(30)).await,
                        }
                    }
                });
            }
        });
        Mock {
            root: format!("http://127.0.0.1:{port}"),
            count,
            requests,
        }
    }

    fn collect() -> (Arc<Mutex<String>>, impl FnMut(&str) + Send) {
        let got = Arc::new(Mutex::new(String::new()));
        let g = got.clone();
        (got, move |c: &str| g.lock().unwrap().push_str(c))
    }

    #[tokio::test]
    async fn first_token_watchdog_should_fire_with_injected_timeout() {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        let m = mock_script(vec![vec![w(head), Act::Hold], vec![w(head), Act::Hold]]).await;
        let opts = ChatOptions {
            first_token_timeout: Some(Duration::from_secs(1)),
            ..ChatOptions::default()
        };
        let mut on = |_: &str| {};
        let r = chat(&custom(&m.v1()), "s", "u", &opts, &mut on).await;
        assert_eq!(
            r,
            Err(AiError::Failed(
                "首响应超时或为空（1s 内无数据）".to_string()
            ))
        );
        assert_eq!(m.attempts(), 2, "看门狗超时按 MAX_ATTEMPTS 重试一次");
    }

    #[tokio::test]
    async fn total_timeout_should_fire_before_headers() {
        let m = mock_script(vec![vec![Act::Hold], vec![Act::Hold]]).await;
        let opts = ChatOptions {
            request_timeout: Some(Duration::from_millis(300)),
            ..ChatOptions::default()
        };
        let mut on = |_: &str| {};
        let r = chat(&custom(&m.v1()), "s", "u", &opts, &mut on).await;
        match r {
            Err(AiError::Failed(m)) => assert!(m.starts_with("HTTP request failed"), "{m}"),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(m.attempts(), 2);
    }

    #[tokio::test]
    async fn total_timeout_should_fire_mid_stream_without_retry() {
        let first = format!("{SSE_HEAD}{}", sse_line("a"));
        let m = mock_script(vec![vec![w(&first), Act::Hold]]).await;
        let opts = ChatOptions {
            request_timeout: Some(Duration::from_millis(500)),
            ..ChatOptions::default()
        };
        let (got, mut on) = collect();
        let r = chat(&custom(&m.v1()), "s", "u", &opts, &mut on).await;
        match r {
            Err(AiError::Failed(m)) => assert!(m.starts_with("Stream error"), "{m}"),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(*got.lock().unwrap(), "a");
        assert_eq!(m.attempts(), 1);
    }

    #[tokio::test]
    async fn stream_chat_should_not_retry_after_first_byte() {
        // 分块编码只发一个完整块就断连：对端异常中断，响应体读取报错
        let line = sse_line("x");
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{line}\r\n",
            line.len()
        );
        let m = mock_script(vec![vec![w(&resp)], vec![w(&sse(&["dup"]))]]).await;
        let (got, mut on) = collect();
        let r = chat(&custom(&m.v1()), "s", "u", &ChatOptions::default(), &mut on).await;
        match r {
            Err(AiError::Failed(m)) => assert!(m.starts_with("Stream error"), "{m}"),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(*got.lock().unwrap(), "x");
        assert_eq!(m.attempts(), 1, "首字节后不得重试");
    }

    #[tokio::test]
    async fn stream_chat_should_reassemble_lines_and_utf8_split_across_writes() {
        let full = format!(
            "{SSE_HEAD}{}{}data: [DONE]\n\n",
            sse_line("你好"),
            sse_line("!")
        );
        let bytes = full.as_bytes();
        let find = |needle: &str| {
            full.find(needle)
                .unwrap_or_else(|| panic!("missing {needle}"))
        };
        // 切点：行内 JSON 中间；「好」的第 1 个字节之后（字符被劈开）
        let cut1 = find("ces\"");
        let cut2 = find("好") + 1;
        let acts = vec![
            Act::Write(bytes[..cut1].to_vec()),
            Act::Sleep(40),
            Act::Write(bytes[cut1..cut2].to_vec()),
            Act::Sleep(40),
            Act::Write(bytes[cut2..].to_vec()),
        ];
        let m = mock_script(vec![acts]).await;
        let mut got: Vec<String> = Vec::new();
        let mut on = |c: &str| got.push(c.to_string());
        let r = chat(&custom(&m.v1()), "s", "u", &ChatOptions::default(), &mut on).await;
        assert_eq!(r, Ok("你好!".to_string()));
        assert_eq!(got, vec!["你好".to_string(), "!".to_string()]);
    }

    #[tokio::test]
    async fn stream_chat_should_surface_in_stream_error() {
        let body = format!(
            "{SSE_HEAD}{}data: {{\"error\":{{\"message\":\"relay boom\"}}}}\n\n",
            sse_line("a")
        );
        let m = mock_script(vec![vec![w(&body)]]).await;
        let (got, mut on) = collect();
        let r = chat(&custom(&m.v1()), "s", "u", &ChatOptions::default(), &mut on).await;
        assert_eq!(r, Err(AiError::Failed("relay boom".to_string())));
        assert_eq!(*got.lock().unwrap(), "a");
    }

    #[tokio::test]
    async fn relay_429_should_not_be_retried() {
        let body = r#"{"error":{"message":"rate limited"}}"#;
        let resp = format!(
            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let m = mock_script(vec![vec![w(&resp)], vec![w(&sse(&["dup"]))]]).await;
        let target = ChatTarget {
            provider: Provider::Claude,
            model: "m".to_string(),
            api_key: None,
            base_url: None,
        };
        let mut on = |_: &str| {};
        let r = stream_chat_with(
            &test_client(),
            Some((&m.root, "test-device")),
            &target,
            "s",
            "u",
            &ChatOptions::default(),
            &mut on,
        )
        .await;
        assert_eq!(r, Err(AiError::Failed("rate limited".to_string())));
        assert_eq!(m.attempts(), 1, "中转 429 不重试");
        let req = m.requests.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /v1/chat "));
        assert!(
            req.to_lowercase().contains("x-device-id: test-device\r\n"),
            "{req}"
        );
    }

    #[tokio::test]
    async fn response_format_rejection_should_resend_once_without_field() {
        let body = r#"{"error":{"message":"unknown field response_format"}}"#;
        let resp = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let m = mock_script(vec![vec![w(&resp)], vec![w(&sse(&["ok"]))]]).await;
        let opts = ChatOptions {
            response_format: Some("json_object".to_string()),
            ..ChatOptions::default()
        };
        let mut on = |_: &str| {};
        let r = chat(&custom(&m.v1()), "s", "u", &opts, &mut on).await;
        assert_eq!(r, Ok("ok".to_string()));
        assert_eq!(m.attempts(), 2);
        let reqs = m.requests.lock().unwrap();
        assert!(reqs[0].contains("response_format"));
        assert!(!reqs[1].contains("response_format"));
    }

    #[tokio::test]
    async fn cancel_during_backoff_should_return_promptly_and_unregister() {
        let busy =
            "HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
        let m = mock_script(vec![vec![w(busy)], vec![w(&sse(&["late"]))]]).await;
        let (cancel, reg) = register_stream("t-cancel-backoff");
        let opts = ChatOptions {
            cancel,
            ..ChatOptions::default()
        };
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(250)).await;
            cancel_stream("t-cancel-backoff");
        });
        let started = Instant::now();
        let mut on = |_: &str| {};
        let r = chat(&custom(&m.v1()), "s", "u", &opts, &mut on).await;
        assert_eq!(r, Err(AiError::Cancelled));
        assert!(
            started.elapsed() < Duration::from_millis(700),
            "应在退避（800ms）结束前返回"
        );
        assert_eq!(m.attempts(), 1, "取消后不得再发请求");
        drop(reg);
        assert!(!cancel_stream("t-cancel-backoff"), "登记应已注销");
    }

    #[tokio::test]
    async fn cancel_while_waiting_for_next_bytes_should_return_promptly() {
        let first = format!("{SSE_HEAD}{}", sse_line("a"));
        let m = mock_script(vec![vec![w(&first), Act::Hold]]).await;
        let (cancel, reg) = register_stream("t-cancel-wait");
        let opts = ChatOptions {
            cancel,
            ..ChatOptions::default()
        };
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            cancel_stream("t-cancel-wait");
        });
        let started = Instant::now();
        let (got, mut on) = collect();
        let r = chat(&custom(&m.v1()), "s", "u", &opts, &mut on).await;
        assert_eq!(r, Err(AiError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(*got.lock().unwrap(), "a");
        drop(reg);
        assert!(!cancel_stream("t-cancel-wait"), "登记应已注销");
    }

    #[tokio::test]
    async fn cancel_should_stop_remaining_lines_of_the_same_batch() {
        // 三块在同一个网络批次里到达；第一块回调里取消后，后两块不得再回调
        let m = mock_script(vec![vec![w(&sse(&["a", "b", "c"]))]]).await;
        let (cancel, _reg) = register_stream("t-cancel-batch");
        let opts = ChatOptions {
            cancel,
            ..ChatOptions::default()
        };
        let mut got = String::new();
        let mut on = |c: &str| {
            got.push_str(c);
            cancel_stream("t-cancel-batch");
        };
        let r = chat(&custom(&m.v1()), "s", "u", &opts, &mut on).await;
        assert_eq!(r, Err(AiError::Cancelled));
        assert_eq!(got, "a");
    }

    #[test]
    fn debug_output_should_redact_api_key() {
        let t = ChatTarget {
            provider: Provider::Custom,
            model: "m".to_string(),
            api_key: Some("sk-very-secret".to_string()),
            base_url: Some("http://127.0.0.1/v1".to_string()),
        };
        let s = format!("{t:?}");
        assert!(!s.contains("sk-very-secret"), "{s}");
        assert!(s.contains("<redacted>"), "{s}");
        let req = AiStreamRequest {
            prompt: "p".to_string(),
            system_prompt: None,
            model: None,
            api_key: Some("sk-very-secret".to_string()),
            response_format: None,
            provider: None,
            base_url: None,
        };
        let s = format!("{req:?}");
        assert!(!s.contains("sk-very-secret"), "{s}");
        assert!(s.contains("<redacted>"), "{s}");
    }
}
