//! # 标签建议命令（前端 `AISuggestModal`）
//!
//! 事件经 Channel 推回（见 `ai_tags::TagEvent`）；关弹窗 / 卸载时前端调 `cancel_ai_stream(requestId)`。

use tauri::ipc::Channel;

use crate::ai_tags::io::AppTagBackend;
use crate::ai_tags::{run_suggest, SuggestRequest, TagEvent, TAG_STORES};
use crate::command::ai::register_stream;

/// 生成一次 AI 标签建议
///
/// # 参数
/// - `request`: `{ requestId, force? }`
/// - `on_event`: 事件通道；每请求恰好一个终止事件（`done` / `insufficient` / `error`），被取消时没有
///
/// # 返回值
/// 恒为 `Ok(())`：失败经 `error` 事件告知（不写日志）；通道已关闭视同取消
#[tauri::command]
pub async fn suggest_tags(
    request: SuggestRequest,
    on_event: Channel<TagEvent>,
) -> Result<(), String> {
    // 先登记再跑：守卫活到函数末尾，任何路径返回都注销
    let (cancel, _registration) = register_stream(&request.request_id);
    let mut emit = |e: TagEvent| on_event.send(e).is_ok();
    run_suggest(&request, &AppTagBackend, &TAG_STORES, &cancel, &mut emit).await;
    Ok(())
}

/// 把一条建议标成已采用（结果缓存在 Rust，计划决定 9）
///
/// # 返回值
/// 是否在缓存里找到该 id
#[tauri::command]
pub async fn mark_tag_suggestion_adopted(suggestion_id: String) -> bool {
    TAG_STORES.mark_adopted(&suggestion_id)
}
