//! Sharing an instance without any server.
//!
//! The share code itself contains everything: the game and loader version and
//! the platform ids of the content. A CurseForge file id fits in two to three
//! bytes (sorted, only the differences are stored), so even a few hundred mods
//! stay short enough for a chat message. The friend's launcher downloads the
//! same files from CurseForge and Modrinth.
//!
//! Files on neither platform cannot be described this way. The `.mrpack`
//! export packs those in and also works with other launchers.
//!
//! Neither contains accounts, servers, launch settings, worlds, game options or
//! screenshots. Mod configuration is only exported when asked for.

use super::curseforge::{validate_download_url, CurseForgeClient};
use super::installer::InstallFile;
use super::local::{is_listed, DISABLED_SUFFIX};
use super::pack::{safe_relative_path, valid_version, CurseFileRef, PackPlan, RemoteFile};
use super::security::{fingerprint, parallel};
use super::types::{ContentKind, PackFormat};
use crate::instances::InstanceRecord;
use crate::launcher::Loader;
use crate::util::{sha1_hex, sha512_hex, ExpectedHash, HashAlgorithm};
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Starts every code; the digit is the format version.
const PREFIX: &str = "IDEA1.";
const MAX_CODE: usize = 256 * 1024;
const MAX_FILES: u64 = 5_000;
const KINDS: [ContentKind; 3] = [ContentKind::Mod, ContentKind::Resourcepack, ContentKind::Shader];
const LOADERS: [Loader; 4] = [Loader::Vanilla, Loader::Forge, Loader::Fabric, Loader::Neoforge];
/// Folders with the behavior of a pack, exported only on request.
const CONFIG_FOLDERS: [&str; 5] = ["config", "defaultconfigs", "kubejs", "scripts", "resources"];

// ------------------------------------------------------------------- code --

#[derive(Debug, Clone, PartialEq)]
struct ModrinthRef {
    kind: ContentKind,
    /// Version id: up to 8 base62 characters.
    version: String,
    /// Upper bits of the SHA-1, to pick one of several files of a version.
    sha1_bits: u8,
}

#[derive(Debug, Clone, PartialEq)]
struct ShareCode {
    name: String,
    minecraft: String,
    loader: Loader,
    loader_version: String,
    curse: Vec<u64>,
    modrinth: Vec<ModrinthRef>,
    /// Files the code could not include.
    missing: u64,
}

const BASE62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

fn base62(id: &str) -> Option<u64> {
    if id.len() != 8 {
        return None;
    }
    id.bytes().try_fold(0u64, |acc, c| Some(acc * 62 + BASE62.iter().position(|b| *b == c)? as u64))
}

fn unbase62(mut value: u64) -> Option<String> {
    let mut out = [0u8; 8];
    for slot in out.iter_mut().rev() {
        *slot = BASE62[(value % 62) as usize];
        value /= 62;
    }
    (value == 0).then(|| String::from_utf8_lossy(&out).into_owned())
}

fn put_number(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    put_number(out, text.len() as u64);
    out.extend(text.as_bytes());
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, len: usize) -> Result<&[u8]> {
        if self.0.len() < len {
            bail!("分享碼不完整，請重新複製一次");
        }
        let (head, tail) = self.0.split_at(len);
        self.0 = tail;
        Ok(head)
    }
    fn number(&mut self) -> Result<u64> {
        let mut value = 0u64;
        for shift in (0..63).step_by(7) {
            let byte = self.take(1)?[0];
            value |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        bail!("分享碼內容不正確")
    }
    fn text(&mut self) -> Result<String> {
        let len = self.number()?.min(MAX_CODE as u64) as usize;
        Ok(String::from_utf8(self.take(len)?.to_vec()).map_err(|_| anyhow!("分享碼內容不正確"))?)
    }
    fn count(&mut self) -> Result<u64> {
        let count = self.number()?;
        if count > MAX_FILES {
            bail!("分享碼內容不正確");
        }
        Ok(count)
    }
}

fn checksum(data: &[u8]) -> [u8; 4] {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum().to_be_bytes()
}

impl ShareCode {
    fn encode(&self) -> String {
        let mut out = vec![];
        put_text(&mut out, &self.name);
        put_text(&mut out, &self.minecraft);
        out.push(LOADERS.iter().position(|l| *l == self.loader).unwrap() as u8);
        put_text(&mut out, &self.loader_version);
        let mut ids = self.curse.clone();
        ids.sort_unstable();
        ids.dedup();
        put_number(&mut out, ids.len() as u64);
        let mut previous = 0;
        for id in ids {
            put_number(&mut out, id - previous);
            previous = id;
        }
        let refs: Vec<(u64, u8)> = self
            .modrinth
            .iter()
            .filter_map(|r| {
                let kind = KINDS.iter().position(|k| *k == r.kind)? as u8;
                Some((base62(&r.version)?, kind | (r.sha1_bits & 0xfc)))
            })
            .collect();
        put_number(&mut out, refs.len() as u64);
        for (id, info) in refs {
            out.extend(&id.to_be_bytes()[2..]);
            out.push(info);
        }
        put_number(&mut out, self.missing);
        let sum = checksum(&out);
        out.extend(sum);
        // The standard alphabet has no characters that chat apps format.
        format!("{PREFIX}{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(out))
    }

    /// Finds and reads a code in pasted text, ignoring line breaks.
    fn decode(text: &str) -> Result<Self> {
        if text.len() > MAX_CODE {
            bail!("貼上的內容太長，不是分享碼");
        }
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let start = compact.find("IDEA").ok_or_else(|| anyhow!("找不到分享碼，請貼上以 {PREFIX} 開頭的完整文字"))?;
        let body = compact[start..].strip_prefix(PREFIX).ok_or_else(|| {
            let newer = Regex::new(r"^IDEA\d+\.").unwrap().is_match(&compact[start..]);
            if newer { anyhow!("這個分享碼需要更新版本的啟動器") } else { anyhow!("找不到分享碼，請貼上以 {PREFIX} 開頭的完整文字") }
        })?;
        let end = body.find(|c: char| !(c.is_ascii_alphanumeric() || c == '+' || c == '/')).unwrap_or(body.len());
        let data = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(&body[..end])
            .map_err(|_| anyhow!("分享碼不完整，請重新複製一次"))?;
        if data.len() < 4 || checksum(&data[..data.len() - 4]) != data[data.len() - 4..] {
            bail!("分享碼不完整，請重新複製一次");
        }
        let mut r = Reader(&data[..data.len() - 4]);
        let name = r.text()?;
        let minecraft = r.text()?;
        let loader = *LOADERS.get(r.take(1)?[0] as usize).ok_or_else(|| anyhow!("分享碼內容不正確"))?;
        let loader_version = r.text()?;
        let mut previous = 0u64;
        let mut curse = vec![];
        for _ in 0..r.count()? {
            previous = previous.saturating_add(r.number()?);
            curse.push(super::types::positive_id(previous)?);
        }
        let mut modrinth = vec![];
        for _ in 0..r.count()? {
            let raw = r.take(7)?;
            let id = raw[..6].iter().fold(0u64, |acc, b| (acc << 8) | *b as u64);
            modrinth.push(ModrinthRef {
                kind: *KINDS.get((raw[6] & 3) as usize).ok_or_else(|| anyhow!("分享碼內容不正確"))?,
                version: unbase62(id).ok_or_else(|| anyhow!("分享碼內容不正確"))?,
                sha1_bits: raw[6] & 0xfc,
            });
        }
        let missing = r.number()?;
        if !valid_version(&minecraft)
            || (loader == Loader::Vanilla) != loader_version.is_empty()
            || (loader != Loader::Vanilla && !valid_version(&loader_version))
        {
            bail!("分享碼內容不正確");
        }
        Ok(Self { name: clean_name(&name), minecraft, loader, loader_version, curse, modrinth, missing })
    }
}

fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(120).collect();
    let name = name.trim();
    if name.is_empty() { "分享的實例".into() } else { name.into() }
}

/// Loader version out of an installed version id, such as `neoforge-21.1.265`,
/// `1.21.1-fabric0.16.5` or `1.7.10-Forge10.13.4.1614-1.7.10`.
fn loader_version(instance: &InstanceRecord) -> Result<Option<String>> {
    static VERSION: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)(?:fabric-loader-|fabric-?|neoforge-?|forge-?)(\d[A-Za-z0-9_.+-]*)$").unwrap());
    if instance.loader == Loader::Vanilla {
        return Ok(None);
    }
    let version = VERSION
        .captures(&instance.version)
        .map(|c| c[1].to_string())
        .ok_or_else(|| anyhow!("無法判斷這個實例的載入器版本"))?;
    let suffix = format!("-{}", instance.minecraft_version);
    Ok(Some(version.strip_suffix(&suffix).unwrap_or(&version).to_string()))
}

// --------------------------------------------------------------- analysis --

#[derive(Debug, Clone, Deserialize)]
struct ModrinthFile {
    hashes: HashMap<String, String>,
    url: String,
    filename: String,
    size: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct ModrinthVersion {
    id: String,
    files: Vec<ModrinthFile>,
}

struct LocalFile {
    path: String,
    kind: ContentKind,
    size: u64,
    sha1: String,
    sha512: String,
    fingerprint: u32,
    curse: Option<InstallFile>,
    modrinth: Option<(String, ModrinthFile)>,
}

impl LocalFile {
    /// CurseForge ids are shorter, but some authors only allow manual
    /// downloads there; Modrinth saves the friend that step.
    fn prefers_curse(&self) -> bool {
        self.curse.as_ref().is_some_and(|c| c.project.available || self.modrinth.is_none())
    }
}

pub struct Analysis {
    instance: InstanceRecord,
    loader_version: Option<String>,
    files: Vec<LocalFile>,
    /// Folders cannot be looked up; they only go into the export.
    folders: Vec<String>,
    disabled: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareSummary {
    pub code: String,
    /// Files the code covers.
    pub included: usize,
    /// Paths that are on neither platform.
    pub missing: Vec<String>,
    /// Paths the friend has to download by hand on CurseForge.
    pub manual: Vec<String>,
    /// Files the export packs in because Modrinth does not have them.
    pub bundled: usize,
    pub bundled_bytes: u64,
    pub disabled: usize,
    /// Existing folders with mod settings.
    pub config_folders: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub path: String,
    pub size: u64,
    /// Files left out, such as links or unsupported names.
    pub skipped: Vec<String>,
}

/// Hashes the enabled content. Blocking.
fn read_content(instance: InstanceRecord) -> Result<Analysis> {
    let root = PathBuf::from(&instance.game_path);
    let (mut paths, mut folders, mut disabled) = (vec![], vec![], 0);
    for kind in KINDS {
        let folder = kind.folder().unwrap();
        let entries = match std::fs::read_dir(root.join(folder)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(String::from) else { continue };
            let file_type = entry.file_type()?;
            if file_type.is_symlink() || !is_listed(kind, &name, file_type.is_dir()) {
                continue;
            }
            let path = format!("{folder}/{name}");
            if name.to_lowercase().ends_with(DISABLED_SUFFIX) {
                disabled += 1;
            } else if file_type.is_dir() {
                folders.push(path);
            } else {
                paths.push((path, kind));
            }
        }
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    folders.sort();
    let files = parallel(paths.len(), &AtomicBool::new(false), |index| {
        let (path, kind) = &paths[index];
        let data = std::fs::read(root.join(path)).with_context(|| format!("無法讀取 {path}"))?;
        Ok(LocalFile {
            path: path.clone(),
            kind: *kind,
            size: data.len() as u64,
            sha1: sha1_hex(&data),
            sha512: sha512_hex(&data),
            fingerprint: fingerprint(&data),
            curse: None,
            modrinth: None,
        })
    })
    .into_iter()
    .collect::<Result<Vec<_>>>()?;
    Ok(Analysis { loader_version: loader_version(&instance)?, instance, files, folders, disabled })
}

async fn modrinth_by_hash(hashes: &[String]) -> Result<HashMap<String, ModrinthVersion>> {
    let mut found = HashMap::new();
    for chunk in hashes.chunks(500) {
        let part: HashMap<String, ModrinthVersion> = crate::http::client()
            .post("https://api.modrinth.com/v2/version_files")
            .timeout(Duration::from_secs(30))
            .json(&json!({ "hashes": chunk, "algorithm": "sha1" }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        found.extend(part);
    }
    Ok(found)
}

async fn modrinth_versions(ids: &[String]) -> Result<Vec<ModrinthVersion>> {
    let mut found = vec![];
    for chunk in ids.chunks(100) {
        let mut url = url::Url::parse("https://api.modrinth.com/v2/versions")?;
        url.query_pairs_mut().append_pair("ids", &serde_json::to_string(chunk)?);
        let part: Vec<ModrinthVersion> = crate::http::client()
            .get(url)
            .timeout(Duration::from_secs(30))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        found.extend(part);
    }
    Ok(found)
}

/// Looks up the content of an instance. Only file hashes leave the computer.
pub async fn analyze(instance: InstanceRecord, client: &CurseForgeClient) -> Result<Analysis> {
    let mut analysis = tokio::task::spawn_blocking(move || read_content(instance)).await??;
    if analysis.files.is_empty() {
        return Ok(analysis);
    }
    let hashes: Vec<String> = analysis.files.iter().map(|f| f.sha1.clone()).collect();
    let fingerprints: Vec<u32> = analysis.files.iter().map(|f| f.fingerprint).collect();
    let (modrinth, curse) = tokio::join!(modrinth_by_hash(&hashes), async {
        if !client.configured() {
            return Ok(vec![]);
        }
        client.files_by_fingerprint(&fingerprints).await
    });
    // Without a full answer, files would wrongly be reported as unavailable.
    let modrinth = modrinth.map_err(|_| anyhow!("無法向 Modrinth 查詢檔案，請稍後再試"))?;
    let curse = curse?;
    for file in &mut analysis.files {
        file.modrinth = modrinth.get(&file.sha1).and_then(|version| {
            base62(&version.id)?;
            let found = version.files.iter().find(|f| f.hashes.get("sha1") == Some(&file.sha1))?;
            validate_download_url(&found.url).ok()?;
            Some((version.id.clone(), found.clone()))
        });
        let matches = || {
            curse.iter().filter(|(print, item)| {
                *print == file.fingerprint && item.file.is_available && item.project.kind == file.kind
            })
        };
        file.curse =
            matches().find(|(_, item)| item.project.available).or_else(|| matches().next()).map(|(_, item)| item.clone());
    }
    Ok(analysis)
}

impl Analysis {
    pub fn summary(&self) -> ShareSummary {
        let mut code = ShareCode {
            name: clean_name(&self.instance.name),
            minecraft: self.instance.minecraft_version.clone(),
            loader: self.instance.loader,
            loader_version: self.loader_version.clone().unwrap_or_default(),
            curse: vec![],
            modrinth: vec![],
            missing: 0,
        };
        let (mut missing, mut manual) = (self.folders.clone(), vec![]);
        for file in &self.files {
            match (&file.curse, &file.modrinth) {
                (Some(item), _) if file.prefers_curse() => {
                    code.curse.push(item.file.id);
                    if !item.project.available {
                        manual.push(file.path.clone());
                    }
                }
                (_, Some((version, _))) => code.modrinth.push(ModrinthRef {
                    kind: file.kind,
                    version: version.clone(),
                    sha1_bits: u8::from_str_radix(&file.sha1[..2], 16).unwrap_or(0) & 0xfc,
                }),
                _ => missing.push(file.path.clone()),
            }
        }
        code.missing = missing.len() as u64;
        let root = Path::new(&self.instance.game_path);
        let bundled: Vec<&LocalFile> = self.files.iter().filter(|f| f.modrinth.is_none()).collect();
        ShareSummary {
            code: code.encode(),
            included: code.curse.len() + code.modrinth.len(),
            missing,
            manual,
            bundled: bundled.len() + self.folders.len(),
            bundled_bytes: bundled.iter().map(|f| f.size).sum(),
            disabled: self.disabled,
            config_folders: CONFIG_FOLDERS.iter().filter(|f| root.join(f).is_dir()).map(|f| f.to_string()).collect(),
        }
    }

    /// Writes a Modrinth modpack that other launchers can import. Blocking.
    pub fn export(&self, target: &Path, include_config: bool) -> Result<ExportResult> {
        let mut dependencies = serde_json::Map::new();
        dependencies.insert("minecraft".into(), json!(self.instance.minecraft_version));
        let key = match self.instance.loader {
            Loader::Vanilla => None,
            Loader::Forge => Some("forge"),
            Loader::Fabric => Some("fabric-loader"),
            Loader::Neoforge => Some("neoforge"),
        };
        if let (Some(key), Some(version)) = (key, &self.loader_version) {
            dependencies.insert(key.into(), json!(version));
        }
        let root = Path::new(&self.instance.game_path);
        let (mut listed, mut bundled, mut skipped) = (vec![], vec![], vec![]);
        for file in &self.files {
            match &file.modrinth {
                Some((_, remote)) => listed.push(json!({
                    "path": file.path,
                    "hashes": { "sha1": file.sha1, "sha512": file.sha512 },
                    "downloads": [remote.url],
                    "fileSize": file.size,
                })),
                None => bundled.push(file.path.clone()),
            }
        }
        let mut folders = self.folders.clone();
        if include_config {
            folders.extend(CONFIG_FOLDERS.iter().filter(|f| root.join(f).is_dir()).map(|f| f.to_string()));
        }
        for folder in folders {
            collect(root, &folder, &mut bundled, &mut skipped)?;
        }
        let index = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "versionId": "1.0.0",
            "name": clean_name(&self.instance.name),
            "files": listed,
            "dependencies": dependencies,
        });

        let parent = target.parent().ok_or_else(|| anyhow!("儲存位置不正確"))?;
        let partial = parent.join(format!(".{}.partial", uuid::Uuid::new_v4().simple()));
        let result = (|| -> Result<()> {
            let mut zip = zip::ZipWriter::new(File::create_new(&partial).context("無法寫入選擇的位置")?);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("modrinth.index.json", options)?;
            zip.write_all(&serde_json::to_vec_pretty(&index)?)?;
            for path in &bundled {
                if safe_relative_path(path).is_err() {
                    skipped.push(path.clone());
                    continue;
                }
                let mut source = File::open(root.join(path)).with_context(|| format!("無法讀取 {path}"))?;
                zip.start_file(format!("overrides/{path}"), options)?;
                std::io::copy(&mut source, &mut zip)?;
            }
            zip.finish()?.sync_all()?;
            super::pack::inspect_pack_archive(&partial).context("匯出的檔案檢查失敗")?;
            std::fs::rename(&partial, target).context("無法寫入選擇的位置")?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_file(&partial);
            return Err(error);
        }
        Ok(ExportResult { path: target.to_string_lossy().into_owned(), size: std::fs::metadata(target)?.len(), skipped })
    }
}

fn collect(root: &Path, folder: &str, files: &mut Vec<String>, skipped: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(root.join(folder))? {
        let entry = entry?;
        let path = format!("{folder}/{}", entry.file_name().to_string_lossy());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect(root, &path, files, skipped)?;
        } else if kind.is_file() {
            files.push(path);
        } else {
            skipped.push(path);
        }
    }
    Ok(())
}

// ----------------------------------------------------------------- import --

pub struct SharedPack {
    pub plan: PackPlan,
    pub files: Vec<InstallFile>,
    /// What the friend should know before installing.
    pub notes: Vec<String>,
}

/// Turns pasted text into a pack that the normal import can install.
pub async fn resolve(text: &str, client: &CurseForgeClient) -> Result<SharedPack> {
    let code = ShareCode::decode(text)?;
    let ids: Vec<String> = code.modrinth.iter().map(|r| r.version.clone()).collect();
    let (curse, versions) = tokio::try_join!(
        async { if code.curse.is_empty() { Ok(vec![]) } else { client.files_by_id(&code.curse).await } },
        async {
            if ids.is_empty() {
                return Ok(vec![]);
            }
            modrinth_versions(&ids).await.map_err(|_| anyhow!("無法向 Modrinth 查詢檔案，請稍後再試"))
        },
    )?;
    build_pack(code, curse, versions)
}

fn build_pack(code: ShareCode, curse: Vec<InstallFile>, versions: Vec<ModrinthVersion>) -> Result<SharedPack> {
    let mut gone = 0;
    let mut paths = HashSet::new();
    let mut remote_files = vec![];
    for wanted in &code.modrinth {
        let file = versions.iter().find(|v| v.id == wanted.version).and_then(|version| {
            version.files.iter().find(|f| {
                let bits = f.hashes.get("sha1").and_then(|h| u8::from_str_radix(h.get(..2)?, 16).ok());
                bits.map(|b| b & 0xfc) == Some(wanted.sha1_bits)
            })
        });
        let Some(file) = file else {
            gone += 1;
            continue;
        };
        validate_download_url(&file.url)?;
        let path = safe_relative_path(&format!("{}/{}", wanted.kind.folder().unwrap(), file.filename))?.to_string();
        if !paths.insert(path.to_lowercase()) {
            continue;
        }
        let mut hashes = vec![];
        for (algorithm, key) in [(HashAlgorithm::Sha1, "sha1"), (HashAlgorithm::Sha512, "sha512")] {
            let hash = file.hashes.get(key).ok_or_else(|| anyhow!("Modrinth 回應缺少檔案雜湊"))?;
            hashes.push(ExpectedHash::new(algorithm, hash));
        }
        remote_files.push(RemoteFile { path, hashes, downloads: vec![file.url.clone()], file_size: file.size });
    }
    let files: Vec<InstallFile> = curse
        .into_iter()
        .filter(|item| code.curse.contains(&item.file.id) && item.file.is_available && item.project.kind.folder().is_some())
        .filter(|item| {
            let folder = item.project.kind.folder().unwrap();
            paths.insert(format!("{folder}/{}", item.file.file_name).to_lowercase())
        })
        .collect();
    gone += code.curse.len().saturating_sub(files.len());
    let mut notes = vec![];
    if code.missing > 0 {
        notes.push(format!("分享者有 {} 個檔案不在 CurseForge 或 Modrinth 上，不會安裝。需要的話請向對方索取。", code.missing));
    }
    if gone > 0 {
        notes.push(format!("有 {gone} 個檔案已經無法從平台下載，不會安裝。"));
    }
    let plan = PackPlan {
        name: code.name,
        format: PackFormat::Share,
        minecraft_version: code.minecraft,
        loader_version: (code.loader != Loader::Vanilla).then_some(code.loader_version),
        loader: code.loader,
        file_count: files.len() + remote_files.len(),
        needs_api_key: !files.is_empty(),
        icon: None,
        overrides: vec![],
        curse_files: files.iter().map(|f| CurseFileRef { project_id: f.project.id, file_id: f.file.id }).collect(),
        remote_files,
    };
    Ok(SharedPack { plan, files, notes })
}

/// The install job expects an archive; a shared pack has nothing in it.
pub fn write_empty_archive(path: &Path, plan: &PackPlan) -> Result<()> {
    let mut zip = zip::ZipWriter::new(File::create_new(path)?);
    zip.start_file("modrinth.index.json", zip::write::SimpleFileOptions::default())?;
    let index = json!({
        "formatVersion": 1, "game": "minecraft", "versionId": "1", "name": plan.name, "files": [],
        "dependencies": { "minecraft": plan.minecraft_version },
    });
    zip.write_all(&serde_json::to_vec(&index)?)?;
    zip.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::pack::inspect_pack_archive;
    use crate::content::types::{ContentFile, ContentProject};

    fn code() -> ShareCode {
        ShareCode {
            name: "我的模組包".into(),
            minecraft: "1.21.1".into(),
            loader: Loader::Neoforge,
            loader_version: "21.1.265".into(),
            curse: vec![5_000_000, 6_123_456, 7_999_999],
            modrinth: vec![
                ModrinthRef { kind: ContentKind::Shader, version: "zzzzzzzz".into(), sha1_bits: 0xfc },
                ModrinthRef { kind: ContentKind::Mod, version: "00aB3xYz".into(), sha1_bits: 0x04 },
            ],
            missing: 2,
        }
    }

    fn instance(root: &Path) -> InstanceRecord {
        serde_json::from_value(json!({
            "id": "a", "name": "Pack", "version": "neoforge-21.1.265", "minecraftVersion": "1.21.1", "loader": "neoforge",
            "gamePath": root, "offlineUsername": "SecretName", "server": {"address": "secret.example", "autoJoin": true}
        }))
        .unwrap()
    }

    fn curse_item(id: u64, kind: ContentKind, name: &str, available: bool) -> InstallFile {
        InstallFile {
            project: ContentProject {
                id: id + 1, name: name.into(), summary: String::new(), kind, authors: vec![], icon: None,
                website_url: String::new(), downloads: 0, available,
            },
            file: serde_json::from_value::<ContentFile>(json!({"id": id, "modId": id + 1, "fileName": name, "isAvailable": true})).unwrap(),
        }
    }

    #[test]
    fn code_round_trips_through_chat() {
        let text = code().encode();
        assert_eq!(ShareCode::decode(&text).unwrap(), code());
        let wrapped = format!("來玩這個！\n```\n{}\n{}\n```", &text[..30], &text[30..]);
        assert_eq!(ShareCode::decode(&wrapped).unwrap(), code());
        assert!(ShareCode::decode(&text[..text.len() - 3]).unwrap_err().to_string().contains("不完整"));
        let mut changed = text.clone().into_bytes();
        changed[20] = if changed[20] == b'A' { b'B' } else { b'A' };
        assert!(ShareCode::decode(&String::from_utf8(changed).unwrap()).is_err());
        assert!(ShareCode::decode("hello").is_err());
        assert!(ShareCode::decode("IDEA2.abc").unwrap_err().to_string().contains("更新版本"));
        let bad = ShareCode { minecraft: "../x".into(), ..code() };
        assert!(ShareCode::decode(&bad.encode()).is_err());
    }

    #[test]
    fn large_packs_fit_in_a_chat_message() {
        let curse = (0..300u64).map(|i| 4_000_000 + i * 13_001).collect();
        let text = ShareCode { curse, modrinth: vec![], ..code() }.encode();
        assert!(text.len() < 1_300, "{}", text.len());
    }

    #[test]
    fn reads_loader_versions() {
        for (id, minecraft, expected) in [
            ("neoforge-21.1.265", "1.21.1", "21.1.265"),
            ("fabric-loader-0.16.5-1.21.1", "1.21.1", "0.16.5"),
            ("26.2-fabric0.20.1", "26.2", "0.20.1"),
            ("1.20.1-forge-47.4.16", "1.20.1", "47.4.16"),
            ("1.7.10-Forge10.13.4.1614-1.7.10", "1.7.10", "10.13.4.1614"),
        ] {
            let mut record = instance(Path::new("x"));
            (record.version, record.minecraft_version) = (id.into(), minecraft.into());
            assert_eq!(loader_version(&record).unwrap().as_deref(), Some(expected), "{id}");
        }
    }

    #[test]
    fn export_contains_only_chosen_files() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        for (path, text) in [
            ("mods/known.jar", "known"),
            ("mods/own.jar", "own"),
            ("mods/off.jar.disabled", "off"),
            ("resourcepacks/Mine/pack.mcmeta", "{}"),
            ("config/mod.toml", "token=1"),
            ("options.txt", "lastServer:secret.example"),
            ("servers.dat", "secret.example"),
            ("instance.json", "{}"),
            ("saves/World/level.dat", "x"),
        ] {
            std::fs::create_dir_all(game.join(path).parent().unwrap()).unwrap();
            std::fs::write(game.join(path), text).unwrap();
        }
        let mut analysis = read_content(instance(&game)).unwrap();
        assert_eq!((analysis.files.len(), analysis.folders.len(), analysis.disabled), (2, 1, 1));
        let known = analysis.files.iter_mut().find(|f| f.path == "mods/known.jar").unwrap();
        known.modrinth = Some((
            "00aB3xYz".into(),
            ModrinthFile { hashes: HashMap::new(), url: "https://cdn.modrinth.com/a.jar".into(), filename: "a.jar".into(), size: 5 },
        ));
        let summary = analysis.summary();
        assert_eq!((summary.included, summary.bundled), (1, 2));
        assert_eq!(summary.missing, ["resourcepacks/Mine", "mods/own.jar"]);
        assert_eq!(summary.config_folders, ["config"]);

        let target = dir.path().join("out.mrpack");
        for config in [false, true] {
            analysis.export(&target, config).unwrap();
            let plan = inspect_pack_archive(&target).unwrap();
            assert_eq!((plan.loader, plan.loader_version.as_deref()), (Loader::Neoforge, Some("21.1.265")));
            assert_eq!(plan.remote_files[0].path, "mods/known.jar");
            let mut zip = zip::ZipArchive::new(File::open(&target).unwrap()).unwrap();
            let mut names: Vec<String> = zip.file_names().map(String::from).collect();
            names.sort();
            let mut expected = vec!["modrinth.index.json", "overrides/mods/own.jar", "overrides/resourcepacks/Mine/pack.mcmeta"];
            if config {
                expected.insert(1, "overrides/config/mod.toml");
            }
            assert_eq!(names, expected);
            let index = std::io::read_to_string(zip.by_name("modrinth.index.json").unwrap()).unwrap();
            assert!(!index.to_lowercase().contains("secret"));
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn builds_an_installable_pack() {
        let version = |id: &str, sha1: &str, name: &str| ModrinthVersion {
            id: id.into(),
            files: vec![ModrinthFile {
                hashes: HashMap::from([("sha1".into(), sha1.into()), ("sha512".into(), "0".repeat(128))]),
                url: "https://cdn.modrinth.com/x".into(),
                filename: name.into(),
                size: 1,
            }],
        };
        let curse = vec![
            curse_item(5_000_000, ContentKind::Mod, "a.jar", true),
            curse_item(6_123_456, ContentKind::Mod, "b.jar", false),
        ];
        let sha1 = format!("ff{}", "0".repeat(38));
        let pack = build_pack(code(), curse.clone(), vec![version("zzzzzzzz", &sha1, "s.zip")]).unwrap();
        assert_eq!(pack.plan.remote_files[0].path, "shaderpacks/s.zip");
        assert_eq!((pack.plan.file_count, pack.files.len()), (3, 2));
        // One CurseForge and one Modrinth file are gone.
        assert!(pack.notes.len() == 2 && pack.notes[1].contains("2 個"));
        assert!(build_pack(code(), curse, vec![version("zzzzzzzz", &sha1, "../s.zip")]).is_err());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pack.zip");
        write_empty_archive(&path, &pack.plan).unwrap();
        assert_eq!(inspect_pack_archive(&path).unwrap().file_count, 0);
    }

    /// Reads a real instance without changing it and resolves its own code:
    /// `INSTANCE=<folder>`. Exports to a temporary folder.
    #[tokio::test]
    #[ignore]
    async fn real_instance() {
        let root = PathBuf::from(std::env::var("INSTANCE").unwrap());
        let record: InstanceRecord = serde_json::from_slice(&std::fs::read(root.join("instance.json")).unwrap()).unwrap();
        let client = CurseForgeClient::new(crate::content::curseforge::publisher_key());
        let started = std::time::Instant::now();
        let analysis = analyze(record, &client).await.unwrap();
        let summary = analysis.summary();
        println!(
            "files {} included {} code {} chars, manual {}, missing {:?}, bundled {} ({} MB), {:?}",
            analysis.files.len(), summary.included, summary.code.len(), summary.manual.len(), summary.missing,
            summary.bundled, summary.bundled_bytes / 1_000_000, started.elapsed()
        );
        let pack = resolve(&summary.code, &client).await.unwrap();
        println!("resolved {} of {}, {:?}, {:?}", pack.plan.file_count, summary.included, pack.notes, started.elapsed());
        let dir = tempfile::tempdir().unwrap();
        let out = analysis.export(&dir.path().join("x.mrpack"), true).unwrap();
        println!("mrpack {} MB skipped {:?}", out.size / 1_000_000, out.skipped);
    }
}
