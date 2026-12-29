// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use log::info;
use rank_analysis_lib::lcu::api::asset as asset_api;
use rank_analysis_lib::state::AppState;
use rank_analysis_lib::{automation, command};
use tauri::Manager;

// NOTE: main is no longer async
fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    // 提权辅助模式（一键启动 / 清理 LOL 开机自启项时以 runas 拉起本程序）：
    // 跑完即退，不碰迁移 / 日志 / 上报 / 窗口。必须早于下方一切初始化。
    if let Some(code) = rank_analysis_lib::command::launcher::run_helper_from_args() {
        std::process::exit(code);
    }

    // 必须是第一条语句：下面的 reporting_enabled() 会直读 config.yaml，
    // observability::init() 会在 device_id 缺失时生成并写盘。
    // 迁移晚于任一处，老用户的配置或匿名设备 ID 就会被新生成的空数据挤掉。
    // logger 此刻尚未安装，结论先带回来，等 set_boxed_logger 之后再补打。
    let migration = rank_analysis_lib::migrate::migrate_legacy_data();

    // 初始化日志，默认 info 级别，可通过 RUST_LOG 环境变量覆盖
    if std::env::var("RUST_LOG").is_err() {
        std::env::set_var("RUST_LOG", "info");
    }

    // 配置日志格式，显示时间、级别、文件名、行号和消息。先 build 不 init，
    // 之后按是否开启上报决定是否用 SentryLogger 包一层转发到 Sentry Logs。
    let console_logger = env_logger::Builder::from_default_env()
        .format_timestamp_millis()
        .format(|buf, record| {
            use std::io::Write;
            // 提取文件名（不含路径）
            let file = record.file().unwrap_or("unknown");
            let file_name = file.split(['/', '\\']).next_back().unwrap_or(file);

            writeln!(
                buf,
                "[{} {} {}:{}] {}",
                buf.timestamp_millis(),
                record.level(),
                file_name,
                record.line().unwrap_or(0),
                record.args()
            )
        })
        .build();
    let max_level = console_logger.filter();
    log::set_max_level(max_level);

    // 是否开启错误上报（debug 默认开 / release 需用户在设置中 opt-in）。
    let reporting_on = rank_analysis_lib::observability::reporting_enabled();

    // 安装全局 logger：上报开启时用 SentryLogger 包住控制台 logger，把所有 `log`
    // 记录在打印到控制台的同时转发为 Sentry Structured Logs（全级别 → Log）。
    // 转发前由 observability::scrub_log（before_send_log）脱敏，避免 LCU 令牌 / puuid
    // 外传。上报关闭时只走控制台，行为同从前。
    if reporting_on {
        use sentry::integrations::log::{LogFilter, SentryLogger};
        let logger = SentryLogger::with_dest(console_logger).filter(|_| LogFilter::Log);
        let _ = log::set_boxed_logger(Box::new(logger));
    } else {
        let _ = log::set_boxed_logger(Box::new(console_logger));
    }

    info!("========================================");
    info!("Starting Tauri application with Asset Protocol");
    // CWD 仅作参考：数据落点已不依赖它（见 `paths` 模块），但排障时知道进程被谁以什么
    // 姿势拉起仍然有用。
    info!("Current working directory: {:?}", std::env::current_dir());
    info!(
        "Config file path: {}",
        rank_analysis_lib::paths::config_file().display()
    );
    info!("========================================");

    // 迁移结论补打（迁移本身跑在 logger 之前）。这是线上排查
    // 「老用户升级后配置丢了吗」的唯一证据源。
    if !migration.migrated.is_empty() {
        info!("已从旧安装目录迁移: {}", migration.migrated.join(", "));
    }
    for err in &migration.errors {
        log::warn!("迁移失败(已忽略，不阻断启动): {}", err);
    }

    // 初始化错误上报（创建 Sentry client + guard）。
    // guard 必须存活到 .run() 返回，否则事件 / 日志无法 flush。
    let _sentry_guard = rank_analysis_lib::observability::init();

    // 清理上一次便携版自更新留下的 .old / .new。放在这里而不是更早：此时 logger 与
    // 上报都已就绪，清理结果能留痕。刚更新完的那次启动通常删不掉 .old（旧进程可能
    // 还没退干净），属预期内，下次启动会再试。
    rank_analysis_lib::command::portable_update::cleanup_stale_artifacts();

    let mut app_builder = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .register_asynchronous_uri_scheme_protocol("asset", move |_ctx, request, responder| {
            let path = request.uri().path();
            // path is like /champion/123
            let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();

            if parts.len() < 2 {
                responder.respond(
                    tauri::http::Response::builder()
                        .status(404)
                        .body(Vec::new())
                        .unwrap(),
                );
                return;
            }

            let kind = parts[0].to_string();
            let id = match parts[1].parse::<i64>() {
                Ok(i) => i,
                Err(_) => {
                    responder.respond(
                        tauri::http::Response::builder()
                            .status(400)
                            .body(Vec::new())
                            .unwrap(),
                    );
                    return;
                }
            };

            // 异步处理：绝不阻塞 webview 资源加载线程。缓存未就绪（启动竞态）时，
            // get_asset_binary 内部会后台自愈一次 init（见 asset::ensure_caches_ready），
            // 就绪后再通过 responder 回包——首屏冷启动也能自动补上图标，无需手动刷新。
            //
            // Cache-Control: no-store —— 成功响应命中 Rust 端 BINARY_CACHE 是 O(1)，
            // 重新请求成本可忽略；失败响应不被浏览器负缓存，cache 就绪后下次请求即恢复。
            //
            // Access-Control-Allow-Origin: * —— 战报图导出要 fetch 图标转 data URL 画进 canvas，
            // asset 协议与页面不同源，不带这个头会被 CORS 拦下、导出的图里头像空白。
            // 只是本地英雄 / 物品图标，对任意来源开放无风险。
            tauri::async_runtime::spawn(async move {
                let response = match asset_api::get_asset_binary(kind, id).await {
                    Ok((bytes, mime)) => tauri::http::Response::builder()
                        .header("Content-Type", mime)
                        .header("Cache-Control", "no-store")
                        .header("Access-Control-Allow-Origin", "*")
                        .body(bytes)
                        .unwrap(),
                    Err(e) => tauri::http::Response::builder()
                        .status(404)
                        .header("Cache-Control", "no-store")
                        .body(e.into_bytes())
                        .unwrap(),
                };
                responder.respond(response);
            });
        })
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            command::ai::cancel_ai_stream,
            command::ai_review::analyze_match_ai,
            rank_analysis_lib::match_review::get_match_review,
            rank_analysis_lib::match_review::infer_positions,
            rank_analysis_lib::match_review::rebuttal::request_label_rebuttal,
            command::ai_game::analyze_game_ai,
            command::ai_search::parse_match_query,
            command::ai_search::clear_match_query_cache,
            command::ai_tags::suggest_tags,
            command::ai_tags::mark_tag_suggestion_adopted,
            command::ai::get_ai_config,
            command::ai_model::explain_ai_models,
            rank_analysis_lib::match_review::review_model_version,
            command::ai::check_claude_region,
            command::ai::prewarm_claude_relay,
            command::ai_endpoint::list_ai_models,
            command::ai_endpoint::test_ai_endpoint,
            command::asset::get_asset_details,
            command::bp::get_bp_decision,
            command::bp::get_bp_panel,
            command::bp::bp_hover,
            command::bp::bp_confirm,
            command::bp_suggest::get_bp_suggest,
            command::champion_build::get_champion_build,
            command::rune_page::apply_rune_page,
            command::rune_page::get_last_applied_rune,
            command::rune_page::get_rune_control,
            command::rune_page::set_rune_paused,
            command::config::put_config,
            command::config::get_config,
            // command::config::get_http_server_port,
            command::config::get_champion_options,
            command::config::get_game_modes,
            command::get_summoner_by_puuid,
            command::get_summoner_by_name,
            command::get_my_summoner,
            command::chat::get_friends,
            command::rank::get_rank_by_name,
            command::rank::get_rank_by_puuid,
            command::rank::get_win_rate_by_name_mode,
            command::rank::get_win_rate_by_puuid_mode,
            command::hidden_mmr::get_hidden_mmr,
            command::hidden_mmr::get_lp_history,
            command::match_label::save_match_label,
            command::match_label::get_match_label,
            command::match_label::retry_match_label_uploads,
            command::match_label::get_ended_game,
            command::match_label::track_share_card,
            rank_analysis_lib::postgame_toast::postgame_toast_open_main,
            rank_analysis_lib::postgame_toast::track_postgame_toast,
            command::match_history::get_match_history_by_puuid,
            command::match_history::get_match_history_by_name,
            command::match_history::get_filter_match_history_by_name,
            command::match_history::get_game_by_id,
            command::user_tag::get_user_tag_by_puuid,
            command::user_tag::get_user_tag_by_name,
            command::user_tag_config::get_all_tag_configs,
            command::user_tag_config::save_tag_configs,
            command::info::get_platform_name_by_name,
            command::session::get_session_data,
            command::fandom::update_fandom_data,
            command::fandom::get_aram_balance,
            command::fandom::get_champion_patch_note,
            command::opgg::update_opgg_data,
            command::opgg::get_champion_meta,
            command::opgg::get_lane_counters,
            command::opgg::list_champion_metas,
            command::opgg::get_opgg_status,
            command::opgg::get_matchup_list,
            command::opgg::get_matchup_detail,
            command::system::relaunch_as_admin,
            command::system::get_device_id,
            command::system::get_asset_prefix,
            command::system::get_platform,
            command::portable_update::get_install_form,
            command::portable_update::portable_self_update,
            command::launcher::launch_league,
            command::launcher::close_league,
            command::launcher::get_lol_autostart_blocked,
            command::launcher::purge_lol_autostart_elevated,
            command::replay::get_replay_availability,
            command::replay::start_replay_download,
            command::replay::is_replay_ready,
            command::replay::watch_replay,
            command::sgp::get_sgp_regions,
            command::sgp::get_current_sgp_region,
            command::sgp::get_sgp_match_history_by_name,
            command::cloud_sync::cloud_pull_notes,
            command::cloud_sync::cloud_push_notes,
            command::cloud_sync::read_text_file,
            command::cloud_sync::cloud_pull_config,
            command::cloud_sync::cloud_push_config,
            command::cloud_sync::get_cloud_config_snapshot,
            command::cloud_sync::apply_config_snapshot,
            command::cloud_sync::export_backup,
        ]);

    #[cfg(debug_assertions)]
    {
        app_builder = app_builder.plugin(
            tauri_plugin_mcp_bridge::Builder::new()
                .bind_address("127.0.0.1")
                .build(),
        );
    }

    // 仅在错误上报开启时注册 Sentry 插件（插件会向 webview 注入 @sentry/browser，
    // 使前端事件也经 Rust SDK 统一发送）。
    if let Some(ref client) = _sentry_guard {
        app_builder = app_builder.plugin(tauri_plugin_sentry::init(client));
    }

    app_builder = app_builder.setup(move |app| {
        // 启动时先清一次 LOL 开机自启项：覆盖「游戏没开就用工具」的场景；
        // 无权限残留由前端挂载后查询 get_lol_autostart_blocked 得知。
        let purge_handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            command::launcher::purge_and_report(&purge_handle);
        });

        // 主窗口隐藏启动（tauri.conf.json visible:false），由前端 mount 后 show（src/boot.ts）。
        // 3s 兜底：前端脚本加载失败等异常时仍把窗口亮出来，防止窗口永不出现
        let reveal_handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            if let Some(window) = reveal_handle.get_webview_window("main") {
                if !window.is_visible().unwrap_or(true) {
                    log::warn!("main window still hidden after 3s, forcing show");
                    let _ = window.show();
                }
            }
        });

        // 配置变更 → 通知前端调度防抖云推送。只发云同步口径内的键:
        // 黑名单键(含 configLastSyncAt 这类同步自身写的标记)不发,否则
        // 每次同步落盘标记又触发下一轮同步,永不收敛。
        // 覆盖两条写路径:前端 putConfigByIpc 与 Rust 直写(如 save_tag_configs)。
        let config_event_handle = app.handle().clone();
        rank_analysis_lib::config::register_on_change_callback(move |key, _| {
            if rank_analysis_lib::config::allowed_in_cloud(key) {
                use tauri::Emitter;
                let _ = config_event_handle.emit("config-changed", key);
            }
        });

        // 启动自动化系统
        let warm_handle = app.handle().clone();
        let automation_handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            log::info!("Starting automation system...");
            tokio::spawn(async move {
                automation::start_automation(automation_handle).await;
            });

            // Initialize asset caches
            asset_api::init().await;

            // OP.GG 数据预热：失败仅告警，不阻塞启动（对局页/AI 会按需再触发）。
            let opgg_state = warm_handle.state::<AppState>();
            for mode in ["ranked", "aram"] {
                match rank_analysis_lib::command::opgg::ensure_opgg_snapshot(&opgg_state, mode)
                    .await
                {
                    Ok((snap, stale)) => log::info!(
                        "OP.GG warmup {}: patch {}, stale={}",
                        mode,
                        snap.patch,
                        stale
                    ),
                    Err(e) => log::warn!("OP.GG warmup {} failed: {}", mode, e),
                }
            }
        });

        // 启动游戏状态监听器
        let app_handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            rank_analysis_lib::game_state_monitor::start_game_state_monitor(app_handle).await;
        });

        // Start Fandom data update schedule (every 2 hours)
        let fandom_handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            loop {
                match rank_analysis_lib::fandom::api::fetch_aram_balance_data().await {
                    Ok(data) => {
                        let state = fandom_handle.state::<AppState>();
                        let count = data.len();
                        for (id, balance) in data {
                            state.fandom_cache.insert(id, balance).await;
                        }
                        info!("Updated Fandom ARAM balance data. Count: {}", count);
                    }
                    Err(e) => {
                        log::error!("Failed to update Fandom data: {}", e);
                    }
                }
                tokio::time::sleep(tokio::time::Duration::from_secs(2 * 60 * 60)).await;
            }
        });

        Ok(())
    });

    // debug 构建启动时发一条冒烟事件，便于在 Sentry 面板确认链路打通（release 不发）。
    #[cfg(debug_assertions)]
    if _sentry_guard.is_some() {
        sentry::capture_message(
            "Sentry integration smoke test (debug startup)",
            sentry::Level::Info,
        );
    }

    app_builder
        .run(tauri::generate_context!())
        .expect("error while building tauri application");

    Ok(())
}
