//! Fabric installation via the official meta service.

use super::InstallCtx;
use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use std::path::Path;

pub const FABRIC_META: &str = "https://meta.fabricmc.net/v2";

#[derive(Debug, Deserialize)]
struct LoaderEntry {
    loader: LoaderInfo,
}
#[derive(Debug, Deserialize)]
struct LoaderInfo {
    version: String,
    #[serde(default)]
    stable: bool,
}

pub async fn latest_loader(minecraft: &str, ctx: &InstallCtx) -> Result<String> {
    let list: Vec<LoaderEntry> = crate::http::get_json(
        &format!("{FABRIC_META}/versions/loader/{}", urlencoding::encode(minecraft)),
        Some(&ctx.cancel),
    )
    .await
    .context("無法取得 Fabric 版本清單")?;
    list.iter()
        .find(|e| e.loader.stable)
        .or_else(|| list.first())
        .map(|e| e.loader.version.clone())
        .ok_or_else(|| anyhow!("Fabric does not support Minecraft {minecraft}"))
}

/// Writes Fabric's launcher profile as `versions/<id>/<id>.json`; returns the id.
pub async fn install_fabric(
    minecraft: &str,
    root: &Path,
    loader_version: Option<&str>,
    ctx: &InstallCtx,
) -> Result<String> {
    let loader = match loader_version {
        Some(v) => v.to_string(),
        None => latest_loader(minecraft, ctx).await?,
    };
    let url = format!(
        "{FABRIC_META}/versions/loader/{}/{}/profile/json",
        urlencoding::encode(minecraft),
        urlencoding::encode(&loader)
    );
    let text = crate::http::get_text(&url, Some(&ctx.cancel))
        .await
        .with_context(|| format!("Fabric does not support Minecraft {minecraft}"))?;
    let profile: serde_json::Value = serde_json::from_str(&text)?;
    let id = profile
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Fabric profile 缺少 id"))?
        .to_string();
    crate::version::validate_version_id(&id)?;
    let path = crate::version::version_json_path(root, &id);
    crate::util::write_atomic(&path, text.as_bytes()).await?;
    ctx.log(format!("Fabric {loader} 設定檔已寫入"));
    Ok(id)
}
