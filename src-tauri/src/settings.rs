//! 设置的唯一写者与持久化（Q03）。
//!
//! 旧实现的问题不是「写文件不原子」，而是**没有单一写者**：
//! 布局线程、托盘、设置面板各自 clone 一份整对象、各自覆盖、各自写同一个
//! `settings.json.tmp`。于是字段互相覆盖，临时文件也会撞车。
//!
//! 这里的契约：
//! 1. 所有修改都是一个**类型化 patch**，经 `apply()` 串行执行；
//! 2. 只有本模块能写设置文件，临时文件名唯一（pid + 序号）；
//! 3. 每次成功应用都让 `revision` 递增，并广播 `{revision, settings}`；
//! 4. 落盘失败不回滚内存，而是标记 `dirty` 并保留错误，下一次 apply/retry 重试；
//! 5. 启动读到损坏 JSON 时先备份再回默认值，不静默覆盖唯一副本。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::models::AppSettings;

/// 注入式写入器：生产环境写文件，测试里可以注入失败，用来验证 dirty/重试语义。
pub type PersistFn = Arc<dyn Fn(&AppSettings) -> Result<(), String> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutKind {
    Main,
    Pet,
    Music,
}

impl LayoutKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "main" => Some(Self::Main),
            "pet" => Some(Self::Pet),
            "music" => Some(Self::Music),
            _ => None,
        }
    }
}

/// 布局事件只提交坐标字段，不允许整份设置。
#[derive(Debug, Clone)]
pub struct LayoutPatch {
    pub kind: LayoutKind,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub monitor_id: Option<String>,
}

/// 一次设置修改。字段都是可选的：调用方只说「我要改什么」。
#[derive(Debug, Clone, Default)]
pub struct SettingsPatch {
    /// 设置面板整份提交。**不拥有**布局坐标与游戏模式开关，见 `apply_to`。
    pub full: Option<AppSettings>,
    pub pet_visible: Option<bool>,
    pub music_visible: Option<bool>,
    pub game_manual: Option<bool>,
    pub shortcut: Option<String>,
    pub pet_scale: Option<f64>,
    pub pet_always_on_top: Option<bool>,
    pub layout: Option<LayoutPatch>,
}

impl SettingsPatch {
    pub fn shortcut(value: impl Into<String>) -> Self {
        Self {
            shortcut: Some(value.into()),
            ..Default::default()
        }
    }

    pub fn layout(patch: LayoutPatch) -> Self {
        Self {
            layout: Some(patch),
            ..Default::default()
        }
    }

    pub fn game_manual(on: bool) -> Self {
        Self {
            game_manual: Some(on),
            ..Default::default()
        }
    }

    pub fn pet_visible(visible: bool) -> Self {
        Self {
            pet_visible: Some(visible),
            ..Default::default()
        }
    }

    pub fn music_visible(visible: bool) -> Self {
        Self {
            music_visible: Some(visible),
            ..Default::default()
        }
    }

    /// 把 patch 合进 `current`，返回是否真的改动了字段。
    ///
    /// 字段所有权（Q03 的书面规则）：
    /// - 设置面板（`full`）拥有：显隐偏好、快捷键、缩放、置顶、模型/Everything/昵称等；
    /// - **不拥有**：`mainPanel` 与 `pet`/`music` 的坐标、尺寸、monitorId —— 它们由
    ///   窗口拖动事件与 `save_layout` 维护；面板拿着过期副本提交时不会把新坐标改回去；
    /// - **不拥有** `gameMode.manual` —— 它由 `set_game_mode` 单独写入，
    ///   避免面板保存时把刚切换的游戏模式弹回去。
    fn apply_to(&self, current: &mut AppSettings) -> Result<bool, String> {
        let mut changed = false;

        if let Some(mut incoming) = self.full.clone() {
            incoming.main_panel = current.main_panel.clone();
            incoming.pet.x = current.pet.x;
            incoming.pet.y = current.pet.y;
            incoming.pet.monitor_id = current.pet.monitor_id.clone();
            incoming.music.x = current.music.x;
            incoming.music.y = current.music.y;
            incoming.music.width = current.music.width;
            incoming.music.height = current.music.height;
            incoming.music.monitor_id = current.music.monitor_id.clone();
            incoming.game_mode.manual = current.game_mode.manual;
            // 用序列化比较是否有实质变化：AppSettings 里没有 PartialEq，
            // 也不值得为「是否变化」给所有子结构加 derive。
            changed |= serde_json::to_string(&incoming).ok() != serde_json::to_string(current).ok();
            *current = incoming;
        }

        if let Some(v) = self.pet_visible {
            changed |= current.pet.visible != v;
            current.pet.visible = v;
        }
        if let Some(v) = self.music_visible {
            changed |= current.music.visible != v;
            current.music.visible = v;
        }
        if let Some(v) = self.game_manual {
            changed |= current.game_mode.manual != v;
            current.game_mode.manual = v;
        }
        if let Some(v) = self.pet_always_on_top {
            changed |= current.pet.always_on_top != v;
            current.pet.always_on_top = v;
        }
        if let Some(v) = self.pet_scale {
            let scale = v.clamp(0.7, 1.4);
            changed |= (current.pet.scale - scale).abs() > f64::EPSILON;
            current.pet.scale = scale;
        }
        if let Some(v) = &self.shortcut {
            let value = v.trim().to_string();
            changed |= current.shortcut != value;
            current.shortcut = value;
        }
        if let Some(layout) = &self.layout {
            let mut moved = false;
            match layout.kind {
                LayoutKind::Main => {
                    moved |= current.main_panel.x != layout.x
                        || current.main_panel.y != layout.y
                        || current.main_panel.width != layout.width
                        || current.main_panel.height != layout.height
                        || current.main_panel.monitor_id != layout.monitor_id;
                    current.main_panel.x = layout.x;
                    current.main_panel.y = layout.y;
                    current.main_panel.width = layout.width;
                    current.main_panel.height = layout.height;
                    current.main_panel.monitor_id = layout.monitor_id.clone();
                }
                LayoutKind::Pet => {
                    moved |= current.pet.x != layout.x
                        || current.pet.y != layout.y
                        || current.pet.monitor_id != layout.monitor_id;
                    current.pet.x = layout.x;
                    current.pet.y = layout.y;
                    current.pet.monitor_id = layout.monitor_id.clone();
                }
                LayoutKind::Music => {
                    moved |= current.music.x != layout.x
                        || current.music.y != layout.y
                        || current.music.width != layout.width
                        || current.music.height != layout.height
                        || current.music.monitor_id != layout.monitor_id;
                    current.music.x = layout.x;
                    current.music.y = layout.y;
                    current.music.width = layout.width;
                    current.music.height = layout.height;
                    current.music.monitor_id = layout.monitor_id.clone();
                }
            }
            // 坐标没变就不算修改：否则重试落盘会把 revision 一直往上推
            changed |= moved;
        }

        validate(current)?;
        Ok(changed)
    }
}

/// 应用后的返回值：调用方据此知道「是否落盘」，而不是只看 Ok(())。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSave {
    pub revision: u64,
    pub settings: AppSettings,
    /// false 表示内存已生效但磁盘写入失败，`error` 给出原因，可 `retry` 重试
    pub persisted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsStatus {
    pub revision: u64,
    /// 最后一次成功落盘的 revision；落后于 revision 即存在未保存改动
    pub disk_revision: u64,
    pub dirty: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_warning: Option<String>,
}

struct Inner {
    revision: u64,
    disk_revision: u64,
    settings: AppSettings,
    dirty: bool,
    last_error: Option<String>,
}

struct Target {
    path: Option<PathBuf>,
    persist: Option<PersistFn>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            revision: 0,
            disk_revision: 0,
            settings: AppSettings::default(),
            dirty: false,
            last_error: None,
        }
    }
}

pub struct SettingsStore {
    inner: Mutex<Inner>,
    target: Mutex<Target>,
    load_warning: Mutex<Option<String>>,
    tmp_seq: AtomicU64,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self::unattached()
    }
}

impl SettingsStore {
    /// 还没有绑定文件：读写内存默认值，写盘为 no-op。
    /// 启动早期（`manage` 早于 `setup`）读到的就是这个，`attach` 之后才是真实设置。
    pub fn unattached() -> Self {
        Self::with_target(Target {
            path: None,
            persist: None,
        })
    }

    /// 测试用：注入写入器，模拟磁盘失败/恢复。
    #[cfg(test)]
    pub fn with_writer(persist: PersistFn) -> Self {
        Self::with_target(Target {
            path: None,
            persist: Some(persist),
        })
    }

    fn with_target(target: Target) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            target: Mutex::new(target),
            load_warning: Mutex::new(None),
            tmp_seq: AtomicU64::new(0),
        }
    }

    /// 绑定设置文件并读取。损坏时备份原文件、回默认值，并留下 `loadWarning`。
    pub fn attach(&self, path: PathBuf) {
        let mut loaded = AppSettings::default();
        let mut warning = None;

        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<AppSettings>(&raw) {
                Ok(settings) => loaded = settings,
                Err(e) => {
                    let backup = backup_corrupt(&path);
                    warning = Some(match backup {
                        Some(dest) => format!(
                            "设置文件无法解析（{e}），原文件已备份为 {}，本次使用默认值",
                            dest.display()
                        ),
                        None => format!("设置文件无法解析（{e}），且备份失败；本次使用默认值，未覆盖原文件"),
                    });
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                warning = Some(format!("读取设置失败：{e}，本次使用默认值，未覆盖原文件"));
            }
        }

        if let Ok(mut inner) = self.inner.lock() {
            inner.settings = loaded;
            inner.revision = 0;
            inner.disk_revision = 0;
            inner.dirty = false;
            inner.last_error = None;
        }
        if let Ok(mut slot) = self.load_warning.lock() {
            *slot = warning.clone();
        }
        if let Some(w) = warning {
            log::warn!("{w}");
        }
        if let Ok(mut target) = self.target.lock() {
            target.path = Some(path);
        }
    }

    pub fn settings(&self) -> AppSettings {
        self.inner
            .lock()
            .map(|inner| inner.settings.clone())
            .unwrap_or_default()
    }

    pub fn status(&self) -> SettingsStatus {
        let inner = self.inner.lock();
        let (revision, disk_revision, dirty, last_error) = match inner.as_ref() {
            Ok(i) => (i.revision, i.disk_revision, i.dirty, i.last_error.clone()),
            Err(_) => (0, 0, false, Some("设置锁不可用".to_string())),
        };
        let load_warning = self.load_warning.lock().ok().and_then(|w| w.clone());
        SettingsStatus {
            revision,
            disk_revision,
            dirty,
            last_error,
            load_warning,
        }
    }

    /// 唯一写入入口：串行合并 → 校验 → 提交内存 → 落盘 → 返回 revision。
    ///
    /// 校验失败返回 Err，内存不变（不会出现「非法值先进内存」）。
    /// 落盘失败返回 Ok 但 `persisted=false`：内存已生效，调用方必须显示错误。
    pub fn apply(&self, patch: SettingsPatch) -> Result<SettingsSave, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "设置锁不可用，本次修改未生效".to_string())?;

        let mut next = inner.settings.clone();
        let changed = patch.apply_to(&mut next)?;
        if changed {
            inner.settings = next;
            inner.revision += 1;
        } else if !inner.dirty {
            // 完全没变、也没有欠账：直接返回当前快照，不产生新 revision
            return Ok(self.save_of(&inner));
        }
        // 走到这里要么有改动，要么上次落盘失败需要借这次机会重试
        let revision = inner.revision;
        let settings = inner.settings.clone();

        // 停在锁内落盘：保证磁盘顺序与 revision 顺序一致，
        // 否则两个写者并发写盘时，旧快照可能后落盘覆盖新快照。
        match self.persist(&settings) {
            Ok(()) => {
                inner.dirty = false;
                inner.disk_revision = revision;
                inner.last_error = None;
            }
            Err(e) => {
                inner.dirty = true;
                inner.last_error = Some(e.clone());
                log::warn!("设置落盘失败（revision={revision}）：{e}，已标记为待重试");
            }
        }

        Ok(SettingsSave {
            revision,
            settings,
            persisted: !inner.dirty,
            error: inner.last_error.clone(),
        })
    }

    /// 重试未落盘的改动（UI 的「重试保存」入口）。
    pub fn retry(&self) -> SettingsSave {
        let mut inner = match self.inner.lock() {
            Ok(inner) => inner,
            Err(_) => {
                return SettingsSave {
                    revision: 0,
                    settings: AppSettings::default(),
                    persisted: false,
                    error: Some("设置锁不可用".to_string()),
                }
            }
        };

        if !inner.dirty {
            return self.save_of(&inner);
        }

        let revision = inner.revision;
        let settings = inner.settings.clone();
        match self.persist(&settings) {
            Ok(()) => {
                inner.dirty = false;
                inner.disk_revision = revision;
                inner.last_error = None;
            }
            Err(e) => {
                inner.last_error = Some(e.clone());
                log::warn!("设置重试落盘仍失败：{e}");
            }
        }
        SettingsSave {
            revision,
            settings,
            persisted: !inner.dirty,
            error: inner.last_error.clone(),
        }
    }

    fn save_of(&self, inner: &Inner) -> SettingsSave {
        SettingsSave {
            revision: inner.revision,
            settings: inner.settings.clone(),
            persisted: !inner.dirty,
            error: inner.last_error.clone(),
        }
    }

    fn persist(&self, settings: &AppSettings) -> Result<(), String> {
        let target = self
            .target
            .lock()
            .map_err(|_| "设置目标锁不可用".to_string())?;

        if let Some(writer) = &target.persist {
            return writer(settings);
        }
        let Some(path) = &target.path else {
            // 还没 attach（启动极早期）：不算失败，也不能算已落盘。
            return Err("设置文件尚未就绪".to_string());
        };

        let seq = self.tmp_seq.fetch_add(1, Ordering::SeqCst);
        write_atomic(path, settings, seq)
    }
}

/// 先写唯一临时文件再原子替换。
/// 唯一性由 pid + 进程内序号保证：并发的两次写入不会互相截断同一个 tmp。
fn write_atomic(path: &Path, settings: &AppSettings, seq: u64) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("无法创建设置目录：{e}"))?;
    }
    let raw = serde_json::to_string_pretty(settings).map_err(|e| format!("序列化失败：{e}"))?;
    let tmp = path.with_file_name(format!(
        "{}.{}-{seq}.tmp",
        path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "settings.json".into()),
        std::process::id()
    ));

    std::fs::write(&tmp, raw).map_err(|e| format!("写入临时设置失败：{e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换设置文件失败：{e}")
    })
}

/// 损坏文件另存一份可检查副本；不覆盖、不删除原文件。
fn backup_corrupt(path: &Path) -> Option<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dest = path.with_file_name(format!("settings.corrupt-{stamp}.json"));
    match std::fs::copy(path, &dest) {
        Ok(_) => Some(dest),
        Err(e) => {
            log::warn!("备份损坏设置失败：{e}");
            None
        }
    }
}

/// 服务端校验：非法值在进内存之前就被拒绝。
fn validate(settings: &AppSettings) -> Result<(), String> {
    let finite = |v: f64| v.is_finite();

    if !finite(settings.pet.scale) || !(0.7..=1.4).contains(&settings.pet.scale) {
        return Err(format!("桌宠缩放必须在 0.7–1.4 之间，收到 {}", settings.pet.scale));
    }
    for (label, w, h) in [
        ("主面板", settings.main_panel.width, settings.main_panel.height),
        ("音乐组件", settings.music.width, settings.music.height),
    ] {
        if !finite(w) || !finite(h) || w < 80.0 || h < 80.0 || w > 10_000.0 || h > 10_000.0 {
            return Err(format!("{label}尺寸不合法：{w}×{h}"));
        }
    }
    for (label, x, y) in [
        ("主面板", settings.main_panel.x, settings.main_panel.y),
        ("桌宠", settings.pet.x, settings.pet.y),
        ("音乐组件", settings.music.x, settings.music.y),
    ] {
        if !finite(x) || !finite(y) || x.abs() > 100_000.0 || y.abs() > 100_000.0 {
            return Err(format!("{label}坐标不合法：({x}, {y})"));
        }
    }
    if settings.shortcut.chars().count() > 64 {
        return Err("快捷键字符串过长".to_string());
    }
    if settings.nickname.chars().count() > 32 {
        return Err("昵称最多 32 个字符".to_string());
    }
    // 人设进每一次请求的系统提示：太长会挤掉 4K 上下文里给回复的空间
    if settings.persona.chars().count() > 600 {
        return Err("她的性格最多写 600 个字".to_string());
    }
    if settings.city.chars().count() > 40 {
        return Err("城市名太长".to_string());
    }

    let lm = &settings.lm_studio;
    crate::services::lm_studio::ensure_local(&lm.endpoint).map_err(|e| e.to_string())?;
    if !(256..=65_536).contains(&lm.context_length) {
        return Err(format!("上下文长度超出范围：{}", lm.context_length));
    }
    if !finite(lm.gpu_offload) || !(0.0..=1.0).contains(&lm.gpu_offload) {
        return Err(format!("GPU 卸载比例必须在 0–1 之间：{}", lm.gpu_offload));
    }
    if lm.ttl_seconds > 86_400 {
        return Err("模型 TTL 最多 24 小时".to_string());
    }
    if !(1_000..=600_000).contains(&lm.timeout_ms) {
        return Err(format!("推理超时超出范围（1s–10min）：{}", lm.timeout_ms));
    }
    if !(64..=8_192).contains(&lm.max_tokens) {
        return Err(format!("最大 token 数超出范围（64–8192）：{}", lm.max_tokens));
    }
    if !(1..=100).contains(&settings.everything.default_limit) {
        return Err("搜索结果默认条数必须在 1–100 之间".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("qdc-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        dir
    }

    fn failing_store(flag: Arc<AtomicBool>) -> SettingsStore {
        SettingsStore::with_writer(Arc::new(move |_| {
            if flag.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("磁盘已满（测试注入）".to_string())
            }
        }))
    }

    #[test]
    fn panel_save_does_not_own_layout_or_game_mode() {
        let store = SettingsStore::with_writer(Arc::new(|_| Ok(())));
        // 后端先记录一次真实拖动与游戏模式
        store
            .apply(SettingsPatch::layout(LayoutPatch {
                kind: LayoutKind::Pet,
                x: 1200.0,
                y: 340.0,
                width: 330.0,
                height: 570.0,
                monitor_id: Some("D2".into()),
            }))
            .unwrap();
        store.apply(SettingsPatch::game_manual(true)).unwrap();
        let current = store.settings();
        assert_eq!(current.pet.x, 1200.0);

        // 面板拿着**过期副本**提交：坐标和游戏模式都必须是旧的
        let mut stale = current.clone();
        stale.pet.x = 10.0;
        stale.pet.y = 10.0;
        stale.game_mode.manual = false;
        stale.nickname = "新昵称".into();
        let saved = store
            .apply(SettingsPatch {
                full: Some(stale),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(saved.settings.pet.x, 1200.0, "面板不能把新坐标改回去");
        assert_eq!(saved.settings.pet.monitor_id.as_deref(), Some("D2"));
        assert!(saved.settings.game_mode.manual, "面板不能关掉游戏模式");
        assert_eq!(saved.settings.nickname, "新昵称", "面板拥有的字段要生效");
    }

    #[test]
    fn old_settings_without_reduce_motion_loads_with_motion_on() {
        // 新增字段不能把旧用户的动效关掉：缺字段必须落到 false（保留动效）。
        let json = serde_json::json!({
            "schemaVersion": 1,
            "shortcut": "Ctrl+Alt+Space",
            "micEnabled": true,
            "nickname": "朋友"
        });
        let settings: crate::models::AppSettings = serde_json::from_value(json).expect("旧设置应可读");
        assert!(!settings.reduce_motion, "缺字段时默认保留动效");
        assert_eq!(settings.shortcut, "Ctrl+Alt+Space", "其余字段照常读取");
    }

    #[test]
    fn revision_increases_only_on_real_change() {
        let store = SettingsStore::with_writer(Arc::new(|_| Ok(())));
        let first = store.apply(SettingsPatch::pet_visible(false)).unwrap();
        assert_eq!(first.revision, 1);
        // 同值再写一次：不产生新 revision，避免无意义广播
        let second = store.apply(SettingsPatch::pet_visible(false)).unwrap();
        assert_eq!(second.revision, 1);
        let third = store.apply(SettingsPatch::pet_visible(true)).unwrap();
        assert_eq!(third.revision, 2);
    }

    #[test]
    fn invalid_values_are_rejected_before_memory_changes() {
        let store = SettingsStore::with_writer(Arc::new(|_| Ok(())));
        let mut bad = store.settings();
        bad.pet.scale = 9.0;
        let err = store
            .apply(SettingsPatch {
                full: Some(bad),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("缩放"), "{err}");
        assert_eq!(store.settings().pet.scale, 1.0, "非法值不能进内存");
        assert_eq!(store.status().revision, 0);
    }

    #[test]
    fn remote_endpoint_is_rejected() {
        let store = SettingsStore::with_writer(Arc::new(|_| Ok(())));
        let mut bad = store.settings();
        bad.lm_studio.endpoint = "http://192.168.0.9:1234/v1".into();
        assert!(store
            .apply(SettingsPatch {
                full: Some(bad),
                ..Default::default()
            })
            .is_err());
        // userinfo 绕过也要挡住
        let mut bypass = store.settings();
        bypass.lm_studio.endpoint = "http://127.0.0.1:1234@evil.invalid/v1".into();
        assert!(store
            .apply(SettingsPatch {
                full: Some(bypass),
                ..Default::default()
            })
            .is_err());
    }

    #[test]
    fn write_failure_keeps_change_and_can_retry() {
        let flag = Arc::new(AtomicBool::new(false));
        let store = failing_store(flag.clone());

        let saved = store.apply(SettingsPatch::music_visible(false)).unwrap();
        assert!(!saved.persisted);
        assert_eq!(saved.revision, 1);
        assert!(saved.error.as_deref().unwrap_or("").contains("磁盘已满"));
        // 内存已经生效，且状态可见
        assert!(!store.settings().music.visible);
        let status = store.status();
        assert!(status.dirty);
        assert_eq!(status.revision, 1);
        assert_eq!(status.disk_revision, 0);

        // 磁盘恢复后 retry 成功，dirty 清掉、diskRevision 追上
        flag.store(true, Ordering::SeqCst);
        let retried = store.retry();
        assert!(retried.persisted, "{:?}", retried.error);
        let status = store.status();
        assert!(!status.dirty);
        assert_eq!(status.disk_revision, 1);
    }

    #[test]
    fn concurrent_patches_keep_every_field() {
        // 旧实现里布局、托盘、设置面板各写整对象，字段会互相覆盖。
        // 这里三个线程改**互不重叠**的字段，最终三者都必须留下。
        let store = Arc::new(SettingsStore::with_writer(Arc::new(|_| Ok(()))));
        let mut handles = Vec::new();

        let s = store.clone();
        handles.push(std::thread::spawn(move || {
            s.apply(SettingsPatch::layout(LayoutPatch {
                kind: LayoutKind::Music,
                x: 700.0,
                y: 260.0,
                width: 360.0,
                height: 130.0,
                monitor_id: None,
            }))
            .unwrap();
        }));

        let s = store.clone();
        handles.push(std::thread::spawn(move || {
            s.apply(SettingsPatch::pet_visible(false)).unwrap();
        }));

        let s = store.clone();
        handles.push(std::thread::spawn(move || {
            s.apply(SettingsPatch::shortcut("Ctrl+Alt+1")).unwrap();
        }));

        for h in handles {
            h.join().unwrap();
        }

        let settings = store.settings();
        assert_eq!(settings.music.x, 700.0, "布局不能被其它写者覆盖");
        assert!(!settings.pet.visible, "显隐修改不能被其它写者覆盖");
        assert_eq!(settings.shortcut, "Ctrl+Alt+1");
        assert_eq!(store.status().revision, 3, "三次真实修改 = 三次 revision");
    }

    #[test]
    fn attach_backs_up_corrupt_file_and_keeps_warning() {
        let dir = temp_dir("corrupt");
        let path = dir.join("settings.json");
        std::fs::write(&path, "{ 这不是 JSON").unwrap();

        let store = SettingsStore::with_writer(Arc::new(|_| Ok(())));
        store.attach(path.clone());

        assert_eq!(store.settings().nickname, "朋友", "回默认值");
        let status = store.status();
        let warning = status.load_warning.unwrap_or_default();
        assert!(warning.contains("备份"), "{warning}");
        // 原文件保留，且另有一份可检查副本
        assert!(path.is_file(), "损坏的原文件不能被删掉");
        let backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("settings.corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1);
    }

    #[test]
    fn attach_roundtrips_and_writes_unique_tmp() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("settings.json");
        std::fs::write(&path, serde_json::to_string(&AppSettings::default()).unwrap()).unwrap();

        let store = SettingsStore::unattached();
        store.attach(path.clone());
        store.apply(SettingsPatch::music_visible(false)).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        let parsed: AppSettings = serde_json::from_str(&raw).unwrap();
        assert!(!parsed.music.visible);

        // 只留一个设置文件，没有临时文件残留
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件必须被 rename 掉");
    }
}
