//! Reads instances of other launchers (CurseForge app, Prism Launcher) so
//! they can be imported.
//!
//! Importing copies the game directory (mods, config, saves, ...) into a new
//! IdeaLauncher instance and installs the same Minecraft and loader version.
//! Copying uses more disk space than pointing at the other launcher's folder,
//! but the two launchers never write to the same files, and updating or
//! deleting the instance in the other launcher cannot break this one.

use crate::groups::InstanceGroup;
use crate::launcher::Loader;
use anyhow::{anyhow, bail, Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImportLauncher {
    Curseforge,
    Prism,
}

/// A place where a launcher keeps its instances.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportLocation {
    pub launcher: ImportLauncher,
    pub path: String,
    pub found: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportCandidate {
    pub launcher: ImportLauncher,
    pub source_path: String,
    pub name: String,
    pub minecraft_version: String,
    pub loader: Option<Loader>,
    /// Loader as the other launcher names it, e.g. `Quilt 0.26.0`.
    pub loader_label: String,
    pub loader_version: Option<String>,
    pub group: Option<String>,
    pub icon: Option<String>,
    /// Bytes that will be copied.
    pub size_bytes: u64,
    pub warnings: Vec<String>,
    /// Launch settings that will be carried over, for display.
    pub settings: Vec<String>,
    /// Set when the instance cannot be imported.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportScan {
    pub candidates: Vec<ImportCandidate>,
    pub groups: Vec<InstanceGroup>,
}

/// What the import job needs from an instance of another launcher.
#[derive(Debug, Clone)]
pub struct ImportPlan {
    pub name: String,
    pub minecraft_version: String,
    pub loader: Loader,
    pub loader_version: Option<String>,
    /// Folder whose contents become the new instance's game directory.
    pub game_dir: Option<PathBuf>,
    pub icon: Option<String>,
    pub group: Option<String>,
    pub launch: ImportedLaunch,
}

/// Per-instance launch settings the other launcher overrides; `None` keeps
/// IdeaLauncher's global setting.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportedLaunch {
    pub memory: Option<(i64, i64)>,
    pub jvm_args: Option<Vec<String>>,
}

impl ImportedLaunch {
    fn new(memory: Option<(i64, i64)>, jvm_args: Option<&str>) -> Self {
        let memory = memory.filter(|(min, max)| *min >= 256 && max >= min && *max <= 65536);
        let jvm_args = jvm_args
            .map(|a| a.split_whitespace().map(String::from).collect::<Vec<_>>())
            .filter(|a| !a.is_empty());
        Self { memory, jvm_args }
    }

    fn describe(&self) -> Vec<String> {
        let mut out = vec![];
        if let Some((min, max)) = self.memory {
            out.push(format!("記憶體 {min}–{max} MB"));
        }
        if let Some(args) = &self.jvm_args {
            out.push(format!("JVM 參數 {} 個", args.len()));
        }
        out
    }
}

/// Top-level entries never copied: other launchers' metadata and files the
/// game recreates.
const SKIPPED: &[&str] = &[
    "instance.json",
    "minecraftinstance.json",
    ".curseclient",
    "profileImage",
    "logs",
    "crash-reports",
    "natives",
];

fn skipped(name: &str) -> bool {
    SKIPPED.iter().any(|s| s.eq_ignore_ascii_case(name))
}

// ------------------------------------------------------------ locations --

fn curseforge_root_from_storage(appdata: &Path) -> Option<PathBuf> {
    static ROOT: Lazy<Regex> = Lazy::new(|| Regex::new(r#"minecraftRoot[\\"]*:[\\"]*((?:[^"\\]|\\+[^"\\])+)"#).unwrap());
    static SLASHES: Lazy<Regex> = Lazy::new(|| Regex::new(r"\\+").unwrap());
    let text = std::fs::read_to_string(appdata.join("CurseForge").join("storage.json")).ok()?;
    let raw = ROOT.captures(&text)?.get(1)?.as_str();
    let path = SLASHES.replace_all(raw, "\\").into_owned();
    (!path.trim().is_empty()).then(|| PathBuf::from(path.trim()))
}

/// Default instance folders of each launcher, the first existing one per
/// launcher (or the usual default when none exists).
pub fn default_locations() -> Vec<ImportLocation> {
    let appdata = dirs::config_dir();
    let home = dirs::home_dir();
    let mut curseforge = vec![];
    if let Some(appdata) = &appdata {
        if let Some(root) = curseforge_root_from_storage(appdata) {
            curseforge.push(root.join("Instances"));
        }
    }
    if let Some(home) = &home {
        curseforge.push(home.join("curseforge").join("minecraft").join("Instances"));
    }
    if let Some(docs) = dirs::document_dir() {
        curseforge.push(docs.join("Curse").join("Minecraft").join("Instances"));
    }
    let mut prism = vec![];
    if let Some(appdata) = &appdata {
        prism.push(appdata.join("PrismLauncher"));
    }
    if let Some(local) = dirs::data_local_dir() {
        prism.push(local.join("Programs").join("PrismLauncher"));
    }
    if let Some(home) = &home {
        prism.push(home.join("scoop").join("persist").join("prismlauncher"));
    }
    let pick = |launcher, list: Vec<PathBuf>| {
        let found = list.iter().find(|p| p.is_dir()).cloned();
        let path = found.clone().or_else(|| list.first().cloned()).unwrap_or_default();
        ImportLocation { launcher, path: path.to_string_lossy().into_owned(), found: found.is_some() }
    };
    vec![pick(ImportLauncher::Curseforge, curseforge), pick(ImportLauncher::Prism, prism)]
}

// -------------------------------------------------------------- helpers --

fn dir_size(path: &Path, top: bool) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    let mut total = 0;
    for entry in entries.flatten() {
        if top && skipped(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let Ok(meta) = entry.path().symlink_metadata() else { continue };
        if meta.is_dir() {
            total += dir_size(&entry.path(), false);
        } else if meta.is_file() {
            total += meta.len();
        }
    }
    total
}

/// Copies `from` into `to`, leaving out [`SKIPPED`] entries at the top level
/// and symbolic links anywhere.
pub fn copy_game_dir(from: &Path, to: &Path) -> Result<u64> {
    fn walk(from: &Path, to: &Path, top: bool, copied: &mut u64) -> Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            if top && skipped(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let meta = entry.path().symlink_metadata()?;
            let target = to.join(entry.file_name());
            if meta.is_dir() {
                walk(&entry.path(), &target, false, copied)?;
            } else if meta.is_file() {
                std::fs::copy(entry.path(), &target)
                    .with_context(|| format!("無法複製 {}", entry.path().display()))?;
                *copied += meta.len();
            }
        }
        Ok(())
    }
    let mut copied = 0;
    walk(from, to, true, &mut copied)?;
    Ok(copied)
}

fn subdirs(path: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(path)
        .map(|entries| entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    out.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    out
}

fn icon_file(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() as usize > crate::images::MAX_ICON_BYTES {
        return None;
    }
    crate::images::image_data_url(&std::fs::read(path).ok()?)
}

fn loader_name(loader: Loader) -> &'static str {
    match loader {
        Loader::Vanilla => "Vanilla",
        Loader::Forge => "Forge",
        Loader::Fabric => "Fabric",
        Loader::Neoforge => "NeoForge",
    }
}

// ----------------------------------------------------------- CurseForge --

fn curseforge_instances(path: &Path) -> Vec<PathBuf> {
    if path.join("minecraftinstance.json").is_file() {
        return vec![path.to_path_buf()];
    }
    let dir = if path.join("Instances").is_dir() { path.join("Instances") } else { path.to_path_buf() };
    subdirs(&dir).into_iter().filter(|p| p.join("minecraftinstance.json").is_file()).collect()
}

/// Splits CurseForge's `baseModLoader.name` (`forge-47.2.0`,
/// `fabric-0.16.5-1.21.1`, `neoforge-21.1.259`, `quilt-...`).
fn curseforge_loader(base: &Value, minecraft: &str) -> (Option<Loader>, String, Option<String>) {
    let name = base.get("name").and_then(Value::as_str).unwrap_or_default();
    let version = base
        .get("forgeVersion")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(String::from);
    let (kind, rest) = name.split_once('-').unwrap_or((name, ""));
    let from_name = || {
        let rest = rest.strip_suffix(&format!("-{minecraft}")).unwrap_or(rest);
        (!rest.is_empty()).then(|| rest.to_string())
    };
    let version = version.or_else(from_name);
    let loader = match kind.to_ascii_lowercase().as_str() {
        "forge" => Some(Loader::Forge),
        "fabric" => Some(Loader::Fabric),
        "neoforge" => Some(Loader::Neoforge),
        _ => None,
    };
    let label = match loader {
        Some(l) => format!("{} {}", loader_name(l), version.clone().unwrap_or_default()).trim().to_string(),
        None => name.to_string(),
    };
    (loader, label, version)
}

pub fn read_curseforge(dir: &Path) -> Result<(ImportCandidate, ImportPlan)> {
    let text = std::fs::read_to_string(dir.join("minecraftinstance.json")).context("找不到 minecraftinstance.json")?;
    let json: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| anyhow!("minecraftinstance.json 格式不正確"))?;
    let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = json
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .unwrap_or(folder);
    let minecraft = json
        .get("gameVersion")
        .and_then(Value::as_str)
        .or_else(|| json.pointer("/baseModLoader/minecraftVersion").and_then(Value::as_str))
        .unwrap_or_default()
        .to_string();
    let (loader, label, version) = match json.get("baseModLoader").filter(|b| b.is_object()) {
        Some(base) => curseforge_loader(base, &minecraft),
        None => (Some(Loader::Vanilla), "Vanilla".into(), None),
    };
    let icon = json
        .get("profileImagePath")
        .and_then(Value::as_str)
        .and_then(|p| icon_file(Path::new(p)))
        .or_else(|| {
            std::fs::read_dir(dir.join("profileImage"))
                .ok()?
                .flatten()
                .find_map(|e| icon_file(&e.path()))
        })
        .or_else(|| crate::images::local_instance_icon(dir));
    let memory_override = json.get("isMemoryOverride").and_then(Value::as_bool).unwrap_or(false);
    let allocated = json.get("allocatedMemory").and_then(Value::as_i64).unwrap_or(0);
    let launch = ImportedLaunch::new(
        (memory_override && allocated > 0).then(|| (allocated.min(1024), allocated)),
        json.get("javaArgsOverride").and_then(Value::as_str),
    );
    let mut error = None;
    if minecraft.is_empty() {
        error = Some("找不到 Minecraft 版本".to_string());
    } else if loader.is_none() {
        error = Some(format!("IdeaLauncher 尚不支援 {label}"));
    }
    let candidate = ImportCandidate {
        launcher: ImportLauncher::Curseforge,
        source_path: dir.to_string_lossy().into_owned(),
        name: name.clone(),
        minecraft_version: minecraft.clone(),
        loader,
        loader_label: label,
        loader_version: version.clone(),
        group: None,
        icon: icon.clone(),
        size_bytes: dir_size(dir, true),
        warnings: vec![],
        settings: launch.describe(),
        error,
    };
    let plan = ImportPlan {
        name,
        minecraft_version: minecraft,
        loader: loader.unwrap_or_default(),
        loader_version: version,
        game_dir: Some(dir.to_path_buf()),
        icon,
        group: None,
        launch,
    };
    Ok((candidate, plan))
}

// ---------------------------------------------------------------- Prism --

/// Reads the `key=value` lines of a Qt settings file.
fn read_ini(path: &Path) -> HashMap<String, String> {
    let Ok(text) = std::fs::read_to_string(path) else { return HashMap::new() };
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| {
            let v = v.trim();
            let v = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(v);
            (k.trim().to_string(), v.replace("\\\"", "\"").replace("\\\\", "\\"))
        })
        .collect()
}

/// Prism data folder and instances folder for a path the user picked: the
/// data folder, the instances folder or one instance folder.
fn prism_layout(path: &Path) -> (PathBuf, PathBuf, Vec<PathBuf>) {
    let is_instance = |p: &Path| p.join("instance.cfg").is_file();
    if is_instance(path) {
        let instances = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let root = instances.parent().map(Path::to_path_buf).unwrap_or_default();
        return (root, instances, vec![path.to_path_buf()]);
    }
    let cfg = ["prismlauncher.cfg", "polymc.cfg", "multimc.cfg"].iter().map(|n| path.join(n)).find(|p| p.is_file());
    let (root, instances) = match cfg {
        Some(cfg) => {
            let dir = read_ini(&cfg).get("InstanceDir").cloned().filter(|d| !d.is_empty()).unwrap_or("instances".into());
            let dir = PathBuf::from(dir);
            (path.to_path_buf(), if dir.is_absolute() { dir } else { path.join(dir) })
        }
        None if path.join("instances").is_dir() => (path.to_path_buf(), path.join("instances")),
        None => (path.parent().map(Path::to_path_buf).unwrap_or_default(), path.to_path_buf()),
    };
    let list = subdirs(&instances).into_iter().filter(|p| is_instance(p)).collect();
    (root, instances, list)
}

/// Prism's `instgroups.json`: instance folder name → (group, hidden).
fn prism_groups(instances: &Path, root: &Path) -> (Vec<InstanceGroup>, HashMap<String, String>) {
    let text = std::fs::read_to_string(instances.join("instgroups.json"))
        .or_else(|_| std::fs::read_to_string(root.join("instgroups.json")))
        .unwrap_or_default();
    let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let mut groups = vec![];
    let mut members = HashMap::new();
    if let Some(map) = json.get("groups").and_then(Value::as_object) {
        for (name, group) in map {
            let Ok(Some(name)) = crate::groups::normalize_group_name(name) else { continue };
            let collapsed = group.get("hidden").and_then(Value::as_bool).unwrap_or(false);
            for id in group.get("instances").and_then(Value::as_array).into_iter().flatten() {
                if let Some(id) = id.as_str() {
                    members.insert(id.to_string(), name.clone());
                }
            }
            groups.push(InstanceGroup { name, collapsed });
        }
    }
    groups.sort_by_key(|g| g.name.to_lowercase());
    (groups, members)
}

const PRISM_KNOWN: &[&str] = &[
    "net.minecraft",
    "org.lwjgl",
    "org.lwjgl3",
    "net.fabricmc.intermediary",
    "net.fabricmc.fabric-loader",
    "net.minecraftforge",
    "net.neoforged",
    "org.quiltmc.quilt-loader",
    "org.quiltmc.hashed",
];

pub fn read_prism(dir: &Path, root: &Path, group: Option<String>) -> Result<(ImportCandidate, ImportPlan)> {
    let cfg = read_ini(&dir.join("instance.cfg"));
    let pack_text = std::fs::read_to_string(dir.join("mmc-pack.json")).context("找不到 mmc-pack.json")?;
    let pack: Value = serde_json::from_str(&pack_text).map_err(|_| anyhow!("mmc-pack.json 格式不正確"))?;
    let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = cfg.get("name").map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or(folder);
    let mut minecraft = String::new();
    let mut loader = Some(Loader::Vanilla);
    let mut label = "Vanilla".to_string();
    let mut version = None;
    let mut unknown = vec![];
    for component in pack.get("components").and_then(Value::as_array).into_iter().flatten() {
        let uid = component.get("uid").and_then(Value::as_str).unwrap_or_default();
        let ver = component.get("version").and_then(Value::as_str).map(String::from);
        let found = match uid {
            "net.minecraft" => {
                minecraft = ver.unwrap_or_default();
                continue;
            }
            "net.minecraftforge" => Some(Loader::Forge),
            "net.neoforged" => Some(Loader::Neoforge),
            "net.fabricmc.fabric-loader" => Some(Loader::Fabric),
            "org.quiltmc.quilt-loader" => {
                loader = None;
                label = format!("Quilt {}", ver.unwrap_or_default()).trim().to_string();
                continue;
            }
            _ => {
                if !PRISM_KNOWN.contains(&uid) {
                    let name = component.get("cachedName").and_then(Value::as_str).unwrap_or(uid);
                    unknown.push(name.to_string());
                }
                continue;
            }
        };
        if loader.is_some() {
            loader = found;
            label = format!("{} {}", loader_name(found.unwrap()), ver.clone().unwrap_or_default()).trim().to_string();
            version = ver;
        }
    }
    let mut warnings = vec![];
    if !unknown.is_empty() {
        warnings.push(format!("包含 IdeaLauncher 不會安裝的元件：{}，匯入後可能無法啟動", unknown.join("、")));
    }
    let game_dir = [".minecraft", "minecraft"].iter().map(|n| dir.join(n)).find(|p| p.is_dir());
    if game_dir.is_none() {
        warnings.push("此實例還沒有遊戲資料夾，只會建立相同版本的空白實例".into());
    }
    let icon = cfg.get("iconKey").filter(|k| !k.is_empty() && !k.contains(['/', '\\'])).and_then(|key| {
        ["png", "jpg", "jpeg", "webp"].iter().find_map(|ext| {
            icon_file(&dir.join(format!("{key}.{ext}"))).or_else(|| icon_file(&root.join("icons").join(format!("{key}.{ext}"))))
        })
    });
    let icon = icon.or_else(|| game_dir.as_deref().and_then(crate::images::local_instance_icon));
    let on = |key: &str| cfg.get(key).map_or(false, |v| v.eq_ignore_ascii_case("true"));
    let number = |key: &str| cfg.get(key).and_then(|v| v.trim().parse::<i64>().ok());
    let memory = match (number("MinMemAlloc"), number("MaxMemAlloc")) {
        (Some(min), Some(max)) if on("OverrideMemory") => Some((min.min(max), max)),
        _ => None,
    };
    let launch = ImportedLaunch::new(memory, cfg.get("JvmArgs").map(String::as_str).filter(|_| on("OverrideJavaArgs")));
    let error = if minecraft.is_empty() {
        Some("找不到 Minecraft 版本".to_string())
    } else if loader.is_none() {
        Some(format!("IdeaLauncher 尚不支援 {label}"))
    } else {
        None
    };
    let candidate = ImportCandidate {
        launcher: ImportLauncher::Prism,
        source_path: dir.to_string_lossy().into_owned(),
        name: name.clone(),
        minecraft_version: minecraft.clone(),
        loader,
        loader_label: label,
        loader_version: version.clone(),
        group: group.clone(),
        icon: icon.clone(),
        size_bytes: game_dir.as_deref().map(|d| dir_size(d, true)).unwrap_or(0),
        warnings,
        settings: launch.describe(),
        error,
    };
    let plan = ImportPlan {
        name,
        minecraft_version: minecraft,
        loader: loader.unwrap_or_default(),
        loader_version: version,
        game_dir,
        icon,
        group,
        launch,
    };
    Ok((candidate, plan))
}

// ----------------------------------------------------------------- scan --

/// Lists the instances found at `path` (blocking; run on a worker thread).
pub fn scan(launcher: ImportLauncher, path: &Path) -> Result<ImportScan> {
    if !path.is_dir() {
        bail!("找不到資料夾：{}", path.display());
    }
    let mut candidates = vec![];
    let mut groups = vec![];
    match launcher {
        ImportLauncher::Curseforge => {
            for dir in curseforge_instances(path) {
                match read_curseforge(&dir) {
                    Ok((c, _)) => candidates.push(c),
                    Err(e) => candidates.push(broken(launcher, &dir, e)),
                }
            }
        }
        ImportLauncher::Prism => {
            let (root, instances, list) = prism_layout(path);
            let (all_groups, members) = prism_groups(&instances, &root);
            for dir in list {
                let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match read_prism(&dir, &root, members.get(&folder).cloned()) {
                    Ok((c, _)) => candidates.push(c),
                    Err(e) => candidates.push(broken(launcher, &dir, e)),
                }
            }
            groups = all_groups.into_iter().filter(|g| candidates.iter().any(|c| c.group.as_ref() == Some(&g.name))).collect();
        }
    }
    if candidates.is_empty() {
        bail!("這個資料夾裡沒有找到 {} 的實例", if launcher == ImportLauncher::Prism { "Prism Launcher" } else { "CurseForge" });
    }
    Ok(ImportScan { candidates, groups })
}

fn broken(launcher: ImportLauncher, dir: &Path, error: anyhow::Error) -> ImportCandidate {
    ImportCandidate {
        launcher,
        source_path: dir.to_string_lossy().into_owned(),
        name: dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        minecraft_version: String::new(),
        loader: None,
        loader_label: String::new(),
        loader_version: None,
        group: None,
        icon: None,
        size_bytes: 0,
        warnings: vec![],
        settings: vec![],
        error: Some(format!("{error:#}")),
    }
}

/// Reads one instance again for the import job (the UI only sends its path).
pub fn plan(launcher: ImportLauncher, source: &Path) -> Result<ImportPlan> {
    let (candidate, plan) = match launcher {
        ImportLauncher::Curseforge => read_curseforge(source)?,
        ImportLauncher::Prism => {
            let (root, _, _) = prism_layout(source);
            read_prism(source, &root, None)?
        }
    };
    if let Some(error) = candidate.error {
        bail!(error);
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn curseforge_loaders() {
        let (l, label, v) = curseforge_loader(&json!({"name": "fabric-0.16.5-1.21.1", "forgeVersion": "0.16.5"}), "1.21.1");
        assert_eq!((l, label.as_str(), v.as_deref()), (Some(Loader::Fabric), "Fabric 0.16.5", Some("0.16.5")));
        let (l, _, v) = curseforge_loader(&json!({"name": "forge-47.2.0"}), "1.20.1");
        assert_eq!((l, v.as_deref()), (Some(Loader::Forge), Some("47.2.0")));
        let (l, _, v) = curseforge_loader(&json!({"name": "neoforge-21.1.259", "forgeVersion": "21.1.259"}), "1.21.1");
        assert_eq!((l, v.as_deref()), (Some(Loader::Neoforge), Some("21.1.259")));
        let (l, label, _) = curseforge_loader(&json!({"name": "quilt-0.26.0-1.21.1"}), "1.21.1");
        assert_eq!((l, label.as_str()), (None, "quilt-0.26.0-1.21.1"));
    }

    #[test]
    fn scans_curseforge() {
        let dir = tempfile::tempdir().unwrap();
        let inst = dir.path().join("Instances").join("Pack");
        write(
            &inst.join("minecraftinstance.json"),
            &format!("\u{feff}{}", json!({"name": "My Pack", "gameVersion": "1.21.1", "isMemoryOverride": true, "allocatedMemory": 6144, "javaArgsOverride": null, "baseModLoader": {"name": "neoforge-21.1.259", "forgeVersion": "21.1.259"}})),
        );
        write(&inst.join("mods").join("a.jar"), "12345");
        write(&inst.join("logs").join("latest.log"), "xxxxxxxxxx");
        write(&dir.path().join("Instances").join("NotAnInstance").join("x.txt"), "");
        let scan = scan(ImportLauncher::Curseforge, dir.path()).unwrap();
        assert_eq!(scan.candidates.len(), 1);
        let c = &scan.candidates[0];
        assert_eq!((c.name.as_str(), c.minecraft_version.as_str(), c.loader), ("My Pack", "1.21.1", Some(Loader::Neoforge)));
        assert_eq!(c.size_bytes, 5);
        assert_eq!(c.settings, vec!["記憶體 1024–6144 MB"]);
        assert!(c.error.is_none());

        let out = dir.path().join("copy");
        assert_eq!(copy_game_dir(&inst, &out).unwrap(), 5);
        assert!(out.join("mods").join("a.jar").is_file());
        assert!(!out.join("logs").exists());
        assert!(!out.join("minecraftinstance.json").exists());
    }

    #[test]
    fn scans_prism_with_groups() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(&root.join("prismlauncher.cfg"), "[General]\nInstanceDir=instances\n");
        let instances = root.join("instances");
        write(
            &instances.join("instgroups.json"),
            &json!({"formatVersion": "1", "groups": {"Modpacks": {"hidden": true, "instances": ["fab"]}, "Unused": {"hidden": false, "instances": []}}}).to_string(),
        );
        write(
            &instances.join("fab").join("instance.cfg"),
            "[General]\nname=Fabric 世界\niconKey=fab\nOverrideMemory=true\nMinMemAlloc=2048\nMaxMemAlloc=8192\nOverrideJavaArgs=true\nJvmArgs=\"-XX:+UseG1GC -Dfoo=1\"\n",
        );
        write(
            &instances.join("fab").join("mmc-pack.json"),
            &json!({"components": [{"uid": "org.lwjgl3", "version": "3.3.3"}, {"uid": "net.minecraft", "version": "1.21.1"}, {"uid": "net.fabricmc.intermediary", "version": "1.21.1"}, {"uid": "net.fabricmc.fabric-loader", "version": "0.16.5"}]}).to_string(),
        );
        write(&instances.join("fab").join(".minecraft").join("options.txt"), "abc");
        write(&instances.join("q").join("instance.cfg"), "name=Quilt\n");
        write(
            &instances.join("q").join("mmc-pack.json"),
            &json!({"components": [{"uid": "net.minecraft", "version": "1.20.1"}, {"uid": "org.quiltmc.quilt-loader", "version": "0.26.0"}, {"uid": "com.example.patch", "cachedName": "Patch"}]}).to_string(),
        );
        let scan = scan(ImportLauncher::Prism, root).unwrap();
        assert_eq!(scan.candidates.len(), 2);
        let fab = scan.candidates.iter().find(|c| c.name == "Fabric 世界").unwrap();
        assert_eq!(fab.loader, Some(Loader::Fabric));
        assert_eq!(fab.loader_version.as_deref(), Some("0.16.5"));
        assert_eq!(fab.group.as_deref(), Some("Modpacks"));
        assert_eq!(fab.size_bytes, 3);
        assert!(fab.warnings.is_empty());
        let q = scan.candidates.iter().find(|c| c.name == "Quilt").unwrap();
        assert!(q.error.as_deref().unwrap().contains("Quilt"));
        assert_eq!(q.warnings.len(), 2);
        assert_eq!(scan.groups, vec![InstanceGroup { name: "Modpacks".into(), collapsed: true }]);

        assert_eq!(fab.settings, vec!["記憶體 2048–8192 MB", "JVM 參數 2 個"]);
        assert!(q.settings.is_empty());
        let plan = plan(ImportLauncher::Prism, &instances.join("fab")).unwrap();
        assert_eq!(plan.launch.memory, Some((2048, 8192)));
        assert_eq!(plan.launch.jvm_args, Some(vec!["-XX:+UseG1GC".to_string(), "-Dfoo=1".to_string()]));
        assert_eq!(plan.game_dir.unwrap(), instances.join("fab").join(".minecraft"));
        assert!(super::plan(ImportLauncher::Prism, &instances.join("q")).is_err());
        // Picking the instances folder or one instance works too.
        assert_eq!(super::scan(ImportLauncher::Prism, &instances).unwrap().candidates.len(), 2);
        assert_eq!(super::scan(ImportLauncher::Prism, &instances.join("fab")).unwrap().candidates.len(), 1);
    }

    #[test]
    fn reads_curseforge_root_from_storage() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("CurseForge").join("storage.json"),
            r#"{"settings":"{\"minecraftRoot\":\"D:\\\\Games\\\\curseforge\\\\minecraft\",\"x\":1}"}"#,
        );
        assert_eq!(curseforge_root_from_storage(dir.path()), Some(PathBuf::from(r"D:\Games\curseforge\minecraft")));
    }
}
