//! The window behind the truly transparent launcher ("真透明").
//!
//! A see-through window shows whatever lies behind it, other apps included.
//! To show only the wallpaper, a borderless "backdrop" window is kept
//! directly below the launcher in z-order and filled with a DWM thumbnail of
//! the desktop (Progman, which also holds Lively / Wallpaper Engine). The
//! desktop icons inside that area are hidden by [`crate::icon_cutout`], so
//! the thumbnail shows the wallpaper only. DWM composites the thumbnail on
//! the GPU at full frame rate: no captures, no CPU copies.
//!
//! Must be used from the thread that runs the window's event loop (the
//! backdrop's messages are pumped there). Windows only; a no-op elsewhere.

use crate::icon_cutout::Rect;

/// The backdrop window and its thumbnail, as raw handles.
#[derive(Debug, Default)]
pub struct Backdrop {
    hwnd: isize,
    thumbnail: isize,
    /// The Progman window the thumbnail shows, to notice Explorer restarts.
    source: isize,
}

impl Backdrop {
    /// Covers `rect` (physical screen px), directly below `launcher`.
    /// Returns false if the backdrop could not be shown.
    pub fn show(&mut self, launcher: isize, rect: Rect) -> bool {
        imp::show(self, launcher, rect)
    }

    pub fn hide(&mut self) {
        imp::hide(self)
    }

    pub fn destroy(&mut self) {
        imp::destroy(self)
    }
}

/// The launcher's visible bounds (without the invisible resize borders), or
/// `None` when it is minimised or hidden.
pub fn visible_bounds(hwnd: isize) -> Option<Rect> {
    imp::visible_bounds(hwnd)
}

#[cfg(windows)]
mod imp {
    use super::{Backdrop, Rect};
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
        DWMWA_EXTENDED_FRAME_BOUNDS, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
        DWM_TNP_RECTSOURCE, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
    };
    use windows_sys::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GetWindowRect, IsIconic, IsWindow,
        IsWindowVisible, RegisterClassW, SetWindowPos, ShowWindow, HTTRANSPARENT, SWP_NOACTIVATE,
        SWP_NOOWNERZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, MA_NOACTIVATE,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            // Never take clicks or focus; the launcher covers it anyway.
            WM_NCHITTEST => HTTRANSPARENT as LRESULT,
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn class_name() -> &'static [u16] {
        static CLASS: OnceLock<Vec<u16>> = OnceLock::new();
        CLASS.get_or_init(|| {
            let name = wide("IdeaLauncherWallpaperBackdrop");
            unsafe {
                let class = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(window_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: GetModuleHandleW(std::ptr::null()),
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: GetStockObject(BLACK_BRUSH) as HBRUSH,
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: name.as_ptr(),
                };
                RegisterClassW(&class);
            }
            name
        })
    }

    unsafe fn rect_of(hwnd: HWND) -> Option<Rect> {
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        (GetWindowRect(hwnd, &mut rect) != 0).then_some(Rect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        })
    }

    pub fn visible_bounds(hwnd: isize) -> Option<Rect> {
        let hwnd = hwnd as HWND;
        unsafe {
            if hwnd.is_null() || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return None;
            }
            let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            let ok = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                &mut rect as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            ) == 0;
            if ok && rect.right > rect.left && rect.bottom > rect.top {
                Some(Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom })
            } else {
                rect_of(hwnd)
            }
        }
    }

    unsafe fn ensure_window(backdrop: &mut Backdrop) -> Option<HWND> {
        if backdrop.hwnd != 0 && IsWindow(backdrop.hwnd as HWND) != 0 {
            return Some(backdrop.hwnd as HWND);
        }
        backdrop.hwnd = 0;
        backdrop.thumbnail = 0;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class_name().as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return None;
        }
        backdrop.hwnd = hwnd as isize;
        Some(hwnd)
    }

    /// Registers (or re-registers after an Explorer restart) the thumbnail.
    unsafe fn ensure_thumbnail(backdrop: &mut Backdrop, hwnd: HWND) -> Option<HWND> {
        let progman = FindWindowW(wide("Progman").as_ptr(), std::ptr::null());
        if progman.is_null() {
            return None;
        }
        if backdrop.thumbnail != 0 && backdrop.source == progman as isize {
            return Some(progman);
        }
        if backdrop.thumbnail != 0 {
            DwmUnregisterThumbnail(backdrop.thumbnail);
            backdrop.thumbnail = 0;
        }
        let mut thumbnail = 0isize;
        if DwmRegisterThumbnail(hwnd, progman, &mut thumbnail) != 0 {
            return None;
        }
        backdrop.thumbnail = thumbnail;
        backdrop.source = progman as isize;
        Some(progman)
    }

    unsafe fn update_thumbnail(backdrop: &Backdrop, progman: HWND, rect: Rect) -> bool {
        let Some(origin) = rect_of(progman) else { return false };
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_RECTSOURCE
                | DWM_TNP_OPACITY
                | DWM_TNP_VISIBLE
                | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT { left: 0, top: 0, right: width, bottom: height },
            rcSource: RECT {
                left: rect.left - origin.left,
                top: rect.top - origin.top,
                right: rect.right - origin.left,
                bottom: rect.bottom - origin.top,
            },
            opacity: 255,
            fVisible: 1,
            fSourceClientAreaOnly: 0,
        };
        DwmUpdateThumbnailProperties(backdrop.thumbnail, &properties) == 0
    }

    pub fn show(backdrop: &mut Backdrop, launcher: isize, rect: Rect) -> bool {
        unsafe {
            let Some(hwnd) = ensure_window(backdrop) else { return false };
            let mut ok = false;
            for _ in 0..2 {
                let Some(progman) = ensure_thumbnail(backdrop, hwnd) else { break };
                if update_thumbnail(backdrop, progman, rect) {
                    ok = true;
                    break;
                }
                // Stale thumbnail (Explorer restarted): register again.
                DwmUnregisterThumbnail(backdrop.thumbnail);
                backdrop.thumbnail = 0;
            }
            // Directly below the launcher, so no other window can sit between.
            SetWindowPos(
                hwnd,
                launcher as HWND,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            if IsWindowVisible(hwnd) == 0 {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                SetWindowPos(hwnd, launcher as HWND, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOOWNERZORDER | 0x0001 | 0x0002);
            }
            ok
        }
    }

    pub fn hide(backdrop: &mut Backdrop) {
        if backdrop.hwnd != 0 {
            unsafe {
                ShowWindow(backdrop.hwnd as HWND, SW_HIDE);
            }
        }
    }

    pub fn destroy(backdrop: &mut Backdrop) {
        unsafe {
            if backdrop.thumbnail != 0 {
                DwmUnregisterThumbnail(backdrop.thumbnail);
            }
            if backdrop.hwnd != 0 {
                DestroyWindow(backdrop.hwnd as HWND);
            }
        }
        *backdrop = Backdrop::default();
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Backdrop, Rect};
    pub fn visible_bounds(_hwnd: isize) -> Option<Rect> {
        None
    }
    pub fn show(_backdrop: &mut Backdrop, _launcher: isize, _rect: Rect) -> bool {
        false
    }
    pub fn hide(_backdrop: &mut Backdrop) {}
    pub fn destroy(_backdrop: &mut Backdrop) {}
}
