//! 回合生命周期事件（Q05）。
//!
//! 旧实现里 `executing` 是在 `await sendCommand` **之后**由前端补发的——
//! 界面上的「正在执行」其实发生在执行已经结束的那一刻，属于假状态。
//! 现在由 Rust 在真实时点发事件，并带上：
//!
//! - `command_id`：哪一次回合。被动窗口（桌宠、音乐组件）只应用当前回合的事件；
//! - `sequence`：同一回合内严格递增。乱序到达的旧事件被丢弃；
//! - `phase`：accepted / thinking / executing / completed / failed / unverified / denied / clarify；
//! - `occurred_at`：Unixtime 毫秒，用于排查「界面晚了多久」。

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::state::AppState;

/// 事件名保持与前端 `EVENTS.command` 一致
pub const EVENT: &str = "assistant/command";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandEvent {
    pub command_id: String,
    pub sequence: u64,
    pub phase: String,
    pub occurred_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 发一条生命周期事件，返回本次 sequence。
pub fn emit(
    app: &AppHandle,
    command_id: &str,
    phase: &str,
    tool: Option<&str>,
    message: Option<&str>,
) -> u64 {
    let sequence = app.state::<AppState>().next_command_seq();
    let event = CommandEvent {
        command_id: command_id.to_string(),
        sequence,
        phase: phase.to_string(),
        occurred_at: now_ms(),
        tool: tool.map(str::to_string),
        message: message.map(str::to_string),
    };
    let _ = app.emit(EVENT, &event);
    log::info!(
        "command {command_id} #{sequence} {phase}{}",
        message.map(|m| format!("：{m}")).unwrap_or_default()
    );
    sequence
}

/// 工具状态到终态 phase 的映射。unverified 必须与 failed 分开，不能合并成「出错」。
pub fn terminal_phase(status: &str) -> &'static str {
    match status {
        "success" => "completed",
        "denied" => "denied",
        "unverified" => "unverified",
        _ => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_phase_keeps_unverified_distinct() {
        assert_eq!(terminal_phase("success"), "completed");
        assert_eq!(terminal_phase("failed"), "failed");
        assert_eq!(terminal_phase("denied"), "denied");
        assert_eq!(terminal_phase("unverified"), "unverified");
        // 未列出的状态按失败处理：宁可报错也不要假装成功
        assert_eq!(terminal_phase("pending"), "failed");
    }
}
