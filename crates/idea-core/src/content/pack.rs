//! Modpack archive inspection (CurseForge ZIP and Modrinth .mrpack).

use super::curseforge::validate_download_url;
use super::types::{positive_id, PackFormat};
use crate::launcher::Loader;
use crate::util::{ExpectedHash, HashAlgorithm};
use anyhow::{bail, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct CurseFileRef {
    pub project_id: u64,
    pub file_id: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteFile {
    pub path: String,
    pub hashes: Vec<ExpectedHash>,
    pub downloads: Vec<String>,
    pub file_size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PackPlan {
    pub name: String,
    pub format: PackFormat,
    pub minecraft_version: String,
    pub loader: Loader,
    pub loader_version: Option<String>,
    pub file_count: usize,
    pub needs_api_key: bool,
    pub icon: Option<String>,
    pub overrides: Vec<String>,
    pub curse_files: Vec<CurseFileRef>,
    pub remote_files: Vec<RemoteFile>,
}

static BAD_CHARS: Lazy<Regex> = Lazy::new(|| Regex::new(r#"[\\:\x00<>"|?*]"#).unwrap());
static RESERVED: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)").unwrap());
static VERSION: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[A-Za-z0-9_.+-]+$").unwrap());

pub fn valid_version(value: &str) -> bool {
    value.len() <= 100 && VERSION.is_match(value)
}

/// Validates a `/`-separated relative path from untrusted input.
pub fn safe_relative_path(path: &str) -> Result<&str> {
    if path.is_empty() || path.len() > 1024 || BAD_CHARS.is_match(path) || path.starts_with('/') {
        bail!("模組包包含無效路徑");
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.iter().any(|p| {
        p.is_empty() || *p == "." || *p == ".." || p.ends_with('.') || p.ends_with(' ') || RESERVED.is_match(p)
    }) {
        bail!("模組包包含不安全的檔案路徑");
    }
    if ["instance.json", ".idealauncher-content.json"].contains(&parts[0].to_lowercase().as_str()) {
        bail!("模組包不得覆蓋啟動器設定");
    }
    Ok(path)
}

fn nonempty(value: Option<&Value>) -> Result<String> {
    match value.and_then(Value::as_str).map(str::trim) {
        Some(s) if !s.is_empty() && s.len() <= 200 => Ok(s.to_string()),
        _ => bail!("模組包資訊格式不正確"),
    }
}

pub fn parse_pack_manifest(raw: &Value, format: PackFormat) -> Result<PackPlan> {
    if !raw.is_object() {
        bail!("模組包資訊格式不正確");
    }
    let mut plan = PackPlan {
        name: nonempty(raw.get("name"))?,
        format,
        minecraft_version: String::new(),
        loader: Loader::Vanilla,
        loader_version: None,
        file_count: 0,
        needs_api_key: false,
        icon: None,
        overrides: vec![],
        curse_files: vec![],
        remote_files: vec![],
    };
    let files = match raw.get("files").and_then(Value::as_array) {
        Some(files) if files.len() <= 10_000 => files,
        _ => bail!("模組包檔案清單格式不正確"),
    };
    match format {
        PackFormat::Curseforge => {
            if raw.get("manifestType").and_then(Value::as_str) != Some("minecraftModpack")
                || raw.get("manifestVersion").and_then(Value::as_u64) != Some(1)
            {
                bail!("不支援的 CurseForge 模組包格式");
            }
            plan.minecraft_version = nonempty(raw.pointer("/minecraft/version"))?;
            let loaders = match raw.pointer("/minecraft/modLoaders").and_then(Value::as_array) {
                Some(l) => l,
                None => bail!("模組包載入器設定不明確"),
            };
            let primaries = loaders.iter().filter(|l| l.get("primary") == Some(&Value::Bool(true))).count();
            if loaders.len() > 1 && primaries != 1 {
                bail!("模組包載入器設定不明確");
            }
            let loader = loaders
                .iter()
                .find(|l| l.get("primary") == Some(&Value::Bool(true)))
                .or_else(|| loaders.first());
            if let Some(loader) = loader {
                let id = nonempty(loader.get("id"))?;
                let (name, version) = id
                    .split_once('-')
                    .filter(|(_, v)| !v.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("此模組包載入器目前不支援（支援 Forge、Fabric、NeoForge）"))?;
                plan.loader = match name {
                    "forge" => Loader::Forge,
                    "fabric" => Loader::Fabric,
                    "neoforge" => Loader::Neoforge,
                    _ => bail!("此模組包載入器目前不支援（支援 Forge、Fabric、NeoForge）"),
                };
                plan.loader_version = Some(version.to_string());
            }
            for file in files {
                if file.get("required") == Some(&Value::Bool(false)) {
                    continue;
                }
                let id = |key: &str| -> Result<u64> {
                    positive_id(file.get(key).and_then(Value::as_u64).unwrap_or(0))
                };
                plan.curse_files.push(CurseFileRef { project_id: id("projectID")?, file_id: id("fileID")? });
            }
            let unique: HashSet<u64> = plan.curse_files.iter().map(|f| f.project_id).collect();
            if unique.len() != plan.curse_files.len() {
                bail!("模組包包含同一專案的重複版本");
            }
            let overrides = raw.get("overrides").and_then(Value::as_str).unwrap_or("overrides");
            plan.overrides = vec![safe_relative_path(overrides)?.to_string()];
            plan.needs_api_key = !plan.curse_files.is_empty();
        }
        PackFormat::Modrinth => {
            if raw.get("formatVersion").and_then(Value::as_u64) != Some(1)
                || raw.get("game").and_then(Value::as_str) != Some("minecraft")
            {
                bail!("不支援的 Modrinth 模組包格式");
            }
            let deps = raw.get("dependencies").and_then(Value::as_object);
            plan.minecraft_version = nonempty(deps.and_then(|d| d.get("minecraft")))?;
            let keys: Vec<&String> = deps.into_iter().flatten().map(|(k, _)| k).filter(|k| *k != "minecraft").collect();
            let supported = |k: &str| match k {
                "forge" => Some(Loader::Forge),
                "neoforge" => Some(Loader::Neoforge),
                "fabric-loader" => Some(Loader::Fabric),
                _ => None,
            };
            if keys.len() > 1 || keys.iter().any(|k| supported(k).is_none()) {
                bail!("此模組包載入器目前不支援");
            }
            if let Some(key) = keys.first() {
                plan.loader = supported(key).unwrap();
                plan.loader_version = Some(nonempty(deps.and_then(|d| d.get(key.as_str())))?);
            }
            let mut paths = HashSet::new();
            for file in files {
                if file.pointer("/env/client").and_then(Value::as_str) == Some("unsupported") {
                    continue;
                }
                let path = safe_relative_path(file.get("path").and_then(Value::as_str).unwrap_or(""))?.to_string();
                if !paths.insert(path.to_lowercase()) {
                    bail!("模組包包含重複的檔案路徑");
                }
                let downloads: Vec<String> = file
                    .get("downloads")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                let size = file.get("fileSize").and_then(Value::as_u64);
                if downloads.is_empty() || downloads.len() > 10 || size.map_or(true, |s| s > 512 * 1024 * 1024) {
                    bail!("模組包下載資訊不正確");
                }
                for url in &downloads {
                    validate_download_url(url)?;
                }
                let mut hashes = vec![];
                for (algorithm, len) in [(HashAlgorithm::Sha1, 40), (HashAlgorithm::Sha512, 128)] {
                    let key = if algorithm == HashAlgorithm::Sha1 { "sha1" } else { "sha512" };
                    let value = file.pointer(&format!("/hashes/{key}")).and_then(Value::as_str).unwrap_or("");
                    if value.len() != len || !value.chars().all(|c| c.is_ascii_hexdigit()) {
                        bail!("模組包缺少有效的檔案雜湊");
                    }
                    hashes.push(ExpectedHash::new(algorithm, value));
                }
                plan.remote_files.push(RemoteFile { path, hashes, downloads, file_size: size.unwrap() });
            }
            plan.overrides = vec!["overrides".into(), "client-overrides".into()];
        }
        PackFormat::Share => bail!("分享碼不是模組包檔案"),
    }
    if !VERSION.is_match(&plan.minecraft_version)
        || plan.loader_version.as_deref().map_or(false, |v| !VERSION.is_match(v))
    {
        bail!("遊戲或載入器版本格式不正確");
    }
    plan.file_count = plan.curse_files.len() + plan.remote_files.len();
    Ok(plan)
}

type Zip = zip::ZipArchive<std::fs::File>;

fn read_entry(zip: &mut Zip, index: usize) -> Result<Vec<u8>> {
    let mut entry = zip.by_index(index)?;
    let mut data = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut data)?;
    Ok(data)
}

/// Validates every entry and parses the manifest. Blocking.
pub fn inspect_pack_archive(path: &Path) -> Result<PackPlan> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    if zip.len() > 30_000 {
        bail!("模組包內檔案數量過多");
    }
    let mut names = HashSet::new();
    let mut total: u64 = 0;
    let mut manifest = None;
    let mut modrinth = None;
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index)?;
        let name = entry.name().trim_end_matches('/').to_string();
        safe_relative_path(&name)?;
        let is_link = entry.unix_mode().map_or(false, |m| m & 0o170000 == 0o120000);
        if !names.insert(name.to_lowercase()) || is_link || entry.encrypted() {
            bail!("模組包包含重複、連結或加密檔案");
        }
        total += entry.size();
        if total > 4 * 1024 * 1024 * 1024 || entry.size() > 512 * 1024 * 1024 {
            bail!("模組包解壓縮大小超過限制");
        }
        match entry.name() {
            "manifest.json" => manifest = Some((index, entry.size())),
            "modrinth.index.json" => modrinth = Some((index, entry.size())),
            _ => {}
        }
    }
    let ((index, size), format) = match (manifest, modrinth) {
        (Some(m), None) => (m, PackFormat::Curseforge),
        (None, Some(m)) => (m, PackFormat::Modrinth),
        _ => bail!("請選擇含 manifest.json 的 CurseForge ZIP，或含 modrinth.index.json 的 .mrpack"),
    };
    if size > 8 * 1024 * 1024 {
        bail!("模組包資訊檔過大");
    }
    let raw: Value = serde_json::from_slice(&read_entry(&mut zip, index)?)
        .map_err(|_| anyhow::anyhow!("模組包資訊格式不正確"))?;
    let mut plan = parse_pack_manifest(&raw, format)?;
    let mut icon_names = vec!["icon.png".to_string(), "pack.png".to_string()];
    icon_names.extend(plan.overrides.iter().map(|p| format!("{p}/icon.png")));
    for name in icon_names {
        if let Some(idx) = zip.index_for_name(&name) {
            let size = zip.by_index_raw(idx)?.size();
            if size <= 2 * 1024 * 1024 {
                plan.icon = crate::images::image_data_url(&read_entry(&mut zip, idx)?);
            }
            break;
        }
    }
    Ok(plan)
}

/// Extracts override folders into `destination`. Blocking.
pub fn extract_pack_overrides(archive: &Path, plan: &PackPlan, destination: &Path) -> Result<()> {
    inspect_pack_archive(archive)?;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?)?;
    for prefix in &plan.overrides {
        let lead = format!("{prefix}/");
        for index in 0..zip.len() {
            let name = zip.by_index_raw(index)?.name().to_string();
            if !name.starts_with(&lead) || name.ends_with('/') {
                continue;
            }
            let relative = safe_relative_path(&name[lead.len()..])?.to_string();
            let target = destination.join(&relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, read_entry(&mut zip, index)?)?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    pub fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn rejects_unsafe_paths() {
        for bad in ["../x", "/abs", "a\\b", "a/./b", "con.txt", "x/aux", "instance.json", "a:b", "dir/name.", ""] {
            assert!(safe_relative_path(bad).is_err(), "{bad}");
        }
        assert!(safe_relative_path("mods/a.jar").is_ok());
    }

    #[test]
    fn parses_curseforge_manifest() {
        let plan = parse_pack_manifest(
            &json!({
                "manifestType": "minecraftModpack", "manifestVersion": 1, "name": "Pack",
                "minecraft": {"version": "1.20.1", "modLoaders": [{"id": "forge-47.2.0", "primary": true}]},
                "files": [{"projectID": 1, "fileID": 2}, {"projectID": 3, "fileID": 4, "required": false}]
            }),
            PackFormat::Curseforge,
        )
        .unwrap();
        assert_eq!(plan.loader, Loader::Forge);
        assert_eq!(plan.loader_version.as_deref(), Some("47.2.0"));
        assert_eq!(plan.curse_files.len(), 1);
        assert_eq!(plan.overrides, vec!["overrides"]);
        assert!(plan.needs_api_key);

        let dup = json!({"manifestType": "minecraftModpack", "manifestVersion": 1, "name": "P",
            "minecraft": {"version": "1.20.1", "modLoaders": []},
            "files": [{"projectID": 1, "fileID": 2}, {"projectID": 1, "fileID": 3}]});
        assert!(parse_pack_manifest(&dup, PackFormat::Curseforge).is_err());
        let quilt = json!({"manifestType": "minecraftModpack", "manifestVersion": 1, "name": "P",
            "minecraft": {"version": "1.20.1", "modLoaders": [{"id": "quilt-1.0"}]}, "files": []});
        assert!(parse_pack_manifest(&quilt, PackFormat::Curseforge).is_err());
    }

    #[test]
    fn parses_modrinth_manifest() {
        let sha1 = "a".repeat(40);
        let sha512 = "b".repeat(128);
        let plan = parse_pack_manifest(
            &json!({
                "formatVersion": 1, "game": "minecraft", "name": "MR",
                "dependencies": {"minecraft": "1.20.1", "fabric-loader": "0.15.0"},
                "files": [
                    {"path": "mods/a.jar", "hashes": {"sha1": sha1, "sha512": sha512}, "downloads": ["https://cdn.modrinth.com/a.jar"], "fileSize": 10},
                    {"path": "mods/server.jar", "env": {"client": "unsupported"}, "hashes": {}, "downloads": [], "fileSize": 1}
                ]
            }),
            PackFormat::Modrinth,
        )
        .unwrap();
        assert_eq!(plan.loader, Loader::Fabric);
        assert_eq!(plan.remote_files.len(), 1);
        assert_eq!(plan.overrides, vec!["overrides", "client-overrides"]);
        let evil = json!({"formatVersion": 1, "game": "minecraft", "name": "MR", "dependencies": {"minecraft": "1.20.1"},
            "files": [{"path": "mods/a.jar", "hashes": {"sha1": sha1, "sha512": sha512}, "downloads": ["https://evil.example/a.jar"], "fileSize": 10}]});
        assert!(parse_pack_manifest(&evil, PackFormat::Modrinth).is_err());
    }

    #[test]
    fn inspects_and_extracts_archive() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("p.zip");
        let manifest = br#"{"manifestType":"minecraftModpack","manifestVersion":1,"name":"P","minecraft":{"version":"1.20.1","modLoaders":[]},"files":[]}"#;
        make_zip(&archive, &[("manifest.json", manifest), ("overrides/config/a.toml", b"x=1"), ("overrides/options.txt", b"o")]);
        let plan = inspect_pack_archive(&archive).unwrap();
        assert_eq!(plan.name, "P");
        let out = dir.path().join("out");
        extract_pack_overrides(&archive, &plan, &out).unwrap();
        assert_eq!(std::fs::read(out.join("config/a.toml")).unwrap(), b"x=1");

        let bad = dir.path().join("bad.zip");
        make_zip(&bad, &[("manifest.json", manifest), ("modrinth.index.json", b"{}")]);
        assert!(inspect_pack_archive(&bad).is_err());
    }
}
