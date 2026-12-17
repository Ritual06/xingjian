//! 开始菜单快捷方式的图标 → PNG data URL，给「打开软件」抽屉画邮票用。
//!
//! 用 Shell 的 `IShellItemImageFactory` 取 48px 图标：它会顺着 .lnk 找到程序本体的图标，
//! 也认 .appref-ms；取不到就返回 None，前端退回首字。结果按路径缓存在内存里，
//! 同一次运行里抽屉反复打开不会重复解码。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// 图标边长（物理像素）。抽屉里按 40 CSS px 显示，96 在 200% 缩放下也不糊（像开始菜单那样清楚）。
pub const ICON_PX: i32 = 96;

fn cache() -> &'static Mutex<HashMap<String, Option<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 取图标（带缓存）。只在后台线程调用：内部会初始化 COM。
pub fn icon_data_url(path: &Path) -> Option<String> {
    let key = path.to_string_lossy().to_string();
    if let Some(hit) = cache().lock().ok().and_then(|c| c.get(&key).cloned()) {
        return hit;
    }
    let made = extract_rgba(path, ICON_PX).and_then(|(w, h, rgba)| encode_png(w, h, rgba)).map(|png| {
        format!("data:image/png;base64,{}", base64(&png))
    });
    if let Ok(mut c) = cache().lock() {
        c.insert(key, made.clone());
    }
    made
}

fn encode_png(w: u32, h: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(out)
}

/// BGRA（自下而上或自上而下由调用方决定）→ RGBA；整张 alpha 全 0 的老式图标当作不透明。
pub fn bgra_to_rgba(mut px: Vec<u8>) -> Vec<u8> {
    let all_clear = px.chunks_exact(4).all(|p| p[3] == 0);
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
        if all_clear {
            p[3] = 255;
        }
    }
    px
}

/// 标准 Base64（带 = 补齐）。只编码图标这类小数据，不值得为它引一个依赖。
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(windows)]
fn extract_rgba(path: &Path, px: i32) -> Option<(u32, u32, Vec<u8>)> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY};

    unsafe {
        // 已初始化过（含不同模式）都无妨：失败就按已有的 COM 环境继续
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None).ok()?;
        let hbm = factory.GetImage(SIZE { cx: px, cy: px }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let obj = HGDIOBJ(hbm.0);

        let mut bm = BITMAP::default();
        let got = GetObjectW(obj, std::mem::size_of::<BITMAP>() as i32, Some((&mut bm as *mut BITMAP).cast()));
        if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            let _ = DeleteObject(obj);
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // 负数 = 自上而下，省得再翻转
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let lines = GetDIBits(dc, hbm, 0, h as u32, Some(buf.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(obj);
        if lines == 0 {
            return None;
        }
        Some((w as u32, h as u32, bgra_to_rgba(buf)))
    }
}

#[cfg(not(windows))]
fn extract_rgba(_path: &Path, _px: i32) -> Option<(u32, u32, Vec<u8>)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    /// 真机开始菜单取图标：默认忽略，`cargo test real_start_menu_icons -- --ignored --nocapture` 手动跑
    #[test]
    #[ignore]
    fn real_start_menu_icons() {
        let apps = crate::services::apps::candidates();
        let total = apps.len().min(40);
        let ok = apps.iter().take(total).filter(|a| icon_data_url(&a.path).is_some()).count();
        println!("取到图标 {ok}/{total}");
        if let Some(a) = apps.first() {
            let url = icon_data_url(&a.path).unwrap_or_default();
            println!("{} → {} 字节 data URL", a.name, url.len());
        }
        assert!(total == 0 || ok * 10 >= total * 8, "八成以上的快捷方式应能取到图标");
    }

    #[test]
    fn bgra_swaps_channels_and_fixes_all_clear_alpha() {
        assert_eq!(bgra_to_rgba(vec![1, 2, 3, 200]), vec![3, 2, 1, 200]);
        // 老式图标 alpha 全 0：当作不透明，否则整张看不见
        assert_eq!(bgra_to_rgba(vec![1, 2, 3, 0, 4, 5, 6, 0]), vec![3, 2, 1, 255, 6, 5, 4, 255]);
    }
}
