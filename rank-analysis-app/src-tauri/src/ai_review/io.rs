//! # AI 复盘的生产 IO（时间线、英雄名、近期画像、备注、模型解析、流式调用、缓存）
//!
//! 对应原 TS：`shared/timeline/fetch.ts`、`champion-names.ts`、`shared/recentProfile.batch.ts`、
//! `noteBrief.ts`、`modelConfig.resolveModel`、`stream.ts`、`stage2Cache.ts`。
//! 隐私：日志只记错误串，不记 prompt / 输出 / 备注 / 玩家名 / puuid / key。

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use futures::future::BoxFuture;
use serde_json::Value;

use super::cache::{now_ms, REVIEW_CACHE};
use super::prompt::profile::{
    build_recent_profile, note_briefs, raw_match_to_recent_game, ProfileCache, ProfileRequest,
    RecentGameRaw, RecentProfile,
};
use super::{ReviewBackend, TimelineStatus};
use crate::ai_model::{config_switch_on, config_value, resolve_chat_target, resolve_scene_model};
use crate::command::ai::{
    cancel_stream, stream_chat, AiError, CancelSignal, ChatOptions, ChatTarget,
};
use crate::lcu::api::timeline::SlimTimeline;
use crate::match_analysis::input::{LcuGame, NameTable};

/// 时间线记忆上限（同 TS `MEMO_LIMIT`）
pub const TIMELINE_MEMO_LIMIT: usize = 30;

/// gameId → 拉取结果（含失败），插入序淘汰最旧
#[derive(Default)]
pub struct TimelineMemo {
    entries: VecDeque<(i64, (Option<SlimTimeline>, TimelineStatus))>,
}

impl TimelineMemo {
    /// 命中
    pub fn get(&self, game_id: i64) -> Option<(Option<SlimTimeline>, TimelineStatus)> {
        self.entries
            .iter()
            .find(|(id, _)| *id == game_id)
            .map(|(_, r)| r.clone())
    }

    /// 写入；同局覆盖（位置不变），超限淘汰最旧
    pub fn put(&mut self, game_id: i64, result: (Option<SlimTimeline>, TimelineStatus)) {
        if let Some(e) = self.entries.iter_mut().find(|(id, _)| *id == game_id) {
            e.1 = result;
            return;
        }
        self.entries.push_back((game_id, result));
        while self.entries.len() > TIMELINE_MEMO_LIMIT {
            self.entries.pop_front();
        }
    }
}

static TIMELINE_MEMO: LazyLock<Mutex<TimelineMemo>> =
    LazyLock::new(|| Mutex::new(TimelineMemo::default()));
static PROFILE_CACHE: LazyLock<ProfileCache> = LazyLock::new(ProfileCache::default);

/// 战绩列表 JSON（`get_match_history_by_puuid` 返回给前端的形状）→ 该玩家的近期对局
fn recent_games(history: &Value, puuid: &str) -> Vec<RecentGameRaw> {
    history["games"]["games"]
        .as_array()
        .map(|gs| {
            gs.iter()
                .filter_map(|m| raw_match_to_recent_game(m, puuid))
                .collect()
        })
        .unwrap_or_default()
}

/// 拉一名玩家近 20 场战绩（0..=19）的 JSON；与前端 `invoke('get_match_history_by_puuid')` 同一入口
type HistoryFetch<'f> = dyn Fn(String) -> BoxFuture<'static, Result<Value, String>> + Sync + 'f;

/// 生产的战绩拉取
fn fetch_history(puuid: String) -> BoxFuture<'static, Result<Value, String>> {
    Box::pin(async move {
        let mh = crate::command::match_history::get_match_history_by_puuid(puuid, 0, 19).await?;
        serde_json::to_value(&mh).map_err(|e| e.to_string())
    })
}

/// 批量近期画像（TS `fetchBatchProfiles`）：命中缓存的直接用，其余并行拉取；
/// 单个失败只让该 puuid 为 `None`（不缓存、不影响其他）；成功的以批次开始时刻 `start` 写入缓存。
///
/// 返回值不含备注（注入是 [`ReviewBackend::note_briefs`] + `inject_note_briefs` 的职责）。
async fn fetch_profiles_with(
    requests: &[ProfileRequest],
    names: &NameTable,
    cache: &ProfileCache,
    start: Instant,
    fetch: &HistoryFetch<'_>,
) -> HashMap<String, Option<RecentProfile>> {
    let mut result: HashMap<String, Option<RecentProfile>> = HashMap::new();
    let mut to_fetch: Vec<&ProfileRequest> = Vec::new();
    for req in requests {
        match cache.get(&req.puuid, start) {
            Some(p) => {
                result.insert(req.puuid.clone(), Some(p));
            }
            None => to_fetch.push(req),
        }
    }
    let fetched = futures::future::join_all(to_fetch.iter().map(|req| async move {
        match fetch(req.puuid.clone()).await {
            Ok(history) => Some(build_recent_profile(
                &req.team_position,
                req.champion_id,
                &recent_games(&history, &req.puuid),
                names,
            )),
            Err(e) => {
                // 不带 puuid（TS 的 warn 带了，这里不抄）
                log::warn!("AI 复盘近期画像拉取失败: {e}");
                None
            }
        }
    }))
    .await;
    for (req, profile) in to_fetch.into_iter().zip(fetched) {
        if let Some(p) = &profile {
            cache.put(&req.puuid, p.clone(), start);
        }
        result.insert(req.puuid.clone(), profile);
    }
    result
}

/// 备注速览：隐私开关关闭为 `None`，否则按备注表生成（开关由调用方实时读，结果不缓存）
fn note_briefs_if(switch_on: bool, notes: &Value) -> Option<HashMap<String, String>> {
    switch_on.then(|| note_briefs(notes))
}

/// [`load_note_briefs`] 的纯逻辑：开关值按 TS `!== false`（缺失 / 非布尔视为开），
/// 关闭为 `None`；备注缺失当作无备注
fn note_briefs_from_config(
    switch: Option<&Value>,
    notes: Option<&Value>,
) -> Option<HashMap<String, String>> {
    let on = switch != Some(&Value::Bool(false));
    note_briefs_if(on, notes.unwrap_or(&Value::Null))
}

/// 备注速览（AI 复盘与局内分析共用）：隐私开关每次实时读（键不存在视为开），关闭为 `None`；
/// 备注读配置 `playerNotes`，读取失败当作无备注
pub async fn load_note_briefs() -> Option<HashMap<String, String>> {
    let switch = config_value("aiUsePlayerNotes").await;
    // 开关关闭时提前返回，不必再读备注配置（行为与纯逻辑一致，只省一次读取）
    if switch == Some(Value::Bool(false)) {
        return None;
    }
    let notes = config_value("playerNotes").await;
    note_briefs_from_config(switch.as_ref(), notes.as_ref())
}

/// 生产后端
pub struct AppBackend;

impl ReviewBackend for AppBackend {
    fn timeline<'a>(
        &'a self,
        game: &'a LcuGame,
    ) -> BoxFuture<'a, (Option<SlimTimeline>, TimelineStatus)> {
        Box::pin(async move {
            // 开关关闭（键不存在视为开）→ disabled，不记忆：用户可能随时打开
            if !config_switch_on("aiUseTimeline").await {
                return (None, TimelineStatus::Disabled);
            }
            if let Some(hit) = TIMELINE_MEMO
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(game.game_id)
            {
                return hit;
            }
            let result = if game.platform_id.is_empty() {
                (None, TimelineStatus::Unavailable)
            } else {
                // 与 get_match_timeline 同口径：每次真实拉取前无条件计一次（开关关闭 / 备忘命中不计）
                crate::observability::track_feature("match_timeline_fetch");
                match crate::lcu::api::timeline::fetch_game_timeline(
                    &game.platform_id,
                    game.game_id,
                )
                .await
                {
                    Ok(tl) => (Some(tl), TimelineStatus::Ok),
                    Err(e) => {
                        log::warn!("AI 复盘时间线不可用，按终局数据复盘: {e}");
                        (None, TimelineStatus::Unavailable)
                    }
                }
            };
            TIMELINE_MEMO
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .put(game.game_id, result.clone());
            result
        })
    }

    fn champion_names(&self) -> HashMap<i64, String> {
        crate::command::config::get_champion_options()
            .map(|opts| opts.into_iter().map(|o| (o.value, o.label)).collect())
            .unwrap_or_default()
    }

    fn profiles<'a>(
        &'a self,
        requests: &'a [ProfileRequest],
    ) -> BoxFuture<'a, HashMap<String, Option<RecentProfile>>> {
        Box::pin(async move {
            let names = NameTable::new(self.champion_names());
            fetch_profiles_with(
                requests,
                &names,
                &PROFILE_CACHE,
                Instant::now(),
                &fetch_history,
            )
            .await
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

    fn cache_read(&self, key: &str) -> Option<String> {
        REVIEW_CACHE.read(key, now_ms())
    }

    fn cache_write(&self, key: &str, markdown: &str) {
        REVIEW_CACHE.write(key, markdown, now_ms());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn timeline_memo_keeps_latest_30_in_insertion_order() {
        let mut m = TimelineMemo::default();
        for id in 0..(TIMELINE_MEMO_LIMIT as i64 + 1) {
            m.put(id, (None, TimelineStatus::Unavailable));
        }
        assert!(m.get(0).is_none(), "最旧的被淘汰");
        assert_eq!(m.get(1), Some((None, TimelineStatus::Unavailable)));
        m.put(1, (None, TimelineStatus::Ok));
        assert_eq!(m.get(1), Some((None, TimelineStatus::Ok)), "同局覆盖");
    }

    #[test]
    fn recent_games_from_history_json_follow_ts_mapping() {
        let history = serde_json::json!({ "games": { "games": [
            { "participantIdentities": [{ "participantId": 1, "player": { "puuid": "p" } }],
              "participants": [{ "participantId": 1, "championId": 64, "teamPosition": "JUNGLE", "stats": { "win": true, "kills": 1, "deaths": 2, "assists": 3 } }] },
            { "participantIdentities": [{ "player": { "puuid": "p" } }],
              "participants": [{ "participantId": 1, "championId": 64, "stats": { "win": true, "kills": 1, "deaths": 2, "assists": 3 } }] }
        ] } });
        let games = recent_games(&history, "p");
        assert_eq!(
            games.len(),
            1,
            "第二局是生产形状（身份无 participantId），按 TS 规则对不上"
        );
        assert_eq!(games[0].champion_id, 64);
    }

    #[test]
    fn abort_stream_delegates_to_cancel_stream() {
        let (cancel, _reg) = crate::command::ai::register_stream("io-test-abort");
        assert!(!cancel.is_cancelled());
        AppBackend.abort_stream("io-test-abort");
        assert!(cancel.is_cancelled());
        // 未登记的 id：不 panic
        AppBackend.abort_stream("io-test-abort-unknown");
    }

    // ---- fetchBatchProfiles 的 4 个拉取用例（TS recentProfile.batch.spec，mock fetch）----

    fn history(puuid: &str) -> Value {
        serde_json::json!({ "games": { "games": [{
            "participantIdentities": [{ "participantId": 1, "player": { "puuid": puuid } }],
            "participants": [{ "participantId": 1, "championId": 64, "teamPosition": "JUNGLE",
                "stats": { "win": true, "kills": 5, "deaths": 3, "assists": 7 } }]
        }] } })
    }

    fn req(puuid: &str, pos: &str, champ: i64) -> ProfileRequest {
        ProfileRequest {
            puuid: puuid.to_string(),
            team_position: pos.to_string(),
            champion_id: Some(champ),
        }
    }

    /// 计数的 mock 拉取；`bad` 里的 puuid 返回错误
    fn mock_fetch(
        calls: Arc<AtomicUsize>,
        bad: &'static [&'static str],
    ) -> impl Fn(String) -> BoxFuture<'static, Result<Value, String>> + Sync {
        move |puuid: String| {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if bad.contains(&puuid.as_str()) {
                    Err("LCU offline".to_string())
                } else {
                    Ok(history(&puuid))
                }
            })
        }
    }

    #[tokio::test]
    async fn batch_returns_a_profile_per_puuid() {
        let calls = Arc::new(AtomicUsize::new(0));
        let f = mock_fetch(calls.clone(), &[]);
        let r = fetch_profiles_with(
            &[req("p1", "JUNGLE", 64), req("p2", "TOP", 86)],
            &NameTable::default(),
            &ProfileCache::default(),
            Instant::now(),
            &f,
        )
        .await;
        assert_eq!(r.len(), 2);
        assert!(r["p1"].is_some() && r["p2"].is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn batch_isolates_failures_and_never_caches_them() {
        let calls = Arc::new(AtomicUsize::new(0));
        let f = mock_fetch(calls.clone(), &["p_bad"]);
        let cache = ProfileCache::default();
        let start = Instant::now();
        let reqs = [req("p_ok", "JUNGLE", 64), req("p_bad", "TOP", 86)];
        let r = fetch_profiles_with(&reqs, &NameTable::default(), &cache, start, &f).await;
        assert!(r["p_ok"].is_some());
        assert!(r["p_bad"].is_none());
        assert!(cache.get("p_ok", start).is_some());
        assert!(cache.get("p_bad", start).is_none(), "失败不进缓存");
        // 再来一次：成功的命中缓存，失败的重拉
        fetch_profiles_with(&reqs, &NameTable::default(), &cache, start, &f).await;
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn batch_hits_cache_on_second_call_within_ttl() {
        let calls = Arc::new(AtomicUsize::new(0));
        let f = mock_fetch(calls.clone(), &[]);
        let cache = ProfileCache::default();
        let t0 = Instant::now();
        let reqs = [req("p1", "JUNGLE", 64)];
        fetch_profiles_with(&reqs, &NameTable::default(), &cache, t0, &f).await;
        fetch_profiles_with(
            &reqs,
            &NameTable::default(),
            &cache,
            t0 + Duration::from_secs(1),
            &f,
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn batch_refetches_after_ttl_expiry_and_uses_start_time_as_now() {
        let calls = Arc::new(AtomicUsize::new(0));
        let f = mock_fetch(calls.clone(), &[]);
        let cache = ProfileCache::default();
        let t0 = Instant::now();
        let reqs = [req("p1", "JUNGLE", 64)];
        fetch_profiles_with(&reqs, &NameTable::default(), &cache, t0, &f).await;
        // 写入时间是批次开始时刻 t0：t0 + 9min 59s 仍命中，t0 + 10min 过期
        assert!(cache.get("p1", t0 + Duration::from_secs(599)).is_some());
        assert!(cache.get("p1", t0 + Duration::from_secs(600)).is_none());
        fetch_profiles_with(
            &reqs,
            &NameTable::default(),
            &cache,
            t0 + Duration::from_secs(11 * 60),
            &f,
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn batch_result_never_carries_notes() {
        let f = mock_fetch(Arc::new(AtomicUsize::new(0)), &[]);
        let r = fetch_profiles_with(
            &[req("p1", "JUNGLE", 64)],
            &NameTable::default(),
            &ProfileCache::default(),
            Instant::now(),
            &f,
        )
        .await;
        assert!(r["p1"].as_ref().unwrap().note.is_none());
    }

    #[test]
    fn note_briefs_from_config_uses_not_false_semantics() {
        let notes = serde_json::json!({ "p1": { "note": "话多", "color": "red" } });
        assert_eq!(
            note_briefs_from_config(Some(&Value::Bool(false)), Some(&notes)),
            None,
            "显式 false 关闭"
        );
        assert!(
            note_briefs_from_config(None, Some(&notes)).is_some(),
            "缺失视为开"
        );
        assert!(
            note_briefs_from_config(Some(&Value::Bool(true)), None).is_some(),
            "开且无备注为空表"
        );
        assert!(
            note_briefs_from_config(Some(&Value::String("false".into())), None).is_some(),
            "非布尔视为开"
        );
    }

    #[test]
    fn note_briefs_respect_the_privacy_switch() {
        let notes = serde_json::json!({ "p1": { "note": "演员", "label": "blacklist" } });
        assert_eq!(note_briefs_if(false, &notes), None);
        let on = note_briefs_if(true, &notes).unwrap();
        assert_eq!(on.get("p1").map(String::as_str), Some("[拉黑] 演员"));
    }
}
