//! # 模型解析与设置页显示命令（3c-2：TS `pickModel` / `explainModel` 删除，取值顺序只在 `ai_model`）

use crate::ai_model::{explain_ai_models as explain, AiProvider, SceneExplain};

/// 设置页「按功能指定模型」每行的跟随值
///
/// # 参数
/// - `provider`: `"custom"` 为自定义接入点，其余按内置服务
#[tauri::command]
pub async fn explain_ai_models(provider: String) -> Vec<SceneExplain> {
    let p = if provider == "custom" {
        AiProvider::Custom
    } else {
        AiProvider::DashScope
    };
    explain(p).await
}
