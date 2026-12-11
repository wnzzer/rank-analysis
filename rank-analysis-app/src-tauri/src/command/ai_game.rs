//! # 局内 / 选人 AI 分析命令
//!
//! 前端 `useGamingAIAnalysis` 调 `analyze_game_ai`，事件经 Channel 推回（见 `ai_game::GameAiEvent`）；
//! 重新分析 / 离开对局页时调 `cancel_ai_stream(requestId)`（在 `command::ai`）。

use tauri::ipc::Channel;
use tauri::State;

use crate::ai_game::io::AppGameBackend;
use crate::ai_game::{run_game_ai, GameAiEvent, GameAiRequest};
use crate::command::ai::register_stream;
use crate::state::AppState;

/// 对当前会话做一次 AI 分析（选人期为阵容分析，其余阶段为局内整队分析）
///
/// # 参数
/// - `request`: `{ requestId }`；会话由 Rust 从会话镜像自取
/// - `on_event`: 事件通道；每请求恰好一个终止事件（`done` / `error`），被取消时没有
///
/// # 返回值
/// 恒为 `Ok(())`：失败经 `error` 事件告知；通道已关闭视同取消
#[tauri::command]
pub async fn analyze_game_ai(
    request: GameAiRequest,
    on_event: Channel<GameAiEvent>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    // 守卫活到函数末尾：任何路径返回时都注销登记
    let (cancel, _registration) = register_stream(&request.request_id);
    let backend = AppGameBackend {
        opgg: state.opgg_cache.clone(),
    };
    let mut emit = |e: GameAiEvent| on_event.send(e).is_ok();
    run_game_ai(&request.request_id, &backend, &cancel, &mut emit).await;
    Ok(())
}
