//! Brightness of the wallpaper behind the truly transparent launcher
//! ("真透明"), so the UI can switch text between light and dark for contrast.
//!
//! The webview cannot read the pixels DWM composites behind it, so the
//! desktop window that holds the wallpaper (static, Lively or Wallpaper
//! Engine) is rendered with `PrintWindow`, cropped to the launcher, scaled
//! down to a small grid and turned into luma. The desktop icons are included
//! by `PrintWindow`, which is fine for averaging (and inside the launcher's
//! area they are cut out anyway). Meant to run about once a second.
//! Windows only; `None` elsewhere.

use crate::icon_cutout::Rect;
use anyhow::Result;
use serde::Serialize;

/// Columns of the grid; rows follow the launcher's aspect ratio.
pub const DEFAULT_COLUMNS: u32 = 48;
const MAX_COLUMNS: u32 = 256;

/// Luma (0–255) of the wallpaper behind the launcher, row by row.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LumaGrid {
    pub cols: u32,
    pub rows: u32,
    pub luma: Vec<u8>,
}

/// Rec. 709 luma of a gamma-encoded sRGB pixel, 0–255. Computed on the
/// encoded values (Y′, not linear luminance) so the scale matches how bright
/// the colour looks: mid grey is about 128.
pub fn rec709_luma(r: u8, g: u8, b: u8) -> u8 {
    // Weights scaled by 2^16: 0.2126, 0.7152, 0.0722.
    let y = 13933 * r as u32 + 46871 * g as u32 + 4732 * b as u32;
    ((y + (1 << 15)) >> 16).min(255) as u8
}

/// Grid size for an area of `width` × `height` with `cols` columns.
pub fn grid_size(width: i32, height: i32, cols: u32) -> (u32, u32) {
    let cols = cols.clamp(1, MAX_COLUMNS).min(width.max(1) as u32);
    let rows = ((cols as f64) * (height.max(1) as f64) / (width.max(1) as f64)).round() as u32;
    (cols, rows.clamp(1, MAX_COLUMNS).min(height.max(1) as u32))
}

/// Luma of top-down 32-bit BGRA (or BGRX) rows.
pub fn luma_from_bgra(pixels: &[u8], cols: u32, rows: u32) -> Vec<u8> {
    pixels
        .chunks_exact(4)
        .take((cols * rows) as usize)
        .map(|px| rec709_luma(px[2], px[1], px[0]))
        .collect()
}

/// Samples the wallpaper behind `area` (physical screen pixels). `Ok(None)`
/// when there is no desktop window to sample or the area is off-screen.
pub fn sample(area: Rect, cols: u32) -> Result<Option<LumaGrid>> {
    imp::sample(area, cols)
}

#[cfg(windows)]
mod imp {
    use super::{grid_size, luma_from_bgra, LumaGrid, Rect};
    use anyhow::{anyhow, Result};
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
        ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, COLORONCOLOR,
        DIB_RGB_COLORS, HDC, HGDIOBJ, SRCCOPY,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetWindowRect, IsWindowVisible,
    };

    /// Renders DirectX / DirectComposition content too (Windows 8.1+).
    const PW_RENDERFULLCONTENT: u32 = 0x2;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn class_name(hwnd: HWND) -> String {
        let mut buffer = [0u16; 64];
        let len = GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        String::from_utf16_lossy(&buffer[..len.max(0) as usize])
    }

    unsafe fn window_rect(hwnd: HWND) -> Option<Rect> {
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        (GetWindowRect(hwnd, &mut rect) != 0 && rect.right > rect.left && rect.bottom > rect.top).then_some(Rect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        })
    }

    unsafe extern "system" fn collect_worker(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = &mut *(lparam as *mut Vec<HWND>);
        if class_name(hwnd) == "WorkerW" {
            list.push(hwnd);
        }
        1
    }

    /// The window holding the wallpaper. Older layouts draw live wallpapers
    /// into a top-level WorkerW without the icon view; newer ones (24H2+)
    /// keep everything inside Progman.
    unsafe fn wallpaper_window() -> Option<HWND> {
        let mut workers: Vec<HWND> = vec![];
        EnumWindows(Some(collect_worker), &mut workers as *mut Vec<HWND> as LPARAM);
        let class = wide("SHELLDLL_DefView");
        let worker = workers.into_iter().find(|&w| {
            IsWindowVisible(w) != 0
                && FindWindowExW(w, null_mut(), class.as_ptr(), std::ptr::null()).is_null()
                && window_rect(w).is_some()
        });
        if worker.is_some() {
            return worker;
        }
        let progman = FindWindowW(wide("Progman").as_ptr(), std::ptr::null());
        (!progman.is_null()).then_some(progman)
    }

    /// Releases GDI objects on every exit path.
    struct Gdi {
        screen: HDC,
        dcs: Vec<HDC>,
        objects: Vec<HGDIOBJ>,
    }

    impl Drop for Gdi {
        fn drop(&mut self) {
            unsafe {
                for &dc in &self.dcs {
                    DeleteDC(dc);
                }
                for &object in &self.objects {
                    DeleteObject(object);
                }
                ReleaseDC(null_mut(), self.screen);
            }
        }
    }

    pub fn sample(area: Rect, cols: u32) -> Result<Option<LumaGrid>> {
        unsafe {
            let Some(hwnd) = wallpaper_window() else { return Ok(None) };
            let Some(window) = window_rect(hwnd) else { return Ok(None) };
            let crop = Rect {
                left: area.left.max(window.left),
                top: area.top.max(window.top),
                right: area.right.min(window.right),
                bottom: area.bottom.min(window.bottom),
            };
            let (crop_width, crop_height) = (crop.right - crop.left, crop.bottom - crop.top);
            if crop_width <= 0 || crop_height <= 0 {
                return Ok(None);
            }
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return Err(anyhow!("無法取得螢幕繪圖裝置"));
            }
            let mut gdi = Gdi { screen, dcs: vec![], objects: vec![] };

            // PrintWindow cannot crop: render the whole window first.
            let (width, height) = (window.right - window.left, window.bottom - window.top);
            let source_dc = CreateCompatibleDC(screen);
            gdi.dcs.push(source_dc);
            let source_bitmap = CreateCompatibleBitmap(screen, width, height);
            if source_dc.is_null() || source_bitmap.is_null() {
                return Err(anyhow!("無法建立桌布取樣緩衝區"));
            }
            gdi.objects.push(source_bitmap);
            SelectObject(source_dc, source_bitmap);
            if PrintWindow(hwnd, source_dc, PW_RENDERFULLCONTENT) == 0 {
                return Ok(None);
            }

            // Then crop to the launcher and shrink to the grid.
            let (cols, rows) = grid_size(crop_width, crop_height, cols);
            let out_dc = CreateCompatibleDC(screen);
            gdi.dcs.push(out_dc);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cols as i32,
                biHeight: -(rows as i32), // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut core::ffi::c_void = null_mut();
            let dib = CreateDIBSection(out_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if out_dc.is_null() || dib.is_null() || bits.is_null() {
                return Err(anyhow!("無法建立桌布取樣緩衝區"));
            }
            gdi.objects.push(dib);
            SelectObject(out_dc, dib);
            // COLORONCOLOR picks pixels instead of blending: cheap, and the
            // grid cells are averaged again in the UI anyway.
            SetStretchBltMode(out_dc, COLORONCOLOR as _);
            StretchBlt(
                out_dc,
                0,
                0,
                cols as i32,
                rows as i32,
                source_dc,
                crop.left - window.left,
                crop.top - window.top,
                crop_width,
                crop_height,
                SRCCOPY,
            );
            GdiFlush();
            let pixels = std::slice::from_raw_parts(bits as *const u8, (cols * rows * 4) as usize);
            Ok(Some(LumaGrid { cols, rows, luma: luma_from_bgra(pixels, cols, rows) }))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{LumaGrid, Rect};
    use anyhow::Result;

    pub fn sample(_area: Rect, _cols: u32) -> Result<Option<LumaGrid>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luma_of_primaries_and_greys() {
        assert_eq!(rec709_luma(0, 0, 0), 0);
        assert_eq!(rec709_luma(255, 255, 255), 255);
        assert_eq!(rec709_luma(128, 128, 128), 128);
        assert_eq!(rec709_luma(255, 0, 0), 54);
        assert_eq!(rec709_luma(0, 255, 0), 182);
        assert_eq!(rec709_luma(0, 0, 255), 18);
    }

    #[test]
    fn grid_follows_aspect_ratio() {
        assert_eq!(grid_size(1600, 900, 48), (48, 27));
        assert_eq!(grid_size(900, 1600, 48), (48, 85));
        assert_eq!(grid_size(1000, 10, 48), (48, 1));
        // Never more cells than pixels, never zero.
        assert_eq!(grid_size(20, 10, 48), (20, 10));
        assert_eq!(grid_size(0, 0, 48), (1, 1));
        assert_eq!(grid_size(4000, 4000, 10_000), (256, 256));
    }

    #[test]
    fn bgra_rows_become_luma() {
        // 2×1: white, then pure blue (B first in BGRA).
        let pixels = [255, 255, 255, 0, 255, 0, 0, 0];
        assert_eq!(luma_from_bgra(&pixels, 2, 1), [255, 18]);
        // Short buffers never read past the end.
        assert_eq!(luma_from_bgra(&pixels[..4], 2, 1), [255]);
    }

    /// Times a real sample of the primary screen's top-left area.
    /// `cargo test -p idea-core --release backdrop_luma -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn sample_timing() {
        let area = Rect { left: 0, top: 0, right: 1280, bottom: 800 };
        let _ = sample(area, DEFAULT_COLUMNS);
        let runs = 20;
        let start = std::time::Instant::now();
        let mut last = None;
        for _ in 0..runs {
            last = sample(area, DEFAULT_COLUMNS).unwrap();
        }
        let per = start.elapsed() / runs;
        let grid = last.expect("no wallpaper window");
        let mean = grid.luma.iter().map(|&v| v as u32).sum::<u32>() / grid.luma.len() as u32;
        println!("{}x{} grid, mean luma {mean}, {per:?} per sample", grid.cols, grid.rows);
    }
}
