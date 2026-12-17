use std::time::{Duration, Instant};

use crate::models::{MusicConnection, NowPlaying};
use crate::orchestrator::result::ToolResult;

mod track;
pub use track::{followup as track_followup, play_track};

pub async fn connection() -> MusicConnection {
    let probe = tokio::task::spawn_blocking(read_snapshot)
        .await
        .unwrap_or(None);

    match probe {
        Some(now) => MusicConnection {
            connected: true,
            order_verified: false,
            message: format!(
                "已连接 QQ 音乐媒体会话（{}）",
                if now.title.is_empty() {
                    "未在播放".to_string()
                } else {
                    format!("{} · {}", now.title, now.artist)
                }
            ),
            client_version: None,
            account_masked: None,
        },
        None => MusicConnection {
            connected: false,
            order_verified: false,
            message: "未找到 QQ 音乐的媒体会话：请确认客户端已启动并播放过歌曲".into(),
            client_version: None,
            account_masked: None,
        },
    }
}

pub async fn now_playing() -> NowPlaying {
    tokio::task::spawn_blocking(read_snapshot)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(unknown)
}

/// 固定控制：pause / resume / next / previous
pub async fn control(action: &str) -> ToolResult {
    let tool = format!("music.{action}");
    let action = action.to_string();

    let outcome = tokio::task::spawn_blocking(move || run_control(&action)).await;

    match outcome {
        Ok(Ok(result)) => result,
        Ok(Err(reason)) => ToolResult::failed(tool, reason),
        Err(e) => ToolResult::failed(tool, format!("音乐控制线程异常：{e}")),
    }
}

pub fn liked_order_unavailable() -> ToolResult {
    ToolResult::unverified("music.play_liked", "目前无法读取 QQ 音乐收藏顺序。可改用歌名、歌手和专辑点播。")
}

fn unknown() -> NowPlaying {
    NowPlaying {
        state: "unknown".into(),
        position_ms: 0,
        duration_ms: 0,
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        source: "none".into(),
        observed_at: now_ms(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn np(title: &str, position_ms: u64, state: &str) -> NowPlaying {
        NowPlaying {
            state: state.into(),
            position_ms,
            duration_ms: 200_000,
            title: title.into(),
            artist: "测试歌手".into(),
            album: String::new(),
            source: "winrt".into(),
            observed_at: 0,
        }
    }

    #[test]
    fn switched_detects_title_change() {
        let before = np("歌曲A", 90_000, "playing");
        let after = np("歌曲B", 0, "playing");
        assert!(switched(&before, &after));
    }

    #[test]
    fn switched_detects_position_rewind_same_title() {
        // 同名曲目切歌：标题不变，但进度从 90s 回退到 0s
        let before = np("同名现场版", 90_000, "playing");
        let after = np("同名现场版", 0, "playing");
        assert!(switched(&before, &after));
    }

    #[test]
    fn switched_ignores_small_rewind_without_title_change() {
        // 进度小幅回退（用户拖回去重听）不算切歌
        let before = np("歌曲A", 90_000, "playing");
        let after = np("歌曲A", 88_000, "playing");
        assert!(!switched(&before, &after));
    }

    #[test]
    fn switched_false_when_nothing_changed() {
        let before = np("歌曲A", 50_000, "playing");
        let after = np("歌曲A", 52_000, "playing");
        assert!(!switched(&before, &after));
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(windows)]
fn read_snapshot() -> Option<NowPlaying> {
    winrt::init();
    let session = winrt::find_session()?;
    winrt::snapshot(&session)
}

#[cfg(not(windows))]
fn read_snapshot() -> Option<NowPlaying> {
    None
}

#[cfg(windows)]
fn run_control(action: &str) -> Result<ToolResult, String> {
    winrt::init();
    let session = winrt::find_session()
        .ok_or_else(|| "未找到 QQ 音乐媒体会话，请先启动客户端并播放过歌曲".to_string())?;

    let before = winrt::snapshot(&session).ok_or_else(|| "读取播放状态失败".to_string())?;
    let before_evidence = format!(
        "before: {} / {} / {:?}",
        before.title, before.artist, before.state
    );

    let tool = format!("music.{action}");

    // 幂等：已经处于目标状态时不重复发命令
    match action {
        "pause" if before.state == "paused" => {
            return Ok(ToolResult::success(tool, "当前已经是暂停状态，没有重复发送命令")
                .with_evidence(vec![before_evidence]));
        }
        "resume" if before.state == "playing" => {
            return Ok(ToolResult::success(tool, "当前已经是播放状态，没有重复发送命令")
                .with_evidence(vec![before_evidence]));
        }
        _ => {}
    }

    let accepted = match action {
        "pause" => winrt::pause(&session),
        "resume" => winrt::resume(&session),
        "next" => winrt::skip_next(&session),
        "previous" => winrt::skip_previous(&session),
        other => return Err(format!("不支持的音乐控制：{other}")),
    }
    .map_err(|e| format!("WinRT 拒绝执行：{e}"))?;

    // 切歌与播放状态变更都通过事件/轮询回读确认，不把 Accepted 当成功
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut after = before.clone();
    loop {
        std::thread::sleep(Duration::from_millis(120));
        if let Some(current) = winrt::snapshot(&session) {
            after = current;
            let done = match action {
                "pause" => after.state == "paused",
                "resume" => after.state == "playing",
                _ => switched(&before, &after),
            };
            if done {
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
    }

    let confirmed = match action {
        "pause" => after.state == "paused",
        "resume" => after.state == "playing",
        _ => switched(&before, &after),
    };

    let evidence = vec![
        before_evidence,
        format!("accepted: {accepted}"),
        format!(
            "after: {} / {} / {:?} / {}ms",
            after.title, after.artist, after.state, after.position_ms
        ),
    ];

    if confirmed {
        Ok(ToolResult::success(
            tool,
            format!(
                "已确认状态变化：{} — {}",
                if after.title.is_empty() { "（未知曲目）" } else { &after.title },
                after.state
            ),
        )
        .with_evidence(evidence))
    } else {
        Ok(ToolResult::unverified(
            tool,
            "命令已被接受，但 1.5 秒内没有观察到目标状态；请先查看当前播放状态再重试",
        )
        .with_evidence(evidence))
    }
}

/// 切歌是否发生：标题变化是主信号；标题同名（不同版本/现场版）时，
/// 用「进度回退」兜底——切到新曲后 position_ms 会明显小于 before 的进度。
fn switched(before: &NowPlaying, after: &NowPlaying) -> bool {
    if !after.title.is_empty() && after.title != before.title {
        return true;
    }
    // 标题相同（或 after 标题为空）时，看进度是否回退超过 3 秒
    before.position_ms > 3_000 && after.position_ms < before.position_ms - 3_000
}

#[cfg(not(windows))]
fn run_control(_action: &str) -> Result<ToolResult, String> {
    Err("当前平台不支持 Windows 媒体会话".into())
}

#[cfg(windows)]
mod winrt {
    use super::*;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession,
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };

    /// WinRT 需要 COM；在专用阻塞线程上初始化 MTA 即可
    pub fn init() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }

    /// windows 0.62 的 IAsyncOperation 只有 Future，没有阻塞 get；
    /// 这里在 MTA 线程上用一个极小的阻塞执行器等待结果。
    fn wait<T: windows::core::RuntimeType + 'static>(
        op: windows_future::IAsyncOperation<T>,
    ) -> windows::core::Result<T> {
        use std::future::IntoFuture;
        pollster::block_on(op.into_future())
    }

    pub fn find_session() -> Option<GlobalSystemMediaTransportControlsSession> {
        let manager = wait(
            GlobalSystemMediaTransportControlsSessionManager::RequestAsync().ok()?,
        )
        .ok()?;
        let sessions = manager.GetSessions().ok()?;
        let count = sessions.Size().ok()?;
        for index in 0..count {
            let Ok(session) = sessions.GetAt(index) else {
                continue;
            };
            let Ok(app) = session.SourceAppUserModelId() else {
                continue;
            };
            if app.to_string_lossy().to_lowercase().contains("qqmusic") {
                return Some(session);
            }
        }
        None
    }

    pub fn snapshot(session: &GlobalSystemMediaTransportControlsSession) -> Option<NowPlaying> {
        let props = wait(session.TryGetMediaPropertiesAsync().ok()?).ok()?;
        let info = session.GetPlaybackInfo().ok()?;
        let status = info.PlaybackStatus().ok()?;

        let timeline = session.GetTimelineProperties().ok();
        let position_ms = timeline
            .as_ref()
            .and_then(|t| t.Position().ok())
            .map(|span| (span.Duration.max(0) as u64) / 10_000)
            .unwrap_or(0);
        let duration_ms = timeline
            .as_ref()
            .and_then(|t| t.EndTime().ok())
            .map(|span| (span.Duration.max(0) as u64) / 10_000)
            .unwrap_or(0);

        Some(NowPlaying {
            state: map_state(status).into(),
            position_ms,
            duration_ms,
            title: props.Title().map(|s| s.to_string()).unwrap_or_default(),
            artist: props.Artist().map(|s| s.to_string()).unwrap_or_default(),
            album: props
                .AlbumTitle()
                .map(|s| s.to_string())
                .unwrap_or_default(),
            source: "winrt".into(),
            observed_at: now_ms(),
        })
    }

    fn map_state(status: Status) -> &'static str {
        match status {
            Status::Playing => "playing",
            Status::Paused => "paused",
            Status::Stopped | Status::Closed => "stopped",
            _ => "unknown",
        }
    }

    pub fn pause(session: &GlobalSystemMediaTransportControlsSession) -> windows::core::Result<bool> {
        wait(session.TryPauseAsync()?)
    }

    pub fn resume(session: &GlobalSystemMediaTransportControlsSession) -> windows::core::Result<bool> {
        wait(session.TryPlayAsync()?)
    }

    pub fn skip_next(
        session: &GlobalSystemMediaTransportControlsSession,
    ) -> windows::core::Result<bool> {
        wait(session.TrySkipNextAsync()?)
    }

    pub fn skip_previous(
        session: &GlobalSystemMediaTransportControlsSession,
    ) -> windows::core::Result<bool> {
        wait(session.TrySkipPreviousAsync()?)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn maps_winrt_states() {
            assert_eq!(map_state(Status::Playing), "playing");
            assert_eq!(map_state(Status::Paused), "paused");
            assert_eq!(map_state(Status::Stopped), "stopped");
            assert_eq!(map_state(Status::Opened), "unknown");
        }
    }
}
