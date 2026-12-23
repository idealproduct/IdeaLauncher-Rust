//! Java runtime discovery and automatic Adoptium download.

use crate::java_scan;
use crate::util::{check_cancel, hide_window};
use anyhow::{anyhow, bail, Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;
use sha2::Digest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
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

/// Prefix of the folders in `<minecraft>/java` that a runtime is unpacked in.
pub(crate) const STAGING_PREFIX: &str = ".tmp-";

/// Finds the best installed Java for the required major version, downloading
/// an Adoptium JRE into `<minecraft>/java` when none is available.
pub async fn find_java(
    minecraft_root: &Path,
    required: u32,
    cancel: Option<&CancellationToken>,
    log: &(dyn Fn(String) + Send + Sync),
) -> Result<PathBuf> {
    let installs = java_scan::scan(minecraft_root, &[]).await;
    for install in java_scan::ranked(&installs, required) {
        // The scan trusts the `release` file, so check that it really runs.
        if java_major_version(&install.path).await == Some(install.major) {
            log(format!("自動選擇 Java {}（{}）：{}", install.version, install.vendor, install.path.display()));
            return Ok(install.path.clone());
        }
        log(format!("略過無法執行的 Java：{}", install.path.display()));
    }
    log(format!("找不到 Java {required}，開始下載 Java runtime"));
    let java = install_runtime(minecraft_root, required, cancel).await?;
    log(format!("Java {required} runtime 安裝完成"));
    Ok(java)
}

#[derive(Deserialize)]
struct Asset {
    binary: AssetBinary,
}
#[derive(Deserialize)]
struct AssetBinary {
    package: AssetPackage,
}
#[derive(Deserialize)]
struct AssetPackage {
    link: String,
    checksum: String,
}

const ADOPTIUM_API: &str = "https://api.adoptium.net";

async fn download_runtime(api: &str, major: u32, target: &JavaTarget, cancel: Option<&CancellationToken>) -> Result<Vec<u8>> {
    let url = format!(
        "{api}/v3/assets/latest/{major}/hotspot?architecture={}&image_type=jre&os={}&vendor=eclipse",
        target.arch, target.os
    );
    let assets: Vec<Asset> = crate::http::get_json(&url, cancel).await?;
    let package = assets.into_iter().next().ok_or_else(|| anyhow!("Adoptium 沒有提供適用的版本"))?.binary.package;
    let archive = crate::http::get_bytes(&package.link, cancel, JAVA_DOWNLOAD_TIMEOUT).await?;
    if !hex::encode(sha2::Sha256::digest(&archive)).eq_ignore_ascii_case(&package.checksum) {
        bail!("下載的檔案與 Adoptium 公布的 SHA-256 不符");
    }
    Ok(archive)
}

/// One install per major version at a time; instances installed side by side
/// share the runtime folder.
fn install_lock(major: u32) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: Lazy<Mutex<HashMap<u32, Arc<tokio::sync::Mutex<()>>>>> = Lazy::new(Default::default);
    LOCKS.lock().unwrap().entry(major).or_default().clone()
}

pub async fn install_runtime(
    minecraft_root: &Path,
    required: u32,
    cancel: Option<&CancellationToken>,
) -> Result<PathBuf> {
    install_runtime_from(ADOPTIUM_API, minecraft_root, required, cancel).await
}

async fn install_runtime_from(
    api: &str,
    minecraft_root: &Path,
    required: u32,
    cancel: Option<&CancellationToken>,
) -> Result<PathBuf> {
    // Adoptium has no Java 16 JRE; see `java_scan::is_compatible`.
    let major = if required == 16 { 17 } else { required };
    let lock = install_lock(major);
    let _guard = loop {
        if let Some(token) = cancel {
            check_cancel(token)?;
        }
        if let Ok(guard) = tokio::time::timeout(Duration::from_millis(500), lock.lock()).await {
            break guard;
        }
    };
    let target = download_target();
    let java_dir = minecraft_root.join("java");
    let runtime_dir = java_dir.join(major.to_string()).join(format!("{}-{}", target.os, target.arch));
    if let Some(existing) = find_java_in(&runtime_dir, 0) {
        if java_major_version(&existing).await == Some(major) {
            return Ok(existing);
        }
    }
    let mut archive = None;
    let mut last_error = None;
    for attempt in 1..=JAVA_DOWNLOAD_RETRIES {
        match download_runtime(api, major, &target, cancel).await {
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
            "無法下載 Java {major} runtime，已重試 {JAVA_DOWNLOAD_RETRIES} 次：{}",
            last_error.map(|e| e.to_string()).unwrap_or_default()
        )
    })?;

    // Unpacked aside and moved into place once it runs, so that nothing ever
    // picks up a half-written runtime.
    let staging = java_dir.join(format!("{STAGING_PREFIX}{}", uuid::Uuid::new_v4().simple()));
    let result = unpack_runtime(archive, target.extension, &staging, &runtime_dir, major).await;
    if result.is_err() {
        let _ = tokio::fs::remove_dir_all(&staging).await;
    }
    result?;
    find_java_in(&runtime_dir, 0).ok_or_else(|| anyhow!("Java {major} runtime 安裝後無法驗證"))
}

async fn unpack_runtime(
    archive: Vec<u8>,
    extension: &'static str,
    staging: &Path,
    runtime_dir: &Path,
    major: u32,
) -> Result<()> {
    let dir = staging.to_path_buf();
    let java = tokio::task::spawn_blocking(move || -> Result<Option<PathBuf>> {
        std::fs::create_dir_all(&dir)?;
        if extension == "zip" {
            extract_zip(&archive, &dir)?;
        } else {
            let decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(archive));
            let mut tar = tar::Archive::new(decoder);
            tar.set_preserve_permissions(true);
            tar.unpack(&dir).context("Java runtime 解壓縮失敗")?;
        }
        Ok(find_java_in(&dir, 0))
    })
    .await??
    .ok_or_else(|| anyhow!("Java {major} runtime 安裝後無法驗證"))?;
    if java_major_version(&java).await != Some(major) {
        bail!("Java {major} runtime 安裝後無法驗證");
    }
    if runtime_dir.exists() {
        tokio::fs::remove_dir_all(runtime_dir).await.context("無法移除損壞的 Java runtime")?;
    }
    if let Some(parent) = runtime_dir.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    // Antivirus software may still hold the new files for a moment.
    let mut attempt = 0;
    while let Err(error) = tokio::fs::rename(staging, runtime_dir).await {
        attempt += 1;
        if attempt == 10 {
            return Err(error).context("無法將 Java runtime 移到資料夾");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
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

    /// Serves an asset list and `archive`; returns the address and a counter
    /// of archive downloads.
    async fn fake_adoptium(archive: Vec<u8>, checksum: String) -> (String, Arc<std::sync::atomic::AtomicU32>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let downloads = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (base, count) = (address.clone(), downloads.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0u8; 4096];
                let read = socket.read(&mut request).await.unwrap_or(0);
                let body = if request[..read].starts_with(b"GET /v3/assets/latest/17/") {
                    serde_json::to_vec(&serde_json::json!([{ "binary": {
                        "package": { "link": format!("{base}/jre.zip"), "checksum": checksum }
                    } }]))
                    .unwrap()
                } else {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    archive.clone()
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        (address, downloads)
    }

    #[tokio::test]
    async fn refuses_a_runtime_with_a_wrong_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let (api, downloads) = fake_adoptium(b"not a runtime".to_vec(), "00".repeat(32)).await;
        let error = install_runtime_from(&api, dir.path(), 17, None).await.unwrap_err();
        assert!(error.to_string().contains("SHA-256"), "{error}");
        assert_eq!(downloads.load(std::sync::atomic::Ordering::SeqCst), JAVA_DOWNLOAD_RETRIES);
        assert!(!dir.path().join("java").exists());
    }

    /// Two installs at once, with the Java 17 in `JAVA17_HOME` as the download.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore]
    async fn installs_a_runtime_once() {
        use std::io::Write;
        fn add(zip: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>, dir: &Path, prefix: &str) {
            let options =
                zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
                if entry.path().is_dir() {
                    add(zip, &entry.path(), &name);
                } else {
                    zip.start_file(name, options).unwrap();
                    zip.write_all(&std::fs::read(entry.path()).unwrap()).unwrap();
                }
            }
        }
        let home = PathBuf::from(std::env::var_os("JAVA17_HOME").expect("JAVA17_HOME"));
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        add(&mut zip, &home, "jdk-17-jre");
        let archive = zip.finish().unwrap().into_inner();
        let checksum = hex::encode(sha2::Sha256::digest(&archive));

        let dir = tempfile::tempdir().unwrap();
        let (api, downloads) = fake_adoptium(archive, checksum).await;
        let (a, b) = tokio::join!(
            install_runtime_from(&api, dir.path(), 16, None),
            install_runtime_from(&api, dir.path(), 17, None)
        );
        let java = a.unwrap();
        assert_eq!(java, b.unwrap());
        assert_eq!(java_major_version(&java).await, Some(17));
        assert_eq!(downloads.load(std::sync::atomic::Ordering::SeqCst), 1);
        let left: Vec<_> =
            std::fs::read_dir(dir.path().join("java")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["17"]);
    }
}
