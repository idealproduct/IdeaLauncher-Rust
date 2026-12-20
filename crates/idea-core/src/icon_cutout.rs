//! Hides the desktop icons behind the launcher window for the truly
//! transparent background ("真透明").
//!
//! The desktop icons are drawn by Explorer's list view (Progman >
//! SHELLDLL_DefView > SysListView32). Giving that window a region that
//! excludes the launcher's rectangle makes the icons vanish only there; the
//! wallpaper (including Lively / Wallpaper Engine, which sit below the icons)
//! keeps showing through the see-through launcher window.
//!
//! The region lives in Explorer's window, so it must always be removed again:
//! on minimise, close, exit and panic, and via a marker file after a crash.
//! Windows only; a no-op elsewhere.

use std::path::PathBuf;
use std::sync::Mutex;

/// A rectangle in physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Default)]
struct State {
    enabled: bool,
    /// Shows only the wallpaper behind the launcher.
    backdrop: crate::wallpaper_backdrop::Backdrop,
    /// Whether a region of ours is (probably) on the icon list view.
    applied: bool,
}

/// Tracks whether the cut-out is wanted and keeps Explorer's window in step.
pub struct IconCutout {
    marker: PathBuf,
    state: Mutex<State>,
}

impl IconCutout {
    /// `marker` is a file that exists while a region is applied; if it is
    /// still there at startup the launcher crashed with icons hidden, so the
    /// region is removed right away.
    pub fn new(marker: PathBuf) -> Self {
        if marker.exists() {
            imp::clear();
            let _ = std::fs::remove_file(&marker);
        }
        Self { marker, state: Mutex::new(State::default()) }
    }

    pub fn enabled(&self) -> bool {
        self.lock().enabled
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.lock().enabled = enabled;
    }

    /// When enabled and the launcher window `hwnd` (as an integer) is shown:
    /// cuts its visible bounds out of the icons and puts the wallpaper
    /// backdrop right behind it. Otherwise removes both (the backdrop is only
    /// hidden while enabled, e.g. when minimised). Call on the event loop
    /// thread, which owns the backdrop window.
    pub fn sync_window(&self, hwnd: isize) {
        let mut state = self.lock();
        let rect = if state.enabled { crate::wallpaper_backdrop::visible_bounds(hwnd) } else { None };
        match rect {
            Some(rect) => {
                if !state.applied {
                    if let Some(parent) = self.marker.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::write(&self.marker, b"");
                }
                state.applied = imp::cut(rect) || state.applied;
                state.backdrop.show(hwnd, rect);
            }
            None => {
                if state.enabled {
                    state.backdrop.hide();
                } else {
                    state.backdrop.destroy();
                }
                self.clear_locked(&mut state);
            }
        }
    }

    /// Removes our region and the backdrop. Call on the event loop thread.
    pub fn clear(&self) {
        let mut state = self.lock();
        state.backdrop.destroy();
        self.clear_locked(&mut state);
    }

    fn clear_locked(&self, state: &mut State) {
        if state.applied || self.marker.exists() {
            imp::clear();
            state.applied = false;
            let _ = std::fs::remove_file(&self.marker);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Removes any region from the icon list view without touching state, for
/// panic hooks (where a lock might already be held).
pub fn force_clear() {
    imp::clear();
}

/// The region left after cutting `hole` out of a `width` x `height` window,
/// in that window's coordinates: the hole clipped to the window, or `None`
/// when they do not overlap.
pub fn clip_hole(width: i32, height: i32, hole: Rect) -> Option<Rect> {
    let clipped = Rect {
        left: hole.left.max(0),
        top: hole.top.max(0),
        right: hole.right.min(width),
        bottom: hole.bottom.min(height),
    };
    (clipped.left < clipped.right && clipped.top < clipped.bottom).then_some(clipped)
}

#[cfg(windows)]
mod imp {
    use super::{clip_hole, Rect};
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, RGN_DIFF};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, FindWindowW, GetWindowRect,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn find_child(parent: HWND, class: &str) -> HWND {
        FindWindowExW(parent, std::ptr::null_mut(), wide(class).as_ptr(), std::ptr::null())
    }

    unsafe extern "system" fn find_defview(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let defview = find_child(hwnd, "SHELLDLL_DefView");
        if defview.is_null() {
            return 1;
        }
        *(lparam as *mut HWND) = defview;
        0
    }

    /// The desktop icon list view; looked up every time since Explorer may
    /// have restarted.
    unsafe fn icon_list_view() -> Option<HWND> {
        let progman = FindWindowW(wide("Progman").as_ptr(), std::ptr::null());
        let mut defview = if progman.is_null() { std::ptr::null_mut() } else { find_child(progman, "SHELLDLL_DefView") };
        if defview.is_null() {
            // Older layouts: the DefView sits in a top-level WorkerW.
            EnumWindows(Some(find_defview), &mut defview as *mut HWND as LPARAM);
        }
        if defview.is_null() {
            return None;
        }
        let list = find_child(defview, "SysListView32");
        (!list.is_null()).then_some(list)
    }

    unsafe fn rect_of(hwnd: HWND) -> Option<Rect> {
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return None;
        }
        Some(Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom })
    }

    /// Sets the list view's region to itself minus `screen` (physical px).
    pub fn cut(screen: Rect) -> bool {
        unsafe {
            let Some(list) = icon_list_view() else { return false };
            let Some(bounds) = rect_of(list) else { return false };
            let width = bounds.right - bounds.left;
            let height = bounds.bottom - bounds.top;
            let hole = Rect {
                left: screen.left - bounds.left,
                top: screen.top - bounds.top,
                right: screen.right - bounds.left,
                bottom: screen.bottom - bounds.top,
            };
            let Some(hole) = clip_hole(width, height, hole) else {
                // Not over the desktop at all (another monitor setup): no cut.
                SetWindowRgn(list, std::ptr::null_mut(), 1);
                return true;
            };
            let full = CreateRectRgn(0, 0, width, height);
            let cut = CreateRectRgn(hole.left, hole.top, hole.right, hole.bottom);
            CombineRgn(full, full, cut, RGN_DIFF);
            DeleteObject(cut);
            // On success the system owns the region.
            if SetWindowRgn(list, full, 1) == 0 {
                DeleteObject(full);
                return false;
            }
            true
        }
    }

    pub fn clear() {
        unsafe {
            if let Some(list) = icon_list_view() {
                SetWindowRgn(list, std::ptr::null_mut(), 1);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Rect;
    pub fn cut(_screen: Rect) -> bool {
        false
    }
    pub fn clear() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hole_is_clipped_to_the_window() {
        let hole = Rect { left: -50, top: 100, right: 300, bottom: 2000 };
        assert_eq!(clip_hole(1920, 1080, hole), Some(Rect { left: 0, top: 100, right: 300, bottom: 1080 }));
    }

    #[test]
    fn hole_outside_the_window_is_none() {
        assert_eq!(clip_hole(1920, 1080, Rect { left: 2000, top: 0, right: 2500, bottom: 500 }), None);
    }

    #[test]
    fn stale_marker_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("icon-cutout.active");
        std::fs::write(&marker, b"").unwrap();
        let cutout = IconCutout::new(marker.clone());
        assert!(!marker.exists());
        assert!(!cutout.enabled());
    }
}
