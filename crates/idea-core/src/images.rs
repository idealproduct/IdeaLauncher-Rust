//! Instance icon helpers (port of `InstanceImages.ts`).

use base64::Engine;
use once_cell::sync::Lazy;
use regex::Regex;
use std::path::Path;

pub const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;

pub fn image_data_url(data: &[u8]) -> Option<String> {
    if data.is_empty() || data.len() > MAX_ICON_BYTES {
        return None;
    }
    let mime = if data.len() >= 24 && data.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
        "image/png"
    } else if data.len() >= 4 && data.starts_with(&[255, 216, 255]) {
        "image/jpeg"
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return None;
    };
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data)))
}

static SAVED_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^data:image/(?:png|jpeg|webp);base64,([A-Za-z0-9+/=]+)$").unwrap());

/// Re-validates a stored data URL icon.
pub fn saved_icon(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.len() as f64 > MAX_ICON_BYTES as f64 * 1.4 {
        return None;
    }
    let caps = SAVED_RE.captures(value)?;
    let data = base64::engine::general_purpose::STANDARD.decode(&caps[1]).ok()?;
    image_data_url(&data)
}

pub fn local_instance_icon(root: &Path) -> Option<String> {
    for name in ["icon.png", "pack.png", "instance.png"] {
        let path = root.join(name);
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if !meta.is_file() || meta.len() as usize > MAX_ICON_BYTES {
            continue;
        }
        if let Some(icon) = std::fs::read(&path).ok().and_then(|d| image_data_url(&d)) {
            return Some(icon);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_images() {
        let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
        png.extend([0u8; 20]);
        let url = image_data_url(&png).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        assert_eq!(saved_icon(Some(&url)), Some(url.clone()));
        assert_eq!(image_data_url(b"GIF89a"), None);
        assert_eq!(saved_icon(Some("data:image/gif;base64,AAAA")), None);
    }
}
