//! # 标签建议（子项目 3c-2：TS `services/ai/tagSuggest/` 与 `shared/twoStage.ts` 迁 Rust）
//!
//! - `jsjson`：保序 JSON（JS `JSON.parse` / `JSON.stringify` 语义）
//! - `features`：对局特征提取
//! - `vocab` / `vocab_words`：词库、抽样与反重复
//! - `validator`：阶段 1 / 2 输出校验
//! - `condition`：候选 → 标签条件
//! - `prompt`：两阶段提示词
//! - `io`：生产 IO
//! - `parity`：与 TS 黄金逐字对拍（黄金冻结为回归基线）
//!
//! 流程（同 TS `requestTagSuggestions` + `runTwoStage`）：puuid → 结果缓存（非强制刷新时）→ 近 20 局 →
//! 特征（不足 5 局即 `insufficient`）→ 词库抽样 + 反重复禁用名 → 场景模型 → 阶段 1（JSON、聚合、解析失败重试 1 次）
//! → `stage1Done` → 阶段 2（JSON、流式 `stage2` 片段、不重试）→ 拼条件 → `done` → 写结果缓存与反重复。
//! 每请求恰好一个终止事件（`done` / `insufficient` / `error`）；取消或通道断开时没有终止事件、不写任何存储。

pub mod condition;
pub mod features;
pub mod io;
pub mod jsjson;
pub mod parity;
pub mod prompt;
pub mod validator;
pub mod vocab;
pub mod vocab_words;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ai_model::CUSTOM_ENDPOINT_INCOMPLETE;
use crate::ai_search::prompt::ModeEntry;
use crate::command::ai::{AiError, CancelSignal, ChatTarget};
use condition::build_condition;
use features::{game_to_feature, queue_name_map, split_wins_losses, GameFeature, RawGame};
use prompt::{
    build_stage1_user_prompt, build_stage2_system_prompt, build_stage2_user_prompt,
    STAGE1_SYSTEM_PROMPT,
};
use validator::{parse_stage1, parse_stage2, Candidate, NamingEntry, NamingResult, ProfileSummary};
use vocab::{sample_vocab, RecentNames, BAD_VOCAB, GOOD_VOCAB};

// 以下三个常量是 TS `resolveModel('tagSuggest', 'qwen-plus')` 的参数；设置页 `ai_model::AI_SCENES` 引用它们

/// 模型场景
pub const TAG_SUGGEST_SCENE: &str = "tagSuggest";
/// 兜底模型（实测 JSON 严格度与中文锐评感优于 qwen-turbo；远程配置可覆盖）
pub const TAG_SUGGEST_FALLBACK: &str = "qwen-plus";
/// 不是「只认场景覆盖」的场景
pub const TAG_SUGGEST_SCENE_ONLY: bool = false;
/// 少于这么多局有效特征就不调模型
pub const MIN_GAMES_REQUIRED: usize = 5;
/// 拉取的近期对局数（请求区间 0..=19）
pub const MAX_GAMES_FETCHED: i32 = 20;
/// 阶段 1 解析失败的重试次数（TS `stage1.retry ?? 1`）
pub const STAGE1_RETRY: usize = 1;
/// 模型失败且没有原因时的文案（同 TS `resp.error ?? 'AI request failed'`）
pub const AI_REQUEST_FAILED: &str = "AI request failed";

/// 一条建议（TS `TagSuggestion` = `TagConfig & { adopted? }`）
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TagSuggestion {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub good: bool,
    pub enabled: bool,
    pub condition: Value,
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adopted: Option<bool>,
}

/// 一次建议的结果（TS `TagSuggestResult`）
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TagSuggestResult {
    pub good: Vec<TagSuggestion>,
    pub bad: Vec<TagSuggestion>,
    pub dropped_count: usize,
    pub generated_at: String,
}

/// 经 Channel 推给前端的事件（计划决定 8）
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TagEvent {
    /// 阶段 1 解析通过，进入命名
    Stage1Done,
    /// 阶段 2 流式片段
    Stage2 { text: String },
    /// 完成；`cached` 为命中结果缓存
    Done {
        suggestions: TagSuggestResult,
        cached: bool,
    },
    /// 有效对局不足
    Insufficient {
        #[serde(rename = "gameCount")]
        game_count: usize,
    },
    /// 失败；`parse_error` 区分「模型输出格式异常」与「请求失败」（UI 文案不同）
    Error {
        message: String,
        #[serde(rename = "parseError")]
        parse_error: bool,
    },
}

impl TagEvent {
    /// 事件类别（同序列化的 `kind`）
    pub fn kind(&self) -> &'static str {
        match self {
            TagEvent::Stage1Done => "stage1Done",
            TagEvent::Stage2 { .. } => "stage2",
            TagEvent::Done { .. } => "done",
            TagEvent::Insufficient { .. } => "insufficient",
            TagEvent::Error { .. } => "error",
        }
    }
}

/// `suggest_tags` 的请求
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SuggestRequest {
    /// 前端生成，`cancel_ai_stream` 用它取消
    pub request_id: String,
    /// true 时跳过结果缓存（「重新生成」）
    #[serde(default)]
    pub force: bool,
}

/// 标签建议需要的全部 IO（生产实现 `io::AppTagBackend`，测试用假实现）
pub trait TagBackend: Send + Sync {
    /// 当前召唤师 puuid（每次现取，计划决定 10）
    fn my_puuid<'a>(&'a self) -> BoxFuture<'a, Result<String, String>>;
    /// 近 [`MAX_GAMES_FETCHED`] 局（前端看到的 JSON 形状，计划决定 14）
    fn recent_games<'a>(&'a self, puuid: &'a str) -> BoxFuture<'a, Result<Vec<Value>, String>>;
    /// 队列清单（`get_game_modes`）
    fn queue_modes(&self) -> Vec<ModeEntry>;
    /// 好 / 坏词库的抽样种子（生产随机，对拍固定）
    fn vocab_seeds(&self) -> (u32, u32);
    /// 场景模型
    fn resolve_model<'a>(
        &'a self,
        scene: &'a str,
        fallback: &'a str,
        scene_only: bool,
    ) -> BoxFuture<'a, String>;
    /// 接入点；自定义接入点没配完为 `None`
    fn resolve_target<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Option<ChatTarget>>;
    /// 流式调用（阶段 1 也走它，只是不转发片段）；`json` 为 true 时开 JSON 模式
    fn stream<'a>(
        &'a self,
        target: &'a ChatTarget,
        system: &'a str,
        user: &'a str,
        json: bool,
        cancel: &'a CancelSignal,
        on_chunk: &'a mut (dyn FnMut(&str) + Send),
    ) -> BoxFuture<'a, Result<String, AiError>>;
    /// 中断该请求在飞的模型流（通道已断时）
    fn abort_stream(&self, request_id: &str);
    /// 新建议的 id（生产 UUID v4）
    fn new_id(&self) -> String;
    /// `generatedAt`（ISO 时间戳）
    fn now_iso(&self) -> String;
}

/// 结果缓存与反重复记录（进程内存，按 puuid 分区）
#[derive(Default)]
pub struct TagStores {
    results: Mutex<HashMap<String, TagSuggestResult>>,
    recent: Mutex<RecentNames>,
}

impl TagStores {
    fn results(&self) -> MutexGuard<'_, HashMap<String, TagSuggestResult>> {
        self.results.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn recent(&self) -> MutexGuard<'_, RecentNames> {
        self.recent.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn cached(&self, puuid: &str) -> Option<TagSuggestResult> {
        self.results().get(puuid).cloned()
    }

    pub fn store(&self, puuid: &str, result: TagSuggestResult) {
        self.results().insert(puuid.to_string(), result);
    }

    /// 把该 id 标成已采用（所有 puuid 的缓存里找；计划决定 9）；返回是否找到
    pub fn mark_adopted(&self, suggestion_id: &str) -> bool {
        let mut found = false;
        for r in self.results().values_mut() {
            for s in r.good.iter_mut().chain(r.bad.iter_mut()) {
                if s.id == suggestion_id {
                    s.adopted = Some(true);
                    found = true;
                }
            }
        }
        found
    }

    pub fn recent_names(&self, puuid: &str) -> Vec<String> {
        self.recent().read(puuid)
    }

    pub fn recent_batches(&self, puuid: &str) -> Vec<Vec<String>> {
        self.recent().batches(puuid)
    }

    pub fn push_recent_names(&self, puuid: &str, names: Vec<String>) {
        self.recent().write(puuid, names);
    }
}

/// 生产存储
pub static TAG_STORES: LazyLock<TagStores> = LazyLock::new(TagStores::default);

fn ai_message(e: &AiError) -> String {
    let m = e.message();
    if m.is_empty() {
        AI_REQUEST_FAILED.to_string()
    } else {
        m.to_string()
    }
}

fn error(message: String, parse_error: bool) -> TagEvent {
    TagEvent::Error {
        message,
        parse_error,
    }
}

/// 命名 + 候选 → 建议（TS `stitchAll`）：命名对应不到候选的计入丢弃数；同 id 候选后者覆盖前者（JS `Map`）
fn stitch_all(
    profile: &ProfileSummary,
    naming: &NamingResult,
    backend: &dyn TagBackend,
) -> (Vec<TagSuggestion>, Vec<TagSuggestion>, usize) {
    let mut dropped = 0;
    let mut stitch = |entries: &[NamingEntry], cands: &[Candidate], good: bool| {
        let map: HashMap<&str, &Candidate> = cands.iter().map(|c| (c.id.as_str(), c)).collect();
        let mut out = vec![];
        for e in entries {
            match map.get(e.id.as_str()) {
                Some(c) => out.push(TagSuggestion {
                    id: backend.new_id(),
                    name: e.name.clone(),
                    desc: e.desc.clone(),
                    good,
                    enabled: true,
                    condition: build_condition(c),
                    is_default: false,
                    adopted: None,
                }),
                None => dropped += 1,
            }
        }
        out
    };
    let good = stitch(&naming.good, &profile.good_candidates, true);
    let bad = stitch(&naming.bad, &profile.bad_candidates, false);
    (good, bad, dropped)
}

/// 生成一次标签建议
///
/// # 行为
/// - 非强制刷新且有缓存：`done { cached: true }`，不拉战绩、不调模型
/// - 有效对局 < 5：`insufficient`
/// - 阶段 1 网络失败：`error { parseError: false }`，不重试；解析失败：重试 1 次后 `error { parseError: true }`
/// - 阶段 2 失败：`error { parseError: false }`；解析失败：`error { parseError: true }`（不重试）
/// - 取消或 `emit` 返回 false：立即停止，不发终止事件、不写结果缓存与反重复记录
pub async fn run_suggest(
    req: &SuggestRequest,
    backend: &dyn TagBackend,
    stores: &TagStores,
    cancel: &CancelSignal,
    emit: &mut (dyn FnMut(TagEvent) -> bool + Send),
) {
    let puuid = match backend.my_puuid().await {
        Ok(p) => p,
        Err(message) => {
            if !cancel.is_cancelled() {
                emit(error(message, false));
            }
            return;
        }
    };
    if cancel.is_cancelled() {
        return;
    }
    if !req.force {
        if let Some(cached) = stores.cached(&puuid) {
            emit(TagEvent::Done {
                suggestions: cached,
                cached: true,
            });
            return;
        }
    }
    let games = match backend.recent_games(&puuid).await {
        Ok(g) => g,
        Err(message) => {
            if !cancel.is_cancelled() {
                emit(error(message, false));
            }
            return;
        }
    };
    if cancel.is_cancelled() {
        return;
    }
    let names = queue_name_map(&backend.queue_modes());
    let features: Vec<GameFeature> = games
        .iter()
        .filter_map(|g| serde_json::from_value::<RawGame>(g.clone()).ok())
        .filter_map(|g| game_to_feature(&g, &puuid, &names))
        .collect();
    if features.len() < MIN_GAMES_REQUIRED {
        emit(TagEvent::Insufficient {
            game_count: features.len(),
        });
        return;
    }
    let (wins, losses) = split_wins_losses(&features);
    let (good_seed, bad_seed) = backend.vocab_seeds();
    let mut vocab_sample = sample_vocab(GOOD_VOCAB, None, good_seed);
    vocab_sample.extend(sample_vocab(BAD_VOCAB, None, bad_seed));
    let recently_used = stores.recent_names(&puuid);

    let model = backend
        .resolve_model(
            TAG_SUGGEST_SCENE,
            TAG_SUGGEST_FALLBACK,
            TAG_SUGGEST_SCENE_ONLY,
        )
        .await;
    if cancel.is_cancelled() {
        return;
    }
    let Some(target) = backend.resolve_target(&model).await else {
        if !cancel.is_cancelled() {
            emit(error(CUSTOM_ENDPOINT_INCOMPLETE.to_string(), false));
        }
        return;
    };

    // ── 阶段 1：聚合、不转发片段；解析失败重试，网络失败不重试 ──
    let user1 = build_stage1_user_prompt(&wins, &losses);
    let mut profile: Option<ProfileSummary> = None;
    let mut last_err = String::from("unknown");
    for _ in 0..=STAGE1_RETRY {
        let r = backend
            .stream(
                &target,
                STAGE1_SYSTEM_PROMPT,
                &user1,
                true,
                cancel,
                &mut |_: &str| {},
            )
            .await;
        if cancel.is_cancelled() {
            return;
        }
        match r {
            Ok(raw) => match parse_stage1(&raw) {
                Ok(p) => {
                    profile = Some(p);
                    break;
                }
                Err(e) => last_err = e,
            },
            Err(AiError::Cancelled) => return,
            Err(e) => {
                emit(error(ai_message(&e), false));
                return;
            }
        }
    }
    let Some(profile) = profile else {
        emit(error(last_err, true));
        return;
    };
    if !emit(TagEvent::Stage1Done) {
        return; // 通道已断：按取消处理
    }

    // ── 阶段 2：流式转发片段，累积完再解析，不重试 ──
    let system2 = build_stage2_system_prompt(&profile.style_summary, &vocab_sample, &recently_used);
    let user2 = build_stage2_user_prompt(&profile);
    let mut alive = true;
    let result = {
        let mut on_chunk = |c: &str| {
            if alive && !cancel.is_cancelled() {
                alive = emit(TagEvent::Stage2 {
                    text: c.to_string(),
                });
                if !alive {
                    // 通道已断：中断 HTTP 流，别让模型白跑到结束
                    backend.abort_stream(&req.request_id);
                }
            }
        };
        backend
            .stream(&target, &system2, &user2, true, cancel, &mut on_chunk)
            .await
    };
    // 流可能在取消置位之后才返回 Ok（取消落在最后一块之后）：取消优先
    if !alive || cancel.is_cancelled() {
        return;
    }
    let raw2 = match result {
        Ok(t) => t,
        Err(AiError::Cancelled) => return,
        Err(e) => {
            emit(error(ai_message(&e), false));
            return;
        }
    };
    let naming = match parse_stage2(&raw2) {
        Ok(n) => n,
        Err(e) => {
            emit(error(e, true));
            return;
        }
    };
    let (good, bad, dropped_count) = stitch_all(&profile, &naming, backend);
    let suggestions = TagSuggestResult {
        good,
        bad,
        dropped_count,
        generated_at: backend.now_iso(),
    };
    let used: Vec<String> = suggestions
        .good
        .iter()
        .chain(&suggestions.bad)
        .map(|s| s.name.clone())
        .collect();
    // 前端确实收到了才写存储
    if emit(TagEvent::Done {
        suggestions: suggestions.clone(),
        cached: false,
    }) {
        stores.store(&puuid, suggestions);
        stores.push_recent_names(&puuid, used);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::ai::{cancel_stream, register_stream, Provider};
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Stage1Outputs = VecDeque<Result<String, AiError>>;
    type Stage2Outputs = VecDeque<Result<Vec<String>, AiError>>;
    type Calls = Mutex<Vec<(String, String, bool)>>;

    /// 假后端：两阶段输出按序弹出；可在第 N 阶段推完第 k 块后触发取消；记录全部调用
    struct Fake {
        puuid: Result<String, String>,
        games: Vec<Value>,
        stage1: Mutex<Stage1Outputs>,
        stage2: Mutex<Stage2Outputs>,
        target: Option<ChatTarget>,
        cancel_at: Option<(u8, usize)>,
        cancel_id: String,
        stage1_calls: Calls,
        stage2_calls: Calls,
        model_calls: Calls,
        aborted: Mutex<Vec<String>>,
        next_id: AtomicUsize,
    }

    /// TS index.spec 的 `rawGameOf`
    fn raw_game(win: bool) -> Value {
        json!({ "gameId": 1, "queueId": 420, "gameDuration": 1800,
            "participants": [{ "championId": 64, "teamId": 100, "teamPosition": "JUNGLE", "spell1Id": 4, "spell2Id": 11,
                "stats": { "win": win, "kills": 8, "deaths": 4, "assists": 12, "totalDamageDealtToChampions": 25000,
                    "goldEarned": 14000, "totalMinionsKilled": 150, "neutralMinionsKilled": 50, "totalDamageTaken": 22000,
                    "visionScore": 20, "doubleKills": 0, "tripleKills": 0, "quadraKills": 0, "pentaKills": 0 } }],
            "participantIdentities": [{ "player": { "puuid": "me" } }] })
    }

    fn twenty_games() -> Vec<Value> {
        (0..20).map(|i| raw_game(i < 10)).collect()
    }

    fn cand(id: &str, metric: &str, direction: &str, threshold: f64, count_min: f64) -> Value {
        json!({ "id": id, "metric": metric, "queueIds": [420, 440], "direction": direction,
                "threshold": threshold, "countMin": count_min, "evidence": "", "vibe": [] })
    }

    /// TS index.spec 的 `stage1Output`
    fn stage1_output() -> String {
        json!({
            "styleSummary": "稳健野区核心",
            "modeBreakdown": [{ "queueIds": [420, 440], "queueName": "单双排位", "winSignals": ["KDA 高"],
                                "lossSignals": ["对线崩"], "sampleSize": 10 }],
            "goodCandidates": [cand("g1", "kda", ">=", 3.0, 5.0), cand("g2", "damage", ">=", 20000.0, 5.0),
                               cand("g3", "kda", ">=", 5.0, 5.0), cand("g4", "damage", ">=", 25000.0, 5.0)],
            "badCandidates": [cand("b1", "streak", "loss", 0.0, 3.0), cand("b2", "deaths", ">=", 8.0, 5.0),
                              cand("b3", "kda", "<=", 1.0, 5.0), cand("b4", "streak", "loss", 0.0, 4.0)]
        })
        .to_string()
    }

    /// TS index.spec 的 `stage2Output`
    fn stage2_output() -> String {
        json!({
            "good": [{ "id": "g1", "name": "雕花匠", "desc": "排位 KDA≥3 至少 5 局" },
                     { "id": "g2", "name": "夜枭", "desc": "排位伤害高 至少 5 局" },
                     { "id": "g3", "name": "佛系输出位", "desc": "排位高 KDA 至少 5 局" }],
            "bad": [{ "id": "b1", "name": "暮气", "desc": "排位近 3 场连败" },
                    { "id": "b2", "name": "翻车王", "desc": "排位高死亡 至少 5 局" },
                    { "id": "b3", "name": "咸鱼", "desc": "排位低 KDA 至少 5 局" }],
            "skipped": ["g4", "b4"]
        })
        .to_string()
    }

    /// 阶段 2 输出切成 3 块（只在 ASCII 位置切）
    fn chunks3() -> Vec<String> {
        let s = stage2_output();
        let a = s.find("\"good\"").unwrap();
        let b = s.find("\"skipped\"").unwrap();
        vec![s[..a].to_string(), s[a..b].to_string(), s[b..].to_string()]
    }

    fn fake(
        stage1: Vec<Result<String, AiError>>,
        stage2: Vec<Result<Vec<String>, AiError>>,
    ) -> Fake {
        Fake {
            puuid: Ok("me".into()),
            games: twenty_games(),
            stage1: Mutex::new(stage1.into()),
            stage2: Mutex::new(stage2.into()),
            target: Some(ChatTarget {
                provider: Provider::DashScope,
                model: "m".into(),
                api_key: None,
                base_url: None,
            }),
            cancel_at: None,
            cancel_id: String::new(),
            stage1_calls: Mutex::new(vec![]),
            stage2_calls: Mutex::new(vec![]),
            model_calls: Mutex::new(vec![]),
            aborted: Mutex::new(vec![]),
            next_id: AtomicUsize::new(0),
        }
    }

    fn happy() -> Fake {
        fake(vec![Ok(stage1_output())], vec![Ok(chunks3())])
    }

    impl TagBackend for Fake {
        fn my_puuid<'a>(&'a self) -> BoxFuture<'a, Result<String, String>> {
            let r = self.puuid.clone();
            Box::pin(async move { r })
        }
        fn recent_games<'a>(
            &'a self,
            _puuid: &'a str,
        ) -> BoxFuture<'a, Result<Vec<Value>, String>> {
            Box::pin(async move { Ok(self.games.clone()) })
        }
        fn queue_modes(&self) -> Vec<ModeEntry> {
            vec![
                ModeEntry {
                    label: "单双排位".into(),
                    value: 420,
                },
                ModeEntry {
                    label: "灵活组排".into(),
                    value: 440,
                },
                ModeEntry {
                    label: "大乱斗".into(),
                    value: 450,
                },
            ]
        }
        fn vocab_seeds(&self) -> (u32, u32) {
            (1, 2)
        }
        fn resolve_model<'a>(
            &'a self,
            scene: &'a str,
            fallback: &'a str,
            scene_only: bool,
        ) -> BoxFuture<'a, String> {
            self.model_calls
                .lock()
                .unwrap()
                .push((scene.into(), fallback.into(), scene_only));
            Box::pin(async { "m".to_string() })
        }
        fn resolve_target<'a>(&'a self, _model: &'a str) -> BoxFuture<'a, Option<ChatTarget>> {
            Box::pin(async move { self.target.clone() })
        }
        fn stream<'a>(
            &'a self,
            _target: &'a ChatTarget,
            system: &'a str,
            user: &'a str,
            json: bool,
            _cancel: &'a CancelSignal,
            on_chunk: &'a mut (dyn FnMut(&str) + Send),
        ) -> BoxFuture<'a, Result<String, AiError>> {
            Box::pin(async move {
                let stage: u8 = if system == STAGE1_SYSTEM_PROMPT { 1 } else { 2 };
                let calls = if stage == 1 {
                    &self.stage1_calls
                } else {
                    &self.stage2_calls
                };
                calls
                    .lock()
                    .unwrap()
                    .push((system.to_string(), user.to_string(), json));
                let out = (if stage == 1 {
                    self.stage1
                        .lock()
                        .unwrap()
                        .pop_front()
                        .map(|r| r.map(|s| vec![s]))
                } else {
                    self.stage2.lock().unwrap().pop_front()
                })
                .unwrap_or_else(|| Err(AiError::Failed("fixture exhausted".into())));
                let chunks = out?;
                for (i, c) in chunks.iter().enumerate() {
                    on_chunk(c);
                    if self.cancel_at == Some((stage, i + 1)) {
                        cancel_stream(&self.cancel_id);
                    }
                }
                Ok(chunks.concat())
            })
        }
        fn abort_stream(&self, request_id: &str) {
            self.aborted.lock().unwrap().push(request_id.to_string());
        }
        fn new_id(&self) -> String {
            format!("id-{}", self.next_id.fetch_add(1, Ordering::Relaxed) + 1)
        }
        fn now_iso(&self) -> String {
            "2026-12-11T00:00:00.000Z".into()
        }
    }

    fn req(force: bool) -> SuggestRequest {
        SuggestRequest {
            request_id: "tags-test".into(),
            force,
        }
    }

    /// 跑一次；`alive_for` 之后 emit 返回 false（模拟通道断开）。返回事件与 emit 调用次数
    async fn run_with(
        b: &Fake,
        stores: &TagStores,
        r: &SuggestRequest,
        cancel: &CancelSignal,
        alive_for: usize,
    ) -> (Vec<TagEvent>, usize) {
        let mut events = vec![];
        let mut attempts = 0usize;
        let mut emit = |e: TagEvent| {
            attempts += 1;
            if events.len() >= alive_for {
                return false;
            }
            events.push(e);
            true
        };
        run_suggest(r, b, stores, cancel, &mut emit).await;
        (events, attempts)
    }

    async fn run(b: &Fake, stores: &TagStores, force: bool) -> Vec<TagEvent> {
        run_with(b, stores, &req(force), &CancelSignal::never(), usize::MAX)
            .await
            .0
    }

    fn kinds(events: &[TagEvent]) -> Vec<&'static str> {
        events.iter().map(TagEvent::kind).collect()
    }

    fn done(events: &[TagEvent]) -> &TagSuggestResult {
        match events.last() {
            Some(TagEvent::Done { suggestions, .. }) => suggestions,
            other => panic!("期望 done，实际 {other:?}"),
        }
    }

    fn assert_nothing_written(stores: &TagStores) {
        assert!(stores.cached("me").is_none(), "不得写结果缓存");
        assert!(stores.recent_batches("me").is_empty(), "不得写反重复记录");
    }

    // ---- TS index.spec · happy path ----

    #[tokio::test]
    async fn happy_path_emits_stage_events_and_stitches() {
        let b = happy();
        let events = run(&b, &TagStores::default(), false).await;
        assert_eq!(
            kinds(&events),
            vec!["stage1Done", "stage2", "stage2", "stage2", "done"]
        );
        let r = done(&events);
        assert_eq!((r.good.len(), r.bad.len(), r.dropped_count), (3, 3, 0));
        assert_eq!(r.good[0].name, "雕花匠");
        assert_eq!(r.good[0].condition["type"], "history");
        assert_eq!(r.good[0].id, "id-1");
        assert_eq!(r.generated_at, "2026-12-11T00:00:00.000Z");
        assert!(matches!(
            events.last(),
            Some(TagEvent::Done { cached: false, .. })
        ));
    }

    #[tokio::test]
    async fn writes_recent_names_and_result_cache() {
        let stores = TagStores::default();
        run(&happy(), &stores, false).await;
        let used = stores.recent_names("me");
        assert!(used.contains(&"雕花匠".to_string()) && used.contains(&"暮气".to_string()));
        assert!(stores.cached("me").is_some());
    }

    #[tokio::test]
    async fn cache_hit_skips_model() {
        let stores = TagStores::default();
        run(&happy(), &stores, false).await;
        let b2 = fake(vec![], vec![]);
        let events = run(&b2, &stores, false).await;
        assert!(matches!(
            events.as_slice(),
            [TagEvent::Done { cached: true, .. }]
        ));
        assert!(
            b2.stage1_calls.lock().unwrap().is_empty() && b2.model_calls.lock().unwrap().is_empty()
        );
    }

    #[tokio::test]
    async fn force_skips_cache() {
        let stores = TagStores::default();
        run(&happy(), &stores, false).await;
        let b2 = happy();
        let events = run(&b2, &stores, true).await;
        assert_eq!(kinds(&events).last(), Some(&"done"));
        assert_eq!(b2.stage1_calls.lock().unwrap().len(), 1);
        assert_eq!(b2.stage2_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn recent_names_reach_stage2_prompt() {
        let stores = TagStores::default();
        run(&happy(), &stores, false).await;
        let b2 = happy();
        run(&b2, &stores, true).await;
        let sys = b2.stage2_calls.lock().unwrap()[0].0.clone();
        assert!(sys.contains("近期已用过：雕花匠、夜枭、佛系输出位、暮气、翻车王、咸鱼\n"));
    }

    // ---- TS index.spec · failure modes ----

    #[tokio::test]
    async fn insufficient_when_fewer_than_five_features() {
        let mut b = happy();
        b.games = vec![raw_game(true)];
        let events = run(&b, &TagStores::default(), false).await;
        assert_eq!(events, vec![TagEvent::Insufficient { game_count: 1 }]);
        assert!(b.model_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn malformed_game_is_skipped_not_fatal() {
        let mut b = happy();
        let mut bad = raw_game(true);
        bad["queueId"] = json!("420"); // 类型不符：只跳过这一局
        b.games = vec![
            bad.clone(),
            raw_game(true),
            raw_game(false),
            raw_game(true),
            raw_game(false),
        ];
        let events = run(&b, &TagStores::default(), false).await;
        assert_eq!(events, vec![TagEvent::Insufficient { game_count: 4 }]);

        let mut b = happy();
        b.games.insert(0, bad);
        let events = run(&b, &TagStores::default(), false).await;
        assert_eq!(kinds(&events).last(), Some(&"done"));
    }

    #[tokio::test]
    async fn stage1_ai_failure_is_ai_error_without_retry() {
        let b = fake(vec![Err(AiError::Failed("network down".into()))], vec![]);
        let stores = TagStores::default();
        let events = run(&b, &stores, false).await;
        assert_eq!(
            events,
            vec![TagEvent::Error {
                message: "network down".into(),
                parse_error: false
            }]
        );
        assert_eq!(b.stage1_calls.lock().unwrap().len(), 1);
        assert_nothing_written(&stores);
    }

    #[tokio::test]
    async fn stage1_parse_failure_retries_once_then_parse_error() {
        let b = fake(vec![Ok("not json".into()), Ok("still not".into())], vec![]);
        let events = run(&b, &TagStores::default(), false).await;
        assert!(matches!(
            events.as_slice(),
            [TagEvent::Error {
                parse_error: true,
                ..
            }]
        ));
        assert_eq!(
            b.stage1_calls.lock().unwrap().len(),
            2,
            "解析失败真的再请求一次"
        );
        assert!(b.stage2_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn stage1_retry_can_succeed() {
        let b = fake(
            vec![Ok("not json".into()), Ok(stage1_output())],
            vec![Ok(chunks3())],
        );
        let events = run(&b, &TagStores::default(), false).await;
        assert_eq!(kinds(&events).last(), Some(&"done"));
        assert_eq!(b.stage1_calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn stage2_stream_error_writes_nothing() {
        let b = fake(
            vec![Ok(stage1_output())],
            vec![Err(AiError::Failed("stream died".into()))],
        );
        let stores = TagStores::default();
        let events = run(&b, &stores, false).await;
        assert_eq!(kinds(&events), vec!["stage1Done", "error"]);
        assert_eq!(
            events[1],
            TagEvent::Error {
                message: "stream died".into(),
                parse_error: false
            }
        );
        assert_nothing_written(&stores);
    }

    #[tokio::test]
    async fn stage2_parse_error_writes_nothing() {
        let b = fake(
            vec![Ok(stage1_output())],
            vec![Ok(vec!["{\"good\":{}".into(), ",\"bad\":[]}".into()])],
        );
        let stores = TagStores::default();
        let events = run(&b, &stores, false).await;
        assert!(matches!(
            events.last(),
            Some(TagEvent::Error {
                parse_error: true,
                ..
            })
        ));
        assert_nothing_written(&stores);
    }

    // ---- TS twoStage.spec 的对应物 ----

    #[tokio::test]
    async fn both_stages_use_json_mode() {
        let b = happy();
        run(&b, &TagStores::default(), false).await;
        assert!(b.stage1_calls.lock().unwrap()[0].2);
        assert!(b.stage2_calls.lock().unwrap()[0].2);
    }

    #[tokio::test]
    async fn stage2_chunks_are_forwarded() {
        let b = happy();
        let events = run(&b, &TagStores::default(), false).await;
        let texts: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                TagEvent::Stage2 { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, chunks3());
    }

    #[tokio::test]
    async fn unknown_candidate_ids_are_dropped() {
        let naming = json!({ "good": [{ "id": "g9", "name": "不存在的", "desc": "x" }, { "id": "g1", "name": "雕花匠", "desc": "y" }],
                             "bad": [{ "id": "b1", "name": "暮气", "desc": "z" }] }).to_string();
        let b = fake(vec![Ok(stage1_output())], vec![Ok(vec![naming])]);
        let events = run(&b, &TagStores::default(), false).await;
        let r = done(&events);
        assert_eq!((r.good.len(), r.bad.len(), r.dropped_count), (1, 1, 1));
        assert_eq!(
            r.bad[0].condition["refresh"],
            json!({ "type": "streak", "min": 3, "kind": "loss" })
        );
    }

    #[tokio::test]
    async fn model_args_are_pinned() {
        let b = happy();
        run(&b, &TagStores::default(), false).await;
        assert_eq!(
            *b.model_calls.lock().unwrap(),
            vec![("tagSuggest".to_string(), "qwen-plus".to_string(), false)]
        );
    }

    #[tokio::test]
    async fn incomplete_custom_endpoint_errors() {
        let mut b = happy();
        b.target = None;
        let events = run(&b, &TagStores::default(), false).await;
        assert_eq!(
            events,
            vec![TagEvent::Error {
                message: CUSTOM_ENDPOINT_INCOMPLETE.into(),
                parse_error: false
            }]
        );
        assert!(b.stage1_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn puuid_failure_is_error() {
        let mut b = happy();
        b.puuid = Err("客户端未登录".into());
        let events = run(&b, &TagStores::default(), false).await;
        assert_eq!(
            events,
            vec![TagEvent::Error {
                message: "客户端未登录".into(),
                parse_error: false
            }]
        );
    }

    // ---- 取消与通道断开（每条都对应一道防线，见 Step 5 的变异验证） ----

    #[tokio::test]
    async fn pre_cancelled_request_emits_nothing() {
        let (cancel, _reg) = register_stream("tags-test-pre-cancel");
        cancel_stream("tags-test-pre-cancel");
        let b = happy();
        let stores = TagStores::default();
        let (events, _) = run_with(&b, &stores, &req(false), &cancel, usize::MAX).await;
        assert!(events.is_empty());
        assert!(b.model_calls.lock().unwrap().is_empty());
        assert_nothing_written(&stores);
    }

    #[tokio::test]
    async fn cancel_after_stage1_stream_emits_nothing() {
        let (cancel, _reg) = register_stream("tags-test-cancel-s1");
        let mut b = happy();
        b.cancel_at = Some((1, 1));
        b.cancel_id = "tags-test-cancel-s1".into();
        let stores = TagStores::default();
        let (events, _) = run_with(&b, &stores, &req(false), &cancel, usize::MAX).await;
        assert!(events.is_empty(), "取消后不得推 stage1Done：{events:?}");
        assert!(b.stage2_calls.lock().unwrap().is_empty());
        assert_nothing_written(&stores);
    }

    #[tokio::test]
    async fn cancel_mid_stage2_stops_forwarding_and_writes_nothing() {
        let (cancel, _reg) = register_stream("tags-test-cancel-s2");
        let mut b = happy();
        b.cancel_at = Some((2, 1));
        b.cancel_id = "tags-test-cancel-s2".into();
        let stores = TagStores::default();
        let (events, _) = run_with(&b, &stores, &req(false), &cancel, usize::MAX).await;
        assert_eq!(kinds(&events), vec!["stage1Done", "stage2"]);
        assert_nothing_written(&stores);
    }

    #[tokio::test]
    async fn cancel_after_last_stage2_chunk_emits_no_done() {
        let (cancel, _reg) = register_stream("tags-test-cancel-last");
        let mut b = happy();
        b.cancel_at = Some((2, 3));
        b.cancel_id = "tags-test-cancel-last".into();
        let stores = TagStores::default();
        let (events, _) = run_with(&b, &stores, &req(false), &cancel, usize::MAX).await;
        assert_eq!(
            kinds(&events),
            vec!["stage1Done", "stage2", "stage2", "stage2"]
        );
        assert_nothing_written(&stores);
    }

    #[tokio::test]
    async fn closed_channel_at_stage1_done_skips_stage2() {
        let b = happy();
        let stores = TagStores::default();
        let (events, attempts) =
            run_with(&b, &stores, &req(false), &CancelSignal::never(), 0).await;
        assert!(events.is_empty());
        assert_eq!(attempts, 1);
        assert!(
            b.stage2_calls.lock().unwrap().is_empty(),
            "通道断了就不该再调阶段 2"
        );
        assert_nothing_written(&stores);
    }

    #[tokio::test]
    async fn closed_channel_mid_stage2_aborts_stream() {
        let b = happy();
        let stores = TagStores::default();
        let (events, attempts) =
            run_with(&b, &stores, &req(false), &CancelSignal::never(), 2).await;
        assert_eq!(kinds(&events), vec!["stage1Done", "stage2"]);
        assert_eq!(attempts, 3, "断开后不得再尝试推任何事件");
        assert_eq!(*b.aborted.lock().unwrap(), vec!["tags-test".to_string()]);
        assert_nothing_written(&stores);
    }

    #[tokio::test]
    async fn closed_channel_at_done_writes_no_cache() {
        let b = happy();
        let stores = TagStores::default();
        let (events, _) = run_with(&b, &stores, &req(false), &CancelSignal::never(), 4).await;
        assert_eq!(
            kinds(&events),
            vec!["stage1Done", "stage2", "stage2", "stage2"]
        );
        assert_nothing_written(&stores);
    }

    // ---- 采用标记与事件形状 ----

    #[tokio::test]
    async fn mark_adopted_flips_flag_in_cache() {
        let stores = TagStores::default();
        let events = run(&happy(), &stores, false).await;
        let id = done(&events).good[0].id.clone();
        assert!(stores.mark_adopted(&id));
        let cached = stores.cached("me").unwrap();
        assert_eq!(cached.good[0].adopted, Some(true));
        assert_eq!(cached.good[1].adopted, None);
        assert!(!stores.mark_adopted("no-such-id"));
    }

    #[test]
    fn events_serialize_camel_case() {
        assert_eq!(
            serde_json::to_value(TagEvent::Stage1Done).unwrap(),
            json!({ "kind": "stage1Done" })
        );
        assert_eq!(
            serde_json::to_value(TagEvent::Stage2 { text: "a".into() }).unwrap(),
            json!({ "kind": "stage2", "text": "a" })
        );
        assert_eq!(
            serde_json::to_value(TagEvent::Insufficient { game_count: 3 }).unwrap(),
            json!({ "kind": "insufficient", "gameCount": 3 })
        );
        assert_eq!(
            serde_json::to_value(TagEvent::Error {
                message: "x".into(),
                parse_error: true
            })
            .unwrap(),
            json!({ "kind": "error", "message": "x", "parseError": true })
        );
        let r = TagSuggestResult {
            good: vec![TagSuggestion {
                id: "i".into(),
                name: "n".into(),
                desc: "d".into(),
                good: true,
                enabled: true,
                condition: json!({ "type": "currentQueue", "ids": [420] }),
                is_default: false,
                adopted: None,
            }],
            bad: vec![],
            dropped_count: 1,
            generated_at: "t".into(),
        };
        assert_eq!(
            serde_json::to_value(TagEvent::Done {
                suggestions: r,
                cached: false
            })
            .unwrap(),
            json!({ "kind": "done", "cached": false, "suggestions": { "good": [{ "id": "i", "name": "n", "desc": "d", "good": true,
                "enabled": true, "condition": { "type": "currentQueue", "ids": [420] }, "isDefault": false }],
                "bad": [], "droppedCount": 1, "generatedAt": "t" } })
        );
    }
}
