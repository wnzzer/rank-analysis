//! # 局内 / 选人 AI 分析（子项目 3c-1：TS `services/ai/prompts/` + `index.ts` 分析函数迁 Rust）
//!
//! 设计见 `docs/superpowers/specs/2026-12-11-ai-game-rust-design.md`。
//!
//! - `prompt`：局内整队 / 选人期提示词与共用片段
//! - `synthetic`：合成会话构造器（单测与对拍共用）
//! - `io`：生产 IO 后端
//! - `parity`：与 TS 黄金逐字对拍（黄金冻结为回归基线，决定 12）
//!
//! 编排 [`run_game_ai`]：取会话 → 判分支 → 取齐外部数据 → 拼提示词 → 场景模型 → 流式（每块清洗）→
//! `content`… + 恰好一个终止事件（`done` / `error`）；取消与通道断开时不发终止事件。

pub mod io;
pub mod parity;
pub mod prompt;
pub mod synthetic;

use std::collections::HashMap;

use futures::future::{join_all, BoxFuture};
use serde::{Deserialize, Serialize};

use crate::ai_model::CUSTOM_ENDPOINT_INCOMPLETE;
use crate::ai_review::grounding::{clean_report, CleanContext};
use crate::command::ai::{AiError, CancelSignal, ChatTarget};
use crate::command::session::SessionData;
use crate::fandom::patch_notes::ChampionPatchNote;
use crate::opgg::data::{ChampionMeta, LaneCounter};
use prompt::champ_select::build_champ_select_prompt;
use prompt::team::build_team_prompt;
use prompt::{OpggMode, PromptData, GAME_SYSTEM_PROMPT};

// 以下四个常量是 TS `resolveModel('inGame' | 'champSelect', DEFAULT_MODEL)` 的调用点参数（决定 10），
// 由单测 `model_args_are_pinned_per_branch` 与对拍黄金的 `modelCall` 钉住。

/// 局内分析的模型场景
pub const IN_GAME_SCENE: &str = "inGame";
/// 选人分析的模型场景
pub const CHAMP_SELECT_SCENE: &str = "champSelect";
/// 兜底模型（TS `DEFAULT_MODEL` = `BUILTIN_DEFAULT_MODEL`）
pub const GAME_AI_FALLBACK: &str = crate::ai_config::DEFAULT_MODEL;
/// 不是「只认场景覆盖」（TS 不传第三个参数）
pub const GAME_AI_SCENE_ONLY: bool = false;

/// 拿不到会话（不在选人 / 对局中）
pub const NOT_IN_GAME: &str = "当前不在对局中";
/// 模型给了空错误文本时的兜底（TS `mapStreamEvent`）
pub const EMPTY_ERROR_FALLBACK: &str = "AI 请求失败";

/// `analyze_game_ai` 的请求；会话由 Rust 自取，前端只给请求 ID（`cancel_ai_stream` 用）
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct GameAiRequest {
    pub request_id: String,
}

/// 经 Channel 推给前端的事件；每请求恰好一个终止事件（`Done` / `Error`），取消时没有
///
/// 隐私：`Error.message` 可能含服务端返回的错误文本，禁止写日志、禁止上报 Sentry（命令层 / 前端都要遵守）。
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum GameAiEvent {
    /// 清洗后的完整文本，每块推一次
    Content { markdown: String },
    /// 完成
    Done,
    /// 失败（原始原因；前端加「AI 分析出错: 」前缀）
    Error { message: String },
}

impl GameAiEvent {
    /// 事件类别（同序列化的 `kind`）
    pub fn kind(&self) -> &'static str {
        match self {
            GameAiEvent::Content { .. } => "content",
            GameAiEvent::Done => "done",
            GameAiEvent::Error { .. } => "error",
        }
    }
}

/// 分支：选人期走阵容分析，其余阶段走局内整队分析（同现 composable 按 `phase === 'ChampSelect'` 分流）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Branch {
    InGame,
    ChampSelect,
}

impl Branch {
    /// 按会话阶段判分支
    pub fn of(session: &SessionData) -> Self {
        if session.phase == "ChampSelect" {
            Branch::ChampSelect
        } else {
            Branch::InGame
        }
    }

    /// 模型场景（也是黄金里的 `branch` 写法）
    pub fn scene(self) -> &'static str {
        match self {
            Branch::InGame => IN_GAME_SCENE,
            Branch::ChampSelect => CHAMP_SELECT_SCENE,
        }
    }
}

/// 局内 / 选人分析需要的全部 IO（生产实现见 `io::AppGameBackend`，测试用假实现）
pub trait GameBackend: Send + Sync {
    /// 当前会话（对局页正在展示的那份）；不在选人 / 对局中为 `None`
    fn session<'a>(&'a self) -> BoxFuture<'a, Option<SessionData>>;
    /// 英雄中文名表（拉不到为空，名字退回 `英雄<id>`）
    fn champion_names(&self) -> HashMap<i64, String>;
    /// OP.GG 英雄元数据（不指定分路）；无数据为 `None`
    fn champion_meta<'a>(
        &'a self,
        mode: OpggMode,
        champion_id: i32,
    ) -> BoxFuture<'a, Option<ChampionMeta>>;
    /// OP.GG 对线克制（只含 `ids` 中有数据的英雄）
    fn lane_counters<'a>(
        &'a self,
        mode: OpggMode,
        ids: &'a [i32],
    ) -> BoxFuture<'a, HashMap<i32, Vec<LaneCounter>>>;
    /// 本版本改动；无改动 / 拉取失败为 `None`
    fn patch_note<'a>(&'a self, champion_id: i32) -> BoxFuture<'a, Option<ChampionPatchNote>>;
    /// puuid → 备注速览；隐私开关关闭为 `None`（读取失败当作无备注）
    fn note_briefs<'a>(&'a self) -> BoxFuture<'a, Option<HashMap<String, String>>>;
    /// 场景模型（参数见 [`IN_GAME_SCENE`] 等）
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
    /// 中断该请求在飞的模型流（前端通道已断时调用）
    fn abort_stream(&self, request_id: &str);
}

/// 会话里所有 `championId > 0` 的英雄（去重，保持出现顺序）
pub fn session_champion_ids(session: &SessionData) -> Vec<i32> {
    let mut ids: Vec<i32> = Vec::new();
    for st in &session.subteams {
        for p in &st.players {
            if p.champion_id > 0 && !ids.contains(&p.champion_id) {
                ids.push(p.champion_id);
            }
        }
    }
    ids
}

/// 一次取齐提示词要用的外部数据（决定 7）：meta / 版本改动按英雄并发取；克制只在 ranked 取；
/// 备注只在局内分支读
pub async fn gather_prompt_data(
    session: &SessionData,
    branch: Branch,
    mode: OpggMode,
    backend: &dyn GameBackend,
) -> PromptData {
    let ids = session_champion_ids(session);
    // 克制只在 ranked 且我方已有英雄时取（同 TS：没有我方英雄就不会用到克制提示）
    let my_ids = my_champion_ids(session);
    let want_counters = mode == OpggMode::Ranked && !my_ids.is_empty();
    let want_notes = branch == Branch::InGame;
    // 四类数据互相独立，并发取
    let (metas, counters, patch_notes, note_briefs) = futures::join!(
        async {
            join_all(ids.iter().map(|&id| backend.champion_meta(mode, id)))
                .await
                .into_iter()
                .zip(&ids)
                .filter_map(|(m, &id)| m.map(|m| (id, m)))
                .collect::<HashMap<i32, ChampionMeta>>()
        },
        async {
            if want_counters {
                backend.lane_counters(mode, &ids).await
            } else {
                HashMap::new()
            }
        },
        async {
            join_all(ids.iter().map(|&id| backend.patch_note(id)))
                .await
                .into_iter()
                .zip(&ids)
                .filter_map(|(n, &id)| n.map(|n| (id, n)))
                .collect::<HashMap<i32, ChampionPatchNote>>()
        },
        async {
            if want_notes {
                backend.note_briefs().await
            } else {
                None
            }
        },
    );
    PromptData {
        names: backend.champion_names(),
        metas,
        counters,
        patch_notes,
        note_briefs,
    }
}

/// 我方队伍里已选定（`championId > 0`）的英雄
fn my_champion_ids(session: &SessionData) -> Vec<i32> {
    session
        .subteams
        .iter()
        .filter(|s| s.subteam_id == session.my_subteam_id)
        .flat_map(|s| s.players.iter())
        .map(|p| p.champion_id)
        .filter(|id| *id > 0)
        .collect()
}

/// 一次局内 / 选人 AI 分析
///
/// # 行为（与 TS `analyzeGameWithAIStream` / `analyzeChampSelectWithAIStream` + composable 渲染一致）
/// - 拿不到会话或 phase 为空：`error`「当前不在对局中」，不调模型
/// - `content`：累计原文经 `clean_report`（无额外材料）后的完整文本，空块不推
/// - 恰好一个终止事件：成功 `done`；失败 `error`（空原因 → 「AI 请求失败」）
/// - 取消：每个等待点后检查，取消后不再发任何事件
/// - `emit` 返回 false（通道已断）：中断模型流（`abort_stream`），不发终止事件
pub async fn run_game_ai(
    request_id: &str,
    backend: &dyn GameBackend,
    cancel: &CancelSignal,
    emit: &mut (dyn FnMut(GameAiEvent) -> bool + Send),
) {
    let session = backend.session().await.filter(|s| !s.phase.is_empty());
    if cancel.is_cancelled() {
        return;
    }
    let Some(session) = session else {
        let _ = emit(GameAiEvent::Error {
            message: NOT_IN_GAME.to_string(),
        });
        return;
    };
    let branch = Branch::of(&session);
    let mode = OpggMode::from_queue_id(session.queue_id);
    let data = gather_prompt_data(&session, branch, mode, backend).await;
    if cancel.is_cancelled() {
        return;
    }
    let user = match branch {
        Branch::InGame => build_team_prompt(&session, Some(mode), &data),
        Branch::ChampSelect => build_champ_select_prompt(&session, mode, &data),
    };
    let model = backend
        .resolve_model(branch.scene(), GAME_AI_FALLBACK, GAME_AI_SCENE_ONLY)
        .await;
    if cancel.is_cancelled() {
        return;
    }
    let target = backend.resolve_target(&model).await;
    if cancel.is_cancelled() {
        return;
    }
    let Some(target) = target else {
        let _ = emit(GameAiEvent::Error {
            message: CUSTOM_ENDPOINT_INCOMPLETE.to_string(),
        });
        return;
    };

    let ctx = CleanContext::default();
    let mut raw = String::new();
    let mut alive = true;
    let result = {
        let mut on_chunk = |c: &str| {
            if c.is_empty() {
                return;
            }
            raw.push_str(c);
            if alive && !cancel.is_cancelled() {
                alive = emit(GameAiEvent::Content {
                    markdown: clean_report(&raw, &ctx),
                });
                if !alive {
                    // 通道已断：中断 HTTP 流，别让模型白跑到结束
                    backend.abort_stream(request_id);
                }
            }
        };
        backend
            .stream(&target, GAME_SYSTEM_PROMPT, &user, cancel, &mut on_chunk)
            .await
    };
    if !alive || cancel.is_cancelled() {
        return;
    }
    match result {
        Ok(_) => {
            let _ = emit(GameAiEvent::Done);
        }
        Err(AiError::Cancelled) => {}
        Err(AiError::Failed(message)) | Err(AiError::Rejected(message)) => {
            let message = if message.is_empty() {
                EMPTY_ERROR_FALLBACK.to_string()
            } else {
                message
            };
            let _ = emit(GameAiEvent::Error { message });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_game::synthetic::{champ_select, player, session};
    use crate::command::ai::{cancel_stream, register_stream, Provider};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    struct Fake {
        session: Option<SessionData>,
        chunks: Vec<String>,
        fail: Option<AiError>,
        target: Option<ChatTarget>,
        briefs: Option<HashMap<String, String>>,
        model_args: Mutex<Vec<(String, String, bool)>>,
        /// (模型, 系统提示词, 用户提示词)
        calls: Mutex<Vec<(String, String, String)>>,
        meta_calls: Mutex<Vec<(OpggMode, i32)>>,
        counter_calls: Mutex<Vec<Vec<i32>>>,
        patch_calls: Mutex<Vec<i32>>,
        note_calls: AtomicUsize,
        aborts: Mutex<Vec<String>>,
        aborted: AtomicBool,
        /// 假流无视取消与中断（模拟取消落在流返回之前）
        ignore_cancel: bool,
        target_calls: AtomicUsize,
        /// (阶段, 请求 ID)：在该后端调用内触发取消
        cancel_at: Option<(&'static str, &'static str)>,
    }

    impl Fake {
        fn hit(&self, stage: &str) {
            if let Some((s, id)) = self.cancel_at {
                if s == stage {
                    cancel_stream(id);
                }
            }
        }

        fn new(session: Option<SessionData>, chunks: &[&str]) -> Self {
            Fake {
                session,
                chunks: chunks.iter().map(|s| s.to_string()).collect(),
                fail: None,
                target: Some(ChatTarget {
                    provider: Provider::DashScope,
                    model: "m1".into(),
                    api_key: None,
                    base_url: None,
                }),
                briefs: None,
                model_args: Mutex::new(Vec::new()),
                calls: Mutex::new(Vec::new()),
                meta_calls: Mutex::new(Vec::new()),
                counter_calls: Mutex::new(Vec::new()),
                patch_calls: Mutex::new(Vec::new()),
                note_calls: AtomicUsize::new(0),
                aborts: Mutex::new(Vec::new()),
                aborted: AtomicBool::new(false),
                ignore_cancel: false,
                target_calls: AtomicUsize::new(0),
                cancel_at: None,
            }
        }
    }

    impl GameBackend for Fake {
        fn session<'a>(&'a self) -> BoxFuture<'a, Option<SessionData>> {
            self.hit("session");
            Box::pin(async move { self.session.clone() })
        }
        fn champion_names(&self) -> HashMap<i64, String> {
            HashMap::from([(103, "阿狸".to_string()), (157, "疾风剑豪".to_string())])
        }
        fn champion_meta<'a>(
            &'a self,
            mode: OpggMode,
            champion_id: i32,
        ) -> BoxFuture<'a, Option<ChampionMeta>> {
            self.hit("meta");
            self.meta_calls.lock().unwrap().push((mode, champion_id));
            Box::pin(async { None })
        }
        fn lane_counters<'a>(
            &'a self,
            _mode: OpggMode,
            ids: &'a [i32],
        ) -> BoxFuture<'a, HashMap<i32, Vec<LaneCounter>>> {
            self.counter_calls.lock().unwrap().push(ids.to_vec());
            Box::pin(async { HashMap::new() })
        }
        fn patch_note<'a>(&'a self, champion_id: i32) -> BoxFuture<'a, Option<ChampionPatchNote>> {
            self.patch_calls.lock().unwrap().push(champion_id);
            Box::pin(async { None })
        }
        fn note_briefs<'a>(&'a self) -> BoxFuture<'a, Option<HashMap<String, String>>> {
            self.note_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { self.briefs.clone() })
        }
        fn resolve_model<'a>(
            &'a self,
            scene: &'a str,
            fallback: &'a str,
            scene_only: bool,
        ) -> BoxFuture<'a, String> {
            self.model_args
                .lock()
                .unwrap()
                .push((scene.into(), fallback.into(), scene_only));
            self.hit("model");
            Box::pin(async { "m1".to_string() })
        }
        fn resolve_target<'a>(&'a self, _model: &'a str) -> BoxFuture<'a, Option<ChatTarget>> {
            self.hit("target");
            self.target_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { self.target.clone() })
        }
        fn stream<'a>(
            &'a self,
            target: &'a ChatTarget,
            system: &'a str,
            user: &'a str,
            cancel: &'a CancelSignal,
            on_chunk: &'a mut (dyn FnMut(&str) + Send),
        ) -> BoxFuture<'a, Result<String, AiError>> {
            self.calls
                .lock()
                .unwrap()
                .push((target.model.clone(), system.into(), user.into()));
            Box::pin(async move {
                let mut full = String::new();
                for c in &self.chunks {
                    if !self.ignore_cancel
                        && (cancel.is_cancelled() || self.aborted.load(Ordering::SeqCst))
                    {
                        return Err(AiError::Cancelled);
                    }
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
    }

    fn in_game() -> SessionData {
        session(
            "InProgress",
            420,
            "单双排位",
            "CLASSIC",
            1,
            vec![
                (
                    1,
                    vec![player("我方甲", "p1", 103), player("我方乙", "p2", 0)],
                ),
                (
                    2,
                    vec![player("敌方甲", "e1", 157), player("敌方乙", "e2", 103)],
                ),
            ],
        )
    }

    fn champ_select_session() -> SessionData {
        let mut s = in_game();
        s.phase = "ChampSelect".into();
        s.champ_select = Some(champ_select("picking", &[], &[]));
        s
    }

    async fn run(b: &Fake, cancel: &CancelSignal) -> Vec<GameAiEvent> {
        let mut events = Vec::new();
        let mut emit = |e: GameAiEvent| {
            events.push(e);
            true
        };
        run_game_ai("r", b, cancel, &mut emit).await;
        events
    }

    fn kinds(events: &[GameAiEvent]) -> Vec<&'static str> {
        events.iter().map(GameAiEvent::kind).collect()
    }

    fn terminal_count(events: &[GameAiEvent]) -> usize {
        events
            .iter()
            .filter(|e| matches!(e, GameAiEvent::Done | GameAiEvent::Error { .. }))
            .count()
    }

    const OUT: &[&str] = &["## 结论\n", "", "- 张三：总分 -0.2。补刀差 39。"];

    #[tokio::test]
    async fn not_in_game_errors_without_model_call() {
        for s in [None, Some(SessionData::default())] {
            let b = Fake::new(s, OUT);
            let events = run(&b, &CancelSignal::never()).await;
            assert_eq!(
                events,
                vec![GameAiEvent::Error {
                    message: NOT_IN_GAME.to_string()
                }]
            );
            assert!(b.model_args.lock().unwrap().is_empty());
            assert!(b.calls.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn in_game_streams_cleaned_content_then_single_done() {
        let b = Fake::new(Some(in_game()), OUT);
        let events = run(&b, &CancelSignal::never()).await;
        assert_eq!(
            kinds(&events),
            vec!["content", "content", "done"],
            "空块不推"
        );
        let full = "## 结论\n- 张三：总分 -0.2。补刀差 39。";
        assert_eq!(
            events[1],
            GameAiEvent::Content {
                markdown: clean_report(full, &CleanContext::default())
            }
        );
        match &events[1] {
            GameAiEvent::Content { markdown } => assert!(!markdown.contains("总分")),
            e => panic!("{e:?}"),
        }
        assert_eq!(terminal_count(&events), 1);
    }

    #[tokio::test]
    async fn model_args_are_pinned_per_branch() {
        let b = Fake::new(Some(in_game()), OUT);
        run(&b, &CancelSignal::never()).await;
        assert_eq!(
            *b.model_args.lock().unwrap(),
            vec![(
                "inGame".to_string(),
                "deepseek-v4.1-flash-1017".to_string(),
                false
            )]
        );
        let (model, system, user) = b.calls.lock().unwrap()[0].clone();
        assert_eq!(model, "m1");
        assert_eq!(system, GAME_SYSTEM_PROMPT);
        assert!(user.starts_with("你是LOL资深分析师，请从以下三个维度"));

        let b = Fake::new(Some(champ_select_session()), OUT);
        run(&b, &CancelSignal::never()).await;
        assert_eq!(
            *b.model_args.lock().unwrap(),
            vec![(
                "champSelect".to_string(),
                "deepseek-v4.1-flash-1017".to_string(),
                false
            )]
        );
        assert!(b.calls.lock().unwrap()[0]
            .2
            .starts_with("你是LOL资深分析师，现在是选人阶段"));
    }

    #[tokio::test]
    async fn notes_are_read_only_for_in_game_branch() {
        let mut b = Fake::new(Some(in_game()), OUT);
        b.briefs = Some(HashMap::from([(
            "p1".to_string(),
            "[拉黑] 演员".to_string(),
        )]));
        run(&b, &CancelSignal::never()).await;
        assert_eq!(b.note_calls.load(Ordering::SeqCst), 1);
        assert!(b.calls.lock().unwrap()[0]
            .2
            .contains("\"userNote\":\"[拉黑] 演员\""));

        let mut b = Fake::new(Some(champ_select_session()), OUT);
        b.briefs = Some(HashMap::from([(
            "p1".to_string(),
            "[拉黑] 演员".to_string(),
        )]));
        run(&b, &CancelSignal::never()).await;
        assert_eq!(
            b.note_calls.load(Ordering::SeqCst),
            0,
            "选人分支不读备注（同 TS）"
        );
    }

    #[tokio::test]
    async fn gathers_each_unique_champion_once_and_counters_only_in_ranked() {
        let b = Fake::new(Some(in_game()), OUT);
        run(&b, &CancelSignal::never()).await;
        assert_eq!(session_champion_ids(&in_game()), vec![103, 157]);
        assert_eq!(
            *b.meta_calls.lock().unwrap(),
            vec![(OpggMode::Ranked, 103), (OpggMode::Ranked, 157)]
        );
        assert_eq!(*b.counter_calls.lock().unwrap(), vec![vec![103, 157]]);
        assert_eq!(*b.patch_calls.lock().unwrap(), vec![103, 157]);

        let mut aram = in_game();
        aram.queue_id = 450;
        let b = Fake::new(Some(aram), OUT);
        run(&b, &CancelSignal::never()).await;
        assert!(b.counter_calls.lock().unwrap().is_empty(), "aram 不取克制");
        assert_eq!(b.meta_calls.lock().unwrap()[0].0, OpggMode::Aram);
    }

    #[tokio::test]
    async fn stream_failure_emits_single_error_with_reason() {
        let mut b = Fake::new(Some(in_game()), &["## 结论\n半截"]);
        b.fail = Some(AiError::Failed("首响应超时或为空（20s 内无数据）".into()));
        let events = run(&b, &CancelSignal::never()).await;
        assert_eq!(kinds(&events), vec!["content", "error"]);
        assert_eq!(
            events[1],
            GameAiEvent::Error {
                message: "首响应超时或为空（20s 内无数据）".into()
            }
        );
    }

    #[tokio::test]
    async fn empty_or_rejected_errors_follow_ts_text() {
        let mut b = Fake::new(Some(in_game()), &[]);
        b.fail = Some(AiError::Failed(String::new()));
        assert_eq!(
            run(&b, &CancelSignal::never()).await,
            vec![GameAiEvent::Error {
                message: EMPTY_ERROR_FALLBACK.into()
            }]
        );
        let mut b = Fake::new(Some(in_game()), &[]);
        b.fail = Some(AiError::Rejected("Invalid API key: x".into()));
        assert_eq!(
            run(&b, &CancelSignal::never()).await,
            vec![GameAiEvent::Error {
                message: "Invalid API key: x".into()
            }]
        );
    }

    #[tokio::test]
    async fn incomplete_custom_endpoint_errors_without_stream() {
        let mut b = Fake::new(Some(in_game()), OUT);
        b.target = None;
        let events = run(&b, &CancelSignal::never()).await;
        assert_eq!(
            events,
            vec![GameAiEvent::Error {
                message: crate::ai_model::CUSTOM_ENDPOINT_INCOMPLETE.into()
            }]
        );
        assert!(b.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn cancel_mid_stream_emits_no_terminal() {
        let b = Fake::new(Some(in_game()), OUT);
        let (cancel, _reg) = register_stream("t-game-cancel");
        let mut events = Vec::new();
        let mut emit = |e: GameAiEvent| {
            if e.kind() == "content" {
                cancel_stream("t-game-cancel");
            }
            events.push(e);
            true
        };
        run_game_ai("t-game-cancel", &b, &cancel, &mut emit).await;
        assert_eq!(terminal_count(&events), 0);
        assert_eq!(kinds(&events), vec!["content"]);
    }

    #[tokio::test]
    async fn cancelled_before_start_emits_nothing() {
        let b = Fake::new(Some(in_game()), OUT);
        let (cancel, _reg) = register_stream("t-game-precancel");
        cancel_stream("t-game-precancel");
        let mut events = Vec::new();
        let mut emit = |e: GameAiEvent| {
            events.push(e);
            true
        };
        run_game_ai("t-game-precancel", &b, &cancel, &mut emit).await;
        assert!(events.is_empty());
        assert!(b.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn closed_channel_aborts_stream_without_terminal() {
        let b = Fake::new(Some(in_game()), OUT);
        let mut n = 0;
        let mut emit = |_e: GameAiEvent| {
            n += 1;
            false
        };
        run_game_ai("r-closed", &b, &CancelSignal::never(), &mut emit).await;
        assert_eq!(n, 1, "通道断开后不再发任何事件");
        assert_eq!(*b.aborts.lock().unwrap(), vec!["r-closed".to_string()]);
    }

    /// 取消落在流返回之前：假流无视取消，返回 Ok / Failed，也不能发终止事件
    async fn cancel_then_stream_returns(fail: Option<AiError>, tag: &str) {
        let mut b = Fake::new(Some(in_game()), OUT);
        b.ignore_cancel = true;
        b.fail = fail;
        let (cancel, _reg) = register_stream(tag);
        let mut events = Vec::new();
        let mut emit = |e: GameAiEvent| {
            if e.kind() == "content" {
                cancel_stream(tag);
            }
            events.push(e);
            true
        };
        run_game_ai(tag, &b, &cancel, &mut emit).await;
        assert_eq!(terminal_count(&events), 0, "{:?}", kinds(&events));
        assert_eq!(kinds(&events), vec!["content"], "取消后不再推内容");
    }

    #[tokio::test]
    async fn cancel_then_stream_ok_emits_no_done() {
        cancel_then_stream_returns(None, "t-game-cancel-ok").await;
    }

    #[tokio::test]
    async fn cancel_then_stream_failed_emits_no_error() {
        cancel_then_stream_returns(Some(AiError::Failed("x".into())), "t-game-cancel-failed").await;
    }

    #[tokio::test]
    async fn closed_channel_with_stream_ignoring_abort_emits_nothing_more() {
        let mut b = Fake::new(Some(in_game()), OUT);
        b.ignore_cancel = true;
        let mut events = Vec::new();
        let mut emit = |e: GameAiEvent| {
            events.push(e);
            false
        };
        run_game_ai("r-closed-ok", &b, &CancelSignal::never(), &mut emit).await;
        assert_eq!(events.len(), 1, "{:?}", kinds(&events));
        assert_eq!(*b.aborts.lock().unwrap(), vec!["r-closed-ok".to_string()]);
    }

    /// 取消落在某个后端调用内：之后不得发任何事件，也不得继续调模型
    async fn cancel_inside(stage: &'static str, tag: &'static str) {
        let mut b = Fake::new(Some(in_game()), OUT);
        b.cancel_at = Some((stage, tag));
        let (cancel, _reg) = register_stream(tag);
        let mut events = Vec::new();
        let mut emit = |e: GameAiEvent| {
            events.push(e);
            true
        };
        run_game_ai(tag, &b, &cancel, &mut emit).await;
        assert!(events.is_empty(), "{stage}: {:?}", kinds(&events));
        assert!(b.calls.lock().unwrap().is_empty(), "{stage}: 不应调模型");
    }

    #[tokio::test]
    async fn cancel_inside_session_emits_nothing() {
        cancel_inside("session", "t-game-in-session").await;
    }

    #[tokio::test]
    async fn cancel_inside_gather_emits_nothing() {
        cancel_inside("meta", "t-game-in-gather").await;
    }

    #[tokio::test]
    async fn cancel_inside_resolve_model_emits_nothing() {
        cancel_inside("model", "t-game-in-model").await;
    }

    #[tokio::test]
    async fn cancel_inside_resolve_target_emits_nothing() {
        cancel_inside("target", "t-game-in-target").await;
    }

    #[tokio::test]
    async fn cancel_inside_session_without_session_emits_no_error() {
        let mut b = Fake::new(None, OUT);
        b.cancel_at = Some(("session", "t-game-in-session-none"));
        let (cancel, _reg) = register_stream("t-game-in-session-none");
        let mut events = Vec::new();
        let mut emit = |e: GameAiEvent| {
            events.push(e);
            true
        };
        run_game_ai("t-game-in-session-none", &b, &cancel, &mut emit).await;
        assert!(events.is_empty(), "{:?}", kinds(&events));
    }

    #[tokio::test]
    async fn cancel_stops_before_later_backend_calls() {
        // 数据取齐中取消：不再解析模型
        let mut b = Fake::new(Some(in_game()), OUT);
        b.cancel_at = Some(("meta", "t-game-skip-model"));
        let (cancel, _reg) = register_stream("t-game-skip-model");
        let mut emit = |_e: GameAiEvent| true;
        run_game_ai("t-game-skip-model", &b, &cancel, &mut emit).await;
        assert!(b.model_args.lock().unwrap().is_empty());
        // 解析模型中取消：不再解析接入点
        let mut b = Fake::new(Some(in_game()), OUT);
        b.cancel_at = Some(("model", "t-game-skip-target"));
        let (cancel, _reg) = register_stream("t-game-skip-target");
        let mut emit = |_e: GameAiEvent| true;
        run_game_ai("t-game-skip-target", &b, &cancel, &mut emit).await;
        assert_eq!(b.target_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn counters_not_fetched_without_my_champions() {
        let mut s = in_game();
        for st in s.subteams.iter_mut().filter(|st| st.subteam_id == 1) {
            for p in &mut st.players {
                p.champion_id = 0;
            }
        }
        let b = Fake::new(Some(s), OUT);
        run(&b, &CancelSignal::never()).await;
        assert!(b.counter_calls.lock().unwrap().is_empty());
        assert!(
            !b.meta_calls.lock().unwrap().is_empty(),
            "meta 仍按敌方英雄取"
        );
    }

    #[test]
    fn events_serialize_with_camel_case_kind() {
        assert_eq!(
            serde_json::to_string(&GameAiEvent::Done).unwrap(),
            r#"{"kind":"done"}"#
        );
        assert_eq!(
            serde_json::to_string(&GameAiEvent::Content {
                markdown: "a".into()
            })
            .unwrap(),
            r#"{"kind":"content","markdown":"a"}"#
        );
        assert_eq!(
            serde_json::to_string(&GameAiEvent::Error {
                message: "x".into()
            })
            .unwrap(),
            r#"{"kind":"error","message":"x"}"#
        );
        let req: GameAiRequest = serde_json::from_str(r#"{"requestId":"q"}"#).unwrap();
        assert_eq!(req.request_id, "q");
    }
}
