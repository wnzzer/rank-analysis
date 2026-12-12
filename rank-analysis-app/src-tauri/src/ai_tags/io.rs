//! # 标签建议的生产 IO
//!
//! puuid / 战绩 / 队列直调 Rust 函数（与前端原 `invoke` 同一入口），模型走 3b-1 的 `stream_chat`。
//! 隐私：不打日志（提示词含战绩与名字，错误原样回前端）。

use futures::future::BoxFuture;
use serde_json::Value;

use super::{TagBackend, MAX_GAMES_FETCHED};
use crate::ai_model::{resolve_chat_target, resolve_scene_model, JSON_RESPONSE_FORMAT};
use crate::ai_search::date::{iso_timestamp, now_ms};
use crate::ai_search::prompt::ModeEntry;
use crate::command::ai::{
    cancel_stream, stream_chat, AiError, CancelSignal, ChatOptions, ChatTarget,
};
use crate::command::config::get_game_modes;

/// 随机抽样种子，取值范围同 TS `Math.floor(Math.random() * 2147483647)`
pub fn random_seed() -> u32 {
    let b = uuid::Uuid::new_v4().into_bytes();
    u32::from_le_bytes([b[0], b[1], b[2], b[3]]) % 2_147_483_647
}

/// 战绩 JSON → 对局数组（TS `resp.games?.games ?? []`）
pub fn games_of(history: &Value) -> Vec<Value> {
    history
        .get("games")
        .and_then(|g| g.get("games"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// 生产后端
pub struct AppTagBackend;

impl TagBackend for AppTagBackend {
    fn my_puuid<'a>(&'a self) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async { crate::command::get_my_summoner().await.map(|s| s.puuid) })
    }

    fn recent_games<'a>(&'a self, puuid: &'a str) -> BoxFuture<'a, Result<Vec<Value>, String>> {
        Box::pin(async move {
            let mh = crate::command::match_history::get_match_history_by_puuid(
                puuid.to_string(),
                0,
                MAX_GAMES_FETCHED - 1,
            )
            .await?;
            let v = serde_json::to_value(&mh).map_err(|e| e.to_string())?;
            Ok(games_of(&v))
        })
    }

    fn queue_modes(&self) -> Vec<ModeEntry> {
        get_game_modes()
            .into_iter()
            .map(|m| ModeEntry {
                label: m.label,
                value: i64::from(m.value),
            })
            .collect()
    }

    fn vocab_seeds(&self) -> (u32, u32) {
        (random_seed(), random_seed())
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
        json: bool,
        cancel: &'a CancelSignal,
        on_chunk: &'a mut (dyn FnMut(&str) + Send),
    ) -> BoxFuture<'a, Result<String, AiError>> {
        Box::pin(async move {
            let opts = ChatOptions {
                response_format: json.then(|| JSON_RESPONSE_FORMAT.to_string()),
                cancel: cancel.clone(),
                ..Default::default()
            };
            stream_chat(target, system, user, &opts, on_chunk).await
        })
    }

    fn abort_stream(&self, request_id: &str) {
        cancel_stream(request_id);
    }

    fn new_id(&self) -> String {
        uuid::Uuid::new_v4().to_string()
    }

    fn now_iso(&self) -> String {
        iso_timestamp(now_ms())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn abort_stream_delegates_to_cancel_stream() {
        let (cancel, _reg) = crate::command::ai::register_stream("tags-io-test-abort");
        assert!(!cancel.is_cancelled());
        AppTagBackend.abort_stream("tags-io-test-abort");
        assert!(cancel.is_cancelled());
        AppTagBackend.abort_stream("tags-io-test-unknown");
    }

    #[test]
    fn random_seed_stays_in_ts_range() {
        for _ in 0..1000 {
            assert!(random_seed() < 2_147_483_647);
        }
    }

    #[test]
    fn games_of_reads_nested_array() {
        assert_eq!(
            games_of(&json!({ "games": { "games": [{ "a": 1 }] } })),
            vec![json!({ "a": 1 })]
        );
        assert!(games_of(&json!({ "games": {} })).is_empty());
        assert!(games_of(&json!(null)).is_empty());
    }
}
