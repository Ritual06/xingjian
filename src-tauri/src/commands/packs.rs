//! 设置页「资源包」：看看装了哪些模型与语音包，导入新的。

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::services::packs;
use crate::state::{imported_models_dir, imported_voice_dir, model_roots, AppState};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInfo {
    /// 找得到的 Qwen 对话模型：文件名（去掉 mmproj、嵌入模型）
    pub models: Vec<String>,
    pub has_4b: bool,
    pub has_2b: bool,
    /// 知更鸟语音包是否就位（本次运行检测到的）
    pub voice_ready: bool,
    /// 导入目录里有语音包但本次运行还没用上（导入后需要重启）
    pub voice_pending_restart: bool,
}

#[tauri::command]
pub async fn packs_info(app: AppHandle) -> PackInfo {
    let roots = model_roots(&app);
    let voice_ready = app.state::<AppState>().tts.gsv.available();
    tauri::async_runtime::spawn_blocking(move || {
        let mut opts = crate::models::LocalLlmSettings::default();
        let mut names = Vec::new();
        let mut sizes = [false, false];
        for (i, size) in ["4b", "2b"].iter().enumerate() {
            opts.model_choice = (*size).into();
            if let Ok(p) = crate::services::llm_host::LlmHost::resolve_model(&opts, &roots) {
                sizes[i] = true;
                names.extend(p.file_name().and_then(|n| n.to_str()).map(str::to_string));
            }
        }
        let pending = !voice_ready
            && crate::services::gsv::imported_voice_root().is_some_and(|r| crate::services::gsv::is_voice_root(&r));
        PackInfo { models: names, has_4b: sizes[0], has_2b: sizes[1], voice_ready, voice_pending_restart: pending }
    })
    .await
    .unwrap_or(PackInfo { models: vec![], has_4b: false, has_2b: false, voice_ready, voice_pending_restart: false })
}

/// 选一个模型包导入。取消返回 Ok(None)。
#[tauri::command]
pub async fn import_model_pack(app: AppHandle) -> Result<Option<String>, String> {
    let dir = imported_models_dir(&app).ok_or("找不到应用数据目录")?;
    tauri::async_runtime::spawn_blocking(move || {
        let Some(src) = packs::pick_file("选择模型包", &[("模型包（.gguf / .zip）", "*.gguf;*.zip")]) else {
            return Ok(None);
        };
        let got = packs::import_model(&src, &dir)?;
        let names: Vec<String> =
            got.iter().filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string)).collect();
        Ok(Some(format!("已导入：{}", names.join("、"))))
    })
    .await
    .map_err(|e| format!("导入任务失败：{e}"))?
}

/// 选一个语音包导入。导入后要重启星笺才会用上（语音服务的位置在启动时确定）。
#[tauri::command]
pub async fn import_voice_pack(app: AppHandle) -> Result<Option<String>, String> {
    let dir = imported_voice_dir(&app).ok_or("找不到应用数据目录")?;
    // 正在用的就是导入目录里的旧包：先让服务退出，否则文件被占用挪不开
    app.state::<AppState>().tts.gsv.shutdown();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(src) = packs::pick_file("选择语音包", &[("语音包（.zip）", "*.zip")]) else {
            return Ok(None);
        };
        packs::import_voice(&src, &dir)?;
        Ok(Some("语音包已导入，重启星笺后生效".to_string()))
    })
    .await
    .map_err(|e| format!("导入任务失败：{e}"))?
}
