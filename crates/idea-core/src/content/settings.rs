//! Download directory / concurrency preferences (port of `DownloadSettingsStore.ts`).

use crate::concurrency::recommended_concurrency;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DownloadSettings {
    pub directory: String,
    pub concurrency: usize,
    pub recommended_concurrency: usize,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    directory: String,
    #[serde(default)]
    concurrency: Option<usize>,
}

pub struct DownloadSettingsStore {
    path: PathBuf,
    default_directory: PathBuf,
    lock: tokio::sync::Mutex<()>,
}

fn validate_concurrency(value: usize) -> Result<usize> {
    if !(1..=36).contains(&value) {
        bail!("下載線程數必須介於 1–36");
    }
    Ok(value)
}

impl DownloadSettingsStore {
    pub fn new(path: PathBuf, default_directory: PathBuf) -> Self {
        Self { path, default_directory, lock: tokio::sync::Mutex::new(()) }
    }

    pub async fn read(&self) -> Result<DownloadSettings> {
        let recommended = recommended_concurrency();
        match tokio::fs::read_to_string(&self.path).await {
            Ok(text) => {
                let stored: Stored = serde_json::from_str(&text)?;
                if !Path::new(&stored.directory).is_absolute() {
                    bail!("下載資料夾設定不正確");
                }
                Ok(DownloadSettings {
                    directory: stored.directory,
                    concurrency: validate_concurrency(stored.concurrency.unwrap_or(recommended))?,
                    recommended_concurrency: recommended,
                })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DownloadSettings {
                directory: self.default_directory.to_string_lossy().into_owned(),
                concurrency: recommended,
                recommended_concurrency: recommended,
            }),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn save(&self, directory: &str, concurrency: Option<usize>) -> Result<DownloadSettings> {
        let path = Path::new(directory);
        if !path.is_absolute() || directory.contains('\0') {
            bail!("下載資料夾必須是完整路徑");
        }
        let concurrency = match concurrency {
            Some(c) => validate_concurrency(c)?,
            None => self.read().await.map(|s| s.concurrency).unwrap_or_else(|_| recommended_concurrency()),
        };
        {
            let _guard = self.lock.lock().await;
            tokio::fs::create_dir_all(path).await?;
            let stored = Stored { directory: path.to_string_lossy().into_owned(), concurrency: Some(concurrency) };
            crate::util::write_atomic(&self.path, &serde_json::to_vec_pretty(&stored)?).await?;
        }
        self.read().await
    }

    pub async fn set_concurrency(&self, value: usize) -> Result<DownloadSettings> {
        validate_concurrency(value)?;
        let current = self.read().await?;
        self.save(&current.directory, Some(value)).await
    }

    pub async fn reset(&self) -> Result<DownloadSettings> {
        let default = self.default_directory.to_string_lossy().into_owned();
        self.save(&default, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn saves_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        let store = DownloadSettingsStore::new(dir.path().join("s.json"), dir.path().join("dl"));
        let initial = store.read().await.unwrap();
        assert!(initial.directory.ends_with("dl"));
        let target = dir.path().join("custom");
        let saved = store.save(target.to_str().unwrap(), Some(4)).await.unwrap();
        assert_eq!(saved.concurrency, 4);
        assert!(target.is_dir());
        assert!(store.set_concurrency(0).await.is_err());
        assert!(store.save("relative/path", None).await.is_err());
        let reset = store.reset().await.unwrap();
        assert!(reset.directory.ends_with("dl"));
        assert_eq!(reset.concurrency, 4);
    }
}
