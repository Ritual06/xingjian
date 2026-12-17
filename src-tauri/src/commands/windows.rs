use std::time::Instant;

use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

use crate::layout::{self, Area, Slot};
use crate::models::AppSettings;
use crate::pet_hit::HitShape;
use crate::settings::{LayoutKind, LayoutPatch, SettingsPatch, SettingsSave};
use crate::state::AppState;

/// 最小尺寸：比这更小的窗口控件会挤在一起，用户也点不到调整柄
const MAIN_MIN: (f64, f64) = (440.0, 580.0);

/// 受「游戏模式」抑制的浮窗。改版后只剩舞台窗口（label 仍叫 `pet`）：
/// 桌宠、对话框、星盘、唱片挂件都画在它里面。主面板（信笺本）**不在**其中：
/// 用户必须始终有一个能点的入口去关掉游戏模式，否则窗口全隐藏就找不回来了。
const FLOATING: [&str; 1] = ["pet"];

/// 一次最多接受多少个命中形状：正常不超过二十个，上限只为挡住坏数据
const MAX_HIT_SHAPES: usize = 64;

fn to_err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn window(app: &AppHandle, kind: &str) -> Result<WebviewWindow, String> {
    app.get_webview_window(kind)
        .ok_or_else(|| format!("窗口不存在：{kind}"))
}

pub fn settings_of(app: &AppHandle) -> AppSettings {
    app.state::<AppState>().settings.settings()
}

/// 期望显隐的唯一求值函数（Q04）。
///
/// 所有入口——设置面板、星盘、托盘、`show_window`、全局快捷键——都必须问它，
/// 不允许某条路径直接 `win.show()` 绕过游戏模式。
///
/// 规则：
/// - `pet`（舞台窗口）：不在游戏模式就显示。「隐藏桌宠」这个偏好（`pet.visible`）
///   只让**人物**不画出来，窗口照常存在：按快捷键时对话框要能带着小头像出现在屏幕下方；
/// - `main`：永远允许显式唤出，是模式中的唯一出口。
pub fn effective_visible_with(settings: &AppSettings, kind: &str) -> bool {
    let game = settings.game_mode.manual;
    match kind {
        "pet" => !game,
        _ => true,
    }
}

pub fn effective_visible(app: &AppHandle, kind: &str) -> bool {
    kind != "pet" || !crate::state::game_mode_active(app)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StartupWindowPolicy {
    visible: bool,
    focus: bool,
}

/// 启动时只有舞台窗口出现（不夺焦）；信笺本平时不出现，从星盘或托盘打开。
fn startup_window_policy(settings: &AppSettings, kind: &str) -> Option<StartupWindowPolicy> {
    match kind {
        "main" => Some(StartupWindowPolicy {
            visible: false,
            focus: false,
        }),
        "pet" => Some(StartupWindowPolicy {
            visible: effective_visible_with(settings, kind),
            focus: false,
        }),
        _ => None,
    }
}

fn restore_startup_visibility(app: &AppHandle, settings: &AppSettings, kind: &str) {
    let Some(policy) = startup_window_policy(settings, kind) else {
        return;
    };
    let win = match window(app, kind) {
        Ok(win) => win,
        Err(error) => {
            log::warn!("启动时无法恢复窗口 {kind} 的显隐：{error}");
            return;
        }
    };

    if policy.visible && effective_visible(app, kind) {
        if let Err(error) = win.show() {
            log::warn!("启动时显示窗口 {kind} 失败：{error}");
        }
        if policy.focus {
            if let Err(error) = win.set_focus() {
                log::warn!("启动时激活窗口 {kind} 失败：{error}");
            }
        }
    } else if let Err(error) = win.hide() {
        log::warn!("启动时隐藏窗口 {kind} 失败：{error}");
    }
}

/// 设置变更的唯一广播：带 revision，其他窗口据此判断自己是否过期。
pub fn broadcast_settings(app: &AppHandle, save: &SettingsSave) {
    let _ = app.emit(
        "settings/changed",
        serde_json::json!({ "revision": save.revision, "settings": save.settings }),
    );
}

/// 把设置写入的结果如实反映给调用方：内存已生效但没落盘时不能只说「成功」。
fn warn_if_not_persisted(save: &SettingsSave, action: &str) {
    if !save.persisted {
        log::warn!(
            "{action}：内存已生效但未写入磁盘（revision={}）：{}",
            save.revision,
            save.error.clone().unwrap_or_default()
        );
    }
}

/// 真正操作窗口显隐（不读设置、不写设置）
fn apply_visibility(app: &AppHandle, kind: &str, visible: bool) {
    if let Ok(win) = window(app, kind) {
        if visible {
            show_window_now(app, &win, kind);
        } else {
            let _ = win.hide();
        }
    }
}

/// 让某个窗口对齐「期望显隐」。这是唯一允许改变实际显隐的薄弱层。
pub fn sync_window(app: &AppHandle, kind: &str) {
    let want = effective_visible(app, kind);
    let win = match window(app, kind) {
        Ok(win) => win,
        Err(e) => {
            log::warn!("{e}");
            return;
        }
    };
    let actual = win.is_visible().unwrap_or(false);
    if want != actual {
        apply_visibility(app, kind, want);
        log::info!("窗口 {kind} 同步显隐：{actual} → {want}");
    }
}

/// 切换显示/隐藏。
///
/// - pet：切换的是「人物是否画出来」这个**偏好**（走单写者），不是直接动窗口；
/// - 其它窗口：先求值，游戏模式中直接忽略。
pub fn toggle_window_impl(app: &AppHandle, kind: &str) {
    match kind {
        "pet" => {
            let want = !settings_of(app).pet.visible;
            set_visible_impl(app, kind, want);
        }
        _ => {
            if !effective_visible(app, kind) {
                log::info!("游戏模式中不切换浮窗 {kind}");
                return;
            }
            let Ok(win) = window(app, kind) else {
                log::warn!("尝试切换不存在的窗口：{kind}");
                return;
            };
            let visible = win.is_visible().unwrap_or(false);
            if visible {
                let _ = win.hide();
            } else {
                show_window_now(app, &win, kind);
            }
        }
    }
}

/// 显式显示某个窗口：同样要过 `effective_visible`。
/// 被游戏模式抑制时**静默忽略**（返回 Ok）：前端不该把「模式中不弹窗」当成指令失败。
pub fn show_window_impl(app: &AppHandle, kind: &str) {
    if !effective_visible(app, kind) {
        log::info!("游戏模式中不显示浮窗 {kind}");
        return;
    }
    if let Ok(win) = window(app, kind) {
        show_window_now(app, &win, kind);
    }
}

#[tauri::command]
pub fn show_window(app: AppHandle, kind: String) -> Result<(), String> {
    show_window_impl(&app, &kind);
    Ok(())
}

#[tauri::command]
pub fn hide_window(app: AppHandle, kind: String) -> Result<(), String> {
    // 舞台窗口不能被前端直接藏掉：要让人物消失走 `set_window_visible`（偏好），要整窗隐藏走游戏模式
    if kind == "pet" {
        return Err("舞台窗口不能直接隐藏：隐藏桌宠请用 set_window_visible".into());
    }
    apply_visibility(&app, &kind, false);
    Ok(())
}

#[tauri::command]
pub fn toggle_window(app: AppHandle, kind: String) -> Result<(), String> {
    toggle_window_impl(&app, &kind);
    Ok(())
}

/// 关闭 = 隐藏。对 pet 还要**记住偏好**，否则下一次任何同步都会把她弹回来。
#[tauri::command]
pub fn close_window(app: AppHandle, kind: String) -> Result<(), String> {
    match kind.as_str() {
        "pet" => set_visible_impl(&app, &kind, false),
        _ => apply_visibility(&app, &kind, false),
    }
    Ok(())
}

/// 托盘「退出」与星盘「退出」共用：先把未落盘的布局刷掉再退出。
#[tauri::command]
pub fn quit_app(app: AppHandle) {
    log::info!("用户请求退出");
    flush_pending_layout(&app, true);
    app.exit(0);
}

#[tauri::command]
pub fn set_always_on_top(app: AppHandle, kind: String, value: bool) -> Result<(), String> {
    window(&app, &kind)?.set_always_on_top(value).map_err(to_err)
}

/// 幂等的显隐**偏好**设置：写单写者 → 广播（舞台页面据此画或不画人物）。
///
/// 托盘、星盘、设置面板都必须走这一条。
pub fn set_visible_impl(app: &AppHandle, kind: &str, visible: bool) {
    if kind != "pet" {
        // 没有持久偏好的窗口只能直接显隐（仍要过游戏模式判断）
        if effective_visible(app, kind) {
            apply_visibility(app, kind, visible);
        }
        return;
    }

    let store = &app.state::<AppState>().settings;
    match store.apply(SettingsPatch::pet_visible(visible)) {
        Ok(save) => {
            warn_if_not_persisted(&save, "保存桌宠可见性");
            broadcast_settings(app, &save);
            sync_window(app, kind);
            log::info!("桌宠可见性偏好：{visible}（revision={}）", save.revision);
        }
        Err(e) => log::error!("保存桌宠可见性失败：{e}"),
    }
}

/// 托盘用：按**偏好**取反。
/// 不能按窗口实际状态取反：游戏模式中窗口总是隐藏的，取反会得到「始终显示」。
pub fn toggle_visible_persisted(app: &AppHandle, kind: &str) {
    let current = match kind {
        "pet" => settings_of(app).pet.visible,
        _ => window(app, kind)
            .and_then(|w| w.is_visible().map_err(|e| e.to_string()))
            .unwrap_or(false),
    };
    set_visible_impl(app, kind, !current);
}

/// 只有 `pet`（舞台窗口）有持久化的可见性偏好；其余窗口一律拒绝。
fn ensure_persisted_visibility_kind(kind: &str) -> Result<(), String> {
    if kind != "pet" {
        return Err(format!("该窗口没有持久化可见性：{kind}"));
    }
    Ok(())
}

#[tauri::command]
pub fn set_window_visible(app: AppHandle, kind: String, visible: bool) -> Result<(), String> {
    ensure_persisted_visibility_kind(&kind)?;
    set_visible_impl(&app, &kind, visible);
    Ok(())
}

/// 设置整体保存后对齐窗口：全部走求值函数，不做「按设置直接 show」。
pub fn apply_settings_visibility(app: &AppHandle) {
    if let Ok(win) = window(app, "pet") {
        let _ = win.set_always_on_top(settings_of(app).pet.always_on_top);
    }
    sync_window(app, "pet");
}

#[tauri::command]
pub fn start_window_drag(app: AppHandle, kind: String) -> Result<(), String> {
    // 舞台窗口铺满工作区，不能整窗拖走；桌宠在窗口里面自己挪
    if kind == "pet" {
        return Err("舞台窗口不支持拖动".into());
    }
    window(&app, &kind)?.start_dragging().map_err(to_err)
}

#[tauri::command]
pub fn set_pet_live2d(window: tauri::WebviewWindow, active: bool) -> Result<(), String> {
    if !cfg!(debug_assertions) || window.label() != "pet" {
        return Err("Live2D 预览仅在开发版桌宠窗口可用".into());
    }
    window
        .state::<AppState>()
        .pet_live2d
        .store(active, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

#[tauri::command]
pub fn set_game_mode(app: AppHandle, on: bool) -> Result<(), String> {
    apply_game_mode(&app, on);
    Ok(())
}

/// 游戏模式状态机（Q04）。
///
/// 进入：舞台窗口整窗隐藏（主面板保留），模型与语音让出显存。
/// 退出：舞台窗口回来；人物画不画仍看**最新的显式偏好**（`pet.visible`）。
pub fn apply_game_mode(app: &AppHandle, on: bool) {
    let state = app.state::<AppState>();
    let store = &state.settings;

    match store.apply(SettingsPatch::game_manual(on)) {
        Ok(save) => {
            warn_if_not_persisted(&save, "保存游戏模式");
            broadcast_settings(app, &save);
        }
        Err(e) => {
            log::error!("保存游戏模式失败：{e}");
            return;
        }
    }

    sync_game_mode(app);
}

pub(crate) fn sync_game_mode(app: &AppHandle) {
    let on = crate::state::game_mode_active(app);
    if on {
        let state = app.state::<AppState>();
        state.tts.stop();
        state.tts.gsv.unload();
        state.llm.stop();
    }
    for kind in FLOATING {
        apply_visibility(app, kind, !on);
    }

    let _ = app.emit("game-mode/changed", on);
    log::info!("游戏模式：{on}");
}

// ---------------- 显示器与落位 ----------------

/// 当前所有显示器的工作区（已扣除任务栏），物理坐标 + 各自缩放比
fn monitors(app: &AppHandle) -> Vec<Area> {
    let list = app.available_monitors().unwrap_or_default();
    let areas: Vec<Area> = list
        .iter()
        .map(|m| {
            let wa = m.work_area();
            Area::new(
                m.name().cloned(),
                wa.position.x as f64,
                wa.position.y as f64,
                wa.size.width as f64,
                wa.size.height as f64,
                m.scale_factor(),
            )
        })
        .collect();

    if areas.is_empty() {
        // 拿不到显示器信息时退回 1080p 假设，至少保证窗口在 (0,0) 可见
        return vec![Area::new(None, 0.0, 0.0, 1920.0, 1040.0, 1.0)];
    }
    areas
}

fn primary_index(app: &AppHandle, areas: &[Area]) -> usize {
    let name = app
        .primary_monitor()
        .ok()
        .flatten()
        .and_then(|m| m.name().cloned());
    match name {
        Some(n) => areas
            .iter()
            .position(|a| a.name.as_deref() == Some(n.as_str()))
            .unwrap_or(0),
        None => 0,
    }
}

fn place(win: &WebviewWindow, area: &Area, slot: &Slot) {
    let (px, py) = area.local_to_physical(slot.local_x, slot.local_y);
    let position = PhysicalPosition::new(px.round() as i32, py.round() as i32);
    let _ = win.set_position(position);
    let size = LogicalSize::new(slot.w, slot.h);
    let _ = win.set_size(size);
}

// ---------------- 舞台窗口 ----------------

/// 舞台落在哪个显示器：记住的显示器还在就用它，否则回主屏。
/// 纯函数：多屏组合靠单测钉住。
fn stage_area_index(areas: &[Area], monitor_id: Option<&str>, primary: usize) -> usize {
    monitor_id
        .and_then(|name| areas.iter().position(|a| a.name.as_deref() == Some(name)))
        .unwrap_or_else(|| primary.min(areas.len().saturating_sub(1)))
}

/// 舞台窗口的物理矩形：铺满工作区，但**底边收 1 个物理像素**。
/// 任务栏自动隐藏时工作区等于整块屏幕，一个盖满全屏的置顶窗口会被系统当成「全屏应用」
/// （通知被静音、任务栏唤不出来）；少一个像素就不算。
fn stage_rect(area: &Area) -> (i32, i32, u32, u32) {
    (
        area.phys_x.round() as i32,
        area.phys_y.round() as i32,
        area.phys_w.round().max(1.0) as u32,
        (area.phys_h.round() - 1.0).max(1.0) as u32,
    )
}

/// 给前端的舞台信息：尺寸是逻辑像素（与页面 CSS px 一致）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageInfo {
    pub width: f64,
    pub height: f64,
    pub monitor_id: Option<String>,
    pub monitor_count: usize,
}

fn stage_info_of(areas: &[Area], index: usize) -> StageInfo {
    let area = &areas[index];
    let (_, _, w, h) = stage_rect(area);
    StageInfo {
        width: w as f64 / area.scale,
        height: h as f64 / area.scale,
        monitor_id: area.name.clone(),
        monitor_count: areas.len(),
    }
}

/// 把舞台窗口铺到它该在的显示器上。启动、退出游戏模式、唤起、换显示器时都会调：
/// 分辨率或任务栏变了，下一次这些时刻就会对齐。
fn fit_stage(app: &AppHandle) -> Option<StageInfo> {
    let win = window(app, "pet").ok()?;
    let areas = monitors(app);
    let primary = primary_index(app, &areas);
    let settings = settings_of(app);
    let index = stage_area_index(&areas, settings.pet.monitor_id.as_deref(), primary);
    let (x, y, w, h) = stage_rect(&areas[index]);
    // 先定位再设尺寸，都用物理值：跨 DPI 移动时不会因为窗口当前缩放比而漂移
    if let Err(error) = win.set_position(PhysicalPosition::new(x, y)) {
        log::warn!("舞台窗口定位失败：{error}");
    }
    if let Err(error) = win.set_size(PhysicalSize::new(w, h)) {
        log::warn!("舞台窗口设尺寸失败：{error}");
    }
    log::info!(
        "舞台铺到显示器 #{index}：物理 {w}×{h} @ ({x},{y})，显示器缩放 {:.2}，窗口缩放 {:.2}",
        areas[index].scale,
        win.scale_factor().unwrap_or(0.0)
    );
    Some(stage_info_of(&areas, index))
}

/// 窗口缩放比变了（挪到另一种 DPI 的显示器上）之后再铺一次。
///
/// 实测（2026-11-14，主屏 150% + 右屏）：窗口在主屏创建、隐藏着挪到右屏时，WebView 仍按旧缩放比排版，
/// 页面以为自己有 2560 CSS px 宽，画面整体缩小错位，命中测试也跟着错。缩放比事件到达时窗口已经
/// 认了新显示器，此时重设一次位置和尺寸，WebView 才按新的缩放比重排。
pub fn refit_stage(app: &AppHandle) {
    if app.state::<AppState>().layout_ready.load(std::sync::atomic::Ordering::SeqCst) {
        fit_stage(app);
    }
}

#[tauri::command]
pub fn stage_info(app: AppHandle) -> Result<StageInfo, String> {
    let areas = monitors(&app);
    let primary = primary_index(&app, &areas);
    let settings = settings_of(&app);
    let index = stage_area_index(&areas, settings.pet.monitor_id.as_deref(), primary);
    Ok(stage_info_of(&areas, index))
}

/// 把舞台挪到下一块显示器。桌宠在新屏上的位置回默认（旧坐标在另一块屏上没有意义）。
#[tauri::command]
pub fn stage_next_monitor(app: AppHandle) -> Result<StageInfo, String> {
    let areas = monitors(&app);
    if areas.len() < 2 {
        return Err("只有一块显示器".into());
    }
    let primary = primary_index(&app, &areas);
    let settings = settings_of(&app);
    let current = stage_area_index(&areas, settings.pet.monitor_id.as_deref(), primary);
    let next = (current + 1) % areas.len();
    save_layout_values(
        &app,
        "pet",
        layout::UNSET,
        layout::UNSET,
        0.0,
        0.0,
        areas[next].name.clone(),
    )?;
    let info = fit_stage(&app).ok_or_else(|| "舞台窗口不存在".to_string())?;
    let _ = app.emit("stage/moved", &info);
    Ok(info)
}

fn stage_drop_position(
    area: &Area,
    cursor: PhysicalPosition<f64>,
    grab: [f64; 2],
    size: [f64; 2],
) -> [f64; 2] {
    let (x, y, w, h) = stage_rect(area);
    [
        ((cursor.x - f64::from(x)) / area.scale - grab[0])
            .clamp(0.0, (f64::from(w) / area.scale - size[0]).max(0.0)),
        ((cursor.y - f64::from(y)) / area.scale - grab[1])
            .clamp(0.0, (f64::from(h) / area.scale - size[1]).max(0.0)),
    ]
}

/// 松手时按系统光标的物理坐标落在目标屏，坐标按目标屏 DPI 换算。
#[tauri::command]
pub fn stage_drop_pet(app: AppHandle, grab_x: f64, grab_y: f64, width: f64, height: f64) -> Result<Option<[f64; 2]>, String> {
    if ![grab_x, grab_y, width, height].into_iter().all(f64::is_finite)
        || width <= 0.0 || height <= 0.0
    {
        return Err("桌宠拖动坐标无效".into());
    }
    let cursor = app.cursor_position().map_err(to_err)?;
    let areas = monitors(&app);
    let primary = primary_index(&app, &areas);
    let settings = settings_of(&app);
    let current = stage_area_index(&areas, settings.pet.monitor_id.as_deref(), primary);
    let Some((index, area)) = areas.iter().enumerate().find(|(_, area)| {
        let (x, y, w, h) = stage_rect(area);
        cursor.x >= f64::from(x) && cursor.x < f64::from(x) + f64::from(w)
            && cursor.y >= f64::from(y) && cursor.y < f64::from(y) + f64::from(h)
    }) else {
        return Ok(None);
    };
    if index == current {
        return Ok(None);
    }
    let [left, top] = stage_drop_position(area, cursor, [grab_x, grab_y], [width, height]);
    save_layout_values(&app, "pet", left, top, width, height, area.name.clone())?;
    fit_stage(&app).ok_or_else(|| "舞台窗口不存在".to_string())?;
    Ok(Some([left, top]))
}

/// 前端上报此刻可点的形状；其余区域由 `pet_hit` 设为点击穿透。
#[tauri::command]
pub fn set_stage_hit(app: AppHandle, shapes: Vec<HitShape>) {
    let sane: Vec<HitShape> = shapes
        .into_iter()
        .filter(HitShape::is_sane)
        .take(MAX_HIT_SHAPES)
        .collect();
    if let Ok(mut slot) = app.state::<AppState>().stage_hit.lock() {
        *slot = sane;
    }
}

/// 拖动 / 调整大小 / 按住说话期间整窗保持可交互
#[tauri::command]
pub fn set_stage_capture(app: AppHandle, on: bool) {
    app.state::<AppState>()
        .stage_capture
        .store(on, std::sync::atomic::Ordering::Relaxed);
}

/// 让舞台窗口拿到键盘焦点（对话框要打字）
#[tauri::command]
pub fn stage_focus(app: AppHandle, webview: tauri::Webview) -> Result<(), String> {
    if webview.label() != "pet" || !effective_visible(&app, "pet") {
        return Err("舞台当前无法接收键盘焦点".into());
    }
    window(&app, "pet")?.set_focus().map_err(to_err)?;
    webview.set_focus().map_err(to_err)
}

/// 全局快捷键与托盘「跟她说话」：把舞台窗口叫到前面，通知页面展开对话框。
/// 游戏模式中不响应（与其它浮窗入口一致）。
pub fn summon_stage(app: &AppHandle) {
    if !effective_visible(app, "pet") {
        log::info!("游戏模式中不唤起对话框");
        return;
    }
    let Ok(win) = window(app, "pet") else {
        return;
    };
    show_window_now(app, &win, "pet");
    if let Err(error) = win.set_focus() {
        log::warn!("舞台窗口取焦点失败：{error}");
    }
    let _ = app.emit("stage/summon", ());
}

/// 显示窗口的唯一入口。舞台窗口由隐藏转显示时先重新铺满工作区；它平时不夺焦。
fn show_window_now(app: &AppHandle, win: &WebviewWindow, kind: &str) {
    let already_visible = win.is_visible().unwrap_or(false);
    if !already_visible {
        if kind == "pet" {
            fit_stage(app);
        }
        if let Err(error) = win.show() {
            log::warn!("显示窗口 {kind} 失败：{error}");
            return;
        }
        if kind == "pet" {
            // 显示之后再铺一次：隐藏着跨显示器挪动时缩放比可能还没更新（见 refit_stage）
            fit_stage(app);
        }
    }
    if kind != "pet" {
        if let Err(error) = win.set_focus() {
            log::warn!("激活窗口 {kind} 失败：{error}");
        }
    }
}

pub fn restore_layout(app: &AppHandle) {
    let settings = settings_of(app);
    let areas = monitors(app);
    let primary = primary_index(app, &areas);

    // 舞台先落位：信笺本默认放在同一块屏上
    let stage_idx = stage_area_index(&areas, settings.pet.monitor_id.as_deref(), primary);
    fit_stage(app);
    if let Some(win) = app.get_webview_window("pet") {
        let _ = win.set_always_on_top(settings.pet.always_on_top);
    }

    if let Some(win) = app.get_webview_window("main") {
        let main_saved = layout::saved_point(settings.main_panel.x, settings.main_panel.y);
        let main_idx = layout::pick(&areas, settings.main_panel.monitor_id.as_deref(), main_saved, stage_idx);
        let area = &areas[main_idx];
        let (aw, ah) = area.logical_size();
        let want = (
            settings.main_panel.width.max(MAIN_MIN.0),
            settings.main_panel.height.max(MAIN_MIN.1),
        );
        // 默认：屏幕中间偏上
        let default = (((aw - want.0) * 0.5).max(24.0), ((ah - want.1) * 0.5 - 20.0).max(24.0));
        let slot = layout::resolve(area, main_saved, want, MAIN_MIN, default);
        place(&win, area, &slot);
    }

    // 配置里两个窗口都先隐藏；位置/尺寸完成后再恢复显隐。
    for kind in ["pet", "main"] {
        restore_startup_visibility(app, &settings, kind);
    }
    // 显示之后再铺一次：舞台在主屏创建、隐藏着挪到另一种 DPI 的屏上时，缩放比要等显示后才对
    fit_stage(app);

    // 恢复完成，之后才允许移动/缩放事件回写布局
    app.state::<AppState>()
        .layout_ready
        .store(true, std::sync::atomic::Ordering::SeqCst);

    log::info!("布局恢复：{} 个显示器，主屏 #{}，舞台在 #{}", areas.len(), primary, stage_idx);
}

// ---------------- 布局回写 ----------------

/// 保存位置/尺寸：只提交坐标字段（Q03）。
/// 返回 Err 表示没写进磁盘，调用方（防抖队列）必须保留待写项重试。
///
/// `pet` 的 x/y 是**桌宠人物在舞台里的位置**（逻辑像素，相对舞台窗口左上角），不是窗口坐标；
/// `(-1, -1)` 表示回默认位置。
fn save_layout_values(
    app: &AppHandle,
    kind: &str,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    monitor_id: Option<String>,
) -> Result<(), String> {
    let Some(kind) = LayoutKind::parse(kind) else {
        return Err(format!("不支持保存该窗口的布局：{kind}"));
    };

    let save = app.state::<AppState>().settings.apply(SettingsPatch::layout(LayoutPatch {
        kind,
        x,
        y,
        width,
        height,
        monitor_id,
    }))?;

    broadcast_settings(app, &save);
    if save.persisted {
        Ok(())
    } else {
        Err(save.error.unwrap_or_else(|| "未知写入错误".to_string()))
    }
}

fn current_monitor_id(win: &WebviewWindow) -> Option<String> {
    win.current_monitor()
        .ok()
        .flatten()
        .and_then(|m| m.name().cloned())
}

#[tauri::command]
pub fn save_layout(
    app: AppHandle,
    kind: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    if !matches!(kind.as_str(), "main" | "pet") {
        return Err(format!("不支持保存该窗口的布局：{kind}"));
    }
    let monitor_id = window(&app, &kind)
        .ok()
        .and_then(|w| current_monitor_id(&w));
    // 显式保存优先于防抖队列：丢掉这个窗口的待写项，避免旧坐标随后覆盖
    if let Ok(mut map) = app.state::<AppState>().layout_pending.lock() {
        map.remove(&kind);
    }
    save_layout_values(&app, &kind, x, y, width, height, monitor_id)
}

/// 移动/缩放事件只更新待写坐标（尾沿防抖），真正写盘由 `flush_pending_layout` 完成。
///
/// 只管信笺本：舞台窗口的位置由程序决定（铺满工作区），桌宠在舞台里的位置由页面
/// 在拖动结束时显式 `save_layout`，窗口事件不能把窗口坐标写进 `pet.x/y`。
pub fn schedule_layout_save(app: &AppHandle, kind: &str) {
    if kind != "main" {
        return;
    }

    let state = app.state::<AppState>();
    if !state
        .layout_ready
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return; // 启动恢复还没完成，别把默认坐标写回去
    }

    let Ok(win) = window(app, kind) else {
        return;
    };
    // 隐藏或最小化时的坐标不可信（Windows 会返回 (0,0) 或负哨兵）
    if !win.is_visible().unwrap_or(false) || win.is_minimized().unwrap_or(false) {
        return;
    }

    let (Ok(pos), Ok(size), Ok(scale)) =
        (win.outer_position(), win.outer_size(), win.scale_factor())
    else {
        return;
    };
    if !scale.is_finite() || scale <= 0.0 {
        return;
    }

    let x = pos.x as f64 / scale;
    let y = pos.y as f64 / scale;
    let width = size.width as f64 / scale;
    let height = size.height as f64 / scale;
    if !(x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite()) {
        return;
    }
    if !(width > 0.0 && height > 0.0) {
        return;
    }

    let seq = state.next_layout_seq();
    let entry = crate::state::PendingLayout {
        x,
        y,
        width,
        height,
        monitor_id: current_monitor_id(&win),
        seq,
        due: Instant::now() + crate::state::LAYOUT_SAVE_DELAY,
    };
    if let Ok(mut map) = state.layout_pending.lock() {
        map.insert(kind.to_string(), entry);
    };
}

/// 把到期的待写布局落盘。`force=true` 用于退出前同步刷入。
///
/// **只有保存成功、且期间没有新的移动事件时才移除待写项**（Q03）。
/// 旧实现无论成败都删，写盘失败就意味着这次拖动永久丢失。
pub fn flush_pending_layout(app: &AppHandle, force: bool) {
    let state = app.state::<AppState>();
    let now = Instant::now();

    let due: Vec<(String, crate::state::PendingLayout)> = {
        let Ok(map) = state.layout_pending.lock() else {
            return;
        };
        map.iter()
            .filter(|(_, p)| force || layout::is_due(p.due, now))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };

    for (kind, entry) in due {
        let saved = save_layout_values(
            app,
            &kind,
            entry.x,
            entry.y,
            entry.width,
            entry.height,
            entry.monitor_id.clone(),
        );

        if saved.is_err() {
            // 保留待写项，下一轮（或退出前的 force）继续重试
            continue;
        }

        // 写盘期间若又有新的移动事件，seq 已变化，必须保留下轮再写
        if let Ok(mut map) = state.layout_pending.lock() {
            let current = map.get(&kind).map(|p| p.seq);
            if layout::still_latest(current, entry.seq) {
                map.remove(&kind);
            }
        }
    }
}

/// 后台调度线程：所有窗口共用一个循环，不为每个事件创建线程
pub fn spawn_layout_flusher(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(120));
        flush_pending_layout(&app, false);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> AppSettings {
        AppSettings::default()
    }

    fn test_areas() -> Vec<Area> {
        vec![
            Area::new(Some("DISPLAY1".into()), 0.0, 0.0, 1920.0, 1040.0, 1.0),
            Area::new(Some("DISPLAY2".into()), 1920.0, 0.0, 2880.0, 1560.0, 1.5),
            Area::new(Some("DISPLAY3".into()), -2560.0, 0.0, 2560.0, 1400.0, 1.25),
        ]
    }

    fn configured_window<'a>(
        windows: &'a [serde_json::Value],
        label: &str,
    ) -> &'a serde_json::Value {
        windows
            .iter()
            .find(|window| window["label"] == label)
            .unwrap_or_else(|| panic!("tauri.conf.json 缺少窗口 {label}"))
    }

    #[test]
    fn stage_follows_the_remembered_monitor_and_falls_back_to_primary() {
        let areas = test_areas();
        assert_eq!(stage_area_index(&areas, Some("DISPLAY2"), 0), 1);
        assert_eq!(stage_area_index(&areas, Some("DISPLAY3"), 0), 2);
        // 记住的显示器拔掉了 → 主屏
        assert_eq!(stage_area_index(&areas, Some("REMOVED"), 1), 1);
        assert_eq!(stage_area_index(&areas, None, 2), 2);
        // 主屏下标越界也不能 panic
        assert_eq!(stage_area_index(&areas, None, 9), 2);
    }

    #[test]
    fn stage_covers_the_work_area_minus_one_pixel_row() {
        let areas = test_areas();
        assert_eq!(stage_rect(&areas[0]), (0, 0, 1920, 1039));
        // 负坐标的左侧副屏
        assert_eq!(stage_rect(&areas[2]), (-2560, 0, 2560, 1399));
    }

    #[test]
    fn stage_drop_uses_destination_dpi_and_keeps_the_pet_on_screen() {
        let area = Area::new(None, -2560.0, 0.0, 2560.0, 1400.0, 2.0);
        let grab = [30.0, 50.0];
        let size = [260.0, 500.0];
        assert_eq!(
            stage_drop_position(&area, PhysicalPosition::new(-1960.0, 360.0), grab, size),
            [270.0, 130.0],
        );
        assert_eq!(
            stage_drop_position(&area, PhysicalPosition::new(-2558.0, 1396.0), grab, size),
            [0.0, 199.5],
        );
    }

    #[test]
    fn stage_info_reports_logical_size_on_scaled_monitors() {
        let areas = test_areas();
        let info = stage_info_of(&areas, 1);
        assert!((info.width - 1920.0).abs() < 1e-6, "2880 / 1.5");
        assert!((info.height - 1559.0 / 1.5).abs() < 1e-6);
        assert_eq!(info.monitor_id.as_deref(), Some("DISPLAY2"));
        assert_eq!(info.monitor_count, 3);
    }

    #[test]
    fn config_declares_only_the_letter_book_and_the_stage_and_both_start_hidden() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        let windows = config["app"]["windows"].as_array().unwrap();
        let labels: Vec<&str> = windows.iter().filter_map(|w| w["label"].as_str()).collect();
        assert_eq!(labels, ["main", "pet"], "指令 / 搜索 / 音乐三窗已下线（D45）");

        for label in ["main", "pet"] {
            assert_eq!(
                configured_window(windows, label)["visible"].as_bool(),
                Some(false),
                "{label} must not flash at its default position before restore_layout"
            );
        }
        let pet = configured_window(windows, "pet");
        assert_eq!(pet["focus"].as_bool(), Some(false));
        assert_eq!(pet["transparent"].as_bool(), Some(true));
        assert_eq!(pet["skipTaskbar"].as_bool(), Some(true));
    }

    #[test]
    fn startup_shows_only_the_stage_and_never_steals_focus() {
        let mut settings = settings();
        assert_eq!(
            startup_window_policy(&settings, "main"),
            Some(StartupWindowPolicy {
                visible: false,
                focus: false,
            })
        );
        assert_eq!(
            startup_window_policy(&settings, "pet"),
            Some(StartupWindowPolicy {
                visible: true,
                focus: false,
            })
        );
        assert_eq!(startup_window_policy(&settings, "command"), None);

        // 「隐藏桌宠」只是不画人物，舞台窗口照常在：快捷键唤起的对话框要有地方出现
        settings.pet.visible = false;
        assert!(startup_window_policy(&settings, "pet").unwrap().visible);

        settings.game_mode.manual = true;
        assert!(!startup_window_policy(&settings, "pet").unwrap().visible);
    }

    #[test]
    fn game_mode_suppresses_every_floating_window_entry() {
        let mut s = settings();
        s.pet.visible = true;
        assert!(effective_visible_with(&s, "pet"));
        s.game_mode.manual = true;

        // 即使偏好仍是「显示」，模式中一律不出浮窗（Q04）
        for kind in FLOATING {
            assert!(
                !effective_visible_with(&s, kind),
                "游戏模式中 {kind} 必须被抑制"
            );
        }
        // 主面板保留：用户必须能找回关闭模式的入口
        assert!(effective_visible_with(&s, "main"));
    }

    #[test]
    fn main_is_not_a_floating_window() {
        assert!(!FLOATING.contains(&"main"));
        let mut s = settings();
        s.game_mode.manual = true;
        assert!(effective_visible_with(&s, "main"));
    }

    #[test]
    fn hiding_the_pet_does_not_hide_the_stage_window() {
        // 隐藏桌宠只是偏好：舞台窗口照常显示，快捷键唤起的对话框才有地方出现
        let mut s = settings();
        s.pet.visible = false;
        assert!(effective_visible_with(&s, "pet"));
        s.pet.visible = true;
        assert!(effective_visible_with(&s, "pet"));
        // 只有游戏模式能让舞台窗口隐藏，且与 pet.visible 无关
        s.pet.visible = false;
        s.game_mode.manual = true;
        assert!(!effective_visible_with(&s, "pet"));
    }

    #[test]
    fn set_window_visible_only_accepts_pet() {
        // 命令本身需要 AppHandle，这里测它依赖的纯函数：只放行 pet，其余窗口给出带 label 的错误
        assert!(ensure_persisted_visibility_kind("pet").is_ok());
        for kind in ["main", "stage", "command", ""] {
            let err = ensure_persisted_visibility_kind(kind).unwrap_err();
            assert!(err.contains("没有持久化可见性"), "{kind} 应被拒绝：{err}");
            assert!(err.ends_with(kind));
        }
    }

    #[test]
    fn unknown_window_labels_are_reachable() {
        // 未知 label 不应该被误判为「模式中禁止」，否则新加窗口会莫名其妙打不开
        let mut s = settings();
        s.game_mode.manual = true;
        assert!(effective_visible_with(&s, "stage"));
    }
}
