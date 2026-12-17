//! 窗口布局的纯计算：显示器选择、DPI 换算、越界夹取。
//!
//! 这里刻意不依赖 `AppHandle`，因为多屏/混合 DPI 组合很难在 CI 上复现，
//! 只能靠单元测试把换算规则钉住；真正的窗口操作留在 `commands/windows.rs`。
//!
//! 坐标约定：
//! - `Area` 保存**物理**工作区（Tauri `Monitor::work_area()`）与缩放比；
//! - 设置文件里保存的是**全局逻辑**坐标（物理坐标 ÷ 该显示器缩放比），与旧版本兼容；
//! - 落位时先换算成「相对目标显示器的逻辑偏移」，再乘回该显示器的缩放比得到物理坐标。
//!   这样 150% 屏上的窗口换到 100% 屏后，视觉偏移保持一致。

/// 未设置哨兵：只有 x/y 同时为 -1 才视为「从未保存过位置」。
/// 不能把任何负数都当未设置 —— 主屏左侧的副屏会产生合法的负坐标。
pub const UNSET: f64 = -1.0;

const UNSET_EPS: f64 = 0.01;

pub fn is_unset(x: f64, y: f64) -> bool {
    (x - UNSET).abs() < UNSET_EPS && (y - UNSET).abs() < UNSET_EPS
}

/// 保存的坐标若含 NaN/Inf，一律当未设置处理，避免把窗口丢到不可见区域。
pub fn saved_point(x: f64, y: f64) -> Option<(f64, f64)> {
    if !x.is_finite() || !y.is_finite() || is_unset(x, y) {
        None
    } else {
        Some((x, y))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Area {
    pub name: Option<String>,
    /// 物理工作区左上角（已扣除任务栏）
    pub phys_x: f64,
    pub phys_y: f64,
    pub phys_w: f64,
    pub phys_h: f64,
    pub scale: f64,
}

impl Area {
    pub fn new(
        name: Option<String>,
        phys_x: f64,
        phys_y: f64,
        phys_w: f64,
        phys_h: f64,
        scale: f64,
    ) -> Self {
        Self {
            name,
            phys_x,
            phys_y,
            phys_w,
            phys_h,
            scale: if scale.is_finite() && scale > 0.1 {
                scale
            } else {
                1.0
            },
        }
    }

    /// 该显示器在全局逻辑坐标中的原点
    pub fn logical_origin(&self) -> (f64, f64) {
        (self.phys_x / self.scale, self.phys_y / self.scale)
    }

    /// 工作区的逻辑尺寸
    pub fn logical_size(&self) -> (f64, f64) {
        (self.phys_w / self.scale, self.phys_h / self.scale)
    }

    /// 逻辑偏移（相对该显示器工作区左上角）→ 物理坐标
    pub fn local_to_physical(&self, lx: f64, ly: f64) -> (f64, f64) {
        (self.phys_x + lx * self.scale, self.phys_y + ly * self.scale)
    }

    /// 全局逻辑坐标是否落在本显示器工作区内
    pub fn contains_logical(&self, x: f64, y: f64) -> bool {
        let (ox, oy) = self.logical_origin();
        let (w, h) = self.logical_size();
        x >= ox && x <= ox + w && y >= oy && y <= oy + h
    }
}

/// 相对目标显示器的逻辑布局结果
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub local_x: f64,
    pub local_y: f64,
    pub w: f64,
    pub h: f64,
}

/// 计算窗口应落在目标显示器的哪个位置。
///
/// - `saved` 为设置的全局逻辑坐标，`None` 表示没有可信记录（用 `default_local`）
/// - `want` 为期望尺寸，`min` 为最小尺寸，最终尺寸一定落在工作区内
/// - 结果保证：窗口完整可见（工作区比窗口小时贴左上角，尺寸退让给工作区）
pub fn resolve(
    area: &Area,
    saved: Option<(f64, f64)>,
    want: (f64, f64),
    min: (f64, f64),
    default_local: (f64, f64),
) -> Slot {
    let (aw, ah) = area.logical_size();

    let w = clamp_size(want.0, min.0, aw);
    let h = clamp_size(want.1, min.1, ah);

    let (mut lx, mut ly) = match saved {
        Some((gx, gy)) => {
            let (ox, oy) = area.logical_origin();
            (gx - ox, gy - oy)
        }
        None => default_local,
    };

    if !lx.is_finite() {
        lx = default_local.0;
    }
    if !ly.is_finite() {
        ly = default_local.1;
    }

    let max_x = (aw - w).max(0.0);
    let max_y = (ah - h).max(0.0);
    lx = lx.clamp(0.0, max_x);
    ly = ly.clamp(0.0, max_y);

    Slot { local_x: lx, local_y: ly, w, h }
}

/// 尾沿判定：待写条目是否已经到期。
/// 每次移动事件都会把 `due_at` 往后推，只有安静满一个防抖窗口才会落盘。
pub fn is_due(due_at: std::time::Instant, now: std::time::Instant) -> bool {
    now >= due_at
}

/// 写盘完成后能否把条目标记为「已保存」。
/// 若写盘期间又发生了移动，`current_seq` 已经变大，必须保留待写状态，
/// 否则最后一段位移会丢 —— 这正是旧 800ms 节流的缺陷。
pub fn still_latest(current_seq: Option<u64>, written_seq: u64) -> bool {
    matches!(current_seq, Some(seq) if seq == written_seq)
}

fn clamp_size(v: f64, min: f64, max: f64) -> f64 {
    // 尺寸上限就是工作区：超出的窗口会有一部分永远点不到；
    // 工作区比最小尺寸还小时（极端小屏/远程桌面）以工作区为准，否则 clamp 会 panic。
    let upper = if max.is_finite() && max > 0.0 { max } else { min };
    let lower = min.min(upper);
    if !v.is_finite() {
        return lower;
    }
    v.clamp(lower, upper)
}

/// 选择目标显示器：
/// 1. 保存过且仍然存在的显示器名；
/// 2. 包含保存位置中心的显示器（副屏换位置后仍能找到）；
/// 3. 主显示器。
pub fn pick(areas: &[Area], saved_id: Option<&str>, saved: Option<(f64, f64)>, primary: usize) -> usize {
    if areas.is_empty() {
        return 0;
    }
    if let Some(id) = saved_id {
        if let Some(i) = areas.iter().position(|a| a.name.as_deref() == Some(id)) {
            return i;
        }
    }
    if let Some((x, y)) = saved {
        if let Some(i) = areas.iter().position(|a| a.contains_logical(x, y)) {
            return i;
        }
    }
    primary.min(areas.len() - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary() -> Area {
        Area::new(Some("\\\\.\\DISPLAY1".into()), 0.0, 0.0, 2560.0, 1400.0, 1.25)
    }

    fn left_secondary() -> Area {
        // 位于主屏左侧的 100% 副屏：物理与逻辑原点都是负数
        Area::new(Some("\\\\.\\DISPLAY2".into()), -1920.0, 0.0, 1920.0, 1080.0, 1.0)
    }

    #[test]
    fn unset_only_when_both_are_sentinel() {
        assert!(is_unset(-1.0, -1.0));
        assert!(saved_point(-1.0, -1.0).is_none());
        // 左侧副屏的合法负坐标不能被当成未设置
        assert!(!is_unset(-960.0, 200.0));
        assert!(saved_point(-960.0, 200.0).is_some());
        assert!(saved_point(f64::NAN, 10.0).is_none());
        assert!(saved_point(f64::INFINITY, 10.0).is_none());
    }

    #[test]
    fn default_position_used_when_unset() {
        let a = primary();
        let slot = resolve(&a, None, (300.0, 500.0), (200.0, 300.0), (100.0, 40.0));
        assert_eq!((slot.local_x, slot.local_y), (100.0, 40.0));
        assert_eq!((slot.w, slot.h), (300.0, 500.0));
    }

    #[test]
    fn keeps_local_offset_on_other_scale() {
        // 150% 屏上保存的逻辑坐标 → 换算成该屏的物理坐标
        let a = Area::new(Some("B".into()), 1920.0, 0.0, 2880.0, 1620.0, 1.5);
        let (ox, oy) = a.logical_origin();
        assert_eq!((ox, oy), (1280.0, 0.0));

        let slot = resolve(&a, Some((1380.0, 100.0)), (400.0, 300.0), (300.0, 200.0), (0.0, 0.0));
        assert_eq!((slot.local_x, slot.local_y), (100.0, 100.0));
        let (px, py) = a.local_to_physical(slot.local_x, slot.local_y);
        assert_eq!((px, py), (1920.0 + 150.0, 150.0));
    }

    #[test]
    fn negative_coordinates_are_preserved_for_left_monitor() {
        let a = left_secondary();
        let slot = resolve(&a, Some((-960.0, 200.0)), (330.0, 570.0), (300.0, 500.0), (0.0, 0.0));
        // 全局逻辑 -960 在「原点 -1920」的副屏上就是第 960 个逻辑像素
        assert_eq!((slot.local_x, slot.local_y), (960.0, 200.0));
        let (px, py) = a.local_to_physical(slot.local_x, slot.local_y);
        assert_eq!((px, py), (-960.0, 200.0));
    }

    #[test]
    fn offscreen_position_is_clamped_into_work_area() {
        let a = primary();
        let slot = resolve(&a, Some((9000.0, 9000.0)), (400.0, 300.0), (300.0, 200.0), (0.0, 0.0));
        let (aw, ah) = a.logical_size();
        assert!((slot.local_x - (aw - 400.0)).abs() < 0.001);
        assert!((slot.local_y - (ah - 300.0)).abs() < 0.001);
    }

    #[test]
    fn oversize_window_shrinks_to_work_area() {
        let a = Area::new(None, 0.0, 0.0, 1280.0, 720.0, 1.0);
        let slot = resolve(&a, None, (4000.0, 4000.0), (300.0, 200.0), (0.0, 0.0));
        assert_eq!((slot.w, slot.h), (1280.0, 720.0));
        assert_eq!((slot.local_x, slot.local_y), (0.0, 0.0));
    }

    #[test]
    fn tiny_or_non_finite_size_falls_back_to_minimum() {
        let a = primary();
        let small = resolve(&a, None, (10.0, f64::NAN), (440.0, 580.0), (0.0, 0.0));
        assert_eq!((small.w, small.h), (440.0, 580.0));
    }

    #[test]
    fn pick_prefers_saved_monitor_name() {
        let areas = vec![primary(), left_secondary()];
        // 保存位置在主屏，但记录的是左侧副屏 → 以记录为准
        assert_eq!(pick(&areas, Some("\\\\.\\DISPLAY2"), Some((100.0, 100.0)), 0), 1);
        // 记录已不存在 → 按坐标判断
        assert_eq!(pick(&areas, Some("\\\\.\\DISPLAY9"), Some((-500.0, 100.0)), 0), 1);
        // 都不匹配 → 主屏
        assert_eq!(pick(&areas, None, Some((99999.0, 99999.0)), 0), 0);
        // 空列表不 panic
        assert_eq!(pick(&[], None, None, 0), 0);
    }

    #[test]
    fn trailing_edge_keeps_pending_when_newer_event_arrived() {
        use std::time::{Duration, Instant};
        let base = Instant::now();

        // 防抖窗口内不写
        assert!(!is_due(base + Duration::from_millis(400), base));
        // 安静满窗口后才写
        assert!(is_due(base + Duration::from_millis(400), base + Duration::from_millis(400)));

        // 写盘期间没有新事件 → 可以移除条目
        assert!(still_latest(Some(7), 7));
        // 写盘期间又动了（seq 变成 8）→ 保留，下一轮继续写
        assert!(!still_latest(Some(8), 7));
        // 条目已被别处清掉
        assert!(!still_latest(None, 7));
    }
}
