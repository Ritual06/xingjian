//! 语音播报命令（N4.4）。
//!
//! 三条边界：
//! - 播报**不是**工具：模型不能通过播报做任何系统操作，它只读文本；
//! - `tts_stop` 必须真的停（杀子进程），界面不能自己假装停了；
//! - `tts_status` 以子进程存活为准，供桌宠口型/界面状态使用，避免「以为在说」。

use tauri::{AppHandle, Manager};

use crate::services::tts::{neural_model_ready, Launcher, SpeakOutcome};
use crate::state::AppState;

/// 播报一段文本。`mode` 取设置里的 `tts`；关闭时返回 `started=false` 而不是报错。
#[tauri::command]
pub async fn tts_speak(app: AppHandle, text: String) -> Result<SpeakOutcome, String> {
    let mode = app.state::<AppState>().settings.settings().tts;
    let task = {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let dir = app.path().resource_dir().ok();
            let neural = neural_launcher(dir.as_deref());
            app.state::<AppState>().tts.speak_with(&text, mode, neural)
        })
    };
    task.await.map_err(|error| format!("播报任务失败：{error}"))?
}

/// 找到 speech-sidecar 且播报模型齐全时用本地神经网络语音，否则返回 None（回退 SAPI）。
/// 模型目录顺序：QDC_TTS_MODEL_DIR → sidecar 目录下 tts-model/ → 开发期仓库 .models/。
fn neural_launcher(resource_dir: Option<&std::path::Path>) -> Option<Launcher> {
    let spec = crate::services::speech::resolve_spec(resource_dir).ok()?;
    let mut candidates = Vec::new();
    if let Ok(dir) = std::env::var("QDC_TTS_MODEL_DIR") {
        if !dir.trim().is_empty() {
            candidates.push(std::path::PathBuf::from(dir.trim()));
        }
    }
    if let Some(dir) = spec.program.parent() {
        candidates.push(dir.join("tts-model"));
    }
    if let Some(repo) = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
        candidates.push(repo.join(".models"));
    }
    let model = candidates.into_iter().find(|d| neural_model_ready(d))?;
    let mut args = spec.args.clone();
    args.push("--tts".into());
    args.push(model.to_string_lossy().into_owned());
    Some(Launcher::Neural {
        program: spec.program,
        args,
        cwd: spec.cwd,
    })
}

/// 打断当前播报。返回是否真的停掉了正在进行的播报。
#[tauri::command]
pub fn tts_stop(app: AppHandle) -> bool {
    app.state::<AppState>().tts.stop()
}

/// 是否真的在播（子进程存活判定）。
#[tauri::command]
pub fn tts_status(app: AppHandle) -> bool {
    app.state::<AppState>().tts.speaking()
}
