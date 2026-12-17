use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use crate::models::{FileHit, SearchSnapshot};
use crate::settings::SettingsStore;

/// 尾沿防抖窗口：拖动结束 400ms 后落盘，短拖动/快速退出都不会丢位置
pub const LAYOUT_SAVE_DELAY: Duration = Duration::from_millis(400);

/// 待写入磁盘的一份布局快照。
///
/// `seq` 在每次移动/缩放事件时递增；写盘完成后只有在 `seq` 未变化时才移除条目，
/// 否则说明写盘期间用户又动了窗口，必须留着下轮再写 —— 这就是「尾沿」语义，
/// 区别于旧实现「每 800ms 取某个中间坐标写一次」。
#[derive(Debug, Clone)]
pub struct PendingLayout {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub monitor_id: Option<String>,
    pub seq: u64,
    pub due: Instant,
}

/// 搜索状态：**快照与可信文件索引必须同进同退**。
///
/// 旧实现把它们分成两把锁、两段代码：
/// `file_index.clear()` + 逐个 insert 在 `publish_search` 之前执行，
/// 于是「A 慢 B 快」时 A 会先把 B 的索引清空写自己的，再被 revision 判定为过期。
/// 结果窗显示 B，但 B 的文件 ID 已经失效——正是 Q02 描述的交错。
///
/// 这里把「是否接纳」与「替换什么」合并到同一个临界区：
/// 只有被接纳的那次搜索能同时替换快照和索引，过期请求一个字节都改不到。
pub struct SearchState {
    /// 已分配的最大 revision（在搜索**开始**时分配，后发起的更大）
    latest_started: u64,
    /// 当前对外可见的快照，也是 `files_snapshot` 的唯一来源
    snapshot: Option<SearchSnapshot>,
    /// 与 `snapshot` 严格对应的可信索引：只允许引用这份里的 ID
    hits: HashMap<String, FileHit>,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            latest_started: 0,
            snapshot: None,
            hits: HashMap::new(),
        }
    }
}

impl SearchState {
    /// 搜索开始时调用：返回本次 revision，保证严格递增。
    pub fn begin(&mut self) -> u64 {
        self.latest_started += 1;
        self.latest_started
    }

    /// 当前已接纳快照的 revision（0 表示还没搜过）
    pub fn snapshot_revision(&self) -> u64 {
        self.snapshot.as_ref().map(|s| s.revision).unwrap_or(0)
    }

    pub fn snapshot(&self) -> Option<SearchSnapshot> {
        self.snapshot.clone()
    }

    pub fn lookup(&self, id: &str) -> Option<FileHit> {
        self.hits.get(id).cloned()
    }

    /// 尝试接纳一次搜索的最终结果，返回是否被采纳。
    ///
    /// 规则只有一条：**已经存在更大的 revision 就整体丢弃**（快照和索引都不动）。
    /// 接纳时用本次 hits 重建索引，因此「界面上看到的 ID」与「能打开的 ID」
    /// 永远是同一份数据；失败/空结果的快照也会清空索引，
    /// 避免界面已显示失败却还能用上一次的 ID。
    pub fn accept(&mut self, snapshot: SearchSnapshot) -> bool {
        // 与 latest_started 比较，而不是只看已完成快照：B 已 begin、尚未完成时，A 的
        // 迟到结果也必须被拒绝，不能短暂重写快照/索引（Q02 latest-wins）。
        let stale = snapshot.revision < self.latest_started;

        if stale {
            return false;
        }

        self.latest_started = self.latest_started.max(snapshot.revision);
        self.hits = snapshot
            .hits
            .iter()
            .map(|hit| (hit.id.clone(), hit.clone()))
            .collect();
        self.snapshot = Some(snapshot);
        true
    }
}

/// 进程内共享状态。
/// 设置的唯一写者是 `SettingsStore`（Q03）；搜索结果由 `SearchState` 原子维护（Q02）。
pub struct AppState {
    /// 设置：读走 `settings.settings()`，写只能走 `settings.apply(patch)`
    pub settings: SettingsStore,
    /// 最近一次搜索的快照与可信文件索引（同一临界区，见 `SearchState`）
    pub search: Mutex<SearchState>,
    /// 待写盘的窗口布局（每窗口一条，只保留最新坐标）
    pub layout_pending: Mutex<HashMap<String, PendingLayout>>,
    /// 布局事件序号，用于尾沿判定
    pub layout_seq: AtomicU64,
    /// 启动恢复完成前忽略移动/缩放事件，避免默认坐标覆盖已保存的布局
    pub layout_ready: AtomicBool,
    /// 拖动 / 调整大小 / 按住说话期间整窗保持可交互（前端置位），否则鼠标滑出形状就丢事件
    pub stage_capture: AtomicBool,
    pub fullscreen_auto: AtomicBool,
    /// 舞台上此刻可点的形状（前端上报，见 `pet_hit`）；其余区域点击穿透
    pub stage_hit: Mutex<Vec<crate::pet_hit::HitShape>>,
    pub pet_live2d: AtomicBool,
    /// 回合事件序号：同一回合内严格递增，前端据此丢弃乱序事件（Q05）
    pub command_seq: AtomicU64,
    /// 音乐控制串行化：暂停/切歌不是幂等操作，并发会打架（Q05）
    pub music_lock: tokio::sync::Mutex<()>,
    /// 健康探测缓存（TTL 4s）：避免界面轮询把 es.exe 和 LM Studio 打爆
    pub health: Mutex<Option<(Instant, Vec<crate::models::ServiceStatus>)>>,
    /// 语音 sidecar 门面：宿主独占启动权，按需拉起并在退出时回收（N4.1）
    pub speech: crate::services::speech::SpeechService,
    /// 语音播报（N4.4）：独立子进程，「打断」等于杀进程
    pub tts: crate::services::tts::TtsService,
    /// 内置本地模型（llama.cpp Vulkan）
    pub llm: crate::services::llm_host::LlmHost,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            // 启动早期只读默认值；`setup` 里 `attach(path)` 之后才是磁盘上的真实设置
            settings: SettingsStore::unattached(),
            search: Mutex::new(SearchState::default()),
            layout_pending: Mutex::new(HashMap::new()),
            layout_seq: AtomicU64::new(0),
            layout_ready: AtomicBool::new(false),
            stage_capture: AtomicBool::new(false),
            fullscreen_auto: AtomicBool::new(false),
            stage_hit: Mutex::new(Vec::new()),
            pet_live2d: AtomicBool::new(false),
            command_seq: AtomicU64::new(0),
            music_lock: tokio::sync::Mutex::new(()),
            health: Mutex::new(None),
            speech: crate::services::speech::SpeechService::new(),
            tts: crate::services::tts::TtsService::new(),
            llm: crate::services::llm_host::LlmHost::new(),
        }
    }
}

impl AppState {
    /// 实际要用的模型端点：内置模型开着就指向它，否则用设置里的 LM Studio
    pub fn lm_settings(&self) -> crate::models::LmStudioSettings {
        let s = self.settings.settings();
        let mut lm = s.lm_studio;
        if s.local_llm.builtin {
            lm.endpoint = crate::services::llm_host::endpoint();
            lm.model_id = crate::services::llm_host::ALIAS.into();
        }
        lm
    }
    /// 分配下一个搜索序号（1 起），保证后发起的搜索序号更大
    pub fn next_search_revision(&self) -> u64 {
        match self.search.lock() {
            Ok(mut guard) => guard.begin(),
            // 锁中毒说明别处 panic 过；这里给一个不可能被误认为有效值的序号，
            // 后续 accept 会因 revision 更小被丢弃，不会污染可信索引。
            Err(_) => 0,
        }
    }

    /// 下一个回合事件序号（全局单调；单回合内的相对顺序才是语义）
    pub fn next_command_seq(&self) -> u64 {
        self.command_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn next_layout_seq(&self) -> u64 {
        self.layout_seq.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// 用到模型前调用：内置模型开着但进程不在（刚启动、刚出游戏模式）就拉起来。阻塞，放在 spawn_blocking 里调。
pub fn game_mode_active(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let settings = state.settings.settings();
    settings.game_mode.manual
        || (settings.game_mode.auto && state.fullscreen_auto.load(Ordering::Relaxed))
}

pub fn ensure_builtin_llm(app: &AppHandle, wait: std::time::Duration) -> Result<(), String> {
    let state = app.state::<AppState>();
    let s = state.settings.settings();
    if game_mode_active(app) {
        return Err("游戏模式下暂停内置模型".into());
    }
    if !s.local_llm.builtin {
        return Ok(());
    }
    let dir = app.path().resource_dir().ok();
    let result = state.llm.ensure_running(dir.as_deref(), &s.local_llm, &model_roots(app), wait);
    if game_mode_active(app) {
        state.llm.stop();
        return Err("游戏模式下暂停内置模型".into());
    }
    result
}

/// 模型搜索目录：安装包自带的 `models`（分发版带 2B），再是用户导入的模型包目录
pub fn model_roots(app: &AppHandle) -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Ok(dir) = app.path().resource_dir() {
        roots.push(dir.join("models"));
    }
    if let Some(dir) = imported_models_dir(app) {
        roots.push(dir);
    }
    roots
}

/// 用户在设置里导入的模型包放这里（应用数据目录下，卸载时可选择保留）
pub fn imported_models_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path().app_local_data_dir().ok().map(|d| d.join("models"))
}

/// 用户导入的语音包解压到这里
pub fn imported_voice_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path().app_local_data_dir().ok().map(|d| d.join("voice"))
}

/// 异步版：给 tauri 命令和执行器用
pub async fn ensure_builtin_llm_async(app: &AppHandle, wait: std::time::Duration) -> Result<(), String> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || ensure_builtin_llm(&app, wait))
        .await
        .map_err(|e| format!("内置模型启动任务失败：{e}"))?
}

pub fn settings_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let explicit = std::env::var_os("QDC_CONFIG_DIR");
    let migrate = explicit.is_none();
    let path = resolve_settings_path(explicit, || app.path().app_config_dir().ok())?;
    if migrate {
        migrate_legacy_settings(&path);
    }
    Ok(path)
}

/// 改名前的配置目录（标识 `com.qwen.desktop.companion`）。
const LEGACY_CONFIG_DIR: &str = "com.qwen.desktop.companion";

/// 首次以新名字启动时，把旧目录里的设置复制过来（只复制、不删除旧文件）。
/// 新位置已有设置就什么都不做；复制失败只记日志，按默认设置启动。
fn migrate_legacy_settings(target: &std::path::Path) {
    if target.exists() {
        return;
    }
    let Some(dir) = target.parent() else { return };
    let Some(root) = dir.parent() else { return };
    let legacy = root.join(LEGACY_CONFIG_DIR).join("settings.json");
    if !legacy.is_file() {
        return;
    }
    let result = std::fs::create_dir_all(dir).and_then(|_| std::fs::copy(&legacy, target));
    match result {
        Ok(_) => log::info!("已从旧配置目录迁移设置：{}", legacy.display()),
        Err(error) => log::warn!("迁移旧设置失败（按默认设置启动）：{error}"),
    }
}

fn resolve_settings_path(
    config_dir: Option<std::ffi::OsString>,
    app_config_dir: impl FnOnce() -> Option<std::path::PathBuf>,
) -> Result<std::path::PathBuf, String> {
    let config_dir = match config_dir {
        Some(value) => {
            if value.is_empty() {
                return Err("环境变量 QDC_CONFIG_DIR 不能为空".to_string());
            }

            let path = std::path::PathBuf::from(value);
            if !path.is_absolute() {
                return Err("环境变量 QDC_CONFIG_DIR 必须是绝对路径".to_string());
            }

            let metadata = std::fs::metadata(&path).map_err(|error| {
                format!("环境变量 QDC_CONFIG_DIR 必须指向已存在的目录：{error}")
            })?;
            if !metadata.is_dir() {
                return Err("环境变量 QDC_CONFIG_DIR 必须指向已存在的目录".to_string());
            }

            path
        }
        None => app_config_dir().unwrap_or_else(|| std::path::PathBuf::from(".")),
    };

    Ok(config_dir.join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn unique_temp_dir(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "qdc-config-path-{name}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).expect("创建测试目录");
        path
    }

    fn remove_temp_dir(path: &std::path::Path) {
        std::fs::remove_dir_all(path).expect("清理测试目录");
    }

    #[test]
    fn legacy_settings_are_copied_once() {
        let root = unique_temp_dir("migrate");
        let legacy = root.join(LEGACY_CONFIG_DIR);
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("settings.json"), "{\"nickname\":\"旧\"}").unwrap();
        let target = root.join("com.yunjian.desktop").join("settings.json");

        migrate_legacy_settings(&target);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"nickname\":\"旧\"}");

        // 新位置已有设置时不覆盖
        std::fs::write(&target, "{\"nickname\":\"新\"}").unwrap();
        migrate_legacy_settings(&target);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"nickname\":\"新\"}");
        assert!(legacy.join("settings.json").is_file(), "旧文件保留");
        remove_temp_dir(&root);
    }

    fn hit(id: &str) -> FileHit {
        FileHit {
            id: id.into(),
            name: format!("{id}.txt"),
            path: format!(r"D:\测试\{id}.txt"),
            extension: "txt".into(),
            modified_at: Some(0),
            size_bytes: None,
            kind: "file".into(),
            demo: false,
        }
    }

    #[test]
    fn settings_path_uses_existing_absolute_override_only_for_settings_file() {
        let config_dir = unique_temp_dir("override");
        let expected = config_dir.join("settings.json");
        let result = resolve_settings_path(
            Some(config_dir.clone().into_os_string()),
            || panic!("存在覆盖变量时不应读取默认目录"),
        );

        assert_eq!(result.unwrap(), expected);
        remove_temp_dir(&config_dir);
    }

    #[test]
    fn settings_path_rejects_invalid_override_values() {
        let root = unique_temp_dir("invalid");
        let missing_dir = root.join("missing");
        let file_path = root.join("not-a-directory");
        std::fs::write(&file_path, "test").expect("创建测试文件");

        for (value, expected_error) in [
            (OsString::new(), "不能为空"),
            (OsString::from("relative-config-dir"), "绝对路径"),
            (missing_dir.clone().into_os_string(), "已存在的目录"),
            (file_path.clone().into_os_string(), "已存在的目录"),
        ] {
            let result = resolve_settings_path(Some(value), || {
                panic!("存在覆盖变量时不应读取默认目录")
            });
            assert!(
                result.unwrap_err().contains(expected_error),
                "错误应包含 {expected_error}"
            );
        }

        remove_temp_dir(&root);
    }

    #[test]
    fn settings_path_without_override_keeps_app_config_dir_fallback() {
        let fallback_dir = unique_temp_dir("default");
        let expected = fallback_dir.join("settings.json");
        let result = resolve_settings_path(None, || Some(fallback_dir.clone()));
        assert_eq!(result.unwrap(), expected);

        let legacy_fallback = resolve_settings_path(None, || None).unwrap();
        assert_eq!(
            legacy_fallback,
            std::path::PathBuf::from(".").join("settings.json")
        );
        remove_temp_dir(&fallback_dir);
    }

    fn snapshot(revision: u64, hits: Vec<FileHit>, error: Option<&str>) -> SearchSnapshot {
        SearchSnapshot {
            request_id: format!("req-{revision}"),
            revision,
            query: "会议".into(),
            hits,
            at: 0,
            demo: false,
            partial: false,
            issues: Vec::new(),
            error: error.map(str::to_string),
            stale: false,
        }
    }

    #[test]
    fn stale_search_cannot_overwrite_snapshot_or_index() {
        // A 先发起（rev 1，慢），B 后发起（rev 2，快）
        let mut state = SearchState::default();
        let rev_a = state.begin();
        let rev_b = state.begin();
        assert_eq!((rev_a, rev_b), (1, 2));

        assert!(state.accept(snapshot(rev_b, vec![hit("b")], None)));
        // A 这才返回：必须整体丢弃，连索引都不能碰
        assert!(!state.accept(snapshot(rev_a, vec![hit("a")], None)));

        assert_eq!(state.snapshot().unwrap().revision, 2);
        assert!(state.lookup("b").is_some(), "B 的 ID 必须仍可用");
        assert!(state.lookup("a").is_none(), "A 的 ID 不能混进索引");
    }

    #[test]
    fn latest_started_search_rejects_old_completion_before_new_one_finishes() {
        let mut state = SearchState::default();
        let rev_a = state.begin();
        let rev_b = state.begin();
        assert!(!state.accept(snapshot(rev_a, vec![hit("a-late")], None)));
        assert_eq!(state.snapshot_revision(), 0, "旧搜索不能抢先发布快照");
        assert!(state.lookup("a-late").is_none());

        assert!(state.accept(snapshot(rev_b, vec![hit("b")], None)));
        assert_eq!(state.snapshot_revision(), rev_b);
        assert!(state.lookup("b").is_some());
        assert!(state.lookup("a0").is_none());
    }

    #[test]
    fn failure_of_latest_request_clears_trusted_index() {
        // B 失败后 A 成功：界面停在 B 的错误态，A 的 ID 不能生效
        let mut state = SearchState::default();
        let rev_a = state.begin();
        let rev_b = state.begin();

        assert!(state.accept(snapshot(rev_b, Vec::new(), Some("未找到 es.exe"))));
        assert!(!state.accept(snapshot(rev_a, vec![hit("a")], None)));

        let snap = state.snapshot().unwrap();
        assert_eq!(snap.revision, 2);
        assert_eq!(snap.error.as_deref(), Some("未找到 es.exe"));
        assert!(state.lookup("a").is_none());
    }

    #[test]
    fn denied_request_drops_previous_ids() {
        // 策略拒绝发生在旧快照之后：旧 ID 必须立刻失效，不能继续被打开
        let mut state = SearchState::default();
        let rev1 = state.begin();
        assert!(state.accept(snapshot(rev1, vec![hit("old")], None)));
        assert!(state.lookup("old").is_some());

        let rev2 = state.begin();
        assert!(state.accept(snapshot(rev2, Vec::new(), Some("已拒绝执行：说明文字"))));
        assert!(state.lookup("old").is_none());
    }

    #[test]
    fn concurrent_windows_share_one_monotonic_sequence() {
        // 两个窗口各自发起：先返回的那个赢在当前，但序号更大的后返回时接管
        let mut state = SearchState::default();
        let w1 = state.begin();
        let w2 = state.begin();
        assert!(state.accept(snapshot(w2, vec![hit("w2")], None)));
        assert!(!state.accept(snapshot(w1, vec![hit("w1")], None)));
        assert_eq!(state.snapshot().unwrap().request_id, "req-2");

        let w3 = state.begin();
        assert!(state.accept(snapshot(w3, vec![hit("w3")], None)));
        assert!(state.lookup("w3").is_some());
        assert!(state.lookup("w2").is_none(), "旧索引随快照一起被替换");
    }

    #[test]
    fn empty_result_snapshot_is_still_accepted_and_clears_index() {
        // 真零命中不是失败：必须接纳（否则界面还停在上一批结果），但索引要被清空
        let mut state = SearchState::default();
        let r1 = state.begin();
        assert!(state.accept(snapshot(r1, vec![hit("x")], None)));
        let r2 = state.begin();
        assert!(state.accept(snapshot(r2, Vec::new(), None)));
        assert!(state.lookup("x").is_none());
        assert_eq!(state.snapshot().unwrap().hits.len(), 0);
    }
}
