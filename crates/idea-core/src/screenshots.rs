//! Screenshots of all instances in one place.
//!
//! The list only reads file names and sizes. Pictures are requested one by one
//! as they scroll into view; a small JPEG of each is cached in the data folder,
//! because decoding a full screenshot takes far longer than reading a file.

use crate::content::pack::safe_relative_path;
use crate::instances::InstanceService;
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const THUMB_WIDTH: usize = 480;
const MAX_FILE: u64 = 100 * 1024 * 1024;
/// 8K screenshots have 33 million pixels.
const MAX_PIXELS: u64 = 140_000_000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Screenshot {
    pub instance_id: String,
    pub instance_name: String,
    pub file_name: String,
    pub size: u64,
    pub modified: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotRef {
    pub instance_id: String,
    pub file_name: String,
}

fn mime(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    if lower.ends_with(".png") {
        Some("image/png")
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        Some("image/jpeg")
    } else {
        None
    }
}

fn data_url(mime: &str, data: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data))
}

fn modified(meta: &std::fs::Metadata) -> i64 {
    meta.modified().map(|t| chrono::DateTime::<chrono::Utc>::from(t).timestamp_millis()).unwrap_or(0)
}

/// Changes whenever the picture does.
fn cache_name(path: &Path, size: u64, modified: i64) -> String {
    format!("{}.jpg", crate::util::sha1_hex(format!("{}|{size}|{modified}", path.display()).as_bytes()))
}

/// Shrinks a PNG by averaging, and encodes it as JPEG.
fn thumbnail(png: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    if width as u64 * height as u64 > MAX_PIXELS {
        bail!("圖片太大");
    }
    let mut pixels = vec![0; reader.output_buffer_size().ok_or_else(|| anyhow!("圖片太大"))?];
    let info = reader.next_frame(&mut pixels)?;
    let channels = info.color_type.samples();
    let color = channels >= 3;
    let out_width = width.min(THUMB_WIDTH);
    let out_height = (height * out_width / width).clamp(1, THUMB_WIDTH * 4);
    let mut out = Vec::with_capacity(out_width * out_height * 3);
    for y in 0..out_height {
        let (top, bottom) = (y * height / out_height, ((y + 1) * height).div_ceil(out_height));
        for x in 0..out_width {
            let (left, right) = (x * width / out_width, ((x + 1) * width).div_ceil(out_width));
            let mut sum = [0u32; 3];
            for row in top..bottom {
                let line = &pixels[row * info.line_size..];
                for pixel in line[left * channels..right * channels].chunks_exact(channels) {
                    for (index, total) in sum.iter_mut().enumerate() {
                        *total += pixel[if color { index } else { 0 }] as u32;
                    }
                }
            }
            let count = ((bottom - top) * (right - left)) as u32;
            out.extend(sum.map(|total| (total / count) as u8));
        }
    }
    let mut jpeg = vec![];
    jpeg_encoder::Encoder::new(&mut jpeg, 82).encode(
        &out,
        out_width as u16,
        out_height as u16,
        jpeg_encoder::ColorType::Rgb,
    )?;
    Ok(jpeg)
}

fn cached_thumbnail(path: &Path, cache: &Path) -> Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    let target = cache.join(cache_name(path, meta.len(), modified(&meta)));
    if let Ok(data) = std::fs::read(&target) {
        if data.starts_with(&[0xff, 0xd8]) && data.ends_with(&[0xff, 0xd9]) {
            return Ok(data);
        }
    }
    let data = std::fs::read(path)?;
    if !data.starts_with(&[137, 80, 78, 71]) {
        // Mods may save JPEG files; those are shown as they are.
        return Ok(data);
    }
    let jpeg = thumbnail(&data).context("無法讀取這張截圖")?;
    std::fs::create_dir_all(cache)?;
    let tmp = cache.join(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, &jpeg)?;
    let _ = std::fs::rename(&tmp, &target).inspect_err(|_| drop(std::fs::remove_file(&tmp)));
    Ok(jpeg)
}

/// Removes cached pictures whose screenshot is gone.
fn prune(cache: &Path, keep: &HashSet<String>) {
    for entry in std::fs::read_dir(cache).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let own = name.strip_suffix(".jpg").is_some_and(|n| n.len() == 40 && n.chars().all(|c| c.is_ascii_hexdigit()));
        if own && !keep.contains(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

impl InstanceService {
    fn thumbnails(&self) -> PathBuf {
        self.paths.data().join("cache").join("screenshots")
    }

    fn screenshot_path(&self, item: &ScreenshotRef) -> Result<PathBuf> {
        let name = &item.file_name;
        if name.contains('/') || safe_relative_path(name).is_err() || mime(name).is_none() {
            bail!("截圖名稱不正確");
        }
        let path = self.instance_path(&item.instance_id)?.join("screenshots").join(name);
        let meta = std::fs::symlink_metadata(&path).map_err(|_| anyhow!("找不到這張截圖"))?;
        if !meta.is_file() || meta.len() > MAX_FILE {
            bail!("無法讀取這張截圖");
        }
        Ok(path)
    }

    /// Every screenshot, newest first.
    pub async fn screenshots(&self) -> Result<Vec<Screenshot>> {
        let records = self.all_records().await;
        let cache = self.thumbnails();
        Ok(tokio::task::spawn_blocking(move || {
            let (mut out, mut keep) = (vec![], HashSet::new());
            for (path, record) in records {
                let folder = path.with_file_name("screenshots");
                for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                    let Some(name) = entry.file_name().to_str().map(String::from) else { continue };
                    let Ok(meta) = entry.metadata() else { continue };
                    if !meta.is_file() || mime(&name).is_none() {
                        continue;
                    }
                    keep.insert(cache_name(&entry.path(), meta.len(), modified(&meta)));
                    out.push(Screenshot {
                        instance_id: record.id.clone(),
                        instance_name: record.name.clone(),
                        file_name: name,
                        size: meta.len(),
                        modified: modified(&meta),
                    });
                }
            }
            prune(&cache, &keep);
            out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.file_name.cmp(&b.file_name)));
            out
        })
        .await?)
    }

    /// Small version as a data URL.
    pub async fn screenshot_thumbnail(&self, item: ScreenshotRef) -> Result<String> {
        // Full screenshots take up to 130 MB each while they are decoded.
        static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
        let path = self.screenshot_path(&item)?;
        let cache = self.thumbnails();
        let _permit = LIMIT.acquire().await?;
        let data = tokio::task::spawn_blocking(move || cached_thumbnail(&path, &cache)).await??;
        Ok(data_url("image/jpeg", &data))
    }

    /// The original file as a data URL.
    pub async fn screenshot_image(&self, item: ScreenshotRef) -> Result<String> {
        let path = self.screenshot_path(&item)?;
        let data = tokio::fs::read(&path).await?;
        Ok(data_url(mime(&item.file_name).unwrap_or("image/png"), &data))
    }

    /// Moves a screenshot to the recycle bin.
    pub async fn delete_screenshot(&self, item: ScreenshotRef) -> Result<()> {
        let path = self.screenshot_path(&item)?;
        tokio::task::spawn_blocking(move || trash::delete(&path).map_err(|e| anyhow!("無法移到資源回收筒：{e}"))).await?
    }

    pub fn open_screenshot(&self, item: ScreenshotRef) -> Result<()> {
        crate::util::open_path(&self.screenshot_path(&item)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn picture(width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![];
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        let pixels: Vec<u8> = (0..width * height).flat_map(|i| [if i % width < width / 2 { 250 } else { 10 }, 100, 100]).collect();
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        out
    }

    #[test]
    fn makes_small_pictures() {
        let jpeg = thumbnail(&picture(1920, 1080)).unwrap();
        // SOF0 holds height and width.
        let at = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        assert_eq!(jpeg[at + 5..at + 9], [1, 14, 1, 224]);
        assert!(jpeg.len() < 40_000);
        assert!(thumbnail(&picture(3, 1)).is_ok());
        assert!(thumbnail(&picture(1920, 1080)[..500]).is_err());
    }

    #[tokio::test]
    async fn lists_caches_and_checks_paths() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::LauncherPaths::new(dir.path().join("data"), dir.path().join("dl"));
        let s = crate::core::Core::new(paths, Arc::new(crate::events::NullSink)).instances;
        for id in ["aaaa", "bbbb"] {
            let path = s.instance_path(id).unwrap();
            std::fs::create_dir_all(path.join("screenshots")).unwrap();
            let json = serde_json::json!({"id": id, "name": id, "version": "1", "gamePath": path});
            std::fs::write(path.join("instance.json"), json.to_string()).unwrap();
        }
        let shots = s.instance_path("bbbb").unwrap().join("screenshots");
        std::fs::write(shots.join("one.png"), picture(800, 400)).unwrap();
        std::fs::write(shots.join("notes.txt"), "x").unwrap();
        let list = s.screenshots().await.unwrap();
        assert_eq!(list.len(), 1);
        let item = ScreenshotRef { instance_id: "bbbb".into(), file_name: "one.png".into() };
        let url = s.screenshot_thumbnail(item.clone()).await.unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert_eq!(std::fs::read_dir(s.thumbnails()).unwrap().count(), 1);
        assert_eq!(s.screenshot_thumbnail(item.clone()).await.unwrap(), url);
        assert!(s.screenshot_image(item).await.unwrap().starts_with("data:image/png"));
        for bad in ["../one.png", "..", "notes.txt", "missing.png"] {
            assert!(s.screenshot_path(&ScreenshotRef { instance_id: "bbbb".into(), file_name: bad.into() }).is_err());
        }
        std::fs::remove_file(shots.join("one.png")).unwrap();
        assert!(s.screenshots().await.unwrap().is_empty());
        assert_eq!(std::fs::read_dir(s.thumbnails()).unwrap().count(), 0);
    }

    /// Times one real picture without changing it: `SHOT=<file>`.
    #[test]
    #[ignore]
    fn real_picture() {
        let data = std::fs::read(std::env::var("SHOT").unwrap()).unwrap();
        let started = std::time::Instant::now();
        let jpeg = thumbnail(&data).unwrap();
        println!("{} KB -> {} KB in {:?}", data.len() / 1024, jpeg.len() / 1024, started.elapsed());
        if let Ok(out) = std::env::var("OUT") {
            std::fs::write(out, jpeg).unwrap();
        }
    }
}
