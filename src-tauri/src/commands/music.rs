use serde_json::json;
use tauri::Manager;

use crate::models::{MusicConnection, NowPlaying};
use crate::orchestrator::result::ToolResult;
use crate::services::music;

/// 音乐控制：播放状态与控制经 WinRT 媒体会话真实读回，
/// 指定歌曲点播复用统一执行器，收藏顺序暂不可用。
#[tauri::command]
pub async fn music_connection() -> MusicConnection {
    music::connection().await
}
#[tauri::command]
pub async fn music_now_playing() -> NowPlaying {
    music::now_playing().await
}

#[tauri::command]
pub async fn music_control(
    app: tauri::AppHandle,
    action: String,
    payload: Option<serde_json::Value>,
) -> ToolResult {
    match action.as_str() {
        "pause" | "resume" | "next" | "previous" => {
            // 与自然语言入口共用同一把锁，避免两个入口同时切歌
            let state = app.state::<crate::state::AppState>();
            let _guard = state.music_lock.lock().await;
            music::control(&action).await
        }
        "play_track" => {
            let call = crate::orchestrator::intent::ToolCall {
                tool: "music.play_track".into(),
                arguments: payload.unwrap_or_else(|| json!({})),
                requires_confirmation: false,
            };
            crate::executor::execute(&app, &call).await
        }
        "play_liked" => music::liked_order_unavailable(),
        other => ToolResult::denied("music.unknown", format!("未知的音乐操作：{other}")),
    }
}
