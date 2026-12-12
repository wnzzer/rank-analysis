//! # 对局搜索：自然语言 → 结构化检索条件（子项目 3c-2：TS `matchSearch/{prompt,parse,schema}.ts` 迁 Rust）
//!
//! - `date`：日期计算（日历算术与时区无关；「今天」由调用方传入本地日期）
//! - `prompt`：提示词（逐字移植）
//! - `schema`：JSON 提取、校验、两条确定性修正
//! - `io`：生产 IO（英雄 / 队列清单直调 Rust 函数，模型走 3b-1 的 `stream_chat`）
//! - `parity`：与 TS 黄金逐字对拍（黄金冻结为回归基线）
//!
//! 本地过滤（`filter.ts` / `chips.ts`）与分页拉战绩（`fetch.ts`）是展示层，留在 TS（计划决定 1）。
//! 一次性返回、不流式、不可取消（同 TS）。

pub mod date;
pub mod io;
pub mod parity;
pub mod prompt;
pub mod schema;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard};

use futures::future::BoxFuture;

use crate::ai_model::CUSTOM_ENDPOINT_INCOMPLETE;
use crate::command::ai::{AiError, ChatTarget};
use crate::match_analysis::js::js_trim;
use prompt::{build_match_search_prompt, ChampionEntry, ModeEntry, PromptContext};
use schema::{apply_clamps, extract_json, validate_parsed_query, ParsedMatchQuery};

// 以下三个常量是 TS `resolveModel('matchSearch', DEFAULT_MODEL)` 的参数；设置页 `ai_model::AI_SCENES` 引用它们

/// 模型场景
pub const MATCH_SEARCH_SCENE: &str = "matchSearch";
/// 兜底模型（TS `DEFAULT_MODEL` = `BUILTIN_DEFAULT_MODEL`）
pub const MATCH_SEARCH_FALLBACK: &str = crate::ai_config::DEFAULT_MODEL;
/// 不是「只认场景覆盖」的场景
pub const MATCH_SEARCH_SCENE_ONLY: bool = false;

/// 请求失败且没有原因时的文案（同 TS）
pub const PARSE_REQUEST_FAILED: &str = "AI 解析请求失败";
/// 模型输出里找不到 JSON 时的文案（同 TS，逗号是半角）
pub const PARSE_NOT_JSON: &str = "AI 未能解析这句描述,请换个说法重试";
/// 解析缓存上限（插入序淘汰最旧，计划决定 4）
pub const QUERY_CACHE_CAPACITY: usize = 200;

/// 对局搜索需要的全部 IO（生产实现 `io::AppSearchBackend`，测试用假实现）
pub trait SearchBackend: Send + Sync {
    /// 今天 `YYYY-MM-DD`（本地日期，计划主控修订 R1）；提示词、钳制与缓存键共用
    fn today(&self) -> String;
    /// 英雄清单
    fn champions(&self) -> Vec<ChampionEntry>;
    /// 队列清单（含 `value = 0` 的「全部」）
    fn modes(&self) -> Vec<ModeEntry>;
    /// 场景模型
    fn resolve_model<'a>(
        &'a self,
        scene: &'a str,
        fallback: &'a str,
        scene_only: bool,
    ) -> BoxFuture<'a, String>;
    /// 接入点；自定义接入点没配完为 `None`
    fn resolve_target<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Option<ChatTarget>>;
    /// 一次性请求（流式聚合）；`json` 为 true 时开 JSON 模式
    fn complete<'a>(
        &'a self,
        target: &'a ChatTarget,
        system: &'a str,
        user: &'a str,
        json: bool,
    ) -> BoxFuture<'a, Result<String, AiError>>;
}

/// 标准化文本（计划决定 3）：全角空格 → 半角，U+FF01–U+FF5E → 减 0xFEE0，再按 JS `trim` 去首尾空白
pub fn normalize_query_text(text: &str) -> String {
    let half: String = text
        .chars()
        .map(|c| match c {
            '\u{3000}' => ' ',
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            _ => c,
        })
        .collect();
    js_trim(&half).to_string()
}

/// 缓存键 `<today>:<标准化文本>`
pub fn cache_key(today: &str, normalized: &str) -> String {
    format!("{today}:{normalized}")
}

#[derive(Default)]
struct CacheInner {
    map: HashMap<String, ParsedMatchQuery>,
    order: VecDeque<String>,
}

/// 校验通过的解析结果缓存（进程内存，生命周期同进程）
#[derive(Default)]
pub struct QueryCache {
    inner: Mutex<CacheInner>,
}

impl QueryCache {
    fn lock(&self) -> MutexGuard<'_, CacheInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, key: &str) -> Option<ParsedMatchQuery> {
        self.lock().map.get(key).cloned()
    }

    /// 写入；超过 [`QUERY_CACHE_CAPACITY`] 时淘汰最早写入的键
    pub fn put(&self, key: String, q: ParsedMatchQuery) {
        let mut c = self.lock();
        if c.map.insert(key.clone(), q).is_none() {
            c.order.push_back(key);
            while c.order.len() > QUERY_CACHE_CAPACITY {
                if let Some(old) = c.order.pop_front() {
                    c.map.remove(&old);
                }
            }
        }
    }

    pub fn remove(&self, key: &str) {
        let mut c = self.lock();
        if c.map.remove(key).is_some() {
            c.order.retain(|k| k != key);
        }
    }

    pub fn len(&self) -> usize {
        self.lock().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 生产缓存
pub static QUERY_CACHE: LazyLock<QueryCache> = LazyLock::new(QueryCache::default);

/// 把自然语言解析为检索条件（TS `parseMatchQuery`）
///
/// # 行为
/// - 同一天同一句标准化文本命中缓存：直接返回，不调模型
/// - 模型失败：原因原文（空原因为 [`PARSE_REQUEST_FAILED`]）；成功但内容为空：[`PARSE_REQUEST_FAILED`]
/// - 输出里没有 JSON：[`PARSE_NOT_JSON`]
/// - 只缓存校验并修正后的结果；失败一律不写缓存
pub async fn parse_match_query_with(
    raw_text: &str,
    backend: &dyn SearchBackend,
    cache: &QueryCache,
) -> Result<ParsedMatchQuery, String> {
    let text = normalize_query_text(raw_text);
    let today = backend.today();
    let key = cache_key(&today, &text);
    if let Some(q) = cache.get(&key) {
        return Ok(q);
    }
    let champions = backend.champions();
    let modes = backend.modes();
    let champion_ids: HashSet<i64> = champions.iter().map(|c| c.value).collect();
    let queue_ids: HashSet<i64> = modes.iter().map(|m| m.value).filter(|v| *v > 0).collect();
    let prompt = build_match_search_prompt(
        &text,
        &PromptContext {
            today: today.clone(),
            champions,
            modes,
        },
    );
    let model = backend
        .resolve_model(
            MATCH_SEARCH_SCENE,
            MATCH_SEARCH_FALLBACK,
            MATCH_SEARCH_SCENE_ONLY,
        )
        .await;
    let target = backend
        .resolve_target(&model)
        .await
        .ok_or_else(|| CUSTOM_ENDPOINT_INCOMPLETE.to_string())?;
    let content = match backend
        .complete(&target, prompt.system, &prompt.user, true)
        .await
    {
        Ok(c) if !c.is_empty() => c,
        Ok(_) => return Err(PARSE_REQUEST_FAILED.to_string()),
        Err(e) => {
            let m = e.message();
            return Err(if m.is_empty() {
                PARSE_REQUEST_FAILED
            } else {
                m
            }
            .to_string());
        }
    };
    let raw = extract_json(&content).ok_or_else(|| PARSE_NOT_JSON.to_string())?;
    let mut q = validate_parsed_query(&raw, &champion_ids, &queue_ids);
    apply_clamps(&mut q, &text, &today);
    // 英雄清单还没加载（资源未就绪）时提示词里没有英雄、英雄 id 全被滤掉，
    // 这种降级结果不缓存，免得当天一直命中残缺结果
    if !champion_ids.is_empty() {
        cache.put(key, q.clone());
    }
    Ok(q)
}

/// 清掉某句描述的解析缓存（错误页「重试」用）
pub fn clear_match_query_cache_with(
    raw_text: &str,
    backend: &dyn SearchBackend,
    cache: &QueryCache,
) {
    cache.remove(&cache_key(
        &backend.today(),
        &normalize_query_text(raw_text),
    ));
}

#[cfg(test)]
mod tests {
    use super::schema::{MatchResult, TimeRange};
    use super::*;
    use crate::command::ai::Provider;
    use serde_json::json;

    type Outputs = VecDeque<Result<String, AiError>>;

    /// 假后端：今天固定 2026-09-01；按序返回预设输出；记录请求与模型参数
    struct Fake {
        outputs: Mutex<Outputs>,
        target: Option<ChatTarget>,
        /// (system, user, json)
        calls: Mutex<Vec<(String, String, bool)>>,
        model_calls: Mutex<Vec<(String, String, bool)>>,
        /// 模拟英雄清单未加载
        no_champions: bool,
    }

    fn fake(outputs: Vec<Result<String, AiError>>) -> Fake {
        Fake {
            outputs: Mutex::new(outputs.into()),
            target: Some(ChatTarget {
                provider: Provider::DashScope,
                model: "m".into(),
                api_key: None,
                base_url: None,
            }),
            calls: Mutex::new(vec![]),
            model_calls: Mutex::new(vec![]),
            no_champions: false,
        }
    }

    impl SearchBackend for Fake {
        fn today(&self) -> String {
            "2026-09-01".into()
        }
        fn champions(&self) -> Vec<ChampionEntry> {
            if self.no_champions {
                return vec![];
            }
            vec![
                ChampionEntry {
                    value: 51,
                    label: "皮城女警".into(),
                    nickname: "女警 (Caitlyn)".into(),
                    real_name: "凯特琳".into(),
                },
                ChampionEntry {
                    value: 222,
                    label: "暴走萝莉".into(),
                    nickname: "金克丝 (Jinx)".into(),
                    real_name: "金克丝".into(),
                },
            ]
        }
        fn modes(&self) -> Vec<ModeEntry> {
            vec![
                ModeEntry {
                    label: "全部".into(),
                    value: 0,
                },
                ModeEntry {
                    label: "单双排位".into(),
                    value: 420,
                },
            ]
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
        fn complete<'a>(
            &'a self,
            _t: &'a ChatTarget,
            system: &'a str,
            user: &'a str,
            json: bool,
        ) -> BoxFuture<'a, Result<String, AiError>> {
            self.calls
                .lock()
                .unwrap()
                .push((system.into(), user.into(), json));
            let out = self
                .outputs
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(AiError::Failed("fixture exhausted".into())));
            Box::pin(async move { out })
        }
    }

    fn ok(v: serde_json::Value) -> Result<String, AiError> {
        Ok(v.to_string())
    }

    async fn parse(text: &str, b: &Fake, cache: &QueryCache) -> Result<ParsedMatchQuery, String> {
        parse_match_query_with(text, b, cache).await
    }

    // ---- TS parse.spec ----

    #[tokio::test]
    async fn happy_path_validates_and_uses_json_mode() {
        let b = fake(vec![ok(json!({
            "timeRange": { "from": "2026-08-01", "to": "2026-08-31" },
            "selfChampionIds": [51], "allyChampionIds": [222], "result": "win", "intent": "list"
        }))]);
        let q = parse("这个月我用女警队友金克丝赢的", &b, &QueryCache::default())
            .await
            .unwrap();
        assert_eq!(q.self_champion_ids, vec![51]);
        assert_eq!(q.ally_champion_ids, vec![222]);
        assert_eq!(q.result, MatchResult::Win);
        let calls = b.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].2, "JSON 模式必须开启");
        assert!(calls[0].1.contains("这个月我用女警队友金克丝赢的"));
    }

    #[tokio::test]
    async fn invented_champion_ids_are_dropped() {
        let b = fake(vec![ok(json!({ "selfChampionIds": [51, 9999] }))]);
        let q = parse("随便", &b, &QueryCache::default()).await.unwrap();
        assert_eq!(q.self_champion_ids, vec![51]);
    }

    #[tokio::test]
    async fn ai_failure_message_is_passed_through() {
        let b = fake(vec![Err(AiError::Failed("网络错误".into()))]);
        assert_eq!(
            parse("x", &b, &QueryCache::default()).await,
            Err("网络错误".to_string())
        );
    }

    #[tokio::test]
    async fn ai_failure_is_not_cached() {
        let cache = QueryCache::default();
        let b = fake(vec![Err(AiError::Failed("网络错误".into()))]);
        assert!(parse("x", &b, &cache).await.is_err());
        assert!(cache.is_empty());
    }

    #[tokio::test]
    async fn result_is_not_cached_when_champions_not_loaded() {
        let cache = QueryCache::default();
        let mut b = fake(vec![ok(json!({})), ok(json!({}))]);
        b.no_champions = true;
        assert!(parse("x", &b, &cache).await.is_ok());
        assert!(cache.is_empty());
        assert!(parse("x", &b, &cache).await.is_ok());
        assert_eq!(b.calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn clear_normalizes_full_width_like_parse() {
        let cache = QueryCache::default();
        let b = fake(vec![ok(json!({}))]);
        assert!(parse("ＡＤ赢", &b, &cache).await.is_ok());
        assert!(!cache.is_empty());
        clear_match_query_cache_with("　AD赢 ", &b, &cache);
        assert!(cache.is_empty());
    }

    #[tokio::test]
    async fn non_json_output_errors_and_is_not_cached() {
        let cache = QueryCache::default();
        let b = fake(vec![Ok("抱歉我做不到".into()), ok(json!({}))]);
        assert_eq!(
            parse("x", &b, &cache).await,
            Err(PARSE_NOT_JSON.to_string())
        );
        assert!(cache.is_empty());
        // 坏结果没进缓存：再问一次会真的再请求
        assert!(parse("x", &b, &cache).await.is_ok());
        assert_eq!(b.calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn time_window_is_clamped_to_today() {
        let b = fake(vec![
            ok(json!({ "timeRange": { "from": "2020-01-01", "to": "2999-12-31" } })),
            ok(json!({ "timeRange": { "from": "2999-01-01", "to": "2999-12-31" } })),
        ]);
        let cache = QueryCache::default();
        let q1 = parse("to 在未来", &b, &cache).await.unwrap();
        assert_eq!(
            q1.time_range,
            TimeRange {
                from: Some("2020-01-01".into()),
                to: None
            }
        );
        let q2 = parse("from 在未来", &b, &cache).await.unwrap();
        assert_eq!(q2.time_range, TimeRange::default());
    }

    #[tokio::test]
    async fn positions_need_a_position_word_in_the_text() {
        let b = fake(vec![
            ok(json!({ "selfChampionIds": [51], "selfPositions": ["TOP"] })),
            ok(json!({ "selfPositions": ["JUNGLE"] })),
        ]);
        let cache = QueryCache::default();
        assert!(parse("上周我玩女警的大乱斗", &b, &cache)
            .await
            .unwrap()
            .self_positions
            .is_empty());
        assert_eq!(
            parse("我打野赢的那把", &b, &cache)
                .await
                .unwrap()
                .self_positions,
            vec!["JUNGLE".to_string()]
        );
    }

    #[tokio::test]
    async fn clear_removes_only_that_entry() {
        let b = fake(vec![ok(json!({})), ok(json!({})), ok(json!({}))]);
        let cache = QueryCache::default();
        parse("同一句", &b, &cache).await.unwrap();
        parse("另一句", &b, &cache).await.unwrap();
        clear_match_query_cache_with(" 同一句 ", &b, &cache);
        assert_eq!(cache.len(), 1);
        parse("同一句", &b, &cache).await.unwrap();
        assert_eq!(b.calls.lock().unwrap().len(), 3);
    }

    // ---- 替代「清单只加载一次」：命中缓存不再请求（计划决定 5） ----

    #[tokio::test]
    async fn validated_result_is_cached_by_normalized_text() {
        let b = fake(vec![ok(json!({ "selfPositions": ["BOTTOM"] }))]);
        let cache = QueryCache::default();
        let first = parse("　我玩ＡＤ赢的１把　", &b, &cache).await.unwrap();
        // 全角 ＡＤ 标准化后是位置词，位置条件保留
        assert_eq!(first.self_positions, vec!["BOTTOM".to_string()]);
        let second = parse("我玩AD赢的1把", &b, &cache).await.unwrap();
        assert_eq!(first, second);
        let calls = b.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "第二次命中缓存");
        assert!(
            calls[0].1.contains("玩家描述:\n我玩AD赢的1把\n"),
            "提示词用标准化文本"
        );
        assert!(cache.get("2026-09-01:我玩AD赢的1把").is_some());
    }

    #[tokio::test]
    async fn empty_or_reasonless_failures_use_generic_text() {
        let b = fake(vec![Ok(String::new()), Err(AiError::Failed(String::new()))]);
        let cache = QueryCache::default();
        assert_eq!(
            parse("a", &b, &cache).await,
            Err(PARSE_REQUEST_FAILED.to_string())
        );
        assert_eq!(
            parse("b", &b, &cache).await,
            Err(PARSE_REQUEST_FAILED.to_string())
        );
        assert!(cache.is_empty());
    }

    #[tokio::test]
    async fn incomplete_custom_endpoint_errors_without_request() {
        let mut b = fake(vec![]);
        b.target = None;
        assert_eq!(
            parse("x", &b, &QueryCache::default()).await,
            Err(CUSTOM_ENDPOINT_INCOMPLETE.to_string())
        );
        assert!(b.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn model_args_are_pinned() {
        let b = fake(vec![ok(json!({}))]);
        parse("x", &b, &QueryCache::default()).await.unwrap();
        assert_eq!(
            *b.model_calls.lock().unwrap(),
            vec![(
                "matchSearch".to_string(),
                "deepseek-v4.1-flash-1017".to_string(),
                false
            )]
        );
    }

    #[test]
    fn normalize_table() {
        assert_eq!(
            normalize_query_text("　ＡＢＣ　ｘｙｚ０９！～　"),
            "ABC xyz09!~"
        );
        assert_eq!(normalize_query_text("我，用。女警"), "我,用。女警");
        assert_eq!(normalize_query_text(" \t上周 \n"), "上周");
        assert_eq!(normalize_query_text("中文不变"), "中文不变");
    }

    #[test]
    fn cache_evicts_oldest_beyond_capacity() {
        let cache = QueryCache::default();
        for i in 0..=QUERY_CACHE_CAPACITY {
            cache.put(format!("k{i}"), schema::empty_query());
        }
        assert_eq!(cache.len(), QUERY_CACHE_CAPACITY);
        assert!(cache.get("k0").is_none());
        assert!(cache.get(&format!("k{QUERY_CACHE_CAPACITY}")).is_some());
        // 覆盖已有键不重复登记顺序
        cache.put("k1".into(), schema::empty_query());
        assert_eq!(cache.len(), QUERY_CACHE_CAPACITY);
    }
}
