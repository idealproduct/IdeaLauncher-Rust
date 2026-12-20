//! Machine translation through the user's own DeepL or Microsoft Translator
//! key, with a local cache so each text is only paid for once.

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

/// Longest text accepted for translation (CurseForge summaries are short).
pub const MAX_TEXT_CHARS: usize = 5000;
/// Most texts per call from the UI.
pub const MAX_TEXTS: usize = 100;
const BATCH_TEXTS: usize = 50;
const BATCH_CHARS: usize = 25_000;
const CACHE_LIMIT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Deepl,
    Microsoft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    TraditionalChinese,
    English,
}

pub struct Credentials<'a> {
    pub provider: Provider,
    pub key: &'a str,
    pub region: &'a str,
}

pub async fn request(creds: &Credentials<'_>, texts: &[String], target: Target) -> Result<Vec<String>> {
    if texts.is_empty() {
        return Ok(vec![]);
    }
    let client = crate::http::no_redirect_client();
    let response = match creds.provider {
        Provider::Deepl => {
            let host = if creds.key.ends_with(":fx") { "api-free.deepl.com" } else { "api.deepl.com" };
            let target = match target {
                Target::TraditionalChinese => "ZH-HANT",
                Target::English => "EN-US",
            };
            client
                .post(format!("https://{host}/v2/translate"))
                .header("Authorization", format!("DeepL-Auth-Key {}", creds.key))
                .json(&serde_json::json!({ "text": texts, "target_lang": target }))
        }
        Provider::Microsoft => {
            let to = match target {
                Target::TraditionalChinese => "zh-Hant",
                Target::English => "en",
            };
            let body: Vec<_> = texts.iter().map(|t| serde_json::json!({ "Text": t })).collect();
            let mut builder = client
                .post(format!("https://api.cognitive.microsofttranslator.com/translate?api-version=3.0&to={to}"))
                .header("Ocp-Apim-Subscription-Key", creds.key)
                .json(&body);
            if !creds.region.is_empty() {
                builder = builder.header("Ocp-Apim-Subscription-Region", creds.region);
            }
            builder
        }
    }
    .timeout(Duration::from_secs(30))
    .send()
    .await
    .map_err(|_| anyhow!("無法連線至翻譯服務，請檢查網路後重試"))?;

    let status = response.status().as_u16();
    if !response.status().is_success() {
        match (creds.provider, status) {
            (_, 401) | (Provider::Deepl, 403) => bail!("翻譯服務金鑰無效，請到設定重新輸入"),
            (Provider::Deepl, 456) | (Provider::Microsoft, 403) => bail!("翻譯服務本月免費額度已用完"),
            (_, 429) => bail!("翻譯請求過於頻繁，請稍後重試"),
            _ => bail!("翻譯服務回應錯誤（HTTP {status}）"),
        }
    }
    let translated: Vec<String> = match creds.provider {
        Provider::Deepl => {
            #[derive(Deserialize)]
            struct Item {
                text: String,
            }
            #[derive(Deserialize)]
            struct Body {
                translations: Vec<Item>,
            }
            let body: Body = response.json().await.map_err(|_| anyhow!("翻譯服務回應格式不正確"))?;
            body.translations.into_iter().map(|i| i.text).collect()
        }
        Provider::Microsoft => {
            #[derive(Deserialize)]
            struct Item {
                text: String,
            }
            #[derive(Deserialize)]
            struct Entry {
                translations: Vec<Item>,
            }
            let body: Vec<Entry> = response.json().await.map_err(|_| anyhow!("翻譯服務回應格式不正確"))?;
            body.into_iter()
                .map(|e| e.translations.into_iter().next().map(|i| i.text).unwrap_or_default())
                .collect()
        }
    };
    if translated.len() != texts.len() {
        bail!("翻譯服務回應格式不正確");
    }
    Ok(translated)
}

/// Splits texts into request-sized batches (count and total length).
pub fn batches(texts: &[String]) -> Vec<&[String]> {
    let mut out = vec![];
    let mut start = 0;
    let mut chars = 0;
    for (i, text) in texts.iter().enumerate() {
        let len = text.chars().count();
        if i > start && (i - start >= BATCH_TEXTS || chars + len > BATCH_CHARS) {
            out.push(&texts[start..i]);
            start = i;
            chars = 0;
        }
        chars += len;
    }
    if start < texts.len() {
        out.push(&texts[start..]);
    }
    out
}

fn cache_key(text: &str) -> String {
    crate::util::sha1_hex(text.as_bytes())
}

#[derive(Default, Serialize, Deserialize)]
struct CacheFile {
    /// Oldest first: `[sha1 of source, translation]`.
    #[serde(default)]
    entries: Vec<(String, String)>,
}

/// Translations by source hash, plus insertion order for eviction.
type CacheState = (HashMap<String, String>, VecDeque<String>);

/// Source-text → Traditional Chinese cache kept in `translation-cache.json`.
pub struct TranslationCache {
    path: PathBuf,
    state: tokio::sync::Mutex<Option<CacheState>>,
}

impl TranslationCache {
    pub fn new(path: PathBuf) -> Self {
        Self { path, state: tokio::sync::Mutex::new(None) }
    }

    async fn loaded<'a>(
        &self,
        guard: &'a mut Option<CacheState>,
    ) -> &'a mut CacheState {
        if guard.is_none() {
            let file: CacheFile = tokio::fs::read_to_string(&self.path)
                .await
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            let mut map = HashMap::new();
            let mut order = VecDeque::new();
            for (k, v) in file.entries {
                if map.insert(k.clone(), v).is_none() {
                    order.push_back(k);
                }
            }
            *guard = Some((map, order));
        }
        guard.as_mut().unwrap()
    }

    pub async fn get_many(&self, texts: &[String]) -> Vec<Option<String>> {
        let mut guard = self.state.lock().await;
        let (map, _) = self.loaded(&mut guard).await;
        texts.iter().map(|t| map.get(&cache_key(t)).cloned()).collect()
    }

    pub async fn put_many(&self, pairs: &[(String, String)]) -> Result<()> {
        if pairs.is_empty() {
            return Ok(());
        }
        let bytes = {
            let mut guard = self.state.lock().await;
            let (map, order) = self.loaded(&mut guard).await;
            for (source, translated) in pairs {
                let key = cache_key(source);
                if map.insert(key.clone(), translated.clone()).is_none() {
                    order.push_back(key);
                }
            }
            while order.len() > CACHE_LIMIT {
                if let Some(old) = order.pop_front() {
                    map.remove(&old);
                }
            }
            let file = CacheFile { entries: order.iter().map(|k| (k.clone(), map[k].clone())).collect() };
            serde_json::to_vec(&file)?
        };
        crate::util::write_atomic(&self.path, &bytes).await
    }

    pub async fn clear(&self) -> Result<usize> {
        let mut guard = self.state.lock().await;
        let count = self.loaded(&mut guard).await.0.len();
        *guard = Some(Default::default());
        match tokio::fs::remove_file(&self.path).await {
            Ok(()) => Ok(count),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(count),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn count(&self) -> usize {
        let mut guard = self.state.lock().await;
        self.loaded(&mut guard).await.0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_batches() {
        let texts: Vec<String> = (0..120).map(|i| format!("t{i}")).collect();
        let parts = batches(&texts);
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), vec![50, 50, 20]);
        let long: Vec<String> = (0..4).map(|_| "x".repeat(10_000)).collect();
        assert_eq!(batches(&long).iter().map(|p| p.len()).collect::<Vec<_>>(), vec![2, 2]);
        assert!(batches(&[]).is_empty());
    }

    #[tokio::test]
    async fn cache_persists_and_evicts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.json");
        let cache = TranslationCache::new(path.clone());
        cache.put_many(&[("Hello".into(), "你好".into())]).await.unwrap();
        let reloaded = TranslationCache::new(path);
        let got = reloaded.get_many(&["Hello".into(), "Bye".into()]).await;
        assert_eq!(got, vec![Some("你好".to_string()), None]);
        assert_eq!(reloaded.clear().await.unwrap(), 1);
        assert_eq!(reloaded.count().await, 0);
    }
}
