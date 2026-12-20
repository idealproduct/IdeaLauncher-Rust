//! Traditional Chinese names for CurseForge projects.
//!
//! A small built-in table (`names.json`, written for this project: slug,
//! English name, Chinese name) plus the user's own entries in
//! `zh-names.json`, which win over the built-in ones. Entries are matched by
//! CurseForge slug first and then by a normalized English name, so jars in an
//! instance (which only carry their display name) are matched too.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::RwLock;

const BUILTIN: &str = include_str!("names.json");
const MAX_USER_ENTRIES: usize = 5000;
/// Most projects a Chinese query is expanded into.
pub const MAX_QUERY_MATCHES: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NameEntry {
    #[serde(default)]
    pub slug: String,
    pub en: String,
    pub zh: String,
}

#[derive(Default, Serialize, Deserialize)]
struct UserFile {
    #[serde(default)]
    entries: Vec<NameEntry>,
}

#[derive(Default)]
struct Table {
    entries: Vec<NameEntry>,
    by_slug: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
}

impl Table {
    fn build(builtin: &[NameEntry], user: &[NameEntry]) -> Self {
        let mut table = Table::default();
        // User entries are inserted last so they replace built-in ones.
        for entry in builtin.iter().chain(user) {
            let index = table.entries.len();
            table.entries.push(entry.clone());
            if !entry.slug.is_empty() {
                table.by_slug.insert(entry.slug.to_lowercase(), index);
            }
            let key = normalize(&entry.en);
            if !key.is_empty() {
                table.by_name.insert(key, index);
            }
        }
        table
    }
}

/// Lowercase letters, digits and `+` only, so "Just Enough Items (JEI)",
/// "just-enough-items" and "JustEnoughItems" compare equal.
pub fn normalize(name: &str) -> String {
    // Drop "(Forge/NeoForge)", "[1.20.1]" and similar loader/version notes.
    let mut depth = 0usize;
    let base: String = name
        .chars()
        .filter(|&c| match c {
            '(' | '[' => {
                depth += 1;
                false
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect();
    let name = if base.trim().is_empty() { name } else { base.as_str() };
    let mut out: String = name.chars().filter(|c| c.is_alphanumeric() || *c == '+').flat_map(char::to_lowercase).collect();
    // Common suffixes jar display names add.
    for suffix in ["forge", "fabric", "neoforge", "mod"] {
        if out.len() > suffix.len() + 2 && out.ends_with(suffix) {
            out.truncate(out.len() - suffix.len());
            break;
        }
    }
    out
}

pub fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF))
}

fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

pub struct NameStore {
    path: PathBuf,
    builtin: Vec<NameEntry>,
    user: RwLock<Vec<NameEntry>>,
    table: RwLock<Table>,
}

impl NameStore {
    pub fn new(path: PathBuf) -> Self {
        let builtin: Vec<NameEntry> = serde_json::from_str::<Vec<[String; 3]>>(BUILTIN)
            .expect("names.json")
            .into_iter()
            .map(|[slug, en, zh]| NameEntry { slug, en, zh })
            .collect();
        let user = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<UserFile>(&text).ok())
            .map(|f| f.entries)
            .unwrap_or_default();
        let table = Table::build(&builtin, &user);
        Self { path, builtin, user: RwLock::new(user), table: RwLock::new(table) }
    }

    /// Chinese name for a project, by slug and then by English name.
    pub fn lookup(&self, slug: Option<&str>, name: &str) -> Option<String> {
        let table = self.table.read().unwrap();
        let index = slug
            .filter(|s| !s.is_empty())
            .and_then(|s| table.by_slug.get(&s.to_lowercase()))
            .or_else(|| table.by_name.get(&normalize(name)))?;
        let zh = &table.entries[*index].zh;
        (!zh.is_empty()).then(|| zh.clone())
    }

    /// Entries whose Chinese name contains the query (or the reverse, for a
    /// query such as "機械動力模組"), exact matches first.
    pub fn search(&self, query: &str) -> Vec<NameEntry> {
        let query = compact(query);
        if query.is_empty() || !has_cjk(&query) {
            return vec![];
        }
        let table = self.table.read().unwrap();
        let mut seen = std::collections::HashSet::new();
        let mut hits: Vec<(usize, &NameEntry)> = vec![];
        // Walk newest first so a user entry replaces a built-in one with the same slug/name.
        for entry in table.entries.iter().rev() {
            let key = if entry.slug.is_empty() { normalize(&entry.en) } else { entry.slug.to_lowercase() };
            if !seen.insert(key) || entry.zh.is_empty() {
                continue;
            }
            let zh = compact(&entry.zh);
            let rank = if zh == query {
                0
            } else if zh.starts_with(&query) {
                1
            } else if zh.contains(&query) {
                2
            } else if query.contains(&zh) && zh.chars().count() >= 2 {
                3
            } else {
                continue;
            };
            hits.push((rank, entry));
        }
        hits.sort_by_key(|(rank, e)| (*rank, e.zh.chars().count()));
        hits.into_iter().take(MAX_QUERY_MATCHES).map(|(_, e)| e.clone()).collect()
    }

    pub fn user_entries(&self) -> Vec<NameEntry> {
        self.user.read().unwrap().clone()
    }

    /// Adds, replaces or (with an empty `zh`) removes a user entry.
    pub async fn set(&self, entry: NameEntry) -> Result<()> {
        let NameEntry { slug, en, zh } = entry;
        let slug = slug.trim().to_lowercase();
        let en = en.trim().to_string();
        let zh = zh.trim().to_string();
        if en.is_empty() || en.chars().count() > 200 || slug.chars().count() > 200 {
            bail!("模組名稱不正確");
        }
        if zh.chars().count() > 60 || zh.chars().any(char::is_control) {
            bail!("中文名稱最多 60 個字");
        }
        if !slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!("模組代號不正確");
        }
        let key = normalize(&en);
        let bytes = {
            let mut user = self.user.write().unwrap();
            user.retain(|e| if slug.is_empty() { normalize(&e.en) != key } else { e.slug != slug });
            let builtin_same = self
                .builtin
                .iter()
                .any(|b| (!slug.is_empty() && b.slug == slug || normalize(&b.en) == key) && b.zh == zh);
            // An empty name hides a built-in entry, so it is kept as an override.
            let hides_builtin = zh.is_empty()
                && self.builtin.iter().any(|b| !slug.is_empty() && b.slug == slug || normalize(&b.en) == key);
            if !builtin_same && (!zh.is_empty() || hides_builtin) {
                if user.len() >= MAX_USER_ENTRIES {
                    bail!("自訂中文名稱已達上限");
                }
                user.push(NameEntry { slug, en, zh });
            }
            *self.table.write().unwrap() = Table::build(&self.builtin, &user);
            serde_json::to_vec_pretty(&UserFile { entries: user.clone() })?
        };
        crate::util::write_atomic(&self.path, &bytes).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_table_parses_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let store = NameStore::new(dir.path().join("n.json"));
        assert!(store.builtin.len() > 150);
        let mut slugs = std::collections::HashSet::new();
        for entry in &store.builtin {
            assert!(slugs.insert(&entry.slug), "duplicate slug {}", entry.slug);
            assert!(has_cjk(&entry.zh) || entry.zh.is_ascii(), "{}", entry.slug);
        }
    }

    #[test]
    fn looks_up_by_slug_and_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = NameStore::new(dir.path().join("n.json"));
        assert_eq!(store.lookup(Some("create"), "whatever").as_deref(), Some("機械動力"));
        assert_eq!(store.lookup(None, "Just Enough Items").as_deref(), Some("JEI物品管理器"));
        assert_eq!(store.lookup(None, "Applied Energistics 2").as_deref(), Some("應用能源2"));
        assert_eq!(store.lookup(None, "Sodium Fabric").as_deref(), Some("鈉（效能優化）"));
        assert_eq!(store.lookup(None, "Unknown Thing"), None);
        assert_eq!(
            store.lookup(Some("yungs-better-mineshafts-fabric"), "YUNG's Better Mineshafts (Fabric)").as_deref(),
            Some("YUNG的更好礦井")
        );
        assert_eq!(normalize("Mystical Agriculture +"), "mysticalagriculture+");
    }

    #[test]
    fn searches_chinese() {
        let dir = tempfile::tempdir().unwrap();
        let store = NameStore::new(dir.path().join("n.json"));
        let hits = store.search("機械動力");
        assert_eq!(hits[0].slug, "create");
        assert!(hits.len() > 1);
        assert!(store.search("通用機械").iter().all(|e| e.slug.starts_with("mekanism")));
        assert!(store.search("create").is_empty());
        assert_eq!(store.search("暮色森林模組")[0].slug, "the-twilight-forest");
    }

    #[tokio::test]
    async fn user_entries_override_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.json");
        let store = NameStore::new(path.clone());
        store.set(NameEntry { slug: "create".into(), en: "Create".into(), zh: "齒輪工坊".into() }).await.unwrap();
        store.set(NameEntry { slug: String::new(), en: "My Mod".into(), zh: "我的模組".into() }).await.unwrap();
        let reloaded = NameStore::new(path.clone());
        assert_eq!(reloaded.lookup(Some("create"), "").as_deref(), Some("齒輪工坊"));
        assert_eq!(reloaded.lookup(None, "my mod").as_deref(), Some("我的模組"));
        assert_eq!(reloaded.search("齒輪")[0].slug, "create");
        // Clearing hides the built-in name too.
        reloaded.set(NameEntry { slug: "create".into(), en: "Create".into(), zh: String::new() }).await.unwrap();
        assert_eq!(reloaded.lookup(Some("create"), "Create"), None);
        // Setting back the built-in name drops the override.
        reloaded.set(NameEntry { slug: "create".into(), en: "Create".into(), zh: "機械動力".into() }).await.unwrap();
        assert_eq!(reloaded.user_entries().len(), 1);
        assert!(reloaded.set(NameEntry { slug: "bad slug".into(), en: "x".into(), zh: "x".into() }).await.is_err());
    }
}
