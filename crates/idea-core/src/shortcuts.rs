//! Server shortcuts on the home page: a list the player edits, stored in
//! `server-shortcuts.json`. Each shortcut launches one instance and joins one
//! server, so the same instance can appear for several servers.
//!
//! Before this list existed, the home page showed every instance bound to a
//! server (`server` in instance.json). The first time the list is read and
//! the file does not exist yet, those bindings are copied into it once; after
//! that the file alone decides what the home page shows.

use crate::instances::InstanceService;
use crate::server::{format_address, parse_address, ServerBinding};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};

pub const MAX_SHORTCUT_NAME: usize = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerShortcut {
    pub id: String,
    pub instance_id: String,
    /// Shown instead of the address when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub address: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewServerShortcut {
    pub instance_id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub address: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ShortcutsFile {
    #[serde(default)]
    shortcuts: Vec<ServerShortcut>,
}

/// Trims a shortcut name and checks it; an empty name means "none".
pub fn normalize_shortcut_name(name: Option<&str>) -> Result<Option<String>> {
    let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else { return Ok(None) };
    if name.chars().count() > MAX_SHORTCUT_NAME {
        bail!("名稱最多 {MAX_SHORTCUT_NAME} 個字");
    }
    if name.chars().any(char::is_control) {
        bail!("名稱不能包含控制字元");
    }
    Ok(Some(name.to_string()))
}

/// Validates an address and returns it in the stored form.
pub fn normalize_shortcut_address(address: &str) -> Result<String> {
    let (host, port) = parse_address(address)?;
    Ok(format_address(&host, port))
}

/// Shortcuts for the old per-instance bindings, in the given order. Each
/// binding becomes one shortcut, whether or not it auto-joined: the old home
/// page listed them all.
pub fn shortcuts_from_bindings(bindings: Vec<(String, ServerBinding)>) -> Vec<ServerShortcut> {
    let mut out: Vec<ServerShortcut> = vec![];
    for (instance_id, binding) in bindings {
        let Ok(address) = normalize_shortcut_address(&binding.address) else { continue };
        if out.iter().any(|s| s.instance_id == instance_id && s.address == address) {
            continue;
        }
        out.push(ServerShortcut { id: uuid::Uuid::new_v4().to_string(), instance_id, name: None, address });
    }
    out
}

impl InstanceService {
    /// The stored list, created from the old bindings when the file is missing.
    /// Call with `shortcuts_lock` held.
    async fn read_shortcuts_file(&self) -> Result<ShortcutsFile> {
        match tokio::fs::read_to_string(self.paths.server_shortcuts()).await {
            Ok(text) => Ok(serde_json::from_str(&text).unwrap_or_default()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut records = self.all_records().await;
                records.sort_by(|a, b| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()));
                let bindings =
                    records.into_iter().filter_map(|(_, r)| r.server.clone().map(|server| (r.id, server))).collect();
                let file = ShortcutsFile { shortcuts: shortcuts_from_bindings(bindings) };
                self.write_shortcuts_file(&file).await?;
                Ok(file)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn write_shortcuts_file(&self, file: &ShortcutsFile) -> Result<()> {
        crate::util::write_atomic(&self.paths.server_shortcuts(), &serde_json::to_vec_pretty(file)?).await
    }

    /// Shortcuts whose instance still exists; shortcuts of deleted instances
    /// are dropped from the file.
    pub async fn server_shortcuts(&self) -> Result<Vec<ServerShortcut>> {
        let _guard = self.shortcuts_lock.lock().await;
        let mut file = self.read_shortcuts_file().await?;
        let ids: Vec<String> = self.all_records().await.into_iter().map(|(_, r)| r.id).collect();
        let before = file.shortcuts.len();
        file.shortcuts.retain(|s| ids.contains(&s.instance_id));
        if file.shortcuts.len() != before {
            self.write_shortcuts_file(&file).await?;
        }
        Ok(file.shortcuts)
    }

    pub async fn add_server_shortcut(&self, new: NewServerShortcut) -> Result<Vec<ServerShortcut>> {
        let address = normalize_shortcut_address(&new.address)?;
        let name = normalize_shortcut_name(new.name.as_deref())?;
        self.read_instance(&new.instance_id).await.map_err(|_| anyhow!("找不到這個遊戲實例"))?;
        {
            let _guard = self.shortcuts_lock.lock().await;
            let mut file = self.read_shortcuts_file().await?;
            if file.shortcuts.iter().any(|s| s.instance_id == new.instance_id && s.address == address) {
                bail!("已經有這個實例與伺服器的捷徑");
            }
            file.shortcuts.push(ServerShortcut {
                id: uuid::Uuid::new_v4().to_string(),
                instance_id: new.instance_id,
                name,
                address,
            });
            self.write_shortcuts_file(&file).await?;
        }
        self.server_shortcuts().await
    }

    /// Removes only the shortcut; the instance and its files are untouched.
    pub async fn remove_server_shortcut(&self, id: &str) -> Result<Vec<ServerShortcut>> {
        {
            let _guard = self.shortcuts_lock.lock().await;
            let mut file = self.read_shortcuts_file().await?;
            file.shortcuts.retain(|s| s.id != id);
            self.write_shortcuts_file(&file).await?;
        }
        self.server_shortcuts().await
    }

    /// Adds a shortcut for a binding made on the instance's 伺服器 tab, unless
    /// one for the same instance and server exists.
    pub(crate) async fn ensure_server_shortcut(&self, instance_id: &str, address: &str) -> Result<()> {
        let _guard = self.shortcuts_lock.lock().await;
        let mut file = self.read_shortcuts_file().await?;
        if file.shortcuts.iter().any(|s| s.instance_id == instance_id && s.address == address) {
            return Ok(());
        }
        file.shortcuts.push(ServerShortcut {
            id: uuid::Uuid::new_v4().to_string(),
            instance_id: instance_id.to_string(),
            name: None,
            address: address.to_string(),
        });
        self.write_shortcuts_file(&file).await
    }

    /// Starts the shortcut's instance and joins its server.
    pub async fn launch_server_shortcut(&self, id: &str) -> Result<()> {
        let shortcut = {
            let _guard = self.shortcuts_lock.lock().await;
            self.read_shortcuts_file().await?.shortcuts.into_iter().find(|s| s.id == id)
        };
        let shortcut = shortcut.ok_or_else(|| anyhow!("找不到這個伺服器捷徑"))?;
        let join = ServerBinding { address: shortcut.address, auto_join: true };
        self.launch_joining(&shortcut.instance_id, Some(join)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups::tests::service;

    async fn add_instance(svc: &InstanceService, id: &str, name: &str, server: Option<&str>) {
        let dir = svc.paths.instances().join(id);
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let mut json = serde_json::json!({
            "id": id, "name": name, "version": "1.20.1", "gamePath": dir.to_string_lossy(), "minecraftVersion": "1.20.1"
        });
        if let Some(address) = server {
            json["server"] = serde_json::json!({ "address": address, "autoJoin": false });
        }
        tokio::fs::write(dir.join("instance.json"), json.to_string()).await.unwrap();
    }

    #[test]
    fn names_and_addresses() {
        assert_eq!(normalize_shortcut_name(None).unwrap(), None);
        assert_eq!(normalize_shortcut_name(Some("  ")).unwrap(), None);
        assert_eq!(normalize_shortcut_name(Some(" 生存服 ")).unwrap().as_deref(), Some("生存服"));
        assert!(normalize_shortcut_name(Some("a\tb")).is_err());
        assert!(normalize_shortcut_name(Some(&"x".repeat(61))).is_err());
        assert_eq!(normalize_shortcut_address(" Play.Example.com:25566 ").unwrap(), "play.example.com:25566");
        assert!(normalize_shortcut_address("").is_err());
        assert!(normalize_shortcut_address("host:0").is_err());
    }

    #[test]
    fn bindings_become_shortcuts_once_each() {
        let binding = |a: &str| ServerBinding { address: a.into(), auto_join: true };
        let out = shortcuts_from_bindings(vec![
            ("a".into(), binding("mc.example.com")),
            ("a".into(), binding("MC.example.com")),
            ("b".into(), binding("bad address")),
            ("c".into(), binding("mc.example.com")),
        ]);
        let pairs: Vec<_> = out.iter().map(|s| (s.instance_id.as_str(), s.address.as_str())).collect();
        assert_eq!(pairs, [("a", "mc.example.com"), ("c", "mc.example.com")]);
        assert_ne!(out[0].id, out[1].id);
    }

    #[tokio::test]
    async fn migrates_once_then_edits_list() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path());
        add_instance(&svc, "b", "Beta", Some("b.example.com")).await;
        add_instance(&svc, "a", "Alpha", Some("a.example.com:25570")).await;
        add_instance(&svc, "c", "Gamma", None).await;

        let list = svc.server_shortcuts().await.unwrap();
        let pairs: Vec<_> = list.iter().map(|s| (s.instance_id.clone(), s.address.clone())).collect();
        assert_eq!(pairs, [("a".to_string(), "a.example.com:25570".to_string()), ("b".into(), "b.example.com".into())]);

        // Removing every migrated shortcut must not bring them back.
        for s in &list {
            svc.remove_server_shortcut(&s.id).await.unwrap();
        }
        assert!(svc.server_shortcuts().await.unwrap().is_empty());
        assert!(svc.read_instance("a").await.unwrap().server.is_some(), "removing a shortcut keeps the binding");

        // The same instance can have several servers.
        let add = |instance: &str, address: &str, name: Option<&str>| NewServerShortcut {
            instance_id: instance.into(),
            name: name.map(String::from),
            address: address.into(),
        };
        svc.add_server_shortcut(add("c", "one.example.com", Some("一號服"))).await.unwrap();
        let list = svc.add_server_shortcut(add("c", "two.example.com", None)).await.unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name.as_deref(), Some("一號服"));
        assert!(svc.add_server_shortcut(add("c", "ONE.example.com", None)).await.is_err(), "duplicate");
        assert!(svc.add_server_shortcut(add("missing", "x.example.com", None)).await.is_err());
        assert!(svc.add_server_shortcut(add("c", "bad host!", None)).await.is_err());

        // Binding on the instance tab adds a shortcut unless one exists.
        svc.set_server("a", Some(ServerBinding { address: "new.example.com".into(), auto_join: true })).await.unwrap();
        svc.set_server("c", Some(ServerBinding { address: "two.example.com".into(), auto_join: true })).await.unwrap();
        assert_eq!(svc.server_shortcuts().await.unwrap().len(), 3);

        // Shortcuts of a deleted instance disappear.
        tokio::fs::remove_dir_all(svc.paths.instances().join("c")).await.unwrap();
        let list = svc.server_shortcuts().await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].address, "new.example.com");
    }
}
