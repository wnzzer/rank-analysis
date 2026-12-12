//! # AI 复盘（子项目 3b-1：TS `services/ai/matchDetail/` 迁 Rust）
//!
//! 设计见 `docs/superpowers/specs/2026-12-04-ai-review-rust-design.md`。
//!
//! - `grounding`：数字白名单、后处理、张冠李戴、兜底文案
//! - `prompt`：评分归因骨架、人话评分、事实卡、整局 / 单人提示词、近期画像与备注
//! - `cache`：复盘文本缓存（app 数据目录 JSON，100 条 LRU）
//! - `io`：生产 IO 后端
//! - `parity`：与 TS 黄金逐字对拍（子项目 2 删除）
//! - `eval`：离线评测（3b-2：TS `scripts/ai-eval/` 迁 Rust；程序在 `examples/ai_eval_*`）

pub mod cache;
pub mod eval;
pub mod grounding;
pub mod io;
pub mod parity;
pub mod prompt;

use std::collections::HashMap;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::ai_model::CUSTOM_ENDPOINT_INCOMPLETE;
use crate::command::ai::{AiError, CancelSignal, ChatTarget};
use crate::lcu::api::match_history::Game;
use crate::lcu::api::timeline::SlimTimeline;
use crate::match_analysis::input::LcuGame;
use crate::match_analysis::mode::ModeKind;
use crate::match_analysis::scoring::baseline::{ScoringData, DEFAULT_SCORING_DATA};
use crate::match_analysis::timeline::{visible_cards, ReviewMode, TimelineCard};
use crate::match_analysis::{analyze_with_data, from_lcu, NameTable};
use grounding::fallback::render_fallback_critique;
use grounding::misattribution::{build_entity_facts, MisattributionMaterial};
use grounding::postprocess::SectionVerdict;
use grounding::{clean_report, extract_numbers, CleanContext};
use prompt::attribution::{build_scored_attribution, label_str, Attribution};
use prompt::profile::{inject_note_briefs, profile_requests, ProfileRequest, RecentProfile};
use prompt::{build_user_prompt, PromptMaterial, STAGE2_SYSTEM_PROMPT};

/// 低于该时长（秒）视为重开局，不做 AI 复盘（同 TS `REMAKE_MAX_SECONDS`，两边需同步）
pub const REMAKE_MAX_SECONDS: i64 = 300;

/// 重开局的固定文案
pub const REMAKE_MARKDOWN: &str =
    "## 一句话定论\n本局为重开局(时长不足 5 分钟),没有可分析的对局数据,AI 复盘跳过。";

// 以下三个常量是 TS `matchDetail/index.ts` 里 `resolveModel('matchCritique', STAGE2_MODEL)` 的调用点参数，
// 固定为字面量（不读 TS 文件）；与 TS 的对账在 `src/services/ai/__tests__/modelConfig.spec.ts`
// （`AI_SCENES` 的 matchCritique 项、`STAGE2_MODEL`、`BUILTIN_DEFAULT_MODEL`），改这里要同步改那边。

/// 复盘点评的模型场景（TS `resolveModel('matchCritique', STAGE2_MODEL)` 的第一个参数）
pub const MATCH_CRITIQUE_SCENE: &str = "matchCritique";

/// 复盘点评的兜底模型（TS `STAGE2_MODEL`，与 `BUILTIN_DEFAULT_MODEL` 同值）
pub const MATCH_CRITIQUE_FALLBACK: &str = "deepseek-v4.1-flash-1017";

/// 复盘点评不是「只认场景覆盖」的场景（TS 不传第三个参数）
pub const MATCH_CRITIQUE_SCENE_ONLY: bool = false;

/// 快照没有玩家时的错误（同 TS）
pub const NO_PLAYERS_ERROR: &str = "no players in snapshot";

/// 复盘模式参数
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReviewModeArg {
    Overview,
    Player,
}

/// `analyze_match_ai` 的请求
///
/// - `game`: 前端已持有的 LCU `Game`（原样 JSON；画像请求按 TS 的 JSON 读法从它构造）
/// - `mode`: 缺省为整局；单人需带 `participant_id`
/// - `request_id`: 前端生成，`cancel_ai_stream` 用它取消
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeRequest {
    pub game: serde_json::Value,
    #[serde(default)]
    pub mode: Option<ReviewModeArg>,
    #[serde(default)]
    pub participant_id: Option<i64>,
    pub request_id: String,
}

/// 时间线拉取状态（同 TS `TimelineStatus`）
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TimelineStatus {
    Ok,
    Disabled,
    Unavailable,
}

/// 经 Channel 推给前端的事件；每请求恰好一个终止事件（`Done` / `Fallback` / `Error`），取消时没有
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ReviewEvent {
    /// 模型可见的时间线卡片（引用角标用）与拉取状态
    Cards {
        cards: Option<Vec<TimelineCard>>,
        status: TimelineStatus,
    },
    /// 评分归因
    Attribution { attribution: Attribution },
    /// 实体事实（张冠李戴材料）
    Entities { material: MisattributionMaterial },
    /// 清洗后的完整文本，每块推一次
    Content { markdown: String },
    /// 完成；`cached` 为命中缓存
    Done { cached: bool },
    /// 模型失败时的兜底全文与失败原因
    Fallback { markdown: String, reason: String },
    /// 无法复盘（数据解析失败 / 没有玩家）
    Error { message: String },
}

impl ReviewEvent {
    /// 事件类别（同序列化的 `kind`）
    pub fn kind(&self) -> &'static str {
        match self {
            ReviewEvent::Cards { .. } => "cards",
            ReviewEvent::Attribution { .. } => "attribution",
            ReviewEvent::Entities { .. } => "entities",
            ReviewEvent::Content { .. } => "content",
            ReviewEvent::Done { .. } => "done",
            ReviewEvent::Fallback { .. } => "fallback",
            ReviewEvent::Error { .. } => "error",
        }
    }
}

/// 复盘需要的全部 IO（生产实现见 `io::AppBackend`，测试用假实现）
pub trait ReviewBackend: Send + Sync {
    /// 拉时间线（未 remap）与状态；只在时长 ≥ 300 秒且地图为 11 / 12 时调用
    fn timeline<'a>(
        &'a self,
        game: &'a LcuGame,
    ) -> BoxFuture<'a, (Option<SlimTimeline>, TimelineStatus)>;
    /// 英雄中文名表（拉不到为空，名字退回 `英雄<id>`）
    fn champion_names(&self) -> HashMap<i64, String>;
    /// 每个请求的近期画像（失败为 `None`）
    fn profiles<'a>(
        &'a self,
        requests: &'a [ProfileRequest],
    ) -> BoxFuture<'a, HashMap<String, Option<RecentProfile>>>;
    /// puuid → 备注速览；隐私开关关闭为 `None`
    fn note_briefs<'a>(&'a self) -> BoxFuture<'a, Option<HashMap<String, String>>>;
    /// 场景模型（参数由编排层按 TS `resolveModel('matchCritique', STAGE2_MODEL)` 传入，见 [`MATCH_CRITIQUE_SCENE`] 等）
    fn resolve_model<'a>(
        &'a self,
        scene: &'a str,
        fallback: &'a str,
        scene_only: bool,
    ) -> BoxFuture<'a, String>;
    /// 接入点；自定义接入点没配完为 `None`
    fn resolve_target<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Option<ChatTarget>>;
    /// 流式调用模型
    fn stream<'a>(
        &'a self,
        target: &'a ChatTarget,
        system: &'a str,
        user: &'a str,
        cancel: &'a CancelSignal,
        on_chunk: &'a mut (dyn FnMut(&str) + Send),
    ) -> BoxFuture<'a, Result<String, AiError>>;
    /// 中断该请求在飞的模型流（前端通道已断时调用；生产实现 = `cancel_stream(request_id)`）
    fn abort_stream(&self, request_id: &str);
    /// 读缓存（原始模型输出）
    fn cache_read(&self, key: &str) -> Option<String>;
    /// 写缓存
    fn cache_write(&self, key: &str, markdown: &str);
}

fn cache_scope(game: &LcuGame) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut scope = DefaultHasher::new();
    game.platform_id.hash(&mut scope);
    game.queried_puuid()
        .map(str::to_owned)
        .unwrap_or_else(|| game.current_player_key())
        .hash(&mut scope);
    format!("{}_{:016x}", game.game_id, scope.finish())
}

fn cache_key(
    scope: String,
    mode_kind: &str,
    participant_id: Option<i64>,
    has_timeline: bool,
    model: &str,
) -> String {
    let p = participant_id.map(|p| format!("_p{p}")).unwrap_or_default();
    let tl = if has_timeline { "_tl" } else { "" };
    format!("ai_match_detail_stage3_{scope}_{mode_kind}{p}{tl}_{model}")
}

fn mode_kind_str(kind: ModeKind) -> &'static str {
    match kind {
        ModeKind::Ranked => "ranked",
        ModeKind::Aram => "aram",
        ModeKind::Augment => "augment",
        ModeKind::Unknown => "unknown",
    }
}

/// 一次 AI 复盘：时间线 → 画像 / 备注 → 快照与评分 → 归因 → 提示词 → 缓存 → 流式（逐块清洗）→ 写缓存。
///
/// # 行为（与 TS `analyzeMatchDetailWithAIStream` + `analyzeMatchDetail` + composable 渲染一致）
/// - 时长 < 300 秒：固定文案 + `done`，不拉时间线、不调模型
/// - 时间线只在时长 ≥ 300 且地图 11 / 12 时拉；否则状态 `disabled`
/// - 事件顺序：`cards` → `attribution` → `entities` → `content`… → 恰好一个终止事件
/// - 缓存命中（非空串）：一次 `content` + `done { cached: true }`
/// - 模型失败 / 自定义接入点没配完：`fallback`（半截原文 + 兜底模板，整体清洗），不写缓存
/// - 取消或 `emit` 返回 false（通道已断）：立即停止，不发终止事件、不写缓存
pub async fn run_review(
    req: &AnalyzeRequest,
    backend: &dyn ReviewBackend,
    cancel: &CancelSignal,
    emit: &mut (dyn FnMut(ReviewEvent) -> bool + Send),
) {
    run_review_with_data(req, backend, cancel, emit, &DEFAULT_SCORING_DATA).await;
}

/// [`run_review`] 的实体：评分数据只有 `data` 这一个句柄，分析与归因共用它（阈值必须与评分同源）
async fn run_review_with_data(
    req: &AnalyzeRequest,
    backend: &dyn ReviewBackend,
    cancel: &CancelSignal,
    emit: &mut (dyn FnMut(ReviewEvent) -> bool + Send),
    data: &ScoringData,
) {
    let game: LcuGame = match serde_json::from_value(req.game.clone()) {
        Ok(g) => g,
        Err(_) => {
            emit(ReviewEvent::Error {
                // 不带 serde 错误文本：它可能引用玩家名等原文
                message: "对局数据无法解析".to_string(),
            });
            return;
        }
    };
    let mode = req.mode.unwrap_or(ReviewModeArg::Overview);
    let review_mode = if mode == ReviewModeArg::Player {
        ReviewMode::Player
    } else {
        ReviewMode::Overview
    };
    let is_player = mode == ReviewModeArg::Player && req.participant_id.is_some();

    let want_timeline = game.game_duration >= REMAKE_MAX_SECONDS && matches!(game.map_id, 11 | 12);
    let (slim, status) = if want_timeline {
        backend.timeline(&game).await
    } else {
        (None, TimelineStatus::Disabled)
    };
    if cancel.is_cancelled() {
        return;
    }
    if game.game_duration < REMAKE_MAX_SECONDS {
        // 重开局：1 分钟的对局也能让模型一本正经硬编，不如不写
        let _ = emit(ReviewEvent::Cards {
            cards: None,
            status,
        }) && emit(ReviewEvent::Content {
            markdown: clean_report(REMAKE_MARKDOWN, &CleanContext::default()),
        }) && emit(ReviewEvent::Done { cached: false });
        return;
    }

    let names = NameTable::new(backend.champion_names());
    // 画像请求必须读 Rust 序列化后的 `Game`（前端实际看到的形状）：其 `participantIdentities`
    // 不含 `participantId`，请求恒为空——TS 既有缺陷，按计划决定 9 复刻、不修
    let requests = serde_json::from_value::<Game>(req.game.clone())
        .ok()
        .and_then(|g| serde_json::to_value(&g).ok())
        .map(|v| profile_requests(&v))
        .unwrap_or_default();
    let by_puuid = if requests.is_empty() {
        HashMap::new()
    } else {
        backend.profiles(&requests).await
    };
    let briefs = backend.note_briefs().await;
    let by_puuid = inject_note_briefs(by_puuid, briefs.as_ref());
    if cancel.is_cancelled() {
        return;
    }

    let input = from_lcu(&game, slim.as_ref(), &names, game.queried_puuid());
    let analysis = analyze_with_data(&input, data);
    if analysis.snapshot.players.is_empty() {
        if cancel.is_cancelled() {
            return;
        }
        let _ = emit(ReviewEvent::Cards {
            cards: None,
            status,
        }) && emit(ReviewEvent::Error {
            message: NO_PLAYERS_ERROR.to_string(),
        });
        return;
    }
    // 标签 / 名单 / 证据由评分确定，模型只写措辞
    let attribution = build_scored_attribution(&analysis, data);
    // 可见卡片依赖 winReason 里引用的编号，故在归因之后
    let visible: Option<Vec<TimelineCard>> = analysis.timeline.as_ref().map(|t| {
        visible_cards(
            &t.cards,
            review_mode,
            req.participant_id,
            Some(&attribution.win_reason),
        )
        .into_iter()
        .cloned()
        .collect()
    });
    let material = MisattributionMaterial {
        players: build_entity_facts(&analysis.snapshot, analysis.timeline.as_ref()),
        subject_id: if is_player { req.participant_id } else { None },
    };
    // 每个事件前都查取消：取消之后不再发任何事件
    if cancel.is_cancelled() {
        return;
    }
    if !(emit(ReviewEvent::Cards {
        cards: visible.clone(),
        status,
    }) && !cancel.is_cancelled()
        && emit(ReviewEvent::Attribution {
            attribution: attribution.clone(),
        })
        && !cancel.is_cancelled()
        && emit(ReviewEvent::Entities {
            material: material.clone(),
        }))
    {
        return;
    }

    let profiles: HashMap<i64, RecentProfile> = input
        .players
        .iter()
        .filter_map(|p| {
            by_puuid
                .get(&p.puuid)
                .cloned()
                .flatten()
                .map(|pr| (p.participant_id, pr))
        })
        .collect();
    let user = build_user_prompt(
        &attribution,
        &PromptMaterial {
            snapshot: &analysis.snapshot,
            timeline: analysis.timeline.as_ref(),
            profiles: &profiles,
        },
        review_mode,
        req.participant_id,
        &[],
    );
    let ctx = CleanContext {
        // 仅整局有人物章节，单人复盘是另一套模板，不参与重排
        verdicts: if mode == ReviewModeArg::Overview {
            attribution
                .verdicts
                .iter()
                .map(|v| SectionVerdict {
                    name: v.name.clone(),
                    label: label_str(v.label).to_string(),
                })
                .collect()
        } else {
            vec![]
        },
        // 两模式都做数字接地：prompt 里的数字就是模型可引用的全部数字
        allowed: extract_numbers(&user),
        cards: visible.unwrap_or_default(),
        entities: Some(material),
    };

    let model = backend
        .resolve_model(
            MATCH_CRITIQUE_SCENE,
            MATCH_CRITIQUE_FALLBACK,
            MATCH_CRITIQUE_SCENE_ONLY,
        )
        .await;
    if cancel.is_cancelled() {
        return;
    }
    let key = cache_key(
        cache_scope(&game),
        mode_kind_str(analysis.snapshot.mode_context.kind),
        if is_player { req.participant_id } else { None },
        analysis.timeline.is_some(),
        &model,
    );
    if let Some(cached) = backend.cache_read(&key).filter(|s| !s.is_empty()) {
        let _ = emit(ReviewEvent::Content {
            markdown: clean_report(&cached, &ctx),
        }) && emit(ReviewEvent::Done { cached: true });
        return;
    }

    let mut raw = String::new();
    let mut alive = true;
    let result = match backend.resolve_target(&model).await {
        None => Err(AiError::Failed(CUSTOM_ENDPOINT_INCOMPLETE.to_string())),
        Some(target) => {
            let mut on_chunk = |c: &str| {
                raw.push_str(c);
                if alive && !cancel.is_cancelled() {
                    alive = emit(ReviewEvent::Content {
                        markdown: clean_report(&raw, &ctx),
                    });
                    if !alive {
                        // 通道已断：中断 HTTP 流，别让模型白跑到结束
                        backend.abort_stream(&req.request_id);
                    }
                }
            };
            backend
                .stream(&target, STAGE2_SYSTEM_PROMPT, &user, cancel, &mut on_chunk)
                .await
        }
    };
    if !alive {
        return; // 前端通道已断：按取消处理
    }
    // 流可能在取消置位之后才返回 Ok / Failed（如取消落在最后一块之后）：取消优先，不发终止、不写缓存
    if cancel.is_cancelled() {
        return;
    }
    match result {
        Ok(text) => {
            if emit(ReviewEvent::Done { cached: false }) {
                backend.cache_write(&key, &text);
            }
        }
        Err(AiError::Cancelled) => {}
        Err(AiError::Failed(reason)) | Err(AiError::Rejected(reason)) => {
            // 与 TS 一致：兜底文案直接接在已收到的半截输出后面，整体再清洗
            let markdown = clean_report(
                &format!("{raw}{}", render_fallback_critique(&attribution)),
                &ctx,
            );
            let _ = emit(ReviewEvent::Fallback { markdown, reason });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    const FIXTURE: &str = include_str!("../../tests/fixtures/match-review/regression-a.json");

    fn fixture() -> (serde_json::Value, SlimTimeline) {
        let v: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
        (
            v["game"].clone(),
            serde_json::from_value(v["slim"].clone()).unwrap(),
        )
    }

    /// 假后端：时间线、模型流、缓存都可控；记录调用次数
    struct Fake {
        timeline: (Option<SlimTimeline>, TimelineStatus),
        chunks: Vec<String>,
        /// 流在发完 `chunks` 后返回的结果（None = 成功）
        fail: Option<AiError>,
        target: Option<ChatTarget>,
        cache: Mutex<HashMap<String, String>>,
        stream_calls: AtomicUsize,
        timeline_calls: AtomicUsize,
        profile_calls: AtomicUsize,
        /// 为 true 时假流不检查取消（模拟「取消落在流返回前」）
        ignore_cancel: bool,
        aborts: Mutex<Vec<String>>,
        aborted: std::sync::atomic::AtomicBool,
        chunks_sent: AtomicUsize,
        model_args: Mutex<Vec<(String, String, bool)>>,
    }

    impl Fake {
        fn new(timeline: Option<SlimTimeline>, status: TimelineStatus, chunks: &[&str]) -> Self {
            Fake {
                timeline: (timeline, status),
                chunks: chunks.iter().map(|s| s.to_string()).collect(),
                fail: None,
                target: Some(ChatTarget {
                    provider: crate::command::ai::Provider::DashScope,
                    model: "m1".into(),
                    api_key: None,
                    base_url: None,
                }),
                cache: Mutex::new(HashMap::new()),
                stream_calls: AtomicUsize::new(0),
                timeline_calls: AtomicUsize::new(0),
                profile_calls: AtomicUsize::new(0),
                ignore_cancel: false,
                aborts: Mutex::new(Vec::new()),
                aborted: std::sync::atomic::AtomicBool::new(false),
                chunks_sent: AtomicUsize::new(0),
                model_args: Mutex::new(Vec::new()),
            }
        }
    }

    impl ReviewBackend for Fake {
        fn timeline<'a>(
            &'a self,
            _game: &'a LcuGame,
        ) -> BoxFuture<'a, (Option<SlimTimeline>, TimelineStatus)> {
            self.timeline_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { self.timeline.clone() })
        }
        fn champion_names(&self) -> HashMap<i64, String> {
            HashMap::new()
        }
        fn profiles<'a>(
            &'a self,
            _r: &'a [ProfileRequest],
        ) -> BoxFuture<'a, HashMap<String, Option<RecentProfile>>> {
            self.profile_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { HashMap::new() })
        }
        fn note_briefs<'a>(&'a self) -> BoxFuture<'a, Option<HashMap<String, String>>> {
            Box::pin(async { None })
        }
        fn resolve_model<'a>(
            &'a self,
            scene: &'a str,
            fallback: &'a str,
            scene_only: bool,
        ) -> BoxFuture<'a, String> {
            self.model_args.lock().unwrap().push((
                scene.to_string(),
                fallback.to_string(),
                scene_only,
            ));
            Box::pin(async { "m1".to_string() })
        }
        fn resolve_target<'a>(&'a self, _model: &'a str) -> BoxFuture<'a, Option<ChatTarget>> {
            Box::pin(async move { self.target.clone() })
        }
        fn stream<'a>(
            &'a self,
            _t: &'a ChatTarget,
            system: &'a str,
            _user: &'a str,
            cancel: &'a CancelSignal,
            on_chunk: &'a mut (dyn FnMut(&str) + Send),
        ) -> BoxFuture<'a, Result<String, AiError>> {
            self.stream_calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(system, STAGE2_SYSTEM_PROMPT);
            Box::pin(async move {
                let mut full = String::new();
                for c in &self.chunks {
                    if (!self.ignore_cancel && cancel.is_cancelled())
                        || self.aborted.load(Ordering::SeqCst)
                    {
                        return Err(AiError::Cancelled);
                    }
                    self.chunks_sent.fetch_add(1, Ordering::SeqCst);
                    on_chunk(c);
                    full.push_str(c);
                }
                match &self.fail {
                    Some(e) => Err(e.clone()),
                    None => Ok(full),
                }
            })
        }
        fn abort_stream(&self, request_id: &str) {
            self.aborts.lock().unwrap().push(request_id.to_string());
            self.aborted.store(true, Ordering::SeqCst);
        }
        fn cache_read(&self, key: &str) -> Option<String> {
            self.cache.lock().unwrap().get(key).cloned()
        }
        fn cache_write(&self, key: &str, markdown: &str) {
            self.cache
                .lock()
                .unwrap()
                .insert(key.to_string(), markdown.to_string());
        }
    }

    fn request(game: serde_json::Value, mode: ReviewModeArg, pid: Option<i64>) -> AnalyzeRequest {
        AnalyzeRequest {
            game,
            mode: Some(mode),
            participant_id: pid,
            request_id: "r".into(),
        }
    }

    async fn run(req: &AnalyzeRequest, b: &Fake, cancel: &CancelSignal) -> Vec<ReviewEvent> {
        let mut events = Vec::new();
        let mut emit = |e: ReviewEvent| {
            events.push(e);
            true
        };
        run_review(req, b, cancel, &mut emit).await;
        events
    }

    fn kinds(events: &[ReviewEvent]) -> Vec<&'static str> {
        events.iter().map(ReviewEvent::kind).collect()
    }

    fn terminal_count(events: &[ReviewEvent]) -> usize {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    ReviewEvent::Done { .. }
                        | ReviewEvent::Fallback { .. }
                        | ReviewEvent::Error { .. }
                )
            })
            .count()
    }

    const OUT: &[&str] = &[
        "## 一句话定论\n蓝方赢了。",
        "凭空 98765 伤害。\n",
        "## 谁打得好\n- 无",
    ];

    #[tokio::test]
    async fn remake_short_circuits_without_model_or_timeline() {
        let (mut game, _) = fixture();
        game["gameDuration"] = serde_json::json!(200);
        let b = Fake::new(None, TimelineStatus::Ok, OUT);
        let events = run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(
            events,
            vec![
                ReviewEvent::Cards {
                    cards: None,
                    status: TimelineStatus::Disabled
                },
                ReviewEvent::Content {
                    markdown: REMAKE_MARKDOWN.to_string()
                },
                ReviewEvent::Done { cached: false },
            ]
        );
        assert_eq!(b.stream_calls.load(Ordering::SeqCst), 0);
        assert_eq!(b.timeline_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn overview_live_streams_cleaned_content_and_writes_raw_cache() {
        let (game, slim) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        let events = run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        let k = kinds(&events);
        assert_eq!(&k[..3], ["cards", "attribution", "entities"]);
        assert_eq!(k.iter().filter(|x| **x == "content").count(), OUT.len());
        assert_eq!(k.last(), Some(&"done"));
        assert_eq!(terminal_count(&events), 1);
        match &events[0] {
            ReviewEvent::Cards {
                cards: Some(c),
                status,
            } => assert!(!c.is_empty() && *status == TimelineStatus::Ok),
            e => panic!("首个事件应带卡片: {e:?}"),
        }
        // 流式期间任何一块都不暴露编造数字
        for e in &events {
            if let ReviewEvent::Content { markdown } = e {
                assert!(!markdown.contains("98765"), "{markdown}");
            }
        }
        assert_eq!(events.last(), Some(&ReviewEvent::Done { cached: false }));
        assert_eq!(b.stream_calls.load(Ordering::SeqCst), 1);
        let key = cache_key(game_id, "ranked", None, true, "m1");
        assert_eq!(b.cache_read(&key), Some(OUT.concat()), "缓存原始输出");
    }

    #[tokio::test]
    async fn second_open_hits_cache_without_model_call() {
        let (game, slim) = fixture();
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        let req = request(game, ReviewModeArg::Overview, None);
        let first = run(&req, &b, &CancelSignal::never()).await;
        let second = run(&req, &b, &CancelSignal::never()).await;
        assert_eq!(b.stream_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            kinds(&second),
            ["cards", "attribution", "entities", "content", "done"]
        );
        assert_eq!(second.last(), Some(&ReviewEvent::Done { cached: true }));
        assert_eq!(
            second[3],
            *first.iter().rev().find(|e| e.kind() == "content").unwrap(),
            "命中缓存的清洗结果与实时最后一块相同"
        );
        assert_eq!(first[1], second[1], "归因确定性");
    }

    #[tokio::test]
    async fn player_mode_uses_own_cache_key_and_subject() {
        let (game, slim) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        run(
            &request(game.clone(), ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        let events = run(
            &request(game, ReviewModeArg::Player, Some(4)),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(
            b.stream_calls.load(Ordering::SeqCst),
            2,
            "整局缓存不串到单人"
        );
        assert!(b
            .cache_read(&cache_key(game_id, "ranked", Some(4), true, "m1"))
            .is_some());
        match &events[2] {
            ReviewEvent::Entities { material } => assert_eq!(material.subject_id, Some(4)),
            e => panic!("{e:?}"),
        }
    }

    #[tokio::test]
    async fn stream_failure_falls_back_once_without_cache() {
        let (game, slim) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let mut b = Fake::new(Some(slim), TimelineStatus::Ok, &["## 一句话定论\n半截"]);
        b.fail = Some(AiError::Failed("首响应超时或为空（20s 内无数据）".into()));
        let events = run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(terminal_count(&events), 1);
        match events.last().unwrap() {
            ReviewEvent::Fallback { markdown, reason } => {
                assert!(
                    markdown.starts_with("## 一句话定论\n半截> Stage 2 AI 不可用"),
                    "{markdown}"
                );
                assert_eq!(reason, "首响应超时或为空（20s 内无数据）");
            }
            e => panic!("{e:?}"),
        }
        assert!(b
            .cache_read(&cache_key(game_id, "ranked", None, true, "m1"))
            .is_none());
    }

    #[tokio::test]
    async fn incomplete_custom_endpoint_falls_back_with_hint() {
        let (game, slim) = fixture();
        let mut b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        b.target = None;
        let events = run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert!(
            matches!(events.last(), Some(ReviewEvent::Fallback { reason, .. }) if reason == crate::ai_model::CUSTOM_ENDPOINT_INCOMPLETE)
        );
        assert_eq!(b.stream_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cancel_mid_stream_emits_no_terminal_and_no_cache() {
        let (game, slim) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        let (cancel, _reg) = crate::command::ai::register_stream("t-run-cancel");
        let req = request(game, ReviewModeArg::Overview, None);
        let mut events = Vec::new();
        let mut emit = |e: ReviewEvent| {
            if e.kind() == "content" {
                crate::command::ai::cancel_stream("t-run-cancel");
            }
            events.push(e);
            true
        };
        run_review(&req, &b, &cancel, &mut emit).await;
        assert_eq!(terminal_count(&events), 0);
        assert!(b
            .cache_read(&cache_key(game_id, "ranked", None, true, "m1"))
            .is_none());
    }

    #[tokio::test]
    async fn closed_channel_stops_like_cancel() {
        let (game, slim) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        let mut n = 0;
        let mut emit = |_e: ReviewEvent| {
            n += 1;
            n <= 3 // cards / attribution / entities 之后通道断开
        };
        run_review(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
            &mut emit,
        )
        .await;
        assert!(b
            .cache_read(&cache_key(game_id, "ranked", None, true, "m1"))
            .is_none());
    }

    #[tokio::test]
    async fn unavailable_timeline_reviews_end_of_game_data() {
        let (game, _) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let b = Fake::new(None, TimelineStatus::Unavailable, OUT);
        let events = run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(
            events[0],
            ReviewEvent::Cards {
                cards: None,
                status: TimelineStatus::Unavailable
            }
        );
        assert!(
            b.cache_read(&cache_key(game_id, "ranked", None, false, "m1"))
                .is_some(),
            "无时间线的键不带 _tl"
        );
    }

    #[tokio::test]
    async fn unsupported_map_skips_timeline_fetch() {
        let (mut game, _) = fixture();
        game["mapId"] = serde_json::json!(30);
        let b = Fake::new(None, TimelineStatus::Ok, OUT);
        let events = run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(b.timeline_calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            events[0],
            ReviewEvent::Cards {
                status: TimelineStatus::Disabled,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn empty_cached_text_counts_as_miss() {
        let (game, slim) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        b.cache_write(&cache_key(game_id, "ranked", None, true, "m1"), "");
        run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(b.stream_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn game_without_players_errors_once() {
        let game = serde_json::json!({ "gameId": 1, "gameDuration": 1800, "mapId": 11, "queueId": 420, "gameMode": "CLASSIC" });
        let b = Fake::new(None, TimelineStatus::Unavailable, OUT);
        let events = run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(
            events,
            vec![
                ReviewEvent::Cards {
                    cards: None,
                    status: TimelineStatus::Unavailable
                },
                ReviewEvent::Error {
                    message: NO_PLAYERS_ERROR.to_string()
                },
            ]
        );
    }

    #[tokio::test]
    async fn cancelled_game_without_players_emits_nothing() {
        let game = serde_json::json!({ "gameId": 1, "gameDuration": 1800, "mapId": 11, "queueId": 420, "gameMode": "CLASSIC" });
        let b = Fake::new(None, TimelineStatus::Unavailable, OUT);
        let (cancel, _reg) = crate::command::ai::register_stream("t-cancel-no-players");
        crate::command::ai::cancel_stream("t-cancel-no-players");
        let events = run(&request(game, ReviewModeArg::Overview, None), &b, &cancel).await;
        assert!(events.is_empty(), "{:?}", kinds(&events));
    }

    #[tokio::test]
    async fn production_shaped_game_requests_no_profiles() {
        // 计划决定 9：Rust 序列化的 Game 没有 identity.participantId，画像请求恒为空（既有缺陷，复刻不修）
        let (game, slim) = fixture();
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(b.profile_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn model_resolved_with_ts_match_critique_arguments() {
        let (game, slim) = fixture();
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        run(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
        )
        .await;
        let args = b.model_args.lock().unwrap().clone();
        assert_eq!(
            args,
            vec![(
                "matchCritique".to_string(),
                "deepseek-v4.1-flash-1017".to_string(),
                false
            )]
        );
    }

    /// 调用点参数固定为字面量；与 TS 的对账在 `modelConfig.spec.ts`
    #[test]
    fn match_critique_call_site_literals_are_pinned() {
        assert_eq!(MATCH_CRITIQUE_SCENE, "matchCritique");
        assert_eq!(MATCH_CRITIQUE_FALLBACK, "deepseek-v4.1-flash-1017");
        const { assert!(!MATCH_CRITIQUE_SCENE_ONLY) };
    }

    /// 取消落在流返回之前：假流无视取消，返回 Ok / Failed，也不能发终止事件或写缓存
    async fn cancel_then_stream_returns(fail: Option<AiError>, tag: &str) {
        let (game, slim) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let mut b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        b.ignore_cancel = true;
        b.fail = fail;
        let (cancel, _reg) = crate::command::ai::register_stream(tag);
        let req = request(game, ReviewModeArg::Overview, None);
        let mut events = Vec::new();
        let mut emit = |e: ReviewEvent| {
            if e.kind() == "content" {
                crate::command::ai::cancel_stream(tag);
            }
            events.push(e);
            true
        };
        run_review(&req, &b, &cancel, &mut emit).await;
        assert_eq!(terminal_count(&events), 0, "{:?}", kinds(&events));
        assert!(b
            .cache_read(&cache_key(game_id, "ranked", None, true, "m1"))
            .is_none());
    }

    #[tokio::test]
    async fn cancel_before_stream_ok_returns_no_done_and_no_cache() {
        cancel_then_stream_returns(None, "t-cancel-then-ok").await;
    }

    #[tokio::test]
    async fn cancel_before_stream_failed_returns_no_fallback() {
        cancel_then_stream_returns(Some(AiError::Failed("x".into())), "t-cancel-then-failed").await;
    }

    #[tokio::test]
    async fn closed_channel_mid_stream_aborts_model_stream() {
        let (game, slim) = fixture();
        let game_id = cache_scope(&serde_json::from_value(game.clone()).unwrap());
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        let mut n = 0;
        let mut emitted = Vec::new();
        let mut emit = |e: ReviewEvent| {
            n += 1;
            let ok = n <= 4; // cards / attribution / entities / 第一块 content 之后断开
            if ok {
                emitted.push(e.kind());
            }
            ok
        };
        run_review(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
            &mut emit,
        )
        .await;
        assert_eq!(emitted, ["cards", "attribution", "entities", "content"]);
        assert_eq!(*b.aborts.lock().unwrap(), ["r"]);
        // 第二块 content 发送失败即中断，第三块不再送出
        assert_eq!(b.chunks_sent.load(Ordering::SeqCst), 2);
        assert!(b
            .cache_read(&cache_key(game_id, "ranked", None, true, "m1"))
            .is_none());
    }

    #[tokio::test]
    async fn cancel_during_analysis_emits_nothing() {
        let (game, slim) = fixture();
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        let (cancel, _reg) = crate::command::ai::register_stream("t-cancel-analysis");
        crate::command::ai::cancel_stream("t-cancel-analysis");
        let events = run(&request(game, ReviewModeArg::Overview, None), &b, &cancel).await;
        assert!(events.is_empty(), "{:?}", kinds(&events));
    }

    #[tokio::test]
    async fn unparseable_game_error_is_generic() {
        let b = Fake::new(None, TimelineStatus::Unavailable, OUT);
        let events = run(
            &request(
                serde_json::json!({ "gameId": "不是数字-某玩家名" }),
                ReviewModeArg::Overview,
                None,
            ),
            &b,
            &CancelSignal::never(),
        )
        .await;
        assert_eq!(
            events,
            vec![ReviewEvent::Error {
                message: "对局数据无法解析".to_string()
            }]
        );
    }

    /// 归因与提示词必须出自同一份评分数据：换一份数据时，事件里的归因要等于「同一份数据」算出的归因，
    /// 而不是「分析用 A、归因用 B」之类的混搭
    #[tokio::test]
    async fn one_scoring_data_handle_feeds_analysis_and_attribution() {
        let (game, slim) = fixture();
        let mut other = DEFAULT_SCORING_DATA.clone();
        other.baseline.cells.clear();
        other.thresholds.cells.clear();
        let attribution_with = |analysis_data: &ScoringData, attribution_data: &ScoringData| {
            let g: LcuGame = serde_json::from_value(game.clone()).unwrap();
            let input = from_lcu(
                &g,
                Some(&slim),
                &NameTable::new(HashMap::new()),
                g.queried_puuid(),
            );
            let an = analyze_with_data(&input, analysis_data);
            build_scored_attribution(&an, attribution_data)
        };
        let default = &*DEFAULT_SCORING_DATA;
        let expected = attribution_with(&other, &other);
        // 敏感性：混搭与默认都必须和 expected 不同，否则这个测试验证不了任何事
        assert_ne!(
            expected,
            attribution_with(default, default),
            "换数据必须改变归因"
        );
        assert_ne!(
            expected,
            attribution_with(default, &other),
            "只换归因数据必须有差异"
        );
        assert_ne!(
            expected,
            attribution_with(&other, default),
            "只换分析数据必须有差异"
        );

        let b = Fake::new(Some(slim.clone()), TimelineStatus::Ok, OUT);
        let mut events = Vec::new();
        let mut emit = |e: ReviewEvent| {
            events.push(e);
            true
        };
        run_review_with_data(
            &request(game, ReviewModeArg::Overview, None),
            &b,
            &CancelSignal::never(),
            &mut emit,
            &other,
        )
        .await;
        match &events[1] {
            ReviewEvent::Attribution { attribution } => assert_eq!(*attribution, expected),
            e => panic!("{e:?}"),
        }
    }

    #[tokio::test]
    async fn no_content_event_after_cancel() {
        let (game, slim) = fixture();
        let b = Fake::new(Some(slim), TimelineStatus::Ok, OUT);
        let (cancel, _reg) = crate::command::ai::register_stream("t-run-no-content-after-cancel");
        let req = request(game, ReviewModeArg::Overview, None);
        let mut contents = 0;
        let mut emit = |e: ReviewEvent| {
            if e.kind() == "content" {
                contents += 1;
                crate::command::ai::cancel_stream("t-run-no-content-after-cancel");
            }
            true
        };
        run_review(&req, &b, &cancel, &mut emit).await;
        assert_eq!(contents, 1);
    }

    #[test]
    fn cache_is_scoped_to_region_and_viewer() {
        let (mut game, _) = fixture();
        let scope = |value: &serde_json::Value| {
            cache_scope(&serde_json::from_value(value.clone()).unwrap())
        };
        let initial = scope(&game);
        game["platformId"] = serde_json::json!("other-region");
        let other = scope(&game);
        assert_ne!(initial, other);
        game["participantIdentities"][0]["player"]["puuid"] = serde_json::json!("other-player");
        assert_ne!(scope(&game), other);
        assert!(!scope(&game).contains("other-player"));
    }

    #[test]
    fn cache_key_includes_mode_participant_timeline_and_model() {
        assert_eq!(
            cache_key("42".into(), "ranked", None, true, "m"),
            "ai_match_detail_stage3_42_ranked_tl_m"
        );
        assert_eq!(
            cache_key("42".into(), "aram", Some(3), false, "m"),
            "ai_match_detail_stage3_42_aram_p3_m"
        );
        assert_eq!(
            cache_key("42".into(), "ranked", Some(3), true, ""),
            "ai_match_detail_stage3_42_ranked_p3_tl_"
        );
    }

    #[test]
    fn events_serialize_with_kind_tag() {
        assert_eq!(
            serde_json::to_value(ReviewEvent::Done { cached: true }).unwrap(),
            serde_json::json!({ "kind": "done", "cached": true })
        );
        assert_eq!(
            serde_json::to_value(ReviewEvent::Cards {
                cards: None,
                status: TimelineStatus::Unavailable
            })
            .unwrap(),
            serde_json::json!({ "kind": "cards", "cards": null, "status": "unavailable" })
        );
        let req: AnalyzeRequest = serde_json::from_value(serde_json::json!({ "game": {}, "mode": "player", "participantId": 3, "requestId": "x" })).unwrap();
        assert_eq!(
            (req.mode, req.participant_id),
            (Some(ReviewModeArg::Player), Some(3))
        );
    }
}
