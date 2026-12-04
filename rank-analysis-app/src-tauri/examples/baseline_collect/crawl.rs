//! 采集主循环（`scripts/baseline/collect.mjs` 的 Rust 版）：BFS 翻 SUMMARY 战绩、每页穿插补拉至多 2 个 DETAILS，
//! 局数达标（或队列耗尽）后转入补拉阶段直到 `--max-details`。网络与时钟走 [`Net`]，单测用 mock。
//!
//! 落盘与 `collect.mjs` 一致：`games.jsonl`（每行一局，键序同 mjs）、`details/<gameId>.json.gz`（SGP 原始响应）、
//! `state.json`（mjs 的 state 形状，未知字段原样保留），Node 版中途停下的采集可接着跑。
//!
//! 礼貌约束：全局 2 req/s 严格串行；429 / 5xx / 超时 / 网络错误指数退避 30s → 60s → … → 10min，连续失败 5 次保存状态后停；
//! 401 刷新 entitlements token 后重试（不计失败，累计超过 20 次停）；token 另每 10 分钟刷新。日志只写请求类别与状态码

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use flate2::write::GzEncoder;
use flate2::Compression;
use rank_analysis_lib::match_analysis::baseline_build::{
    iso_utc, now_ms, write_atomic, DEFAULT_RAW_DIR,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const KEEP_QUEUES: [i64; 4] = [420, 440, 450, 2400];
pub const MIN_DURATION: f64 = 300.0;
pub const MAX_QUEUE: usize = 50_000;
pub const RATE_INTERVAL_MS: u64 = 500;
pub const BACKOFF_START_MS: u64 = 30_000;
pub const BACKOFF_MAX_MS: u64 = 600_000;
pub const MAX_CONSEC_FAIL: u32 = 5;
pub const TOKEN_TTL_MS: u64 = 10 * 60_000;
pub const SAVE_EVERY: u64 = 25;
pub const PROGRESS_EVERY: u64 = 50;
pub const MAX_401: u64 = 20;
pub const REACHED: &str = "达到目标";
pub const EXHAUSTED: &str = "队列耗尽";
pub const INTERRUPTED: &str = "收到中断（Ctrl-C）";

/// `collect.mjs` 的 FIELD_MAP：输出名 → SUMMARY participant 上的候选字段（取第一个存在的，null 也算存在），顺序即落盘键序。
/// 国服 SUMMARY 没有 summoner1Id / 2Id，只有 spell1Id / spell2Id，故回退
pub const FIELD_MAP: [(&str, &[&str]); 26] = [
    ("participantId", &["participantId"]),
    ("teamId", &["teamId"]),
    ("puuid", &["puuid"]),
    ("championId", &["championId"]),
    ("win", &["win"]),
    ("kills", &["kills"]),
    ("deaths", &["deaths"]),
    ("assists", &["assists"]),
    (
        "totalDamageDealtToChampions",
        &["totalDamageDealtToChampions"],
    ),
    ("goldEarned", &["goldEarned"]),
    ("totalMinionsKilled", &["totalMinionsKilled"]),
    ("neutralMinionsKilled", &["neutralMinionsKilled"]),
    ("visionScore", &["visionScore"]),
    ("wardsPlaced", &["wardsPlaced"]),
    ("wardsKilled", &["wardsKilled"]),
    ("damageDealtToBuildings", &["damageDealtToBuildings"]),
    ("damageDealtToObjectives", &["damageDealtToObjectives"]),
    ("totalHeal", &["totalHeal"]),
    ("totalDamageTaken", &["totalDamageTaken"]),
    ("timeCCingOthers", &["timeCCingOthers"]),
    ("teamPosition", &["teamPosition"]),
    ("individualPosition", &["individualPosition"]),
    ("summoner1Id", &["summoner1Id", "spell1Id"]),
    ("summoner2Id", &["summoner2Id", "spell2Id"]),
    ("placement", &["placement"]),
    ("playerSubteamId", &["playerSubteamId"]),
];

/// 局级字段（落盘键序同 mjs `rec`；缺失的键与 mjs 一样省略）
const GAME_FIELDS: [&str; 6] = [
    "gameId",
    "platformId",
    "queueId",
    "gameDuration",
    "gameCreation",
    "gameVersion",
];

/// JS 里的 falsy 响应体（mjs `fetchDetails` 的 `if (!d)`）：null / false / 0 / 空串；`{}` 是 truthy
fn is_js_falsy(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Object(_) | Value::Array(_) => false,
    }
}

/// 请求失败的分类（只带状态码，不带路径或响应体）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetError {
    Status(u16),
    Timeout,
    Network,
}

/// 网络与时钟。真实实现在 `main.rs`，单测用 mock（虚拟时钟、脚本化响应）
#[allow(async_fn_in_trait)] // 只在本程序内静态分发
pub trait Net {
    /// GET SGP 路径（不带前导 `/`），2xx 返回响应体文本
    async fn sgp_get(&mut self, path: &str) -> Result<String, NetError>;
    /// 重新取 entitlements token
    async fn refresh_token(&mut self) -> Result<(), String>;
    /// 睡眠（真实实现可被 Ctrl-C 打断）
    async fn sleep_ms(&mut self, ms: u64);
    /// 单调毫秒时钟
    fn now_ms(&self) -> u64;
    /// 是否收到 Ctrl-C
    fn interrupted(&self) -> bool;
}

/// `state.json`（mjs 的 state 形状；未知字段原样保留，方便与 Node 版互相续采）
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub visited: Vec<String>,
    pub queue: Vec<String>,
    pub details_done: Vec<i64>,
    #[serde(rename = "details440Pool")]
    pub details440_pool: Vec<Value>,
    pub kept420: i64,
    pub requests: u64,
    pub n429: u64,
    pub n5xx: u64,
    pub n_timeout: u64,
    pub n401: u64,
    pub n_other: u64,
    pub elapsed_ms: u64,
    pub skipped: Vec<i64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 采集参数
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    /// 总局数上限；`None` 不封顶
    pub max_games: Option<u64>,
    pub max_details: u64,
    /// 目标队列（DETAILS 补拉按此优先级）
    pub target_order: Vec<i64>,
    /// 目标队列局数上限；`None` 不按目标计
    pub max_target_games: Option<u64>,
    /// 只从目标队列的局扩散 BFS（给了 `--target-queues` 时，规格「采集器」）
    pub expand_only_targets: bool,
}

/// 解析参数 → (参数, raw 目录)。
/// 未给 `--target-queues`：mjs 旧行为（目标 420,440，总量上限默认 2000，所有局都扩散）；
/// 给了：总量上限默认不封顶、只从目标队列扩散，`--max-target-games` 默认不限
pub fn parse_args(args: &[String]) -> Result<(Params, PathBuf), String> {
    let mut raw = PathBuf::from(DEFAULT_RAW_DIR);
    let (mut max_games, mut max_details, mut targets, mut max_target) = (None, 300u64, None, None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let v = it.next().ok_or_else(|| format!("{flag} 缺值"))?;
        let num = || {
            v.parse::<u64>()
                .map_err(|_| format!("{flag} 不是数字：{v}"))
        };
        match flag.as_str() {
            "--raw" => raw = PathBuf::from(v),
            "--max-games" => max_games = Some(num()?),
            "--max-details" => max_details = num()?,
            "--max-target-games" => max_target = Some(num()?),
            "--target-queues" => {
                let qs: Vec<i64> = v
                    .split(',')
                    .map(|q| {
                        q.trim()
                            .parse::<i64>()
                            .map_err(|_| format!("--target-queues 含非数字：{q}"))
                    })
                    .collect::<Result<_, _>>()?;
                if qs.is_empty() {
                    return Err("--target-queues 为空".to_string());
                }
                targets = Some(qs);
            }
            other => return Err(format!("未知参数 {other}")),
        }
    }
    let params = match targets {
        Some(target_order) => Params {
            max_games,
            max_details,
            target_order,
            max_target_games: max_target,
            expand_only_targets: true,
        },
        None => Params {
            max_games: Some(max_games.unwrap_or(2000)),
            max_details,
            target_order: vec![420, 440],
            max_target_games: None,
            expand_only_targets: false,
        },
    };
    Ok((params, raw))
}

/// 下一次退避时长：翻倍，封顶 10 分钟
pub fn next_backoff(ms: u64) -> u64 {
    (ms * 2).min(BACKOFF_MAX_MS)
}

pub fn summary_path(puuid: &str) -> String {
    format!("match-history-query/v1/products/lol/player/{puuid}/SUMMARY?startIndex=0&count=20")
}

pub fn details_path(platform_id: &str, game_id: i64) -> String {
    format!("match-history-query/v1/products/lol/{platform_id}_{game_id}/DETAILS")
}

/// `[HH:MM:SS] msg`（UTC，同 mjs `log`）
pub fn log_line(msg: &str) {
    println!("[{}] {msg}", &iso_utc(now_ms())[11..19]);
}

/// 保留的局：KEEP 队列、时长 ≥ 300 秒（mjs `(j.gameDuration ?? 0) < MIN_DURATION` 的反面）
pub fn keep_game(j: &Value) -> bool {
    KEEP_QUEUES.contains(&j["queueId"].as_i64().unwrap_or(-1))
        && j["gameDuration"].as_f64().unwrap_or(0.0) >= MIN_DURATION
}

fn ordered_object(fields: &[(&str, String)]) -> String {
    let body: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{}:{v}", Value::String((*k).to_string())))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn slim_participant(p: &Value) -> String {
    let fields: Vec<(&str, String)> = FIELD_MAP
        .iter()
        .filter_map(|(out, cands)| {
            cands
                .iter()
                .find_map(|c| p.get(*c))
                .map(|v| (*out, v.to_string()))
        })
        .collect();
    ordered_object(&fields)
}

/// 一局 SUMMARY `json` → `games.jsonl` 一行（键序同 mjs `rec`，参与者按 FIELD_MAP 精简）
pub fn summary_record(j: &Value) -> String {
    let mut fields: Vec<(&str, String)> = GAME_FIELDS
        .iter()
        .filter_map(|k| j.get(*k).map(|v| (*k, v.to_string())))
        .collect();
    let parts: Vec<String> = j["participants"]
        .as_array()
        .map(|ps| ps.iter().map(slim_participant).collect())
        .unwrap_or_default();
    fields.push(("participants", format!("[{}]", parts.join(","))));
    ordered_object(&fields)
}

fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    // 整行（含换行）一次 write_all，中断时最多留半行，由续采时截断
    f.write_all(format!("{line}\n").as_bytes())
}

/// gzip 写入（先写 `.tmp` 再改名，中断不留半个 gz）
fn write_gz_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut e = GzEncoder::new(std::fs::File::create(&tmp)?, Compression::default());
    e.write_all(text.as_bytes())?;
    e.finish()?;
    std::fs::rename(&tmp, path)
}

fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir).map_or(0, |it| {
        it.filter_map(Result::ok)
            .map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => dir_size(&e.path()),
                _ => e.metadata().map_or(0, |m| m.len()),
            })
            .sum()
    })
}

/// 已保留的目标队列局（DETAILS 补拉用）
#[derive(Debug, Clone, PartialEq)]
pub struct GameRef {
    pub game_id: i64,
    pub platform_id: String,
    pub queue_id: i64,
}

/// 结束结果
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub reason: String,
    pub exit_code: i32,
}

/// 采集器
pub struct Crawler<N: Net> {
    net: N,
    params: Params,
    raw: PathBuf,
    platform_id: String,
    state: State,
    visited: HashSet<String>,
    queue: VecDeque<String>,
    in_queue: HashSet<String>,
    details_done: HashSet<i64>,
    skipped: HashSet<i64>,
    kept_refs: Vec<GameRef>,
    cursors: HashMap<i64, usize>,
    seen_games: HashSet<i64>,
    per_queue: BTreeMap<i64, u64>,
    games_kept: u64,
    last_req_at: Option<u64>,
    token_at: u64,
    consec_fail: u32,
    backoff: u64,
    last_skipped: bool,
    stop_reason: Option<String>,
    started_at: u64,
    elapsed_base: u64,
}

impl<N: Net> Crawler<N> {
    /// 建采集器：有 `state.json` 就续采（`seed_puuid` 忽略），没有就从种子玩家开始；`games.jsonl` 是 gameId 的权威来源
    pub fn new(
        net: N,
        params: Params,
        raw: PathBuf,
        platform_id: String,
        seed_puuid: String,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(raw.join("details"))
            .map_err(|e| format!("建 details 目录失败：{e}"))?;
        let state_file = raw.join("state.json");
        let state = if state_file.exists() {
            let text = std::fs::read_to_string(&state_file)
                .map_err(|e| format!("读 state.json 失败：{e}"))?;
            let s: State =
                serde_json::from_str(&text).map_err(|e| format!("解析 state.json 失败：{e}"))?;
            log_line(&format!(
                "恢复状态：visited={} queue={}",
                s.visited.len(),
                s.queue.len()
            ));
            s
        } else {
            State {
                queue: vec![seed_puuid],
                ..State::default()
            }
        };
        let now = net.now_ms();
        let mut c = Crawler {
            visited: state.visited.iter().cloned().collect(),
            queue: state.queue.iter().cloned().collect(),
            in_queue: state.queue.iter().cloned().collect(),
            details_done: state.details_done.iter().copied().collect(),
            skipped: state.skipped.iter().copied().collect(),
            elapsed_base: state.elapsed_ms,
            state,
            net,
            params,
            raw,
            platform_id,
            kept_refs: Vec::new(),
            cursors: HashMap::new(),
            seen_games: HashSet::new(),
            per_queue: BTreeMap::new(),
            games_kept: 0,
            last_req_at: None,
            token_at: now,
            consec_fail: 0,
            backoff: BACKOFF_START_MS,
            last_skipped: false,
            stop_reason: None,
            started_at: now,
        };
        c.load_games()?;
        Ok(c)
    }

    fn games_file(&self) -> PathBuf {
        self.raw.join("games.jsonl")
    }

    fn details_file(&self, game_id: i64) -> PathBuf {
        self.raw.join("details").join(format!("{game_id}.json.gz"))
    }

    /// 读已有 games.jsonl：已见 gameId、按队列计数、目标队列局入补拉列表；末行没换行（写了一半）时先补一个换行
    fn load_games(&mut self) -> Result<(), String> {
        let file = self.games_file();
        if !file.exists() {
            return Ok(());
        }
        let bytes = std::fs::read(&file).map_err(|e| format!("读 games.jsonl 失败：{e}"))?;
        // 末行没换行：能解析出 gameId 的是完整的一局（只缺换行），补 \n 保留；解析不了的是写到一半，截回最后一个 \n
        let keep = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let tail = String::from_utf8_lossy(&bytes[keep..]).into_owned();
        let tail_complete = serde_json::from_str::<Value>(tail.trim())
            .is_ok_and(|v| v.get("gameId").and_then(Value::as_i64).is_some());
        if !tail.trim().is_empty() {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .open(&file)
                .map_err(|e| format!("修复 games.jsonl 末行失败：{e}"))?;
            if tail_complete {
                f.seek(SeekFrom::End(0))
                    .and_then(|_| f.write_all(b"\n"))
                    .map_err(|e| format!("补 games.jsonl 换行失败：{e}"))?;
                log_line("games.jsonl 末行缺换行，已补上");
            } else {
                f.set_len(keep as u64)
                    .map_err(|e| format!("截断 games.jsonl 半行失败：{e}"))?;
                log_line("games.jsonl 末行不完整，已截断");
            }
        }
        let text_end = if tail_complete { bytes.len() } else { keep };
        let text = String::from_utf8_lossy(&bytes[..text_end]).into_owned();
        let mut bad = 0usize;
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(g) = serde_json::from_str::<Value>(line) else {
                bad += 1;
                continue;
            };
            let Some(id) = g.get("gameId").and_then(Value::as_i64) else {
                bad += 1;
                continue;
            };
            let q = g.get("queueId").and_then(Value::as_i64).unwrap_or(0);
            self.seen_games.insert(id);
            self.tally(q);
            if self.params.target_order.contains(&q) {
                let platform_id = g
                    .get("platformId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.kept_refs.push(GameRef {
                    game_id: id,
                    platform_id,
                    queue_id: q,
                });
            }
        }
        if bad > 0 {
            log_line(&format!("games.jsonl 有 {bad} 行无法解析，已跳过"));
        }
        Ok(())
    }

    fn tally(&mut self, queue_id: i64) {
        self.games_kept += 1;
        *self.per_queue.entry(queue_id).or_insert(0) += 1;
    }

    fn target_count(&self) -> u64 {
        self.params
            .target_order
            .iter()
            .map(|q| self.per_queue.get(q).copied().unwrap_or(0))
            .sum()
    }

    /// 爬取阶段是否已满足局数目标
    fn games_reached(&self) -> bool {
        self.params.max_games.is_some_and(|m| self.games_kept >= m)
            || self
                .params
                .max_target_games
                .is_some_and(|m| self.target_count() >= m)
    }

    fn done(&self) -> bool {
        self.games_reached() && self.details_done.len() as u64 >= self.params.max_details
    }

    fn elapsed_ms(&self) -> u64 {
        self.elapsed_base + self.net.now_ms().saturating_sub(self.started_at)
    }

    async fn refresh_token(&mut self) -> Result<(), String> {
        self.net.refresh_token().await?;
        self.token_at = self.net.now_ms();
        Ok(())
    }

    /// 带限速 / 退避的 SGP 请求。返回响应体；4xx（除 401 / 403 / 408 / 429）返回 `None` 并置 `last_skipped`；
    /// 连续失败满 5 次、401 过多、刷新 token 失败或收到中断时置 `stop_reason` 并返回 `None`
    async fn request(&mut self, path: &str, kind: &'static str) -> Option<String> {
        loop {
            if self.stop_reason.is_some() {
                return None;
            }
            if self.net.interrupted() {
                self.stop_reason = Some(INTERRUPTED.to_string());
                return None;
            }
            self.last_skipped = false;
            if self.net.now_ms().saturating_sub(self.token_at) > TOKEN_TTL_MS {
                if let Err(e) = self.refresh_token().await {
                    self.stop_reason = Some(format!("刷新 entitlements token 失败：{e}"));
                    return None;
                }
            }
            if let Some(last) = self.last_req_at {
                let (next, now) = (last + RATE_INTERVAL_MS, self.net.now_ms());
                if next > now {
                    self.net.sleep_ms(next - now).await;
                }
            }
            self.last_req_at = Some(self.net.now_ms());
            self.state.requests += 1;
            if self.state.requests.is_multiple_of(SAVE_EVERY) {
                self.save_state();
            }
            if self.state.requests.is_multiple_of(PROGRESS_EVERY) {
                self.progress();
            }
            // 响应体不是合法 JSON 按网络错误处理（同 mjs JSON.parse 抛错）；合法的任何内容都算成功（falsy 由调用方判断）
            let res = self.net.sgp_get(path).await.and_then(|b| {
                serde_json::from_str::<serde::de::IgnoredAny>(&b)
                    .map(|_| b)
                    .map_err(|_| NetError::Network)
            });
            let err = match res {
                Ok(body) => {
                    self.consec_fail = 0;
                    self.backoff = BACKOFF_START_MS;
                    return Some(body);
                }
                Err(e) => e,
            };
            match err {
                NetError::Status(401) => {
                    self.state.n401 += 1;
                    log_line("HTTP 401，刷新 entitlements token 后重试");
                    if self.state.n401 > MAX_401 {
                        self.stop_reason = Some("401 反复出现，停止".to_string());
                        return None;
                    }
                    if let Err(e) = self.refresh_token().await {
                        self.stop_reason = Some(format!("刷新 entitlements token 失败：{e}"));
                        return None;
                    }
                    continue;
                }
                NetError::Status(s) if (400..500).contains(&s) && ![403, 408, 429].contains(&s) => {
                    self.state.n_other += 1;
                    self.last_skipped = true;
                    log_line(&format!("HTTP {s}，跳过该 {kind}"));
                    return None;
                }
                _ => {}
            }
            let what = match err {
                NetError::Status(429) => {
                    self.state.n429 += 1;
                    "HTTP 429".to_string()
                }
                NetError::Status(s) if s >= 500 => {
                    self.state.n5xx += 1;
                    format!("HTTP {s}")
                }
                NetError::Status(s) => {
                    // 其他状态（如 403）保守按失败处理
                    self.state.n_other += 1;
                    format!("HTTP {s}")
                }
                NetError::Timeout => {
                    self.state.n_timeout += 1;
                    "超时".to_string()
                }
                NetError::Network => {
                    self.state.n_timeout += 1;
                    "网络错误".to_string()
                }
            };
            self.consec_fail += 1;
            if self.consec_fail >= MAX_CONSEC_FAIL {
                let r = format!(
                    "连续失败 {} 次（最后一次：{what}），优雅停止",
                    self.consec_fail
                );
                log_line(&r);
                self.stop_reason = Some(r);
                return None;
            }
            log_line(&format!(
                "{kind} {what}，第 {}/{MAX_CONSEC_FAIL} 次连续失败，退避 {}s",
                self.consec_fail,
                self.backoff / 1000
            ));
            self.save_state();
            self.net.sleep_ms(self.backoff).await;
            self.backoff = next_backoff(self.backoff);
        }
    }

    async fn fetch_details(&mut self, g: &GameRef) {
        if self.details_done.contains(&g.game_id) || self.skipped.contains(&g.game_id) {
            return;
        }
        let file = self.details_file(g.game_id);
        if file.exists() {
            self.details_done.insert(g.game_id);
            return;
        }
        match self
            .request(&details_path(&g.platform_id, g.game_id), "DETAILS")
            .await
        {
            Some(body) => {
                // 同 mjs `if (!d) return`：falsy 体不落盘、不算完成、不算跳过、不算失败
                if serde_json::from_str::<Value>(&body).is_ok_and(|v| is_js_falsy(&v)) {
                    return;
                }
                match write_gz_atomic(&file, &body) {
                    Ok(()) => {
                        self.details_done.insert(g.game_id);
                    }
                    Err(e) => self.stop_reason = Some(format!("写 DETAILS 失败：{e}")),
                }
            }
            None => {
                if self.last_skipped {
                    self.skipped.insert(g.game_id);
                }
            }
        }
    }

    /// 下一个待拉 DETAILS 的目标队列局（先 `target_order` 靠前的队列）
    fn next_pending(&mut self) -> Option<GameRef> {
        for q in self.params.target_order.clone() {
            let cur = self.cursors.entry(q).or_insert(0);
            while *cur < self.kept_refs.len() {
                let g = &self.kept_refs[*cur];
                *cur += 1;
                if g.queue_id == q
                    && !self.details_done.contains(&g.game_id)
                    && !self.skipped.contains(&g.game_id)
                {
                    return Some(g.clone());
                }
            }
        }
        None
    }

    /// 补拉至多 `n` 个 DETAILS（`None` 为不限）
    async fn interleave_details(&mut self, n: Option<usize>) {
        let mut i = 0usize;
        while n.is_none_or(|n| i < n)
            && (self.details_done.len() as u64) < self.params.max_details
            && self.stop_reason.is_none()
        {
            let Some(g) = self.next_pending() else { return };
            self.fetch_details(&g).await;
            i += 1;
        }
    }

    /// 处理一页 SUMMARY：保留的局落盘、计数、（按规则）扩散新玩家、目标队列局入补拉列表
    fn absorb_page(&mut self, body: Option<String>) {
        let games = body
            .and_then(|b| serde_json::from_str::<Value>(&b).ok())
            .and_then(|v| v.get("games").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        for g in &games {
            let Some(j) = g.get("json") else { continue };
            if !keep_game(j) {
                continue;
            }
            let Some(game_id) = j.get("gameId").and_then(Value::as_i64) else {
                continue;
            };
            let has_players = j["participants"].as_array().is_some_and(|a| !a.is_empty());
            if self.seen_games.contains(&game_id) || !has_players {
                continue;
            }
            if self.games_reached() {
                break;
            }
            if let Err(e) = append_line(&self.games_file(), &summary_record(j)) {
                self.stop_reason = Some(format!("写 games.jsonl 失败：{e}"));
                return;
            }
            self.seen_games.insert(game_id);
            let queue_id = j["queueId"].as_i64().unwrap_or(0);
            self.tally(queue_id);
            let is_target = self.params.target_order.contains(&queue_id);
            if is_target || !self.params.expand_only_targets {
                for p in j["participants"].as_array().into_iter().flatten() {
                    let Some(id) = p.get("puuid").and_then(Value::as_str) else {
                        continue;
                    };
                    if !id.is_empty()
                        && !self.visited.contains(id)
                        && !self.in_queue.contains(id)
                        && self.queue.len() < MAX_QUEUE
                    {
                        self.queue.push_back(id.to_string());
                        self.in_queue.insert(id.to_string());
                    }
                }
            }
            if is_target {
                let platform_id = j["platformId"].as_str().unwrap_or_default().to_string();
                self.kept_refs.push(GameRef {
                    game_id,
                    platform_id,
                    queue_id,
                });
            }
        }
    }

    /// 跑到达标、队列耗尽或停止
    pub async fn run(&mut self) -> Outcome {
        log_line(&format!(
            "开始：platform={} maxGames={:?} maxDetails={} targetQueues={:?} maxTargetGames={:?} 只从目标队列扩散={}",
            self.platform_id,
            self.params.max_games,
            self.params.max_details,
            self.params.target_order,
            self.params.max_target_games,
            self.params.expand_only_targets
        ));
        while !self.games_reached() && self.stop_reason.is_none() {
            let Some(puuid) = self.queue.pop_front() else {
                break;
            };
            if self.visited.contains(&puuid) {
                continue;
            }
            self.visited.insert(puuid.clone());
            let body = self.request(&summary_path(&puuid), "SUMMARY").await;
            if self.stop_reason.is_some() {
                // 这个玩家没访问成功：放回队首，下次续跑
                self.visited.remove(&puuid);
                self.queue.push_front(puuid);
                break;
            }
            self.absorb_page(body);
            if self.stop_reason.is_none() {
                self.interleave_details(Some(2)).await;
            }
        }
        if self.stop_reason.is_none() && (self.details_done.len() as u64) < self.params.max_details
        {
            log_line(&format!(
                "转入补拉 DETAILS：games={} details={}/{} skipped={}",
                self.games_kept,
                self.details_done.len(),
                self.params.max_details,
                self.skipped.len()
            ));
            self.interleave_details(None).await;
        }
        let reason = self
            .stop_reason
            .clone()
            .unwrap_or_else(|| if self.done() { REACHED } else { EXHAUSTED }.to_string());
        self.save_state();
        self.progress();
        let exit_code = match reason.as_str() {
            REACHED | EXHAUSTED => 0,
            INTERRUPTED => 130,
            _ => 2,
        };
        Outcome { reason, exit_code }
    }

    fn save_state(&mut self) {
        self.state.visited = self.visited.iter().cloned().collect();
        self.state.queue = self.queue.iter().cloned().collect();
        self.state.details_done = self.details_done.iter().copied().collect();
        self.state.skipped = self.skipped.iter().copied().collect();
        self.state.elapsed_ms = self.elapsed_ms();
        let text = serde_json::to_string(&self.state).expect("State 可序列化");
        if let Err(e) = write_atomic(&self.raw.join("state.json"), &text) {
            log_line(&format!("保存 state.json 失败：{e}"));
        }
    }

    fn progress(&self) {
        log_line(&format!(
            "req={} games={} target={} {} details={} queue={} visited={} 429={} 5xx={} timeout={} elapsed={}s",
            self.state.requests,
            self.games_kept,
            self.target_count(),
            serde_json::to_string(&self.per_queue).unwrap_or_default(),
            self.details_done.len(),
            self.queue.len(),
            self.visited.len(),
            self.state.n429,
            self.state.n5xx,
            self.state.n_timeout,
            self.elapsed_ms() / 1000
        ));
    }

    /// 结束汇总（只有计数）
    pub fn summary(&self, out: &Outcome) -> String {
        let s = &self.state;
        [
            "===== 结束汇总 =====".to_string(),
            format!("停止原因: {}", out.reason),
            format!(
                "对局总数: {} 按队列: {}",
                self.games_kept,
                serde_json::to_string(&self.per_queue).unwrap_or_default()
            ),
            format!(
                "DETAILS: {} 跳过: {}",
                self.details_done.len(),
                self.skipped.len()
            ),
            format!(
                "请求数: {}（429={} 5xx={} 超时/网络={} 401={} 其它4xx={}）",
                s.requests, s.n429, s.n5xx, s.n_timeout, s.n401, s.n_other
            ),
            format!(
                "限流观察: {}",
                if s.n429 + s.n5xx + s.n_timeout > 0 {
                    "有"
                } else {
                    "无"
                }
            ),
            format!(
                "已访问玩家: {}，队列剩余: {}",
                self.visited.len(),
                self.queue.len()
            ),
            format!(
                "耗时: {}s，raw/ 大小: {:.2} MiB",
                self.elapsed_ms() / 1000,
                dir_size(&self.raw) as f64 / 1_048_576.0
            ),
        ]
        .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Read;

    struct MockNet {
        now: u64,
        scripted: HashMap<String, VecDeque<Result<String, NetError>>>,
        default: Result<String, NetError>,
        requests: Vec<(u64, String)>,
        sleeps: Vec<u64>,
        refreshes: u32,
        interrupted: bool,
    }

    impl MockNet {
        fn new(default: Result<String, NetError>) -> Self {
            MockNet {
                now: 1_000_000,
                scripted: HashMap::new(),
                default,
                requests: Vec::new(),
                sleeps: Vec::new(),
                refreshes: 0,
                interrupted: false,
            }
        }

        fn script(mut self, path: &str, rs: Vec<Result<String, NetError>>) -> Self {
            self.scripted.insert(path.to_string(), rs.into());
            self
        }
    }

    impl Net for MockNet {
        async fn sgp_get(&mut self, path: &str) -> Result<String, NetError> {
            self.requests.push((self.now, path.to_string()));
            self.now += 10;
            match self.scripted.get_mut(path).and_then(VecDeque::pop_front) {
                Some(r) => r,
                None => self.default.clone(),
            }
        }
        async fn refresh_token(&mut self) -> Result<(), String> {
            self.refreshes += 1;
            Ok(())
        }
        async fn sleep_ms(&mut self, ms: u64) {
            self.sleeps.push(ms);
            self.now += ms;
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn interrupted(&self) -> bool {
            self.interrupted
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("baseline-collect-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn participant(pid: i64, puuid: &str) -> Value {
        json!({
            "participantId": pid, "teamId": if pid <= 5 { 100 } else { 200 }, "puuid": puuid,
            "championId": pid, "win": pid <= 5, "kills": 1, "deaths": 1, "assists": 1,
            "spell1Id": 4, "spell2Id": 14, "teamPosition": "TOP",
        })
    }

    fn game(id: i64, queue: i64, duration: i64, puuids: &[String]) -> Value {
        let ps: Vec<Value> = puuids
            .iter()
            .enumerate()
            .map(|(i, p)| participant(i as i64 + 1, p))
            .collect();
        json!({ "json": {
            "gameId": id, "platformId": "TJ100", "queueId": queue, "gameDuration": duration,
            "gameVersion": "16.22.1", "participants": ps,
        } })
    }

    fn ids(prefix: &str) -> Vec<String> {
        (1..=10).map(|i| format!("{prefix}{i}")).collect()
    }

    fn page(games: Vec<Value>) -> Result<String, NetError> {
        Ok(json!({ "games": games }).to_string())
    }

    fn params(max_details: u64, targets: &[i64], max_target: Option<u64>) -> Params {
        Params {
            max_games: None,
            max_details,
            target_order: targets.to_vec(),
            max_target_games: max_target,
            expand_only_targets: true,
        }
    }

    fn crawler(net: MockNet, p: Params, dir: &Path) -> Crawler<MockNet> {
        Crawler::new(net, p, dir.to_path_buf(), "TJ100".into(), "s0".into()).unwrap()
    }

    fn game_ids(dir: &Path) -> Vec<i64> {
        std::fs::read_to_string(dir.join("games.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|g| g["gameId"].as_i64())
            .collect()
    }

    fn read_state(dir: &Path) -> State {
        serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn should_store_kept_games_dedupe_and_expand_only_from_target_queues() {
        let dir = tmp("bfs");
        let (a, b) = (ids("a"), ids("b"));
        let net = MockNet::new(page(vec![]))
            .script(
                &summary_path("s0"),
                vec![page(vec![
                    game(101, 420, 1200, &a),
                    game(101, 420, 1200, &a),
                    game(102, 2400, 1200, &b),
                    game(103, 420, 200, &a),
                ])],
            )
            .script(
                &details_path("TJ100", 101),
                vec![Ok(r#"{"json":{"gameId":101}}"#.into())],
            );
        let mut c = crawler(net, params(1, &[420], Some(2)), &dir);
        let out = c.run().await;
        assert_eq!(
            out,
            Outcome {
                reason: EXHAUSTED.into(),
                exit_code: 0
            }
        );
        assert_eq!(game_ids(&dir), vec![101, 102]);
        let asked: Vec<&str> = c.net.requests.iter().map(|(_, p)| p.as_str()).collect();
        for p in &a {
            assert!(
                asked.contains(&summary_path(p).as_str()),
                "目标队列局的玩家应被扩散"
            );
        }
        assert!(
            asked.iter().all(|p| !p.contains("/player/b")),
            "2400 局的玩家不应扩散"
        );
        assert_eq!(asked.iter().filter(|p| p.ends_with("/DETAILS")).count(), 1);
        let mut gz = String::new();
        flate2::read::GzDecoder::new(std::fs::File::open(dir.join("details/101.json.gz")).unwrap())
            .read_to_string(&mut gz)
            .unwrap();
        assert_eq!(gz, r#"{"json":{"gameId":101}}"#);
        let times: Vec<u64> = c.net.requests.iter().map(|(t, _)| *t).collect();
        assert!(
            times.windows(2).all(|w| w[1] - w[0] >= RATE_INTERVAL_MS),
            "请求间隔不足 500ms"
        );
        assert_eq!(read_state(&dir).visited.len(), 11);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_back_off_30s_doubling_and_stop_after_five_consecutive_failures() {
        let dir = tmp("backoff");
        let mut c = crawler(
            MockNet::new(Err(NetError::Status(429))),
            params(0, &[420], None),
            &dir,
        );
        let out = c.run().await;
        assert_eq!(out.exit_code, 2);
        assert!(out.reason.contains("连续失败 5 次"), "{}", out.reason);
        let backoffs: Vec<u64> = c
            .net
            .sleeps
            .iter()
            .copied()
            .filter(|ms| *ms >= BACKOFF_START_MS)
            .collect();
        assert_eq!(backoffs, vec![30_000, 60_000, 120_000, 240_000]);
        assert_eq!(c.net.requests.len(), 5);
        let st = read_state(&dir);
        assert_eq!(st.queue, vec!["s0".to_string()], "没访问成功的玩家放回队首");
        assert!(st.visited.is_empty());
        assert_eq!(st.n429, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn should_cap_backoff_at_ten_minutes() {
        let mut b = BACKOFF_START_MS;
        let mut seq = Vec::new();
        for _ in 0..6 {
            b = next_backoff(b);
            seq.push(b);
        }
        assert_eq!(
            seq,
            vec![60_000, 120_000, 240_000, 480_000, 600_000, 600_000]
        );
    }

    #[tokio::test]
    async fn should_refresh_token_on_401_without_counting_failure() {
        let dir = tmp("401");
        let net = MockNet::new(page(vec![])).script(
            &summary_path("s0"),
            vec![Err(NetError::Status(401)), page(vec![])],
        );
        let mut c = crawler(net, params(0, &[420], None), &dir);
        let out = c.run().await;
        assert_eq!(out.exit_code, 0);
        assert_eq!(c.net.refreshes, 1);
        assert_eq!(c.state.n401, 1);
        assert!(
            c.net.sleeps.iter().all(|ms| *ms < BACKOFF_START_MS),
            "401 不退避"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_mark_details_404_as_skipped() {
        let dir = tmp("404");
        let nobody: Vec<String> = vec![String::new(); 10];
        let net = MockNet::new(page(vec![]))
            .script(
                &summary_path("s0"),
                vec![page(vec![game(201, 420, 1200, &nobody)])],
            )
            .script(
                &details_path("TJ100", 201),
                vec![Err(NetError::Status(404))],
            );
        let mut c = crawler(net, params(1, &[420], None), &dir);
        let out = c.run().await;
        assert_eq!(out.exit_code, 0);
        assert_eq!(read_state(&dir).skipped, vec![201]);
        assert_eq!(c.state.n_other, 1);
        let details = c
            .net
            .requests
            .iter()
            .filter(|(_, p)| p.ends_with("/DETAILS"))
            .count();
        assert_eq!(details, 1, "404 的局不重试");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_refresh_token_after_ten_minutes() {
        let dir = tmp("ttl");
        let mut c = crawler(MockNet::new(page(vec![])), params(0, &[420], None), &dir);
        assert!(c.request("p", "SUMMARY").await.is_some());
        assert_eq!(c.net.refreshes, 0);
        c.net.now += TOKEN_TTL_MS + 1;
        assert!(c.request("p", "SUMMARY").await.is_some());
        assert_eq!(c.net.refreshes, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_save_and_exit_130_when_interrupted() {
        let dir = tmp("int");
        let mut net = MockNet::new(page(vec![]));
        net.interrupted = true;
        let mut c = crawler(net, params(0, &[420], None), &dir);
        let out = c.run().await;
        assert_eq!(
            out,
            Outcome {
                reason: INTERRUPTED.into(),
                exit_code: 130
            }
        );
        assert_eq!(read_state(&dir).queue, vec!["s0".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// collect.mjs 写出的 state.json 形状原样读写，未知字段保留
    #[test]
    fn should_round_trip_collect_mjs_state_json() {
        let original = json!({
            "visited": ["x1"], "queue": ["q1", "q2"], "detailsDone": [301, 302], "details440Pool": [],
            "kept420": 0, "requests": 7, "n429": 1, "n5xx": 2, "nTimeout": 3, "n401": 4, "nOther": 5,
            "elapsedMs": 1000, "skipped": [9], "futureKey": { "a": 1 },
        });
        let s: State = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(s.details_done, vec![301, 302]);
        assert_eq!(s.n_timeout, 3);
        assert_eq!(serde_json::to_value(&s).unwrap(), original);
    }

    #[tokio::test]
    async fn should_resume_from_existing_games_and_state() {
        let dir = tmp("resume");
        std::fs::create_dir_all(dir.join("details")).unwrap();
        let x = vec!["x1".to_string()];
        let rec = summary_record(&game(301, 420, 1200, &x)["json"]);
        std::fs::write(dir.join("games.jsonl"), format!("{rec}\n{{not json")).unwrap();
        let st = json!({
            "visited": ["s0"], "queue": ["q1"], "detailsDone": [301], "details440Pool": [], "kept420": 0,
            "requests": 7, "n429": 0, "n5xx": 0, "nTimeout": 0, "n401": 0, "nOther": 0, "elapsedMs": 1000, "skipped": [],
        });
        std::fs::write(dir.join("state.json"), st.to_string()).unwrap();
        let net = MockNet::new(page(vec![])).script(
            &summary_path("q1"),
            vec![page(vec![game(301, 420, 1200, &x)])],
        );
        let mut c = Crawler::new(
            net,
            params(1, &[420], None),
            dir.clone(),
            "TJ100".into(),
            "ignored".into(),
        )
        .unwrap();
        assert_eq!(c.queue, VecDeque::from(vec!["q1".to_string()]));
        assert_eq!(c.kept_refs.len(), 1);
        assert_eq!(c.per_queue.get(&420), Some(&1));
        let out = c.run().await;
        assert_eq!(out.exit_code, 0);
        assert_eq!(game_ids(&dir), vec![301], "重复局不再落盘");
        assert_eq!(c.net.requests.len(), 1, "只翻 q1；301 已有 DETAILS");
        assert_eq!(c.state.requests, 8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 键序同 mjs `rec` / FIELD_MAP；spell1Id 回退；未知字段丢弃；缺失字段省略
    #[test]
    fn should_format_summary_record_like_collect_mjs() {
        let j = json!({
            "participants": [{ "foo": 1, "teamPosition": "TOP", "kills": 2, "spell2Id": 14, "spell1Id": 4,
                                "win": true, "puuid": "p1", "teamId": 100, "participantId": 1 }],
            "extra": 1, "gameVersion": "16.22.1", "gameDuration": 1200, "queueId": 420,
            "platformId": "TJ100", "gameId": 5,
        });
        assert_eq!(
            summary_record(&j),
            r#"{"gameId":5,"platformId":"TJ100","queueId":420,"gameDuration":1200,"gameVersion":"16.22.1","participants":[{"participantId":1,"teamId":100,"puuid":"p1","win":true,"kills":2,"teamPosition":"TOP","summoner1Id":4,"summoner2Id":14}]}"#
        );
    }

    #[test]
    fn should_parse_args_with_mjs_defaults_and_spec_target_mode() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let (p, raw) = a(&[]).unwrap();
        assert_eq!(raw, PathBuf::from(DEFAULT_RAW_DIR));
        assert_eq!(
            p,
            Params {
                max_games: Some(2000),
                max_details: 300,
                target_order: vec![420, 440],
                max_target_games: None,
                expand_only_targets: false
            }
        );
        let (p, _) = a(&["--target-queues", "420", "--max-details", "50"]).unwrap();
        assert_eq!(p.max_games, None, "给了目标队列时总量默认不封顶");
        assert_eq!(
            (p.target_order.clone(), p.max_details, p.expand_only_targets),
            (vec![420], 50, true)
        );
        let (p, raw) = a(&[
            "--target-queues",
            "420,440",
            "--max-target-games",
            "5000",
            "--raw",
            "r",
        ])
        .unwrap();
        assert_eq!((p.max_target_games, raw), (Some(5000), PathBuf::from("r")));
        assert!(a(&["--max-games", "x"]).is_err());
        assert!(a(&["--bogus", "1"]).is_err());
        assert!(a(&["--target-queues"]).is_err());
        assert!(a(&["--target-queues", "420,a"]).is_err());
    }

    fn kinds(c: &Crawler<MockNet>) -> Vec<&'static str> {
        c.net
            .requests
            .iter()
            .map(|(_, p)| if p.ends_with("/DETAILS") { "D" } else { "S" })
            .collect()
    }

    #[tokio::test]
    async fn should_stop_paging_when_max_target_games_reached() {
        let dir = tmp("stop-target");
        let a = ids("a");
        let net = MockNet::new(page(vec![])).script(
            &summary_path("s0"),
            vec![page(vec![
                game(101, 420, 1200, &a),
                game(102, 420, 1200, &a),
                game(103, 420, 1200, &a),
            ])],
        );
        let mut c = crawler(net, params(0, &[420], Some(2)), &dir);
        let out = c.run().await;
        assert_eq!(
            out,
            Outcome {
                reason: REACHED.into(),
                exit_code: 0
            }
        );
        assert_eq!(game_ids(&dir), vec![101, 102]);
        assert_eq!(kinds(&c), vec!["S"], "达标后不再翻页");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_cap_total_with_max_games_when_no_target_queues() {
        let dir = tmp("stop-max-games");
        let a = ids("a");
        let net = MockNet::new(page(vec![])).script(
            &summary_path("s0"),
            vec![page(vec![
                game(101, 420, 1200, &a),
                game(102, 2400, 1200, &a),
                game(103, 450, 1200, &a),
            ])],
        );
        let p = Params {
            max_games: Some(2),
            max_details: 0,
            target_order: vec![],
            max_target_games: None,
            expand_only_targets: false,
        };
        let mut c = crawler(net, p, &dir);
        let out = c.run().await;
        assert_eq!(out.reason, REACHED);
        assert_eq!(game_ids(&dir), vec![101, 102]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_stop_backfill_at_max_details() {
        let dir = tmp("stop-details");
        let a = ids("a");
        let games: Vec<Value> = (101..=105).map(|i| game(i, 420, 1200, &a)).collect();
        let net = MockNet::new(page(vec![])).script(&summary_path("s0"), vec![page(games)]);
        let mut c = crawler(net, params(4, &[420], Some(5)), &dir);
        let out = c.run().await;
        assert_eq!(out.reason, REACHED);
        assert_eq!(kinds(&c).iter().filter(|k| **k == "D").count(), 4);
        assert_eq!(c.details_done.len(), 4);
        assert_eq!(game_ids(&dir).len(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_fetch_at_most_two_details_per_page_while_crawling() {
        let dir = tmp("two-per-page");
        let mut who = vec!["t1".to_string()];
        who.extend(vec![String::new(); 9]);
        let games: Vec<Value> = (401..=405).map(|i| game(i, 420, 1200, &who)).collect();
        let net = MockNet::new(page(vec![])).script(&summary_path("s0"), vec![page(games)]);
        let mut c = crawler(net, params(5, &[420], Some(1000)), &dir);
        let out = c.run().await;
        assert_eq!(out.reason, EXHAUSTED);
        let k = kinds(&c);
        assert_eq!(
            &k[..4],
            ["S", "D", "D", "S"],
            "翻页阶段每页最多补 2 个 DETAILS"
        );
        assert_eq!(k.iter().filter(|x| **x == "D").count(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_stop_after_too_many_401_and_save_state() {
        let dir = tmp("many401");
        let mut c = crawler(
            MockNet::new(Err(NetError::Status(401))),
            params(0, &[420], None),
            &dir,
        );
        let out = c.run().await;
        assert_eq!(out.exit_code, 2);
        assert!(out.reason.contains("401"), "{}", out.reason);
        assert_eq!(c.net.refreshes as u64, MAX_401);
        let st = read_state(&dir);
        assert_eq!(st.n401, MAX_401 + 1);
        assert_eq!(st.queue, vec!["s0".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_not_reset_consecutive_failures_on_401() {
        let dir = tmp("401-between");
        let f = || Err(NetError::Status(429));
        let net = MockNet::new(page(vec![])).script(
            &summary_path("s0"),
            vec![f(), f(), f(), f(), Err(NetError::Status(401)), f()],
        );
        let mut c = crawler(net, params(0, &[420], None), &dir);
        let out = c.run().await;
        // 401 既不计失败也不清零：第 5 次 429 就是连续第 5 次失败
        assert_eq!(out.exit_code, 2);
        assert!(out.reason.contains("连续失败 5 次"), "{}", out.reason);
        assert_eq!((c.state.n429, c.state.n401), (5, 1));
        assert_eq!(c.net.requests.len(), 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_truncate_partial_last_line_on_resume() {
        let dir = tmp("partial");
        std::fs::create_dir_all(&dir).unwrap();
        let x = vec!["x1".to_string()];
        let rec = summary_record(&game(301, 420, 1200, &x)["json"]);
        std::fs::write(
            dir.join("games.jsonl"),
            format!("{rec}\n{{\"gameId\":9,\"par"),
        )
        .unwrap();
        let net = MockNet::new(page(vec![])).script(
            &summary_path("s0"),
            vec![page(vec![game(302, 420, 1200, &x)])],
        );
        let mut c = crawler(net, params(0, &[420], Some(2)), &dir);
        assert_eq!(
            std::fs::read_to_string(dir.join("games.jsonl")).unwrap(),
            format!("{rec}\n"),
            "半行被截掉，且不补换行"
        );
        assert_eq!(c.kept_refs.len(), 1);
        let out = c.run().await;
        assert_eq!(out.reason, REACHED);
        assert_eq!(game_ids(&dir), vec![301, 302]);
        let text = std::fs::read_to_string(dir.join("games.jsonl")).unwrap();
        assert!(text.ends_with('\n') && text.lines().count() == 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 一行缺换行的完整记录 / 写到一半的半行：前者保留并补 \n，后者截掉
    fn resume_with_tail(tag: &str, content: &str) -> (String, Vec<i64>) {
        let dir = tmp(tag);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("games.jsonl"), content).unwrap();
        let c = crawler(MockNet::new(page(vec![])), params(0, &[420], None), &dir);
        drop(c);
        let text = std::fs::read_to_string(dir.join("games.jsonl")).unwrap();
        let ids = game_ids(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        (text, ids)
    }

    #[test]
    fn should_keep_complete_last_line_without_newline_and_add_it() {
        let x = vec!["x1".to_string()];
        let r1 = summary_record(&game(301, 420, 1200, &x)["json"]);
        let r2 = summary_record(&game(302, 420, 1200, &x)["json"]);
        // 单行、无换行
        let (text, ids) = resume_with_tail("one-line", &r1);
        assert_eq!((text, ids), (format!("{r1}\n"), vec![301]));
        // 多行，最后一行完整但缺换行
        let (text, ids) = resume_with_tail("last-complete", &format!("{r1}\n{r2}"));
        assert_eq!((text, ids), (format!("{r1}\n{r2}\n"), vec![301, 302]));
    }

    #[test]
    fn should_truncate_only_unparseable_tail_and_handle_crlf() {
        let x = vec!["x1".to_string()];
        let r1 = summary_record(&game(301, 420, 1200, &x)["json"]);
        let r2 = summary_record(&game(302, 420, 1200, &x)["json"]);
        // 不可解析的尾巴被截掉；整个文件只有半行时截成空
        let (text, ids) = resume_with_tail("half", &format!("{r1}\n{{\"gameId\":9,\"par"));
        assert_eq!((text, ids), (format!("{r1}\n"), vec![301]));
        let (text, ids) = resume_with_tail("only-half", "{\"gameId\":9,\"par");
        assert_eq!((text, ids), (String::new(), vec![]));
        // CRLF：完整行带 \r\n 原样保留；末行完整只缺 \n（带 \r）也保留
        let (text, ids) = resume_with_tail("crlf", &format!("{r1}\r\n{r2}\r\n"));
        assert_eq!((text, ids), (format!("{r1}\r\n{r2}\r\n"), vec![301, 302]));
        let (text, ids) = resume_with_tail("crlf-tail", &format!("{r1}\r\n{r2}\r"));
        assert_eq!((text, ids), (format!("{r1}\r\n{r2}\r\n"), vec![301, 302]));
        let (text, ids) = resume_with_tail("crlf-half", &format!("{r1}\r\n{{\"gameId\":9,"));
        assert_eq!((text, ids), (format!("{r1}\r\n"), vec![301]));
    }

    /// 合法 JSON 的 SUMMARY 体（含 null / {}）都算成功：玩家记为已访问、没有局，不计失败、不退避
    #[tokio::test]
    async fn should_treat_any_parsed_summary_body_as_success_with_no_games() {
        let dir = tmp("summary-falsy");
        let net = MockNet::new(page(vec![])).script(&summary_path("s0"), vec![Ok("null".into())]);
        let mut c = crawler(net, params(0, &[420], None), &dir);
        let out = c.run().await;
        assert_eq!(out.exit_code, 0);
        assert_eq!(c.net.requests.len(), 1);
        assert_eq!((c.state.n_timeout, c.state.n429, c.state.n5xx), (0, 0, 0));
        assert!(c.net.sleeps.iter().all(|ms| *ms < BACKOFF_START_MS));
        assert!(c.visited.contains("s0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DETAILS：falsy（null / false / 0 / ""）不落盘、不算完成、不算跳过、不算失败；`{}` truthy，照写
    #[tokio::test]
    async fn should_not_write_falsy_details_but_write_empty_object() {
        let dir = tmp("details-falsy");
        let who = vec![String::new(); 10];
        let net = MockNet::new(page(vec![]))
            .script(
                &summary_path("s0"),
                vec![page(vec![
                    game(501, 420, 1200, &who),
                    game(502, 420, 1200, &who),
                    game(503, 420, 1200, &who),
                    game(504, 420, 1200, &who),
                    game(505, 420, 1200, &who),
                ])],
            )
            .script(&details_path("TJ100", 501), vec![Ok("null".into())])
            .script(&details_path("TJ100", 502), vec![Ok("false".into())])
            .script(&details_path("TJ100", 503), vec![Ok("0".into())])
            .script(&details_path("TJ100", 504), vec![Ok("\"\"".into())])
            .script(&details_path("TJ100", 505), vec![Ok("{}".into())]);
        let mut c = crawler(net, params(5, &[420], None), &dir);
        let out = c.run().await;
        assert_eq!(out.reason, EXHAUSTED);
        for id in 501..=504 {
            assert!(!dir.join(format!("details/{id}.json.gz")).exists(), "{id}");
        }
        assert!(dir.join("details/505.json.gz").exists());
        assert_eq!(c.details_done.len(), 1);
        assert!(c.skipped.is_empty());
        assert_eq!((c.state.n_timeout, c.state.n_other), (0, 0));
        assert_eq!(c.consec_fail, 0);
        assert!(
            c.net.sleeps.iter().all(|ms| *ms < BACKOFF_START_MS),
            "不退避"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
