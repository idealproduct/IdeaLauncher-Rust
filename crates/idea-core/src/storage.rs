//! Where the launcher keeps its data, and moving that data somewhere else.
//!
//! The data folder holds everything but the app itself: accounts, settings,
//! instances, game files, libraries, assets and Java runtimes. Its location is
//! kept in a small bootstrap file that always stays in the default folder, so
//! the launcher can find the data before anything else is read.
//!
//! A move copies every file, checks each copy, points the bootstrap file at
//! the new folder, and only then (if asked) deletes the originals. A failure or
//! a cancel before that point removes the partial copy and leaves the original
//! data in use.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Bootstrap file in the default folder naming the data folder in use.
pub const BOOTSTRAP_FILE: &str = "data-location.json";
/// Subfolder created when the chosen folder already holds other files.
pub const SUBFOLDER: &str = "IdeaLauncher";

/// Entries of the data folder that are not moved: the bootstrap file, the
/// window cut-out marker, and the browser caches the old Electron version left
/// behind (they belong to that app, not to the launcher's data).
const NOT_MOVED: &[&str] = &[
    BOOTSTRAP_FILE,
    "icon-cutout.active",
    "Cache",
    "Code Cache",
    "DIPS",
    "DIPS-journal",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "GPUCache",
    "Local State",
    "Local Storage",
    "Network",
    "Preferences",
    "Session Storage",
    "Shared Dictionary",
    "SharedStorage",
    "SharedStorage-wal",
    "blob_storage",
    "Crashpad",
];

/// Files whose presence means a folder already holds launcher data.
const DATA_MARKERS: &[&str] = &["minecraft", "accounts.json", "global-settings.json"];

/// The default data folder: `<config>/idealauncher`, the Electron `userData`.
pub fn default_data_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("idealauncher")
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data_dir: Option<String>,
}

/// The data folder named by the bootstrap file in `default`, if any.
pub fn configured_data_dir(default: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(default.join(BOOTSTRAP_FILE)).ok()?;
    let bootstrap: Bootstrap = serde_json::from_str(&text).ok()?;
    let dir = PathBuf::from(bootstrap.data_dir?.trim());
    (dir.is_absolute() && !same_path(&dir, default)).then_some(dir)
}

/// The data folder in use: the configured one, else the default.
pub fn resolve_data_dir(default: &Path) -> PathBuf {
    configured_data_dir(default).unwrap_or_else(|| default.to_path_buf())
}

/// Points the bootstrap file at `data`; the default folder clears it.
pub fn write_bootstrap(default: &Path, data: &Path) -> Result<()> {
    fs::create_dir_all(default).context("無法建立預設資料夾")?;
    let path = default.join(BOOTSTRAP_FILE);
    if same_path(data, default) {
        match fs::remove_file(&path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).context("無法更新資料位置設定"),
        }
    }
    let body = serde_json::to_vec_pretty(&Bootstrap { data_dir: Some(data.to_string_lossy().into_owned()) })?;
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, body).context("無法寫入資料位置設定")?;
    fs::rename(&temp, &path).context("無法寫入資料位置設定")?;
    Ok(())
}

/// The data location as the settings page shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageInfo {
    pub current: String,
    pub default: String,
    pub is_default: bool,
    /// False when the folder cannot be reached, such as an unplugged drive.
    pub available: bool,
}

pub fn info(current: &Path, default: &Path) -> StorageInfo {
    StorageInfo {
        current: current.to_string_lossy().into_owned(),
        default: default.to_string_lossy().into_owned(),
        is_default: same_path(current, default),
        available: current.is_dir(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MoveMode {
    /// Copy the current data into the target.
    Copy,
    /// The target already holds launcher data: switch to it, copy nothing.
    UseExisting,
}

/// What switching to a folder would do, shown before the user confirms.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MovePlan {
    /// The folder the data will live in (may be a subfolder of the chosen one).
    pub target: String,
    pub mode: MoveMode,
    pub files: u64,
    pub bytes: u64,
    /// Free space on the target drive, when it can be read.
    pub free_bytes: Option<u64>,
}

/// Works out where data would go if the user picks `chosen`.
pub fn plan(current: &Path, chosen: &Path) -> Result<MovePlan> {
    if !chosen.is_absolute() {
        bail!("請選擇完整的資料夾路徑");
    }
    let mut target = chosen.to_path_buf();
    if exists_dir(&target) && !has_launcher_data(&target) && !is_empty_for_data(&target)? {
        target = target.join(SUBFOLDER);
    }
    if same_path(&target, current) {
        bail!("這已經是目前的資料位置");
    }
    if is_inside(&target, current) {
        bail!("新位置不能在目前的資料夾裡面");
    }
    if is_inside(current, &target) {
        bail!("新位置不能是目前資料夾的上層資料夾");
    }
    if target.exists() && !target.is_dir() {
        bail!("選擇的位置不是資料夾");
    }
    if exists_dir(&target) && has_launcher_data(&target) {
        return Ok(MovePlan {
            target: target.to_string_lossy().into_owned(),
            mode: MoveMode::UseExisting,
            files: 0,
            bytes: 0,
            free_bytes: None,
        });
    }
    if exists_dir(&target) && !is_empty_for_data(&target)? {
        bail!("「{}」裡已有其他檔案，請選擇空的資料夾", target.display());
    }
    let (files, bytes) = list_files(current)?.iter().fold((0, 0), |(n, b), f| (n + 1, b + f.size));
    let free_bytes = free_space(&target);
    if let Some(free) = free_bytes {
        // Keep a little headroom; a full disk mid-copy is the worst outcome.
        if free < bytes.saturating_add(256 * 1024 * 1024) {
            bail!("目標磁碟空間不足：需要 {}，只剩 {}", format_bytes(bytes), format_bytes(free));
        }
    }
    Ok(MovePlan { target: target.to_string_lossy().into_owned(), mode: MoveMode::Copy, files, bytes, free_bytes })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MovePhase {
    Scanning,
    Copying,
    Updating,
    Cleaning,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveProgress {
    pub phase: MovePhase,
    pub copied_files: u64,
    pub total_files: u64,
    pub copied_bytes: u64,
    pub total_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_file: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveResult {
    pub target: String,
    pub mode: MoveMode,
    pub copied_files: u64,
    pub copied_bytes: u64,
    /// Whether the originals were deleted.
    pub removed_source: bool,
    /// Originals that could not be deleted; the new location is in use anyway.
    pub leftovers: Vec<String>,
}

/// Switches the data folder to `chosen` as [`plan`] resolves it. Blocking: run
/// it off the async runtime. The launcher must restart afterwards.
pub fn move_data(
    current: &Path,
    default: &Path,
    chosen: &Path,
    remove_source: bool,
    cancel: &CancellationToken,
    progress: &dyn Fn(MoveProgress),
) -> Result<MoveResult> {
    let plan = plan(current, chosen)?;
    let target = PathBuf::from(&plan.target);
    if plan.mode == MoveMode::UseExisting {
        write_bootstrap(default, &target)?;
        return Ok(MoveResult {
            target: plan.target,
            mode: plan.mode,
            copied_files: 0,
            copied_bytes: 0,
            removed_source: false,
            leftovers: vec![],
        });
    }

    progress(MoveProgress {
        phase: MovePhase::Scanning,
        copied_files: 0,
        total_files: 0,
        copied_bytes: 0,
        total_bytes: 0,
        current_file: None,
    });
    let files = list_files(current)?;
    let total_files = files.len() as u64;
    let total_bytes: u64 = files.iter().map(|f| f.size).sum();
    let created_target = !target.exists();
    let top_level = moved_entries(current)?;

    let copy = || -> Result<u64> {
        fs::create_dir_all(&target).with_context(|| format!("無法建立「{}」", target.display()))?;
        let mut copied_bytes = 0u64;
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut buffer = vec![0u8; 1024 * 1024];
        for (index, file) in files.iter().enumerate() {
            if cancel.is_cancelled() {
                bail!("已取消搬移");
            }
            let from = current.join(&file.relative);
            let to = target.join(&file.relative);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).with_context(|| format!("無法建立「{}」", parent.display()))?;
            }
            let mut report = |done: u64, force: bool| {
                if force || last.elapsed() >= Duration::from_millis(100) {
                    last = Instant::now();
                    progress(MoveProgress {
                        phase: MovePhase::Copying,
                        copied_files: index as u64,
                        total_files,
                        copied_bytes: done,
                        total_bytes,
                        current_file: Some(file.relative.to_string_lossy().into_owned()),
                    });
                }
            };
            let written = copy_file(&from, &to, &mut buffer, cancel, |n| report(copied_bytes + n, false))
                .with_context(|| format!("無法複製「{}」", file.relative.display()))?;
            // Verify: the copy must be exactly as long as the original was
            // when listed and as it is now.
            let source_len = fs::metadata(&from).map(|m| m.len()).unwrap_or(u64::MAX);
            let copy_len = fs::metadata(&to).map(|m| m.len()).unwrap_or(u64::MAX - 1);
            if written != copy_len || copy_len != source_len {
                bail!("「{}」複製後大小不符，資料可能在搬移時被修改", file.relative.display());
            }
            copied_bytes += written;
            report(copied_bytes, index + 1 == files.len());
        }
        // Empty folders (such as an instance's empty mods folder) too.
        for dir in list_dirs(current)? {
            fs::create_dir_all(target.join(dir))?;
        }
        Ok(copied_bytes)
    };

    let copied_bytes = match copy() {
        Ok(bytes) => bytes,
        Err(error) => {
            discard_copy(&target, created_target, &top_level);
            return Err(error);
        }
    };

    progress(MoveProgress {
        phase: MovePhase::Updating,
        copied_files: total_files,
        total_files,
        copied_bytes,
        total_bytes,
        current_file: None,
    });
    if let Err(error) = rewrite_paths(&target, current, &target).and_then(|_| write_bootstrap(default, &target)) {
        discard_copy(&target, created_target, &top_level);
        return Err(error);
    }

    let mut leftovers = vec![];
    if remove_source {
        progress(MoveProgress {
            phase: MovePhase::Cleaning,
            copied_files: total_files,
            total_files,
            copied_bytes,
            total_bytes,
            current_file: None,
        });
        for name in &top_level {
            let path = current.join(name);
            let result = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
            if result.is_err() && path.exists() {
                leftovers.push(path.to_string_lossy().into_owned());
            }
        }
    }
    Ok(MoveResult {
        target: plan.target,
        mode: MoveMode::Copy,
        copied_files: total_files,
        copied_bytes,
        removed_source: remove_source,
        leftovers,
    })
}

/// Removes a partial copy: the whole folder if the move created it, else only
/// the entries the move put there.
fn discard_copy(target: &Path, created: bool, entries: &[String]) {
    if created {
        let _ = fs::remove_dir_all(target);
        return;
    }
    for name in entries {
        let path = target.join(name);
        let _ = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
    }
}

fn copy_file(
    from: &Path,
    to: &Path,
    buffer: &mut [u8],
    cancel: &CancellationToken,
    mut on_bytes: impl FnMut(u64),
) -> Result<u64> {
    let mut input = fs::File::open(from)?;
    let mut output = fs::File::create(to)?;
    let mut total = 0u64;
    loop {
        if cancel.is_cancelled() {
            bail!("已取消搬移");
        }
        let n = input.read(buffer)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n])?;
        total += n as u64;
        on_bytes(total);
    }
    output.flush()?;
    output.sync_all()?;
    if let Ok(modified) = input.metadata().and_then(|m| m.modified()) {
        let _ = output.set_modified(modified);
    }
    Ok(total)
}

/// Rewrites absolute paths under `old` to `new` in the launcher's JSON files
/// (settings, and each instance's `gamePath` and Java override).
fn rewrite_paths(root: &Path, old: &Path, new: &Path) -> Result<()> {
    let mut files: Vec<PathBuf> = fs::read_dir(root)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "json") && p.is_file())
        .collect();
    if let Ok(entries) = fs::read_dir(root.join("minecraft").join("instances")) {
        files.extend(entries.filter_map(|e| e.ok()).map(|e| e.path().join("instance.json")).filter(|p| p.is_file()));
    }
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else { continue };
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        if replace_prefix(&mut value, old, new) {
            let body = serde_json::to_string_pretty(&value)?;
            fs::write(&file, body).with_context(|| format!("無法更新「{}」", file.display()))?;
        }
    }
    Ok(())
}

fn replace_prefix(value: &mut serde_json::Value, old: &Path, new: &Path) -> bool {
    match value {
        serde_json::Value::String(text) => {
            let path = Path::new(text.as_str());
            if !path.is_absolute() || !(same_path(path, old) || is_inside(path, old)) {
                return false;
            }
            let rest: PathBuf = path.components().skip(old.components().count()).collect();
            *text = new.join(rest).to_string_lossy().into_owned();
            true
        }
        serde_json::Value::Array(items) => items.iter_mut().fold(false, |acc, v| replace_prefix(v, old, new) | acc),
        serde_json::Value::Object(map) => map.values_mut().fold(false, |acc, v| replace_prefix(v, old, new) | acc),
        _ => false,
    }
}

struct FileEntry {
    relative: PathBuf,
    size: u64,
}

/// Top-level names of the data folder that a move takes along.
fn moved_entries(root: &Path) -> Result<Vec<String>> {
    let mut names = vec![];
    for entry in fs::read_dir(root).with_context(|| format!("無法讀取「{}」", root.display()))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !NOT_MOVED.iter().any(|n| n.eq_ignore_ascii_case(&name)) && !name.ends_with(".tmp") {
            names.push(name);
        }
    }
    Ok(names)
}

fn list_files(root: &Path) -> Result<Vec<FileEntry>> {
    let mut out = vec![];
    for name in moved_entries(root)? {
        walk(root, Path::new(&name), &mut out, &mut vec![])?;
    }
    Ok(out)
}

fn list_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = vec![];
    for name in moved_entries(root)? {
        walk(root, Path::new(&name), &mut vec![], &mut dirs)?;
    }
    Ok(dirs)
}

fn walk(root: &Path, relative: &Path, files: &mut Vec<FileEntry>, dirs: &mut Vec<PathBuf>) -> Result<()> {
    let path = root.join(relative);
    // symlink_metadata: never follow a link out of the data folder.
    let meta = fs::symlink_metadata(&path).with_context(|| format!("無法讀取「{}」", path.display()))?;
    if meta.file_type().is_symlink() {
        bail!("「{}」是捷徑連結，無法自動搬移，請先移除它", relative.display());
    }
    if meta.is_dir() {
        dirs.push(relative.to_path_buf());
        for entry in fs::read_dir(&path).with_context(|| format!("無法讀取「{}」", path.display()))? {
            walk(root, &relative.join(entry?.file_name()), files, dirs)?;
        }
    } else {
        files.push(FileEntry { relative: relative.to_path_buf(), size: meta.len() });
    }
    Ok(())
}

fn exists_dir(path: &Path) -> bool {
    path.is_dir()
}

fn has_launcher_data(dir: &Path) -> bool {
    DATA_MARKERS.iter().any(|name| dir.join(name).exists())
}

/// Empty apart from entries a move never writes (such as the bootstrap file
/// in the default folder).
fn is_empty_for_data(dir: &Path) -> Result<bool> {
    for entry in fs::read_dir(dir).with_context(|| format!("無法讀取「{}」", dir.display()))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !NOT_MOVED.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn normalize(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('/', "\\");
    let trimmed = text.trim_end_matches('\\');
    let text = if trimmed.ends_with(':') { format!("{trimmed}\\") } else { trimmed.to_string() };
    PathBuf::from(if cfg!(windows) { text.to_lowercase() } else { path.to_string_lossy().trim_end_matches('/').to_string() })
}

fn same_path(a: &Path, b: &Path) -> bool {
    normalize(a) == normalize(b)
}

/// `inner` is strictly inside `outer`.
fn is_inside(inner: &Path, outer: &Path) -> bool {
    let (inner, outer) = (normalize(inner), normalize(outer));
    inner != outer && inner.starts_with(&outer)
}

/// Free bytes on the drive holding `path` (or its nearest existing parent).
pub fn free_space(path: &Path) -> Option<u64> {
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        probe = probe.parent()?.to_path_buf();
    }
    disk_free(&probe)
}

#[cfg(windows)]
fn disk_free(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
fn disk_free(_path: &Path) -> Option<u64> {
    None
}

fn format_bytes(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes as f64 >= GB {
        format!("{:.1} GB", bytes as f64 / GB)
    } else {
        format!("{:.0} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let default = dir.path().join("default");
        let inst = default.join("minecraft").join("instances").join("abc");
        fs::create_dir_all(&inst).unwrap();
        fs::create_dir_all(inst.join("mods")).unwrap();
        fs::create_dir_all(default.join("Cache")).unwrap();
        fs::write(default.join("Cache").join("x"), "cache").unwrap();
        fs::write(default.join("accounts.json"), "{}").unwrap();
        let java = default.join("minecraft").join("java").join("bin").join("java.exe");
        fs::create_dir_all(java.parent().unwrap()).unwrap();
        fs::write(&java, vec![7u8; 3 * 1024 * 1024 + 5]).unwrap();
        fs::write(
            default.join("global-settings.json"),
            serde_json::json!({ "javaPathOverride": java.to_string_lossy(), "maxMemory": 4096 }).to_string(),
        )
        .unwrap();
        fs::write(
            inst.join("instance.json"),
            serde_json::json!({ "id": "abc", "gamePath": inst.to_string_lossy() }).to_string(),
        )
        .unwrap();
        let elsewhere = dir.path().join("elsewhere");
        (dir, default, elsewhere)
    }

    #[test]
    fn bootstrap_round_trip() {
        let (_dir, default, elsewhere) = setup();
        assert_eq!(resolve_data_dir(&default), default);
        write_bootstrap(&default, &elsewhere).unwrap();
        assert_eq!(resolve_data_dir(&default), elsewhere);
        write_bootstrap(&default, &default).unwrap();
        assert!(!default.join(BOOTSTRAP_FILE).exists());
        assert_eq!(resolve_data_dir(&default), default);
    }

    #[test]
    fn plan_rejects_nested_and_same() {
        let (_dir, default, _) = setup();
        assert!(plan(&default, &default).is_err());
        assert!(plan(&default, &default.join("minecraft").join("new")).is_err());
        // A non-empty parent resolves to a subfolder beside the current data.
        assert!(plan(&default, default.parent().unwrap()).unwrap().target.ends_with(SUBFOLDER));
    }

    #[test]
    fn plan_uses_subfolder_for_busy_folder_and_existing_data() {
        let (dir, default, elsewhere) = setup();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("notes.txt"), "x").unwrap();
        let p = plan(&default, &elsewhere).unwrap();
        assert_eq!(PathBuf::from(&p.target), elsewhere.join(SUBFOLDER));
        assert_eq!(p.mode, MoveMode::Copy);
        assert_eq!(p.files, 4); // accounts, settings, instance.json, java.exe
        let existing = dir.path().join("existing");
        fs::create_dir_all(existing.join("minecraft")).unwrap();
        assert_eq!(plan(&default, &existing).unwrap().mode, MoveMode::UseExisting);
    }

    #[test]
    fn move_copies_rewrites_and_removes_source() {
        let (_dir, default, elsewhere) = setup();
        let seen = std::cell::Cell::new(0);
        let result =
            move_data(&default, &default, &elsewhere, true, &CancellationToken::new(), &|_| seen.set(seen.get() + 1))
                .unwrap();
        assert!(seen.get() > 0);
        assert_eq!(result.copied_files, 4);
        assert!(result.leftovers.is_empty());
        assert_eq!(resolve_data_dir(&default), elsewhere);
        // Originals gone, Electron caches and bootstrap left in place.
        assert!(!default.join("minecraft").exists());
        assert!(!default.join("accounts.json").exists());
        assert!(default.join("Cache").join("x").exists());
        assert!(elsewhere.join("minecraft/instances/abc/mods").is_dir());
        assert!(!elsewhere.join("Cache").exists());
        let java = elsewhere.join("minecraft").join("java").join("bin").join("java.exe");
        assert_eq!(fs::metadata(&java).unwrap().len(), 3 * 1024 * 1024 + 5);
        let settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(elsewhere.join("global-settings.json")).unwrap()).unwrap();
        assert_eq!(settings["javaPathOverride"], java.to_string_lossy().as_ref());
        assert_eq!(settings["maxMemory"], 4096);
        let instance: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(elsewhere.join("minecraft/instances/abc/instance.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(instance["gamePath"], elsewhere.join("minecraft").join("instances").join("abc").to_string_lossy().as_ref());

        // And back to the default folder, which only holds caches now.
        let back = move_data(&elsewhere, &default, &default, true, &CancellationToken::new(), &|_| ()).unwrap();
        assert_eq!(PathBuf::from(back.target), default);
        assert_eq!(resolve_data_dir(&default), default);
        assert!(default.join("minecraft/instances/abc/instance.json").exists());
        assert!(!elsewhere.join("minecraft").exists());
    }

    #[test]
    fn cancel_keeps_original_and_removes_copy() {
        let (_dir, default, elsewhere) = setup();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(move_data(&default, &default, &elsewhere, true, &cancel, &|_| ()).is_err());
        assert!(!elsewhere.exists());
        assert!(default.join("minecraft").exists());
        assert_eq!(resolve_data_dir(&default), default);
    }
}
