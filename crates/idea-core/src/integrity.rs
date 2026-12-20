//! Checks and repairs the game files an instance needs: the client jar,
//! every library (natives included), the asset index and asset objects.

use crate::http::download_verified;
use crate::installer::InstallCtx;
use crate::util::{check_cancel, sha1_hex};
use crate::version::{read_version_json, ResolvedVersion, RESOURCES_URL};
use anyhow::{bail, Result};
use futures::stream::{self, StreamExt};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// One file the game needs, with where to get it again.
#[derive(Debug, Clone, PartialEq)]
pub struct GameFile {
    pub label: String,
    pub path: PathBuf,
    /// `None` for files an installer generated (Forge processors).
    pub url: Option<String>,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// Existence and size only. Fast enough to run before every launch.
    Quick,
    /// Also hashes every file that has a known sha1.
    Full,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub checked: usize,
    pub repaired: usize,
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

#[derive(serde::Deserialize)]
struct IndexObject {
    hash: String,
    size: u64,
}

#[derive(serde::Deserialize)]
struct Index {
    objects: HashMap<String, IndexObject>,
}

/// The client jar and libraries of a resolved version.
pub async fn version_files(version: &ResolvedVersion) -> Result<Vec<GameFile>> {
    let root = &version.minecraft_directory;
    let mut files = vec![];
    let client = read_version_json(root, &version.client_jar).await.ok();
    let client = client.as_ref().and_then(|json| json.pointer("/downloads/client"));
    files.push(GameFile {
        label: format!("Minecraft {} 主程式", version.client_jar),
        path: version.client_jar_path(),
        url: non_empty(client.and_then(|c| c.get("url")).and_then(|v| v.as_str())),
        sha1: non_empty(client.and_then(|c| c.get("sha1")).and_then(|v| v.as_str())),
        size: client.and_then(|c| c.get("size")).and_then(|v| v.as_u64()).filter(|s| *s > 0),
    });
    for library in &version.libraries {
        let url = non_empty(Some(&library.download.url));
        files.push(GameFile {
            label: format!("函式庫 {}", library.name),
            path: version.library_path(library),
            // Installer-generated files have no URL; only their existence is checked.
            sha1: url.as_ref().and_then(|_| non_empty(library.download.sha1.as_deref())),
            size: url.as_ref().and(library.download.size).filter(|s| *s > 0),
            url,
        });
    }
    Ok(files)
}

/// Makes sure the asset index is present and valid (downloading it when it
/// is not), then lists every asset object it names.
pub async fn asset_files(version: &ResolvedVersion, ctx: &InstallCtx) -> Result<Vec<GameFile>> {
    let Some(info) = &version.asset_index else { return Ok(vec![]) };
    let root = &version.minecraft_directory;
    let index_path = root.join("assets").join("indexes").join(format!("{}.json", info.id));
    download_verified(&info.url, &index_path, Some(&info.sha1), None, Some(&ctx.cancel), &|_| {}).await?;
    let index: Index = serde_json::from_slice(&tokio::fs::read(&index_path).await?)?;
    let mut seen = std::collections::HashSet::new();
    let mut files = vec![];
    for (name, object) in index.objects {
        if object.hash.len() < 2 || !object.hash.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("資源雜湊格式不正確");
        }
        if !seen.insert(object.hash.clone()) {
            continue;
        }
        let head = &object.hash[..2];
        files.push(GameFile {
            label: format!("資源 {name}"),
            path: root.join("assets").join("objects").join(head).join(&object.hash),
            url: Some(format!("{RESOURCES_URL}/{head}/{}", object.hash)),
            sha1: Some(object.hash.clone()),
            size: Some(object.size),
        });
    }
    Ok(files)
}

async fn is_intact(file: &GameFile, depth: Depth) -> bool {
    let Ok(meta) = tokio::fs::metadata(&file.path).await else { return false };
    if !meta.is_file() || file.size.is_some_and(|s| meta.len() != s) {
        return false;
    }
    match (&file.sha1, depth) {
        (Some(expected), Depth::Full) => {
            let path = file.path.clone();
            let expected = expected.clone();
            tokio::task::spawn_blocking(move || {
                std::fs::read(&path).map(|data| sha1_hex(&data).eq_ignore_ascii_case(&expected)).unwrap_or(false)
            })
            .await
            .unwrap_or(false)
        }
        _ => true,
    }
}

/// Returns the files that are missing or damaged.
pub async fn find_broken(
    files: Vec<GameFile>,
    depth: Depth,
    concurrency: usize,
    cancel: &CancellationToken,
) -> Result<Vec<GameFile>> {
    let broken: Vec<Option<GameFile>> = stream::iter(files)
        .map(|file| async move { (!is_intact(&file, depth).await).then_some(file) })
        .buffer_unordered(concurrency.max(1) * 4)
        .collect()
        .await;
    check_cancel(cancel)?;
    Ok(broken.into_iter().flatten().collect())
}

/// Downloads every broken file again.
pub async fn repair(broken: &[GameFile], ctx: &InstallCtx) -> Result<()> {
    if let Some(file) = broken.iter().find(|f| f.url.is_none()) {
        bail!(
            "缺少 {}（{}），這個檔案無法自動下載，請重新安裝此實例的 Mod Loader",
            file.label,
            file.path.display()
        );
    }
    crate::util::parallel_each(broken.to_vec(), ctx.concurrency, Some(&ctx.cancel), |file, _| async move {
        // Remove the damaged copy first so the download cannot skip it.
        let _ = tokio::fs::remove_file(&file.path).await;
        download_verified(
            file.url.as_deref().unwrap_or_default(),
            &file.path,
            file.sha1.as_deref(),
            file.size,
            Some(&ctx.cancel),
            ctx.log.as_ref(),
        )
        .await
        .map_err(|e| e.context(format!("無法修復 {}", file.label)))
    })
    .await
}

/// Checks every file of `version` and downloads what is missing or damaged.
pub async fn verify_and_repair(version: &ResolvedVersion, depth: Depth, ctx: &InstallCtx) -> Result<VerifyReport> {
    let mut files = version_files(version).await?;
    files.extend(asset_files(version, ctx).await?);
    let checked = files.len();
    let broken = find_broken(files, depth, ctx.concurrency, &ctx.cancel).await?;
    if !broken.is_empty() {
        ctx.log(format!("發現 {} 個缺少或損毀的遊戲檔案，開始修復", broken.len()));
        for file in broken.iter().take(20) {
            ctx.log(format!("需要修復：{}", file.label));
        }
        repair(&broken, ctx).await?;
        ctx.log(format!("已修復 {} 個遊戲檔案", broken.len()));
    }
    Ok(VerifyReport { checked, repaired: broken.len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn file(dir: &Path, name: &str, content: Option<&[u8]>, expected: &[u8]) -> GameFile {
        let path = dir.join(name);
        if let Some(content) = content {
            std::fs::write(&path, content).unwrap();
        }
        GameFile {
            label: name.into(),
            path,
            url: Some(format!("https://example.invalid/{name}")),
            sha1: Some(sha1_hex(expected)),
            size: Some(expected.len() as u64),
        }
    }

    #[tokio::test]
    async fn finds_missing_and_damaged_files() {
        let dir = tempfile::tempdir().unwrap();
        let good = file(dir.path(), "good", Some(b"abc"), b"abc");
        let missing = file(dir.path(), "missing", None, b"abc");
        let wrong_size = file(dir.path(), "size", Some(b"abcd"), b"abc");
        let wrong_hash = file(dir.path(), "hash", Some(b"xyz"), b"abc");
        let files = vec![good, missing.clone(), wrong_size.clone(), wrong_hash.clone()];
        let token = CancellationToken::new();

        let mut quick = find_broken(files.clone(), Depth::Quick, 2, &token).await.unwrap();
        quick.sort_by(|a, b| a.label.cmp(&b.label));
        assert_eq!(quick, vec![missing.clone(), wrong_size.clone()]);

        let mut full = find_broken(files, Depth::Full, 2, &token).await.unwrap();
        full.sort_by(|a, b| a.label.cmp(&b.label));
        assert_eq!(full, vec![wrong_hash, missing, wrong_size]);
    }

    #[tokio::test]
    async fn refuses_to_repair_generated_files() {
        let ctx = InstallCtx::new(CancellationToken::new(), 2, std::sync::Arc::new(|_| {}));
        let generated = GameFile { label: "forge client".into(), path: "/nope".into(), url: None, sha1: None, size: None };
        let error = repair(&[generated], &ctx).await.unwrap_err().to_string();
        assert!(error.contains("Mod Loader"));
    }
}
