//! Traditional Chinese localization of CurseForge content: Chinese project
//! names (built-in table + user entries) and machine-translated summaries
//! through the user's own translation key.

pub mod names;
pub mod translate;

use crate::auth::secret;
use crate::content::types::ContentProject;
use anyhow::{bail, Result};
use names::{NameEntry, NameStore};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use translate::{Credentials, Provider, Target, TranslationCache};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct L10nSettings {
    /// Show Chinese names next to (in place of) English project names.
    #[serde(default = "yes")]
    pub show_chinese_names: bool,
    /// Translate summaries/descriptions automatically.
    #[serde(default)]
    pub translate: bool,
    #[serde(default)]
    pub provider: Provider,
    /// Azure resource region (Microsoft only; empty for global resources).
    #[serde(default)]
    pub region: String,
    /// Read-only for the UI: whether a key is stored for the provider.
    #[serde(default, skip_deserializing)]
    pub has_key: bool,
}

fn yes() -> bool {
    true
}

impl Default for L10nSettings {
    fn default() -> Self {
        Self { show_chinese_names: true, translate: false, provider: Provider::Deepl, region: String::new(), has_key: false }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveL10nPayload {
    pub settings: L10nSettings,
    /// `None` keeps the stored key, `Some("")` removes it.
    #[serde(default)]
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheInfo {
    pub entries: usize,
}

struct Inner {
    settings_path: PathBuf,
    key_path: PathBuf,
    names: NameStore,
    cache: TranslationCache,
    lock: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
pub struct Localization {
    inner: Arc<Inner>,
}

fn validate_region(region: &str) -> Result<()> {
    if region.len() > 40 || !region.chars().all(|c| c.is_ascii_alphanumeric()) {
        bail!("Azure 區域格式不正確（例如 eastasia）");
    }
    Ok(())
}

fn validate_key(key: &str) -> Result<()> {
    if key.len() > 200 || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("翻譯服務金鑰格式不正確");
    }
    Ok(())
}

impl Localization {
    pub fn new(data: &Path) -> Self {
        Self {
            inner: Arc::new(Inner {
                settings_path: data.join("localization.json"),
                key_path: data.join("translator-key.enc"),
                names: NameStore::new(data.join("zh-names.json")),
                cache: TranslationCache::new(data.join("translation-cache.json")),
                lock: tokio::sync::Mutex::new(()),
            }),
        }
    }

    async fn read_key(&self) -> Option<String> {
        let data = tokio::fs::read(&self.inner.key_path).await.ok()?;
        let plain = secret::unprotect(&data).ok()?;
        String::from_utf8(plain).ok().filter(|k| !k.is_empty())
    }

    pub async fn settings(&self) -> L10nSettings {
        let mut settings: L10nSettings = tokio::fs::read_to_string(&self.inner.settings_path)
            .await
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        settings.has_key = self.read_key().await.is_some();
        settings
    }

    pub async fn save_settings(&self, payload: SaveL10nPayload) -> Result<L10nSettings> {
        let mut settings = payload.settings;
        settings.region = settings.region.trim().to_lowercase();
        validate_region(&settings.region)?;
        {
            let _guard = self.inner.lock.lock().await;
            match payload.api_key.as_deref().map(str::trim) {
                Some("") => match tokio::fs::remove_file(&self.inner.key_path).await {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                },
                Some(key) => {
                    validate_key(key)?;
                    let sealed = secret::protect(key.as_bytes())?;
                    crate::util::write_atomic(&self.inner.key_path, &sealed).await?;
                }
                None => {}
            }
            settings.has_key = false;
            crate::util::write_atomic(&self.inner.settings_path, &serde_json::to_vec_pretty(&settings)?).await?;
        }
        Ok(self.settings().await)
    }

    async fn credentials(&self) -> Result<(L10nSettings, String)> {
        let settings = self.settings().await;
        let Some(key) = self.read_key().await else {
            bail!("尚未設定翻譯服務金鑰");
        };
        Ok((settings, key))
    }

    /// Sends a short text with the stored key to check that it works.
    pub async fn test(&self) -> Result<String> {
        let (settings, key) = self.credentials().await?;
        let creds = Credentials { provider: settings.provider, key: &key, region: &settings.region };
        let result = translate::request(&creds, &["Hello, world!".to_string()], Target::TraditionalChinese).await?;
        Ok(result.into_iter().next().unwrap_or_default())
    }

    /// Translates `texts` into Traditional Chinese. Cached texts never reach
    /// the provider; texts already in Chinese come back unchanged.
    pub async fn translate(&self, texts: Vec<String>) -> Result<Vec<String>> {
        if texts.len() > translate::MAX_TEXTS {
            bail!("一次翻譯的項目過多");
        }
        if texts.iter().any(|t| t.chars().count() > translate::MAX_TEXT_CHARS) {
            bail!("要翻譯的文字過長");
        }
        let texts: Vec<String> = texts.into_iter().map(|t| t.trim().to_string()).collect();
        let cached = self.inner.cache.get_many(&texts).await;
        let mut missing: Vec<String> = vec![];
        for (text, hit) in texts.iter().zip(&cached) {
            if hit.is_none() && !text.is_empty() && !names::has_cjk(text) && !missing.contains(text) {
                missing.push(text.clone());
            }
        }
        let mut fresh: Vec<(String, String)> = vec![];
        if !missing.is_empty() {
            let (settings, key) = self.credentials().await?;
            if !settings.translate {
                bail!("自動翻譯尚未開啟");
            }
            let creds = Credentials { provider: settings.provider, key: &key, region: &settings.region };
            for batch in translate::batches(&missing) {
                let out = translate::request(&creds, batch, Target::TraditionalChinese).await?;
                fresh.extend(batch.iter().cloned().zip(out));
            }
            self.inner.cache.put_many(&fresh).await?;
        }
        Ok(texts
            .iter()
            .zip(cached)
            .map(|(text, hit)| {
                hit.or_else(|| fresh.iter().find(|(s, _)| s == text).map(|(_, t)| t.clone()))
                    .unwrap_or_else(|| text.clone())
            })
            .collect())
    }

    /// English search terms for a Chinese query that the name table does not
    /// know, when translation is set up. `None` when unavailable.
    pub async fn query_to_english(&self, query: &str) -> Option<String> {
        let (settings, key) = self.credentials().await.ok()?;
        if !settings.translate {
            return None;
        }
        let creds = Credentials { provider: settings.provider, key: &key, region: &settings.region };
        translate::request(&creds, &[query.to_string()], Target::English)
            .await
            .ok()?
            .into_iter()
            .next()
            .map(|s| s.trim().trim_end_matches('.').to_string())
            .filter(|s| !s.is_empty() && !names::has_cjk(s))
    }

    pub async fn cache_info(&self) -> CacheInfo {
        CacheInfo { entries: self.inner.cache.count().await }
    }

    pub async fn clear_cache(&self) -> Result<CacheInfo> {
        self.inner.cache.clear().await?;
        Ok(CacheInfo { entries: 0 })
    }

    pub fn names(&self) -> &NameStore {
        &self.inner.names
    }

    pub fn chinese_name(&self, slug: Option<&str>, name: &str) -> Option<String> {
        self.inner.names.lookup(slug, name)
    }

    pub fn annotate(&self, projects: &mut [ContentProject]) {
        for project in projects {
            project.zh_name = self.chinese_name(Some(&project.slug), &project.name);
        }
    }

    pub async fn set_name(&self, entry: NameEntry) -> Result<Option<String>> {
        let slug = entry.slug.clone();
        let en = entry.en.clone();
        self.inner.names.set(entry).await?;
        Ok(self.chinese_name(Some(&slug), &en))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn settings_round_trip_and_key_storage() {
        let dir = tempfile::tempdir().unwrap();
        let l10n = Localization::new(dir.path());
        let initial = l10n.settings().await;
        assert!(initial.show_chinese_names && !initial.translate && !initial.has_key);
        let mut wanted = initial.clone();
        wanted.translate = true;
        wanted.provider = Provider::Microsoft;
        wanted.region = " EastAsia ".into();
        let saved = l10n
            .save_settings(SaveL10nPayload { settings: wanted.clone(), api_key: Some("abc123".into()) })
            .await
            .unwrap();
        assert!(saved.has_key && saved.translate);
        assert_eq!(saved.region, "eastasia");
        assert_eq!(l10n.read_key().await.as_deref(), Some("abc123"));
        // Keeping the key.
        let kept = l10n.save_settings(SaveL10nPayload { settings: saved.clone(), api_key: None }).await.unwrap();
        assert!(kept.has_key);
        let cleared = l10n.save_settings(SaveL10nPayload { settings: kept, api_key: Some(String::new()) }).await.unwrap();
        assert!(!cleared.has_key);
        wanted.region = "east asia".into();
        assert!(l10n.save_settings(SaveL10nPayload { settings: wanted, api_key: None }).await.is_err());
    }

    #[tokio::test]
    async fn translate_uses_cache_and_skips_chinese() {
        let dir = tempfile::tempdir().unwrap();
        let l10n = Localization::new(dir.path());
        l10n.inner.cache.put_many(&[("Tech mod".into(), "科技模組".into())]).await.unwrap();
        // No key needed: everything is cached, Chinese or empty.
        let out = l10n.translate(vec!["Tech mod".into(), "已經是中文".into(), "".into()]).await.unwrap();
        assert_eq!(out, vec!["科技模組", "已經是中文", ""]);
        assert!(l10n.translate(vec!["Not cached".into()]).await.is_err());
    }
}
