//! Forge and NeoForge installation (replaces `installForgeTask` /
//! `installNeoForgedTask`). Supports both the legacy installer format
//! (`install` + `versionInfo`) and the modern processor-based format.

use super::InstallCtx;
use crate::http::download_verified;
use crate::util::{hide_window, sha1_hex};
use crate::version::{maven_path, validate_version_id, version_json_path, LIBRARIES_URL};
use anyhow::{anyhow, bail, Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/";
pub const NEOFORGE_MAVEN: &str = "https://maven.neoforged.net/releases/";
const FORGE_PROMOTIONS: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";

static VERSION_TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"<version>([^<]+)</version>").unwrap());

pub fn parse_maven_versions(xml: &str) -> Vec<String> {
    VERSION_TAG.captures_iter(xml).map(|c| c[1].to_string()).collect()
}

/// Numeric-aware comparison (like `localeCompare(..., {numeric: true})`).
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    static PART: Lazy<Regex> = Lazy::new(|| Regex::new(r"\d+|\D+").unwrap());
    let pa: Vec<&str> = PART.find_iter(a).map(|m| m.as_str()).collect();
    let pb: Vec<&str> = PART.find_iter(b).map(|m| m.as_str()).collect();
    for (x, y) in pa.iter().zip(pb.iter()) {
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(n), Ok(m)) => n.cmp(&m),
            _ => x.cmp(y),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    pa.len().cmp(&pb.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Forge,
    NeoForge,
}

/// Coordinates of the installer artifact for a given loader version.
struct InstallerCoords {
    maven: &'static str,
    group_path: &'static str,
    artifact: &'static str,
    full_version: String,
}

impl InstallerCoords {
    fn url(&self) -> String {
        format!(
            "{}{}/{}/{v}/{a}-{v}-installer.jar",
            self.maven,
            self.group_path,
            self.artifact,
            v = self.full_version,
            a = self.artifact
        )
    }
}

async fn forge_coords(minecraft: &str, loader_version: Option<&str>, ctx: &InstallCtx) -> Result<InstallerCoords> {
    let xml = crate::http::get_text(
        &format!("{FORGE_MAVEN}net/minecraftforge/forge/maven-metadata.xml"),
        Some(&ctx.cancel),
    )
    .await
    .context("無法取得 Forge 版本清單")?;
    let all = parse_maven_versions(&xml);
    let prefix = format!("{minecraft}-");
    let candidates: Vec<&String> = all.iter().filter(|v| v.starts_with(&prefix)).collect();
    let wanted = match loader_version {
        Some(v) => Some(v.trim_start_matches(&prefix).to_string()),
        None => {
            let promos: Value = crate::http::get_json(FORGE_PROMOTIONS, Some(&ctx.cancel)).await.unwrap_or(Value::Null);
            promos
                .pointer(&format!("/promos/{minecraft}-recommended"))
                .or_else(|| promos.pointer(&format!("/promos/{minecraft}-latest")))
                .and_then(Value::as_str)
                .map(String::from)
        }
    };
    let full = match wanted {
        Some(forge) => {
            let exact = format!("{minecraft}-{forge}");
            candidates
                .iter()
                .find(|v| **v == &exact || v.starts_with(&format!("{exact}-")))
                .map(|v| v.to_string())
        }
        None => candidates.iter().max_by(|a, b| compare_versions(a, b)).map(|v| v.to_string()),
    }
    .ok_or_else(|| anyhow!("Forge does not support Minecraft {minecraft}"))?;
    Ok(InstallerCoords { maven: FORGE_MAVEN, group_path: "net/minecraftforge", artifact: "forge", full_version: full })
}

/// NeoForge version prefix for a Minecraft version: `1.21` → `21.0.`,
/// `1.21.1` → `21.1.`; non-`1.x` versions use `<mc>.`.
pub fn neoforge_prefix(minecraft: &str) -> String {
    match minecraft.strip_prefix("1.") {
        Some(rest) => {
            let mut parts = rest.split('.');
            let major = parts.next().unwrap_or_default();
            let minor = parts.next().unwrap_or("0");
            format!("{major}.{minor}.")
        }
        None => format!("{minecraft}."),
    }
}

async fn neoforge_coords(minecraft: &str, loader_version: Option<&str>, ctx: &InstallCtx) -> Result<InstallerCoords> {
    // 1.20.1 NeoForge was published as `net.neoforged:forge:1.20.1-<ver>`.
    if minecraft == "1.20.1" {
        let full = match loader_version {
            Some(v) => format!("1.20.1-{}", v.trim_start_matches("1.20.1-")),
            None => {
                let xml = crate::http::get_text(
                    &format!("{NEOFORGE_MAVEN}net/neoforged/forge/maven-metadata.xml"),
                    Some(&ctx.cancel),
                )
                .await?;
                parse_maven_versions(&xml)
                    .into_iter()
                    .filter(|v| v.starts_with("1.20.1-"))
                    .max_by(|a, b| compare_versions(a, b))
                    .ok_or_else(|| anyhow!("NeoForge does not support Minecraft {minecraft}"))?
            }
        };
        return Ok(InstallerCoords { maven: NEOFORGE_MAVEN, group_path: "net/neoforged", artifact: "forge", full_version: full });
    }
    let full = match loader_version {
        Some(v) => v.to_string(),
        None => latest_neoforge(minecraft, ctx).await?,
    };
    Ok(InstallerCoords { maven: NEOFORGE_MAVEN, group_path: "net/neoforged", artifact: "neoforge", full_version: full })
}

pub async fn latest_neoforge(minecraft: &str, ctx: &InstallCtx) -> Result<String> {
    let xml = crate::http::get_text(
        &format!("{NEOFORGE_MAVEN}net/neoforged/neoforge/maven-metadata.xml"),
        Some(&ctx.cancel),
    )
    .await
    .context("Unable to fetch NeoForge versions")?;
    let prefix = neoforge_prefix(minecraft);
    parse_maven_versions(&xml)
        .into_iter()
        .filter(|v| v.starts_with(&prefix))
        .max_by(|a, b| compare_versions(a, b))
        .ok_or_else(|| anyhow!("NeoForge does not support Minecraft {minecraft}"))
}

/// Installs Forge or NeoForge; returns the new version id.
pub async fn install(
    flavor: Flavor,
    minecraft: &str,
    root: &Path,
    java: &Path,
    loader_version: Option<&str>,
    ctx: &InstallCtx,
) -> Result<String> {
    let coords = match flavor {
        Flavor::Forge => forge_coords(minecraft, loader_version, ctx).await?,
        Flavor::NeoForge => neoforge_coords(minecraft, loader_version, ctx).await?,
    };
    ctx.log(format!("下載 {} 安裝器：{}", coords.artifact, coords.full_version));
    let installer = crate::http::get_bytes(&coords.url(), Some(&ctx.cancel), std::time::Duration::from_secs(300))
        .await
        .with_context(|| format!("無法下載安裝器 {}", coords.url()))?;
    let work = root.join(".installer-work").join(uuid::Uuid::new_v4().simple().to_string());
    tokio::fs::create_dir_all(&work).await?;
    let installer_path = work.join("installer.jar");
    tokio::fs::write(&installer_path, &installer).await?;
    let result = install_from_jar(&installer_path, coords.maven, minecraft, root, java, &work, ctx).await;
    let _ = tokio::fs::remove_dir_all(&work).await;
    result
}

fn read_zip_entry(archive: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Result<Option<Vec<u8>>> {
    let name = name.trim_start_matches('/');
    match archive.by_name(name) {
        Ok(mut entry) => {
            let mut data = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut data)?;
            Ok(Some(data))
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// A library entry from an install profile or version json.
struct LibraryDownload {
    name: String,
    path: String,
    url: String,
    sha1: Option<String>,
    size: Option<u64>,
}

fn library_downloads(libraries: Option<&Value>, default_maven: &str) -> Result<Vec<LibraryDownload>> {
    let mut out = vec![];
    for lib in libraries.and_then(Value::as_array).into_iter().flatten() {
        let name = lib.get("name").and_then(Value::as_str).ok_or_else(|| anyhow!("函式庫缺少名稱"))?.to_string();
        if let Some(artifact) = lib.pointer("/downloads/artifact") {
            let path = artifact.get("path").and_then(Value::as_str).map(String::from).unwrap_or(maven_path(&name)?);
            out.push(LibraryDownload {
                url: artifact.get("url").and_then(Value::as_str).unwrap_or_default().to_string(),
                sha1: artifact.get("sha1").and_then(Value::as_str).map(String::from),
                size: artifact.get("size").and_then(Value::as_u64),
                name,
                path,
            });
        } else {
            let base = lib.get("url").and_then(Value::as_str).filter(|u| !u.is_empty());
            let path = maven_path(&name)?;
            let base = base.unwrap_or(if name.starts_with("net.minecraftforge") || name.starts_with("net.neoforged") {
                default_maven
            } else {
                LIBRARIES_URL
            });
            out.push(LibraryDownload {
                url: crate::version::join_url(base, &path),
                sha1: None,
                size: None,
                name,
                path,
            });
        }
    }
    Ok(out)
}

async fn fetch_libraries(
    libraries: Vec<LibraryDownload>,
    archive_path: &Path,
    root: &Path,
    ctx: &InstallCtx,
) -> Result<()> {
    let total = libraries.len();
    let archive_path = archive_path.to_path_buf();
    crate::util::parallel_each(libraries, ctx.concurrency, Some(&ctx.cancel), |lib, index| {
        let archive_path = archive_path.clone();
        async move {
            let target = root.join("libraries").join(&lib.path);
            // Libraries bundled in the installer live under `maven/`.
            let bundled = {
                let path = lib.path.clone();
                let archive_path = archive_path.clone();
                tokio::task::spawn_blocking(move || -> Result<Option<Vec<u8>>> {
                    let mut archive = zip::ZipArchive::new(std::fs::File::open(&archive_path)?)?;
                    read_zip_entry(&mut archive, &format!("maven/{path}"))
                })
                .await??
            };
            if let Some(data) = bundled {
                if lib.sha1.as_deref().map_or(true, |h| sha1_hex(&data).eq_ignore_ascii_case(h)) {
                    crate::util::write_atomic(&target, &data).await?;
                    return Ok(());
                }
            }
            if lib.url.is_empty() {
                if target.is_file() {
                    return Ok(());
                }
                bail!("安裝器缺少函式庫 {}", lib.name);
            }
            download_verified(
                &lib.url,
                &target,
                lib.sha1.as_deref().filter(|s| !s.is_empty()),
                lib.size.filter(|s| *s > 0),
                Some(&ctx.cancel),
                ctx.log.as_ref(),
            )
            .await
            .with_context(|| format!("無法下載函式庫 {}", lib.name))?;
            if (index + 1) % 10 == 0 || index + 1 == total {
                ctx.log(format!("Mod Loader 安裝器函式庫：{}/{total}", index + 1));
            }
            Ok(())
        }
    })
    .await
}

async fn install_from_jar(
    installer_path: &Path,
    default_maven: &str,
    minecraft: &str,
    root: &Path,
    java: &Path,
    work: &Path,
    ctx: &InstallCtx,
) -> Result<String> {
    let installer_path_owned = installer_path.to_path_buf();
    let (profile, version_json) = tokio::task::spawn_blocking(move || -> Result<(Value, Option<Vec<u8>>)> {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&installer_path_owned)?)?;
        let profile = read_zip_entry(&mut archive, "install_profile.json")?
            .ok_or_else(|| anyhow!("安裝器缺少 install_profile.json"))?;
        let profile: Value = serde_json::from_slice(&profile)?;
        let version_path = profile.get("json").and_then(Value::as_str).unwrap_or("/version.json").to_string();
        let version = read_zip_entry(&mut archive, &version_path)?;
        Ok((profile, version))
    })
    .await??;

    // ------------------------------------------------ legacy installer ----
    if let (Some(install), Some(info)) = (profile.get("install"), profile.get("versionInfo")) {
        let mut info = info.clone();
        let id = info.get("id").and_then(Value::as_str).ok_or_else(|| anyhow!("Forge 版本缺少 id"))?.to_string();
        validate_version_id(&id)?;
        if let Some(obj) = info.as_object_mut() {
            obj.entry("inheritsFrom").or_insert_with(|| Value::String(minecraft.into()));
            obj.entry("jar").or_insert_with(|| Value::String(minecraft.into()));
        }
        let artifact = install.get("path").and_then(Value::as_str).ok_or_else(|| anyhow!("Forge 安裝資料不完整"))?;
        let file = install.get("filePath").and_then(Value::as_str).ok_or_else(|| anyhow!("Forge 安裝資料不完整"))?;
        let target = root.join("libraries").join(maven_path(artifact)?);
        let installer = installer_path.to_path_buf();
        let file = file.to_string();
        let data = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&installer)?)?;
            read_zip_entry(&mut archive, &file)?.ok_or_else(|| anyhow!("安裝器缺少 {file}"))
        })
        .await??;
        crate::util::write_atomic(&target, &data).await?;
        // Libraries bundled with the universal jar are not downloadable.
        if let Some(libs) = info.get_mut("libraries").and_then(Value::as_array_mut) {
            for lib in libs.iter_mut() {
                if lib.get("name").and_then(Value::as_str) == Some(artifact) {
                    if let Some(obj) = lib.as_object_mut() {
                        obj.insert("downloads".into(), serde_json::json!({"artifact": {"path": maven_path(artifact)?, "url": "", "sha1": null, "size": null}}));
                    }
                }
            }
        }
        crate::util::write_atomic(&version_json_path(root, &id), serde_json::to_vec_pretty(&info)?.as_slice()).await?;
        return Ok(id);
    }

    // ------------------------------------------------ modern installer ----
    let version_bytes = version_json.ok_or_else(|| anyhow!("安裝器缺少 version.json"))?;
    let version: Value = serde_json::from_slice(&version_bytes)?;
    let id = version.get("id").and_then(Value::as_str).ok_or_else(|| anyhow!("Forge 版本缺少 id"))?.to_string();
    validate_version_id(&id)?;
    ctx.check()?;

    let mut libraries = library_downloads(profile.get("libraries"), default_maven)?;
    libraries.extend(library_downloads(version.get("libraries"), default_maven)?);
    let mut seen = std::collections::HashSet::new();
    libraries.retain(|l| seen.insert(l.path.clone()));
    ctx.log(format!("下載安裝器函式庫：{} 個", libraries.len()));
    fetch_libraries(libraries, installer_path, root, ctx).await?;
    crate::util::write_atomic(&version_json_path(root, &id), &version_bytes).await?;

    run_processors(&profile, installer_path, minecraft, root, java, work, ctx).await?;
    Ok(id)
}

fn library_file(root: &Path, coords: &str) -> Result<PathBuf> {
    Ok(root.join("libraries").join(maven_path(coords)?))
}

/// Resolves a data/argument token: `[coords]` → library path, `'lit'` →
/// literal, `/path` → file extracted from the installer.
fn resolve_token(
    value: &str,
    root: &Path,
    installer: &mut zip::ZipArchive<std::fs::File>,
    work: &Path,
) -> Result<String> {
    if let Some(coords) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return Ok(library_file(root, coords)?.to_string_lossy().into_owned());
    }
    if let Some(literal) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return Ok(literal.to_string());
    }
    if value.starts_with('/') {
        let data = read_zip_entry(installer, value)?.ok_or_else(|| anyhow!("安裝器缺少 {value}"))?;
        let relative = crate::content::pack::safe_relative_path(value.trim_start_matches('/'))?;
        let target = work.join("data").join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, data)?;
        return Ok(target.to_string_lossy().into_owned());
    }
    Ok(value.to_string())
}

fn substitute(arg: &str, data: &HashMap<String, String>, root: &Path) -> Result<String> {
    if let Some(coords) = arg.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return Ok(library_file(root, coords)?.to_string_lossy().into_owned());
    }
    static TOKEN: Lazy<Regex> = Lazy::new(|| Regex::new(r"\{([A-Z_]+)\}").unwrap());
    let mut missing = None;
    let replaced = TOKEN.replace_all(arg, |caps: &regex::Captures| match data.get(&caps[1]) {
        Some(v) => v.clone(),
        None => {
            missing = Some(caps[1].to_string());
            caps[0].to_string()
        }
    });
    if let Some(key) = missing {
        bail!("安裝處理器缺少參數 {key}");
    }
    Ok(replaced.into_owned())
}

fn jar_main_class(path: &Path) -> Result<String> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let manifest = read_zip_entry(&mut archive, "META-INF/MANIFEST.MF")?
        .ok_or_else(|| anyhow!("{} 缺少 MANIFEST", path.display()))?;
    let text = String::from_utf8_lossy(&manifest);
    text.lines()
        .find_map(|l| l.strip_prefix("Main-Class:").map(|v| v.trim().to_string()))
        .ok_or_else(|| anyhow!("{} 缺少 Main-Class", path.display()))
}

async fn run_processors(
    profile: &Value,
    installer_path: &Path,
    minecraft: &str,
    root: &Path,
    java: &Path,
    work: &Path,
    ctx: &InstallCtx,
) -> Result<()> {
    let processors: Vec<Value> = profile
        .get("processors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| {
            p.get("sides")
                .and_then(Value::as_array)
                .map_or(true, |s| s.iter().any(|v| v == "client"))
        })
        .collect();
    if processors.is_empty() {
        return Ok(());
    }

    let mut data = HashMap::new();
    {
        let mut installer = zip::ZipArchive::new(std::fs::File::open(installer_path)?)?;
        if let Some(entries) = profile.get("data").and_then(Value::as_object) {
            for (key, value) in entries {
                if let Some(client) = value.get("client").and_then(Value::as_str) {
                    data.insert(key.clone(), resolve_token(client, root, &mut installer, work)?);
                }
            }
        }
    }
    let client_jar = root.join("versions").join(minecraft).join(format!("{minecraft}.jar"));
    data.insert("SIDE".into(), "client".into());
    data.insert("MINECRAFT_JAR".into(), client_jar.to_string_lossy().into_owned());
    data.insert("MINECRAFT_VERSION".into(), minecraft.to_string());
    data.insert("ROOT".into(), root.to_string_lossy().into_owned());
    data.insert("INSTALLER".into(), installer_path.to_string_lossy().into_owned());
    data.insert("LIBRARY_DIR".into(), root.join("libraries").to_string_lossy().into_owned());

    let separator = if cfg!(windows) { ";" } else { ":" };
    for (index, processor) in processors.iter().enumerate() {
        ctx.check()?;
        let jar_coords = processor.get("jar").and_then(Value::as_str).ok_or_else(|| anyhow!("處理器缺少 jar"))?;
        let jar = library_file(root, jar_coords)?;

        let outputs: Vec<(String, String)> = match processor.get("outputs").and_then(Value::as_object) {
            Some(map) => map
                .iter()
                .map(|(k, v)| {
                    Ok((
                        substitute(k, &data, root)?,
                        substitute(v.as_str().unwrap_or_default(), &data, root)?.trim_matches('\'').to_string(),
                    ))
                })
                .collect::<Result<_>>()?,
            None => vec![],
        };
        if !outputs.is_empty()
            && outputs.iter().all(|(path, sha)| {
                std::fs::read(path).map(|d| sha1_hex(&d).eq_ignore_ascii_case(sha)).unwrap_or(false)
            })
        {
            ctx.log(format!("處理器 {}/{} 已完成，略過", index + 1, processors.len()));
            continue;
        }

        let mut classpath = vec![jar.to_string_lossy().into_owned()];
        for cp in processor.get("classpath").and_then(Value::as_array).into_iter().flatten() {
            classpath.push(library_file(root, cp.as_str().unwrap_or_default())?.to_string_lossy().into_owned());
        }
        let main_class = {
            let jar = jar.clone();
            tokio::task::spawn_blocking(move || jar_main_class(&jar)).await??
        };
        let args: Vec<String> = processor
            .get("args")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|a| substitute(a.as_str().unwrap_or_default(), &data, root))
            .collect::<Result<_>>()?;

        ctx.log(format!("執行安裝處理器 {}/{}：{jar_coords}", index + 1, processors.len()));
        let mut command = tokio::process::Command::new(java);
        command
            .arg("-cp")
            .arg(classpath.join(separator))
            .arg(&main_class)
            .args(&args)
            .current_dir(work)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        hide_window(&mut command);
        let output = tokio::select! {
            _ = ctx.cancel.cancelled() => return Err(crate::util::Canceled("使用者已取消下載".into()).into()),
            output = command.output() => output?,
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let tail: String = format!("{stdout}\n{stderr}").lines().rev().take(15).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            bail!("安裝處理器 {jar_coords} 執行失敗（{}）：\n{tail}", output.status);
        }
        for (path, sha) in &outputs {
            let actual = std::fs::read(path).map(|d| sha1_hex(&d)).unwrap_or_default();
            if !sha.is_empty() && !actual.eq_ignore_ascii_case(sha) {
                bail!("安裝處理器輸出驗證失敗：{path}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neoforge_prefixes() {
        assert_eq!(neoforge_prefix("1.21"), "21.0.");
        assert_eq!(neoforge_prefix("1.21.1"), "21.1.");
        assert_eq!(neoforge_prefix("1.20.4"), "20.4.");
        assert_eq!(neoforge_prefix("26.1"), "26.1.");
    }

    #[test]
    fn compares_numerically() {
        let mut v = vec!["21.1.9", "21.1.10", "21.1.100-beta", "21.0.200"];
        v.sort_by(|a, b| compare_versions(a, b));
        assert_eq!(v, vec!["21.0.200", "21.1.9", "21.1.10", "21.1.100-beta"]);
    }

    #[test]
    fn parses_maven_metadata() {
        let xml = "<versions><version>1.20.1-47.2.0</version><version>1.20.1-47.3.0</version></versions>";
        assert_eq!(parse_maven_versions(xml), vec!["1.20.1-47.2.0", "1.20.1-47.3.0"]);
    }

    #[test]
    fn substitutes_tokens() {
        let mut data = HashMap::new();
        data.insert("SIDE".to_string(), "client".to_string());
        let root = Path::new("/mc");
        assert_eq!(substitute("--side={SIDE}", &data, root).unwrap(), "--side=client");
        assert!(substitute("[net.minecraft:client:1.20.1:slim]", &data, root)
            .unwrap()
            .replace('\\', "/")
            .ends_with("libraries/net/minecraft/client/1.20.1/client-1.20.1-slim.jar"));
        assert!(substitute("{MISSING}", &data, root).is_err());
    }
}
