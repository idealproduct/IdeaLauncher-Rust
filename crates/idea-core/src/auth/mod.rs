pub mod microsoft;
pub mod secret;

use anyhow::{anyhow, bail, Result};
use futures::future::{BoxFuture, FutureExt, Shared};
use microsoft::{MicrosoftAuth, MinecraftAccount};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    pub xbox_xuid: String,
    pub username: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    pub expires_at: i64,
    pub is_expired: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AccountsFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected: Option<String>,
    #[serde(default)]
    accounts: Vec<MinecraftAccount>,
}

fn normalize_account(value: &Value) -> Option<MinecraftAccount> {
    let obj = value.as_object()?;
    obj.get("id")?.as_str()?;
    obj.get("username")?.as_str()?;
    let mut value = value.clone();
    let map = value.as_object_mut()?;
    let xuid = map
        .get("xboxXuid")
        .or_else(|| map.get("xuid"))
        .or_else(|| map.get("id"))
        .cloned()?;
    map.insert("xboxXuid".into(), xuid);
    map.entry("minecraftAccessToken").or_insert(Value::String(String::new()));
    map.entry("expiresIn").or_insert(Value::from(0));
    serde_json::from_value(value).ok()
}

type Renewal = Shared<BoxFuture<'static, Result<MinecraftAccount, String>>>;
pub type Renewer = Arc<dyn Fn(MinecraftAccount) -> BoxFuture<'static, Result<MinecraftAccount>> + Send + Sync>;

/// Persisted account list (port of `AccountManager.ts`).
#[derive(Clone)]
pub struct AccountManager {
    file: PathBuf,
    data: Arc<Mutex<AccountsFile>>,
    refreshing: Arc<Mutex<HashMap<String, Renewal>>>,
    renew: Renewer,
    pub microsoft: Arc<MicrosoftAuth>,
}

impl AccountManager {
    pub fn new(file: PathBuf, microsoft: Arc<MicrosoftAuth>, renew: Option<Renewer>) -> Self {
        let renew = renew.unwrap_or_else(|| {
            let ms = microsoft.clone();
            Arc::new(move |account: MinecraftAccount| {
                let ms = ms.clone();
                async move { ms.refresh(&account).await }.boxed()
            })
        });
        let manager = Self {
            file,
            data: Arc::default(),
            refreshing: Arc::default(),
            renew,
            microsoft,
        };
        manager.load();
        manager
    }

    fn load(&self) {
        let parsed: Value = std::fs::read(&self.file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        let accounts: Vec<MinecraftAccount> = parsed
            .get("accounts")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(normalize_account).collect())
            .unwrap_or_default();
        let mut selected = parsed.get("selected").and_then(Value::as_str).map(String::from);
        if !accounts.iter().any(|a| Some(&a.xbox_xuid) == selected.as_ref()) {
            selected = None;
        }
        *self.data.lock().unwrap() = AccountsFile { selected, accounts };
        let _ = self.save();
    }

    fn save(&self) -> Result<()> {
        let data = self.data.lock().unwrap().clone();
        if let Some(parent) = self.file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&self.file, serde_json::to_vec_pretty(&data)?)?;
        Ok(())
    }

    pub fn accounts(&self) -> Vec<AccountSummary> {
        let now = crate::util::now_ms();
        self.data
            .lock()
            .unwrap()
            .accounts
            .iter()
            .map(|a| AccountSummary {
                xbox_xuid: a.xbox_xuid.clone(),
                username: a.username.clone(),
                avatar: a.avatar.clone(),
                expires_at: a.expires_at.unwrap_or(0),
                is_expired: a.expires_at.map_or(true, |e| e <= now),
            })
            .collect()
    }

    pub fn selected_id(&self) -> Option<String> {
        self.data.lock().unwrap().selected.clone()
    }

    pub fn set_selected(&self, xuid: &str) -> Result<Vec<AccountSummary>> {
        {
            let mut data = self.data.lock().unwrap();
            if !data.accounts.iter().any(|a| a.xbox_xuid == xuid) {
                bail!("Account not found");
            }
            data.selected = Some(xuid.to_string());
        }
        self.save()?;
        Ok(self.accounts())
    }

    pub async fn remove(&self, xuid: &str) -> Result<Vec<AccountSummary>> {
        let removed: Vec<MinecraftAccount> = {
            let mut data = self.data.lock().unwrap();
            let (removed, kept) = data.accounts.drain(..).partition(|a| a.xbox_xuid == xuid);
            data.accounts = kept;
            if data.selected.as_deref() == Some(xuid) {
                data.selected = data.accounts.first().map(|a| a.xbox_xuid.clone());
            }
            removed
        };
        for account in removed {
            if let Some(home) = &account.microsoft_home_account_id {
                let _ = self.microsoft.forget(home).await;
            }
        }
        self.save()?;
        Ok(self.accounts())
    }

    pub fn selected(&self) -> Option<MinecraftAccount> {
        let data = self.data.lock().unwrap();
        data.accounts.iter().find(|a| Some(&a.xbox_xuid) == data.selected.as_ref()).cloned()
    }

    /// Returns the selected account, renewing it when it expires within 2 minutes.
    pub async fn valid_selected(&self) -> Result<Option<MinecraftAccount>> {
        let Some(account) = self.selected() else { return Ok(None) };
        if account.expires_at.map_or(false, |e| e > crate::util::now_ms() + 120_000) {
            return Ok(Some(account));
        }
        let pending = {
            let mut refreshing = self.refreshing.lock().unwrap();
            refreshing
                .entry(account.id.clone())
                .or_insert_with(|| {
                    let renew = self.renew.clone();
                    let this = self.clone();
                    let original = account.clone();
                    async move {
                        let result = renew(original.clone()).await;
                        this.refreshing.lock().unwrap().remove(&original.id);
                        let renewed = result.map_err(|e| e.to_string())?;
                        {
                            let mut data = this.data.lock().unwrap();
                            let index = data
                                .accounts
                                .iter()
                                .position(|a| a.id == original.id)
                                .ok_or_else(|| "Account was removed during renewal".to_string())?;
                            data.accounts[index] = renewed.clone();
                        }
                        this.save().map_err(|e| e.to_string())?;
                        Ok(renewed)
                    }
                    .boxed()
                    .shared()
                })
                .clone()
        };
        pending.await.map(Some).map_err(|e| anyhow!(e))
    }

    pub fn add(&self, mut account: MinecraftAccount) -> Result<()> {
        if account.id.is_empty() || account.username.is_empty() {
            bail!("Invalid account data");
        }
        if account.xbox_xuid.is_empty() {
            account.xbox_xuid = account.id.clone();
        }
        account.expires_at.get_or_insert(crate::util::now_ms() + account.expires_in * 1000);
        {
            let mut data = self.data.lock().unwrap();
            match data.accounts.iter().position(|a| a.xbox_xuid == account.xbox_xuid) {
                Some(index) => data.accounts[index] = account.clone(),
                None => data.accounts.push(account.clone()),
            }
            data.selected = Some(account.xbox_xuid.clone());
        }
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn account(id: &str, expires_at: i64) -> MinecraftAccount {
        MinecraftAccount {
            id: id.into(),
            username: format!("user-{id}"),
            minecraft_access_token: "tok".into(),
            expires_in: 100,
            expires_at: Some(expires_at),
            xbox_xuid: format!("x{id}"),
            xbox_uhs: "u".into(),
            avatar: None,
            microsoft_home_account_id: Some("h".into()),
        }
    }

    #[tokio::test]
    async fn manages_selection_and_shares_renewal() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let renew: Renewer = Arc::new(move |mut a: MinecraftAccount| {
            counter.fetch_add(1, Ordering::SeqCst);
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                a.minecraft_access_token = "new".into();
                a.expires_at = Some(crate::util::now_ms() + 3_600_000);
                Ok(a)
            }
            .boxed()
        });
        let ms = Arc::new(MicrosoftAuth::new(dir.path().join("t.enc")));
        let manager = AccountManager::new(dir.path().join("accounts.json"), ms.clone(), Some(renew.clone()));
        manager.add(account("1", 0)).unwrap();
        manager.add(account("2", crate::util::now_ms() + 3_600_000)).unwrap();
        assert_eq!(manager.selected_id().as_deref(), Some("x2"));
        manager.set_selected("x1").unwrap();
        assert!(manager.set_selected("nope").is_err());

        let (a, b) = tokio::join!(manager.valid_selected(), manager.valid_selected());
        assert_eq!(a.unwrap().unwrap().minecraft_access_token, "new");
        assert_eq!(b.unwrap().unwrap().minecraft_access_token, "new");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let reloaded = AccountManager::new(dir.path().join("accounts.json"), ms, Some(renew));
        assert_eq!(reloaded.accounts().len(), 2);
        assert_eq!(reloaded.selected_id().as_deref(), Some("x1"));
        let left = reloaded.remove("x1").await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(reloaded.selected_id().as_deref(), Some("x2"));
    }

    #[test]
    fn normalizes_legacy_records() {
        let legacy = serde_json::json!({"id": "abc", "username": "Steve", "xuid": "123", "minecraftAccessToken": "t", "expiresIn": 10});
        assert_eq!(normalize_account(&legacy).unwrap().xbox_xuid, "123");
        assert!(normalize_account(&serde_json::json!({"username": "x"})).is_none());
    }
}
