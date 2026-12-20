//! Instance groups. Each instance stores its group name in `instance.json`;
//! `instance-groups.json` keeps the order of groups, empty groups and whether
//! a group is collapsed in the UI.

use crate::instances::{InstanceRecord, InstanceService};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MAX_GROUP_NAME: usize = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstanceGroup {
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct GroupsFile {
    #[serde(default)]
    groups: Vec<InstanceGroup>,
}

/// Trims a group name and checks it; an empty name means "no group".
pub fn normalize_group_name(name: &str) -> Result<Option<String>> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(None);
    }
    if name.chars().count() > MAX_GROUP_NAME || name.chars().any(char::is_control) {
        bail!("分組名稱必須是 1–{MAX_GROUP_NAME} 個字，且不可包含控制字元");
    }
    Ok(Some(name.to_string()))
}

impl InstanceService {
    async fn read_groups_file(&self) -> GroupsFile {
        match tokio::fs::read_to_string(self.paths.instance_groups()).await {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => GroupsFile::default(),
        }
    }

    async fn write_groups_file(&self, file: &GroupsFile) -> Result<()> {
        crate::util::write_atomic(&self.paths.instance_groups(), &serde_json::to_vec_pretty(file)?).await
    }

    /// Every instance record with the path of its `instance.json`.
    pub(crate) async fn all_records(&self) -> Vec<(PathBuf, InstanceRecord)> {
        let Ok(mut entries) = tokio::fs::read_dir(self.paths.instances()).await else { return vec![] };
        let mut out = vec![];
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path().join("instance.json");
            let Ok(text) = tokio::fs::read_to_string(&path).await else { continue };
            if let Ok(record) = serde_json::from_str::<InstanceRecord>(&text) {
                out.push((path, record));
            }
        }
        out
    }

    /// Stored groups plus any group an instance names that the file does not
    /// know yet (appended by name). Call with `groups_lock` held.
    async fn read_all_groups(&self) -> GroupsFile {
        let mut file = self.read_groups_file().await;
        let mut extra: Vec<String> = self
            .all_records()
            .await
            .into_iter()
            .filter_map(|(_, r)| r.group)
            .filter(|g| !file.groups.iter().any(|known| &known.name == g))
            .collect();
        extra.sort_by_key(|g| g.to_lowercase());
        extra.dedup();
        file.groups.extend(extra.into_iter().map(|name| InstanceGroup { name, collapsed: false }));
        file
    }

    /// Groups in display order.
    pub async fn groups(&self) -> Vec<InstanceGroup> {
        let _guard = self.groups_lock.lock().await;
        self.read_all_groups().await.groups
    }

    /// Adds groups that do not exist yet (keeps the state of existing ones).
    pub async fn ensure_groups(&self, wanted: Vec<InstanceGroup>) -> Result<Vec<InstanceGroup>> {
        let _guard = self.groups_lock.lock().await;
        let mut file = self.read_all_groups().await;
        for group in wanted {
            let Some(name) = normalize_group_name(&group.name)? else { continue };
            if !file.groups.iter().any(|g| g.name == name) {
                file.groups.push(InstanceGroup { name, collapsed: group.collapsed });
            }
        }
        self.write_groups_file(&file).await?;
        Ok(file.groups)
    }

    pub async fn create_group(&self, name: &str) -> Result<Vec<InstanceGroup>> {
        let Some(name) = normalize_group_name(name)? else { bail!("請輸入分組名稱") };
        if self.groups().await.iter().any(|g| g.name == name) {
            bail!("已經有名為「{name}」的分組");
        }
        self.ensure_groups(vec![InstanceGroup { name, collapsed: false }]).await?;
        Ok(self.groups().await)
    }

    pub async fn rename_group(&self, old: &str, new: &str) -> Result<Vec<InstanceGroup>> {
        let Some(new) = normalize_group_name(new)? else { bail!("請輸入分組名稱") };
        if old == new {
            return Ok(self.groups().await);
        }
        let current = self.groups().await;
        if !current.iter().any(|g| g.name == old) {
            bail!("找不到分組「{old}」");
        }
        if current.iter().any(|g| g.name == new) {
            bail!("已經有名為「{new}」的分組");
        }
        let _guard = self.groups_lock.lock().await;
        let mut file = self.read_all_groups().await;
        for group in &mut file.groups {
            if group.name == old {
                group.name = new.clone();
            }
        }
        for (path, mut record) in self.all_records().await {
            if record.group.as_deref() == Some(old) {
                record.group = Some(new.clone());
                crate::util::write_atomic(&path, &serde_json::to_vec_pretty(&record)?).await?;
            }
        }
        self.write_groups_file(&file).await?;
        Ok(file.groups)
    }

    /// Removes a group; its instances become ungrouped (nothing is deleted).
    pub async fn delete_group(&self, name: &str) -> Result<Vec<InstanceGroup>> {
        {
            let _guard = self.groups_lock.lock().await;
            for (path, mut record) in self.all_records().await {
                if record.group.as_deref() == Some(name) {
                    record.group = None;
                    crate::util::write_atomic(&path, &serde_json::to_vec_pretty(&record)?).await?;
                }
            }
            let mut file = self.read_groups_file().await;
            file.groups.retain(|g| g.name != name);
            self.write_groups_file(&file).await?;
        }
        Ok(self.groups().await)
    }

    pub async fn set_group_collapsed(&self, name: &str, collapsed: bool) -> Result<Vec<InstanceGroup>> {
        let _guard = self.groups_lock.lock().await;
        let mut file = self.read_all_groups().await;
        for group in &mut file.groups {
            if group.name == name {
                group.collapsed = collapsed;
            }
        }
        self.write_groups_file(&file).await?;
        Ok(file.groups)
    }

    /// Moves an instance into `group` (`None` or empty = ungrouped).
    pub async fn set_instance_group(&self, id: &str, group: Option<&str>) -> Result<Vec<InstanceGroup>> {
        let group = match group {
            Some(g) => normalize_group_name(g)?,
            None => None,
        };
        {
            let _guard = self.groups_lock.lock().await;
            // Keep groups that only exist through instances when one empties.
            let file = self.read_all_groups().await;
            self.write_groups_file(&file).await?;
            let mut record = self.read_instance(id).await?;
            record.group = group.clone();
            crate::util::write_atomic(&self.instance_path(id)?.join("instance.json"), &serde_json::to_vec_pretty(&record)?)
                .await?;
        }
        if let Some(name) = group {
            self.ensure_groups(vec![InstanceGroup { name, collapsed: false }]).await?;
        }
        Ok(self.groups().await)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::auth::AccountManager;
    use crate::logs::Logs;
    use crate::paths::LauncherPaths;
    use std::sync::Arc;

    pub(crate) fn service(dir: &std::path::Path) -> InstanceService {
        let paths = LauncherPaths::new(dir.join("data"), dir.join("dl"));
        let sink: crate::events::SharedSink = Arc::new(crate::events::NullSink);
        let logs = Logs::new(sink.clone());
        let ms = Arc::new(crate::auth::microsoft::MicrosoftAuth::new(paths.microsoft_tokens()));
        let accounts = AccountManager::new(paths.accounts(), ms, None);
        InstanceService::new(paths, logs, sink, accounts)
    }

    async fn add_instance(svc: &InstanceService, id: &str, group: Option<&str>) {
        let dir = svc.paths.instances().join(id);
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let mut json = serde_json::json!({
            "id": id, "name": id, "version": "1.20.1", "gamePath": dir.to_string_lossy(), "minecraftVersion": "1.20.1"
        });
        if let Some(g) = group {
            json["group"] = g.into();
        }
        tokio::fs::write(dir.join("instance.json"), json.to_string()).await.unwrap();
    }

    #[test]
    fn names() {
        assert_eq!(normalize_group_name("  ").unwrap(), None);
        assert_eq!(normalize_group_name(" 模組包 ").unwrap().as_deref(), Some("模組包"));
        assert!(normalize_group_name("a\nb").is_err());
        assert!(normalize_group_name(&"x".repeat(61)).is_err());
    }

    #[tokio::test]
    async fn create_rename_assign_delete() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path());
        add_instance(&svc, "aaaa", Some("Old")).await;
        add_instance(&svc, "bbbb", None).await;
        assert_eq!(svc.groups().await, vec![InstanceGroup { name: "Old".into(), collapsed: false }]);
        svc.create_group("Empty").await.unwrap();
        assert!(svc.create_group("Empty").await.is_err());
        svc.set_group_collapsed("Old", true).await.unwrap();
        let groups = svc.rename_group("Old", "New").await.unwrap();
        assert_eq!(groups[0], InstanceGroup { name: "New".into(), collapsed: true });
        assert_eq!(svc.read_instance("aaaa").await.unwrap().group.as_deref(), Some("New"));
        svc.set_instance_group("bbbb", Some("Empty")).await.unwrap();
        assert_eq!(svc.read_instance("bbbb").await.unwrap().group.as_deref(), Some("Empty"));
        let groups = svc.delete_group("New").await.unwrap();
        assert_eq!(groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), vec!["Empty"]);
        assert_eq!(svc.read_instance("aaaa").await.unwrap().group, None);
        let summaries = svc.list().await;
        assert_eq!(summaries.iter().find(|s| s.id == "bbbb").unwrap().group.as_deref(), Some("Empty"));
    }
}
