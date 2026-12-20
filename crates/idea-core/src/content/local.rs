//! Content already inside an instance: mods, resource packs and shader packs.
//! Lists them with the name and version read from the file, enables or
//! disables them (the `.disabled` suffix the game ignores), moves them to the
//! recycle bin and checks CurseForge for newer files.

use super::installer::{assert_safe_destination, read_records, write_records, InstalledRecord};
use super::types::{is_file_compatible, ContentKind, InstanceTarget};
use super::curseforge::CurseForgeClient;
use anyhow::{anyhow, bail, Result};
use futures::stream::{self, StreamExt};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;

pub const DISABLED_SUFFIX: &str = ".disabled";
const MAX_LOCAL_ICON: u64 = 256 * 1024;
const LOCAL_KINDS: [ContentKind; 3] = [ContentKind::Mod, ContentKind::Resourcepack, ContentKind::Shader];

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LocalContent {
    /// Relative to the instance, `/`-separated (e.g. `mods/sodium.jar`).
    pub path: String,
    pub file_name: String,
    pub kind: ContentKind,
    pub enabled: bool,
    pub is_directory: bool,
    pub size: u64,
    pub modified: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_id: Option<u64>,
    /// Traditional Chinese name, filled in by the localization layer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zh_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContentUpdate {
    pub path: String,
    pub project_id: u64,
    pub current_file_id: u64,
    pub file_id: u64,
    pub file_name: String,
    pub display_name: String,
    pub kind: ContentKind,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToggleContentPayload {
    pub instance_id: String,
    pub path: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveContentPayload {
    pub instance_id: String,
    pub paths: Vec<String>,
}

fn kind_of_folder(folder: &str) -> Option<ContentKind> {
    LOCAL_KINDS.into_iter().find(|k| k.folder() == Some(folder))
}

/// Accepts only `<content folder>/<file name>` and returns the kind.
pub fn parse_content_path(path: &str) -> Result<(ContentKind, &str)> {
    let (folder, name) = path.split_once('/').ok_or_else(|| anyhow!("內容路徑不正確"))?;
    let kind = kind_of_folder(folder).ok_or_else(|| anyhow!("內容路徑不正確"))?;
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        bail!("內容路徑不正確");
    }
    super::pack::safe_relative_path(path)?;
    Ok((kind, name))
}

fn is_listed(kind: ContentKind, file_name: &str, is_dir: bool) -> bool {
    let lower = file_name.to_lowercase();
    let base = lower.strip_suffix(DISABLED_SUFFIX).unwrap_or(&lower);
    if file_name.starts_with('.') {
        return false;
    }
    match kind {
        ContentKind::Mod => !is_dir && (base.ends_with(".jar") || base.ends_with(".zip") || base.ends_with(".litemod")),
        _ => is_dir || base.ends_with(".zip"),
    }
}

// ------------------------------------------------------------- metadata --

#[derive(Default)]
struct Metadata {
    name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    icon: Option<String>,
}

fn clean(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    (!value.is_empty() && value.len() <= 300 && !value.contains("${")).then(|| value.to_string())
}

fn read_entry(archive: &mut zip::ZipArchive<std::fs::File>, name: &str, limit: u64) -> Option<Vec<u8>> {
    let entry = archive.by_name(name.trim_start_matches('/')).ok()?;
    if entry.size() > limit {
        return None;
    }
    let mut data = Vec::new();
    entry.take(limit).read_to_end(&mut data).ok()?;
    Some(data)
}

fn icon_from(archive: &mut zip::ZipArchive<std::fs::File>, path: Option<&str>) -> Option<String> {
    let data = read_entry(archive, path?, MAX_LOCAL_ICON)?;
    crate::images::image_data_url(&data)
}

static TOML_STRING: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?m)^\s*(displayName|version|description|logoFile)\s*=\s*(?:"([^"]*)"|'''([\s\S]*?)'''|'([^']*)')"#).unwrap());

fn toml_fields(text: &str) -> std::collections::HashMap<String, String> {
    // Only the first [[mods]] block matters; later keys of the same name
    // belong to dependencies.
    let mut out = std::collections::HashMap::new();
    for caps in TOML_STRING.captures_iter(text) {
        let value = caps.get(2).or(caps.get(3)).or(caps.get(4)).map(|m| m.as_str().to_string()).unwrap_or_default();
        out.entry(caps[1].to_string()).or_insert(value);
    }
    out
}

fn manifest_version(archive: &mut zip::ZipArchive<std::fs::File>) -> Option<String> {
    let text = String::from_utf8(read_entry(archive, "META-INF/MANIFEST.MF", 64 * 1024)?).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix("Implementation-Version:"))
        .and_then(|v| clean(Some(v)))
}

fn mod_metadata(path: &Path) -> Metadata {
    let Ok(file) = std::fs::File::open(path) else { return Metadata::default() };
    let Ok(mut archive) = zip::ZipArchive::new(file) else { return Metadata::default() };
    if let Some(json) = read_entry(&mut archive, "fabric.mod.json", 512 * 1024)
        .and_then(|d| serde_json::from_slice::<serde_json::Value>(&d).ok())
    {
        let icon = match json.get("icon") {
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(serde_json::Value::Object(map)) => {
                map.iter().max_by_key(|(k, _)| k.parse::<u32>().unwrap_or(0)).and_then(|(_, v)| v.as_str().map(String::from))
            }
            _ => None,
        };
        return Metadata {
            name: clean(json.get("name").and_then(|v| v.as_str())),
            version: clean(json.get("version").and_then(|v| v.as_str())),
            description: clean(json.get("description").and_then(|v| v.as_str())),
            icon: icon_from(&mut archive, icon.as_deref()),
        };
    }
    if let Some(json) = read_entry(&mut archive, "quilt.mod.json", 512 * 1024)
        .and_then(|d| serde_json::from_slice::<serde_json::Value>(&d).ok())
    {
        let loader = json.get("quilt_loader");
        let meta = loader.and_then(|l| l.get("metadata"));
        let icon = meta.and_then(|m| m.get("icon")).and_then(|v| v.as_str()).map(String::from);
        return Metadata {
            name: clean(meta.and_then(|m| m.get("name")).and_then(|v| v.as_str())),
            version: clean(loader.and_then(|l| l.get("version")).and_then(|v| v.as_str())),
            description: clean(meta.and_then(|m| m.get("description")).and_then(|v| v.as_str())),
            icon: icon_from(&mut archive, icon.as_deref()),
        };
    }
    for toml in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        let Some(text) = read_entry(&mut archive, toml, 512 * 1024).and_then(|d| String::from_utf8(d).ok()) else {
            continue;
        };
        let fields = toml_fields(&text);
        let version = clean(fields.get("version").map(String::as_str)).or_else(|| manifest_version(&mut archive));
        let logo = fields.get("logoFile").cloned();
        return Metadata {
            name: clean(fields.get("displayName").map(String::as_str)),
            version,
            description: clean(fields.get("description").map(String::as_str)),
            icon: icon_from(&mut archive, logo.as_deref()),
        };
    }
    Metadata::default()
}

fn pack_metadata(path: &Path, is_dir: bool) -> Metadata {
    let description = |data: Vec<u8>| -> Option<String> {
        let json: serde_json::Value = serde_json::from_slice(&data).ok()?;
        match json.pointer("/pack/description")? {
            serde_json::Value::String(s) => clean(Some(s)),
            other => clean(other.get("text").and_then(|v| v.as_str())),
        }
    };
    if is_dir {
        let icon = std::fs::metadata(path.join("pack.png"))
            .ok()
            .filter(|m| m.len() <= MAX_LOCAL_ICON)
            .and_then(|_| std::fs::read(path.join("pack.png")).ok())
            .and_then(|d| crate::images::image_data_url(&d));
        let description = std::fs::read(path.join("pack.mcmeta")).ok().and_then(description);
        return Metadata { description, icon, ..Metadata::default() };
    }
    let Ok(file) = std::fs::File::open(path) else { return Metadata::default() };
    let Ok(mut archive) = zip::ZipArchive::new(file) else { return Metadata::default() };
    Metadata {
        description: read_entry(&mut archive, "pack.mcmeta", 64 * 1024).and_then(description),
        icon: icon_from(&mut archive, Some("pack.png")),
        ..Metadata::default()
    }
}

// ------------------------------------------------------------ operations --

/// Lists the content of an instance directory. Blocking.
pub fn list(root: &Path) -> Result<Vec<LocalContent>> {
    let records = read_records(root).unwrap_or_default();
    let mut out = vec![];
    for kind in LOCAL_KINDS {
        let folder = kind.folder().unwrap();
        let Ok(entries) = std::fs::read_dir(root.join(folder)) else { continue };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
                continue;
            }
            let Some(file_name) = entry.file_name().to_str().map(String::from) else { continue };
            let is_dir = meta.is_dir();
            if !is_listed(kind, &file_name, is_dir) {
                continue;
            }
            let path = format!("{folder}/{file_name}");
            let record = records.iter().find(|r| r.path.eq_ignore_ascii_case(&path));
            let metadata = match kind {
                ContentKind::Mod => mod_metadata(&entry.path()),
                ContentKind::Resourcepack => pack_metadata(&entry.path(), is_dir),
                _ => Metadata::default(),
            };
            out.push(LocalContent {
                enabled: is_dir || !file_name.to_lowercase().ends_with(DISABLED_SUFFIX),
                path,
                file_name,
                kind,
                is_directory: is_dir,
                size: if is_dir { 0 } else { meta.len() },
                modified: meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0),
                name: metadata.name,
                version: metadata.version,
                description: metadata.description,
                icon: metadata.icon,
                project_id: record.map(|r| r.project_id),
                file_id: record.map(|r| r.file_id),
                zh_name: None,
            });
        }
    }
    out.sort_by(|a, b| {
        let key = |c: &LocalContent| c.name.clone().unwrap_or_else(|| c.file_name.clone()).to_lowercase();
        (a.kind as u8, key(a)).cmp(&(b.kind as u8, key(b)))
    });
    Ok(out)
}

fn update_record_path(root: &Path, from: &str, to: Option<&str>) -> Result<()> {
    let mut records = read_records(root)?;
    let before = records.len();
    match to {
        Some(to) => {
            for record in records.iter_mut().filter(|r| r.path.eq_ignore_ascii_case(from)) {
                record.path = to.to_string();
            }
        }
        None => records.retain(|r| !r.path.eq_ignore_ascii_case(from)),
    }
    if to.is_some() || records.len() != before {
        write_records(root, &records)?;
    }
    Ok(())
}

/// Adds or removes the `.disabled` suffix. Returns the new relative path. Blocking.
pub fn set_enabled(root: &Path, path: &str, enabled: bool) -> Result<String> {
    let (kind, name) = parse_content_path(path)?;
    let folder = kind.folder().unwrap();
    let source = assert_safe_destination(root, path)?;
    let meta = std::fs::symlink_metadata(&source).map_err(|_| anyhow!("找不到「{name}」"))?;
    if meta.is_dir() {
        bail!("資料夾形式的資源包請在遊戲內啟用或停用");
    }
    let is_disabled = name.to_lowercase().ends_with(DISABLED_SUFFIX);
    if is_disabled != enabled {
        return Ok(path.to_string());
    }
    let new_name = if enabled { name[..name.len() - DISABLED_SUFFIX.len()].to_string() } else { format!("{name}{DISABLED_SUFFIX}") };
    let new_path = format!("{folder}/{new_name}");
    let target = assert_safe_destination(root, &new_path)?;
    if target.exists() {
        bail!("「{new_name}」已經存在，請先移除其中一個");
    }
    std::fs::rename(&source, &target)?;
    if let Err(error) = update_record_path(root, path, Some(&new_path)) {
        let _ = std::fs::rename(&target, &source);
        return Err(error);
    }
    Ok(new_path)
}

/// Moves content to the recycle bin. Blocking.
pub fn remove(root: &Path, paths: &[String]) -> Result<()> {
    let mut targets = vec![];
    for path in paths {
        parse_content_path(path)?;
        let target = assert_safe_destination(root, path)?;
        if std::fs::symlink_metadata(&target).is_ok() {
            targets.push((path.clone(), target));
        }
    }
    for (path, target) in targets {
        trash::delete(&target).map_err(|e| anyhow!("無法移到資源回收筒：{e}"))?;
        update_record_path(root, &path, None)?;
    }
    Ok(())
}

fn leading_version(text: &str) -> Option<Vec<u64>> {
    let run: String = text.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let parts: Vec<u64> = run.split('.').filter(|p| !p.is_empty()).map_while(|p| p.parse().ok()).collect();
    (!parts.is_empty()).then_some(parts)
}

/// True when `candidate` reads as an older version of `current`, judged by
/// the first numbers where the two file names differ. Authors sometimes
/// upload an older branch after a newer one, so a higher file id alone does
/// not mean newer. Returns false when the names cannot be compared.
pub fn looks_older(candidate: &str, current: &str) -> bool {
    let (a, b) = (candidate.to_lowercase(), current.to_lowercase());
    let mut common = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    while common > 0 && (a.as_bytes()[common - 1].is_ascii_digit() || a.as_bytes()[common - 1] == b'.') {
        common -= 1;
    }
    match (leading_version(&a[common..]), leading_version(&b[common..])) {
        (Some(x), Some(y)) => x < y,
        _ => false,
    }
}

/// Finds newer CurseForge files for content the launcher installed.
pub async fn check_updates(
    client: &CurseForgeClient,
    root: &Path,
    target: &InstanceTarget,
) -> Result<Vec<ContentUpdate>> {
    let records: Vec<InstalledRecord> = read_records(root)?
        .into_iter()
        .filter(|r| root.join(&r.path).exists())
        .collect();
    let results: Vec<Result<Option<ContentUpdate>>> = stream::iter(records)
        .map(|record| async move {
            let loader = (record.kind == ContentKind::Mod).then_some(target.loader);
            let page = client.files(record.project_id, 0, Some(&target.minecraft_version), loader).await?;
            let current_name = record.path.rsplit('/').next().unwrap_or_default().trim_end_matches(DISABLED_SUFFIX).to_string();
            let mut compatible: Vec<_> = page
                .data
                .into_iter()
                .filter(|f| is_file_compatible(f, target, record.kind))
                .filter(|f| f.id > record.file_id && !looks_older(&f.file_name, &current_name))
                .collect();
            compatible.sort_by(|a, b| b.id.cmp(&a.id));
            // Prefer releases; fall back to betas/alphas only when the project has no release.
            let latest = compatible
                .iter()
                .find(|f| f.release_type == 1)
                .or_else(|| compatible.first())
                .cloned();
            Ok(latest.map(|f| ContentUpdate {
                path: record.path.clone(),
                project_id: record.project_id,
                current_file_id: record.file_id,
                file_id: f.id,
                file_name: f.file_name,
                display_name: f.display_name,
                kind: record.kind,
            }))
        })
        .buffer_unordered(6)
        .collect()
        .await;
    let mut updates = vec![];
    for result in results {
        if let Some(update) = result? {
            updates.push(update);
        }
    }
    updates.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(updates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::pack::tests::make_zip;

    #[test]
    fn compares_versions_in_file_names() {
        assert!(looks_older("Wands-1.21.1-4.0.14-NeoForge.jar", "Wands-1.21.1-4.2.2-NeoForge.jar"));
        assert!(!looks_older("Jade-1.21.1-NeoForge-15.10.6.jar", "Jade-1.21.1-NeoForge-15.10.5.jar"));
        assert!(!looks_older("ipn-neoforge-1.21.1-2.2.5.jar", "ipn-neoforge-1.21-2.1.11.jar"));
        assert!(!looks_older("x-2.0.0-1.21.1-neoforge.jar", "x-neoforge-1.0.1-1.21.1.jar"));
        assert!(!looks_older("cleanswing-1.10-1.21.jar", "cleanswing-1.9.jar"));
    }

    #[test]
    fn validates_paths() {
        assert!(parse_content_path("mods/a.jar").is_ok());
        assert!(parse_content_path("shaderpacks/x.zip").is_ok());
        assert!(parse_content_path("config/a.jar").is_err());
        assert!(parse_content_path("mods/../instance.json").is_err());
        assert!(parse_content_path("mods/sub/a.jar").is_err());
        assert!(parse_content_path("mods/.hidden").is_err());
        assert!(parse_content_path("mods").is_err());
    }

    #[test]
    fn lists_reads_metadata_and_toggles() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::create_dir_all(root.join("resourcepacks/Folder Pack")).unwrap();
        make_zip(
            &root.join("mods/fabric.jar"),
            &[("fabric.mod.json", br#"{"name":"Fabric Thing","version":"1.2.3"}"#)],
        );
        make_zip(
            &root.join("mods/forge.jar.disabled"),
            &[
                ("META-INF/mods.toml", b"[[mods]]\nmodId=\"x\"\nversion=\"${file.jarVersion}\"\ndisplayName=\"Forge Thing\"\n[[dependencies.x]]\nversion=\"9\"\n"),
                ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\nImplementation-Version: 4.5\n"),
            ],
        );
        std::fs::write(root.join("mods/notes.txt"), b"x").unwrap();
        std::fs::write(root.join("resourcepacks/Folder Pack/pack.mcmeta"), br#"{"pack":{"description":"Nice"}}"#).unwrap();
        write_records(
            root,
            &[InstalledRecord { project_id: 7, file_id: 70, path: "mods/fabric.jar".into(), kind: ContentKind::Mod }],
        )
        .unwrap();

        let items = list(root).unwrap();
        assert_eq!(items.len(), 3);
        let fabric = items.iter().find(|i| i.file_name == "fabric.jar").unwrap();
        assert_eq!((fabric.name.as_deref(), fabric.version.as_deref()), (Some("Fabric Thing"), Some("1.2.3")));
        assert_eq!(fabric.project_id, Some(7));
        assert!(fabric.enabled);
        let forge = items.iter().find(|i| i.file_name == "forge.jar.disabled").unwrap();
        assert_eq!((forge.name.as_deref(), forge.version.as_deref()), (Some("Forge Thing"), Some("4.5")));
        assert!(!forge.enabled);
        let pack = items.iter().find(|i| i.kind == ContentKind::Resourcepack).unwrap();
        assert_eq!(pack.description.as_deref(), Some("Nice"));

        let disabled = set_enabled(root, "mods/fabric.jar", false).unwrap();
        assert_eq!(disabled, "mods/fabric.jar.disabled");
        assert!(root.join("mods/fabric.jar.disabled").is_file());
        assert_eq!(read_records(root).unwrap()[0].path, "mods/fabric.jar.disabled");
        assert_eq!(set_enabled(root, &disabled, true).unwrap(), "mods/fabric.jar");
        assert_eq!(read_records(root).unwrap()[0].path, "mods/fabric.jar");
        assert!(set_enabled(root, "resourcepacks/Folder Pack", false).is_err());
    }
}
