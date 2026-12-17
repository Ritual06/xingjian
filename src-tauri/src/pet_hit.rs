use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Deserialize;
use tauri::{AppHandle, Manager};

use crate::state::AppState;

/// 舞台窗口的透明区域点击穿透（改版 R2）。
///
/// 舞台窗口盖住桌宠所在显示器的整个工作区，绝大部分是透明的。WebView2 不会告诉我们
/// 某个像素是否透明，所以由前端把「此刻能点的东西」报上来（`set_stage_hit`），这里定时读
/// 全局鼠标位置：落在任何一个形状里就恢复交互，否则给窗口加 `WS_EX_TRANSPARENT`
/// （`set_ignore_cursor_events`），鼠标直接点到后面的桌面和其他程序。
///
/// 形状三种：
/// - `rect` / `circle`：对话框、抽屉、星盘钮、星盘盘面、唱片挂件；
/// - `pet`：立绘的外接框，框内再按角色 PNG 的 alpha 通道判断（透明处仍然穿透）。
///
/// 已知取舍：
/// - 40 ms 轮询，快速划过边缘时可能有一帧延迟；
/// - 拖动、调整大小、按住说话期间前端会置 `stage_capture`，整窗保持可交互，
///   否则鼠标一滑出形状窗口就丢事件；
/// - 立绘有 ±6 px 的上下漂浮，形状按不带漂浮的外接框报，边缘几像素有误差。
const ALPHA_THRESHOLD: u8 = 24;
/// 与 StageWindow.vue 的 `clip-path: inset(0 0.7% 0 0)` 同步，跳过被裁掉的立绘右缘。
const RIGHT_EDGE_INSET: f64 = 0.007;
const POLL: Duration = Duration::from_millis(40);

/// 前端上报的可交互形状，单位是窗口内的逻辑像素（CSS px）。
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum HitShape {
    Rect { x: f64, y: f64, w: f64, h: f64 },
    Circle { cx: f64, cy: f64, r: f64 },
    Pet { x: f64, y: f64, w: f64, h: f64 },
}

impl HitShape {
    /// 数值都必须是有限数，尺寸必须为正：坏数据直接丢掉，不让它把整窗变成可点或不可点。
    pub fn is_sane(&self) -> bool {
        match *self {
            HitShape::Rect { x, y, w, h } | HitShape::Pet { x, y, w, h } => {
                [x, y, w, h].iter().all(|v| v.is_finite()) && w > 0.0 && h > 0.0
            }
            HitShape::Circle { cx, cy, r } => [cx, cy, r].iter().all(|v| v.is_finite()) && r > 0.0,
        }
    }
}

/// 角色 PNG 的 alpha 查询。`solid=true`（开发版 Live2D 预览）时整框都算不透明。
pub struct PetAlpha<'a> {
    pub rgba: &'a image::RgbaImage,
    pub solid: bool,
}

impl PetAlpha<'_> {
    /// `(u, v)` 是立绘框内的归一化坐标（0..1）
    fn opaque_at(&self, u: f64, v: f64) -> bool {
        if !(0.0..1.0 - RIGHT_EDGE_INSET).contains(&u) || !(0.0..1.0).contains(&v) {
            return false;
        }
        if self.solid {
            return true;
        }
        let (iw, ih) = self.rgba.dimensions();
        let px = ((u * iw as f64) as u32).min(iw - 1);
        let py = ((v * ih as f64) as u32).min(ih - 1);
        self.rgba.get_pixel(px, py).0[3] > ALPHA_THRESHOLD
    }
}

/// 鼠标在 `(x, y)`（窗口内逻辑像素）时，是否落在任何一个可交互形状上。
pub fn hits(shapes: &[HitShape], pet: &PetAlpha, x: f64, y: f64) -> bool {
    shapes.iter().any(|shape| match *shape {
        HitShape::Rect { x: left, y: top, w, h } => x >= left && x < left + w && y >= top && y < top + h,
        HitShape::Circle { cx, cy, r } => (x - cx).hypot(y - cy) <= r,
        HitShape::Pet { x: left, y: top, w, h } => pet.opaque_at((x - left) / w, (y - top) / h),
    })
}

pub fn spawn(app: AppHandle) {
    std::thread::spawn(move || {
        let Some(win) = app.get_webview_window("pet") else {
            return;
        };
        let bytes = include_bytes!("../../public/assets/character.png");
        let Ok(image) = image::load_from_memory(bytes) else {
            log::warn!("舞台命中测试：无法解码角色 PNG，透明穿透未启用");
            return;
        };
        let rgba = image.to_rgba8();

        // 初始状态未知：第一轮一定会按实际判定写一次
        let mut ignored: Option<bool> = None;

        loop {
            std::thread::sleep(POLL);

            let state = app.state::<AppState>();
            if !win.is_visible().unwrap_or(false) {
                continue;
            }

            let interactive = if state.stage_capture.load(Ordering::Relaxed) {
                true
            } else {
                let Ok(scale) = win.scale_factor() else {
                    continue;
                };
                let Ok(pos) = win.inner_position() else {
                    continue;
                };
                let Some((cx, cy)) = cursor_pos() else {
                    continue;
                };
                let x = (cx - pos.x) as f64 / scale;
                let y = (cy - pos.y) as f64 / scale;
                let shapes = match state.stage_hit.lock() {
                    Ok(guard) => guard.clone(),
                    Err(_) => continue,
                };
                let pet = PetAlpha {
                    rgba: &rgba,
                    solid: state.pet_live2d.load(Ordering::Relaxed),
                };
                hits(&shapes, &pet, x, y)
            };

            let should_ignore = !interactive;
            if ignored != Some(should_ignore) && win.set_ignore_cursor_events(should_ignore).is_ok() {
                ignored = Some(should_ignore);
            }
        }
    });
}

#[cfg(windows)]
fn cursor_pos() -> Option<(i32, i32)> {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
    }

    let mut point = Point { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut point) };
    if ok != 0 {
        Some((point.x, point.y))
    } else {
        None
    }
}

#[cfg(not(windows))]
fn cursor_pos() -> Option<(i32, i32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, alpha: u8) -> image::RgbaImage {
        image::RgbaImage::from_pixel(width, height, image::Rgba([200, 200, 200, alpha]))
    }

    fn pet(rgba: &image::RgbaImage) -> PetAlpha<'_> {
        PetAlpha { rgba, solid: false }
    }

    const PET: HitShape = HitShape::Pet { x: 1000.0, y: 300.0, w: 263.0, h: 500.0 };

    #[test]
    fn empty_stage_is_fully_click_through() {
        let img = solid(10, 10, 255);
        assert!(!hits(&[], &pet(&img), 500.0, 500.0));
    }

    #[test]
    fn transparent_pixel_inside_the_pet_box_passes_through() {
        let img = solid(10, 10, 0);
        assert!(!hits(&[PET], &pet(&img), 1100.0, 500.0));
    }

    #[test]
    fn opaque_pixel_inside_the_pet_box_is_interactive() {
        let img = solid(10, 10, 255);
        assert!(hits(&[PET], &pet(&img), 1100.0, 500.0));
        // 框外一律穿透，哪怕整图不透明
        assert!(!hits(&[PET], &pet(&img), 999.0, 500.0));
        assert!(!hits(&[PET], &pet(&img), 1100.0, 801.0));
    }

    #[test]
    fn clipped_right_edge_of_the_pet_passes_through() {
        let img = solid(578, 1100, 255);
        assert!(hits(&[PET], &pet(&img), 1000.0 + 263.0 * 0.99, 400.0));
        assert!(!hits(&[PET], &pet(&img), 1000.0 + 263.0 * 0.999, 400.0));
    }

    #[test]
    fn pet_box_maps_cursor_to_the_right_source_pixel() {
        // 上半张不透明、下半张透明：框的上半可点，下半穿透
        let mut img = solid(10, 10, 0);
        for y in 0..5 {
            for x in 0..10 {
                img.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
            }
        }
        assert!(hits(&[PET], &pet(&img), 1100.0, 300.0 + 500.0 * 0.25));
        assert!(!hits(&[PET], &pet(&img), 1100.0, 300.0 + 500.0 * 0.75));
    }

    #[test]
    fn overlay_rects_and_circles_are_interactive_regardless_of_the_image() {
        let img = solid(10, 10, 0);
        let shapes = [
            HitShape::Rect { x: 100.0, y: 100.0, w: 440.0, h: 300.0 },
            HitShape::Circle { cx: 900.0, cy: 500.0, r: 225.0 },
        ];
        assert!(hits(&shapes, &pet(&img), 120.0, 120.0));
        assert!(!hits(&shapes, &pet(&img), 99.0, 120.0));
        assert!(!hits(&shapes, &pet(&img), 540.0, 120.0), "右边界不含");
        assert!(hits(&shapes, &pet(&img), 900.0, 725.0), "圆的边上算命中");
        // 圆外接框的角不在圆里
        assert!(!hits(&shapes, &pet(&img), 900.0 - 220.0, 500.0 - 220.0));
    }

    #[test]
    fn live2d_preview_treats_the_whole_box_as_solid() {
        let img = solid(10, 10, 0);
        let alpha = PetAlpha { rgba: &img, solid: true };
        assert!(hits(&[PET], &alpha, 1100.0, 500.0));
        assert!(!hits(&[PET], &alpha, 990.0, 500.0));
    }

    #[test]
    fn insane_shapes_are_rejected() {
        assert!(HitShape::Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }.is_sane());
        assert!(!HitShape::Rect { x: 0.0, y: 0.0, w: 0.0, h: 10.0 }.is_sane());
        assert!(!HitShape::Rect { x: f64::NAN, y: 0.0, w: 10.0, h: 10.0 }.is_sane());
        assert!(!HitShape::Circle { cx: 0.0, cy: 0.0, r: f64::INFINITY }.is_sane());
        assert!(!HitShape::Pet { x: 0.0, y: 0.0, w: 263.0, h: -1.0 }.is_sane());
    }

    #[test]
    fn shapes_deserialize_from_the_frontend_payload() {
        let raw = r#"[{"kind":"rect","x":1,"y":2,"w":3,"h":4},{"kind":"circle","cx":5,"cy":6,"r":7},{"kind":"pet","x":8,"y":9,"w":10,"h":11}]"#;
        let shapes: Vec<HitShape> = serde_json::from_str(raw).unwrap();
        assert_eq!(shapes[0], HitShape::Rect { x: 1.0, y: 2.0, w: 3.0, h: 4.0 });
        assert_eq!(shapes[1], HitShape::Circle { cx: 5.0, cy: 6.0, r: 7.0 });
        assert_eq!(shapes[2], HitShape::Pet { x: 8.0, y: 9.0, w: 10.0, h: 11.0 });
    }
}
