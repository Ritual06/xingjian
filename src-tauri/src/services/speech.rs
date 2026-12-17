//! 语音能力门面：把「哪个 sidecar、从哪来、现在能不能用」和协议细节收在一处。
//!
//! 设计要点：
//!
//! - **路径不猜 CWD**：安装后走 `resource_dir/speech-sidecar.exe`；开发期走仓库里的
//!   `.venv-speech` + `backend/speech/main.py`。两者都不依赖当前工作目录。
//! - **只有握手成功才叫 reachable**：找到 exe / 找到 Python 都只是 installed（Q06 规则）。
//! - **capable 只表示「文件转写的前置条件满足」**：模型文件与 sherpa 就绪即可，
//!   不要求已经加载过（首次转写才 build session）。它**不**代表麦克风可用，
//!   更不代表"语音功能完成"——麦克风是 N4.3，另用独立状态表达。
//! - **一个 deadline 贯穿全程**（N4.1b）：规格解析、本地锁、排队、启动握手、请求等待
//!   共用同一个绝对截止时间；锁等待不再游离在预算之外。
//! - 显式覆盖：`QDC_SPEECH_SIDECAR`（可执行文件路径）、`QDC_SPEECH_SIDECAR_ARGS`
//!   （按空白分割的附加参数）、`QDC_SPEECH_PYTHON`（开发期解释器）、
//!   `QDC_ASR_MODEL_DIR`（模型目录）。便于用替身做故障注入，而不是改代码。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::sidecar::{self, Sidecar, SidecarError, SidecarSpec};

/// 健康探测预算：握手只做协议版本检查，不加载模型，5 秒足够覆盖 Python 冷启动
pub const HEALTH_BUDGET: Duration = Duration::from_secs(5);
/// 单次文件转写预算：15 秒上限的音频在本机 RTF≈0.2，20 秒留足余量
pub const TRANSCRIBE_BUDGET: Duration = Duration::from_secs(20);
/// 启动采集的预算：`asr.listen` 在 sidecar 里**立即返回**（采集跑在独立线程），
/// 这里只覆盖「冷启动 + 握手 + 打开设备」；不能因为等设备就把整个界面卡住
pub const CAPTURE_START_BUDGET: Duration = Duration::from_secs(6);
/// 结束采集的预算：stop 要等采集线程收尾**并完成转写**（15 s 音频 RTF≈0.2）
pub const CAPTURE_STOP_BUDGET: Duration = Duration::from_secs(20);
/// 取消采集的预算：丢弃音频不需要转写，短预算即可
pub const CAPTURE_CANCEL_BUDGET: Duration = Duration::from_secs(5);
/// 采集时长上限，必须与 sidecar `capture.MAX_CAPTURE_SECONDS` 一致
pub const MAX_CAPTURE_SECONDS: f32 = 15.0;
/// 单个 WAV 上限：30 s × 16 kHz × 2 字节 ≈ 0.92 MiB，加 44 字节头与余量
pub const MAX_AUDIO_SECONDS: u64 = 30;
pub const MAX_WAV_BYTES: u64 = MAX_AUDIO_SECONDS * 16_000 * 2 + 64 * 1024;

const SIDECAR_EXE: &str = "speech-sidecar.exe";
/// onedir 打包的目录名：resource_dir/speech-sidecar/speech-sidecar.exe
const SIDECAR_DIR: &str = "speech-sidecar";
const MODEL_DIR: &str = ".models/sherpa-onnx-paraformer-zh-small-2024-03-09";

/// 语音健康结论。字段含义与 `ServiceStatus` 的 installed/reachable/capable 一致。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechHealth {
    pub installed: bool,
    pub reachable: bool,
    pub capable: bool,
    pub engine: String,
    pub model_loaded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    /// 稳定的原因码：ok / not_configured / missing_model / spawn_failed /
    /// busy / timeout / protocol / crashed / blocked。界面据此给不同提示语。
    pub reason_code: String,
    pub detail: String,
    /// 麦克风能否采集：只表示 sidecar 侧 `sounddevice` + `numpy` 都可用，与模型就绪无关
    #[serde(default)]
    pub microphone_available: bool,
    /// 不能采集时的原因（sidecar 原话），空串表示没有说明
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub microphone_detail: String,
    /// 采集依赖是否就绪（sounddevice + numpy 可导入）。
    /// 与「有没有输入设备」分开：缺 numpy 是打包缺陷，没插麦克风是环境问题。
    #[serde(default)]
    pub capture_deps_available: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub capture_deps_reason: String,
    /// 系统是否有可用输入设备（只枚举，不打开流）
    #[serde(default)]
    pub input_device_available: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input_device_reason: String,
    /// 此刻是否真的有采集会话在跑（由 sidecar 的会话管理器回答）
    #[serde(default)]
    pub capturing: bool,
    /// sidecar 最近几行 stderr（已脱敏），用于「为什么起不来」
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stderr_tail: Vec<String>,
}

impl SpeechHealth {
    fn unavailable(code: &str, detail: impl Into<String>) -> Self {
        Self {
            installed: false,
            reachable: false,
            capable: false,
            engine: "sherpa-onnx".into(),
            model_loaded: false,
            protocol_version: None,
            reason_code: code.to_string(),
            detail: detail.into(),
            microphone_available: false,
            microphone_detail: "语音组件未连通，无法判断麦克风".into(),
            capture_deps_available: false,
            capture_deps_reason: "语音组件未连通，无法判断采集依赖".into(),
            input_device_available: false,
            input_device_reason: "语音组件未连通，无法判断输入设备".into(),
            capturing: false,
            stderr_tail: Vec::new(),
        }
    }
}

/// 对外暴露的语音状态：**三件事分开说**。
///
/// - `engine.ready`：能对**已有音频文件**做转写（模型与 sherpa 就绪）；
/// - `microphone.available`：能采集麦克风（N4.3，当前恒为 false）；
/// - `capturing`：此刻是否真的在采集（没有采集就永远是 false）。
///
/// 合并成一个"语音可用"的布尔值必然误导：文件转写通过不等于能按住说话。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechStatus {
    pub engine: SpeechEngineStatus,
    pub microphone: SpeechMicStatus,
    pub capturing: bool,
    pub checked_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechEngineStatus {
    /// 文件转写前置条件满足（模型文件 + sherpa 可导入）
    pub ready: bool,
    /// 模型是否已在本进程内加载
    pub loaded: bool,
    pub code: String,
    pub engine: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stderr_tail: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechMicStatus {
    pub available: bool,
    pub code: String,
    pub detail: String,
    /// 采集依赖（sounddevice + numpy）就绪——缺 numpy 时文件转写照常、麦克风必然失败
    #[serde(default)]
    pub dependencies: bool,
    /// 系统有可用输入设备（只枚举，不打开流）
    #[serde(default)]
    pub device: bool,
}

impl SpeechStatus {
    pub fn from_health(health: SpeechHealth) -> Self {
        // 麦克风按四件事分开求值（N4.3-MIC 前置）：
        //   组件连通 → 采集依赖 → 输入设备 → 此刻是否在采集（capturing 单列）。
        // 关键点：`engine.ready` 与 `microphone.available` 互不推导——
        // 文件转写就绪不代表能按住说话，反之缺模型也不代表麦克风坏。
        let microphone = if !health.reachable {
            SpeechMicStatus {
                available: false,
                code: health.reason_code.clone(),
                detail: format!("语音组件未连通，麦克风不可用：{}", health.detail),
                dependencies: false,
                device: false,
            }
        } else if !health.capture_deps_available {
            // 打包漏依赖（历史上漏的是 numpy）：文件转写照常，按住说话必失败
            SpeechMicStatus {
                available: false,
                code: "missing_dependency".into(),
                detail: if health.capture_deps_reason.is_empty() {
                    health.microphone_detail.clone()
                } else {
                    health.capture_deps_reason.clone()
                },
                dependencies: false,
                device: false,
            }
        } else if !health.input_device_available || !health.microphone_available {
            // 依赖齐了但没设备/设备被禁用：这是环境问题，不该提示"重装语音组件"
            SpeechMicStatus {
                available: false,
                code: "no_input_device".into(),
                detail: if health.input_device_reason.is_empty() {
                    "采集依赖已就绪，但系统没有可用的输入设备".into()
                } else {
                    health.input_device_reason.clone()
                },
                dependencies: true,
                device: false,
            }
        } else {
            SpeechMicStatus {
                available: true,
                code: "ok".into(),
                detail: "麦克风可采集（16 kHz 单声道，最长 15 秒）".into(),
                dependencies: true,
                device: true,
            }
        };

        Self {
            engine: SpeechEngineStatus {
                ready: health.capable,
                loaded: health.model_loaded,
                code: health.reason_code,
                engine: health.engine,
                detail: health.detail,
                stderr_tail: health.stderr_tail,
            },
            microphone,
            // 采集状态来自 sidecar 的会话管理器，不是「界面以为在采集」
            capturing: health.capturing,
            checked_at: now_ms(),
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 一次文件转写的结果。`empty` 表示识别成功但没有文本（静音/噪声），不是错误。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechTranscript {
    pub text: String,
    pub empty: bool,
    pub duration_ms: u64,
    pub elapsed_ms: u64,
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

pub struct SpeechService {
    inner: Mutex<Inner>,
}

struct Inner {
    /// 当前 sidecar 规格与实例。规格变化（例如用户改了环境变量）时重建。
    /// 用 `Arc` 是为了把实例带出锁外：调用期间不长时间持有状态锁。
    current: Option<(SidecarSpec, Arc<Sidecar>)>,
    /// 规格解析失败的原因，直接进健康详情
    spec_error: Option<String>,
    /// 异步事件回调（`asr.capture` → Tauri 事件）。进程启动后才注册，
    /// 因此要能被后置设置并传播到当前实例与之后新建的实例。
    events: Option<sidecar::EventSink>,
}

impl Default for SpeechService {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechService {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                current: None,
                spec_error: None,
                events: None,
            }),
        }
    }

    /// 注册采集事件回调：`capturing` 这类「进行中」的信息靠它提前到达，
    /// 不必等 `speech_stop` 才知道会话已经因为超时或设备错误结束。
    pub fn set_event_sink(&self, sink: Option<sidecar::EventSink>) {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(error) => {
                log::warn!("语音事件回调注册失败：{error}");
                return;
            }
        };
        guard.events = sink.clone();
        if let Some((_, sidecar)) = guard.current.as_ref() {
            sidecar.set_event_sink(sink);
        }
    }

    /// 健康检查。`force=true` 时清掉重启预算并重新拉起（对应界面「重新检测」）。
    pub fn health(&self, resource_dir: Option<&Path>, force: bool) -> SpeechHealth {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        self.health_with(resource_dir, &repo, &SpeechEnv::from_process(), force)
    }

    /// 可注入仓库根与环境变量的版本，供单测构造「什么都没装」的场景。
    ///
    /// 预算口径（N4.1b）：从进入函数起算一个绝对 deadline，
    /// 规格解析 → 本地状态锁 → 排队 → 启动+握手 → 请求等待全部计入同一笔预算。
    /// 旧实现在这里用 `self.inner.lock()` 无限等待，等到了才开始计时，
    /// 于是「5 秒健康检查」在并发转写时会变成几十秒。
    pub fn health_with(
        &self,
        resource_dir: Option<&Path>,
        repo: &Path,
        env: &SpeechEnv,
        force: bool,
    ) -> SpeechHealth {
        let deadline = Instant::now() + HEALTH_BUDGET;

        let spec = match resolve_spec_with(resource_dir, repo, env) {
            Ok(spec) => spec,
            Err(reason) => {
                if let Ok(mut inner) = self.inner.try_lock() {
                    inner.spec_error = Some(reason.clone());
                }
                return SpeechHealth::unavailable("not_configured", reason);
            }
        };

        // 只短暂持锁拿 Arc，不在锁内做任何阻塞调用
        let sidecar = match self.sidecar_for(spec, deadline) {
            Ok(sidecar) => sidecar,
            Err(error) => return SpeechHealth::unavailable(error.code(), error.message()),
        };

        if force {
            // 重置走同一道闸门：等当前请求结束（受 deadline 约束），不会中途杀进程
            if let Err(error) = sidecar.reset_until(deadline) {
                if !matches!(error, SidecarError::Busy) {
                    return SpeechHealth {
                        installed: true,
                        reachable: false,
                        capable: false,
                        engine: "sherpa-onnx".into(),
                        model_loaded: false,
                        protocol_version: None,
                        reason_code: error.code().to_string(),
                        detail: format!("重新检测失败：{}", error.message()),
                        microphone_available: false,
                        microphone_detail: "重新检测失败，无法判断麦克风".into(),
                        capture_deps_available: false,
                        capture_deps_reason: "重新检测失败，无法判断采集依赖".into(),
                        input_device_available: false,
                        input_device_reason: "重新检测失败，无法判断输入设备".into(),
                        capturing: false,
                        stderr_tail: sidecar.stderr_tail(),
                    };
                }
                // busy 说明还有请求在跑：不重置，直接如实探测当前状态
            }
        }

        match sidecar.health_until(deadline) {
            Ok(value) => {
                let model_loaded = value
                    .get("modelLoaded")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // capable 是「现在能不能转写」：模型文件 + sherpa 就绪即可，
                // 不要求已经加载过（首次转写才 build session，避免健康轮询读几百 MB）
                let model_ready = value
                    .get("modelReady")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(model_loaded);
                let engine_version = value
                    .get("engineVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let reason = value
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                SpeechHealth {
                    installed: true,
                    reachable: true,
                    capable: model_ready,
                    engine: format!("sherpa-onnx {engine_version}"),
                    model_loaded,
                    protocol_version: value
                        .get("protocolVersion")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32),
                    reason_code: if model_ready { "ok" } else { "missing_model" }.into(),
                    detail: if model_loaded {
                        format!(
                            "模型已加载：{}",
                            value.get("model").and_then(|v| v.as_str()).unwrap_or("未知")
                        )
                    } else if model_ready {
                        format!(
                            "模型就绪：{}（首次转写时加载）",
                            value.get("model").and_then(|v| v.as_str()).unwrap_or("未知")
                        )
                    } else if reason.is_empty() {
                        "sidecar 已连通，但模型未就绪".into()
                    } else {
                        format!("sidecar 已连通，但不可转写：{reason}")
                    },
                    // 采集能力：sidecar 分三项透传（依赖 / 输入设备 / 是否在采集），
                    // 这里只做转发，不把「文件能转写」当成「麦克风能用」。
                    // 旧版 sidecar 只报 microphoneAvailable：此时把依赖视为同一结论，
                    // 避免升级 Rust 后把「可用」误判成「缺依赖」。
                    microphone_available: value
                        .get("microphoneAvailable")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    microphone_detail: value
                        .get("microphoneReason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    capture_deps_available: value
                        .get("captureDepsAvailable")
                        .and_then(|v| v.as_bool())
                        .unwrap_or_else(|| {
                            value
                                .get("microphoneAvailable")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                        }),
                    capture_deps_reason: value
                        .get("captureDepsReason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    input_device_available: value
                        .get("inputDeviceAvailable")
                        .and_then(|v| v.as_bool())
                        .unwrap_or_else(|| {
                            value
                                .get("microphoneAvailable")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                        }),
                    input_device_reason: value
                        .get("inputDeviceReason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    capturing: value
                        .get("capturing")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    stderr_tail: Vec::new(),
                }
            }
            Err(error) => SpeechHealth {
                // 规格解析成功但进程起不来：文件在、能力不在，仍算 installed
                installed: !matches!(error, SidecarError::NotConfigured(_)),
                reachable: false,
                capable: false,
                engine: "sherpa-onnx".into(),
                model_loaded: false,
                protocol_version: None,
                reason_code: error.code().to_string(),
                detail: error.message(),
                microphone_available: false,
                microphone_detail: "语音组件未连通，无法判断麦克风".into(),
                capture_deps_available: false,
                capture_deps_reason: "语音组件未连通，无法判断采集依赖".into(),
                input_device_available: false,
                input_device_reason: "语音组件未连通，无法判断输入设备".into(),
                capturing: false,
                stderr_tail: sidecar.stderr_tail(),
            },
        }
    }

    /// 把本地 WAV 交给 sidecar 转写。只做「文件 → 文本」，不碰麦克风（N4.3 另做）。
    ///
    /// 预算同样从入口起算：文件预检、拿 sidecar、排队、启动握手、转写共用一个 deadline。
    pub fn transcribe_file(
        &self,
        resource_dir: Option<&Path>,
        wav: &Path,
    ) -> Result<SpeechTranscript, SidecarError> {
        let deadline = Instant::now() + TRANSCRIBE_BUDGET;

        // 先做**零读取**的预检：不存在、不是普通文件、大小明显超出 30s 上限都直接拒绝，
        // 不把可能几百 MB 的文件交给 sidecar 再等它报错。
        let metadata = std::fs::metadata(wav).map_err(|e| {
            SidecarError::NotConfigured(format!("无法读取音频文件 {}：{e}", wav.display()))
        })?;
        if !metadata.is_file() {
            return Err(SidecarError::NotConfigured(format!(
                "不是普通文件：{}",
                wav.display()
            )));
        }
        if metadata.len() > MAX_WAV_BYTES {
            return Err(SidecarError::NotConfigured(format!(
                "音频文件 {:.1} MB 超过 {} MB 上限（16 kHz 单声道 16-bit 最多 {} 秒）",
                metadata.len() as f64 / (1024.0 * 1024.0),
                MAX_WAV_BYTES / (1024 * 1024),
                MAX_AUDIO_SECONDS
            )));
        }

        let spec = resolve_spec(resource_dir).map_err(SidecarError::NotConfigured)?;
        let sidecar = self.sidecar_for(spec, deadline)?;

        let value = sidecar.call_until(
            "asr.transcribe",
            serde_json::json!({ "wav": wav.to_string_lossy() }),
            deadline,
        )?;

        serde_json::from_value::<SpeechTranscript>(value)
            .map_err(|e| SidecarError::Protocol(format!("转写结果字段不完整：{e}")))
    }

    // ---------- N4.3 麦克风采集：只做「会话控制」，音频永远不经过 Rust ----------
    //
    // 分工：sidecar 独占麦克风（只有一个采集所有者），Rust 只发控制消息并回读状态。
    // 采样数据从设备到识别器都在 sidecar 进程内，不跨 IPC、不落盘、不进日志。

    /// 开始采集。**立即返回**：真正的录音在 sidecar 的后台线程里跑。
    pub fn capture_start(
        &self,
        resource_dir: Option<&Path>,
        session_id: &str,
        max_seconds: Option<f32>,
    ) -> Result<CaptureAck, SidecarError> {
        let session_id = validate_session_id(session_id)?;
        let max_seconds = clamp_capture_seconds(max_seconds)?;
        let deadline = Instant::now() + CAPTURE_START_BUDGET;
        let sidecar = self.capture_sidecar(resource_dir, deadline)?;
        let value = sidecar.call_until(
            "asr.listen",
            serde_json::json!({ "sessionId": session_id, "maxSeconds": max_seconds }),
            deadline,
        )?;
        decode::<CaptureAck>(value, "开始采集")
    }

    /// 结束采集（松开按键）：sidecar 收尾并**同步转写**，返回文本。
    ///
    /// 采集成功但转写失败时仍是 `state=done` + `transcribeError`，
    /// 不能把「没识别出字」说成「没采到音」。
    pub fn capture_stop(
        &self,
        resource_dir: Option<&Path>,
        session_id: &str,
    ) -> Result<SpeechCapture, SidecarError> {
        let session_id = validate_session_id(session_id)?;
        let deadline = Instant::now() + CAPTURE_STOP_BUDGET;
        let sidecar = self.capture_sidecar(resource_dir, deadline)?;
        let value = sidecar.call_until(
            "asr.stop",
            serde_json::json!({ "sessionId": session_id }),
            deadline,
        )?;
        decode::<SpeechCapture>(value, "结束采集")
    }

    /// 取消采集（失焦 / Esc / 拔麦）：立即丢弃，不转写。
    pub fn capture_cancel(
        &self,
        resource_dir: Option<&Path>,
        session_id: &str,
    ) -> Result<SpeechCapture, SidecarError> {
        let session_id = validate_session_id(session_id)?;
        let deadline = Instant::now() + CAPTURE_CANCEL_BUDGET;
        let sidecar = self.capture_sidecar(resource_dir, deadline)?;
        let value = sidecar.call_until(
            "asr.cancel",
            serde_json::json!({ "sessionId": session_id }),
            deadline,
        )?;
        decode::<SpeechCapture>(value, "取消采集")
    }

    /// 当前会话状态：界面用来区分「真的在录音」和「只是按下了按钮」。
    pub fn capture_status(
        &self,
        resource_dir: Option<&Path>,
    ) -> Result<CaptureStatus, SidecarError> {
        let deadline = Instant::now() + CAPTURE_CANCEL_BUDGET;
        let sidecar = self.capture_sidecar(resource_dir, deadline)?;
        let value = sidecar.call_until("asr.status", serde_json::json!({}), deadline)?;
        decode::<CaptureStatus>(value, "采集状态")
    }

    fn capture_sidecar(
        &self,
        resource_dir: Option<&Path>,
        deadline: Instant,
    ) -> Result<Arc<Sidecar>, SidecarError> {
        let spec = resolve_spec(resource_dir).map_err(SidecarError::NotConfigured)?;
        self.sidecar_for(spec, deadline)
    }

    /// 取当前 sidecar（规格变化时换新实例）。锁只在这一步持有，且受 deadline 约束。
    fn sidecar_for(
        &self,
        spec: SidecarSpec,
        deadline: Instant,
    ) -> Result<Arc<Sidecar>, SidecarError> {
        let mut guard = sidecar::lock_within(&self.inner, deadline)?;
        guard.spec_error = None;
        Ok(guard.ensure(spec))
    }
}

/// 一次采集会话的宿主侧视图（`asr.stop` / `asr.cancel` 的原样结果）。
///
/// `state` 取值：`listening` / `stopping` / `done` / `cancelled` / `error` / `stale`。
/// `stale` 表示会话已经结束（超时、被取消或从未开始），调用方必须如实告知用户，
/// 不能把它当成"识别结果为空"。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechCapture {
    pub session_id: String,
    pub state: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 采集成功但转写失败（例如缺模型）：会话仍是 done
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcribe_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `state=stale` 时：该会话真正结束在什么状态（error / done / cancelled）。
    /// 采集线程里失败（例如打不开设备）在这里可见，不必让用户猜。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// `asr.listen` 的确认：`started=false` 时看 `reason`（已在采集 / busy）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureAck {
    pub session_id: String,
    pub started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<f32>,
}

/// `asr.status` 的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureStatus {
    pub capturing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SpeechCapture>,
}

fn decode<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
    what: &str,
) -> Result<T, SidecarError> {
    serde_json::from_value::<T>(value)
        .map_err(|e| SidecarError::Protocol(format!("{what}结果字段不完整：{e}")))
}

/// 会话 id 由 Rust 侧生成（前端传入的也按同一规则校验）：
/// 只允许 ASCII 字母数字与 `-_`，长度 1..=64。
///
/// 收紧格式不只是洁癖：sessionId 会原样进入 sidecar 的日志与错误文案，
/// 放任任意字符串等于给协议开了一个不受控的文本通道。
pub fn validate_session_id(raw: &str) -> Result<String, SidecarError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SidecarError::Protocol("缺少 sessionId".into()));
    }
    if trimmed.len() > 64 {
        return Err(SidecarError::Protocol("sessionId 过长（上限 64）".into()));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(SidecarError::Protocol(
            "sessionId 只允许 ASCII 字母、数字、- 和 _".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// 采集时长必须落在 (0, 15] 秒；超出上限按上限截断，非正数直接拒绝。
pub fn clamp_capture_seconds(raw: Option<f32>) -> Result<f32, SidecarError> {
    match raw {
        None => Ok(MAX_CAPTURE_SECONDS),
        Some(value) if !value.is_finite() || value <= 0.0 => Err(SidecarError::Protocol(
            "采集时长必须大于 0 秒".into(),
        )),
        Some(value) => Ok(value.min(MAX_CAPTURE_SECONDS)),
    }
}

impl Inner {
    fn ensure(&mut self, spec: SidecarSpec) -> Arc<Sidecar> {
        let same = self
            .current
            .as_ref()
            .map(|(existing, _)| existing == &spec)
            .unwrap_or(false);
        if !same {
            // 规格变了：旧实例在最后一个 Arc 释放时回收，不留下两套 sidecar
            let sidecar = Arc::new(Sidecar::new(spec.clone()));
            if let Some(sink) = &self.events {
                sidecar.set_event_sink(Some(sink.clone()));
            }
            self.current = Some((spec, sidecar));
        }
        self.current.as_ref().expect("刚插入").1.clone()
    }
}

/// 解析 sidecar 启动规格。顺序：环境变量 → 安装包资源 → 开发期 venv。
pub fn resolve_spec(resource_dir: Option<&Path>) -> Result<SidecarSpec, String> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    resolve_spec_with(resource_dir, &repo, &SpeechEnv::from_process())
}

/// 从进程环境读取的可选覆盖项。抽成结构体是为了让解析逻辑可以脱离全局环境单测。
#[derive(Debug, Default, Clone)]
pub struct SpeechEnv {
    pub sidecar: Option<PathBuf>,
    pub sidecar_args: Option<String>,
    pub python: Option<PathBuf>,
    pub model_dir: Option<PathBuf>,
}

impl SpeechEnv {
    pub fn from_process() -> Self {
        let path_of = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|value| PathBuf::from(value.trim().to_string()))
                .filter(|p| !p.as_os_str().is_empty())
        };
        Self {
            sidecar: path_of("QDC_SPEECH_SIDECAR"),
            sidecar_args: std::env::var("QDC_SPEECH_SIDECAR_ARGS").ok(),
            python: path_of("QDC_SPEECH_PYTHON"),
            model_dir: path_of("QDC_ASR_MODEL_DIR"),
        }
    }
}

pub fn resolve_spec_with(
    resource_dir: Option<&Path>,
    repo: &Path,
    env: &SpeechEnv,
) -> Result<SidecarSpec, String> {
    if let Some(program) = &env.sidecar {
        if !program.is_file() {
            return Err(format!(
                "QDC_SPEECH_SIDECAR 指向的文件不存在：{}",
                program.display()
            ));
        }
        let args = env
            .sidecar_args
            .as_deref()
            .map(|raw| {
                raw.split_whitespace()
                    .filter(|a| !a.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        return Ok(SidecarSpec::new(program.clone(), args, "QDC_SPEECH_SIDECAR"));
    }

    // 安装包形态（N4.1 打包批）：onedir 布局优先。
    // PyInstaller 的 exe 依赖同目录 `_internal`，所以 cwd 固定到 exe 所在目录；
    // 只复制一个 exe 会缺 DLL/依赖，这一点由 build_speech_sidecar.py 保证。
    if let Some(program) = sidecar::packaged_program(resource_dir, &format!("{SIDECAR_DIR}/{SIDECAR_EXE}")) {
        let cwd = program.parent().map(Path::to_path_buf);
        return Ok(SidecarSpec::new(program, Vec::new(), "安装包资源 speech-sidecar/（onedir）")
            .with_cwd(cwd));
    }
    // 兼容早期平铺产物（只有一个 exe，缺少 _internal 会启动失败，仅作回退）
    if let Some(program) = sidecar::packaged_program(resource_dir, SIDECAR_EXE) {
        let cwd = program.parent().map(Path::to_path_buf);
        return Ok(SidecarSpec::new(program, Vec::new(), "安装包资源 speech-sidecar.exe（平铺，旧布局）")
            .with_cwd(cwd));
    }

    // 开发期：仓库根 = src-tauri 的上一级。安装后这条分支用不到（资源分支已返回），
    // 但编译期路径留在这里不会让程序去猜 CWD。
    let script = repo.join("backend").join("speech").join("main.py");
    let python = env
        .python
        .clone()
        .filter(|p| p.is_file())
        .unwrap_or_else(|| repo.join(".venv-speech").join("Scripts").join("python.exe"));

    if !script.is_file() {
        return Err(format!(
            "没有可用的语音 sidecar：安装包缺 {SIDECAR_EXE}，开发环境也找不到 {}",
            script.display()
        ));
    }
    if !python.is_file() {
        return Err(format!(
            "找到 {} 但没有 Python 解释器（{}）；可设置 QDC_SPEECH_PYTHON",
            script.display(),
            python.display()
        ));
    }

    let model_dir = env
        .model_dir
        .clone()
        .unwrap_or_else(|| repo.join(MODEL_DIR));

    Ok(SidecarSpec::new(
        python,
        vec![
            script.to_string_lossy().to_string(),
            "--model-dir".into(),
            model_dir.to_string_lossy().to_string(),
        ],
        "开发环境 .venv-speech",
    )
    .with_cwd(Some(repo.to_path_buf())))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempTree(PathBuf);

    impl TempTree {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("qdc-speech-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn touch(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
            path
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn explicit_sidecar_must_exist() {
        let env = SpeechEnv {
            sidecar: Some(PathBuf::from(r"Z:\nope\speech-sidecar.exe")),
            ..Default::default()
        };
        let error = resolve_spec_with(None, Path::new("."), &env).unwrap_err();
        assert!(error.contains("不存在"), "{error}");
    }

    #[test]
    fn explicit_sidecar_wins_and_args_split_without_shell() {
        let tree = TempTree::new();
        let program = tree.touch("speech-sidecar.exe");
        let env = SpeechEnv {
            sidecar: Some(program.clone()),
            sidecar_args: Some("--model-dir C:/m --threads 2".into()),
            ..Default::default()
        };
        let spec = resolve_spec_with(None, Path::new("."), &env).unwrap();
        assert_eq!(spec.program, program);
        assert_eq!(spec.args, vec!["--model-dir", "C:/m", "--threads", "2"]);
        assert_eq!(spec.source, "QDC_SPEECH_SIDECAR");
    }

    #[test]
    fn packaged_exe_is_preferred_over_dev_venv() {
        let tree = TempTree::new();
        let program = tree.touch("speech-sidecar.exe");
        let spec = resolve_spec_with(Some(&tree.0), Path::new("."), &SpeechEnv::default()).unwrap();
        assert_eq!(spec.program, program);
        assert!(spec.args.is_empty());
    }

    #[test]
    fn packaged_onedir_layout_is_preferred_and_sets_cwd() {
        let tree = TempTree::new();
        let exe = tree.touch("speech-sidecar/speech-sidecar.exe");
        tree.touch("speech-sidecar/_internal/base_library.zip");
        let spec = resolve_spec_with(Some(&tree.0), Path::new("."), &SpeechEnv::default()).unwrap();
        assert_eq!(spec.program, exe);
        assert_eq!(spec.cwd.as_deref(), exe.parent(), "onedir 必须用 exe 所在目录作 cwd");
        assert!(spec.source.contains("onedir"));
        assert!(spec.args.is_empty());
    }

    #[test]
    fn flat_exe_layout_still_works_as_fallback() {
        let tree = TempTree::new();
        let exe = tree.touch("speech-sidecar.exe");
        let spec = resolve_spec_with(Some(&tree.0), Path::new("."), &SpeechEnv::default()).unwrap();
        assert_eq!(spec.program, exe);
        assert!(spec.source.contains("平铺"));
    }

    #[test]
    fn dev_spec_points_at_script_python_and_model_dir() {
        let tree = TempTree::new();
        tree.touch("backend/speech/main.py");
        let python = tree.touch(".venv-speech/Scripts/python.exe");
        let spec = resolve_spec_with(None, &tree.0, &SpeechEnv::default()).unwrap();
        assert_eq!(spec.program, python);
        assert!(spec.args[0].ends_with("main.py"));
        assert_eq!(spec.args[1], "--model-dir");
        assert!(spec.args[2].ends_with("sherpa-onnx-paraformer-zh-small-2024-03-09"));
    }

    #[test]
    fn missing_script_explains_both_paths() {
        let tree = TempTree::new();
        let error = resolve_spec_with(None, &tree.0, &SpeechEnv::default()).unwrap_err();
        assert!(error.contains("speech-sidecar.exe"));
        assert!(error.contains("main.py"));
    }

    #[test]
    fn missing_python_is_reported_separately() {
        let tree = TempTree::new();
        tree.touch("backend/speech/main.py");
        let error = resolve_spec_with(None, &tree.0, &SpeechEnv::default()).unwrap_err();
        assert!(error.contains("Python"), "{error}");
    }

    #[test]
    fn unresolved_spec_reports_unavailable_without_spawning() {
        // 空仓库 + 空资源目录：必须立刻返回「没装」，不能尝试启动任何进程
        let tree = TempTree::new();
        let service = SpeechService::new();
        let health =
            service.health_with(Some(&tree.0), &tree.0, &SpeechEnv::default(), false);
        assert!(!health.installed);
        assert!(!health.reachable);
        assert!(!health.capable);
        assert!(health.detail.contains("main.py") || health.detail.contains("speech-sidecar.exe"));
    }

    #[test]
    fn engine_ready_does_not_imply_mic_available() {
        // 文件转写就绪 ≠ 能按住说话：三个状态分开，不能合成一个"语音可用"
        let health = SpeechHealth {
            installed: true,
            reachable: true,
            capable: true,
            engine: "sherpa-onnx 2.0.1".into(),
            model_loaded: false,
            protocol_version: Some(1),
            reason_code: "ok".into(),
            detail: "模型就绪".into(),
            microphone_available: false,
            microphone_detail: "未安装 sounddevice（麦克风采集依赖缺失）".into(),
            capture_deps_available: false,
            capture_deps_reason: "缺少 sounddevice（麦克风采集依赖未打包）".into(),
            input_device_available: false,
            input_device_reason: "采集依赖未就绪，未探测输入设备".into(),
            capturing: false,
            stderr_tail: Vec::new(),
        };
        let status = SpeechStatus::from_health(health);
        assert!(status.engine.ready, "引擎应就绪");
        assert!(!status.engine.loaded, "未转写过就不该声称已加载");
        assert!(!status.microphone.available, "麦克风依赖缺失必须为 false");
        assert!(!status.capturing, "没有采集就不能声称正在采集");
        assert_eq!(status.microphone.code, "missing_dependency");
        assert!(status.microphone.detail.contains("sounddevice"));
    }

    #[test]
    fn reason_code_is_stable_for_missing_model() {
        let health = SpeechHealth {
            installed: true,
            reachable: true,
            capable: false,
            engine: "sherpa-onnx".into(),
            model_loaded: false,
            protocol_version: Some(1),
            reason_code: "missing_model".into(),
            detail: "缺少模型文件".into(),
            microphone_available: true,
            microphone_detail: String::new(),
            capture_deps_available: true,
            capture_deps_reason: String::new(),
            input_device_available: true,
            input_device_reason: String::new(),
            capturing: false,
            stderr_tail: Vec::new(),
        };
        let status = SpeechStatus::from_health(health);
        assert!(!status.engine.ready);
        assert_eq!(status.engine.code, "missing_model");
        // 缺模型 ≠ 没麦克风：两件事必须分开表达
        assert!(status.microphone.available, "组件连通且 sounddevice 可用就是能采集");
        assert_eq!(status.microphone.code, "ok");
    }

    #[test]
    fn capture_state_comes_from_sidecar_not_from_engine_readiness() {
        let health = SpeechHealth {
            installed: true,
            reachable: true,
            capable: true,
            engine: "sherpa-onnx".into(),
            model_loaded: true,
            protocol_version: Some(1),
            reason_code: "ok".into(),
            detail: "模型已加载".into(),
            microphone_available: true,
            microphone_detail: String::new(),
            capture_deps_available: true,
            capture_deps_reason: String::new(),
            input_device_available: true,
            input_device_reason: String::new(),
            capturing: true,
            stderr_tail: Vec::new(),
        };
        let status = SpeechStatus::from_health(health);
        assert!(status.capturing, "sidecar 说在采集就必须如实显示");
        assert!(status.microphone.available);
    }

    #[test]
    fn deps_ready_without_device_is_not_a_dependency_problem() {
        // 依赖齐了但没输入设备：提示应指向设备，而不是让用户去重装语音组件。
        let health = SpeechHealth {
            installed: true,
            reachable: true,
            capable: true,
            engine: "sherpa-onnx".into(),
            model_loaded: false,
            protocol_version: Some(1),
            reason_code: "ok".into(),
            detail: "模型就绪".into(),
            microphone_available: false,
            microphone_detail: "系统没有可用的输入设备".into(),
            capture_deps_available: true,
            capture_deps_reason: "采集依赖就绪（sounddevice + numpy）".into(),
            input_device_available: false,
            input_device_reason: "系统没有可用的输入设备".into(),
            capturing: false,
            stderr_tail: Vec::new(),
        };
        let status = SpeechStatus::from_health(health);
        assert!(!status.microphone.available);
        assert_eq!(status.microphone.code, "no_input_device");
        assert!(status.microphone.dependencies, "依赖确实齐了，不能报成缺失");
        assert!(!status.microphone.device);
        assert!(status.microphone.detail.contains("输入设备"));
    }

    #[test]
    fn unreachable_engine_reports_mic_unavailable_with_engine_reason() {
        let health = SpeechHealth::unavailable("not_configured", "找不到语音组件");
        let status = SpeechStatus::from_health(health);
        assert!(!status.microphone.available);
        assert_eq!(
            status.microphone.code, "not_configured",
            "组件没通时原因应指向组件，而不是假装麦克风有问题"
        );
        assert!(status.microphone.detail.contains("未连通"));
    }

    #[test]
    fn session_id_must_be_plain_ascii() {
        assert!(validate_session_id("abc-123_X").is_ok());
        assert!(validate_session_id("  abc  ").is_ok());
        for bad in ["", "   ", "有中文", "a b", "a\nb", "../x"] {
            assert!(validate_session_id(bad).is_err(), "{bad:?} 应被拒绝");
        }
        let long = "a".repeat(65);
        assert!(validate_session_id(&long).is_err());
    }

    #[test]
    fn capture_seconds_are_clamped_to_fifteen() {
        assert_eq!(clamp_capture_seconds(None).unwrap(), MAX_CAPTURE_SECONDS);
        assert_eq!(clamp_capture_seconds(Some(5.0)).unwrap(), 5.0);
        assert_eq!(clamp_capture_seconds(Some(600.0)).unwrap(), MAX_CAPTURE_SECONDS);
        assert!(clamp_capture_seconds(Some(0.0)).is_err());
        assert!(clamp_capture_seconds(Some(-1.0)).is_err());
        assert!(clamp_capture_seconds(Some(f32::NAN)).is_err());
    }

    /// 真实进程联调：需要本机 `.venv-speech` + 模型。默认 ignore，
    /// 基线 `cargo test` 不依赖本机环境；显式跑：
    /// `cargo test --offline -- --ignored real_sidecar`
    #[test]
    #[ignore = "需要本机 .venv-speech 与 Paraformer 模型"]
    fn real_sidecar_handshake_and_transcribe() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let service = SpeechService::new();
        let health = service.health(None, false);
        assert!(health.installed, "{}", health.detail);
        assert!(health.reachable, "握手失败：{}", health.detail);
        assert_eq!(health.protocol_version, Some(sidecar::PROTOCOL_VERSION));
        if !health.capable {
            eprintln!("模型未就绪，跳过转写：{}", health.detail);
            return;
        }

        let wav = repo.join(MODEL_DIR).join("test_wavs").join("0.wav");
        let transcript = service.transcribe_file(None, &wav).expect("真实转写失败");
        assert!(!transcript.text.is_empty(), "识别文本为空");
        assert!(transcript.duration_ms > 0);
        eprintln!(
            "转写：{:?}（{} ms，引擎 {}）",
            transcript.text, transcript.elapsed_ms, transcript.engine
        );
    }

    /// 采集链路（N4.3）真实进程联调：listen → status → stop → done / cancel。
    ///
    /// `QDC_CAPTURE_FAKE=1` 让 sidecar 用**内存采集源**：不打开真实麦克风，
    /// 因此这条用例只证明「会话协议与宿主门面接通」，**不**证明录音可用。
    /// 真实麦克风的音频质量、拔麦、权限拒绝仍是人工验收项（N4.3-MIC）。
    #[test]
    #[ignore = "需要 .venv-speech；用 QDC_CAPTURE_FAKE=1 注入内存采集源"]
    fn real_sidecar_capture_session_with_fake_source() {
        std::env::set_var("QDC_CAPTURE_FAKE", "1");
        let service = SpeechService::new();

        // 采集事件必须真的送到宿主：超时/设备错误都是"进行中"才知道的事，
        // 等 speech_stop 只能拿到 stale。这里用真实进程验证转发链路。
        let seen: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let seen = seen.clone();
            service.set_event_sink(Some(Arc::new(move |name: &str, payload: &serde_json::Value| {
                seen.lock()
                    .expect("事件记录锁")
                    .push((name.to_string(), payload.clone()));
            })));
        }

        let health = service.health(None, true);
        assert!(health.reachable, "握手失败：{}", health.detail);
        assert!(
            health.microphone_available,
            "sidecar 应能采集（{}）",
            health.microphone_detail
        );

        let session = format!("t{}", std::process::id());
        let ack = service
            .capture_start(None, &session, Some(5.0))
            .expect("listen 失败");
        assert!(ack.started, "未开始采集：{:?}", ack.reason);

        // 同一个 sessionId 重复按下必须幂等，不能起第二个采集线程
        let repeat = service
            .capture_start(None, &session, Some(5.0))
            .expect("重复 listen 失败");
        assert!(!repeat.started, "重复 listen 不应再启动采集");

        // 不同 sessionId 在已有会话时必须被拒（只有一个采集所有者）
        let other = service.capture_start(None, "other-session", Some(5.0));
        match other {
            Ok(ack) => assert!(!ack.started, "已有会话时不得并行采集"),
            Err(_) => { /* busy 也接受：拒绝比新开更安全 */ }
        }

        let status = service.capture_status(None).expect("status 失败");
        assert!(status.capturing, "会话已接受就必须报告正在采集");

        std::thread::sleep(Duration::from_millis(300));
        let done = service.capture_stop(None, &session).expect("stop 失败");
        assert_eq!(done.state, "done", "正常结束必须是 done：{done:?}");
        // 内存采集源喂的是合成波形，识别不出字很正常；
        // 这里只断言「会话走完」，不伪造识别结果。
        if let Some(err) = &done.transcribe_error {
            eprintln!("转写失败（合成音频，符合预期）：{err}");
        } else {
            eprintln!(
                "转写：{:?}（empty={:?}，{} ms）",
                done.text, done.empty, done.duration_ms
            );
        }

        // 再停一次必须是 stale，而不是悄悄成功
        let stale = service.capture_stop(None, &session).expect("二次 stop 失败");
        assert_eq!(stale.state, "stale");

        // cancel 路径：开始后立即取消，不转写
        let session2 = format!("c{}", std::process::id());
        let ack = service
            .capture_start(None, &session2, Some(5.0))
            .expect("第二次 listen 失败");
        assert!(ack.started);
        let cancelled = service.capture_cancel(None, &session2).expect("cancel 失败");
        assert_eq!(cancelled.state, "cancelled");
        assert!(cancelled.text.is_none(), "取消不得返回文本");
        let status = service.capture_status(None).expect("status 失败");
        assert!(!status.capturing, "取消后不应仍在采集");

        // 超时路径：sidecar 自己结束会话并推 `capture.timeout`，
        // 宿主不必等 stop 才知道「用户按太久了」。
        let session3 = format!("o{}", std::process::id());
        let ack = service
            .capture_start(None, &session3, Some(0.4))
            .expect("超时用例 listen 失败");
        assert!(ack.started);
        std::thread::sleep(Duration::from_millis(1200));
        let events = seen.lock().expect("事件记录锁").clone();
        let timeout = events.iter().any(|(name, payload)| {
            name == "asr.capture"
                && payload.get("type").and_then(|v| v.as_str()) == Some("capture.timeout")
                && payload.get("sessionId").and_then(|v| v.as_str()) == Some(session3.as_str())
        });
        assert!(
            timeout,
            "没有收到 capture.timeout 事件：{:?}",
            events.iter().map(|(n, p)| (n.clone(), p.clone())).collect::<Vec<_>>()
        );
    }

    /// 打包产物（onedir）的真实握手：`resource_dir` 指向 `src-tauri/resources`，
    /// 验证解析逻辑能定位 `speech-sidecar/speech-sidecar.exe` 并带正确 cwd。
    /// 默认 ignore：需要先 `python scripts/build_speech_sidecar.py`。
    #[test]
    #[ignore = "需要打包产物 src-tauri/resources/speech-sidecar"]
    fn packaged_sidecar_handshake_from_resource_dir() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let resources = repo.join("src-tauri").join("resources");
        let exe = resources.join(SIDECAR_DIR).join(SIDECAR_EXE);
        if !exe.is_file() {
            eprintln!("缺少打包产物 {}，跳过", exe.display());
            return;
        }

        let spec = resolve_spec_with(Some(&resources), repo, &SpeechEnv::default())
            .expect("应解析到 onedir 产物");
        assert_eq!(spec.program, exe);
        assert!(spec.source.contains("onedir"), "{}", spec.source);
        assert_eq!(spec.cwd.as_deref(), exe.parent(), "cwd 必须是 exe 所在目录");

        let service = SpeechService::new();
        let health = service.health(Some(&resources), false);
        // 产物默认不带模型：reachable 必须为 true（进程能起、协议能握手），
        // capable 为 false（缺模型），reason_code 为 missing_model。
        assert!(health.installed, "{}", health.detail);
        assert!(health.reachable, "打包产物应能握手：{}", health.detail);
        assert_eq!(health.protocol_version, Some(sidecar::PROTOCOL_VERSION));
        assert_eq!(health.reason_code, "missing_model");
        assert!(!health.capable);
        // 采集依赖必须一起打进产物：漏了 _sounddevice_data，麦克风永远不可用，
        // 而文件转写仍然正常——这种"半截能力"最容易在打包后才发现。
        assert!(
            health.microphone_available,
            "打包产物缺采集依赖：{}",
            health.microphone_detail
        );
        eprintln!("打包产物握手：{}（reason={}）", health.detail, health.reason_code);
    }
}

