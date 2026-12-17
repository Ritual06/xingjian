mod command_events;
mod commands;
mod executor;
mod fullscreen;
mod layout;
mod models;
mod orchestrator;
mod pet_hit;
mod services;
mod settings;
mod single_instance;
mod state;

use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, RunEvent, WindowEvent,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::commands::windows::{
    apply_game_mode, flush_pending_layout, restore_layout, schedule_layout_save, show_window_impl,
    spawn_layout_flusher, summon_stage, toggle_visible_persisted,
};
use crate::settings::SettingsPatch;
use crate::state::{settings_path, AppState};

/// 创建托盘菜单：跟她说话、信笺本、桌宠、游戏模式、退出
fn build_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let talk = MenuItem::with_id(app, "talk", "跟她说话", true, None::<&str>)?;
    let show = MenuItem::with_id(app, "show", "打开信笺本", true, None::<&str>)?;
    let pet = MenuItem::with_id(app, "pet", "显示 / 隐藏桌面上的她", true, None::<&str>)?;
    let game = MenuItem::with_id(app, "game", "游戏模式（暂时隐身）", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&talk, &show, &pet, &game, &sep, &quit])?;

    let mut builder = TrayIconBuilder::with_id("qdc-tray")
        .tooltip("星笺")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "talk" => summon_stage(app),
            "show" => show_window_impl(app, "main"),
            "pet" => toggle_visible_persisted(app, "pet"),
            "game" => {
                // 以单写者里的最新值为准，避免托盘与设置界面各写一份副本
                let current = app.state::<AppState>().settings.settings().game_mode.manual;
                apply_game_mode(app, !current);
            }
            "quit" => {
                log::info!("用户从托盘退出");
                // 退出前把还没落盘的布局同步写掉，否则最后一次拖动会丢
                flush_pending_layout(app, true);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::DoubleClick { .. } = event {
                summon_stage(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    Ok(())
}

/// 应用标识：改名「星笺」后也不变，否则设置、导入的模型包与语音包都会找不到
pub const IDENTIFIER: &str = "com.yunjian.desktop";

/// 当前登记的「按住说话」快捷键（与唤起对话框的主快捷键分开记）
static VOICE_KEY: std::sync::Mutex<Option<tauri_plugin_global_shortcut::Shortcut>> = std::sync::Mutex::new(None);

fn is_voice_key(shortcut: &tauri_plugin_global_shortcut::Shortcut) -> bool {
    VOICE_KEY.lock().ok().and_then(|k| *k).is_some_and(|k| k.id() == shortcut.id())
}

/// 登记「按住说话」快捷键：先注销旧的；空字符串表示不用。主快捷键不受影响。
pub fn register_voice_shortcut(app: &tauri::AppHandle, key: &str) -> Result<(), String> {
    use tauri_plugin_global_shortcut::Shortcut;
    let gs = app.global_shortcut();
    if let Ok(mut current) = VOICE_KEY.lock() {
        if let Some(old) = current.take() {
            let _ = gs.unregister(old);
        }
    }
    let key = key.trim();
    if key.is_empty() {
        return Ok(());
    }
    let sc: Shortcut = key.parse().map_err(|e| format!("快捷键「{key}」写法不对：{e}"))?;
    gs.register(sc).map_err(|e| format!("快捷键「{key}」被占用：{e}"))?;
    if let Ok(mut current) = VOICE_KEY.lock() {
        *current = Some(sc);
    }
    Ok(())
}

/// 不常驻时的回收：每 30 秒看一次，闲置超过 5 分钟就释放（模型退出进程；语音服务整个退出）
fn spawn_idle_reaper(app: tauri::AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(30));
        let state = app.state::<AppState>();
        let s = state.settings.settings();
        let idle = crate::services::llm_host::IDLE_UNLOAD;
        if s.local_llm.builtin && !s.local_llm.resident && state.llm.is_running() && state.llm.idle_for() > idle {
            log::info!("内置模型闲置超过 5 分钟（未设常驻），退出释放显存");
            state.llm.stop();
        }
        let gsv = &state.tts.gsv;
        if !s.voice_resident && gsv.running() && gsv.idle_for() > idle && !gsv.speaking() {
            log::info!("语音服务闲置超过 5 分钟（未设常驻），退出释放显存");
            gsv.shutdown();
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // 必须早于建窗与读配置：第二个实例连 SettingsStore 都不该构造（F3/D34）
    let Some(activation) = single_instance::ensure_single(std::env::var_os("QDC_CONFIG_DIR").as_deref()) else {
        return;
    };

    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    // 按住说话：按下唤起对话框并开始听，松开结束（前端收 stage/ptt）
                    if is_voice_key(shortcut) {
                        let down = event.state() == ShortcutState::Pressed;
                        if down {
                            summon_stage(app);
                        }
                        let _ = app.emit("stage/ptt", down);
                        return;
                    }
                    if event.state() == ShortcutState::Pressed {
                        summon_stage(app);
                    }
                })
                .build(),
        )
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            commands::assistant::send_command,
            commands::assistant::service_status,
            commands::assistant::vram_budget,
            commands::assistant::load_settings,
            commands::assistant::lm_model_ids,
            commands::assistant::save_settings,
            commands::assistant::tool_list,
            commands::files::search_files,
            commands::files::files_snapshot,
            commands::files::reveal_file,
            commands::files::open_file,
            commands::music::music_connection,
            commands::music::music_now_playing,
            commands::music::music_control,
            commands::speech::speech_status,
            commands::speech::speech_transcribe,
            commands::speech::speech_listen,
            commands::speech::speech_stop,
            commands::speech::speech_cancel,
            commands::speech::speech_capture_status,
            commands::tts::tts_speak,
            commands::tts::tts_stop,
            commands::tts::tts_status,
            commands::windows::show_window,
            commands::windows::hide_window,
            commands::windows::toggle_window,
            commands::windows::close_window,
            commands::windows::set_always_on_top,
            commands::windows::start_window_drag,
            commands::windows::set_game_mode,
            commands::windows::stage_info,
            commands::windows::stage_next_monitor,
            commands::windows::stage_drop_pet,
            commands::windows::set_stage_hit,
            commands::windows::set_stage_capture,
            commands::windows::stage_focus,
            commands::desk::apps_list,
            commands::desk::apps_icons,
            commands::assistant::default_persona,
            commands::packs::packs_info,
            commands::packs::import_model_pack,
            commands::packs::import_voice_pack,
            commands::desk::app_launch,
            commands::desk::system_volume_get,
            commands::desk::system_volume_set,
            commands::windows::set_pet_live2d,
            commands::windows::set_window_visible,
            commands::windows::save_layout,
            commands::windows::quit_app,
            commands::assistant::settings_status,
            commands::assistant::retry_settings_write,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            // 重复启动的唤起：由本进程自己走托盘「显示主界面」同一路径，不能让别的进程直接 ShowWindow（D35）
            if let Some(activation) = activation {
                let handle = handle.clone();
                single_instance::spawn_activation_listener(activation, move || {
                    let target = handle.clone();
                    if let Err(error) = handle.run_on_main_thread(move || show_window_impl(&target, "main")) {
                        log::warn!("单实例：切回主线程显示主面板失败：{error}");
                    }
                });
            }
            // 窗口在配置中初始隐藏；先校验设置路径，失败时直接中止启动，不进入显窗恢复流程。
            let path = settings_path(&handle).map_err(|error| {
                log::error!("无法确定设置文件路径：{error}");
                std::io::Error::new(std::io::ErrorKind::InvalidInput, error)
            })?;
            // 设置文件的唯一读者/写者：损坏时自动备份并回默认值
            app.state::<AppState>()
                .settings
                .attach(path);
            let mut settings = app.state::<AppState>().settings.settings();

            // 采集事件转发（N4.3）：sidecar 的 `asr.capture` → 前端 `speech/capture`。
            // 回调在 reader 线程里跑，这里只做一次 emit，不做任何阻塞操作。
            {
                let handle = handle.clone();
                app.state::<AppState>().speech.set_event_sink(Some(std::sync::Arc::new(
                    move |name: &str, payload: &serde_json::Value| {
                        if name != "asr.capture" {
                            // 其他事件仍只记日志：不扩大对外事件面
                            return;
                        }
                        let kind = payload.get("type").and_then(|value| value.as_str());
                        if matches!(
                            kind,
                            Some(
                                "capture.timeout"
                                    | "capture.error"
                                    | "capture.stopped"
                                    | "capture.cancelled"
                            )
                        ) {
                            if let Some(session_id) =
                                payload.get("sessionId").and_then(|value| value.as_str())
                            {
                                // 按会话 id 做短状态更新，不等待 TTS gate，也不持有 sidecar 请求锁。
                                handle.state::<AppState>().tts.end_capture(session_id);
                            }
                        }
                        let field = |key: &str| {
                            payload
                                .get(key)
                                .cloned()
                                .unwrap_or(serde_json::Value::Null)
                        };
                        let body = serde_json::json!({
                            "kind": field("type"),
                            "sessionId": field("sessionId"),
                            "state": field("state"),
                            "error": field("error"),
                            "durationMs": field("durationMs"),
                        });
                        if let Err(error) = handle.emit("speech/capture", body) {
                            log::warn!("采集事件转发失败：{error}");
                        }
                    },
                )));
            }

            fullscreen::start(&handle);
            restore_layout(&handle);
            pet_hit::spawn(handle.clone());
            spawn_layout_flusher(handle.clone());

            // 快捷键可能被输入法/其他工具占用：按顺序尝试备用键，并把实际生效的写回设置
            let candidates = [
                settings.shortcut.clone(),
                "Ctrl+Alt+Q".to_string(),
                "Ctrl+Shift+Space".to_string(),
            ];
            let mut registered: Option<String> = None;
            for candidate in &candidates {
                if candidate.is_empty() {
                    continue;
                }
                match app.global_shortcut().register(candidate.as_str()) {
                    Ok(()) => {
                        registered = Some(candidate.clone());
                        break;
                    }
                    Err(e) => log::warn!("快捷键 {candidate} 注册失败：{e}"),
                }
            }

            match registered {
                Some(actual) => {
                    if actual != settings.shortcut {
                        log::info!("快捷键 {} 被占用，已改用 {actual}", settings.shortcut);
                        settings.shortcut = actual.clone();
                        // 走单写者：失败会留下 dirty 状态，界面可提示「未保存」
                        match app
                            .state::<AppState>()
                            .settings
                            .apply(SettingsPatch::shortcut(actual))
                        {
                            Ok(save) => commands::windows::broadcast_settings(&handle, &save),
                            Err(e) => log::warn!("保存回退快捷键失败：{e}"),
                        }
                    }
                }
                None => log::error!("所有候选快捷键都注册失败，对话框只能点桌宠或从托盘打开"),
            }
            if let Err(e) = register_voice_shortcut(&handle, &settings.voice_shortcut) {
                log::warn!("按住说话快捷键未生效：{e}");
            }
            spawn_idle_reaper(handle.clone());

            if let Err(e) = build_tray(app) {
                log::error!("托盘创建失败：{e}");
            }

            // 依次预热：先内置对话模型（约 3 GB 显存），再知更鸟语音。
            // 不能并行：语音服务加载前会检查空闲显存，模型加载到一半时 8 GB 卡会被误判为不够。
            {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    let state = handle.state::<AppState>();
                    if crate::state::game_mode_active(&handle) {
                        return;
                    }
                    let settings = state.settings.settings();
                    // 不常驻就不预热：用到时再加载
                    if settings.local_llm.resident {
                        if let Err(e) = crate::state::ensure_builtin_llm(&handle, std::time::Duration::from_secs(60)) {
                            log::warn!("内置模型预热失败：{e}");
                        }
                    }
                    let tts_on = settings.voice_resident
                        && !crate::state::game_mode_active(&handle)
                        && !matches!(settings.tts, crate::models::TtsMode::Off);
                    if tts_on && state.tts.gsv.available() {
                        if let Err(e) = state.tts.gsv.ensure_running(std::time::Duration::from_secs(30)) {
                            log::warn!("知更鸟语音预热失败（将回退本地播报）：{e}");
                        }
                    }
                });
            }

            log::info!("星笺启动完成");
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                // 关闭按钮只隐藏，退出统一走托盘，避免误关桌宠
                api.prevent_close();
                let _ = window.hide();
            }
            WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                // 拖动/缩放后回写布局：尾沿防抖，由后台调度线程统一落盘
                schedule_layout_save(window.app_handle(), window.label());
            }
            WindowEvent::ScaleFactorChanged { .. } if window.label() == "pet" => {
                // 舞台窗口换了缩放比：等这次消息处理完再重新铺满（在事件回调里直接改尺寸会重入）
                let app = window.app_handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    let target = app.clone();
                    let _ = app.run_on_main_thread(move || commands::windows::refit_stage(&target));
                });
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("启动 Tauri 应用失败")
        .run(|app, event| {
            // 正常退出（含系统关机、任务栏关闭）也把未落盘的布局刷掉
            if let RunEvent::ExitRequested { .. } = event {
                flush_pending_layout(app, true);
            }
        });
}
