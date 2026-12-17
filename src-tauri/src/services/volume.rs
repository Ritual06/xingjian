use crate::orchestrator::result::ToolResult;

const TOOL: &str = "system.volume";

pub async fn set(percent: u64) -> ToolResult {
    if percent > 100 {
        return ToolResult::denied(TOOL, "音量必须在 0 到 100 之间");
    }
    // Serialize set and readback so another request cannot invalidate the result.
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    match tokio::task::spawn_blocking(move || set_default_endpoint(percent)).await {
        Ok(result) => result,
        Err(error) => ToolResult::failed(TOOL, format!("音量控制线程异常：{error}")),
    }
}

#[cfg(windows)]
fn set_default_endpoint(percent: u64) -> ToolResult {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    struct ComScope;
    impl Drop for ComScope {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    let set_and_read = || -> windows::core::Result<ToolResult> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let _com = ComScope;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)? };
        let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None)? };
        let before = unsafe { volume.GetMasterVolumeLevelScalar()? };
        unsafe { volume.SetMasterVolumeLevelScalar(percent as f32 / 100.0, std::ptr::null())? };
        let after = match unsafe { volume.GetMasterVolumeLevelScalar() } {
            Ok(value) => (value * 100.0).round() as u64,
            Err(error) => {
                return Ok(ToolResult::unverified(
                    TOOL,
                    format!("已发送音量设置，但读回失败：{error}"),
                ))
            }
        };
        let result = if after == percent {
            ToolResult::success(TOOL, format!("系统音量已设为 {after}%"))
        } else {
            ToolResult::unverified(TOOL, format!("目标音量为 {percent}%，设备读回 {after}%"))
        };
        Ok(result.with_evidence(vec![format!(
            "Core Audio default multimedia output: {:.1}% -> {after}%",
            before * 100.0
        )]))
    };
    set_and_read()
        .unwrap_or_else(|error| ToolResult::failed(TOOL, format!("无法设置系统音量：{error}")))
}

/// 读当前系统音量（0–100）。只读，不改任何东西；星盘里的音量滑杆用它定初值。
pub async fn get() -> Result<u64, String> {
    tokio::task::spawn_blocking(read_default_endpoint)
        .await
        .map_err(|error| format!("音量读取线程异常：{error}"))?
}

#[cfg(windows)]
fn read_default_endpoint() -> Result<u64, String> {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    struct ComScope;
    impl Drop for ComScope {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    let read = || -> windows::core::Result<u64> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let _com = ComScope;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)? };
        let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None)? };
        let value = unsafe { volume.GetMasterVolumeLevelScalar()? };
        Ok((value * 100.0).round().clamp(0.0, 100.0) as u64)
    };
    read().map_err(|error| format!("无法读取系统音量：{error}"))
}

#[cfg(not(windows))]
fn read_default_endpoint() -> Result<u64, String> {
    Err("系统音量控制仅支持 Windows".into())
}

#[cfg(not(windows))]
fn set_default_endpoint(_: u64) -> ToolResult {
    ToolResult::failed(TOOL, "系统音量控制仅支持 Windows")
}
