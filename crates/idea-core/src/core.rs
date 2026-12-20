use crate::auth::microsoft::MicrosoftAuth;
use crate::auth::AccountManager;
use crate::content::curseforge::{publisher_key, CurseForgeClient};
use crate::content::ContentService;
use crate::events::SharedSink;
use crate::content::types::{ContentPage, ContentProject, ContentSearch};
use crate::instances::InstanceService;
use crate::l10n::{names, Localization};
use crate::logs::Logs;
use crate::paths::LauncherPaths;
use std::sync::Arc;

/// All launcher services wired together. Cheap to clone.
#[derive(Clone)]
pub struct Core {
    pub paths: LauncherPaths,
    pub logs: Logs,
    pub accounts: AccountManager,
    pub instances: InstanceService,
    pub content: ContentService,
    pub l10n: Localization,
}

impl Core {
    pub fn new(paths: LauncherPaths, sink: SharedSink) -> Self {
        let _ = std::fs::create_dir_all(paths.data());
        let logs = Logs::new(sink.clone());
        let microsoft = Arc::new(MicrosoftAuth::new(paths.microsoft_tokens()));
        let accounts = AccountManager::new(paths.accounts(), microsoft, None);
        let instances = InstanceService::new(paths.clone(), logs.clone(), sink.clone(), accounts.clone());
        let content = ContentService::new(CurseForgeClient::new(publisher_key()), instances.clone(), sink, logs.clone());
        let l10n = Localization::new(paths.data());
        logs.info("啟動器已啟動，本次日誌僅保留於記憶體", "啟動器");
        Self { paths, logs, accounts, instances, content, l10n }
    }

    /// CurseForge search that also understands Chinese: a query matching the
    /// Chinese name table is turned into those projects; any other Chinese
    /// query is machine-translated to English when translation is set up.
    /// Results carry their Chinese names.
    pub async fn search_content(&self, mut query: ContentSearch) -> anyhow::Result<ContentPage<ContentProject>> {
        let text = query.query.trim().to_string();
        let mut page = if names::has_cjk(&text) {
            let matches = self.l10n.names().search(&text);
            if !matches.is_empty() {
                let found = futures::future::try_join_all(
                    matches.iter().map(|e| self.content.find_named(&query, &e.slug, &e.en)),
                )
                .await?;
                let mut data: Vec<ContentProject> = vec![];
                for project in found.into_iter().flatten() {
                    if !data.iter().any(|p| p.id == project.id) {
                        data.push(project);
                    }
                }
                let total = data.len() as u64;
                if query.index.unwrap_or(0) > 0 {
                    data.clear();
                }
                ContentPage { data, index: query.index.unwrap_or(0), total_count: total, page_size: 20 }
            } else {
                if let Some(english) = self.l10n.query_to_english(&text).await {
                    query.query = english;
                }
                self.content.search(query).await?
            }
        } else {
            self.content.search(query).await?
        };
        self.l10n.annotate(&mut page.data);
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::types::ContentKind;

    /// Hits the live CurseForge API: `cargo test -p idea-core live_chinese_search -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_chinese_search() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(LauncherPaths::new(dir.path(), dir.path()), Arc::new(crate::events::NullSink));
        let search = |q: &str| ContentSearch {
            query: q.into(),
            kind: ContentKind::Mod,
            game_version: None,
            loader: None,
            index: None,
        };
        let page = core.search_content(search("機械動力")).await.unwrap();
        let names: Vec<_> = page.data.iter().map(|p| (p.slug.clone(), p.zh_name.clone())).collect();
        println!("{names:?}");
        assert_eq!(page.data[0].slug, "create");
        assert_eq!(page.data[0].zh_name.as_deref(), Some("機械動力"));
        let english = core.search_content(search("jei")).await.unwrap();
        assert!(english.data.iter().any(|p| p.zh_name.is_some()));
    }

    /// Reports built-in name entries whose slug CurseForge does not know.
    #[tokio::test]
    #[ignore]
    async fn live_builtin_slugs() {
        use futures::StreamExt;
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(LauncherPaths::new(dir.path(), dir.path()), Arc::new(crate::events::NullSink));
        let entries: Vec<[String; 3]> = serde_json::from_str(include_str!("l10n/names.json")).unwrap();
        let missing: Vec<String> = futures::stream::iter(entries)
            .map(|[slug, en, _]| {
                let core = core.clone();
                async move {
                    // Slug only first (an impossible name disables the fallback), then by name.
                    for (kind, name) in ContentKind::ALL.into_iter().map(|k| (k, "\u{1}")).chain(ContentKind::ALL.into_iter().map(|k| (k, en.as_str()))) {
                        let base = ContentSearch { query: String::new(), kind, game_version: None, loader: None, index: None };
                        if let Ok(Some(p)) = core.content.find_named(&base, &slug, name).await {
                            if p.slug == slug {
                                return None;
                            }
                            return Some(format!("{slug} -> {} ({})", p.slug, p.name));
                        }
                    }
                    Some(format!("{slug} -> NOT FOUND"))
                }
            })
            .buffer_unordered(6)
            .filter_map(|x| async move { x })
            .collect()
            .await;
        println!("{}", missing.join("\n"));
        assert!(missing.is_empty());
    }
}
