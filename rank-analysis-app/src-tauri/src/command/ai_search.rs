//! # 对局搜索命令（前端 `useAiMatchSearch`）

use crate::ai_search::io::AppSearchBackend;
use crate::ai_search::schema::ParsedMatchQuery;
use crate::ai_search::{clear_match_query_cache_with, parse_match_query_with, QUERY_CACHE};

/// 把一句自然语言解析成战绩检索条件
///
/// # 返回值
/// - `Ok`：校验、修正后的条件（同一天同一句标准化文本命中进程内缓存）
/// - `Err`：给用户看的中文原因；不写日志
#[tauri::command]
pub async fn parse_match_query(text: String) -> Result<ParsedMatchQuery, String> {
    parse_match_query_with(&text, &AppSearchBackend, &QUERY_CACHE).await
}

/// 清掉某句描述的解析缓存（错误页「重试」用）
#[tauri::command]
pub async fn clear_match_query_cache(text: String) {
    clear_match_query_cache_with(&text, &AppSearchBackend, &QUERY_CACHE);
}
