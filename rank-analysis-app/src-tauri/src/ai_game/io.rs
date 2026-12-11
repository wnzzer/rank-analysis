//! # 局内 / 选人分析的生产 IO 后端
//!
//! 会话读 `session_mirror`；OP.GG 直接读 `AppState.opgg_cache`（省一次 IPC，同 `get_champion_meta` /
//! `get_lane_counters` 的查表逻辑）；版本改动调 `get_champion_patch_note`（patch 号取 ranked 快照，
//! 同 TS `getCurrentPatch`）；备注与 AI 复盘共用 `load_note_briefs`。
//! 各项 IO 失败一律降级为空（同 TS），日志不含提示词、输出、名字等个人数据。

use std::collections::HashMap;
use std::sync::Arc;

use futures::future::BoxFuture;
use moka::future::Cache;

use super::prompt::OpggMode;
use super::GameBackend;
use crate::ai_model::{resolve_chat_target, resolve_scene_model};
use crate::ai_review::io::load_note_briefs;
use crate::command::ai::{
    cancel_stream, stream_chat, AiError, CancelSignal, ChatOptions, ChatTarget,
};
use crate::command::opgg::{collect_counters, select_meta};
use crate::command::session::SessionData;
use crate::fandom::patch_notes::ChampionPatchNote;
use crate::opgg::data::{ChampionMeta, LaneCounter, OpggSnapshot};

/// 生产后端；`opgg` 为 `AppState.opgg_cache` 的克隆（moka 句柄，廉价）
pub struct AppGameBackend {
    pub opgg: Cache<String, Arc<OpggSnapshot>>,
}

impl GameBackend for AppGameBackend {
    fn session<'a>(&'a self) -> BoxFuture<'a, Option<SessionData>> {
        Box::pin(async { crate::command::session_mirror::snapshot() })
    }

    fn champion_names(&self) -> HashMap<i64, String> {
        crate::command::config::get_champion_options()
            .map(|opts| opts.into_iter().map(|o| (o.value, o.label)).collect())
            .unwrap_or_default()
    }

    fn champion_meta<'a>(
        &'a self,
        mode: OpggMode,
        champion_id: i32,
    ) -> BoxFuture<'a, Option<ChampionMeta>> {
        Box::pin(async move {
            let snap = self.opgg.get(mode.as_str()).await?;
            select_meta(&snap, champion_id, None)
        })
    }

    fn lane_counters<'a>(
        &'a self,
        mode: OpggMode,
        ids: &'a [i32],
    ) -> BoxFuture<'a, HashMap<i32, Vec<LaneCounter>>> {
        Box::pin(async move {
            match self.opgg.get(mode.as_str()).await {
                Some(snap) => collect_counters(&snap, ids),
                None => HashMap::new(),
            }
        })
    }

    fn patch_note<'a>(&'a self, champion_id: i32) -> BoxFuture<'a, Option<ChampionPatchNote>> {
        Box::pin(async move {
            // patch 号只给 Wiki 兜底用；没有 ranked 快照时传空串，CN 源仍可用
            let patch = self
                .opgg
                .get("ranked")
                .await
                .map(|s| s.patch.clone())
                .unwrap_or_default();
            crate::command::fandom::get_champion_patch_note(i64::from(champion_id), patch)
                .await
                .ok()
                .flatten()
        })
    }

    fn note_briefs<'a>(&'a self) -> BoxFuture<'a, Option<HashMap<String, String>>> {
        Box::pin(load_note_briefs())
    }

    fn resolve_model<'a>(
        &'a self,
        scene: &'a str,
        fallback: &'a str,
        scene_only: bool,
    ) -> BoxFuture<'a, String> {
        Box::pin(resolve_scene_model(scene, fallback, scene_only))
    }

    fn resolve_target<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Option<ChatTarget>> {
        Box::pin(resolve_chat_target(Some(model)))
    }

    fn stream<'a>(
        &'a self,
        target: &'a ChatTarget,
        system: &'a str,
        user: &'a str,
        cancel: &'a CancelSignal,
        on_chunk: &'a mut (dyn FnMut(&str) + Send),
    ) -> BoxFuture<'a, Result<String, AiError>> {
        Box::pin(async move {
            let opts = ChatOptions {
                cancel: cancel.clone(),
                ..Default::default()
            };
            stream_chat(target, system, user, &opts, on_chunk).await
        })
    }

    fn abort_stream(&self, request_id: &str) {
        cancel_stream(request_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_game::synthetic::{counter, meta, player, session};
    use crate::command::session_mirror::{apply_session, test_guard, SyncMode};

    async fn backend_with_ranked_snapshot() -> AppGameBackend {
        let cache: Cache<String, Arc<OpggSnapshot>> = Cache::builder().build();
        let snap = OpggSnapshot {
            mode: "ranked".into(),
            tier: "emerald_plus".into(),
            patch: "26.24".into(),
            fetched_at: 0,
            champions: HashMap::from([(157, vec![meta(157, "MIDDLE", 4, 0.48)])]),
            counters: HashMap::from([
                (157, vec![counter(103, "MIDDLE", 0.45, 1200)]),
                (64, vec![]),
            ]),
        };
        cache.insert("ranked".to_string(), Arc::new(snap)).await;
        AppGameBackend { opgg: cache }
    }

    #[tokio::test]
    async fn opgg_lookups_read_the_mode_snapshot() {
        let b = backend_with_ranked_snapshot().await;
        assert_eq!(
            b.champion_meta(OpggMode::Ranked, 157).await.unwrap().tier,
            4
        );
        assert!(
            b.champion_meta(OpggMode::Aram, 157).await.is_none(),
            "aram 快照不存在"
        );
        assert!(b.champion_meta(OpggMode::Ranked, 1).await.is_none());
        let c = b.lane_counters(OpggMode::Ranked, &[157, 1]).await;
        assert_eq!(c.keys().copied().collect::<Vec<_>>(), vec![157]);
        assert!(b.lane_counters(OpggMode::Aram, &[157]).await.is_empty());
    }

    #[test]
    fn session_reads_the_mirror() {
        // 守卫不能跨 await 持有（clippy await_holding_lock），故同步测试 + block_on
        let b = futures::executor::block_on(backend_with_ranked_snapshot());
        let _g = test_guard();
        apply_session(
            &session(
                "InProgress",
                420,
                "单双排位",
                "CLASSIC",
                1,
                vec![(1, vec![player("镜像甲", "syn-m1", 103)])],
            ),
            SyncMode::Full,
        );
        let s = futures::executor::block_on(b.session()).expect("镜像已有会话");
        assert_eq!(s.phase, "InProgress");
    }

    #[tokio::test]
    async fn abort_stream_cancels_the_registered_request() {
        let b = backend_with_ranked_snapshot().await;
        let (cancel, _reg) = crate::command::ai::register_stream("ai-game-io-abort");
        assert!(!cancel.is_cancelled());
        b.abort_stream("ai-game-io-abort");
        assert!(cancel.is_cancelled());
    }
}
