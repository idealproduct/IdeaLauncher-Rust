//! Minecraft installation: vanilla files, libraries, assets and mod loaders.

pub mod fabric;
pub mod forge;

use crate::http::download_verified;
use crate::util::{check_cancel, parallel_each};
use crate::version::{MinecraftVersion, ResolvedVersion, RESOURCES_URL};
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub type LogFn = Arc<dyn Fn(String) + Send + Sync>;

/// Per-install context: cancellation, worker count and a log sink.
#[derive(Clone)]
pub struct InstallCtx {
    pub cancel: CancellationToken,
    pub concurrency: usize,
    pub log: LogFn,
}

impl InstallCtx {
    pub fn new(cancel: CancellationToken, concurrency: usize, log: LogFn) -> Self {
        Self { cancel, concurrency: concurrency.max(1), log }
    }
    pub fn log(&self, message: impl Into<String>) {
        (self.log)(message.into())
    }
    pub fn check(&self) -> Result<()> {
        check_cancel(&self.cancel)
    }
}

/// Downloads `versions/<id>/<id>.json` and the client jar. Returns the raw JSON.
pub async fn install_vanilla(
    version: &MinecraftVersion,
    root: &Path,
    ctx: &InstallCtx,
) -> Result<serde_json::Value> {
    let dir = root.join("versions").join(&version.id);
    let json_path = dir.join(format!("{}.json", version.id));
    let mut last_error = None;
    let mut json = None;
    for attempt in 0..3 {
        ctx.check()?;
        ctx.log(format!("開始下載版本 metadata（第 {}/3 次）：{}", attempt + 1, json_path.display()));
        let result: Result<(String, serde_json::Value)> = async {
            let text = crate::http::get_text(&version.url, Some(&ctx.cancel)).await?;
            let value: serde_json::Value = serde_json::from_str(&text)?;
            if value.pointer("/downloads/client").is_none() {
                bail!("Version metadata does not contain a client download");
            }
            Ok((text, value))
        }
        .await;
        match result {
            Ok((text, value)) => {
                crate::util::write_atomic(&json_path, text.as_bytes()).await?;
                ctx.log(format!("版本 metadata 下載完成：{}", json_path.display()));
                json = Some(value);
                break;
            }
            Err(error) => {
                if crate::util::is_canceled(&error) {
                    return Err(error);
                }
                ctx.log(format!("版本 metadata 下載失敗：{}，原因：{error}", json_path.display()));
                last_error = Some(error);
            }
        }
    }
    let json = json.ok_or_else(|| last_error.unwrap_or_else(|| anyhow!("Unable to download {}", version.url)))?;
    let client = json
        .pointer("/downloads/client")
        .ok_or_else(|| anyhow!("Minecraft {} does not provide a client download", version.id))?;
    let url = client.get("url").and_then(|v| v.as_str()).ok_or_else(|| anyhow!("client url missing"))?;
    download_verified(
        url,
        &dir.join(format!("{}.jar", version.id)),
        client.get("sha1").and_then(|v| v.as_str()),
        client.get("size").and_then(|v| v.as_u64()),
        Some(&ctx.cancel),
        ctx.log.as_ref(),
    )
    .await?;
    Ok(json)
}

/// Downloads every library (classpath and natives) of a resolved version.
pub async fn install_libraries(
    version: &ResolvedVersion,
    ctx: &InstallCtx,
    progress: impl Fn(usize, usize, &str) + Send + Sync,
) -> Result<()> {
    let total = version.libraries.len();
    let completed = AtomicUsize::new(0);
    let libraries: Vec<_> = version.libraries.iter().collect();
    parallel_each(libraries, ctx.concurrency, Some(&ctx.cancel), |library, _| {
        let completed = &completed;
        let progress = &progress;
        async move {
            let target = version.library_path(library);
            if library.download.url.is_empty() {
                // Provided by an installer (e.g. Forge); must already exist.
                if !target.is_file() {
                    bail!("缺少函式庫：{}", library.name);
                }
            } else {
                download_verified(
                    &library.download.url,
                    &target,
                    library.download.sha1.as_deref().filter(|s| !s.is_empty()),
                    library.download.size.filter(|s| *s > 0),
                    Some(&ctx.cancel),
                    ctx.log.as_ref(),
                )
                .await
                .with_context(|| format!("無法下載函式庫 {}", library.name))?;
            }
            let done = completed.fetch_add(1, Ordering::SeqCst) + 1;
            progress(done, total, &library.name);
            Ok(())
        }
    })
    .await
}

#[derive(Debug, Deserialize)]
struct AssetObject {
    hash: String,
    size: u64,
}

#[derive(Debug, Deserialize)]
pub struct AssetIndex {
    objects: HashMap<String, AssetObject>,
    #[serde(default)]
    pub r#virtual: bool,
    #[serde(default)]
    pub map_to_resources: bool,
}

/// Downloads the asset index and all asset objects.
pub async fn install_assets(
    version: &ResolvedVersion,
    root: &Path,
    ctx: &InstallCtx,
    progress: impl Fn(usize, usize) + Send + Sync,
) -> Result<()> {
    let info = version
        .asset_index
        .as_ref()
        .ok_or_else(|| anyhow!("Minecraft {} does not provide an asset index", version.id))?;
    let index_path = root.join("assets").join("indexes").join(format!("{}.json", info.id));
    download_verified(&info.url, &index_path, Some(&info.sha1), None, Some(&ctx.cancel), ctx.log.as_ref()).await?;
    let index: AssetIndex = serde_json::from_slice(&tokio::fs::read(&index_path).await?)?;
    let mut unique = HashMap::new();
    for object in index.objects.values() {
        unique.entry(object.hash.clone()).or_insert(object.size);
    }
    let assets: Vec<(String, u64)> = unique.into_iter().collect();
    let total = assets.len();
    let completed = AtomicUsize::new(0);
    parallel_each(assets, ctx.concurrency, Some(&ctx.cancel), |(hash, size), _| {
        let completed = &completed;
        let progress = &progress;
        async move {
            if hash.len() < 2 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("資源雜湊格式不正確");
            }
            let head = &hash[..2];
            download_verified(
                &format!("{RESOURCES_URL}/{head}/{hash}"),
                &root.join("assets").join("objects").join(head).join(&hash),
                Some(&hash),
                Some(size),
                Some(&ctx.cancel),
                ctx.log.as_ref(),
            )
            .await?;
            let done = completed.fetch_add(1, Ordering::SeqCst) + 1;
            if done % 20 == 0 || done == total {
                progress(done, total);
            }
            Ok(())
        }
    })
    .await
}

/// Copies objects into `assets/virtual/<id>` and/or `<game>/resources` for
/// pre-1.7 asset indexes that require it. Called at launch time.
pub fn prepare_legacy_assets(root: &Path, game_dir: &Path, index_id: &str) -> Result<Option<std::path::PathBuf>> {
    let index_path = root.join("assets").join("indexes").join(format!("{index_id}.json"));
    let Ok(bytes) = std::fs::read(&index_path) else { return Ok(None) };
    let index: AssetIndex = serde_json::from_slice(&bytes)?;
    if !index.r#virtual && !index.map_to_resources {
        return Ok(None);
    }
    let target_root = if index.map_to_resources {
        game_dir.join("resources")
    } else {
        root.join("assets").join("virtual").join(index_id)
    };
    for (name, object) in &index.objects {
        let relative = crate::content::pack::safe_relative_path(name).ok();
        let Some(relative) = relative else { continue };
        let target = target_root.join(relative);
        if target.is_file() {
            continue;
        }
        let source = root.join("assets").join("objects").join(&object.hash[..2]).join(&object.hash);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&source, &target)?;
    }
    Ok(Some(target_root))
}
