//! CurseForge API client and validated content downloads.

use super::installer::InstallFile;
use super::types::*;
use crate::launcher::Loader;
use crate::logs::Logs;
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
    logs: Option<Logs>,
}

struct RetryPolicy {
    /// Limit for one attempt, including reading the body.
    timeout: Duration,
    /// Waits before the second and later attempts.
    delays: &'static [Duration],
    /// Longest `Retry-After` worth waiting for while the user watches.
    max_retry_after: Duration,
}

const RETRY: RetryPolicy = RetryPolicy {
    timeout: Duration::from_secs(15),
    delays: &[Duration::from_secs(1), Duration::from_secs(2)],
    max_retry_after: Duration::from_secs(10),
};

fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        text.push_str(&format!(": {inner}"));
        source = inner.source();
    }
    text
}

/// Sends an API request and returns the body. Timeouts, broken connections,
/// 429 and 5xx are retried; other refusals (such as 401/403) are final.
/// `log` receives the actual cause of every failed attempt, without the query.
/// With a `body` the request is a POST (only used for lookups).
async fn fetch_with_retry(
    url: url::Url,
    body: Option<&serde_json::Value>,
    key: &str,
    policy: &RetryPolicy,
    log: impl Fn(String),
) -> Result<Vec<u8>> {
    let path = url.path().to_string();
    let attempts = policy.delays.len() + 1;
    let mut attempt = 0;
    loop {
        let started = std::time::Instant::now();
        let result = async {
            let client = crate::http::no_redirect_client();
            let request = match body {
                Some(body) => client.post(url.clone()).json(body),
                None => client.get(url.clone()),
            };
            let response = request
                .header("x-api-key", key)
                .header("Accept", "application/json")
                .timeout(policy.timeout)
                .send()
                .await?;
            let status = response.status();
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            let body = if status.is_success() { response.bytes().await?.to_vec() } else { vec![] };
            Ok::<_, reqwest::Error>((status, retry_after, body))
        }
        .await;
        let mut wait = policy.delays.get(attempt).copied();
        attempt += 1;
        let (cause, failure) = match result {
            Ok((status, _, body)) if status.is_success() => return Ok(body),
            Ok((status, retry_after, _)) => {
                let status = status.as_u16();
                let message = match status {
                    401 | 403 => "CurseForge API Key 無效或未獲存取權限".to_string(),
                    429 => "CurseForge 請求過於頻繁，請稍後重試".to_string(),
                    _ => format!("CurseForge 請求失敗（HTTP {status}）"),
                };
                if status != 429 && status < 500 {
                    wait = None;
                } else if let Some(after) = retry_after {
                    wait = wait.map(|w| w.max(after)).filter(|w| *w <= policy.max_retry_after);
                }
                let after = retry_after.map(|a| format!("，Retry-After {} 秒", a.as_secs())).unwrap_or_default();
                (format!("HTTP {status}{after}"), message)
            }
            Err(error) => {
                let (kind, message) = if error.is_timeout() {
                    ("逾時", "CurseForge 回應逾時，請稍後重試")
                } else if error.is_connect() {
                    ("無法連線", "無法連線至 CurseForge，請檢查網路後重試")
                } else {
                    ("連線中斷", "與 CurseForge 的連線中斷，請稍後重試")
                };
                (format!("{kind}：{}", error_chain(&error.without_url())), message.to_string())
            }
        };
        let next = wait.map(|w| format!("，{} 秒後重試", w.as_secs())).unwrap_or_default();
        log(format!("{path} 第 {attempt}/{attempts} 次請求失敗（{} ms）{cause}{next}", started.elapsed().as_millis()));
        match wait {
            Some(wait) => tokio::time::sleep(wait).await,
            None => bail!(failure),
        }
    }
}

impl CurseForgeClient {
    pub fn new(key: String) -> Self {
        Self { key, logs: None }
    }

    /// Records the cause of failed requests in the launcher log.
    pub fn with_logs(mut self, logs: Logs) -> Self {
        self.logs = Some(logs);
        self
    }

    pub fn configured(&self) -> bool {
        !self.key.is_empty()
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<Envelope<T>> {
        self.request(path, query, None).await
    }

    async fn post<T: serde::de::DeserializeOwned>(&self, path: &str, body: serde_json::Value) -> Result<Envelope<T>> {
        self.request(path, &[], Some(body)).await
    }

    async fn request<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        body: Option<serde_json::Value>,
    ) -> Result<Envelope<T>> {
        if self.key.is_empty() {
            bail!("CurseForge 連線尚未設定（缺少主程序 API Key）");
        }
        let mut url = url::Url::parse(&format!("{API}{path}"))?;
        for (name, value) in query {
            if !value.is_empty() {
                url.query_pairs_mut().append_pair(name, value);
            }
        }
        let body = fetch_with_retry(url, body.as_ref(), &self.key, &RETRY, |message| {
            if let Some(logs) = &self.logs {
                logs.warn(message, "CurseForge");
            }
        })
        .await?;
        serde_json::from_slice(&body).map_err(|error| {
            if let Some(logs) = &self.logs {
                logs.warn(format!("{path}：回應格式不正確：{error}"), "CurseForge");
            }
            anyhow!("CurseForge 回應格式不正確，請稍後重試")
        })
    }

    /// Which of these file fingerprints CurseForge knows as published files.
    pub async fn known_fingerprints(&self, fingerprints: &[u32]) -> Result<std::collections::HashSet<u32>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Matches {
            exact_fingerprints: Vec<u32>,
        }
        let result: Envelope<Matches> =
            self.post("fingerprints/432", serde_json::json!({ "fingerprints": fingerprints })).await?;
        Ok(result.data.exact_fingerprints.into_iter().collect())
    }

    /// Published files with these fingerprints, with their projects.
    pub async fn files_by_fingerprint(&self, fingerprints: &[u32]) -> Result<Vec<(u32, InstallFile)>> {
        #[derive(Deserialize)]
        struct Match {
            file: ContentFile,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Matches {
            exact_matches: Vec<Match>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Print {
            id: u64,
            file_fingerprint: u32,
        }
        #[derive(Deserialize)]
        struct RawMatch {
            file: Print,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawMatches {
            exact_matches: Vec<RawMatch>,
        }
        let result: Envelope<serde_json::Value> =
            self.post("fingerprints/432", serde_json::json!({ "fingerprints": fingerprints })).await?;
        let prints: RawMatches = serde_json::from_value(result.data.clone())?;
        let prints: std::collections::HashMap<u64, u32> =
            prints.exact_matches.into_iter().map(|m| (m.file.id, m.file.file_fingerprint)).collect();
        let matches: Matches = serde_json::from_value(result.data)?;
        let files = self.with_projects(matches.exact_matches.into_iter().map(|m| m.file).collect()).await?;
        Ok(files.into_iter().filter_map(|item| Some((*prints.get(&item.file.id)?, item))).collect())
    }

    /// Files by id alone. Unknown ids are missing from the result.
    pub async fn files_by_id(&self, ids: &[u64]) -> Result<Vec<InstallFile>> {
        let mut files = vec![];
        for chunk in ids.chunks(500) {
            let result: Envelope<Vec<ContentFile>> =
                self.post("mods/files", serde_json::json!({ "fileIds": chunk })).await?;
            files.extend(result.data);
        }
        self.with_projects(files).await
    }

    /// Adds the projects; files of unsupported projects are dropped.
    async fn with_projects(&self, files: Vec<ContentFile>) -> Result<Vec<InstallFile>> {
        let ids: std::collections::BTreeSet<u64> = files.iter().map(|f| f.mod_id).collect();
        let ids: Vec<u64> = ids.into_iter().collect();
        let mut projects = std::collections::HashMap::new();
        for chunk in ids.chunks(500) {
            let result: Envelope<Vec<RawProject>> = self.post("mods", serde_json::json!({ "modIds": chunk })).await?;
            projects.extend(result.data.into_iter().filter_map(|p| Self::summary(p).ok()).map(|p| (p.id, p)));
        }
        Ok(files
            .into_iter()
            .filter_map(|file| Some(InstallFile { project: projects.get(&file.mod_id)?.clone(), file }))
            .collect())
    }

    fn summary(project: RawProject) -> Result<ContentProject> {
        let kind = project.class_id.and_then(ContentKind::from_class_id);
        let Some(kind) = kind.filter(|_| project.game_id == 432) else {
            bail!("此專案不是支援的 Minecraft 內容");
        };
        Ok(ContentProject {
            id: project.id,
            name: project.name,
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
                    ("pageSize", "20".into()),
                ],
            )
            .await?;
        let total = result.pagination.map(|p| p.total_count).unwrap_or(result.data.len() as u64);
        Ok(ContentPage {
            data: result.data.into_iter().map(Self::summary).collect::<Result<_>>()?,
            index,
            total_count: total,
            page_size: 20,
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

    const FAST: RetryPolicy = RetryPolicy {
        timeout: Duration::from_millis(300),
        delays: &[Duration::from_millis(10), Duration::from_millis(10)],
        max_retry_after: Duration::from_secs(1),
    };

    /// Serves one canned response per connection; `None` never answers.
    async fn run(responses: Vec<Option<&'static str>>) -> (Result<Vec<u8>>, usize, Vec<String>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let server = tokio::spawn(async move {
            let mut open = vec![];
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = socket.read(&mut [0u8; 4096]).await;
                match response {
                    Some(text) => {
                        let _ = socket.write_all(text.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    }
                    None => open.push(socket),
                }
            }
            std::future::pending::<()>().await;
        });
        let lines = Mutex::new(vec![]);
        let url = url::Url::parse(&format!("http://127.0.0.1:{port}/v1/mods/search?searchFilter=private")).unwrap();
        let result = fetch_with_retry(url, None, "secret-key", &FAST, |m| lines.lock().unwrap().push(m)).await;
        server.abort();
        (result, hits.load(Ordering::SeqCst), lines.into_inner().unwrap())
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";

    #[tokio::test]
    async fn retries_timeouts_and_server_errors() {
        let unavailable = "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, hits, lines) = run(vec![None, Some(unavailable), Some(OK)]).await;
        assert_eq!(result.unwrap(), b"{}");
        assert_eq!(hits, 3);
        assert!(lines[0].contains("逾時") && lines[1].contains("HTTP 503"), "{lines:?}");
        assert!(!lines.concat().contains("secret-key") && !lines.concat().contains("private"));
    }

    #[tokio::test]
    async fn reports_timeout_after_last_attempt() {
        let (result, hits, lines) = run(vec![None, None, None]).await;
        assert!(result.unwrap_err().to_string().contains("逾時"));
        assert_eq!((hits, lines.len()), (3, 3));
    }

    #[tokio::test]
    async fn does_not_retry_refusals() {
        let forbidden = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, hits, _) = run(vec![Some(forbidden), Some(OK)]).await;
        assert!(result.unwrap_err().to_string().contains("API Key"));
        assert_eq!(hits, 1);
    }

    #[tokio::test]
    async fn honours_retry_after() {
        let short = "HTTP/1.1 429 Slow\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let started = std::time::Instant::now();
        let (result, hits, _) = run(vec![Some(short), Some(OK)]).await;
        assert!(result.is_ok() && hits == 2 && started.elapsed() >= Duration::from_secs(1));
        let long = "HTTP/1.1 429 Slow\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, hits, _) = run(vec![Some(long), Some(OK)]).await;
        assert!(result.unwrap_err().to_string().contains("過於頻繁"));
        assert_eq!(hits, 1);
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
