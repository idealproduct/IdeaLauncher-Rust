//! HTTP helpers: a shared client, cancellable requests and verified downloads.

use crate::util::{check_cancel, sha1_hex, Canceled};
use anyhow::{anyhow, bail, Result};
use futures::StreamExt;
use once_cell::sync::Lazy;
use std::future::Future;
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

static CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .user_agent(concat!("IdeaLauncher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .expect("HTTP client")
});

static NO_REDIRECT_CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .user_agent(concat!("IdeaLauncher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("HTTP client")
});

pub fn client() -> &'static reqwest::Client {
    &CLIENT
}
pub fn no_redirect_client() -> &'static reqwest::Client {
    &NO_REDIRECT_CLIENT
}

/// Races `future` against the cancellation token and a timeout.
pub async fn guarded<T>(
    cancel: Option<&CancellationToken>,
    timeout: Duration,
    future: impl Future<Output = Result<T>>,
) -> Result<T> {
    let timed = async {
        match tokio::time::timeout(timeout, future).await {
            Ok(result) => result,
            Err(_) => Err(anyhow!("連線逾時")),
        }
    };
    match cancel {
        Some(token) => tokio::select! {
            _ = token.cancelled() => Err(Canceled("使用者已取消下載".into()).into()),
            result = timed => result,
        },
        None => timed.await,
    }
}

pub async fn get_bytes(url: &str, cancel: Option<&CancellationToken>, timeout: Duration) -> Result<Vec<u8>> {
    guarded(cancel, timeout, async {
        let response = client().get(url).send().await?;
        if !response.status().is_success() {
            bail!("HTTP {} ({url})", response.status().as_u16());
        }
        Ok(response.bytes().await?.to_vec())
    })
    .await
}

pub async fn get_text(url: &str, cancel: Option<&CancellationToken>) -> Result<String> {
    let bytes = get_bytes(url, cancel, DOWNLOAD_TIMEOUT).await?;
    Ok(String::from_utf8(bytes)?)
}

pub async fn get_json<T: serde::de::DeserializeOwned>(url: &str, cancel: Option<&CancellationToken>) -> Result<T> {
    let bytes = get_bytes(url, cancel, DOWNLOAD_TIMEOUT).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Streams a response body with an optional progress callback and size cap.
pub async fn read_body(
    response: reqwest::Response,
    max_size: u64,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let expected = response.content_length();
    progress(0, expected);
    let mut data = Vec::with_capacity(expected.unwrap_or(0).min(max_size) as usize);
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        data.extend_from_slice(&chunk);
        if data.len() as u64 > max_size {
            bail!("下載檔案超過大小限制");
        }
        progress(data.len() as u64, expected);
    }
    Ok(data)
}

/// Downloads a file and verifies sha1/size. Skips the download when a
/// matching file already exists. Retries three times.
pub async fn download_verified(
    url: &str,
    destination: &Path,
    expected_sha1: Option<&str>,
    expected_size: Option<u64>,
    cancel: Option<&CancellationToken>,
    log: &(dyn Fn(String) + Send + Sync),
) -> Result<()> {
    let matches = |content: &[u8]| {
        expected_sha1.map_or(true, |h| sha1_hex(content).eq_ignore_ascii_case(h))
            && expected_size.map_or(true, |s| content.len() as u64 == s)
    };
    if let Ok(existing) = tokio::fs::read(destination).await {
        if matches(&existing) {
            log(format!("檔案已存在，跳過下載：{}", destination.display()));
            return Ok(());
        }
    }
    let mut last_error = None;
    for attempt in 0..3 {
        if let Some(token) = cancel {
            check_cancel(token)?;
        }
        log(format!("開始下載檔案（第 {}/3 次）：{}", attempt + 1, destination.display()));
        let result: Result<()> = async {
            let content = get_bytes(url, cancel, DOWNLOAD_TIMEOUT).await?;
            if !matches(&content) {
                bail!(
                    "Checksum or size mismatch for {url} (attempt {}; expected sha1={}, actual sha1={}, expected size={}, actual size={})",
                    attempt + 1,
                    expected_sha1.unwrap_or("not provided"),
                    sha1_hex(&content),
                    expected_size.map(|s| s.to_string()).unwrap_or_else(|| "not provided".into()),
                    content.len()
                );
            }
            crate::util::write_atomic(destination, &content).await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                log(format!("檔案下載完成：{}", destination.display()));
                return Ok(());
            }
            Err(error) => {
                if crate::util::is_canceled(&error) {
                    return Err(error);
                }
                log(format!("檔案下載失敗：{}，原因：{error}", destination.display()));
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("Unable to download {url}")))
}
