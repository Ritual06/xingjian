//! 本地语音播报（N4.4）：**独立可终止的播报进程**。
//!
//! 为什么另起进程而不是在主进程里合成音频：
//!
//! - 「打断」必须是硬保证。SAPI 的 `Speak` 一旦开始就是同步阻塞，主进程里没法可靠中断，
//!   而杀掉一个子进程是确定的；
//! - 不引入新的原生依赖：直接调用 Windows 自带的 `System.Speech`，
//!   用户机器上没有 LM Studio / Python 也能播；
//! - 失败可降级：没有 PowerShell、没有中文 voice、被策略禁用时返回可读错误，
//!   界面退回纯文本，不把「没播报」伪装成「播报成功」。
//!
//! 安全：文本**不拼进命令行**。命令行只含 base64，既避免引号/换行注入，
//! 也避免中文在命令行编码里被破坏。文本走 base64 参数，超长直接拒绝
//! （Windows 命令行有 ~32k 上限，这里自己再收紧到 600 字符的常识范围）。

use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::models::TtsMode;

/// 单次播报文本上限：命令行走 base64，太长既没必要也危险
pub const MAX_SPEAK_CHARS: usize = 600;
/// 音量：低/正常两档（0–100）。"off" 不播报，由调用方处理。
pub fn volume_for(mode: TtsMode) -> u8 {
    match mode {
        TtsMode::Off => 0,
        TtsMode::Low => 35,
        TtsMode::Normal => 85,
    }
}

/// 极简 base64（标准字母表 + 补位）。自己实现是为了不新增依赖，
/// 也让「文本不进入命令行」这条约束可以在单测里直接断言。
pub fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// PowerShell 脚本：从 base64 还原文本后交给 SAPI。
/// 只包含常量与 base64，任何用户/模型文本都不会成为脚本的一部分。
pub fn script(volume: u8) -> String {
    format!(
        "$ErrorActionPreference='Stop'; \
[Console]::OutputEncoding=[Text.Encoding]::UTF8; \
Add-Type -AssemblyName System.Speech; \
$text=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($env:QDC_TTS_TEXT)); \
if ([string]::IsNullOrWhiteSpace($text)) {{ exit 0 }}; \
$s=New-Object System.Speech.Synthesis.SpeechSynthesizer; \
$s.Volume={volume}; $s.Rate=0; \
if ($env:QDC_TTS_WAV) {{ $s.SetOutputToWaveFile($env:QDC_TTS_WAV) }}; \
$s.Speak($text); $s.Dispose()"
    )
}

/// 截断到上限并按字符（不是字节）截，避免把 emoji/中文切成半个
pub fn clamp_text(text: &str) -> (String, bool) {
    let trimmed = text.trim();
    let mut out = String::new();
    let mut truncated = false;
    for (i, ch) in trimmed.chars().enumerate() {
        if i >= MAX_SPEAK_CHARS {
            truncated = true;
            break;
        }
        out.push(ch);
    }
    (out, truncated)
}

/// 子进程秒退探测窗口：PowerShell 起不来（缺 System.Speech、被策略禁用）时
/// 会在这个窗口内退出，用来把"静默不播报"变成可读错误。
const PROBE_WINDOW: Duration = Duration::from_millis(120);

/// 启动方式。生产固定 SAPI；测试可换成任意长/短命进程，
/// 这样"启动后立刻打断""秒退"这类进程级竞态可以稳定复现，而不用真的出声。
#[derive(Clone, Debug)]
pub enum Launcher {
    Sapi,
    /// 只在测试里构造：进程级竞态用例需要可控的长命/秒退进程
    #[allow(dead_code)]
    External { program: String, args: Vec<String> },
    /// 本地神经网络播报：speech-sidecar `--tts <模型目录>`，一句一个进程
    Neural {
        program: std::path::PathBuf,
        args: Vec<String>,
        cwd: Option<std::path::PathBuf>,
    },
}

/// 播报模型目录需要的文件（与 backend/speech/tts.py 的 TtsFiles 对齐）
pub fn neural_model_ready(dir: &std::path::Path) -> bool {
    dir.join("matcha-icefall-zh-baker").join("model-steps-3.onnx").is_file()
        && dir.join("matcha-icefall-zh-baker").join("tokens.txt").is_file()
        && dir.join("vocos-22khz-univ.onnx").is_file()
}

pub struct TtsService {
    /// 串行化 speak / stop。
    ///
    /// 为什么需要第二把锁：`speak` 要 spawn、探测、登记，这三步之间必须没有别人插手。
    /// 旧实现把登记放在 120 ms 探测之后，于是「刚点播报就打断」时 `stop()` 找不到子进程
    /// 返回 false，播报继续；两个 speak 并发还会各起一个进程，先起的那个没人能杀。
    /// 代价是 stop 最多等一个探测窗口（120 ms），远小于人能感知的打断延迟。
    gate: Mutex<()>,
    inner: Mutex<Option<Running>>,
    launcher: Launcher,
    /// 当前采集会话的所有者，由 sidecar listen/stop 与终态事件共同维护。
    /// 播报与采集必须互斥：否则麦克风会把助手自己的声音录进去（B11 的硬要求）。
    /// 这里只记录 sessionId，不碰 sidecar。
    capture_owner: Mutex<Option<String>>,
    /// 知更鸟语音服务（GPT-SoVITS）。可用时优先用它；不可用/拒绝时回退到 launcher
    pub gsv: crate::services::gsv::GsvService,
}

struct Running {
    child: Child,
    started: Instant,
    /// 预估结束时间，只用于回收僵尸进程；真实状态以 try_wait 为准
    expect_done: Instant,
}

impl Default for TtsService {
    fn default() -> Self {
        Self::new()
    }
}

impl TtsService {
    pub fn new() -> Self {
        let mut s = Self::with_launcher(Launcher::Sapi);
        s.gsv = crate::services::gsv::GsvService::detect();
        s
    }

    pub fn with_launcher(launcher: Launcher) -> Self {
        Self {
            gate: Mutex::new(()),
            inner: Mutex::new(None),
            launcher,
            capture_owner: Mutex::new(None),
            gsv: crate::services::gsv::GsvService::disabled(),
        }
    }

    /// 标记「此刻有采集会话」。采集期间开始的播报会直接被拒，
    /// 而不是先出声再被停掉——那样第一个字已经被录进麦克风了。
    pub fn begin_capture(&self, session_id: &str) -> Result<bool, String> {
        let _gate = self.gate.lock().map_err(|_| "播报状态锁失效".to_string())?;
        {
            let mut owner = self
                .capture_owner
                .lock()
                .map_err(|_| "采集状态锁失效".to_string())?;
            match owner.as_deref() {
                Some(active) if active != session_id => return Ok(false),
                Some(_) => return Ok(true),
                None => *owner = Some(session_id.to_string()),
            }
        }
        self.stop_locked();
        Ok(true)
    }

    pub fn end_capture(&self, session_id: &str) -> bool {
        let Ok(mut owner) = self.capture_owner.lock() else {
            return false;
        };
        if owner.as_deref() != Some(session_id) {
            return false;
        }
        *owner = None;
        true
    }

    pub fn capture_owner_id(&self) -> Option<String> {
        self.capture_owner
            .lock()
            .ok()
            .and_then(|owner| owner.clone())
    }

    pub fn capture_active(&self) -> bool {
        self.capture_owner
            .lock()
            .map(|owner| owner.is_some())
            .unwrap_or(true)
    }

    /// 开始播报。会先停掉上一句（新的一句优先，符合「插话即打断」）。
    pub fn speak(&self, text: &str, mode: TtsMode) -> Result<SpeakOutcome, String> {
        self.speak_with(text, mode, None)
    }

    /// `neural` 给出时用本地神经网络播报，否则用构造时的启动方式（生产为 SAPI）
    pub fn speak_with(
        &self,
        text: &str,
        mode: TtsMode,
        neural: Option<Launcher>,
    ) -> Result<SpeakOutcome, String> {
        let launcher = neural.unwrap_or_else(|| self.launcher.clone());
        if matches!(mode, TtsMode::Off) {
            return Ok(SpeakOutcome {
                started: false,
                reason: "语音播报已关闭".into(),
                truncated: false,
            });
        }
        let (text, truncated) = clamp_text(text);
        if text.is_empty() {
            return Ok(SpeakOutcome {
                started: false,
                reason: "没有可播报的文本".into(),
                truncated: false,
            });
        }

        let _gate = self.gate.lock().map_err(|_| "播报状态锁失效".to_string())?;
        if self.capture_active() {
            return Ok(SpeakOutcome {
                started: false,
                reason: "正在录音，暂不播报（避免把播报录进去）".into(),
                truncated: false,
            });
        }
        // 新的一句优先：这里用不带 gate 的内部实现，否则自己等自己
        self.stop_locked();

        let volume = volume_for(mode);
        // 知更鸟优先；没装、显存不够或服务出错时回退到本地语音
        if self.gsv.available() {
            // 服务端自带轻声/正常的听感差异，这里把 0–100 映射到 0.45–1.0，轻声也听得清
            let gain = 0.45 + 0.55 * (f32::from(volume) / 100.0);
            match self.gsv.speak(&text, gain.min(1.0)) {
                Ok(()) => {
                    return Ok(SpeakOutcome { started: true, reason: String::new(), truncated });
                }
                Err(e) => log::warn!("知更鸟语音不可用，回退本地播报：{e}"),
            }
        }
        let encoded = base64(text.as_bytes());
        // 中文按经验约 0.28 s/字；给足 3 倍余量，仅用于回收已结束的子进程
        let estimate = Duration::from_millis(900 + text.chars().count() as u64 * 280);
        // 神经网络播报要先加载模型（约 2 s），回收估计放宽
        let estimate = if matches!(launcher, Launcher::Neural { .. }) {
            estimate + Duration::from_secs(5)
        } else {
            estimate
        };
        let mut command = match &launcher {
            Launcher::Sapi => {
                let mut c = Command::new("powershell.exe");
                c.args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                    &script(volume),
                ]);
                c
            }
            Launcher::External { program, args } => {
                let mut c = Command::new(program);
                c.args(args);
                c
            }
            Launcher::Neural { program, args, cwd } => {
                let mut c = Command::new(program);
                c.args(args);
                if let Some(dir) = cwd {
                    c.current_dir(dir);
                }
                c
            }
        };
        command
            .env("QDC_TTS_TEXT", &encoded)
            .env("QDC_TTS_VOLUME", volume.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW：发布版无控制台，不加会闪黑窗
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("无法启动播报进程（缺少 PowerShell？）：{e}"))?;

        // stderr 先取出来：登记之后 child 归 inner 所有，探测阶段还要读它
        let mut stderr = child.stderr.take();
        // **先登记，再探测**：探测期间 stop() 必须能找到这个子进程
        {
            let mut guard = self.inner.lock().map_err(|_| "播报状态锁失效".to_string())?;
            *guard = Some(Running {
                child,
                started: Instant::now(),
                expect_done: Instant::now() + estimate,
            });
        }

        // 立刻检查是否秒退（例如被策略禁用、没有 System.Speech）
        std::thread::sleep(PROBE_WINDOW);
        let early_exit = {
            let mut guard = self.inner.lock().map_err(|_| "播报状态锁失效".to_string())?;
            match guard.as_mut() {
                Some(running) => match running.child.try_wait() {
                    Ok(Some(status)) => {
                        *guard = None;
                        Some(status)
                    }
                    _ => None,
                },
                // 已被 stop() 拿走：说明用户抢先打断了，不是启动失败
                None => None,
            }
        };

        if let Some(status) = early_exit {
            let mut detail = String::new();
            if let Some(mut err) = stderr.take() {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(&mut err, &mut buf);
                detail = String::from_utf8_lossy(&buf).trim().to_string();
            }
            return Err(format!(
                "播报进程立即退出（code={:?}）：{}",
                status.code(),
                if detail.is_empty() {
                    "没有错误输出，可能是系统语音组件不可用"
                } else {
                    &detail
                }
            ));
        }

        Ok(SpeakOutcome {
            started: true,
            reason: String::new(),
            truncated,
        })
    }

    /// 打断当前播报。返回是否真的停掉了什么。
    pub fn stop(&self) -> bool {
        let Ok(_gate) = self.gate.lock() else {
            return false;
        };
        self.stop_locked()
    }

    /// 不带 gate 的实现：供已持锁的调用方使用（speak 的「新句优先」）。
    /// 两路都停：本地子进程与知更鸟服务。
    fn stop_locked(&self) -> bool {
        let child = self.stop_child_locked();
        let remote = self.gsv.stop();
        child || remote
    }

    fn stop_child_locked(&self) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let Some(mut running) = guard.take() else {
            return false;
        };
        // 已经自己结束的进程：只清状态，不 kill（kill 已退出进程会报错，但无害）
        if matches!(running.child.try_wait(), Ok(Some(_))) {
            return false;
        }
        let _ = running.child.kill();
        let _ = running.child.wait();
        true
    }

    /// 是否真的在播（以子进程存活为准，不看界面记的账）。
    pub fn speaking(&self) -> bool {
        self.child_speaking() || self.gsv.speaking()
    }

    fn child_speaking(&self) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let Some(running) = guard.as_mut() else {
            return false;
        };
        match running.child.try_wait() {
            Ok(Some(_)) => {
                *guard = None;
                false
            }
            Ok(None) => {
                // 明显超过预估还没退出：多半是 PowerShell 卡住，回收掉，不无限占用
                if Instant::now() > running.expect_done + Duration::from_secs(20) {
                    let _ = running.child.kill();
                    let _ = running.child.wait();
                    *guard = None;
                    return false;
                }
                true
            }
            Err(_) => false,
        }
    }
}

impl Drop for TtsService {
    fn drop(&mut self) {
        // 退出时不能留下还在说话的进程
        self.stop();
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeakOutcome {
    pub started: bool,
    /// 没开始时说明原因（关闭/空文本），不是错误
    pub reason: String,
    pub truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64("播报".as_bytes()), "5pKt5oql");
    }

    #[test]
    fn script_never_contains_user_text() {
        // 文本只能走环境变量里的 base64；脚本本身必须是常量
        let text = "'); Start-Process calc; ('";
        let encoded = base64(text.as_bytes());
        let s = script(35);
        assert!(!s.contains("calc"), "用户文本不能进入脚本：{s}");
        assert!(!s.contains(text));
        // 连 base64 也不能出现在脚本里：文本只走环境变量
        assert!(!s.contains(&encoded), "文本的 base64 也不该进入脚本");
        assert!(s.contains("FromBase64String"), "脚本要从 base64 还原");
        assert!(s.contains("Volume=35"));
    }

    #[test]
    fn volume_mapping_is_monotonic_and_off_is_zero() {
        assert_eq!(volume_for(TtsMode::Off), 0);
        assert!(volume_for(TtsMode::Low) < volume_for(TtsMode::Normal));
        assert!(volume_for(TtsMode::Normal) <= 100);
    }

    #[test]
    fn clamp_text_counts_characters_not_bytes() {
        let (text, truncated) = clamp_text(&"好".repeat(MAX_SPEAK_CHARS + 5));
        assert_eq!(text.chars().count(), MAX_SPEAK_CHARS);
        assert!(truncated);

        let (short, cut) = clamp_text("  你好  ");
        assert_eq!(short, "你好", "两端空白不该念出来");
        assert!(!cut);
    }

    /// 真实联调：用同一段脚本把语音**渲染成 WAV**，不经过扬声器。
    ///
    /// 这条用例专门证明「PW shell + System.Speech + base64 解码」在本机可用，
    /// 而不会突然出声；至于听起来对不对（音量/语速/中文发音）只能人工听。
    /// 默认 ignore：依赖本机 Windows 语音组件，其它环境应显式跳过。
    #[test]
    #[ignore = "需要 Windows 语音组件；只渲染 wav，不播放"]
    fn real_sapi_renders_wav_without_audio() {
        let dir = std::env::temp_dir().join(format!("qdc-tts-selftest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let wav = dir.join("speak.wav");

        let program = if cfg!(windows) { "powershell.exe" } else { "pwsh" };
        let status = std::process::Command::new(program)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &script(35),
            ])
            .env("QDC_TTS_TEXT", base64("语音播报自检".as_bytes()))
            .env("QDC_TTS_WAV", &wav)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("无法启动命令行");
        assert!(status.success(), "脚本退出码非 0：{status:?}");

        let len = std::fs::metadata(&wav).map(|m| m.len()).unwrap_or(0);
        assert!(len > 1000, "wav 太小（{len} 字节），SAPI 可能没真正合成");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn off_mode_does_not_start_anything() {
        let service = TtsService::new();
        let outcome = service.speak("你好", TtsMode::Off).unwrap();
        assert!(!outcome.started);
        assert!(outcome.reason.contains("关闭"));
        assert!(!service.speaking());
    }

    #[test]
    fn empty_text_is_reported_not_an_error() {
        let service = TtsService::new();
        let outcome = service.speak("   ", TtsMode::Normal).unwrap();
        assert!(!outcome.started);
        assert!(outcome.reason.contains("没有可播报"));
    }

    // ---- 进程级竞态（2026-11-07 修「启动后立刻打断」） ----

    /// 长命、不出声的替身进程：用它才能稳定复现"启动 120ms 内被打断"的窗口，
    /// 又不会让测试真的发出声音。
    fn sleeper() -> Launcher {
        if cfg!(windows) {
            Launcher::External {
                program: "ping.exe".into(),
                args: vec!["-n".into(), "30".into(), "127.0.0.1".into()],
            }
        } else {
            Launcher::External {
                program: "sleep".into(),
                args: vec!["30".into()],
            }
        }
    }

    #[test]
    fn child_is_registered_immediately_after_spawn() {
        // 旧实现要等 120 ms 探测结束才登记，于是这段时间里 speaking() 一直是 false，
        // 而进程其实已经在说话了——"点一下打断"在这个窗口里无效。
        use std::sync::Arc;
        use std::thread;

        let service = Arc::new(TtsService::with_launcher(sleeper()));
        let worker = {
            let service = Arc::clone(&service);
            thread::spawn(move || service.speak("你好", TtsMode::Normal))
        };

        // 只给 95 ms（< 120 ms 探测窗口）：旧实现不可能在这段时间里被观察到
        let deadline = Instant::now() + Duration::from_millis(95);
        let mut seen = false;
        while Instant::now() < deadline {
            if service.speaking() {
                seen = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(seen, "spawn 之后必须立刻登记，否则打断窗口里找不到子进程");

        let outcome = worker.join().expect("播报线程不应 panic").expect("应启动成功");
        assert!(outcome.started);
        assert!(service.stop(), "登记过的子进程必须能被停掉");
        assert!(!service.speaking());
    }

    #[test]
    fn stop_during_probe_window_really_stops_the_child() {
        use std::sync::Arc;
        use std::thread;

        let service = Arc::new(TtsService::with_launcher(sleeper()));
        let worker = {
            let service = Arc::clone(&service);
            thread::spawn(move || service.speak("你好", TtsMode::Normal))
        };
        thread::sleep(Duration::from_millis(40));
        // 旧实现在这个窗口里返回 false（还没登记），播报会一直说下去。
        // 现在 stop 会等一个探测窗口（≤120 ms）再杀掉已登记的子进程。
        assert!(service.stop(), "探测窗口内的 stop 必须真的停掉子进程");
        let outcome = worker.join().expect("播报线程不应 panic").expect("应启动成功");
        assert!(outcome.started);
        assert!(!service.speaking(), "停掉之后不能再声称在说");
    }

    #[test]
    fn speak_is_refused_while_capturing() {
        // 先出声再停掉是不够的：第一个字已经被录进麦克风。
        let service = TtsService::with_launcher(sleeper());
        assert!(service.begin_capture("s1").unwrap());
        let outcome = service.speak("你好", TtsMode::Normal).unwrap();
        assert!(!outcome.started, "录音期间不能开始播报");
        assert!(outcome.reason.contains("录音"), "{}", outcome.reason);
        assert!(!service.speaking());
        // 采集结束后必须恢复
        assert!(service.end_capture("s1"));
        assert!(!service.capture_active());
    }

    #[test]
    fn capture_owner_rejects_conflicts_and_ignores_stale_release() {
        let service = TtsService::with_launcher(sleeper());
        assert!(service.begin_capture("s1").unwrap());
        assert!(!service.begin_capture("s2").unwrap());
        assert!(!service.end_capture("s2"));
        assert!(service.capture_active());

        assert!(service.end_capture("s1"));
        assert!(service.begin_capture("s2").unwrap());
        // A late stop/cancel result or terminal event for s1 must not free s2.
        assert!(!service.end_capture("s1"));
        assert!(service.capture_active());
        assert!(service.end_capture("s2"));
        assert!(!service.capture_active());
    }

    #[test]
    fn beginning_capture_stops_existing_speech_before_returning() {
        use std::sync::Arc;
        use std::thread;

        let service = Arc::new(TtsService::with_launcher(sleeper()));
        let worker = {
            let service = Arc::clone(&service);
            thread::spawn(move || service.speak("你好", TtsMode::Normal))
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        while !service.speaking() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(service.speaking(), "test child should be running before capture begins");

        assert!(service.begin_capture("s1").unwrap());
        assert!(worker.join().unwrap().unwrap().started);
        assert!(!service.speaking(), "capture reservation must stop the prior speech process");
        assert!(!service.speak("下一句", TtsMode::Normal).unwrap().started);
        assert!(service.end_capture("s1"));
    }

    #[test]
    fn immediate_exit_is_reported_as_an_error() {
        let launcher = if cfg!(windows) {
            Launcher::External {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "exit".into(), "3".into()],
            }
        } else {
            Launcher::External {
                program: "false".into(),
                args: vec![],
            }
        };
        let service = TtsService::with_launcher(launcher);
        let error = service.speak("你好", TtsMode::Normal).expect_err("秒退必须报错");
        assert!(error.contains("立即退出"), "{error}");
        assert!(!service.speaking(), "秒退的进程不能留在状态里");
    }
}
