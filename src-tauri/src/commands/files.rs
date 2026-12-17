use serde_json::json;
use tauri::{AppHandle, Manager};

use crate::executor;
use crate::models::SearchSnapshot;
use crate::orchestrator::intent::ToolCall;
use crate::orchestrator::result::ToolResult;
use crate::state::AppState;

/// 结果窗口启动时读取当前快照；没有搜索过时返回 null。
/// 读的是 `SearchState` 里的唯一快照，与可信索引同源。
#[tauri::command]
pub fn files_snapshot(app: AppHandle) -> Option<SearchSnapshot> {
    app.state::<AppState>()
        .search
        .lock()
        .ok()
        .and_then(|state| state.snapshot())
}

/// 文件面板直接调用：复用统一执行链，保证同样经过白名单与参数校验。
///
/// 返回**本次请求**的快照，而不是执行完去读全局 last_search：
/// 两次并发搜索时，全局槽位可能已经被另一次接管，读回来就不是本次的结果（Q02）。
#[tauri::command]
pub async fn search_files(
    app: AppHandle,
    query: String,
    limit: Option<u32>,
) -> Result<SearchSnapshot, String> {
    let call = ToolCall {
        tool: "file.search".into(),
        arguments: json!({ "query": query, "limit": limit.unwrap_or(20) }),
        requires_confirmation: false,
    };
    // run_search 内部自己做策略校验：被拒绝时同样返回带 error 的本次快照
    Ok(executor::run_search(&app, &call.arguments).await.snapshot)
}

#[tauri::command]
pub async fn reveal_file(app: AppHandle, id: String) -> Result<ToolResult, String> {
    let call = ToolCall {
        tool: "file.reveal".into(),
        arguments: json!({ "id": id }),
        requires_confirmation: false,
    };
    Ok(executor::execute(&app, &call).await)
}

/// 打开文件只接受搜索结果里的可信 ID，并按类型策略决定能否交给默认程序（Q09）。
///
/// 旧实现直接 `explorer.exe <path>`：搜索结果里的 exe / lnk / 脚本会被直接执行，
/// 等于把「搜索」变成了「启动程序」的入口。
#[tauri::command]
pub fn open_file(app: AppHandle, id: String) -> Result<ToolResult, String> {
    Ok(executor::open_file_by_id(&app, &id))
}
