//! Java runtime discovery and automatic Adoptium download.

use crate::util::{check_cancel, hide_window};
use anyhow::{anyhow, bail, Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const JAVA_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const JAVA_DOWNLOAD_RETRIES: u32 = 3;

pub fn java_binary_name() -> &'static str {
    if cfg!(windows) {
        "java.exe"
    } else {
        "java"
    }
}

pub fn java_executable(home: &Path) -> PathBuf {
    home.join("bin").join(java_binary_name())
}

static VERSION_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)version\s+"(\d+)(?:\.(\d+))?"#).unwrap());

/// Parses `java -version` output; `1.8` → 8.
pub fn parse_java_version(output: &str) -> Option<u32> {
    let caps = VERSION_RE.captures(output)?;
    let major: u32 = caps.get(1)?.as_str().parse().ok()?;
    if major == 1 {
        caps.get(2)?.as_str().parse().ok()
    } else {
        Some(major)
    }
}

pub async fn java_major_version(java: &Path) -> Option<u32> {
    let mut command = tokio::process::Command::new(java);
    command.arg("-version").stdin(std::process::Stdio::null());
    hide_window(&mut command);
    let output = tokio::time::timeout(Duration::from_secs(20), command.output()).await.ok()?.ok()?;
    parse_java_version(&String::from_utf8_lossy(&output.stderr))
        .or_else(|| parse_java_version(&String::from_utf8_lossy(&output.stdout)))
}

fn find_java_in(directory: &Path, depth: u32) -> Option<PathBuf> {
    if depth > 4 {
        return None;
    }
    let entries = std::fs::read_dir(directory).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            if let Some(found) = find_java_in(&path, depth + 1) {
                return Some(found);
            }
        } else if entry.file_name().to_string_lossy().eq_ignore_ascii_case(java_binary_name())
            && directory.file_name().map(|n| n == "bin").unwrap_or(false)
        {
            return Some(path);
        }
    }
    None
}

pub struct JavaTarget {
    pub os: &'static str,
    pub arch: &'static str,
    pub extension: &'static str,
}

pub fn download_target() -> JavaTarget {
    let os = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86") {
        "x86-32"
    } else {
        "x64"
    };
    JavaTarget { os, arch, extension: if os == "windows" { "zip" } else { "tar.gz" } }
}

fn candidate_paths() -> BTreeSet<PathBuf> {
    let mut candidates = BTreeSet::new();
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        candidates.insert(java_executable(Path::new(&home)));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.insert(dir.join(java_binary_name()));
        }
    }
    #[cfg(windows)]
    for root in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
        let Some(root) = std::env::var_os(root) else { continue };
        for folder in ["Java", "Eclipse Adoptium", "Microsoft", "Temurin"] {
            if let Ok(entries) = std::fs::read_dir(Path::new(&root).join(folder)) {
                for entry in entries.flatten() {
                    if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        candidates.insert(java_executable(&entry.path()));
                    }
                }
            }
        }
    }
    candidates
}

/// Finds an installed Java of the required major version, downloading an
/// Adoptium JRE into `<minecraft>/java` when none is available.
pub async fn find_java(
    minecraft_root: &Path,
    required: u32,
    cancel: Option<&CancellationToken>,
    log: &(dyn Fn(String) + Send + Sync),
) -> Result<PathBuf> {
    for candidate in candidate_paths() {
        if candidate.is_file() && java_major_version(&candidate).await == Some(required) {
            return Ok(candidate);
        }
    }
    log(format!("找不到 Java {required}，開始下載 Java runtime"));
    let java = install_runtime(minecraft_root, required, cancel).await?;
    log(format!("Java {required} runtime 安裝完成"));
    Ok(java)
}

pub async fn install_runtime(
    minecraft_root: &Path,
    required: u32,
    cancel: Option<&CancellationToken>,
) -> Result<PathBuf> {
    let target = download_target();
    let runtime_dir = minecraft_root
        .join("java")
        .join(required.to_string())
        .join(format!("{}-{}", target.os, target.arch));
    if let Some(existing) = find_java_in(&runtime_dir, 0) {
        if java_major_version(&existing).await == Some(required) {
            return Ok(existing);
        }
    }
    let url = format!(
        "https://api.adoptium.net/v3/binary/latest/{required}/ga/{}/{}/jre/hotspot/normal/eclipse",
        target.os, target.arch
    );
    let mut archive = None;
    let mut last_error = None;
    for attempt in 1..=JAVA_DOWNLOAD_RETRIES {
        match crate::http::get_bytes(&url, cancel, JAVA_DOWNLOAD_TIMEOUT).await {
            Ok(bytes) => {
                archive = Some(bytes);
                break;
            }
            Err(error) => {
                if let Some(token) = cancel {
                    check_cancel(token)?;
                }
                last_error = Some(error);
                if attempt < JAVA_DOWNLOAD_RETRIES {
                    tokio::time::sleep(Duration::from_secs(2 * attempt as u64)).await;
                }
            }
        }
    }
    let archive = archive.ok_or_else(|| {
        anyhow!(
            "無法下載 Java {required} runtime，已重試 {JAVA_DOWNLOAD_RETRIES} 次：{}",
            last_error.map(|e| e.to_string()).unwrap_or_default()
        )
    })?;

    let dir = runtime_dir.clone();
    let extension = target.extension;
    tokio::task::spawn_blocking(move || -> Result<()> {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        if extension == "zip" {
            extract_zip(&archive, &dir)
        } else {
            let decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(archive));
            let mut tar = tar::Archive::new(decoder);
            tar.set_preserve_permissions(true);
            tar.unpack(&dir).context("Java runtime 解壓縮失敗")
        }
    })
    .await??;

    let java = find_java_in(&runtime_dir, 0)
        .ok_or_else(|| anyhow!("Java {required} runtime 安裝後無法驗證"))?;
    if java_major_version(&java).await != Some(required) {
        bail!("Java {required} runtime 安裝後無法驗證");
    }
    Ok(java)
}

/// Extracts a zip archive, refusing entries that escape the destination.
pub fn extract_zip(archive: &[u8], destination: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive))?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let Some(relative) = entry.enclosed_name() else {
            bail!("壓縮檔包含不安全的路徑");
        };
        let target = destination.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_versions() {
        assert_eq!(parse_java_version("java version \"1.8.0_381\""), Some(8));
        assert_eq!(parse_java_version("openjdk version \"17.0.8\" 2023-07-18"), Some(17));
        assert_eq!(parse_java_version("openjdk version \"21\" 2023-09-19"), Some(21));
        assert_eq!(parse_java_version("nothing"), None);
    }
}
