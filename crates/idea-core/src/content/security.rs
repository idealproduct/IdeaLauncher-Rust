//! Static safety check for modpack files. Files are only read, never run.
//!
//! A clean result means that no *known* signature matched, not that a file is
//! safe: new or changed malware will not match.
//!
//! Signature sources (read 2026-12-23):
//! - fractureiser technical notes, community investigation:
//!   https://github.com/fractureiser-investigation/fractureiser/blob/main/docs/tech.md
//! - Bitdefender Labs, "Infected Minecraft Mods Lead to Multi-Stage,
//!   Multi-Platform Infostealer Malware" (fractureiser SHA-1 list)
//! - Check Point Research, "Fake Minecraft mods distributed by the Stargazers
//!   Ghost Network" (2025, SHA-256 list):
//!   https://research.checkpoint.com/2025/minecraft-mod-malware-stargazers/
//! - The shape of fractureiser's second loader is described by the detector
//!   https://github.com/MCRcortex/nekodetector

use super::curseforge::CurseForgeClient;
use super::pack::PackPlan;
use anyhow::Result;
use once_cell::sync::Lazy;
use regex::bytes::Regex;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

const MAX_ENTRY: u64 = 64 * 1024 * 1024;
const MAX_TOTAL: u64 = 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 200_000;
const MAX_DEPTH: usize = 4;
const CLASS_MAGIC: [u8; 4] = [0xCA, 0xFE, 0xBA, 0xBE];
const ZIP_MAGIC: [u8; 4] = [b'P', b'K', 3, 4];

const FRACTUREISER: &str = "fractureiser";
const STARGAZERS: &str = "Stargazers 假模組";

const KNOWN_SHA1: &[(&str, &str)] = &[
    ("33677ca0e4c565b1f34baa74a79c09a3b690bf41", FRACTUREISER),
    ("2db855a7f40c015f8c9ca7cbab69e1f1aafa210b", FRACTUREISER),
    ("284a4449e58868036b2bafdfb5a210fd0480ef4a", FRACTUREISER),
    ("0c6576bdc6d1b92d581c18f3a150905ad97fa080", FRACTUREISER),
    ("c55c3e9d6a4355f36b0710ab189d5131a290df26", FRACTUREISER),
    ("32536577d5bb074abd493ad98dc12ccc86f30172", FRACTUREISER),
    ("a4b6385d1140c111549d95eab25cb51922eefba2", FRACTUREISER),
    ("b0752dcf01d56f420cb084c84b641b9c132e8a73", FRACTUREISER),
    ("282adb0edc52ce955932de48ef06df36e1050ada", FRACTUREISER),
    ("dc43c4685c3f47808ac207d1667cc1eb915b2d82", FRACTUREISER),
    ("52d08736543a240b0cbbbf2da03691ae525bb119", FRACTUREISER),
    ("6ec85c8112c25abe4a71998eb32480d266408863", FRACTUREISER),
    ("e50eadd3293e35e60e89d1914bbc67ab597c8721", FRACTUREISER),
    ("c2d0c87a1fe99e3c44a52c48d8bcf65a67b3e9a5", FRACTUREISER),
    ("e299bf5a025f5c3fff45d017c3c2f467fa599915", FRACTUREISER),
    ("2de8f42871213f17771be2943e5f9da3b0a94ad2", FRACTUREISER),
];

const KNOWN_SHA256: &[(&str, &str)] = &[
    ("1d1aaccdc13244e980c0c024610ecc77ea2674a33a52129edf1bb4ce3b2cc2fc", FRACTUREISER),
    ("05b143fd7061bdd317bd42c373c5352bec351a44fa849ded58236013126d2963", STARGAZERS),
    ("9ca41431df9445535b96a45529fce9f9a8b7f26c08ac8989a57787462da3342f", STARGAZERS),
    ("c5936514e05e8b1327f0df393f4d311afd080e5467062151951e94bbd7519703", STARGAZERS),
    ("9a678140ce41bdd8c02065908ee85935e8d01e2530069df42856a1d6c902bae1", STARGAZERS),
    ("4c8a6ad89c4218507e27ad6ef4ddadb6b507020c74691d02b986a252fb5dc612", STARGAZERS),
    ("51e423e8ab1eb49691d8500983f601989286f0552f444f342245197b74bc6fcf", STARGAZERS),
    ("5d80105913e42efe58f4c325ac9b7c89857cc67e1dcab9d99f865a28ef084b37", STARGAZERS),
    ("97df45c790994bbe7ac1a2cf83d42791c9d832fa21b99c867f5b329e0cc63f64", STARGAZERS),
    ("4c944b07832d5c29e7b499d9dd17a3d71f0fd918ab68694d110cbb8523b8af49", STARGAZERS),
    ("5590eaa4f11a6ed4351bc983e47d9dfd91245b89f3108bfd8b7f86e40d00b9fa", STARGAZERS),
];

/// fractureiser's servers, as they appear once its byte arrays are decoded.
const FRACTUREISER_HOSTS: [&str; 3] = ["85.217.144.130", "107.189.3.101", "files-8ie.pages.dev"];

/// Addresses in readable text. A security mod may list these too, so a match
/// on its own is only suspicious.
static PLAIN_INDICATORS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"85\.217\.144\.130|107\.189\.3\.101|files-8ie\.pages\.dev|\.skyrage\.de|pastebin\.com/raw/(?:xCa3vSiP|C9QvUqi3)",
    )
    .unwrap()
});
static EXEC_ARRAY: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\(\[Ljava/lang/String;\)Ljava/lang/Process;").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Matches published malware.
    Known,
    /// Resembles malware, but legitimate code could look the same.
    Suspicious,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityFinding {
    /// `/`-separated path inside the pack or instance.
    pub path: String,
    pub severity: Severity,
    pub reason: String,
    /// Class or bundled jar in which it was found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileOrigin {
    /// Neither platform knows this exact file.
    Unlisted,
    /// Downloaded by the pack from another website.
    External,
    /// The platforms could not be asked.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnofficialFile {
    pub path: String,
    pub origin: FileOrigin,
    /// Windows/Unix program or script rather than a jar.
    pub executable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// Result of checking a pack before anything is installed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackSecurity {
    pub findings: Vec<SecurityFinding>,
    pub unofficial: Vec<UnofficialFile>,
    /// Bundled jars whose exact content is published on CurseForge/Modrinth.
    pub listed_files: usize,
    pub scanned_files: usize,
    /// Files that could not be read completely.
    pub incomplete: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FileScan {
    pub path: String,
    pub sha1: String,
    pub fingerprint: u32,
    /// Contains Java classes (or claims to be a jar).
    pub java: bool,
    pub executable: bool,
    pub incomplete: bool,
    pub findings: Vec<SecurityFinding>,
}

// ------------------------------------------------------------- signatures --

fn known_file(sha1: &str, sha256: &str) -> Option<&'static str> {
    KNOWN_SHA1
        .iter()
        .find(|(hash, _)| *hash == sha1)
        .or_else(|| KNOWN_SHA256.iter().find(|(hash, _)| *hash == sha256))
        .map(|(_, family)| *family)
}

/// Decodes text that a class builds byte by byte (`new byte[] {56, 53, …}`),
/// which is how fractureiser hides its strings. Works on the raw bytes of the
/// class: `dup, <index>, <value>, bastore` with an index counting from zero.
fn hidden_strings(class: &[u8]) -> Vec<String> {
    fn push(code: &[u8]) -> Option<(i32, usize)> {
        match *code.first()? {
            op @ 0x02..=0x08 => Some((op as i32 - 3, 1)),
            0x10 => Some((*code.get(1)? as i8 as i32, 2)),
            0x11 => Some((i16::from_be_bytes([*code.get(1)?, *code.get(2)?]) as i32, 3)),
            _ => None,
        }
    }
    fn element(code: &[u8], index: i32) -> Option<(u8, usize)> {
        if *code.first()? != 0x59 {
            return None;
        }
        let (found, a) = push(&code[1..])?;
        if found != index {
            return None;
        }
        let (value, b) = push(&code[1 + a..])?;
        (*code.get(1 + a + b)? == 0x54).then_some((value as u8, 2 + a + b))
    }
    let mut out = vec![];
    let mut at = 0;
    while at < class.len() {
        let (mut text, mut next) = (vec![], at);
        while let Some((byte, size)) = element(&class[next..], text.len() as i32) {
            text.push(byte);
            next += size;
        }
        if text.len() >= 3 {
            if let Ok(text) = String::from_utf8(text) {
                out.push(text);
            }
        }
        at = next.max(at + 1);
    }
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn check_class(name: &str, data: &[u8]) -> Option<(Severity, String)> {
    if name.starts_with("dev/neko/nekoclient/") || name.starts_with("dev/neko/nekoinjector/") {
        return Some((Severity::Known, "包含 fractureiser 惡意程式的元件".into()));
    }
    let hidden = hidden_strings(data);
    if hidden.iter().any(|s| FRACTUREISER_HOSTS.iter().any(|host| s.contains(host))) {
        return Some((Severity::Known, "藏有 fractureiser 惡意程式的伺服器位址".into()));
    }
    if hidden.iter().any(|s| s == "java.net.URLClassLoader") {
        return Some((Severity::Suspicious, "以隱藏文字的方式從網路載入程式，手法與 fractureiser 相同".into()));
    }
    if PLAIN_INDICATORS.is_match(data) {
        return Some((Severity::Suspicious, "提到已知惡意程式使用過的網址".into()));
    }
    if EXEC_ARRAY.is_match(data)
        && contains(data, b"java/util/Base64$Decoder")
        && contains(data, b"getRuntime")
        && contains(data, b"getPath")
        && contains(data, b"concat")
    {
        return Some((Severity::Suspicious, "會解碼隱藏的指令並在電腦上執行".into()));
    }
    None
}

// ---------------------------------------------------------------- reading --

struct Walk {
    budget: u64,
    java: bool,
    incomplete: bool,
    /// (severity, reason, location)
    hits: Vec<(Severity, String, Option<String>)>,
}

impl Walk {
    fn hit(&mut self, severity: Severity, reason: String, location: Option<String>) {
        // One example per reason is enough: an infected jar can hold many.
        if !self.hits.iter().any(|(_, r, _)| *r == reason) {
            self.hits.push((severity, reason, location));
        }
    }

    fn archive(&mut self, data: &[u8], prefix: &str, depth: usize) {
        let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(data)) else {
            self.incomplete = true;
            return;
        };
        if depth > MAX_DEPTH || zip.len() > MAX_ENTRIES {
            self.incomplete = true;
            return;
        }
        for index in 0..zip.len() {
            // Java looks at the content, not the extension, so do the same.
            match self.entry(&mut zip, index) {
                Ok(Some((name, data))) => {
                    let location = format!("{prefix}{name}");
                    if data.starts_with(&CLASS_MAGIC) {
                        self.java = true;
                        if let Some((severity, reason)) = check_class(&name, &data) {
                            self.hit(severity, reason, Some(location));
                        }
                    } else {
                        let sha256 = hex::encode(sha2::Sha256::digest(&data));
                        if let Some(family) = known_file(&crate::util::sha1_hex(&data), &sha256) {
                            self.hit(Severity::Known, known_reason(family), Some(location.clone()));
                        }
                        self.archive(&data, &format!("{location} → "), depth + 1);
                    }
                }
                Ok(None) => {}
                Err(_) => self.incomplete = true,
            }
        }
    }

    /// Reads an entry if it is a class or another archive.
    fn entry<R: Read + Seek>(&mut self, zip: &mut zip::ZipArchive<R>, index: usize) -> Result<Option<(String, Vec<u8>)>> {
        let mut entry = zip.by_index(index)?;
        let mut data = vec![];
        entry.by_ref().take(4).read_to_end(&mut data)?;
        if data != CLASS_MAGIC && data != ZIP_MAGIC {
            return Ok(None);
        }
        let limit = MAX_ENTRY.min(self.budget);
        entry.by_ref().take(limit + 1).read_to_end(&mut data)?;
        if data.len() as u64 > limit {
            anyhow::bail!("entry too large");
        }
        self.budget -= data.len() as u64;
        Ok(Some((entry.name().trim_end_matches('/').to_string(), data)))
    }
}

fn known_reason(family: &str) -> String {
    format!("與已公布的惡意檔案（{family}）完全相同")
}

fn is_executable(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    ["exe", "msi", "scr", "com", "bat", "cmd", "ps1", "vbs", "vbe", "wsf", "hta", "lnk", "dll", "sh", "command"]
        .contains(&ext.as_str())
}

fn is_jar_name(path: &str) -> bool {
    let name = path.to_lowercase();
    let name = name.strip_suffix(".disabled").unwrap_or(&name);
    name.ends_with(".jar") || name.ends_with(".litemod")
}

/// Checks one file. Blocking and CPU-bound.
pub fn scan_file(path: &str, data: &[u8]) -> FileScan {
    let mut scan = FileScan {
        path: path.to_string(),
        java: is_jar_name(path),
        executable: is_executable(path) || data.starts_with(b"MZ"),
        ..Default::default()
    };
    let archive = data.starts_with(&ZIP_MAGIC);
    let class = data.starts_with(&CLASS_MAGIC);
    if !scan.java && !scan.executable && !archive && !class {
        return scan;
    }
    scan.sha1 = crate::util::sha1_hex(data);
    let sha256 = hex::encode(sha2::Sha256::digest(data));
    let mut walk = Walk { budget: MAX_TOTAL, java: scan.java, incomplete: false, hits: vec![] };
    if let Some(family) = known_file(&scan.sha1, &sha256) {
        walk.hit(Severity::Known, known_reason(family), None);
    }
    if class {
        walk.java = true;
        if let Some((severity, reason)) = check_class(path, data) {
            walk.hit(severity, reason, None);
        }
    } else if archive || scan.java {
        walk.archive(data, "", 0);
    }
    walk.hits.sort_by_key(|(severity, _, _)| *severity);
    scan.java = walk.java;
    scan.incomplete = walk.incomplete;
    if scan.java {
        scan.fingerprint = fingerprint(data);
    }
    scan.findings = walk
        .hits
        .into_iter()
        .map(|(severity, reason, location)| SecurityFinding {
            path: path.to_string(),
            severity,
            reason,
            location,
            sha256: sha256.clone(),
        })
        .collect();
    scan
}

/// Runs `job` for `0..count` on several threads and keeps the order.
pub(super) fn parallel<T: Send>(count: usize, stop: &AtomicBool, job: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 8).min(count.max(1));
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(count));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                if index >= count || stop.load(Ordering::Relaxed) {
                    break;
                }
                let value = job(index);
                results.lock().unwrap().push((index, value));
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, value)| value).collect()
}

/// Checks everything the pack brings along itself (its override folders).
/// Blocking; the archive must have passed `inspect_pack_archive`.
pub fn scan_pack_overrides(archive: &Path, plan: &PackPlan) -> Result<Vec<FileScan>> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?)?;
    let mut entries = vec![];
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index)?;
        let name = entry.name().to_string();
        let relative = plan.overrides.iter().find_map(|p| name.strip_prefix(&format!("{p}/")));
        if let Some(relative) = relative.filter(|r| !r.is_empty() && !r.ends_with('/')) {
            entries.push((index, relative.to_string()));
        }
    }
    let scans = parallel(entries.len(), &AtomicBool::new(false), |i| -> Result<FileScan> {
        let (index, path) = &entries[i];
        let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?)?;
        let mut entry = zip.by_index(*index)?;
        let mut data = vec![];
        entry.read_to_end(&mut data)?;
        Ok(scan_file(path, &data))
    });
    scans.into_iter().collect()
}

/// Checks every file below `root`. Blocking.
pub fn scan_directory(root: &Path, stop: &AtomicBool) -> Result<Vec<FileScan>> {
    fn collect(dir: &Path, prefix: &str, out: &mut Vec<(PathBuf, String)>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                collect(&entry.path(), &format!("{path}/"), out)?;
            } else if kind.is_file() {
                out.push((entry.path(), path));
            }
        }
        Ok(())
    }
    let mut files = vec![];
    collect(root, "", &mut files)?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    parallel(files.len(), stop, |i| Ok(scan_file(&files[i].1, &std::fs::read(&files[i].0)?))).into_iter().collect()
}

// ----------------------------------------------------------------- origin --

/// CurseForge's file fingerprint: MurmurHash2 without whitespace bytes.
pub fn fingerprint(data: &[u8]) -> u32 {
    const M: u32 = 0x5bd1_e995;
    let bytes = || data.iter().copied().filter(|b| !matches!(b, 9 | 10 | 13 | 32));
    let mut hash = 1u32 ^ bytes().count() as u32;
    let (mut word, mut filled) = (0u32, 0);
    for byte in bytes() {
        word |= (byte as u32) << (8 * filled);
        filled += 1;
        if filled == 4 {
            let mut k = word.wrapping_mul(M);
            k = (k ^ (k >> 24)).wrapping_mul(M);
            hash = hash.wrapping_mul(M) ^ k;
            (word, filled) = (0, 0);
        }
    }
    if filled > 0 {
        hash = (hash ^ word).wrapping_mul(M);
    }
    hash = (hash ^ (hash >> 13)).wrapping_mul(M);
    hash ^ (hash >> 15)
}

/// Which of these SHA-1 values are files published on Modrinth.
async fn modrinth_files(hashes: &[String]) -> Result<HashSet<String>> {
    let mut found = HashSet::new();
    for chunk in hashes.chunks(500) {
        let known: HashMap<String, serde::de::IgnoredAny> = crate::http::client()
            .post("https://api.modrinth.com/v2/version_files")
            .timeout(Duration::from_secs(15))
            .json(&serde_json::json!({ "hashes": chunk, "algorithm": "sha1" }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        found.extend(known.into_keys());
    }
    Ok(found)
}

fn external_host(url: &str) -> Option<String> {
    let host = url::Url::parse(url).ok()?.host_str()?.to_string();
    (host != "cdn.modrinth.com" && !host.ends_with(".forgecdn.net")).then_some(host)
}

/// Turns raw scans into the summary shown before an import. Only file hashes
/// are sent to CurseForge and Modrinth, never names or contents.
pub async fn summarize(scans: Vec<FileScan>, plan: &PackPlan, curseforge: &CurseForgeClient) -> PackSecurity {
    let jars: Vec<&FileScan> = scans.iter().filter(|s| s.java).collect();
    // Files the pack downloads from somewhere other than the two platforms.
    let external: Vec<(&super::pack::RemoteFile, String, String)> = plan
        .remote_files
        .iter()
        .filter_map(|file| {
            let host = file.downloads.iter().find_map(|url| external_host(url))?;
            let sha1 = file.hashes.iter().find(|h| h.algorithm == crate::util::HashAlgorithm::Sha1)?;
            Some((file, host, sha1.value.to_lowercase()))
        })
        .collect();
    let mut hashes: Vec<String> = jars.iter().map(|s| s.sha1.clone()).collect();
    hashes.extend(external.iter().map(|(_, _, sha1)| sha1.clone()));
    let fingerprints: Vec<u32> = jars.iter().map(|s| s.fingerprint).collect();
    let (modrinth, curse) = tokio::join!(
        async { if hashes.is_empty() { Ok(HashSet::new()) } else { modrinth_files(&hashes).await } },
        async { if fingerprints.is_empty() { Ok(HashSet::new()) } else { curseforge.known_fingerprints(&fingerprints).await } },
    );
    classify(&scans, &external, modrinth.ok(), curse.ok())
}

fn classify(
    scans: &[FileScan],
    external: &[(&super::pack::RemoteFile, String, String)],
    modrinth: Option<HashSet<String>>,
    curse: Option<HashSet<u32>>,
) -> PackSecurity {
    let mut out = PackSecurity::default();
    for scan in scans {
        if !scan.java && !scan.executable && scan.sha1.is_empty() {
            continue;
        }
        out.scanned_files += 1;
        out.findings.extend(scan.findings.iter().cloned());
        if scan.incomplete {
            out.incomplete.push(scan.path.clone());
        }
        let listed = scan.java
            && (modrinth.as_ref().map_or(false, |m| m.contains(&scan.sha1))
                || curse.as_ref().map_or(false, |c| c.contains(&scan.fingerprint)));
        if listed {
            out.listed_files += 1;
        } else if scan.java || scan.executable {
            let asked = !scan.java || (modrinth.is_some() && curse.is_some());
            out.unofficial.push(UnofficialFile {
                path: scan.path.clone(),
                origin: if asked { FileOrigin::Unlisted } else { FileOrigin::Unknown },
                executable: scan.executable,
                host: None,
            });
        }
    }
    for (file, host, sha1) in external {
        if !modrinth.as_ref().map_or(false, |m| m.contains(sha1)) {
            out.unofficial.push(UnofficialFile {
                path: file.path.clone(),
                origin: FileOrigin::External,
                executable: is_executable(&file.path),
                host: Some(host.clone()),
            });
        }
    }
    out.findings.sort_by(|a, b| (a.severity, &a.path).cmp(&(b.severity, &b.path)));
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// Bytecode of `new byte[] { … }` filled with `text`. Harmless: it is not a
    /// loadable class, only the pattern the scanner looks for.
    pub fn hidden(text: &str) -> Vec<u8> {
        let mut out = vec![];
        for (index, byte) in text.bytes().enumerate() {
            out.push(0x59);
            match index {
                0..=5 => out.push(3 + index as u8),
                6..=127 => out.extend([0x10, index as u8]),
                _ => out.extend([0x11, (index >> 8) as u8, index as u8]),
            }
            out.extend([0x10, byte, 0x54]);
        }
        out
    }

    pub fn class(body: &[u8]) -> Vec<u8> {
        [&CLASS_MAGIC[..], &[0, 0, 0, 52], body].concat()
    }

    pub fn jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, data) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn severity(scan: &FileScan) -> Option<Severity> {
        scan.findings.first().map(|f| f.severity)
    }

    #[test]
    fn decodes_hidden_strings() {
        let long = "x".repeat(140);
        let data = [hidden("http"), vec![0xb7, 0, 1], hidden(&long), hidden("ab")].concat();
        assert_eq!(hidden_strings(&class(&data)), vec!["http".to_string(), long]);
    }

    #[test]
    fn detects_fractureiser_shapes() {
        let infected = class(&[hidden("java.net.URLClassLoader"), hidden("85.217.144.130")].concat());
        let scan = scan_file("mods/a.jar", &jar(&[("ok/Fine.class", &class(b"")), ("x/Main.class", &infected)]));
        assert_eq!(severity(&scan), Some(Severity::Known));
        assert_eq!(scan.findings[0].location.as_deref(), Some("x/Main.class"));

        let variant = class(&hidden("java.net.URLClassLoader"));
        assert_eq!(severity(&scan_file("mods/a.jar", &jar(&[("A.class", &variant)]))), Some(Severity::Suspicious));
        let mention = class(b"blocked: 85.217.144.130");
        assert_eq!(severity(&scan_file("mods/a.jar", &jar(&[("A.class", &mention)]))), Some(Severity::Suspicious));
        let client = jar(&[("dev/neko/nekoclient/Client.class", &class(b""))]);
        assert_eq!(severity(&scan_file("mods/a.jar", &client)), Some(Severity::Known));
    }

    #[test]
    fn looks_inside_nested_and_renamed_files() {
        let infected = class(&hidden("85.217.144.130"));
        let inner = jar(&[("Main.class", &infected)]);
        let outer = jar(&[("META-INF/jars/lib.bin", &inner)]);
        let scan = scan_file("config/data.dat", &outer);
        assert!(scan.java);
        assert_eq!(severity(&scan), Some(Severity::Known));
        assert_eq!(scan.findings[0].location.as_deref(), Some("META-INF/jars/lib.bin → Main.class"));
        // A renamed class entry is still a class.
        assert_eq!(severity(&scan_file("mods/a.jar", &jar(&[("logo.png", &infected)]))), Some(Severity::Known));
    }

    #[test]
    fn clean_and_broken_files() {
        let scan = scan_file("mods/ok.jar", &jar(&[("A.class", &class(b"hello")), ("a.txt", b"text")]));
        assert!(scan.java && !scan.incomplete && scan.findings.is_empty());
        assert!(scan_file("mods/broken.jar", b"not a zip").incomplete);
        let resources = scan_file("resourcepacks/r.zip", &jar(&[("pack.mcmeta", b"{}")]));
        assert!(!resources.java && !resources.incomplete);
        assert!(scan_file("config/a.toml", b"x=1").sha1.is_empty());
        assert!(scan_file("run.bat", b"echo").executable);
    }

    #[test]
    fn hash_lists_are_well_formed() {
        for (hash, len) in
            KNOWN_SHA1.iter().map(|(h, _)| (h, 40)).chain(KNOWN_SHA256.iter().map(|(h, _)| (h, 64)))
        {
            assert!(hash.len() == len && hash.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')), "{hash}");
        }
        assert_eq!(known_file("dc43c4685c3f47808ac207d1667cc1eb915b2d82", ""), Some(FRACTUREISER));
        assert_eq!(known_file("", ""), None);
    }

    #[test]
    fn classifies_origin() {
        let scan = |path: &str| scan_file(path, &jar(&[("A.class", &class(path.as_bytes()))]));
        let scans = vec![scan("mods/modrinth.jar"), scan("mods/curse.jar"), scan("mods/own.jar"), scan_file("run.bat", b"x")];
        let modrinth = HashSet::from([scans[0].sha1.clone()]);
        let curse = HashSet::from([scans[1].fingerprint]);
        let result = classify(&scans, &[], Some(modrinth.clone()), Some(curse));
        assert_eq!(result.listed_files, 2);
        let paths: Vec<_> = result.unofficial.iter().map(|f| (f.path.as_str(), f.origin, f.executable)).collect();
        assert_eq!(paths, [("mods/own.jar", FileOrigin::Unlisted, false), ("run.bat", FileOrigin::Unlisted, true)]);
        // One platform unreachable: do not claim that the file is unlisted.
        let result = classify(&scans, &[], Some(modrinth), None);
        assert_eq!(result.unofficial[0].origin, FileOrigin::Unknown);
        assert_eq!(external_host("https://github.com/a/b.jar").as_deref(), Some("github.com"));
        assert_eq!(external_host("https://cdn.modrinth.com/a.jar"), None);
    }

    /// Reads real mods to look for false alarms: `SCAN_DIR=<mods folder>`.
    #[test]
    #[ignore]
    fn real_directory() {
        let dir = std::env::var("SCAN_DIR").unwrap();
        let start = std::time::Instant::now();
        let scans = scan_directory(Path::new(&dir), &AtomicBool::new(false)).unwrap();
        let jars = scans.iter().filter(|s| s.java).count();
        println!("{} files, {jars} jars, {:?}", scans.len(), start.elapsed());
        for scan in scans.iter().filter(|s| s.incomplete || !s.findings.is_empty()) {
            println!("{} incomplete={} {:#?}", scan.path, scan.incomplete, scan.findings);
        }
    }

    /// Asks the real platforms about real mods: `SCAN_DIR=<mods folder>`.
    #[tokio::test]
    #[ignore]
    async fn real_origin() {
        let dir = std::env::var("SCAN_DIR").unwrap();
        let scans = scan_directory(Path::new(&dir), &AtomicBool::new(false)).unwrap();
        let jars: Vec<_> = scans.iter().filter(|s| s.java).collect();
        let client = CurseForgeClient::new(super::super::curseforge::publisher_key());
        let prints: Vec<u32> = jars.iter().map(|s| s.fingerprint).collect();
        let hashes: Vec<String> = jars.iter().map(|s| s.sha1.clone()).collect();
        println!("jars {}", jars.len());
        println!("curseforge {:?}", client.known_fingerprints(&prints).await.map(|s| s.len()));
        println!("modrinth {:?}", modrinth_files(&hashes).await.map(|s| s.len()));
    }
}
