use anyhow::{anyhow, Result};
use futures::stream::{self, StreamExt, TryStreamExt};
use sha1::Digest;
use std::future::Future;
use std::path::Path;
use tokio_util::sync::CancellationToken;

/// Error raised when a cancellation token fires.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Canceled(pub String);

pub fn check_cancel(token: &CancellationToken) -> Result<()> {
    if token.is_cancelled() {
        Err(Canceled("使用者已取消下載".into()).into())
    } else {
        Ok(())
    }
}

pub fn is_canceled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Canceled>().is_some()
}

/// Runs `work` for every item with bounded concurrency. Stops scheduling new
/// work after the first failure and waits for running workers to finish.
pub async fn parallel_each<T, F, Fut>(
    items: Vec<T>,
    concurrency: usize,
    cancel: Option<&CancellationToken>,
    work: F,
) -> Result<()>
where
    F: Fn(T, usize) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let concurrency = concurrency.max(1);
    let failed = std::sync::atomic::AtomicBool::new(false);
    let result = stream::iter(items.into_iter().enumerate())
        .map(|(index, item)| {
            let failed = &failed;
            let work = &work;
            async move {
                if failed.load(std::sync::atomic::Ordering::SeqCst) {
                    return Ok(());
                }
                if let Some(token) = cancel {
                    check_cancel(token)?;
                }
                let outcome = work(item, index).await;
                if outcome.is_err() {
                    failed.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                outcome
            }
        })
        .buffer_unordered(concurrency)
        .try_collect::<Vec<()>>()
        .await;
    result?;
    if let Some(token) = cancel {
        check_cancel(token)?;
    }
    Ok(())
}

pub fn sha1_hex(data: &[u8]) -> String {
    hex::encode(sha1::Sha1::digest(data))
}
pub fn sha512_hex(data: &[u8]) -> String {
    hex::encode(sha2::Sha512::digest(data))
}
pub fn md5_hex(data: &[u8]) -> String {
    hex::encode(md5::Md5::digest(data))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HashAlgorithm {
    Sha1,
    Sha512,
    Md5,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExpectedHash {
    pub algorithm: HashAlgorithm,
    pub value: String,
}

impl ExpectedHash {
    pub fn new(algorithm: HashAlgorithm, value: impl Into<String>) -> Self {
        Self { algorithm, value: value.into() }
    }
    pub fn matches(&self, data: &[u8]) -> bool {
        let actual = match self.algorithm {
            HashAlgorithm::Sha1 => sha1_hex(data),
            HashAlgorithm::Sha512 => sha512_hex(data),
            HashAlgorithm::Md5 => md5_hex(data),
        };
        actual.eq_ignore_ascii_case(&self.value)
    }
}

/// Writes `content` to `<path>.tmp` then renames it into place.
pub async fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let tmp = std::path::PathBuf::from(tmp);
    tokio::fs::write(&tmp, content).await?;
    if let Err(error) = tokio::fs::rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(error.into());
    }
    Ok(())
}

pub fn is_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .map(|e| e.kind() == std::io::ErrorKind::NotFound)
        .unwrap_or(false)
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Recursively copies a directory tree (like `fs.cp(..., {recursive: true})`).
pub fn copy_dir_all(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
        } else {
            return Err(anyhow!("拒絕複製符號連結：{}", entry.path().display()));
        }
    }
    Ok(())
}

/// Opens a file or directory with the OS default handler.
pub fn open_path(path: &Path) -> Result<()> {
    #[cfg(windows)]
    let mut command = {
        let mut c = std::process::Command::new("explorer.exe");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };
    command.spawn().map_err(|e| anyhow!("無法開啟資料夾：{e}"))?;
    Ok(())
}

#[cfg(windows)]
pub fn hide_window(command: &mut tokio::process::Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}
#[cfg(not(windows))]
pub fn hide_window(_command: &mut tokio::process::Command) {}

/// Runs a command and returns stdout, failing on a non-zero exit.
pub async fn run_output(program: &str, args: &[&str]) -> Result<String> {
    let mut command = tokio::process::Command::new(program);
    command.args(args).stdin(std::process::Stdio::null());
    hide_window(&mut command);
    let output = command.output().await?;
    if !output.status.success() {
        return Err(anyhow!(
            "{program} 執行失敗（{}）：{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn parallel_each_bounds_concurrency_and_reports_failure() {
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        parallel_each((0..20).collect(), 3, None, |_, _| async {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        })
        .await
        .unwrap();
        assert!(peak.load(Ordering::SeqCst) <= 3);

        let error = parallel_each(vec![1, 2, 3], 2, None, |item, _| async move {
            if item == 2 {
                Err(anyhow!("boom"))
            } else {
                Ok(())
            }
        })
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "boom");
    }

    #[test]
    fn hashes() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(ExpectedHash::new(HashAlgorithm::Md5, "900150983CD24FB0D6963F7D28E17F72").matches(b"abc"));
    }
}
