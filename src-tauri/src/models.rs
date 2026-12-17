//! 前后端共用的数据结构。
//! 字段命名统一 camelCase，与 `src/types/*.ts` 一一对应；改动时两边同步。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PetLayout {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub mode: PetMode,
    pub always_on_top: bool,
    #[serde(default)]
    pub monitor_id: Option<String>,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PetMode {
    Full,
    Half,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// 保存时窗口所在的显示器名；副屏拔掉后据此回到主屏而不是丢到屏幕外
    #[serde(default)]
    pub monitor_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicWidgetLayout {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub visible: bool,
    #[serde(default)]
    pub monitor_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameModeSettings {
    pub auto: bool,
    pub manual: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TtsMode {
    Off,
    Low,
    Normal,
}

/// 本地推理配置 — 只用 LM Studio 的 OpenAI 兼容 API。
/// 不使用 keep_alive / num_ctx：上下文、GPU 卸载比例、闲置 TTL 都在
/// `lms load --context-length / --gpu / --ttl` 时确定。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LmStudioSettings {
    pub endpoint: String,
    pub model_id: String,
    pub context_length: u32,
    pub gpu_offload: f64,
    pub ttl_seconds: u32,
    pub timeout_ms: u64,
    pub max_tokens: u32,
}

/// 内置本地模型（星笺自带 llama.cpp）。`builtin=false` 时改用外部 LM Studio（`lm_studio` 那组设置）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalLlmSettings {
    pub builtin: bool,
    /// 自选的 GGUF 模型文件路径（`model_choice = "custom"` 时用；旧设置里填过路径的按自选处理）
    pub model_path: String,
    /// 用哪个模型：`auto`（有 4B 用 4B，否则 2B）、`4b`、`2b`、`custom`
    pub model_choice: String,
    /// KV 缓存精度：`f16`（原样）、`q8_0`（省约一半显存，几乎不掉质量）、`q4_0`（再省一半，长对话略差）
    pub kv_cache: String,
    /// 常驻：开着时模型一直在显存里，回得快；关掉则闲置 5 分钟自动退出，下次用到再加载（约慢 3–8 秒）
    pub resident: bool,
}

impl Default for LocalLlmSettings {
    fn default() -> Self {
        Self {
            builtin: true,
            model_path: String::new(),
            model_choice: "auto".into(),
            kv_cache: "f16".into(),
            resident: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EverythingSettings {
    pub es_path: String,
    pub default_limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub schema_version: u32,
    pub pet: PetLayout,
    pub music: MusicWidgetLayout,
    pub main_panel: Rect,
    pub shortcut: String,
    pub game_mode: GameModeSettings,
    pub demo_mode: bool,
    pub tts: TtsMode,
    pub mic_enabled: bool,
    /// 减少动态效果：关闭桌宠漂浮/抖动/点头等持续动画（无障碍与省电）。
    /// 旧设置文件没有这个字段时按 false 处理，不能因为新增字段就让所有人静默失去动效。
    #[serde(default)]
    pub reduce_motion: bool,
    pub lm_studio: LmStudioSettings,
    /// 旧设置文件没有这个字段：默认用内置模型
    #[serde(default)]
    pub local_llm: LocalLlmSettings,
    pub everything: EverythingSettings,
    pub nickname: String,
    /// 语音服务常驻：关掉则闲置 5 分钟释放，下次播报再拉起（首句慢几秒）
    pub voice_resident: bool,
    /// 按住说话的全局快捷键：按下开始听、松开结束；空字符串表示不用
    pub voice_shortcut: String,
    /// 她的性格（人设提示词）；空字符串用内置默认。转述结果的硬规则另附，改不掉
    pub persona: String,
    /// 联网查天气：开关与城市（只把城市名发给 Open-Meteo，直连）
    pub weather_enabled: bool,
    pub city: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: 1,
            pet: PetLayout {
                x: -1.0,
                y: -1.0,
                scale: 1.0,
                mode: PetMode::Full,
                always_on_top: true,
                monitor_id: None,
                visible: true,
            },
            music: MusicWidgetLayout {
                x: -1.0,
                y: -1.0,
                width: 360.0,
                height: 130.0,
                visible: true,
                monitor_id: None,
            },
            main_panel: Rect {
                x: -1.0,
                y: -1.0,
                width: 480.0,
                height: 640.0,
                monitor_id: None,
            },
            shortcut: "Ctrl+Alt+Space".into(),
            game_mode: GameModeSettings {
                auto: true,
                manual: false,
            },
            demo_mode: true,
            tts: TtsMode::Low,
            mic_enabled: true,
            reduce_motion: false,
            lm_studio: LmStudioSettings {
                endpoint: "http://127.0.0.1:1234/v1".into(),
                model_id: "qwen-companion".into(),
                context_length: 2048,
                gpu_offload: 0.6,
                ttl_seconds: 300,
                timeout_ms: 60_000,
                max_tokens: 512,
            },
            local_llm: LocalLlmSettings::default(),
            everything: EverythingSettings {
                es_path: String::new(),
                default_limit: 20,
            },
            nickname: "朋友".into(),
            voice_resident: true,
            voice_shortcut: "Ctrl+Alt+V".into(),
            persona: String::new(),
            weather_enabled: true,
            city: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHit {
    pub id: String,
    pub name: String,
    pub path: String,
    pub extension: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    pub kind: String,
    #[serde(default)]
    pub demo: bool,
}

/// 路径已经由 Everything 返回，但本地元数据无法确认的候选。它不进入可信 `hits` 索引，
/// 因此 UI 可以解释部分结果，但不能通过 file.open / file.reveal 使用未验证路径。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchIssue {
    pub path: String,
    pub code: String,
    pub reason: String,
}

/// 最近一次搜索快照：独立结果窗口启动时补齐数据。
///
/// 两个标识各管一件事，不能混用：
/// - `request_id` 标识「哪一次请求」，用于日志与证据追溯；
/// - `revision` 是后端单调递增序号，**在搜索开始时分配**，
///   因此后发起但先返回的搜索 revision 更大，UI 可以安全丢弃慢返回的旧结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSnapshot {
    pub request_id: String,
    #[serde(default)]
    pub revision: u64,
    pub query: String,
    pub hits: Vec<FileHit>,
    /// true 表示搜索已返回部分结果，但某些路径或元数据未能验证。
    #[serde(default)]
    pub partial: bool,
    /// 候选级失败路径与原因；只用于呈现，不会放入可信文件 ID 索引。
    #[serde(default)]
    pub issues: Vec<SearchIssue>,
    pub at: i64,
    pub demo: bool,
    /// 搜索本身失败（es.exe 缺失、后端无响应、超时）时的原因。
    /// 有值时 `hits` 必为空，UI 必须显示错误而不是「没有找到」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 本次请求已被更新的搜索取代。前端收到命令直返时必须忽略。
    #[serde(default, skip_serializing_if = "is_false")]
    pub stale: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// 服务健康：把「装没装 / 连得上 / 真能用」拆开，避免「找到 exe 就标 ready」（Q06）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatus {
    pub id: String,
    pub name: String,
    /// health 是汇总结论；下面三个布尔是它的依据，界面可以分开显示
    pub health: String,
    pub installed: bool,
    pub reachable: bool,
    pub capable: bool,
    /// 本次探测时刻（Unix 毫秒）。缓存命中时保留原时刻，便于判断「多久以前」
    pub checked_at: i64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VramBudget {
    // MiB 结尾需要显式命名：serde 的 camelCase 会生成 usedMib / limitMib
    #[serde(rename = "usedMiB")]
    pub used_mib: u64,
    #[serde(rename = "limitMiB")]
    pub limit_mib: u64,
    pub measured: bool,
}

/// 音乐连接状态：未验证时必须为 false，不允许 UI 声称已连接
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicConnection {
    pub connected: bool,
    pub order_verified: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_masked: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlaying {
    pub state: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source: String,
    /// Unix 毫秒，便于界面判断数据是否过期
    pub observed_at: i64,
}

/// 阶段 4 的曲目结构；M1 只定义不构造，等音乐 sidecar 返回真实数据后使用。
#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackCandidate {
    pub source_playlist_id: String,
    pub displayed_index: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub songmid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub songid: Option<i64>,
    pub title: String,
    pub artists: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playable: Option<bool>,
}
