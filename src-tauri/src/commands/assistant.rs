use serde_json::json;
use tauri::{AppHandle, Manager};

use crate::command_events;
use crate::executor;
use crate::models::AppSettings;
use crate::orchestrator::intent;
use crate::orchestrator::result::{CommandOutcome, Route};
use crate::services::lm_studio;
use crate::state::AppState;

/// 回合标识：前端可以带一个自生成的 id（这样它在 `await` 之前就能过滤事件），
/// 但只接受安全的短标识；其它情况由后端生成。
fn resolve_command_id(raw: Option<String>) -> String {
    let valid = raw
        .as_deref()
        .map(str::trim)
        .filter(|id| (8..=64).contains(&id.len()))
        .filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    match valid {
        Some(id) => id.to_string(),
        None => uuid::Uuid::new_v4().to_string(),
    }
}

/// 伴侣口吻的回复由本地模型生成；模型不在、超时或出错时返回 None，调用方保留模板文案。
/// 工具状态以 `result.status` 为准（卡片照常显示），模型只负责「怎么说」。
async fn companion_reply(
    app: &AppHandle,
    user_text: &str,
    result: Option<&crate::orchestrator::result::ToolResult>,
) -> Option<String> {
    if crate::state::ensure_builtin_llm_async(app, std::time::Duration::from_secs(20)).await.is_err() {
        return None;
    }
    let lm = app.state::<AppState>().lm_settings();
    let probe = lm_studio::probe(&lm.endpoint, &lm.model_id, 1500).await;
    let model = probe.effective_model?;
    let facts = result.map(|r| {
        let status = match r.status.as_str() {
            "success" => "成功",
            "failed" => "失败",
            "denied" => "被安全策略拒绝",
            _ => "已发出但还没确认生效",
        };
        format!("状态：{status}；详情：{}", r.message)
    });
    let budget = lm.timeout_ms.clamp(2000, 6000);
    let s = app.state::<AppState>().settings.settings();
    let system = lm_studio::system_prompt(&s.persona, &s.nickname, &lm_studio::local_clock());
    let call = lm_studio::compose_reply(&lm.endpoint, &model, &system, user_text, facts.as_deref(), budget);
    match tokio::time::timeout(std::time::Duration::from_millis(budget), call).await {
        Ok(Ok(text)) => Some(text),
        _ => None,
    }
}

/// 统一指令入口：规则优先，其次本地模型，最后明确告知需要补充信息。
///
/// 状态不再由前端「在 await 之后补发」，而是这里在真实时点广播
/// accepted / thinking / executing / 终态（Q05）。`commandId` 贯穿事件与结果。
#[tauri::command]
pub async fn send_command(
    app: AppHandle,
    text: String,
    command_id: Option<String>,
) -> Result<CommandOutcome, String> {
    let command_id = resolve_command_id(command_id);
    command_events::emit(&app, &command_id, "accepted", None, None);

    // 刚点过同名多版本的歌时，「要黄龄的」直接换成该歌手的版本
    let parsed = match crate::services::music::track_followup(&text) {
        Some(args) => {
            let title = args["title"].as_str().unwrap_or_default().to_string();
            intent::Intent::fixed(
                crate::orchestrator::intent::ToolCall {
                    tool: "music.play_track".into(),
                    arguments: args,
                    requires_confirmation: false,
                },
                format!("正在换成《{title}》的这个版本"),
            )
        }
        None => intent::parse(&text),
    };

    match parsed.route {
        Route::Fixed => {
            let Some(call) = parsed.call else {
                command_events::emit(&app, &command_id, "clarify", None, Some("没有找到可执行的工具"));
                return Ok(CommandOutcome::new(Route::Clarify, text, "没有找到可执行的工具")
                    .with_command_id(command_id));
            };
            command_events::emit(&app, &command_id, "executing", Some(&call.tool), None);
            let mut result = executor::execute(&app, &call).await;
            result.elapsed_ms = result.elapsed_ms.or(Some(0));
            let phase = command_events::terminal_phase(result.status.as_str());
            command_events::emit(&app, &command_id, phase, Some(&call.tool), Some(&result.message));
            let spoken = companion_reply(&app, &text, Some(&result)).await;
            let mut outcome = CommandOutcome::new(Route::Fixed, text, parsed.reply)
                .with_result(result)
                .with_command_id(command_id);
            if let Some(spoken) = spoken {
                outcome.reply = spoken;
            }
            Ok(outcome)
        }
        Route::Clarify => {
            command_events::emit(&app, &command_id, "clarify", None, Some(&parsed.reply));
            Ok(CommandOutcome::new(Route::Clarify, text, parsed.reply)
                .with_candidates(parsed.candidates)
                .with_command_id(command_id))
        }
        Route::Model => {
            command_events::emit(&app, &command_id, "thinking", None, None);
            let builtin = app.state::<AppState>().settings.settings().local_llm.builtin;
            let boot = crate::state::ensure_builtin_llm_async(&app, std::time::Duration::from_secs(40)).await;
            let lm = app.state::<AppState>().lm_settings();

            let probe = lm_studio::probe(&lm.endpoint, &lm.model_id, lm.timeout_ms).await;

            if !probe.connected {
                let reply = if builtin {
                    format!(
                        "这句话要本地模型来理解，但内置模型没能启动：{}。可以在设置里检查模型文件。",
                        boot.err().unwrap_or(probe.detail)
                    )
                } else {
                    format!(
                        "这条指令需要本地模型理解，但连接不到 LM Studio：{}。\
                         请在 LM Studio 的 Developer 页面启动 Local Server（127.0.0.1:1234）。",
                        probe.detail
                    )
                };
                command_events::emit(&app, &command_id, "clarify", None, Some(&reply));
                return Ok(CommandOutcome::new(Route::Clarify, text, reply)
                    .with_candidates(vec![
                        "暂停音乐".into(),
                        "下一首".into(),
                        "找人工智能数学基础报告".into(),
                    ])
                    .with_command_id(command_id));
            }

            let Some(model) = probe.effective_model.clone() else {
                let reply = format!(
                    "LM Studio 已连接，但没有可用的对话模型（{}）。请在 LM Studio 里下载或加载一个对话模型。",
                    probe.detail,
                );
                command_events::emit(&app, &command_id, "clarify", None, Some(&reply));
                return Ok(
                    CommandOutcome::new(Route::Clarify, text, reply).with_command_id(command_id)
                );
            };

            match lm_studio::infer_tool(
                &lm.endpoint,
                &model,
                lm.max_tokens,
                lm.timeout_ms,
                &text,
            )
            .await
            {
                Ok(call) => {
                    command_events::emit(&app, &command_id, "executing", Some(&call.tool), None);
                    let result = executor::execute(&app, &call).await;
                    let phase = command_events::terminal_phase(result.status.as_str());
                    command_events::emit(
                        &app,
                        &command_id,
                        phase,
                        Some(&call.tool),
                        Some(&result.message),
                    );
                    let spoken = companion_reply(&app, &text, Some(&result)).await;
                    let mut outcome = CommandOutcome::new(Route::Model, text, result.message.clone())
                        .with_result(result)
                        .with_command_id(command_id);
                    if let Some(spoken) = spoken {
                        outcome.reply = spoken;
                    }
                    Ok(outcome)
                }
                // 不是指令（问候、闲聊）：直接陪聊，不挂工具卡片
                Err(lm_studio::LmStudioError::NoTool) => {
                    let reply = companion_reply(&app, &text, None)
                        .await
                        .unwrap_or_else(|| "嗯嗯，我在呢～想让我帮你放歌、找文件，直接说就好。".into());
                    command_events::emit(&app, &command_id, "clarify", None, Some(&reply));
                    Ok(CommandOutcome::new(Route::Clarify, text, reply).with_command_id(command_id))
                }
                Err(e) => {
                    let reply = format!("没能解析出可执行的工具：{e}");
                    command_events::emit(&app, &command_id, "clarify", None, Some(&reply));
                    Ok(CommandOutcome::new(Route::Clarify, text, reply)
                        .with_command_id(command_id))
                }
            }
        }
        Route::Rejected => {
            command_events::emit(&app, &command_id, "denied", None, Some("该指令被策略拒绝"));
            Ok(
                CommandOutcome::new(Route::Rejected, text, "该指令被策略拒绝")
                    .with_command_id(command_id),
            )
        }
    }
}

#[tauri::command]
pub async fn lm_model_ids(app: AppHandle) -> Result<Vec<String>, String> {
    // 「读取模型列表」只对外部 LM Studio 有意义：直接读设置里的 LM Studio 端点
    let lm = app.state::<AppState>().settings.settings().lm_studio;
    let probe = lm_studio::probe(&lm.endpoint, &lm.model_id, lm.timeout_ms).await;
    probe.model_ids.ok_or(probe.detail)
}

/// `force=true` 用于界面上的「重新检测」，跳过 4 秒缓存。
#[tauri::command]
pub async fn service_status(
    app: AppHandle,
    force: Option<bool>,
) -> Result<Vec<crate::models::ServiceStatus>, String> {
    Ok(executor::service_status(&app, force.unwrap_or(false)).await)
}

#[tauri::command]
pub fn vram_budget() -> crate::models::VramBudget {
    executor::vram_budget()
}

#[tauri::command]
pub fn load_settings(app: AppHandle) -> Result<AppSettings, String> {
    Ok(app.state::<AppState>().settings.settings())
}

/// 设置状态：revision、是否有未落盘的改动、启动时的损坏告警。
#[tauri::command]
pub fn settings_status(app: AppHandle) -> crate::settings::SettingsStatus {
    app.state::<AppState>().settings.status()
}

/// 重试未落盘的设置（写盘失败后由用户触发）。
#[tauri::command]
pub fn retry_settings_write(app: AppHandle) -> crate::settings::SettingsSave {
    let save = app.state::<AppState>().settings.retry();
    crate::commands::windows::broadcast_settings(&app, &save);
    save
}

/// 设置面板保存：整份提交，但**不拥有**布局坐标与游戏模式开关（见 settings::SettingsPatch）。
///
/// 返回值带 revision 与 `persisted`：写盘失败时内存已生效，前端必须显示「未保存」而不是静默。
#[tauri::command]
pub fn save_settings(
    app: AppHandle,
    settings: AppSettings,
) -> Result<crate::settings::SettingsSave, String> {
    let store = &app.state::<AppState>().settings;
    let previous = store.settings();

    let mut save = store.apply(crate::settings::SettingsPatch {
        full: Some(settings),
        ..Default::default()
    })?;

    // 内置模型开关 / 换模型 / 换 KV 精度：关掉就立刻退出释放显存；换了则退出，下次用到按新参数拉起
    let (was, now) = (&previous.local_llm, &save.settings.local_llm);
    if !now.builtin
        || was.model_path != now.model_path
        || was.model_choice != now.model_choice
        || was.kv_cache != now.kv_cache
    {
        app.state::<AppState>().llm.stop();
    }
    // 关掉语音常驻且此刻没在说话：不等 5 分钟，现在就释放
    if previous.voice_resident && !save.settings.voice_resident {
        let gsv = &app.state::<AppState>().tts.gsv;
        if gsv.running() && !gsv.speaking() {
            gsv.shutdown();
        }
    }

    // 快捷键变化后立即重新注册；注册失败必须回退到上一组，
    // 否则旧窗口的过期设置会让快捷键彻底失效。
    if save.settings.shortcut != previous.shortcut {
        use tauri_plugin_global_shortcut::GlobalShortcutExt;
        let _ = app.global_shortcut().unregister_all();
        if let Err(e) = app.global_shortcut().register(save.settings.shortcut.as_str()) {
            log::warn!(
                "快捷键 {} 注册失败（{e}），回退到 {}",
                save.settings.shortcut,
                previous.shortcut
            );
            let _ = app.global_shortcut().register(previous.shortcut.as_str());
            save = store
                .apply(crate::settings::SettingsPatch::shortcut(
                    previous.shortcut.clone(),
                ))
                .unwrap_or(save);
            crate::commands::windows::broadcast_settings(&app, &save);
            crate::commands::windows::apply_settings_visibility(&app);
            return Err(format!(
                "快捷键 {} 无法注册（{e}），已保留 {}",
                save.settings.shortcut, previous.shortcut
            ));
        }
    }

    // 按住说话快捷键：自己变了要重登记；主快捷键变化时上面 unregister_all 也把它清掉了
    if save.settings.voice_shortcut != previous.voice_shortcut || save.settings.shortcut != previous.shortcut {
        if let Err(e) = crate::register_voice_shortcut(&app, &save.settings.voice_shortcut) {
            log::warn!("按住说话快捷键注册失败：{e}，回退到 {}", previous.voice_shortcut);
            let _ = crate::register_voice_shortcut(&app, &previous.voice_shortcut);
            let mut reverted = save.settings.clone();
            reverted.voice_shortcut = previous.voice_shortcut.clone();
            save = store
                .apply(crate::settings::SettingsPatch { full: Some(reverted), ..Default::default() })
                .unwrap_or(save);
            crate::commands::windows::broadcast_settings(&app, &save);
            return Err(format!("{e}，已保留 {}", previous.voice_shortcut));
        }
    }

    // 显隐统一走求值函数，与托盘/桌宠菜单保持同一套规则
    crate::commands::windows::apply_settings_visibility(&app);
    crate::commands::windows::broadcast_settings(&app, &save);
    Ok(save)
}

/// 设置页「她的性格」：留空时用的默认人设，给用户当参考与「恢复默认」
#[tauri::command]
pub fn default_persona() -> &'static str {
    lm_studio::DEFAULT_PERSONA
}

/// 供调试与手动验收：返回白名单工具清单
#[tauri::command]
pub fn tool_list() -> serde_json::Value {
    json!(
        crate::orchestrator::tool_registry::TOOLS
            .iter()
            .map(|t| json!({
                "name": t.name,
                "params": t.params,
                "description": t.description,
                "risk": match t.risk {
                    crate::orchestrator::tool_registry::Risk::Safe => "safe",
                    crate::orchestrator::tool_registry::Risk::Confirm => "confirm",
                    crate::orchestrator::tool_registry::Risk::Deny => "deny",
                }
            }))
            .collect::<Vec<_>>()
    )
}
