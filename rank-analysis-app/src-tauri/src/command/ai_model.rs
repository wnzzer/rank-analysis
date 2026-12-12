//! # 模型解析与设置页显示命令（3c-2：TS `pickModel` / `explainModel` 删除，取值顺序只在 `ai_model`）

use crate::ai_model::{
    explain_ai_models as explain, resolve_scene_model, AiProvider, SceneExplain,
};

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

/// 场景模型解析（TS `resolveModel` 的实体；标签申诉等仍在 TS 的功能经它取模型）
#[tauri::command]
pub async fn resolve_ai_model(scene: String, fallback: String, scene_only: Option<bool>) -> String {
    resolve_scene_model(&scene, &fallback, scene_only.unwrap_or(false)).await
}
