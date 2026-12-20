//! Traditional Chinese localization of CurseForge content: Chinese project
//! names from a built-in table plus the user's own entries.

pub mod names;

use crate::content::types::ContentProject;
use anyhow::Result;
use names::{NameEntry, NameStore};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct L10nSettings {
    /// Show Chinese names in place of English project names.
    #[serde(default = "yes")]
    pub show_chinese_names: bool,
}

fn yes() -> bool {
    true
}

impl Default for L10nSettings {
    fn default() -> Self {
        Self { show_chinese_names: true }
    }
}

struct Inner {
    settings_path: PathBuf,
    names: NameStore,
}

#[derive(Clone)]
pub struct Localization {
    inner: Arc<Inner>,
}

impl Localization {
    pub fn new(data: &Path) -> Self {
        Self {
            inner: Arc::new(Inner {
                settings_path: data.join("localization.json"),
                names: NameStore::new(data.join("zh-names.json")),
            }),
        }
    }

    pub async fn settings(&self) -> L10nSettings {
        tokio::fs::read_to_string(&self.inner.settings_path)
            .await
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub async fn save_settings(&self, settings: L10nSettings) -> Result<L10nSettings> {
        crate::util::write_atomic(&self.inner.settings_path, &serde_json::to_vec_pretty(&settings)?).await?;
        Ok(settings)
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
    async fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let l10n = Localization::new(dir.path());
        assert!(l10n.settings().await.show_chinese_names);
        l10n.save_settings(L10nSettings { show_chinese_names: false }).await.unwrap();
        assert!(!l10n.settings().await.show_chinese_names);
    }
}
