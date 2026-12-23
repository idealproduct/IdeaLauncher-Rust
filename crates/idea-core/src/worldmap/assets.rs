//! Block models, textures and biome colours, read from the game and mod jars
//! that are installed on this computer. Nothing of them ships with the
//! launcher or is stored by it.

use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const TEXTURE_SIZE: usize = 16;
const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_NESTED_JAR: u64 = 64 * 1024 * 1024;

#[derive(Clone)]
enum Source {
    Jar(PathBuf),
    /// A jar inside a jar.
    Memory(Arc<Vec<u8>>),
    /// An unpacked file, such as KubeJS assets.
    File(PathBuf),
}

struct Entry {
    source: u32,
    header: u64,
    size: u64,
    deflated: bool,
}

/// Where every relevant file is; contents are read when they are needed.
#[derive(Default)]
pub struct Assets {
    sources: Vec<Source>,
    files: HashMap<String, Entry>,
    /// `namespace` → texture names below `textures/block(s)/`, for blocks
    /// without a usable model.
    block_textures: HashMap<String, Vec<String>>,
}

/// `assets/<ns>/blockstates|models|textures` and `data/<ns>/worldgen/biome`.
fn is_relevant(name: &str) -> bool {
    let mut parts = name.splitn(4, '/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("assets"), Some(_), Some("blockstates" | "models"), Some(rest)) => rest.ends_with(".json"),
        (Some("assets"), Some(_), Some("textures"), Some(rest)) => {
            rest.ends_with(".png")
                && !["entity/", "gui/", "item/", "items/", "models/", "particle/", "painting/", "mob_effect/"]
                    .iter()
                    .any(|other| rest.starts_with(other))
        }
        (Some("data"), Some(_), Some("worldgen"), Some(rest)) => rest.starts_with("biome/") && rest.ends_with(".json"),
        _ => false,
    }
}

type Found = Vec<(String, u64, u64, bool)>;

/// Lists the relevant files of a jar and unpacks the jars inside it.
fn scan<R: Read + Seek>(reader: R) -> Result<(Found, Vec<Vec<u8>>)> {
    let mut zip = zip::ZipArchive::new(reader)?;
    let (mut files, mut nested) = (vec![], vec![]);
    for index in 0..zip.len() {
        let Ok(file) = zip.by_index_raw(index) else { continue };
        let name = file.name().to_string();
        if name.starts_with("META-INF/") && name.ends_with(".jar") && file.size() <= MAX_NESTED_JAR {
            drop(file);
            let mut data = vec![];
            if zip.by_index(index).is_ok_and(|f| f.take(MAX_NESTED_JAR).read_to_end(&mut data).is_ok()) {
                nested.push(data);
            }
        } else if is_relevant(&name) {
            let deflated = match file.compression() {
                zip::CompressionMethod::Stored => false,
                zip::CompressionMethod::Deflated => true,
                _ => continue,
            };
            files.push((name, file.header_start(), file.compressed_size(), deflated));
        }
    }
    Ok((files, nested))
}

fn scan_jar(path: &Path) -> Vec<(Source, Found)> {
    let Ok(file) = File::open(path) else { return vec![] };
    let Ok((files, nested)) = scan(BufReader::new(file)) else { return vec![] };
    let mut result = vec![(Source::Jar(path.to_path_buf()), files)];
    for data in nested {
        let data = Arc::new(data);
        if let Ok((files, _)) = scan(Cursor::new(data.as_slice())) {
            if !files.is_empty() {
                result.push((Source::Memory(data), files));
            }
        }
    }
    result
}

fn scan_folder(root: &Path) -> Vec<(Source, Found)> {
    fn walk(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<(Source, Found)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && depth < 12 => walk(&entry.path(), &format!("{name}/"), depth + 1, out),
                Ok(kind) if kind.is_file() && is_relevant(&name) => {
                    let size = entry.metadata().map_or(0, |m| m.len());
                    out.push((Source::File(entry.path()), vec![(name, 0, size, false)]));
                }
                _ => {}
            }
        }
    }
    let mut out = vec![];
    for top in ["assets", "data"] {
        walk(&root.join(top), &format!("{top}/"), 0, &mut out);
    }
    out
}

impl Assets {
    /// Later sources win over earlier ones.
    pub fn index(jars: &[PathBuf], folders: &[PathBuf]) -> Self {
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut scanned: Vec<(usize, Vec<(Source, Found)>)> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut done = vec![];
                        loop {
                            let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(path) = jars.get(index) else { return done };
                            done.push((index, scan_jar(path)));
                        }
                    })
                })
                .collect();
            threads.into_iter().flat_map(|thread| thread.join().unwrap_or_default()).collect()
        });
        scanned.sort_by_key(|(index, _)| *index);
        let mut assets = Self::default();
        let all = scanned.into_iter().flat_map(|(_, found)| found);
        for (source, files) in all.chain(folders.iter().flat_map(|folder| scan_folder(folder))) {
            let number = assets.sources.len() as u32;
            assets.sources.push(source);
            for (name, header, size, deflated) in files {
                assets.files.insert(name, Entry { source: number, header, size, deflated });
            }
        }
        for name in assets.files.keys() {
            let Some((namespace, rest)) = name.strip_prefix("assets/").and_then(|n| n.split_once("/textures/")) else {
                continue;
            };
            if rest.starts_with("block/") || rest.starts_with("blocks/") {
                let texture = rest.trim_end_matches(".png").to_string();
                assets.block_textures.entry(namespace.to_lowercase()).or_default().push(texture);
            }
        }
        for list in assets.block_textures.values_mut() {
            // Short names first: `rock` before `rock_mossy`.
            list.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        }
        assets
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let entry = self.files.get(name)?;
        self.read_entry(entry).ok()
    }

    fn read_entry(&self, entry: &Entry) -> Result<Vec<u8>> {
        fn extract<R: Read + Seek>(mut reader: R, entry: &Entry) -> Result<Vec<u8>> {
            let mut header = [0; 30];
            reader.seek(SeekFrom::Start(entry.header))?;
            reader.read_exact(&mut header)?;
            if &header[..4] != b"PK\x03\x04" {
                bail!("the jar has changed");
            }
            let skip = u16::from_le_bytes([header[26], header[27]]) as i64 + u16::from_le_bytes([header[28], header[29]]) as i64;
            reader.seek(SeekFrom::Current(skip))?;
            let data = reader.take(entry.size);
            let mut out = vec![];
            if entry.deflated {
                flate2::read::DeflateDecoder::new(data).take(MAX_FILE).read_to_end(&mut out)?;
            } else {
                data.take(MAX_FILE).read_to_end(&mut out)?;
            }
            Ok(out)
        }
        match &self.sources[entry.source as usize] {
            Source::Jar(path) => extract(File::open(path)?, entry),
            Source::Memory(data) => extract(Cursor::new(data.as_slice()), entry),
            Source::File(path) => {
                let mut out = vec![];
                File::open(path)?.take(MAX_FILE).read_to_end(&mut out)?;
                Ok(out)
            }
        }
    }

    pub fn json(&self, name: &str) -> Option<Value> {
        let data = self.read(name)?;
        let text = String::from_utf8_lossy(&data);
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
    }

    /// The texture that best fits a block name, for blocks without a model.
    /// `role` is the preferred side, such as `top`.
    pub fn guess_texture(&self, namespace: &str, block: &str, role: &str) -> Option<String> {
        let list = self.block_textures.get(&namespace.to_lowercase())?;
        let plain = |text: &str| text.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "");
        let wanted = plain(block.rsplit(['.', '/', ':']).next().unwrap_or(block));
        if wanted.len() < 3 {
            return None;
        }
        let bases = [wanted.as_str(), wanted.trim_start_matches("block"), wanted.trim_end_matches("block")];
        let bases: HashSet<&str> = bases.into_iter().filter(|base| base.len() >= 3).collect();
        let mut close = None;
        for texture in list {
            let name = plain(texture.rsplit('/').next().unwrap_or(texture));
            let name = name.strip_prefix("block").unwrap_or(&name);
            for base in &bases {
                if name.strip_prefix(base).is_some_and(|rest| rest == role) {
                    return Some(format!("{namespace}:{texture}"));
                }
                let numbered = |rest: &str| rest.is_empty() || rest == "0" || rest == "side" || rest == "all";
                if close.is_none() && name.strip_prefix(base).is_some_and(numbered) {
                    close = Some(format!("{namespace}:{texture}"));
                }
            }
        }
        close
    }

    /// First frame of a texture as 16×16 RGBA. `name` is `ns:path`.
    pub fn texture(&self, name: &str) -> Option<Vec<u8>> {
        let (namespace, path) = split_name(name);
        let data = self.read(&format!("assets/{namespace}/textures/{path}.png"))?;
        let (width, height, pixels) = decode_png(&data).ok()?;
        let frame = if height > width && height % width == 0 { width } else { height };
        Some(resize(&pixels, width, frame))
    }

    /// 256×256 RGBA lookup of `grass`, `foliage` or `dry_foliage`.
    pub fn colormap(&self, name: &str) -> Option<Vec<u8>> {
        let data = self.read(&format!("assets/minecraft/textures/colormap/{name}.png"))?;
        decode_png(&data).ok().filter(|(w, h, _)| (*w, *h) == (256, 256)).map(|(_, _, pixels)| pixels)
    }
}

pub fn split_name(name: &str) -> (&str, &str) {
    name.split_once(':').unwrap_or(("minecraft", name))
}

fn decode_png(data: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(data), png::Limits { bytes: 128 * 1024 * 1024 });
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info()?;
    let mut buffer = vec![0; reader.output_buffer_size().ok_or_else(|| anyhow!("image too large"))?];
    let info = reader.next_frame(&mut buffer)?;
    let (width, height) = (info.width as usize, info.height as usize);
    if width == 0 || height == 0 {
        bail!("empty image");
    }
    let pixels = match info.color_type {
        png::ColorType::Rgba => buffer[..width * height * 4].to_vec(),
        png::ColorType::GrayscaleAlpha => {
            buffer[..width * height * 2].chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        other => bail!("unexpected colour type {other:?}"),
    };
    Ok((width, height, pixels))
}

/// Box filter that keeps cut-out edges hard.
fn resize(pixels: &[u8], width: usize, height: usize) -> Vec<u8> {
    let cut_out = pixels.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255);
    let mut out = vec![0; TEXTURE_SIZE * TEXTURE_SIZE * 4];
    for y in 0..TEXTURE_SIZE {
        for x in 0..TEXTURE_SIZE {
            let span = |i: usize, len: usize| {
                let start = i * len / TEXTURE_SIZE;
                start..((i + 1) * len / TEXTURE_SIZE).max(start + 1)
            };
            let (mut sum, mut alpha, mut count) = ([0u32; 3], 0u32, 0u32);
            for sy in span(y, height) {
                for sx in span(x, width) {
                    let p = &pixels[(sy * width + sx) * 4..][..4];
                    for c in 0..3 {
                        sum[c] += p[c] as u32 * p[3] as u32;
                    }
                    alpha += p[3] as u32;
                    count += 1;
                }
            }
            let target = &mut out[(y * TEXTURE_SIZE + x) * 4..][..4];
            for c in 0..3 {
                target[c] = sum[c].checked_div(alpha).unwrap_or(0) as u8;
            }
            target[3] = match (alpha / count) as u8 {
                value if cut_out => if value < 128 { 0 } else { 255 },
                value => value,
            };
        }
    }
    out
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::Write;

    pub fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut data = vec![];
        let mut encoder = png::Encoder::new(&mut data, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&color.repeat((width * height) as usize)).unwrap();
        data
    }

    pub fn jar(path: &Path, files: &[(&str, Vec<u8>)]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn reads_jars_inside_jars_and_guesses_textures() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner.jar");
        jar(&inner, &[("assets/inner/textures/block/tin_ore.png", png(32, 64, [9, 8, 7, 255]))]);
        let outer = dir.path().join("outer.jar");
        jar(
            &outer,
            &[
                ("META-INF/jarjar/inner.jar", std::fs::read(&inner).unwrap()),
                ("assets/Mod/textures/blocks/machineTop.png", png(16, 16, [1, 2, 3, 255])),
                ("assets/Mod/textures/blocks/machine.png", png(16, 16, [4, 5, 6, 255])),
            ],
        );
        let assets = Assets::index(&[outer, dir.path().join("missing.jar")], &[]);
        assert_eq!(assets.texture("inner:block/tin_ore").unwrap()[..4], [9, 8, 7, 255]);
        assert_eq!(assets.guess_texture("Mod", "tile.Machine", "top").unwrap(), "Mod:blocks/machineTop");
        assert_eq!(assets.guess_texture("Mod", "blockMachine", "side").unwrap(), "Mod:blocks/machine");
        assert_eq!(assets.guess_texture("Mod", "other", "side"), None);
    }
}
