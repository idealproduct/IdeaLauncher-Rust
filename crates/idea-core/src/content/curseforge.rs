//! CurseForge API client and validated content downloads.

use super::types::*;
use crate::launcher::Loader;
use crate::util::ExpectedHash;
use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const API: &str = "https://api.curseforge.com/v1/";
const CONTENT_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub const MAX_CONTENT_SIZE: u64 = 512 * 1024 * 1024;

/// Decrypts the bundled publisher key (AES-256-GCM, as in `PublisherKey.ts`).
/// Environment variables override it.
pub fn publisher_key() -> String {
    for name in ["IDEALAUNCHER_CURSEFORGE_API_KEY", "CURSEFORGE_API_KEY"] {
        if let Ok(value) = std::env::var(name) {
            if !value.trim().is_empty() {
                return value.trim().to_string();
            }
        }
    }
    decrypt_bundled_key().unwrap_or_default()
}

fn decrypt_bundled_key() -> Result<String> {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    use base64::Engine;
    #[derive(Deserialize)]
    struct Payload_ {
        key: String,
        iv: String,
        tag: String,
        data: String,
    }
    let payload: Payload_ = serde_json::from_str(include_str!("publisher-key.json"))?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let key = b64.decode(payload.key)?;
    let iv = b64.decode(payload.iv)?;
    let mut data = b64.decode(payload.data)?;
    data.extend(b64.decode(payload.tag)?);
    if iv.len() != 12 {
        bail!("unsupported iv length");
    }
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("bad key"))?;
    let plain = cipher
        .decrypt(aes_gcm::Nonce::from_slice(&iv), Payload { msg: &data, aad: &[] })
        .map_err(|_| anyhow!("無法解密 CurseForge 金鑰"))?;
    Ok(String::from_utf8(plain)?)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pagination {
    total_count: u64,
}

#[derive(Debug, Deserialize)]
struct Envelope<T> {
    data: T,
    pagination: Option<Pagination>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProject {
    id: u64,
    game_id: u64,
    class_id: Option<u32>,
    name: String,
    #[serde(default)]
    slug: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    authors: Vec<RawAuthor>,
    logo: Option<RawLogo>,
    links: RawLinks,
    #[serde(default)]
    download_count: f64,
    allow_mod_distribution: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct RawAuthor {
    name: String,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLogo {
    thumbnail_url: String,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLinks {
    #[serde(default)]
    website_url: String,
}

#[derive(Clone)]
pub struct CurseForgeClient {
    key: String,
}

impl CurseForgeClient {
    pub fn new(key: String) -> Self {
        Self { key }
    }

    pub fn configured(&self) -> bool {
        !self.key.is_empty()
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<Envelope<T>> {
        if self.key.is_empty() {
            bail!("CurseForge 連線尚未設定（缺少主程序 API Key）");
        }
        let mut url = url::Url::parse(&format!("{API}{path}"))?;
        for (name, value) in query {
            if !value.is_empty() {
                url.query_pairs_mut().append_pair(name, value);
            }
        }
        let response = crate::http::no_redirect_client()
            .get(url)
            .header("x-api-key", &self.key)
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|_| anyhow!("無法連線至 CurseForge，請檢查網路後重試"))?;
        let status = response.status().as_u16();
        if !response.status().is_success() {
            match status {
                401 | 403 => bail!("CurseForge API Key 無效或未獲存取權限"),
                429 => bail!("CurseForge 請求過於頻繁，請稍後重試"),
                _ => bail!("CurseForge 請求失敗（HTTP {status}）"),
            }
        }
        Ok(response.json().await?)
    }

    fn summary(project: RawProject) -> Result<ContentProject> {
        let kind = project.class_id.and_then(ContentKind::from_class_id);
        let Some(kind) = kind.filter(|_| project.game_id == 432) else {
            bail!("此專案不是支援的 Minecraft 內容");
        };
        Ok(ContentProject {
            id: project.id,
            name: project.name,
            slug: project.slug,
            zh_name: None,
            summary: project.summary,
            kind,
            authors: project.authors.into_iter().map(|a| a.name).collect(),
            icon: project.logo.map(|l| l.thumbnail_url),
            website_url: project.links.website_url,
            downloads: project.download_count.max(0.0) as u64,
            available: project.allow_mod_distribution != Some(false),
        })
    }

    pub async fn search(&self, input: &ContentSearch) -> Result<ContentPage<ContentProject>> {
        self.search_page(input, None, 20).await
    }

    /// The project a Chinese name table entry points at: by slug, or else by
    /// an exact (normalized) English name among the top search results.
    /// Honours the kind, version and loader filters of `base`.
    pub async fn find_named(&self, base: &ContentSearch, slug: &str, en: &str) -> Result<Option<ContentProject>> {
        let mut input = ContentSearch { query: String::new(), index: Some(0), ..base.clone() };
        if !slug.is_empty() {
            if let Some(found) = self.search_page(&input, Some(slug), 1).await?.data.into_iter().next() {
                return Ok(Some(found));
            }
        }
        input.query = en.to_string();
        let wanted = crate::l10n::names::normalize(en);
        Ok(self
            .search_page(&input, None, 5)
            .await?
            .data
            .into_iter()
            .find(|p| crate::l10n::names::normalize(&p.name) == wanted))
    }

    async fn search_page(&self, input: &ContentSearch, slug: Option<&str>, page_size: u32) -> Result<ContentPage<ContentProject>> {
        if input.query.chars().count() > 200 {
            bail!("搜尋條件不正確");
        }
        let index = input.index.unwrap_or(0);
        if index > 9980 {
            bail!("搜尋頁碼不正確");
        }
        let loader = match (&input.game_version, input.kind, input.loader) {
            (Some(v), ContentKind::Mod, Some(l)) if !v.is_empty() => l.curseforge_id().to_string(),
            _ => String::new(),
        };
        let result: Envelope<Vec<RawProject>> = self
            .get(
                "mods/search",
                &[
                    ("gameId", "432".into()),
                    ("classId", input.kind.class_id().to_string()),
                    ("searchFilter", input.query.trim().to_string()),
                    ("gameVersion", input.game_version.clone().unwrap_or_default()),
                    ("modLoaderType", loader),
                    ("sortField", "2".into()),
                    ("sortOrder", "desc".into()),
                    ("index", index.to_string()),
                    ("pageSize", page_size.to_string()),
                    ("slug", slug.unwrap_or_default().to_string()),
                ],
            )
            .await?;
        let total = result.pagination.map(|p| p.total_count).unwrap_or(result.data.len() as u64);
        Ok(ContentPage {
            data: result.data.into_iter().map(Self::summary).collect::<Result<_>>()?,
            index,
            total_count: total,
            page_size,
        })
    }

    pub async fn project(&self, id: u64) -> Result<ContentProject> {
        let result: Envelope<RawProject> = self.get(&format!("mods/{}", positive_id(id)?), &[]).await?;
        Self::summary(result.data)
    }

    pub async fn files(
        &self,
        project_id: u64,
        index: u32,
        game_version: Option<&str>,
        loader: Option<Loader>,
    ) -> Result<ContentPage<ContentFile>> {
        positive_id(project_id)?;
        if index > 9950 {
            bail!("版本頁碼不正確");
        }
        let result: Envelope<Vec<ContentFile>> = self
            .get(
                &format!("mods/{project_id}/files"),
                &[
                    ("index", index.to_string()),
                    ("pageSize", "50".into()),
                    ("gameVersion", game_version.unwrap_or_default().to_string()),
                    ("modLoaderType", loader.map(|l| l.curseforge_id().to_string()).unwrap_or_default()),
                ],
            )
            .await?;
        let total = result.pagination.map(|p| p.total_count).unwrap_or(result.data.len() as u64);
        Ok(ContentPage {
            data: result.data.into_iter().filter(|f| f.is_available).collect(),
            index,
            total_count: total,
            page_size: 50,
        })
    }

    pub async fn file(&self, project_id: u64, file_id: u64) -> Result<ContentFile> {
        let result: Envelope<ContentFile> = self
            .get(&format!("mods/{}/files/{}", positive_id(project_id)?, positive_id(file_id)?), &[])
            .await?;
        if result.data.mod_id != project_id || !result.data.is_available {
            bail!("此檔案已無法下載");
        }
        Ok(result.data)
    }

    pub async fn download_url(&self, project: &ContentProject, file: &ContentFile) -> Result<String> {
        if !project.available {
            bail!("「{}」作者未允許第三方下載，請至 CurseForge 專案頁下載後匯入", project.name);
        }
        let url = match file.download_url.clone().filter(|u| !u.is_empty()) {
            Some(url) => url,
            None => {
                let r: Envelope<Option<String>> =
                    self.get(&format!("mods/{}/files/{}/download-url", project.id, file.id), &[]).await?;
                r.data.unwrap_or_default()
            }
        };
        if url.is_empty() {
            bail!("「{}」目前沒有可用的下載連結", project.name);
        }
        Ok(url)
    }
}

const ALLOWED_HOSTS: [&str; 6] = [
    "cdn.modrinth.com",
    "github.com",
    "gitlab.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

pub fn validate_download_url(value: &str) -> Result<url::Url> {
    let url = url::Url::parse(value).map_err(|_| anyhow!("模組包包含不支援的下載來源"))?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().map_or(false, |p| p != 443)
        || !(ALLOWED_HOSTS.contains(&host) || host.ends_with(".forgecdn.net"))
    {
        bail!("模組包包含不支援的下載來源");
    }
    Ok(url)
}

/// Downloads from an allow-listed host (following up to 5 validated
/// redirects), enforcing a size cap and verifying all hashes.
pub async fn download_content(
    url: &str,
    hashes: &[ExpectedHash],
    max_size: u64,
    mut progress: impl FnMut(u64, Option<u64>) + Send,
    cancel: Option<&CancellationToken>,
) -> Result<Vec<u8>> {
    let mut current = validate_download_url(url)?;
    for _ in 0..=5 {
        let target = current.clone();
        let response = crate::http::guarded(cancel, Duration::from_secs(60), async move {
            Ok(crate::http::no_redirect_client().get(target).send().await?)
        })
        .await?;
        if [301, 302, 303, 307, 308].contains(&response.status().as_u16()) {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            current = validate_download_url(current.join(&location)?.as_str())?;
            continue;
        }
        if !response.status().is_success() {
            bail!("下載失敗（HTTP {}）", response.status().as_u16());
        }
        let data = crate::http::guarded(
            cancel,
            CONTENT_DOWNLOAD_TIMEOUT,
            crate::http::read_body(response, max_size, |r, t| progress(r, t)),
        )
        .await?;
        if data.is_empty() {
            bail!("下載檔案為空");
        }
        if hashes.iter().any(|h| !h.matches(&data)) {
            bail!("下載檔案雜湊驗證失敗，請重試");
        }
        return Ok(data);
    }
    bail!("下載重新導向過多")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_hosts() {
        assert!(validate_download_url("https://edge.forgecdn.net/files/1/2/a.jar").is_ok());
        assert!(validate_download_url("https://cdn.modrinth.com/data/a.jar").is_ok());
        assert!(validate_download_url("http://cdn.modrinth.com/a.jar").is_err());
        assert!(validate_download_url("https://user:pw@cdn.modrinth.com/a.jar").is_err());
        assert!(validate_download_url("https://cdn.modrinth.com:8443/a.jar").is_err());
        assert!(validate_download_url("https://forgecdn.net.evil.com/a.jar").is_err());
    }

    #[test]
    fn decrypts_bundled_key() {
        let key = decrypt_bundled_key().unwrap();
        assert!(!key.is_empty());
    }

    #[test]
    fn maps_projects() {
        let raw: RawProject = serde_json::from_value(serde_json::json!({
            "id": 1, "gameId": 432, "classId": 6, "name": "JEI", "summary": "s",
            "authors": [{"name": "mezz"}], "logo": {"thumbnailUrl": "https://media.forgecdn.net/x.png"},
            "links": {"websiteUrl": "https://www.curseforge.com/minecraft/mc-mods/jei"},
            "downloadCount": 12.0, "allowModDistribution": false
        }))
        .unwrap();
        let p = CurseForgeClient::summary(raw).unwrap();
        assert_eq!(p.kind, ContentKind::Mod);
        assert!(!p.available);
        assert_eq!(p.authors, vec!["mezz"]);
    }
}
