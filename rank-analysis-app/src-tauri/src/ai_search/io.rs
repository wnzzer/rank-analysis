//! # 对局搜索的生产 IO
//!
//! 英雄 / 队列清单直接调 Rust 函数（每次现取，计划决定 5）；模型走 3b-1 的 `stream_chat`；
//! 「今天」取本地日期（计划主控修订 R1）。
//! 隐私：不打日志（提示词含用户原文，错误原样回前端）。

use futures::future::BoxFuture;

use super::prompt::{ChampionEntry, ModeEntry};
use super::SearchBackend;
use crate::ai_model::{resolve_chat_target, resolve_scene_model, JSON_RESPONSE_FORMAT};
use crate::command::ai::{stream_chat, AiError, ChatOptions, ChatTarget};
use crate::command::config::{get_champion_options, get_game_modes, ChampionOption};

/// 英雄选项 → 清单项，按 id 升序（英雄表是 `HashMap`，计划决定 6）
pub fn champion_entries(options: Vec<ChampionOption>) -> Vec<ChampionEntry> {
    let mut list: Vec<ChampionEntry> = options
        .into_iter()
        .map(|c| ChampionEntry {
            value: c.value,
            label: c.label,
            nickname: c.nickname,
            real_name: c.real_name,
        })
        .collect();
    list.sort_by_key(|c| c.value);
    list
}

/// 生产后端
pub struct AppSearchBackend;

impl SearchBackend for AppSearchBackend {
    /// 本地今天（计划主控修订 R1）；只在后端内部生成，从不接受前端传入
    fn today(&self) -> String {
        chrono::Local::now()
            .date_naive()
            .format("%Y-%m-%d")
            .to_string()
    }

    fn champions(&self) -> Vec<ChampionEntry> {
        champion_entries(get_champion_options().unwrap_or_default())
    }

    fn modes(&self) -> Vec<ModeEntry> {
        get_game_modes()
            .into_iter()
            .map(|m| ModeEntry {
                label: m.label,
                value: i64::from(m.value),
            })
            .collect()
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

    fn complete<'a>(
        &'a self,
        target: &'a ChatTarget,
        system: &'a str,
        user: &'a str,
        json: bool,
    ) -> BoxFuture<'a, Result<String, AiError>> {
        Box::pin(async move {
            let opts = ChatOptions {
                response_format: json.then(|| JSON_RESPONSE_FORMAT.to_string()),
                ..Default::default()
            };
            stream_chat(target, system, user, &opts, &mut |_: &str| {}).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt(value: i64, label: &str) -> ChampionOption {
        ChampionOption {
            label: label.into(),
            value,
            real_name: format!("{label}真名"),
            nickname: format!("{label} (Alias)"),
            alias: "Alias".into(),
        }
    }

    #[test]
    fn champion_entries_are_sorted_by_id_and_keep_fields() {
        let list = champion_entries(vec![opt(222, "暴走萝莉"), opt(51, "皮城女警")]);
        assert_eq!(
            list.iter().map(|c| c.value).collect::<Vec<_>>(),
            vec![51, 222]
        );
        assert_eq!(list[0].nickname, "皮城女警 (Alias)");
        assert_eq!(list[0].real_name, "皮城女警真名");
    }

    #[test]
    fn today_is_a_well_formed_local_date() {
        let local = || {
            chrono::Local::now()
                .date_naive()
                .format("%Y-%m-%d")
                .to_string()
        };
        // 跨午夜时允许与前后任一次读数相同
        let before = local();
        let t = AppSearchBackend.today();
        let after = local();
        assert_eq!(t.len(), 10);
        assert!(super::super::date::parse_ymd(&t).is_some());
        assert!(t == before || t == after);
    }
}
