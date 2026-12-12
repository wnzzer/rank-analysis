//! # AI 场景 → 模型与接入点解析
//!
//! TS `services/ai/modelConfig.ts` 的 `pickModel` / `resolveModel` 与 `stream.ts` 的 `resolveTarget` 的 Rust 版。
//! Rust 内部发起的 AI 请求（AI 复盘）走这里；3c-2 起 TS 的 `pickModel` / `explainModel` 已删除，TS `resolveModel` 是命令 `resolve_ai_model` 的薄封装；取值顺序只在这里。
//!
//! 取值顺序（同 TS）：
//! - 选 Claude 且地区可用：`claudeModels` 场景 > `claudeModels.default` > [`DEFAULT_CLAUDE_MODEL`]（非 `claude-` 名字一律拒绝）
//! - 内置：用户该场景 > 用户默认 > 远程该场景 > 远程 default（`scene_only` 时跳过）> 代码内置
//! - 自定义：用户该场景 > 用户默认；都没有为空串（接入点没配完）

use std::collections::BTreeMap;

use serde::Serialize;

use crate::ai_config::AiConfig;
use crate::command::ai::{ChatTarget, Provider};
use crate::match_analysis::js::js_trim;

/// 内置 Claude 默认模型（远端 manifest 没有 claudeModels 时用），同 TS `DEFAULT_CLAUDE_MODEL`
pub const DEFAULT_CLAUDE_MODEL: &str = "claude-opus-5-5";

/// 自定义接入点没配完时给用户的提示（同 TS `CUSTOM_ENDPOINT_INCOMPLETE`）
pub const CUSTOM_ENDPOINT_INCOMPLETE: &str = "自定义接入点还没配置完，请先到 设置 → AI 模型 填写";

/// OpenAI 兼容 JSON 模式（TS `jsonMode: true` → `responseFormat: 'json_object'`）
pub const JSON_RESPONSE_FORMAT: &str = "json_object";

/// 用户选的 AI 服务（配置键 `aiProvider`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiProvider {
    DashScope,
    Claude,
    Custom,
}

impl AiProvider {
    /// 读到的不是 `"claude"` / `"custom"`（含缺失、非字符串）一律按 DashScope
    pub fn from_config(v: Option<&serde_json::Value>) -> Self {
        match v.and_then(|v| v.as_str()) {
            Some("claude") => AiProvider::Claude,
            Some("custom") => AiProvider::Custom,
            _ => AiProvider::DashScope,
        }
    }
}

/// 模型来源（同 TS `ModelSource`），序列化为 `"scene"` / `"default"` / `"recommended"`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelSource {
    Scene,
    Default,
    Recommended,
}

/// 某功能实际用的模型与来源；`model` 为空串表示自定义接入点还没填默认模型
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub model: String,
    pub source: ModelSource,
}

/// 一种服务下用户改过的模型：`default` 是默认模型，其余键是场景名
pub type ModelOverrides = BTreeMap<String, String>;

/// 配置键 `aiModels`：两种服务各存各的
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiModels {
    pub dashscope: ModelOverrides,
    pub custom: ModelOverrides,
}

impl AiModels {
    /// 规整存储里读出来的东西：形状不对一律当作没改过；只留非空字符串（去首尾空白）
    pub fn from_config(raw: Option<&serde_json::Value>) -> Self {
        let clean = |v: Option<&serde_json::Value>| -> ModelOverrides {
            v.and_then(|v| v.as_object())
                .map(|o| {
                    o.iter()
                        .filter_map(|(k, v)| pick(v.as_str()).map(|m| (k.clone(), m)))
                        .collect()
                })
                .unwrap_or_default()
        };
        let obj = raw.and_then(|r| r.as_object());
        AiModels {
            dashscope: clean(obj.and_then(|o| o.get("dashscope"))),
            custom: clean(obj.and_then(|o| o.get("custom"))),
        }
    }
}

/// TS `pick`：非空白字符串取去空白后的值，否则 `None`
fn pick(v: Option<&str>) -> Option<String> {
    v.map(js_trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// 模型名是否属于 Claude（同 TS `isClaudeModel`）
pub fn is_claude_model(model: &str) -> bool {
    model.starts_with("claude-")
}

/// 按取值顺序挑出某功能实际用的模型（TS `pickModel`）。`provider` 只区分自定义与否（Claude 不经此函数）
pub fn pick_model(
    provider: AiProvider,
    scene: &str,
    overrides: &ModelOverrides,
    remote: Option<&BTreeMap<String, String>>,
    fallback: &str,
    scene_only: bool,
) -> ModelChoice {
    if let Some(own) = pick(overrides.get(scene).map(String::as_str)) {
        return ModelChoice {
            model: own,
            source: ModelSource::Scene,
        };
    }
    if let Some(user_default) = pick(overrides.get("default").map(String::as_str)) {
        return ModelChoice {
            model: user_default,
            source: ModelSource::Default,
        };
    }
    if provider == AiProvider::Custom {
        return ModelChoice {
            model: String::new(),
            source: ModelSource::Default,
        };
    }
    let remote_of = |k: &str| pick(remote.and_then(|r| r.get(k)).map(String::as_str));
    let recommended = remote_of(scene)
        .or_else(|| {
            if scene_only {
                None
            } else {
                remote_of("default")
            }
        })
        .unwrap_or_else(|| fallback.to_string());
    ModelChoice {
        model: recommended,
        source: ModelSource::Recommended,
    }
}

/// 场景模型解析（TS `resolveModel` 的纯函数部分）。`claude_allowed` 只在 `provider` 为 Claude 时有意义
pub fn resolve_scene_model_with(
    provider: AiProvider,
    claude_allowed: bool,
    remote: &AiConfig,
    models: &AiModels,
    scene: &str,
    fallback: &str,
    scene_only: bool,
) -> String {
    if provider == AiProvider::Claude && claude_allowed {
        let c = &remote.claude_models;
        let model = pick(c.get(scene).map(String::as_str))
            .or_else(|| pick(c.get("default").map(String::as_str)));
        // 防远端把非 claude 模型写进 claudeModels：那样会被路由到 DashScope，用户以为在用 Claude
        return match model {
            Some(m) if is_claude_model(&m) => m,
            _ => DEFAULT_CLAUDE_MODEL.to_string(),
        };
    }
    let (target, overrides) = if provider == AiProvider::Custom {
        (AiProvider::Custom, &models.custom)
    } else {
        (AiProvider::DashScope, &models.dashscope)
    };
    pick_model(
        target,
        scene,
        overrides,
        Some(&remote.models),
        fallback,
        scene_only,
    )
    .model
}

/// 场景模型解析（TS `resolveModel`）：读远程配置、`aiProvider`、`aiModels`；只有选 Claude 时才查地区
pub async fn resolve_scene_model(scene: &str, fallback: &str, scene_only: bool) -> String {
    let remote = crate::ai_config::get_or_fetch().await;
    let provider = AiProvider::from_config(config_value("aiProvider").await.as_ref());
    let models = AiModels::from_config(config_value("aiModels").await.as_ref());
    let allowed = provider == AiProvider::Claude
        && crate::command::ai::check_claude_region(Some(false))
            .await
            .allowed;
    resolve_scene_model_with(
        provider, allowed, &remote, &models, scene, fallback, scene_only,
    )
}

/// 设置页能单独指定模型的功能（原 TS `AI_SCENES`，3c-2 起以此为唯一来源，计划决定 18）
///
/// `fallback` / `scene_only` 必须与各功能调用模型解析时传的参数一致（`ai_scenes_match_call_sites` 测试守住）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneDef {
    pub key: &'static str,
    pub label: &'static str,
    pub fallback: &'static str,
    pub scene_only: bool,
}

/// 设置页的功能表（顺序即显示顺序）
pub const AI_SCENES: [SceneDef; 6] = [
    SceneDef {
        key: "matchCritique",
        label: "复盘 · 点评",
        fallback: crate::ai_review::MATCH_CRITIQUE_FALLBACK,
        scene_only: crate::ai_review::MATCH_CRITIQUE_SCENE_ONLY,
    },
    SceneDef {
        key: "inGame",
        label: "对局中分析",
        fallback: crate::ai_config::DEFAULT_MODEL,
        scene_only: false,
    },
    SceneDef {
        key: "champSelect",
        label: "选人分析",
        fallback: crate::ai_config::DEFAULT_MODEL,
        scene_only: false,
    },
    SceneDef {
        key: "matchSearch",
        label: "战绩搜索",
        fallback: crate::ai_search::MATCH_SEARCH_FALLBACK,
        scene_only: crate::ai_search::MATCH_SEARCH_SCENE_ONLY,
    },
    SceneDef {
        key: "tagSuggest",
        label: "标签建议",
        fallback: crate::ai_tags::TAG_SUGGEST_FALLBACK,
        scene_only: crate::ai_tags::TAG_SUGGEST_SCENE_ONLY,
    },
    SceneDef {
        key: "labelRebuttal",
        label: "标注反驳",
        fallback: "qwen4-max",
        scene_only: true,
    },
];

/// 设置页一行：该功能**没单独指定时**实际会用的模型与来源
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SceneExplain {
    pub key: &'static str,
    pub label: &'static str,
    pub model: String,
    pub source: ModelSource,
}

/// 各功能去掉自己的覆盖后会用的模型（原 TS `AiSceneModels.followText` → `explainModel` → `pickModel`）
///
/// `provider` 为 Claude 时按内置服务算（设置页只对可配置的服务调用）。
pub fn explain_scene_models(
    provider: AiProvider,
    remote: &AiConfig,
    models: &AiModels,
) -> Vec<SceneExplain> {
    let (target, overrides) = if provider == AiProvider::Custom {
        (AiProvider::Custom, &models.custom)
    } else {
        (AiProvider::DashScope, &models.dashscope)
    };
    AI_SCENES
        .iter()
        .map(|s| {
            let mut without_own = overrides.clone();
            without_own.remove(s.key);
            let c = pick_model(
                target,
                s.key,
                &without_own,
                Some(&remote.models),
                s.fallback,
                s.scene_only,
            );
            SceneExplain {
                key: s.key,
                label: s.label,
                model: c.model,
                source: c.source,
            }
        })
        .collect()
}

/// 读远程配置与 `aiModels` 后解释（命令 `explain_ai_models` 用）
pub async fn explain_ai_models(provider: AiProvider) -> Vec<SceneExplain> {
    let remote = crate::ai_config::get_or_fetch().await;
    let models = AiModels::from_config(config_value("aiModels").await.as_ref());
    explain_scene_models(provider, &remote, &models)
}

/// 决定请求发往哪里所需的配置（均已去首尾空白；空串 = 未填）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSettings {
    pub provider: AiProvider,
    pub custom_base_url: String,
    pub custom_api_key: String,
    /// `aiModels.custom.default`
    pub custom_default: Option<String>,
    pub dashscope_key: String,
    pub anthropic_key: String,
}

/// TS `stream.ts#resolveTarget` 的纯函数部分；自定义接入点缺地址或模型时为 `None`
pub fn resolve_chat_target_with(s: &TargetSettings, model: Option<&str>) -> Option<ChatTarget> {
    let non_empty = |v: &str| (!v.is_empty()).then(|| v.to_string());
    if s.provider == AiProvider::Custom {
        // 自定义下不看模型名前缀：用户的接入点上也可能有叫 claude-xxx 的模型
        let custom = model
            .map(js_trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .or_else(|| s.custom_default.clone().filter(|m| !m.is_empty()))?;
        if s.custom_base_url.is_empty() {
            return None;
        }
        return Some(ChatTarget {
            provider: Provider::Custom,
            model: custom,
            api_key: non_empty(&s.custom_api_key),
            base_url: Some(s.custom_base_url.clone()),
        });
    }
    let name = model
        .filter(|m| !m.is_empty())
        .unwrap_or(crate::ai_config::DEFAULT_MODEL)
        .to_string();
    let claude = is_claude_model(&name);
    Some(ChatTarget {
        provider: if claude {
            Provider::Claude
        } else {
            Provider::DashScope
        },
        api_key: non_empty(if claude {
            &s.anthropic_key
        } else {
            &s.dashscope_key
        }),
        model: name,
        base_url: None,
    })
}

/// 读配置并解析接入点（TS `resolveTarget`）
pub async fn resolve_chat_target(model: Option<&str>) -> Option<ChatTarget> {
    let provider = AiProvider::from_config(config_value("aiProvider").await.as_ref());
    let models = AiModels::from_config(config_value("aiModels").await.as_ref());
    let s = TargetSettings {
        provider,
        custom_base_url: config_string("aiCustomBaseUrl").await,
        custom_api_key: config_string("aiCustomApiKey").await,
        custom_default: models.custom.get("default").cloned(),
        dashscope_key: config_string("dashscopeApiKey").await,
        anthropic_key: config_string("anthropicApiKey").await,
    };
    resolve_chat_target_with(&s, model)
}

/// TS `getConfigByIpc`：配置存成 `{ value: … }` 时取 `value`，否则 `None`
pub async fn config_value(key: &str) -> Option<serde_json::Value> {
    // 直接读缓存而非 `get_config`：后者会把值（含 API 密钥）写进 debug 日志
    match crate::config::get_cache().await.get(key).await? {
        crate::config::Value::Map(m) => m.get("value").and_then(|v| serde_json::to_value(v).ok()),
        _ => None,
    }
}

/// TS `((await getConfigByIpc<string>(key)) || '').trim()`；非字符串按空串
pub async fn config_string(key: &str) -> String {
    config_value(key)
        .await
        .and_then(|v| v.as_str().map(|s| js_trim(s).to_string()))
        .unwrap_or_default()
}

/// TS `(await getConfigByIpc<boolean>(key)) !== false`：键不存在视为开
pub async fn config_switch_on(key: &str) -> bool {
    config_value(key).await != Some(serde_json::Value::Bool(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn remote() -> BTreeMap<String, String> {
        map(&[
            ("default", "remote-default"),
            ("tagSuggest", "remote-tag"),
            ("labelRebuttal", "remote-reb"),
        ])
    }

    fn choice(model: &str, source: ModelSource) -> ModelChoice {
        ModelChoice {
            model: model.to_string(),
            source,
        }
    }

    fn config(models: &[(&str, &str)], claude: &[(&str, &str)]) -> AiConfig {
        AiConfig {
            schema_version: 1,
            models: map(models),
            claude_models: map(claude),
        }
    }

    const D: AiProvider = AiProvider::DashScope;
    const C: AiProvider = AiProvider::Custom;

    // ── pickModel · 内置服务（modelConfig.overrides.spec.ts）──

    #[test]
    fn builtin_unchanged_uses_remote_scene_then_remote_default_then_fallback() {
        assert_eq!(
            pick_model(D, "tagSuggest", &map(&[]), Some(&remote()), "fb", false),
            choice("remote-tag", ModelSource::Recommended)
        );
        assert_eq!(
            pick_model(D, "inGame", &map(&[]), Some(&remote()), "fb", false),
            choice("remote-default", ModelSource::Recommended)
        );
        assert_eq!(
            pick_model(D, "inGame", &map(&[]), None, "fb", false),
            choice("fb", ModelSource::Recommended)
        );
    }

    #[test]
    fn scene_only_skips_remote_default() {
        assert_eq!(
            pick_model(
                D,
                "labelRebuttal",
                &map(&[]),
                Some(&map(&[("default", "d")])),
                "fb",
                true
            )
            .model,
            "fb"
        );
        assert_eq!(
            pick_model(D, "labelRebuttal", &map(&[]), Some(&remote()), "fb", true).model,
            "remote-reb"
        );
    }

    #[test]
    fn user_default_beats_remote_including_scene_specific() {
        let o = map(&[("default", "my-default")]);
        assert_eq!(
            pick_model(D, "inGame", &o, Some(&remote()), "fb", false),
            choice("my-default", ModelSource::Default)
        );
        assert_eq!(
            pick_model(D, "tagSuggest", &o, Some(&remote()), "fb", false).model,
            "my-default"
        );
        assert_eq!(
            pick_model(D, "labelRebuttal", &o, Some(&remote()), "fb", true).model,
            "my-default"
        );
    }

    #[test]
    fn user_scene_override_has_top_priority() {
        let o = map(&[("default", "my-default"), ("inGame", "my-ingame")]);
        assert_eq!(
            pick_model(D, "inGame", &o, Some(&remote()), "fb", false),
            choice("my-ingame", ModelSource::Scene)
        );
        assert_eq!(
            pick_model(D, "champSelect", &o, Some(&remote()), "fb", false).model,
            "my-default"
        );
    }

    #[test]
    fn blank_values_count_as_unset() {
        let o = map(&[("inGame", "  "), ("default", "")]);
        assert_eq!(
            pick_model(D, "inGame", &o, Some(&remote()), "fb", false).model,
            "remote-default"
        );
        // modelConfig.spec「should ignore malformed config values」：远程空串同样不算
        assert_eq!(
            pick_model(
                D,
                "inGame",
                &map(&[]),
                Some(&map(&[("inGame", "")])),
                "builtin",
                false
            )
            .model,
            "builtin"
        );
    }

    // ── pickModel · 自定义接入点 ──

    #[test]
    fn custom_never_reads_remote_or_fallback() {
        assert_eq!(
            pick_model(C, "tagSuggest", &map(&[]), Some(&remote()), "fb", false),
            choice("", ModelSource::Default)
        );
    }

    #[test]
    fn custom_scene_beats_default() {
        let o = map(&[("default", "gpt-x"), ("matchSearch", "gpt-mini")]);
        assert_eq!(
            pick_model(C, "matchSearch", &o, Some(&remote()), "fb", false),
            choice("gpt-mini", ModelSource::Scene)
        );
        assert_eq!(
            pick_model(C, "inGame", &o, Some(&remote()), "fb", false),
            choice("gpt-x", ModelSource::Default)
        );
    }

    // ── resolveModel（modelConfig.spec.ts / overrides.spec.ts 的解析部分）──

    #[test]
    fn resolve_prefers_scene_model_over_remote_default() {
        let c = config(
            &[
                ("default", "deepseek-v4.1-flash-1017"),
                ("tagSuggest", "qwen-plus"),
            ],
            &[],
        );
        let m = AiModels::default();
        assert_eq!(
            resolve_scene_model_with(D, false, &c, &m, "tagSuggest", "x", false),
            "qwen-plus"
        );
        assert_eq!(
            resolve_scene_model_with(D, false, &c, &m, "inGame", "x", false),
            "deepseek-v4.1-flash-1017"
        );
    }

    #[test]
    fn resolve_scene_only_uses_hand_picked_unless_remote_has_scene() {
        let m = AiModels::default();
        let c = config(&[("default", "deepseek-v4.1-flash-1017")], &[]);
        assert_eq!(
            resolve_scene_model_with(D, false, &c, &m, "labelRebuttal", "qwen4-max", true),
            "qwen4-max"
        );
        assert_eq!(
            resolve_scene_model_with(D, false, &c, &m, "labelRebuttal", "qwen4-max", false),
            "deepseek-v4.1-flash-1017"
        );
        let c = config(
            &[
                ("default", "deepseek-v4.1-flash-1017"),
                ("labelRebuttal", "kimi-k3.1-pro"),
            ],
            &[],
        );
        assert_eq!(
            resolve_scene_model_with(D, false, &c, &m, "labelRebuttal", "qwen4-max", true),
            "kimi-k3.1-pro"
        );
    }

    #[test]
    fn resolve_claude_uses_claude_models_only_when_region_allowed() {
        let c = config(
            &[("default", "deepseek-v4.1-flash-1017")],
            &[
                ("default", "claude-opus-5-5"),
                ("tagSuggest", "claude-haiku-5-5"),
            ],
        );
        let m = AiModels::default();
        let cl = AiProvider::Claude;
        assert_eq!(
            resolve_scene_model_with(cl, true, &c, &m, "inGame", "x", false),
            "claude-opus-5-5"
        );
        assert_eq!(
            resolve_scene_model_with(cl, true, &c, &m, "tagSuggest", "x", false),
            "claude-haiku-5-5"
        );
        assert_eq!(
            resolve_scene_model_with(cl, false, &c, &m, "inGame", "x", false),
            "deepseek-v4.1-flash-1017"
        );
        let mine = AiModels {
            dashscope: map(&[("default", "my-default")]),
            custom: map(&[]),
        };
        assert_eq!(
            resolve_scene_model_with(cl, false, &c, &mine, "inGame", "fb", false),
            "my-default"
        );
    }

    #[test]
    fn resolve_claude_falls_back_to_builtin_claude_model() {
        let m = AiModels::default();
        let none = config(&[("default", "ds")], &[]);
        assert_eq!(
            resolve_scene_model_with(AiProvider::Claude, true, &none, &m, "inGame", "x", false),
            DEFAULT_CLAUDE_MODEL
        );
        let wrong = config(&[("default", "ds")], &[("default", "qwen-plus")]);
        assert_eq!(
            resolve_scene_model_with(AiProvider::Claude, true, &wrong, &m, "inGame", "x", false),
            DEFAULT_CLAUDE_MODEL
        );
    }

    #[test]
    fn resolve_custom_uses_only_custom_side() {
        let c = config(
            &[("default", "remote-default"), ("tagSuggest", "remote-tag")],
            &[],
        );
        let m = AiModels {
            dashscope: map(&[("default", "ds-only")]),
            custom: map(&[("default", "gpt-x"), ("tagSuggest", "gpt-mini")]),
        };
        assert_eq!(
            resolve_scene_model_with(C, false, &c, &m, "inGame", "fb", false),
            "gpt-x"
        );
        assert_eq!(
            resolve_scene_model_with(C, false, &c, &m, "tagSuggest", "fb", false),
            "gpt-mini"
        );
        assert_eq!(
            resolve_scene_model_with(C, false, &c, &m, "labelRebuttal", "qwen4-max", true),
            "gpt-x"
        );
        assert_eq!(
            resolve_scene_model_with(C, false, &c, &AiModels::default(), "inGame", "fb", false),
            ""
        );
    }

    #[test]
    fn config_shapes_are_cleaned_like_ts() {
        assert_eq!(
            AiProvider::from_config(Some(&json!("claude"))),
            AiProvider::Claude
        );
        assert_eq!(
            AiProvider::from_config(Some(&json!("custom"))),
            AiProvider::Custom
        );
        assert_eq!(
            AiProvider::from_config(Some(&json!("whatever"))),
            AiProvider::DashScope
        );
        assert_eq!(AiProvider::from_config(None), AiProvider::DashScope);
        for junk in [
            json!("oops"),
            json!(42),
            json!(["a"]),
            json!({ "dashscope": "nope", "custom": [1] }),
            json!(null),
        ] {
            assert_eq!(
                AiModels::from_config(Some(&junk)),
                AiModels::default(),
                "{junk}"
            );
        }
        let m = AiModels::from_config(Some(
            &json!({ "dashscope": { "default": " my ", "inGame": "", "x": 3 }, "custom": { "default": "gpt" } }),
        ));
        assert_eq!(m.dashscope, map(&[("default", "my")]));
        assert_eq!(m.custom, map(&[("default", "gpt")]));
    }

    // ── 接入点（stream.ts#resolveTarget）──

    fn settings(provider: AiProvider) -> TargetSettings {
        TargetSettings {
            provider,
            custom_base_url: String::new(),
            custom_api_key: String::new(),
            custom_default: None,
            dashscope_key: String::new(),
            anthropic_key: String::new(),
        }
    }

    #[test]
    fn target_routes_builtin_by_model_prefix_with_user_keys() {
        let mut s = settings(D);
        assert_eq!(
            resolve_chat_target_with(&s, Some("deepseek-v4.1-flash-1017")),
            Some(ChatTarget {
                provider: Provider::DashScope,
                model: "deepseek-v4.1-flash-1017".into(),
                api_key: None,
                base_url: None
            })
        );
        s.dashscope_key = "dk".into();
        s.anthropic_key = "ak".into();
        assert_eq!(
            resolve_chat_target_with(&s, Some("qwen-plus"))
                .unwrap()
                .api_key
                .as_deref(),
            Some("dk")
        );
        let claude = resolve_chat_target_with(&s, Some("claude-opus-5-5")).unwrap();
        assert_eq!(
            (claude.provider, claude.api_key.as_deref()),
            (Provider::Claude, Some("ak"))
        );
        assert_eq!(
            resolve_chat_target_with(&s, None).unwrap().model,
            crate::ai_config::DEFAULT_MODEL
        );
        assert_eq!(
            resolve_chat_target_with(&s, Some("")).unwrap().model,
            crate::ai_config::DEFAULT_MODEL
        );
    }

    #[test]
    fn target_custom_needs_base_url_and_model_and_ignores_claude_prefix() {
        let mut s = settings(C);
        assert_eq!(resolve_chat_target_with(&s, Some("gpt-x")), None);
        s.custom_base_url = "https://api.example.com/v1".into();
        assert_eq!(resolve_chat_target_with(&s, Some("  ")), None);
        s.custom_default = Some("gpt-default".into());
        assert_eq!(
            resolve_chat_target_with(&s, Some("")).unwrap().model,
            "gpt-default"
        );
        s.custom_api_key = "ck".into();
        assert_eq!(
            resolve_chat_target_with(&s, Some(" claude-like ")),
            Some(ChatTarget {
                provider: Provider::Custom,
                model: "claude-like".into(),
                api_key: Some("ck".into()),
                base_url: Some("https://api.example.com/v1".into())
            })
        );
    }

    // ---- 设置页解释（3c-2：TS explainModel / AI_SCENES 迁来） ----

    fn remote_cfg(models: &[(&str, &str)]) -> AiConfig {
        AiConfig {
            schema_version: 1,
            models: map(models),
            claude_models: BTreeMap::new(),
        }
    }

    fn row<'a>(rows: &'a [SceneExplain], key: &str) -> &'a SceneExplain {
        rows.iter().find(|r| r.key == key).unwrap()
    }

    #[test]
    fn explain_matches_resolve_except_own_override_is_removed() {
        let remote = remote_cfg(&[
            ("default", "remote-default"),
            ("tagSuggest", "remote-tag"),
            ("labelRebuttal", "remote-reb"),
        ]);
        let models =
            AiModels::from_config(Some(&json!({ "dashscope": { "champSelect": "my-cs" } })));
        let rows = explain_scene_models(AiProvider::DashScope, &remote, &models);
        assert_eq!(rows.len(), AI_SCENES.len());
        for r in &rows {
            assert_eq!(r.source, ModelSource::Recommended, "{}", r.key);
        }
        assert_eq!(row(&rows, "tagSuggest").model, "remote-tag");
        assert_eq!(row(&rows, "labelRebuttal").model, "remote-reb");
        // 自己的覆盖不算：显示的是「恢复跟随后」会用的
        assert_eq!(row(&rows, "champSelect").model, "remote-default");
        for s in AI_SCENES.iter().filter(|s| s.key != "champSelect") {
            let used = resolve_scene_model_with(
                AiProvider::DashScope,
                false,
                &remote,
                &models,
                s.key,
                s.fallback,
                s.scene_only,
            );
            assert_eq!(row(&rows, s.key).model, used, "{}", s.key);
        }
    }

    #[test]
    fn explain_follows_user_default() {
        let remote = remote_cfg(&[("default", "remote-default")]);
        let models = AiModels::from_config(Some(
            &json!({ "dashscope": { "default": "my-default", "inGame": "x" } }),
        ));
        for r in explain_scene_models(AiProvider::DashScope, &remote, &models) {
            assert_eq!(
                (r.model.as_str(), r.source),
                ("my-default", ModelSource::Default),
                "{}",
                r.key
            );
        }
    }

    #[test]
    fn explain_custom_without_default_is_blank() {
        let remote = remote_cfg(&[("default", "remote-default")]);
        let models = AiModels::from_config(Some(&json!({ "dashscope": { "default": "ds" } })));
        for r in explain_scene_models(AiProvider::Custom, &remote, &models) {
            assert_eq!(
                (r.model.as_str(), r.source),
                ("", ModelSource::Default),
                "{}",
                r.key
            );
        }
    }

    #[test]
    fn explain_scene_only_without_remote_entry_uses_fallback() {
        let rows = explain_scene_models(
            AiProvider::DashScope,
            &remote_cfg(&[("default", "d")]),
            &AiModels::default(),
        );
        assert_eq!(row(&rows, "labelRebuttal").model, "qwen4-max");
        assert_eq!(row(&rows, "matchSearch").model, "d");
    }

    #[test]
    fn explain_serializes_for_the_frontend() {
        let rows = explain_scene_models(
            AiProvider::DashScope,
            &remote_cfg(&[]),
            &AiModels::default(),
        );
        assert_eq!(
            serde_json::to_value(row(&rows, "tagSuggest")).unwrap(),
            json!({ "key": "tagSuggest", "label": "标签建议", "model": "qwen-plus", "source": "recommended" })
        );
    }

    #[test]
    fn ai_scenes_match_call_sites() {
        let keys: Vec<&str> = AI_SCENES.iter().map(|s| s.key).collect();
        assert_eq!(
            keys,
            vec![
                "matchCritique",
                "inGame",
                "champSelect",
                "matchSearch",
                "tagSuggest",
                "labelRebuttal"
            ]
        );
        let get = |k: &str| AI_SCENES.iter().find(|s| s.key == k).unwrap();
        // Rust 调用点
        assert_eq!(
            get("matchCritique").fallback,
            crate::ai_review::MATCH_CRITIQUE_FALLBACK
        );
        assert_eq!(
            get("matchCritique").scene_only,
            crate::ai_review::MATCH_CRITIQUE_SCENE_ONLY
        );
        assert_eq!(
            get("matchSearch").fallback,
            crate::ai_search::MATCH_SEARCH_FALLBACK
        );
        assert!(!get("matchSearch").scene_only);
        assert_eq!(
            get("tagSuggest").fallback,
            crate::ai_tags::TAG_SUGGEST_FALLBACK
        );
        assert!(!get("tagSuggest").scene_only);
        // TS 调用点（services/ai/index.ts 的 DEFAULT_MODEL、review/rebuttal.ts 的 REBUTTAL_MODEL；TS 侧字面量测试见 modelConfig.spec）
        assert_eq!(get("inGame").fallback, "deepseek-v4.1-flash-1017");
        assert_eq!(get("champSelect").fallback, "deepseek-v4.1-flash-1017");
        assert_eq!(
            (
                get("labelRebuttal").fallback,
                get("labelRebuttal").scene_only
            ),
            ("qwen4-max", true)
        );
    }
}
