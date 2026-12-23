//! Worlds of an instance: list, back up to a zip, restore, and copy to another
//! instance.
//!
//! A lost world cannot be recreated, so every operation works on a new copy:
//! - Files are written under a temporary name and only renamed into place once
//!   they are complete and were read back successfully.
//! - An existing world is never written to. Replacing one first makes a
//!   verified backup of it, then swaps folders, and puts the old folder back
//!   when the swap fails (also after a crash, see [`recover`]).
//! - Nothing runs while the game has the instance or the world open.
//!
//! Backups live in the data folder rather than in the instance, so deleting an
//! instance does not delete them.

use crate::content::pack::safe_relative_path;
use crate::events::{emit, names};
use crate::instances::{InstanceRecord, InstanceService};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

const PARTIAL: &str = ".partial";
/// Folders inside the game directory used while a world is being put in place.
const INCOMING: &str = ".idealauncher-incoming-";
const REPLACED: &str = ".idealauncher-replaced-";
const LOCK_FILE: &str = "session.lock";
const MAX_LEVEL_DAT: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Milliseconds since the epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_played: Option<i64>,
    /// 0 survival, 1 creative, 2 adventure, 3 spectator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_type: Option<i32>,
    pub hardcore: bool,
    /// Minecraft version that last saved the world (1.9 and newer).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct World {
    /// Folder name inside `saves`.
    pub folder: String,
    #[serde(flatten)]
    pub level: LevelInfo,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Open in a running game.
    pub in_use: bool,
}

/// Stored as the zip comment, so a backup describes itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackupMeta {
    pub instance_id: String,
    pub instance_name: String,
    pub minecraft_version: String,
    pub folder: String,
    pub world_name: String,
    pub created_at: i64,
    /// Made by the launcher before replacing the world.
    pub automatic: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Backup {
    /// `launcher/<instance>/<file>` or `game/<file>` (Minecraft's own button).
    pub id: String,
    pub file_name: String,
    pub size: u64,
    #[serde(flatten)]
    pub meta: BackupMeta,
    pub from_game: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavesOverview {
    pub worlds: Vec<World>,
    pub backups: Vec<Backup>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveProgress<'a> {
    instance_id: &'a str,
    message: &'a str,
    percent: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePayload {
    pub instance_id: String,
    pub backup_id: String,
    /// Swap out the world in the backup's folder instead of adding a copy.
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyWorldPayload {
    pub instance_id: String,
    pub folder: String,
    pub target_id: String,
}

// -------------------------------------------------------------- level.dat --

/// Reads the few fields the UI needs from an (optionally gzipped) NBT file.
fn parse_level(data: &[u8]) -> Result<LevelInfo> {
    let mut raw = vec![];
    if data.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(data).take(MAX_LEVEL_DAT).read_to_end(&mut raw)?;
    } else {
        raw.extend_from_slice(data);
    }
    let mut nbt = Nbt { data: &raw, at: 0 };
    if nbt.u8()? != 10 {
        bail!("not an NBT compound");
    }
    nbt.string()?;
    let mut info = LevelInfo::default();
    nbt.compound("", 0, &mut |path, value| match (path, value) {
        ("/Data/LevelName", Scalar::Text(v)) => info.name = Some(v).filter(|v| !v.trim().is_empty()),
        ("/Data/LastPlayed", Scalar::Int(v)) => info.last_played = Some(v),
        ("/Data/GameType", Scalar::Int(v)) => info.game_type = i32::try_from(v).ok(),
        ("/Data/hardcore", Scalar::Int(v)) => info.hardcore = v != 0,
        ("/Data/Version/Name", Scalar::Text(v)) => info.version = Some(v),
        _ => {}
    })?;
    Ok(info)
}

enum Scalar {
    Int(i64),
    Text(String),
}

struct Nbt<'a> {
    data: &'a [u8],
    at: usize,
}

impl Nbt<'_> {
    fn take(&mut self, len: usize) -> Result<&[u8]> {
        let end = self.at.checked_add(len).filter(|e| *e <= self.data.len()).ok_or_else(|| anyhow!("NBT truncated"))?;
        let slice = &self.data[self.at..end];
        self.at = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn int(&mut self, len: usize) -> Result<i64> {
        let bytes = self.take(len)?;
        let start = if bytes[0] & 0x80 != 0 { -1i64 } else { 0 };
        Ok(bytes.iter().fold(start, |acc, b| (acc << 8) | *b as i64))
    }
    fn string(&mut self) -> Result<String> {
        let len = self.int(2)? as u16 as usize;
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
    }
    fn array(&mut self, item: usize) -> Result<()> {
        let len = usize::try_from(self.int(4)?)?;
        self.take(len.checked_mul(item).ok_or_else(|| anyhow!("NBT truncated"))?)?;
        Ok(())
    }
    fn compound(&mut self, path: &str, depth: usize, visit: &mut dyn FnMut(&str, Scalar)) -> Result<()> {
        loop {
            let kind = self.u8()?;
            if kind == 0 {
                return Ok(());
            }
            let name = self.string()?;
            self.value(kind, &format!("{path}/{name}"), depth + 1, visit)?;
        }
    }
    fn value(&mut self, kind: u8, path: &str, depth: usize, visit: &mut dyn FnMut(&str, Scalar)) -> Result<()> {
        if depth > 128 {
            bail!("NBT nested too deeply");
        }
        match kind {
            1 => visit(path, Scalar::Int(self.int(1)?)),
            2 => visit(path, Scalar::Int(self.int(2)?)),
            3 => visit(path, Scalar::Int(self.int(4)?)),
            4 => visit(path, Scalar::Int(self.int(8)?)),
            5 => drop(self.take(4)?),
            6 => drop(self.take(8)?),
            7 => self.array(1)?,
            8 => visit(path, Scalar::Text(self.string()?)),
            9 => {
                let item = self.u8()?;
                let len = self.int(4)?;
                if item != 0 {
                    for _ in 0..len {
                        self.value(item, "", depth + 1, visit)?;
                    }
                }
            }
            10 => self.compound(path, depth, visit)?,
            11 => self.array(4)?,
            12 => self.array(8)?,
            _ => bail!("unknown NBT tag"),
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ files --

struct Entry {
    path: PathBuf,
    /// `/`-separated, relative to the world.
    name: String,
    size: u64,
}

struct Tree {
    dirs: Vec<String>,
    files: Vec<Entry>,
    size: u64,
}

fn read_tree(root: &Path) -> Result<Tree> {
    fn walk(dir: &Path, prefix: &str, tree: &mut Tree) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let file_name = entry.file_name();
            let name = file_name.to_str().ok_or_else(|| anyhow!("存檔內有無法讀取的檔名"))?;
            let name = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                bail!("存檔含有連結「{name}」，無法安全複製");
            } else if kind.is_dir() {
                tree.dirs.push(name.clone());
                walk(&entry.path(), &format!("{name}/"), tree)?;
            } else if name != LOCK_FILE {
                let size = entry.metadata()?.len();
                tree.size += size;
                tree.files.push(Entry { path: entry.path(), name, size });
            }
        }
        Ok(())
    }
    let mut tree = Tree { dirs: vec![], files: vec![], size: 0 };
    walk(root, "", &mut tree)?;
    Ok(tree)
}

/// Size for the list; unreadable entries are skipped.
fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// Holds Minecraft's own world lock so that no game can open the world while
/// it is read or swapped. Versions before 1.16 do not take this lock; for them
/// only games started by this launcher are noticed.
struct WorldLock(#[allow(dead_code)] Option<File>);

impl WorldLock {
    fn acquire(world: &Path) -> Result<Self> {
        match File::options().read(true).write(true).open(world.join(LOCK_FILE)) {
            Ok(file) => match file.try_lock() {
                Ok(()) => Ok(Self(Some(file))),
                Err(fs::TryLockError::WouldBlock) => bail!("這個世界正在遊戲中開啟，請先離開世界並關閉遊戲"),
                Err(fs::TryLockError::Error(e)) => Err(e).context("無法確認世界是否正在使用"),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self(None)),
            Err(e) => Err(e).context("無法確認世界是否正在使用"),
        }
    }
}

pub(crate) fn validate_folder(folder: &str) -> Result<()> {
    if folder.contains('/') || safe_relative_path(folder).is_err() {
        bail!("世界資料夾名稱不正確");
    }
    Ok(())
}

/// First free `name`, `name (2)`, … in `dir`, ignoring case like Windows does.
fn unique_name(dir: &Path, name: &str) -> Result<String> {
    let mut taken = HashSet::new();
    match fs::read_dir(dir) {
        Ok(entries) => {
            for entry in entries {
                taken.insert(entry?.file_name().to_string_lossy().to_lowercase());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    (1..10_000)
        .map(|n| if n == 1 { name.to_string() } else { format!("{name} ({n})") })
        .find(|candidate| !taken.contains(&candidate.to_lowercase()))
        .ok_or_else(|| anyhow!("找不到可用的資料夾名稱"))
}

fn ensure_space(dir: &Path, needed: u64) -> Result<()> {
    const MARGIN: u64 = 256 * 1024 * 1024;
    if crate::storage::free_space(dir).is_some_and(|free| free < needed.saturating_add(MARGIN)) {
        bail!("磁碟空間不足，至少需要 {} MB", (needed + MARGIN) / 1024 / 1024);
    }
    Ok(())
}

/// Reports progress and stops when the user cancels.
struct Job<'a> {
    cancel: &'a AtomicBool,
    report: &'a (dyn Fn(&str, f64) + Sync),
    message: &'static str,
    total: u64,
    done: u64,
    last: Option<Instant>,
}

impl<'a> Job<'a> {
    fn new(cancel: &'a AtomicBool, report: &'a (dyn Fn(&str, f64) + Sync)) -> Self {
        Self { cancel, report, message: "", total: 0, done: 0, last: None }
    }
    fn phase(&mut self, message: &'static str, total: u64) {
        (self.message, self.total, self.done, self.last) = (message, total, 0, None);
        self.advance(0);
    }
    fn advance(&mut self, bytes: u64) {
        self.done += bytes;
        if self.last.map_or(true, |l| l.elapsed().as_millis() >= 100) {
            self.last = Some(Instant::now());
            let percent = if self.total == 0 { 0.0 } else { self.done as f64 / self.total as f64 * 100.0 };
            (self.report)(self.message, percent.min(100.0));
        }
    }
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            bail!("已取消，原本的存檔沒有變動");
        }
        Ok(())
    }
    fn copy(&mut self, from: &mut dyn Read, to: &mut dyn Write) -> Result<u64> {
        let mut buffer = vec![0; 256 * 1024];
        let mut size = 0;
        loop {
            self.check()?;
            let read = from.read(&mut buffer)?;
            if read == 0 {
                return Ok(size);
            }
            to.write_all(&buffer[..read])?;
            size += read as u64;
            self.advance(read as u64);
        }
    }
}

// ----------------------------------------------------------------- backup --

fn stored(name: &str) -> bool {
    // Region files are compressed already.
    [".mca", ".mcr", ".mcc", ".png", ".zip", ".gz"].iter().any(|ext| name.to_lowercase().ends_with(ext))
}

/// Writes `world` to a new zip in `directory` and reads it back. The zip has
/// its final name only when it is complete.
fn write_backup(world: &Path, directory: &Path, meta: &BackupMeta, job: &mut Job) -> Result<PathBuf> {
    let tree = read_tree(world)?;
    if !tree.files.iter().any(|f| f.name == "level.dat") {
        bail!("這個資料夾沒有 level.dat，不是完整的世界");
    }
    fs::create_dir_all(directory)?;
    ensure_space(directory, tree.size)?;
    let time = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let mut number = 1;
    let target = loop {
        let suffix = if number == 1 { String::new() } else { format!("-{number}") };
        let path = directory.join(format!("{time}{suffix}_{}.zip", meta.folder));
        if !path.exists() {
            break path;
        }
        number += 1;
    };
    let partial = directory.join(format!("{}{PARTIAL}", uuid::Uuid::new_v4().simple()));
    let result = (|| -> Result<()> {
        job.phase("備份世界…", tree.size);
        let mut zip = zip::ZipWriter::new(File::create_new(&partial)?);
        let options = zip::write::SimpleFileOptions::default();
        for dir in &tree.dirs {
            zip.add_directory(format!("{}/{dir}", meta.folder), options)?;
        }
        for file in &tree.files {
            let method =
                if stored(&file.name) { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
            zip.start_file(
                format!("{}/{}", meta.folder, file.name),
                options.compression_method(method).large_file(file.size >= u32::MAX as u64),
            )?;
            let mut source = File::open(&file.path).with_context(|| format!("無法讀取 {}", file.name))?;
            if job.copy(&mut source, &mut zip)? != file.size {
                bail!("備份時 {} 有變動，請確認遊戲已關閉後再試", file.name);
            }
        }
        zip.set_comment(serde_json::to_string(meta)?);
        zip.finish()?.sync_all()?;

        job.phase("檢查備份…", tree.size);
        let mut zip = zip::ZipArchive::new(File::open(&partial)?)?;
        for file in &tree.files {
            // Reading to the end also checks the CRC.
            let mut entry = zip.by_name(&format!("{}/{}", meta.folder, file.name))?;
            if job.copy(&mut entry, &mut std::io::sink())? != file.size {
                bail!("備份檔檢查失敗：{}", file.name);
            }
        }
        drop(zip);
        fs::rename(&partial, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result.map(|_| target)
}

type Zip = zip::ZipArchive<std::io::BufReader<File>>;

fn open_backup(path: &Path) -> Result<Zip> {
    zip::ZipArchive::new(std::io::BufReader::new(File::open(path)?)).map_err(|_| anyhow!("備份檔不是有效的 zip"))
}

/// Folder of the world inside a zip (`""` at the top), found by `level.dat`.
fn world_prefix(zip: &Zip) -> Result<String> {
    let mut roots: Vec<String> = zip
        .file_names()
        .map(|n| n.replace('\\', "/"))
        .filter_map(|n| n.strip_suffix("level.dat").map(String::from))
        .filter(|p| p.is_empty() || p.ends_with('/'))
        .collect();
    roots.sort_by_key(|p| p.matches('/').count());
    let depth = |p: &String| p.matches('/').count();
    match roots.as_slice() {
        [] => bail!("這個 zip 裡沒有 Minecraft 世界"),
        [first, second, ..] if depth(first) == depth(second) => bail!("這個 zip 裡有多個世界，請先分開"),
        [first, ..] => Ok(first.clone()),
    }
}

fn describe_backup(path: &Path) -> Option<BackupMeta> {
    let mut zip = open_backup(path).ok()?;
    if let Ok(meta) = serde_json::from_slice::<BackupMeta>(zip.comment()) {
        if !meta.folder.is_empty() {
            return Some(meta);
        }
    }
    // Any other world zip, such as one made by Minecraft's backup button.
    let prefix = world_prefix(&zip).ok()?;
    let mut data = vec![];
    if let Ok(entry) = zip.by_name(&format!("{prefix}level.dat")) {
        let _ = entry.take(MAX_LEVEL_DAT).read_to_end(&mut data);
    }
    let level = parse_level(&data).unwrap_or_default();
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let folder = prefix.trim_end_matches('/').rsplit('/').next().filter(|f| !f.is_empty()).unwrap_or(&stem).to_string();
    let modified = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some(BackupMeta {
        world_name: level.name.unwrap_or_else(|| folder.clone()),
        folder,
        minecraft_version: level.version.unwrap_or_default(),
        created_at: chrono::DateTime::<chrono::Utc>::from(modified).timestamp_millis(),
        ..Default::default()
    })
}

// ---------------------------------------------------------------- restore --

/// Extracts the world of `archive` into the new folder `target`.
fn extract_world(archive: &Path, target: &Path, job: &mut Job) -> Result<()> {
    let mut zip = open_backup(archive)?;
    let prefix = world_prefix(&zip)?;
    let mut total = 0u64;
    let mut entries = vec![];
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index)?;
        let name = entry.name().replace('\\', "/");
        let Some(relative) = name.strip_prefix(&prefix).map(|n| n.trim_end_matches('/')) else { continue };
        if relative.is_empty() || relative == LOCK_FILE {
            continue;
        }
        safe_relative_path(relative).map_err(|_| anyhow!("備份檔包含不安全的檔案路徑"))?;
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            bail!("備份檔包含連結，無法還原");
        }
        total = total.saturating_add(entry.size());
        entries.push((index, relative.to_string(), entry.is_dir() || name.ends_with('/')));
    }
    fs::create_dir_all(target)?;
    ensure_space(target, total)?;
    job.phase("還原世界…", total);
    for (index, relative, is_dir) in entries {
        let path = target.join(&relative);
        if is_dir {
            fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut entry = zip.by_index(index)?;
        let expected = entry.size();
        let mut file = File::create_new(&path).with_context(|| format!("無法寫入 {relative}"))?;
        // Reading to the end checks the CRC; the size guards the declared total.
        let written = job
            .copy(&mut (&mut entry).take(expected + 1), &mut file)
            .with_context(|| format!("備份檔可能已損壞：{relative}"))?;
        if written != expected {
            bail!("備份檔可能已損壞：{relative}");
        }
        file.sync_all()?;
    }
    Ok(())
}

fn copy_world(source: &Path, target: &Path, job: &mut Job) -> Result<()> {
    let tree = read_tree(source)?;
    if !tree.files.iter().any(|f| f.name == "level.dat") {
        bail!("這個資料夾沒有 level.dat，不是完整的世界");
    }
    fs::create_dir_all(target)?;
    ensure_space(target, tree.size)?;
    job.phase("複製世界…", tree.size);
    for dir in &tree.dirs {
        fs::create_dir_all(target.join(dir))?;
    }
    for entry in &tree.files {
        let mut from = File::open(&entry.path).with_context(|| format!("無法讀取 {}", entry.name))?;
        let mut to = File::create_new(target.join(&entry.name))?;
        if job.copy(&mut from, &mut to)? != entry.size {
            bail!("複製時 {} 有變動，請確認遊戲已關閉後再試", entry.name);
        }
        to.sync_all()?;
    }
    Ok(())
}

/// Moves a finished world folder into `saves` under a free name.
fn place_new(incoming: &Path, saves: &Path, folder: &str) -> Result<String> {
    fs::create_dir_all(saves)?;
    let name = unique_name(saves, folder)?;
    fs::rename(incoming, saves.join(&name)).context("無法放入存檔資料夾")?;
    Ok(name)
}

/// Swaps `saves/<folder>` for `incoming`. The caller has a verified backup.
fn place_replacing(game: &Path, incoming: &Path, folder: &str) -> Result<()> {
    let current = game.join("saves").join(folder);
    let holder = game.join(format!("{REPLACED}{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir(&holder)?;
    let old = holder.join(folder);
    if let Err(error) = fs::rename(&current, &old) {
        let _ = fs::remove_dir(&holder);
        return Err(error).context("無法更換世界，請確認沒有其他程式正在使用它；原本的世界沒有變動");
    }
    if let Err(error) = fs::rename(incoming, &current) {
        fs::rename(&old, &current)
            .with_context(|| format!("還原失敗，原本的世界保留在 {}", old.display()))?;
        let _ = fs::remove_dir(&holder);
        return Err(error).context("還原失敗，已放回原本的世界");
    }
    // The backup made beforehand still has this world.
    let _ = fs::remove_dir_all(&holder);
    Ok(())
}

/// Finishes what an interrupted operation left behind: a world that was moved
/// aside goes back unless its replacement is in place.
fn recover(game: &Path) -> Result<()> {
    for entry in fs::read_dir(game)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if name.starts_with(INCOMING) {
            let _ = fs::remove_dir_all(entry.path());
        } else if name.starts_with(REPLACED) {
            let mut settled = true;
            for world in fs::read_dir(entry.path())? {
                let world = world?;
                let place = game.join("saves").join(world.file_name());
                if !place.exists() {
                    settled &= fs::rename(world.path(), place).is_ok();
                }
            }
            if settled {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    Ok(())
}

fn has_leftovers(game: &Path) -> bool {
    fs::read_dir(game).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(INCOMING) || name.starts_with(REPLACED)
        })
    })
}

// ------------------------------------------------------------------- list --

fn list_worlds(game: &Path) -> Vec<World> {
    let Ok(entries) = fs::read_dir(game.join("saves")) else { return vec![] };
    let mut worlds: Vec<World> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| {
            let root = entry.path();
            // `level.dat_old` is Minecraft's own spare copy.
            let data = fs::read(root.join("level.dat")).or_else(|_| fs::read(root.join("level.dat_old"))).ok()?;
            let icon = fs::read(root.join("icon.png")).ok().and_then(|d| crate::images::image_data_url(&d));
            Some(World {
                folder: entry.file_name().to_string_lossy().into_owned(),
                level: parse_level(&data).unwrap_or_default(),
                size: dir_size(&root),
                icon,
                in_use: WorldLock::acquire(&root).is_err(),
            })
        })
        .collect();
    worlds.sort_by(|a, b| b.level.last_played.cmp(&a.level.last_played).then_with(|| a.folder.cmp(&b.folder)));
    worlds
}

fn list_backups(root: &Path, game: &Path) -> Vec<Backup> {
    let mut out = vec![];
    let mut add = |dir: &Path, prefix: &str, from_game: bool| {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if !file_name.to_lowercase().ends_with(".zip") {
                continue;
            }
            let Some(meta) = describe_backup(&entry.path()) else { continue };
            let size = entry.metadata().map_or(0, |m| m.len());
            out.push(Backup { id: format!("{prefix}/{file_name}"), file_name, size, meta, from_game });
        }
    };
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            add(&entry.path(), &format!("launcher/{}", entry.file_name().to_string_lossy()), false);
        }
    }
    add(&game.join("backups"), "game", true);
    out.sort_by(|a, b| b.meta.created_at.cmp(&a.meta.created_at));
    out
}

// ---------------------------------------------------------------- service --

/// Operations in progress, by instance, so that each can be canceled.
#[derive(Clone, Default)]
pub struct SaveJobs(Arc<std::sync::Mutex<HashMap<String, Arc<AtomicBool>>>>);

impl InstanceService {
    fn backups_root(&self) -> PathBuf {
        self.paths.data().join("world-backups")
    }

    fn backup_path(&self, instance_id: &str, backup_id: &str) -> Result<PathBuf> {
        let parts: Vec<&str> = backup_id.split('/').collect();
        let file = |name: &str| -> Result<()> {
            if safe_relative_path(name).is_err() || !name.to_lowercase().ends_with(".zip") {
                bail!("備份名稱不正確");
            }
            Ok(())
        };
        let path = match parts.as_slice() {
            ["launcher", owner, name] => {
                self.instance_path(owner)?;
                file(name)?;
                self.backups_root().join(owner).join(name)
            }
            ["game", name] => {
                file(name)?;
                self.instance_path(instance_id)?.join("backups").join(name)
            }
            _ => bail!("備份名稱不正確"),
        };
        if !path.is_file() {
            bail!("找不到這個備份檔");
        }
        Ok(path)
    }

    pub async fn saves(&self, id: &str) -> Result<SavesOverview> {
        self.read_instance(id).await?;
        let game = self.instance_path(id)?;
        if has_leftovers(&game) {
            // Fails harmlessly while an operation is running.
            let _ = self
                .with_content_lock(id, |instance| async move {
                    tokio::task::spawn_blocking(move || recover(Path::new(&instance.game_path))).await?
                })
                .await;
        }
        let root = self.backups_root();
        Ok(tokio::task::spawn_blocking(move || SavesOverview {
            worlds: list_worlds(&game),
            backups: list_backups(&root, &game),
        })
        .await?)
    }

    /// Runs blocking `work` while nothing else may use the instance.
    async fn save_job<T: Send + 'static>(
        &self,
        id: &str,
        work: impl FnOnce(InstanceRecord, &mut Job) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        if self.processes.is_active(id) {
            bail!("遊戲正在執行，請先關閉遊戲再處理存檔");
        }
        if self.is_locked(id) {
            bail!("這個實例正在安裝內容或處理其他存檔，請稍候再試");
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let sink = self.sink.clone();
        self.with_content_lock(id, |instance| {
            self.save_jobs.0.lock().unwrap().insert(id.to_string(), cancel.clone());
            async move {
                tokio::task::spawn_blocking(move || {
                    let id = instance.id.clone();
                    let report = |message: &str, percent: f64| {
                        emit(sink.as_ref(), names::SAVES_PROGRESS, &SaveProgress { instance_id: &id, message, percent })
                    };
                    let game = PathBuf::from(&instance.game_path);
                    if has_leftovers(&game) {
                        recover(&game)?;
                    }
                    work(instance, &mut Job::new(&cancel, &report))
                })
                .await?
            }
        })
        .await
        .inspect_err(|error| self.logs.error(format!("存檔作業未完成：{error:#}"), "存檔管理"))
    }

    pub fn cancel_save_job(&self, id: &str) {
        if let Some(cancel) = self.save_jobs.0.lock().unwrap().get(id) {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn backup_world_blocking(
        root: &Path,
        instance: &InstanceRecord,
        folder: &str,
        automatic: bool,
        job: &mut Job,
    ) -> Result<PathBuf> {
        let world = Path::new(&instance.game_path).join("saves").join(folder);
        let level = fs::read(world.join("level.dat")).ok().and_then(|d| parse_level(&d).ok()).unwrap_or_default();
        let meta = BackupMeta {
            instance_id: instance.id.clone(),
            instance_name: instance.name.clone(),
            minecraft_version: level.version.unwrap_or_else(|| instance.minecraft_version.clone()),
            folder: folder.to_string(),
            world_name: level.name.unwrap_or_else(|| folder.to_string()),
            created_at: crate::util::now_ms(),
            automatic,
        };
        write_backup(&world, &root.join(&instance.id), &meta, job)
    }

    /// Backs up one world and returns the file name of the zip.
    pub async fn backup_world(&self, id: &str, folder: &str) -> Result<String> {
        validate_folder(folder)?;
        let (root, folder) = (self.backups_root(), folder.to_string());
        self.save_job(id, move |instance, job| {
            let _lock = WorldLock::acquire(&Path::new(&instance.game_path).join("saves").join(&folder))?;
            let path = Self::backup_world_blocking(&root, &instance, &folder, false, job)?;
            Ok(path.file_name().unwrap_or_default().to_string_lossy().into_owned())
        })
        .await
    }

    /// Restores a backup and returns the folder it went to.
    pub async fn restore_world(&self, payload: RestorePayload) -> Result<String> {
        let archive = self.backup_path(&payload.instance_id, &payload.backup_id)?;
        self.restore_archive(&payload.instance_id, archive, payload.replace).await
    }

    /// Restores any zip that contains one world.
    pub async fn restore_archive(&self, id: &str, archive: PathBuf, replace: bool) -> Result<String> {
        let root = self.backups_root();
        self.save_job(id, move |instance, job| {
            let game = PathBuf::from(&instance.game_path);
            let meta = describe_backup(&archive).ok_or_else(|| anyhow!("這個 zip 裡沒有可以還原的世界"))?;
            let folder = if validate_folder(&meta.folder).is_ok() { meta.folder } else { "還原的世界".into() };
            let incoming = game.join(format!("{INCOMING}{}", uuid::Uuid::new_v4().simple()));
            let result = (|| {
                extract_world(&archive, &incoming, job)?;
                let current = game.join("saves").join(&folder);
                if !replace || !current.exists() {
                    job.check()?;
                    return place_new(&incoming, &game.join("saves"), &folder);
                }
                let lock = WorldLock::acquire(&current)?;
                Self::backup_world_blocking(&root, &instance, &folder, true, job)?;
                job.check()?;
                // Windows cannot rename a folder with an open file inside.
                drop(lock);
                place_replacing(&game, &incoming, &folder)?;
                Ok(folder.clone())
            })();
            if result.is_err() {
                let _ = fs::remove_dir_all(&incoming);
            }
            result
        })
        .await
    }

    /// Copies a world into another instance and returns its folder there.
    pub async fn copy_world(&self, payload: CopyWorldPayload) -> Result<String> {
        validate_folder(&payload.folder)?;
        if payload.instance_id == payload.target_id {
            bail!("請選擇另一個實例");
        }
        if self.processes.is_active(&payload.target_id) {
            bail!("目標實例正在執行，請先關閉遊戲");
        }
        if self.is_locked(&payload.target_id) {
            bail!("目標實例正在安裝內容或處理其他存檔，請稍候再試");
        }
        self.with_content_lock(&payload.target_id, |target| async move {
            let folder = payload.folder;
            self.save_job(&payload.instance_id, move |source, job| {
                let world = Path::new(&source.game_path).join("saves").join(&folder);
                let _lock = WorldLock::acquire(&world)?;
                let game = PathBuf::from(&target.game_path);
                let incoming = game.join(format!("{INCOMING}{}", uuid::Uuid::new_v4().simple()));
                let result = copy_world(&world, &incoming, job)
                    .and_then(|_| job.check())
                    .and_then(|_| place_new(&incoming, &game.join("saves"), &folder));
                if result.is_err() {
                    let _ = fs::remove_dir_all(&incoming);
                }
                result
            })
            .await
        })
        .await
    }

    /// Moves a backup to the recycle bin.
    pub async fn delete_backup(&self, instance_id: &str, backup_id: &str) -> Result<()> {
        let path = self.backup_path(instance_id, backup_id)?;
        tokio::task::spawn_blocking(move || trash::delete(&path).map_err(|e| anyhow!("無法移到資源回收筒：{e}"))).await?
    }

    /// Opens the folder with this instance's backups.
    pub async fn open_backups(&self, id: &str) -> Result<()> {
        self.read_instance(id).await?;
        let path = self.backups_root().join(id);
        tokio::fs::create_dir_all(&path).await?;
        crate::util::open_path(&path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(kind: u8, name: &str) -> Vec<u8> {
        [&[kind][..], &(name.len() as u16).to_be_bytes(), name.as_bytes()].concat()
    }
    fn text(name: &str, value: &str) -> Vec<u8> {
        [tag(8, name), (value.len() as u16).to_be_bytes().to_vec(), value.as_bytes().to_vec()].concat()
    }
    fn level(name: &str) -> Vec<u8> {
        let nbt = [
            tag(10, ""),
            tag(10, "Data"),
            // Lists, arrays and floats have to be skipped correctly.
            [tag(9, "List"), vec![10, 0, 0, 0, 1], text("LevelName", "wrong"), vec![0]].concat(),
            [tag(11, "Ints"), vec![0, 0, 0, 2], vec![0; 8]].concat(),
            [tag(6, "Double"), vec![0; 8]].concat(),
            text("LevelName", name),
            [tag(4, "LastPlayed"), 1_700_000_000_000i64.to_be_bytes().to_vec()].concat(),
            [tag(3, "GameType"), vec![0, 0, 0, 1]].concat(),
            [tag(1, "hardcore"), vec![1]].concat(),
            [tag(10, "Version"), text("Name", "1.21.1"), vec![0]].concat(),
            vec![0, 0],
        ]
        .concat();
        let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        gz.write_all(&nbt).unwrap();
        gz.finish().unwrap()
    }

    fn make_world(root: &Path, name: &str, marker: &[u8]) {
        fs::create_dir_all(root.join("region")).unwrap();
        fs::create_dir_all(root.join("datapacks")).unwrap();
        fs::write(root.join("level.dat"), level(name)).unwrap();
        fs::write(root.join("region/r.0.0.mca"), marker).unwrap();
        fs::write(root.join(LOCK_FILE), "☃").unwrap();
    }

    const A: &str = "aaaa";
    const B: &str = "bbbb";

    /// Two fake instances in a temporary data folder.
    fn service() -> (tempfile::TempDir, InstanceService) {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::LauncherPaths::new(dir.path().join("data"), dir.path().join("dl"));
        let core = crate::core::Core::new(paths, Arc::new(crate::events::NullSink));
        for id in [A, B] {
            let path = core.instances.instance_path(id).unwrap();
            fs::create_dir_all(&path).unwrap();
            let json = serde_json::json!({"id": id, "name": id, "version": "1.21.1", "minecraftVersion": "1.21.1", "gamePath": path});
            fs::write(path.join("instance.json"), json.to_string()).unwrap();
        }
        (dir, core.instances)
    }
    fn saves(service: &InstanceService, id: &str) -> PathBuf {
        service.instance_path(id).unwrap().join("saves")
    }
    fn region(service: &InstanceService, id: &str, folder: &str) -> Vec<u8> {
        fs::read(saves(service, id).join(folder).join("region/r.0.0.mca")).unwrap()
    }
    fn leftovers(service: &InstanceService, id: &str) -> bool {
        has_leftovers(&service.instance_path(id).unwrap())
    }

    #[test]
    fn reads_level_dat() {
        let info = parse_level(&level("我的世界")).unwrap();
        assert_eq!(info.name.as_deref(), Some("我的世界"));
        assert_eq!(info.last_played, Some(1_700_000_000_000));
        assert_eq!((info.game_type, info.hardcore, info.version.as_deref()), (Some(1), true, Some("1.21.1")));
        assert!(parse_level(b"broken").is_err());
        assert!(parse_level(&[]).is_err());
    }

    #[tokio::test]
    async fn backs_up_and_restores_as_copy() {
        let (_dir, s) = service();
        make_world(&saves(&s, A).join("World"), "World", b"one");
        s.backup_world(A, "World").await.unwrap();
        let overview = s.saves(A).await.unwrap();
        assert_eq!((overview.worlds.len(), overview.backups.len()), (1, 1));
        let backup = &overview.backups[0];
        assert_eq!((backup.meta.folder.as_str(), backup.meta.instance_id.as_str()), ("World", A));

        fs::write(saves(&s, A).join("World/region/r.0.0.mca"), b"two").unwrap();
        let payload = RestorePayload { instance_id: A.into(), backup_id: backup.id.clone(), replace: false };
        assert_eq!(s.restore_world(payload.clone()).await.unwrap(), "World (2)");
        assert_eq!(region(&s, A, "World"), b"two");
        assert_eq!(region(&s, A, "World (2)"), b"one");
        assert!(saves(&s, A).join("World (2)/datapacks").is_dir());
        // The backups of a deleted instance can still be restored elsewhere.
        fs::remove_dir_all(s.instance_path(A).unwrap()).unwrap();
        assert_eq!(s.saves(B).await.unwrap().backups.len(), 1);
        assert_eq!(s.restore_world(RestorePayload { instance_id: B.into(), ..payload }).await.unwrap(), "World");
        assert_eq!(region(&s, B, "World"), b"one");
    }

    #[tokio::test]
    async fn replacing_keeps_a_backup_of_the_current_world() {
        let (_dir, s) = service();
        let world = saves(&s, A).join("World");
        make_world(&world, "World", b"old");
        s.backup_world(A, "World").await.unwrap();
        let first = s.saves(A).await.unwrap().backups[0].id.clone();
        fs::write(world.join("region/r.0.0.mca"), b"new").unwrap();
        fs::write(world.join("extra.dat"), b"x").unwrap();
        s.restore_world(RestorePayload { instance_id: A.into(), backup_id: first, replace: true }).await.unwrap();
        assert_eq!(region(&s, A, "World"), b"old");
        assert!(!world.join("extra.dat").exists());
        assert!(!leftovers(&s, A));
        let automatic = s.saves(A).await.unwrap().backups.into_iter().find(|b| b.meta.automatic).unwrap();
        s.restore_world(RestorePayload { instance_id: A.into(), backup_id: automatic.id, replace: false }).await.unwrap();
        assert_eq!(region(&s, A, "World (2)"), b"new");
    }

    #[tokio::test]
    async fn damaged_backup_changes_nothing() {
        let (dir, s) = service();
        let world = saves(&s, A).join("World");
        make_world(&world, "World", &[7; 5000]);
        s.backup_world(A, "World").await.unwrap();
        let id = s.saves(A).await.unwrap().backups[0].id.clone();
        let path = s.backup_path(A, &id).unwrap();
        let mut data = fs::read(&path).unwrap();
        let at = data.windows(100).position(|w| w == [7; 100]).unwrap();
        data[at + 50] = 8;
        fs::write(&path, data).unwrap();
        for replace in [false, true] {
            let payload = RestorePayload { instance_id: A.into(), backup_id: id.clone(), replace };
            assert!(s.restore_world(payload).await.unwrap_err().to_string().contains("損壞"));
        }
        assert_eq!(region(&s, A, "World"), [7; 5000]);
        assert_eq!(fs::read_dir(saves(&s, A)).unwrap().count(), 1);
        assert!(!leftovers(&s, A));

        let evil = dir.path().join("evil.zip");
        crate::content::pack::tests::make_zip(&evil, &[("W/level.dat", &level("W")), ("W/../../x.txt", b"x")]);
        assert!(s.restore_archive(A, evil, false).await.is_err());
        let other = dir.path().join("other.zip");
        crate::content::pack::tests::make_zip(&other, &[("readme.txt", b"x")]);
        assert!(s.restore_archive(A, other, false).await.is_err());
        assert_eq!(fs::read_dir(saves(&s, A)).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn copies_to_another_instance_without_overwriting() {
        let (_dir, s) = service();
        make_world(&saves(&s, A).join("World"), "World", b"from a");
        make_world(&saves(&s, B).join("world"), "Other", b"from b");
        let payload = CopyWorldPayload { instance_id: A.into(), folder: "World".into(), target_id: B.into() };
        assert_eq!(s.copy_world(payload.clone()).await.unwrap(), "World (2)");
        assert_eq!(region(&s, B, "world"), b"from b");
        assert_eq!(region(&s, B, "World (2)"), b"from a");
        assert_eq!(region(&s, A, "World"), b"from a");
        assert!(s.copy_world(CopyWorldPayload { target_id: A.into(), ..payload.clone() }).await.is_err());
        assert!(s.copy_world(CopyWorldPayload { folder: "../saves".into(), ..payload }).await.is_err());
        assert!(!s.is_locked(A) && !s.is_locked(B));
    }

    #[tokio::test]
    async fn refuses_worlds_that_are_open() {
        let (_dir, s) = service();
        let world = saves(&s, A).join("World");
        make_world(&world, "World", b"x");
        s.backup_world(A, "World").await.unwrap();
        let backup_id = s.saves(A).await.unwrap().backups[0].id.clone();
        let game = File::options().write(true).open(world.join(LOCK_FILE)).unwrap();
        game.try_lock().unwrap();
        assert!(s.saves(A).await.unwrap().worlds[0].in_use);
        assert!(s.backup_world(A, "World").await.is_err());
        let restore = |replace| RestorePayload { instance_id: A.into(), backup_id: backup_id.clone(), replace };
        assert!(s.restore_world(restore(true)).await.is_err());
        assert_eq!(region(&s, A, "World"), b"x");
        // A separate copy does not touch the open world.
        assert!(s.restore_world(restore(false)).await.is_ok());
        drop(game);
        assert!(s.backup_world(A, "World").await.is_ok());
    }

    #[test]
    fn failed_swap_puts_the_world_back() {
        let dir = tempfile::tempdir().unwrap();
        make_world(&dir.path().join("saves/World"), "World", b"mine");
        let error = place_replacing(dir.path(), &dir.path().join("missing"), "World").unwrap_err();
        assert!(error.to_string().contains("放回"));
        assert_eq!(fs::read(dir.path().join("saves/World/region/r.0.0.mca")).unwrap(), b"mine");
        assert!(!has_leftovers(dir.path()));
    }

    #[tokio::test]
    async fn recovers_after_a_crash_during_the_swap() {
        let (_dir, s) = service();
        let game = s.instance_path(A).unwrap();
        fs::create_dir_all(game.join("saves")).unwrap();
        make_world(&game.join(format!("{REPLACED}1/World")), "World", b"mine");
        make_world(&game.join(format!("{INCOMING}2")), "World", b"half");
        let overview = s.saves(A).await.unwrap();
        assert_eq!(overview.worlds.len(), 1);
        assert_eq!(region(&s, A, "World"), b"mine");
        assert!(!leftovers(&s, A));
    }

    #[test]
    fn cancel_leaves_no_partial_backup() {
        let dir = tempfile::tempdir().unwrap();
        make_world(&dir.path().join("World"), "World", b"x");
        let cancel = AtomicBool::new(true);
        let out = dir.path().join("out");
        let meta = BackupMeta { folder: "World".into(), ..Default::default() };
        assert!(write_backup(&dir.path().join("World"), &out, &meta, &mut Job::new(&cancel, &|_, _| {})).is_err());
        assert_eq!(fs::read_dir(out).unwrap().count(), 0);
    }

    /// Lists a real game folder without changing it: `GAME_DIR=<folder>`.
    #[test]
    #[ignore]
    fn real_worlds() {
        let dir = PathBuf::from(std::env::var("GAME_DIR").unwrap());
        for mut world in list_worlds(&dir) {
            world.icon = world.icon.map(|i| format!("{} bytes", i.len()));
            println!("{world:?}");
        }
    }
}
