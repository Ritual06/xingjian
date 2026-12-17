//! 星盘抽屉直接办的事：开软件、调音量。不经过模型，但走同一个执行器（同样的白名单与读回）。

use serde_json::json;
use tauri::AppHandle;

use crate::executor;
use crate::orchestrator::intent::ToolCall;
use crate::orchestrator::result::ToolResult;
use crate::services::{apps, volume};

/// 开始菜单里登记过的软件名（已去掉卸载/帮助类条目，按名字去重，最多 300 个）。
/// 只给名字不给路径：前端只能拿名字回来点，路径始终由后端解析。
#[tauri::command]
pub async fn apps_list() -> Vec<String> {
    tokio::task::spawn_blocking(|| {
        let mut names: Vec<String> = apps::candidates().into_iter().map(|e| e.name).collect();
        names.sort_by_key(|name| name.to_lowercase());
        names
    })
    .await
    .unwrap_or_default()
}

/// 一批软件的图标（名字 → PNG data URL）。前端只传名字，路径仍由后端按开始菜单解析；
/// 取不到图标的名字不出现在结果里，前端退回首字。一次最多 60 个，避免一次解码太多卡住抽屉。
#[tauri::command]
pub async fn apps_icons(names: Vec<String>) -> std::collections::HashMap<String, String> {
    tokio::task::spawn_blocking(move || {
        let by_name: std::collections::HashMap<String, std::path::PathBuf> =
            apps::candidates().into_iter().map(|e| (e.name, e.path)).collect();
        names
            .into_iter()
            .take(60)
            .filter_map(|name| {
                let path = by_name.get(&name)?;
                let url = crate::services::app_icon::icon_data_url(path)?;
                Some((name, url))
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// 按名字打开一个已安装的软件（名字来自 `apps_list`）。
#[tauri::command]
pub async fn app_launch(app: AppHandle, name: String) -> ToolResult {
    let call = ToolCall {
        tool: "app.launch".into(),
        arguments: json!({ "name": name }),
        requires_confirmation: false,
    };
    executor::execute(&app, &call).await
}

#[tauri::command]
pub async fn system_volume_get() -> Result<u64, String> {
    volume::get().await
}

/// 设系统音量（0–100），返回带读回证据的结果。
#[tauri::command]
pub async fn system_volume_set(app: AppHandle, value: u64) -> ToolResult {
    let call = ToolCall {
        tool: "system.volume".into(),
        arguments: json!({ "value": value }),
        requires_confirmation: false,
    };
    executor::execute(&app, &call).await
}
