//! Reads the current desktop wallpaper so the UI can paint it behind the
//! launcher (the "transparent" background), without the desktop icons that a
//! truly transparent window would reveal.

use anyhow::{anyhow, Result};
use base64::Engine;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Wallpapers above this size are not sent to the UI (a data URL that large
/// would stall the webview).
const MAX_WALLPAPER_BYTES: u64 = 40 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Wallpaper {
    /// Changes whenever the wallpaper file changes; lets the UI skip
    /// re-downloading an unchanged image.
    pub key: String,
    /// `data:` URL of the image; `None` when the caller already holds `key`.
    pub data_url: Option<String>,
}

/// Returns the wallpaper, or `None` when the desktop has no image wallpaper
/// (solid colour) or the platform is unsupported.
pub fn current(known_key: Option<&str>) -> Result<Option<Wallpaper>> {
    let Some(path) = wallpaper_path() else {
        return Ok(None);
    };
    let meta = std::fs::metadata(&path)?;
    if meta.len() > MAX_WALLPAPER_BYTES {
        return Err(anyhow!("桌布檔案過大（{} MB）", meta.len() / 1024 / 1024));
    }
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let key = format!("{}|{}|{}", path.display(), meta.len(), modified);
    if known_key == Some(key.as_str()) {
        return Ok(Some(Wallpaper { key, data_url: None }));
    }
    let bytes = std::fs::read(&path)?;
    let Some(mime) = sniff_mime(&bytes) else {
        return Err(anyhow!("無法辨識的桌布格式：{}", path.display()));
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(Some(Wallpaper { key, data_url: Some(format!("data:{mime};base64,{encoded}")) }))
}

/// Detects the image type from magic bytes. `TranscodedWallpaper` has no
/// extension, so the file name cannot be trusted.
pub fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn existing_file(path: PathBuf) -> Option<PathBuf> {
    path.is_file().then_some(path)
}

/// Windows keeps a re-encoded copy of whatever is on the desktop (including
/// slideshow and Spotlight images) in `TranscodedWallpaper`.
#[cfg_attr(not(windows), allow(dead_code))]
fn transcoded_wallpaper() -> Option<PathBuf> {
    let app_data = std::env::var_os("APPDATA")?;
    let themes = Path::new(&app_data).join("Microsoft").join("Windows").join("Themes");
    existing_file(themes.join("TranscodedWallpaper"))
        .or_else(|| existing_file(themes.join("CachedFiles").join("TranscodedWallpaper.jpg")))
}

#[cfg(windows)]
fn wallpaper_path() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETDESKWALLPAPER};

    let mut buffer = [0u16; 1024];
    // SAFETY: the buffer outlives the call and its length is passed in.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETDESKWALLPAPER, buffer.len() as u32, buffer.as_mut_ptr().cast(), 0)
    };
    let configured = if ok != 0 {
        let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        let value = std::ffi::OsString::from_wide(&buffer[..len]);
        (!value.is_empty()).then(|| PathBuf::from(value))
    } else {
        None
    };
    // An empty value means a solid colour; the transcoded copy may then be
    // stale, so only fall back to it when a wallpaper is configured but its
    // source file is gone (moved, or a slideshow/Spotlight image).
    match configured {
        Some(path) if sniffable(&path) => Some(path),
        Some(_) => transcoded_wallpaper(),
        None => None,
    }
}

#[cfg(windows)]
fn sniffable(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 12];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut head))
        .map(|_| sniff_mime(&head).is_some())
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn wallpaper_path() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_common_formats() {
        assert_eq!(sniff_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff_mime(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(sniff_mime(b"BM......"), Some("image/bmp"));
        assert_eq!(sniff_mime(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_mime(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff_mime(b"<svg"), None);
        assert_eq!(sniff_mime(&[]), None);
    }
}
