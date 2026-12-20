//! Live (animated) wallpapers from Lively Wallpaper, Wallpaper Engine and
//! similar apps. They draw into their own window parked behind the desktop
//! icons, so there is no image file to read: we find that render window and
//! capture it with `PrintWindow`, which returns the wallpaper alone, without
//! the icons (capturing Progman or its WorkerW would include them).
//!
//! Window layouts handled:
//! * Windows 11 24H2 and later: the render window is a direct child of
//!   `Progman`, next to `SHELLDLL_DefView` (icons) and a `WorkerW`; some apps
//!   put it inside that `WorkerW` instead.
//! * Older builds: the render window is a child of a top-level `WorkerW` that
//!   has no `SHELLDLL_DefView`.

use anyhow::Result;

/// A screen rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        (right > left && bottom > top).then(|| Rect { x: left, y: top, width: right - left, height: bottom - top })
    }

    fn area(&self) -> i64 {
        self.width as i64 * self.height as i64
    }
}

/// One captured frame: the part of the live wallpaper behind `target`.
pub struct Frame {
    /// Where the frame sits on screen (physical pixels).
    pub rect: Rect,
    pub jpeg: Vec<u8>,
}

impl Frame {
    /// `[x, y, width, height]` as little-endian i32, then the JPEG bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(16 + self.jpeg.len());
        for value in [self.rect.x, self.rect.y, self.rect.width, self.rect.height] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&self.jpeg);
        bytes
    }
}

/// Size of the output frame: the crop scaled down to at most `max_width`.
pub fn output_size(crop: &Rect, max_width: u32) -> (i32, i32) {
    let max_width = max_width.max(1) as i32;
    if crop.width <= max_width {
        return (crop.width, crop.height);
    }
    let height = (crop.height as i64 * max_width as i64 / crop.width as i64).max(1) as i32;
    (max_width, height)
}

/// Captures the live wallpaper behind `target` (the launcher window's client
/// area). `Ok(None)` when no live wallpaper app is running.
pub fn capture(target: Rect, max_width: u32, quality: u8) -> Result<Option<Frame>> {
    imp::capture(target, max_width, quality)
}

#[cfg(windows)]
mod imp {
    use super::{output_size, Frame, Rect};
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
        EnumWindows, FindWindowW, GetClassNameW, GetWindow, GetWindowRect, IsWindowVisible, GW_CHILD, GW_HWNDNEXT,
    };

    /// Renders DirectX / DirectComposition content too (Windows 8.1+).
    const PW_RENDERFULLCONTENT: u32 = 0x2;
    /// Ignore tiny helper windows; a wallpaper covers at least a small monitor.
    const MIN_SIDE: i32 = 200;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn class_name(hwnd: HWND) -> String {
        let mut buffer = [0u16; 256];
        let len = GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        String::from_utf16_lossy(&buffer[..len.max(0) as usize])
    }

    unsafe fn children(parent: HWND) -> Vec<HWND> {
        let mut list = vec![];
        let mut child = GetWindow(parent, GW_CHILD);
        while !child.is_null() {
            list.push(child);
            child = GetWindow(child, GW_HWNDNEXT);
        }
        list
    }

    unsafe fn window_rect(hwnd: HWND) -> Option<Rect> {
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return None;
        }
        Some(Rect { x: rect.left, y: rect.top, width: rect.right - rect.left, height: rect.bottom - rect.top })
    }

    unsafe extern "system" fn collect_top_level(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = &mut *(lparam as *mut Vec<HWND>);
        list.push(hwnd);
        1
    }

    /// Windows that may hold a live wallpaper, in no particular order.
    unsafe fn candidates() -> Vec<HWND> {
        let mut found = vec![];
        let progman = FindWindowW(wide("Progman").as_ptr(), std::ptr::null());
        if !progman.is_null() {
            for child in children(progman) {
                match class_name(child).as_str() {
                    "SHELLDLL_DefView" => {}
                    "WorkerW" => found.extend(children(child)),
                    _ => found.push(child),
                }
            }
        }
        let mut top_level: Vec<HWND> = vec![];
        EnumWindows(Some(collect_top_level), &mut top_level as *mut Vec<HWND> as LPARAM);
        for window in top_level {
            if class_name(window) != "WorkerW" {
                continue;
            }
            let kids = children(window);
            if kids.iter().any(|&kid| class_name(kid) == "SHELLDLL_DefView") {
                continue;
            }
            found.extend(kids);
        }
        found.retain(|&hwnd| {
            IsWindowVisible(hwnd) != 0
                && window_rect(hwnd).is_some_and(|rect| rect.width >= MIN_SIDE && rect.height >= MIN_SIDE)
        });
        found
    }

    /// The candidate covering most of `target`.
    unsafe fn pick(target: &Rect) -> Option<(HWND, Rect, Rect)> {
        candidates()
            .into_iter()
            .filter_map(|hwnd| {
                let rect = window_rect(hwnd)?;
                let overlap = rect.intersect(target)?;
                Some((hwnd, rect, overlap))
            })
            .max_by_key(|(_, _, overlap)| overlap.area())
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

    pub fn capture(target: Rect, max_width: u32, quality: u8) -> Result<Option<Frame>> {
        unsafe {
            let Some((hwnd, window, overlap)) = pick(&target) else {
                return Ok(None);
            };
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return Err(anyhow!("無法取得螢幕繪圖裝置"));
            }
            let mut gdi = Gdi { screen, dcs: vec![], objects: vec![] };

            // Full render window first: PrintWindow cannot crop.
            let source_dc = CreateCompatibleDC(screen);
            gdi.dcs.push(source_dc);
            let source_bitmap = CreateCompatibleBitmap(screen, window.width, window.height);
            if source_dc.is_null() || source_bitmap.is_null() {
                return Err(anyhow!("無法建立桌布擷取緩衝區"));
            }
            gdi.objects.push(source_bitmap);
            SelectObject(source_dc, source_bitmap);
            if PrintWindow(hwnd, source_dc, PW_RENDERFULLCONTENT) == 0 {
                return Ok(None);
            }

            // Then crop to the part behind the launcher and scale it down.
            let (out_width, out_height) = output_size(&overlap, max_width);
            let out_dc = CreateCompatibleDC(screen);
            gdi.dcs.push(out_dc);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: out_width,
                biHeight: -out_height, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut core::ffi::c_void = null_mut();
            let dib = CreateDIBSection(out_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if out_dc.is_null() || dib.is_null() || bits.is_null() {
                return Err(anyhow!("無法建立桌布影格緩衝區"));
            }
            gdi.objects.push(dib);
            SelectObject(out_dc, dib);
            // COLORONCOLOR is far cheaper than HALFTONE and fine for a backdrop.
            SetStretchBltMode(out_dc, COLORONCOLOR as _);
            StretchBlt(
                out_dc,
                0,
                0,
                out_width,
                out_height,
                source_dc,
                overlap.x - window.x,
                overlap.y - window.y,
                overlap.width,
                overlap.height,
                SRCCOPY,
            );
            GdiFlush();
            let pixels = std::slice::from_raw_parts(bits as *const u8, (out_width * out_height * 4) as usize);

            let mut jpeg = Vec::with_capacity(pixels.len() / 10);
            jpeg_encoder::Encoder::new(&mut jpeg, quality)
                .encode(pixels, out_width as u16, out_height as u16, jpeg_encoder::ColorType::Bgra)
                .map_err(|e| anyhow!("桌布影格編碼失敗：{e}"))?;
            Ok(Some(Frame { rect: overlap, jpeg }))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Frame, Rect};
    use anyhow::Result;

    pub fn capture(_target: Rect, _max_width: u32, _quality: u8) -> Result<Option<Frame>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersects_rectangles() {
        let screen = Rect { x: 0, y: 0, width: 1920, height: 1080 };
        let window = Rect { x: -100, y: 900, width: 800, height: 600 };
        assert_eq!(screen.intersect(&window), Some(Rect { x: 0, y: 900, width: 700, height: 180 }));
        let elsewhere = Rect { x: 1920, y: 0, width: 100, height: 100 };
        assert_eq!(screen.intersect(&elsewhere), None);
    }

    #[test]
    fn scales_down_to_max_width() {
        let crop = Rect { x: 0, y: 0, width: 2560, height: 1440 };
        assert_eq!(output_size(&crop, 1280), (1280, 720));
        assert_eq!(output_size(&crop, 4000), (2560, 1440));
    }

    #[test]
    fn frame_bytes_have_header() {
        let frame = Frame { rect: Rect { x: -8, y: 2, width: 3, height: 4 }, jpeg: vec![0xFF, 0xD8] };
        let bytes = frame.into_bytes();
        assert_eq!(&bytes[0..4], &(-8i32).to_le_bytes());
        assert_eq!(&bytes[12..16], &4i32.to_le_bytes());
        assert_eq!(&bytes[16..], &[0xFF, 0xD8]);
    }
}
