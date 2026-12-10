//! # AI 复盘命令
//!
//! 前端 `useMatchAIAnalysis` 调 `analyze_match_ai`，事件经 Channel 推回（见 `ai_review::ReviewEvent`）；
//! 换目标 / 换对局 / 关窗时调 `cancel_ai_stream(requestId)`（在 `command::ai`）。

use tauri::ipc::Channel;

use crate::ai_review::io::AppBackend;
use crate::ai_review::{run_review, AnalyzeRequest, ReviewEvent};
use crate::command::ai::register_stream;

/// 生成一局的 AI 复盘（整局或单人）
///
/// # 参数
/// - `request`: `{ game, mode?, participantId?, requestId }`
/// - `on_event`: 事件通道；每请求恰好一个终止事件（`done` / `fallback` / `error`），被取消时没有
///
/// # 返回值
/// 恒为 `Ok(())`：失败经 `error` / `fallback` 事件告知；通道已关闭视同取消
#[tauri::command]
pub async fn analyze_match_ai(
    request: AnalyzeRequest,
    on_event: Channel<ReviewEvent>,
) -> Result<(), String> {
    // 守卫活到函数末尾：任何路径返回时都注销登记
    let (cancel, _registration) = register_stream(&request.request_id);
    let mut emit = |e: ReviewEvent| on_event.send(e).is_ok();
    run_review(&request, &AppBackend, &cancel, &mut emit).await;
    Ok(())
}
