//! 语音相关的 Tauri 命令。
//!
//! 边界说明（N4.2 / N4.3）：
//! - `speech_transcribe` 只做「文件 → 文本」；`speech_listen/stop/cancel` 只做采集**会话控制**，
//!   音频永远不经过 Rust（sidecar 独占麦克风，采样不跨 IPC、不落盘）。
//! - 转写结果不回写助手历史，也不直接执行工具；调用方拿到文本后仍走 `send_command`，
//!   避免语音绕开 policy（工作计划第 6 节的硬要求）。
//! - 文件路径必须由调用方给出绝对路径，且扩展名是 .wav；不在这里做目录扫描。

use std::path::PathBuf;

use tauri::{AppHandle, Manager};

use crate::services::speech::{
    clamp_capture_seconds, validate_session_id, CaptureAck, CaptureStatus, SpeechCapture,
    SpeechStatus, SpeechTranscript,
};
use crate::services::sidecar::SidecarError;
use crate::state::AppState;

fn status_has_live_capture(status: &CaptureStatus, session_id: &str) -> bool {
    status.session.as_ref().is_some_and(|capture| {
        capture.session_id == session_id
            && matches!(capture.state.as_str(), "listening" | "stopping")
    })
}

fn status_is_idle(status: &CaptureStatus) -> bool {
    !status.capturing && status.session.is_none()
}

/// An IPC timeout does not cancel the sidecar request. Query the sidecar before
/// dropping ownership; if status is also unavailable, keep the gate closed and
/// let a matching terminal event release it.
fn reconcile_capture_owner(state: &AppState, app: &AppHandle, session_id: &str) {
    let dir = app.path().resource_dir().ok();
    match state.speech.capture_status(dir.as_deref()) {
        Ok(status) if status_has_live_capture(&status, session_id) => {}
        Ok(status) if status_is_idle(&status) => {
            state.tts.end_capture(session_id);
        }
        Ok(_) => {}
        // These errors mean there is no surviving sidecar process that could
        // still own the microphone. Other failures are ambiguous and fail closed.
        Err(SidecarError::Crashed(_) | SidecarError::Spawn(_) | SidecarError::Blocked(_)) => {
            state.tts.end_capture(session_id);
        }
        Err(_) => {}
    }
}

fn terminal_capture_matches(result: &Result<SpeechCapture, SidecarError>, session_id: &str) -> bool {
    result.as_ref().is_ok_and(|capture| {
        capture.session_id == session_id
            && matches!(capture.state.as_str(), "done" | "cancelled" | "error" | "stale")
    })
}

fn capture_start_error_may_have_started(error: &SidecarError) -> bool {
    match error {
        SidecarError::Timeout { method, .. } => method == "asr.listen",
        // A protocol error may come from a decoded but incomplete listen ack.
        SidecarError::Protocol(_) => true,
        _ => false,
    }
}

/// 语音状态：引擎 / 麦克风 / 是否正在采集**分开**返回。
///
/// `force=true` 用于界面「重新检测」：清重启预算并重新拉起 sidecar；
/// 若此时有请求在跑，会返回 busy 而不是把进程杀掉。
#[tauri::command]
pub async fn speech_status(app: AppHandle, force: Option<bool>) -> Result<SpeechStatus, String> {
    let force = force.unwrap_or(false);
    let task = {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let dir = app.path().resource_dir().ok();
            let health = app.state::<AppState>().speech.health(dir.as_deref(), force);
            SpeechStatus::from_health(health)
        })
    };
    task.await
        .map_err(|error| format!("语音状态探测任务失败：{error}"))
}

/// 本地 WAV → 文本。当前仅供联调/后续 PTT 链路使用，不进入工具白名单。
#[tauri::command]
pub async fn speech_transcribe(app: AppHandle, path: String) -> Result<SpeechTranscript, String> {
    let wav = PathBuf::from(path.trim());
    if !wav.is_absolute() {
        return Err("需要音频文件的绝对路径".into());
    }
    let is_wav = wav
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("wav"))
        .unwrap_or(false);
    if !is_wav {
        return Err("只支持 .wav（16 kHz 单声道 16-bit PCM），且不做隐式重采样".into());
    }

    let task = {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let dir = app.path().resource_dir().ok();
            app.state::<AppState>().speech.transcribe_file(dir.as_deref(), &wav)
        })
    };

    match task.await {
        Ok(Ok(transcript)) => Ok(transcript),
        Ok(Err(error)) => Err(format!("{}（{}）", error.message(), error.code())),
        Err(error) => Err(format!("语音转写任务失败：{error}")),
    }
}

/// 开始采集（按住说话）。**立即返回**：录音在 sidecar 的后台线程里跑。
///
/// `sessionId` 由前端生成并在整个回合内保持不变：重复 pointerdown 会得到
/// `started=false`（幂等），而不是启动第二路采集。
#[tauri::command]
pub async fn speech_listen(
    app: AppHandle,
    session_id: String,
    max_seconds: Option<f32>,
) -> Result<CaptureAck, String> {
    // 隐私闸门：用户关掉麦克风开关后，前端即使误调用也必须被拒。
    // 只在前端隐藏按钮不算数——这也是 QA 里「关掉开关还能录音吗」的检查点。
    if !app.state::<AppState>().settings.settings().mic_enabled {
        return Err("麦克风开关已关闭：在设置里打开后才允许采集".into());
    }
    let session_id = validate_session_id(&session_id)
        .map_err(|error| format!("{}（{}）", error.message(), error.code()))?;
    let max_seconds = max_seconds
        .map(|seconds| clamp_capture_seconds(Some(seconds)))
        .transpose()
        .map_err(|error| format!("{}（{}）", error.message(), error.code()))?;
    // 播报不打断就会把自己说的话录进去（B11 的硬要求）：
    // 采集开始前先停播报，失败也继续采集（静音播报不是采集的前置条件）。
    // 停播报最多等一个探测窗口（120 ms），放到阻塞任务里做，不占 async 线程。
    let task = {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<AppState>();
            // 在与 speak 相同的 gate 内先登记 owner、再停播；IPC 请求本身不持有 TTS 锁。
            let mut reserved = state
                .tts
                .begin_capture(&session_id)
                .map_err(|error| error.to_string())?
            ;
            if !reserved {
                // A previous command may have lost its UI session after a sidecar
                // failure. Reclaim only after status explicitly confirms idle.
                if let Some(previous_owner) = state.tts.capture_owner_id() {
                    reconcile_capture_owner(&state, &app, &previous_owner);
                    reserved = state
                        .tts
                        .begin_capture(&session_id)
                        .map_err(|error| error.to_string())?;
                }
            }
            if !reserved {
                return Err("另一个麦克风会话还未结束".to_string());
            }
            let dir = app.path().resource_dir().ok();
            let result = state.speech.capture_start(dir.as_deref(), &session_id, max_seconds);
            match result {
                Ok(ack) => {
                    // 同一 session 的重复 listen 是幂等确认；busy 则没有建立本次所有权。
                    if !ack.started && ack.reason.as_deref() != Some("已在采集") {
                        state.tts.end_capture(&session_id);
                    }
                    Ok(ack)
                }
                Err(error) => {
                    if capture_start_error_may_have_started(&error) {
                        reconcile_capture_owner(&state, &app, &session_id);
                    } else {
                        state.tts.end_capture(&session_id);
                    }
                    Err(format!("{}（{}）", error.message(), error.code()))
                }
            }
        })
    };
    task.await
        .map_err(|error| format!("采集任务失败：{error}"))?
}

/// 结束采集（松开按键）：等 sidecar 收尾并转写，返回文本。
///
/// `state=done` 才代表采集成功；`transcribeError` 存在表示采到了音但没识别出字。
#[tauri::command]
pub async fn speech_stop(app: AppHandle, session_id: String) -> Result<SpeechCapture, String> {
    let task = {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<AppState>();
            let dir = app.path().resource_dir().ok();
            let result = state.speech.capture_stop(dir.as_deref(), &session_id);
            if terminal_capture_matches(&result, &session_id) {
                state.tts.end_capture(&session_id);
            } else {
                reconcile_capture_owner(&state, &app, &session_id);
            }
            result
        })
    };
    task.await
        .map_err(|error| format!("采集任务失败：{error}"))?
        .map_err(|error| format!("{}（{}）", error.message(), error.code()))
}

/// 取消采集（失焦 / Esc / 拔麦）：丢弃音频，不转写、不返回文本。
#[tauri::command]
pub async fn speech_cancel(app: AppHandle, session_id: String) -> Result<SpeechCapture, String> {
    let task = {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<AppState>();
            let dir = app.path().resource_dir().ok();
            let result = state.speech.capture_cancel(dir.as_deref(), &session_id);
            if terminal_capture_matches(&result, &session_id) {
                state.tts.end_capture(&session_id);
            } else {
                reconcile_capture_owner(&state, &app, &session_id);
            }
            result
        })
    };
    task.await
        .map_err(|error| format!("采集任务失败：{error}"))?
        .map_err(|error| format!("{}（{}）", error.message(), error.code()))
}

/// 当前采集会话状态：界面用它判断「真的在录音」还是「只是按下了按钮」。
#[tauri::command]
pub async fn speech_capture_status(app: AppHandle) -> Result<CaptureStatus, String> {
    let task = {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let dir = app.path().resource_dir().ok();
            app.state::<AppState>().speech.capture_status(dir.as_deref())
        })
    };
    task.await
        .map_err(|error| format!("采集状态任务失败：{error}"))?
        .map_err(|error| format!("{}（{}）", error.message(), error.code()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(session_id: &str, state: &str) -> SpeechCapture {
        SpeechCapture {
            session_id: session_id.into(),
            state: state.into(),
            duration_ms: 0,
            text: None,
            empty: None,
            error: None,
            transcribe_error: None,
            reason: None,
            last_state: None,
            last_error: None,
        }
    }

    #[test]
    fn status_reconciliation_keeps_only_the_matching_live_session() {
        let listening = CaptureStatus {
            capturing: true,
            session: Some(capture("s1", "listening")),
        };
        assert!(status_has_live_capture(&listening, "s1"));
        assert!(!status_has_live_capture(&listening, "s2"));
        assert!(!status_is_idle(&listening));

        // A stopping stream can still be closing the input device.
        let stopping = CaptureStatus {
            capturing: false,
            session: Some(capture("s1", "stopping")),
        };
        assert!(status_has_live_capture(&stopping, "s1"));

        let finished = CaptureStatus {
            capturing: false,
            session: Some(capture("s1", "done")),
        };
        assert!(!status_has_live_capture(&finished, "s1"));
        assert!(!status_is_idle(&finished));
        assert!(!status_has_live_capture(
            &CaptureStatus {
                capturing: false,
                session: None,
            },
            "s1"
        ));
        assert!(status_is_idle(&CaptureStatus {
            capturing: false,
            session: None,
        }));
    }

    #[test]
    fn only_matching_terminal_replies_release_the_capture_owner() {
        let done = Ok(capture("s1", "done"));
        assert!(terminal_capture_matches(&done, "s1"));
        assert!(!terminal_capture_matches(&done, "s2"));

        let listening = Ok(capture("s1", "listening"));
        assert!(!terminal_capture_matches(&listening, "s1"));

        let timeout = Err(SidecarError::Timeout {
            method: "asr.stop".into(),
            budget_ms: 1,
        });
        assert!(!terminal_capture_matches(&timeout, "s1"));
    }

    #[test]
    fn start_timeout_is_ambiguous_only_after_listen_was_sent() {
        assert!(capture_start_error_may_have_started(&SidecarError::Timeout {
            method: "asr.listen".into(),
            budget_ms: 500,
        }));
        assert!(!capture_start_error_may_have_started(&SidecarError::Timeout {
            method: "sidecar 握手".into(),
            budget_ms: 500,
        }));
        assert!(capture_start_error_may_have_started(&SidecarError::Protocol(
            "采集 ack 字段缺失".into()
        )));
        assert!(!capture_start_error_may_have_started(&SidecarError::Busy));
    }
}
