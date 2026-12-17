#[cfg(windows)]
pub fn foreground_is_fullscreen() -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsZoomed,
    };

    unsafe {
        let window = GetForegroundWindow();
        if window.is_invalid() || IsIconic(window).as_bool() || IsZoomed(window).as_bool() {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let mut class = [0u16; 64];
        let len = GetClassNameW(window, &mut class).max(0) as usize;
        if matches!(String::from_utf16_lossy(&class[..len]).as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
        {
            return false;
        }
        let mut rect = RECT::default();
        let mut monitor = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let handle = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
        if GetWindowRect(window, &mut rect).is_err() || !GetMonitorInfoW(handle, &mut monitor).as_bool() {
            return false;
        }
        let m = monitor.rcMonitor;
        covers_monitor(
            [rect.left, rect.top, rect.right, rect.bottom],
            [m.left, m.top, m.right, m.bottom],
        )
    }
}

#[cfg(not(windows))]
pub fn foreground_is_fullscreen() -> bool {
    false
}

#[cfg(any(windows, test))]
fn covers_monitor(window: [i32; 4], monitor: [i32; 4]) -> bool {
    window[0] <= monitor[0] && window[1] <= monitor[1]
        && window[2] >= monitor[2] && window[3] >= monitor[3]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_full_monitor_including_negative_origins() {
        let monitor = [-3840, 380, 0, 2540];
        assert!(covers_monitor(monitor, monitor));
        assert!(!covers_monitor([-3840, 380, 0, 2468], monitor));
        assert!(!covers_monitor([0, 0, 3840, 2160], monitor));
    }
}
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Manager};

use crate::state::AppState;

pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let initial = state.settings.settings().game_mode.auto && foreground_is_fullscreen();
    state.fullscreen_auto.store(initial, Ordering::Relaxed);
    let app = app.clone();
    std::thread::spawn(move || {
        let mut last_fullscreen = initial;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let state = app.state::<AppState>();
            let fullscreen = state.settings.settings().game_mode.auto && foreground_is_fullscreen();
            if fullscreen == last_fullscreen {
                continue;
            }
            last_fullscreen = fullscreen;
            let handle = app.clone();
            if app.run_on_main_thread(move || {
                let state = handle.state::<AppState>();
                state.fullscreen_auto.store(fullscreen, Ordering::Relaxed);
                crate::commands::windows::sync_game_mode(&handle);
            }).is_err() {
                break;
            }
        }
    });
}

