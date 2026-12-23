//! Instance management, installation and launching (port of `installer/version.ts`).

use crate::auth::AccountManager;
use crate::events::{emit, names, SharedSink};
use crate::installer::{self, forge, InstallCtx, LogFn};
use crate::launch::{self, GameProfile, LaunchOptions};
use crate::launcher::{
    normalize_gpu_adapter, resolve_launch_settings, validate_launch_settings, GlobalSettings, LaunchSettings, Loader,
    SettingKey, SETTING_KEYS,
};
use crate::logs::{LogLevel, Logs};
use crate::paths::LauncherPaths;
use crate::process::ProcessManager;
use crate::version::{self, MinecraftVersion};
use anyhow::{anyhow, bail, Context, Result};
use futures::future::BoxFuture;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncBufReadExt;
use tokio_util::sync::CancellationToken;

pub const LAUNCHER_NAME: &str = "IdeaLauncher";

fn default_min() -> i64 {
    1024
}
fn default_max() -> i64 {
    4096
}
fn default_java() -> u32 {
    8
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstanceRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub minecraft_version: String,
    pub version: String,
    #[serde(default)]
    pub loader: Loader,
    pub game_path: String,
    #[serde(default = "default_min")]
    pub min_memory: i64,
    #[serde(default = "default_max")]
    pub max_memory: i64,
    #[serde(default)]
    pub jvm_args: Vec<String>,
    #[serde(default = "default_java")]
    pub java_major_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java_path_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_adapter: Option<String>,
    #[serde(default)]
    pub offline_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_username: Option<String>,
    #[serde(default)]
    pub inherited_settings: Vec<SettingKey>,
    /// Name of the instance group shown in the UI; `None` is ungrouped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Server shortcut: the multiplayer server this instance is bound to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<crate::server::ServerBinding>,
    /// Unknown fields are preserved on rewrite.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl InstanceRecord {
    pub fn launch_settings(&self) -> LaunchSettings {
        LaunchSettings {
            min_memory: self.min_memory,
            max_memory: self.max_memory,
            jvm_args: self.jvm_args.clone(),
            java_path_override: self.java_path_override.clone(),
            gpu_adapter: self.gpu_adapter.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstanceSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub id: String,
    pub name: String,
    pub minecraft_version: String,
    pub loader: Loader,
    pub min_memory: i64,
    pub max_memory: i64,
    pub jvm_args: Vec<String>,
    pub java_major_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java_path_override: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_adapter: Option<String>,
    pub offline_mode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offline_username: Option<String>,
    pub inherited_settings: Vec<SettingKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<crate::server::ServerBinding>,
}

impl InstanceSummary {
    pub fn from_record(record: &InstanceRecord, icon: Option<String>) -> Self {
        Self {
            icon,
            id: record.id.clone(),
            name: record.name.clone(),
            minecraft_version: record.minecraft_version.clone(),
            loader: record.loader,
            min_memory: record.min_memory,
            max_memory: record.max_memory,
            jvm_args: record.jvm_args.clone(),
            java_major_version: record.java_major_version,
            java_path_override: record.java_path_override.clone(),
            gpu_adapter: record.gpu_adapter.as_deref().and_then(normalize_gpu_adapter),
            offline_mode: record.offline_mode,
            offline_username: record.offline_username.clone(),
            inherited_settings: record.inherited_settings.clone(),
            group: record.group.clone(),
            server: record.server.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstancePayload {
    pub id: String,
    pub name: String,
    pub min_memory: i64,
    pub max_memory: i64,
    pub jvm_args: Vec<String>,
    #[serde(default)]
    pub java_path_override: Option<String>,
    #[serde(default)]
    pub gpu_adapter: Option<String>,
    pub offline_mode: bool,
    #[serde(default)]
    pub offline_username: Option<String>,
    #[serde(default)]
    pub inherited_settings: Vec<SettingKey>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateInstancePayload {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub loader: Option<Loader>,
    #[serde(default)]
    pub loader_version: Option<String>,
}

static INSTANCE_ID: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^[a-f0-9-]+$").unwrap());
static OFFLINE_NAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[A-Za-z0-9_]{3,16}$").unwrap());

pub fn validate_offline_username(name: &str) -> Result<()> {
    if !OFFLINE_NAME.is_match(name) {
        bail!("離線玩家名稱必須是 3-16 個英數字或底線");
    }
    Ok(())
}

pub fn offline_username(instance: &InstanceRecord) -> Result<String> {
    if let Some(name) = instance.offline_username.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        validate_offline_username(name)?;
        return Ok(name.to_string());
    }
    let fallback: String = instance
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(16)
        .collect();
    Ok(if fallback.len() >= 3 { fallback } else { "Player".into() })
}

/// Strips log4j XML wrappers from Minecraft output.
pub fn normalize_log_output(output: &str) -> String {
    static TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"</?log4j:[^>]+>").unwrap());
    let cleaned = TAG.replace_all(output, "");
    cleaned
        .replace("<![CDATA[", "")
        .replace("]]>", "")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

const OUTPUT_TAIL: usize = 2000;

/// Level of a log4j XML event line (`<log4j:Event ... level="WARN">`).
fn log4j_event_level(line: &str) -> Option<LogLevel> {
    static LEVEL: Lazy<Regex> = Lazy::new(|| Regex::new(r#"<log4j:Event[^>]*level="(\w+)""#).unwrap());
    LEVEL.captures(line).map(|c| match &c[1] {
        "ERROR" | "FATAL" => LogLevel::Error,
        "WARN" => LogLevel::Warn,
        _ => LogLevel::Info,
    })
}

/// Level of a game output line: `[time] [thread/LEVEL]` prefixes decide,
/// stack trace lines keep the level of the message they belong to, and plain
/// lines take the level of the current log4j XML event (or info).
pub fn game_line_level(text: &str, previous: LogLevel, event: Option<LogLevel>) -> LogLevel {
    static PREFIX: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^\[[^\]]*\] \[[^\]]*/(ERROR|FATAL|WARN|INFO|DEBUG|TRACE)\]").unwrap());
    static EXCEPTION: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^(?:Exception in thread .*|(?:[\w$]+\.)+[\w$]*(?:Exception|Error)(?::.*)?)$").unwrap());
    if let Some(caps) = PREFIX.captures(text) {
        return match &caps[1] {
            "ERROR" | "FATAL" => LogLevel::Error,
            "WARN" => LogLevel::Warn,
            _ => LogLevel::Info,
        };
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with("at ") || trimmed.starts_with("Caused by:") || trimmed.starts_with("... ") {
        return previous;
    }
    if text.contains("---- Minecraft Crash Report ----") {
        return LogLevel::Error;
    }
    if EXCEPTION.is_match(trimmed) {
        return if previous == LogLevel::Info { LogLevel::Warn } else { previous };
    }
    event.unwrap_or(LogLevel::Info)
}

/// Persists global launch settings.
pub struct GlobalSettingsStore {
    path: PathBuf,
    lock: tokio::sync::Mutex<()>,
}

impl GlobalSettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path, lock: tokio::sync::Mutex::new(()) }
    }

    pub async fn read(&self) -> Result<GlobalSettings> {
        let text = match tokio::fs::read_to_string(&self.path).await {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(GlobalSettings::default()),
            Err(e) => return Err(anyhow!("無法讀取全域設定，請檢查設定檔：{e}")),
        };
        let mut merged = serde_json::to_value(GlobalSettings::default())?;
        let stored: Value = serde_json::from_str(&text).map_err(|_| anyhow!("無法讀取全域設定，請檢查設定檔"))?;
        if let (Some(target), Some(source)) = (merged.as_object_mut(), stored.as_object()) {
            for (k, v) in source {
                target.insert(k.clone(), v.clone());
            }
        }
        let settings: GlobalSettings =
            serde_json::from_value(merged).map_err(|_| anyhow!("無法讀取全域設定，請檢查設定檔"))?;
        validate_launch_settings(&settings.launch)?;
        Ok(settings)
    }

    pub async fn save(&self, settings: GlobalSettings) -> Result<GlobalSettings> {
        validate_launch_settings(&settings.launch)?;
        let mut forced = vec![];
        for key in settings.forced_settings {
            if !forced.contains(&key) {
                forced.push(key);
            }
        }
        let normalized = GlobalSettings {
            launch: LaunchSettings {
                min_memory: settings.launch.min_memory,
                max_memory: settings.launch.max_memory,
                jvm_args: settings
                    .launch
                    .jvm_args
                    .iter()
                    .map(|a| a.trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect(),
                java_path_override: settings
                    .launch
                    .java_path_override
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty()),
                gpu_adapter: settings.launch.gpu_adapter.map(|g| g.to_uppercase()),
            },
            forced_settings: forced,
        };
        let _guard = self.lock.lock().await;
        crate::util::write_atomic(&self.path, &serde_json::to_vec_pretty(&normalized)?).await?;
        Ok(normalized)
    }
}

pub type BeforeCommit = Box<dyn FnOnce(InstanceRecord) -> BoxFuture<'static, Result<InstanceRecord>> + Send>;
pub type ProgressFn = Arc<dyn Fn(f64) + Send + Sync>;

#[derive(Clone)]
pub struct InstanceService {
    pub paths: LauncherPaths,
    pub logs: Logs,
    pub sink: SharedSink,
    pub processes: ProcessManager,
    pub accounts: AccountManager,
    pub settings: Arc<GlobalSettingsStore>,
    content_locks: Arc<Mutex<HashSet<String>>>,
    /// Last lines the game printed, per instance, for crash diagnosis.
    output: Arc<Mutex<std::collections::HashMap<String, std::collections::VecDeque<String>>>>,
    pub(crate) groups_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) shortcuts_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) save_jobs: crate::saves::SaveJobs,
    pub playtime: crate::playtime::Playtime,
}

impl InstanceService {
    pub fn new(paths: LauncherPaths, logs: Logs, sink: SharedSink, accounts: AccountManager) -> Self {
        let state_logs = logs.clone();
        let state_sink = sink.clone();
        let playtime = crate::playtime::Playtime::new(paths.clone());
        let state_playtime = playtime.clone();
        let processes = ProcessManager::new(Arc::new(move |state| {
            let message = state.error.clone().unwrap_or_else(|| {
                format!(
                    "程序狀態：{}{}",
                    serde_json::to_value(state.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
                    state.pid.map(|p| format!(" · PID {p}")).unwrap_or_default()
                )
            });
            let level = if state.status == crate::launcher::ProcessStatus::Failed { LogLevel::Error } else { LogLevel::Info };
            state_logs.write(message, "實例程序", level, Some(&state.instance_id));
            state_playtime.on_process_state(&state);
            emit(state_sink.as_ref(), names::PROCESS_STATE, &state);
        }));
        let settings = Arc::new(GlobalSettingsStore::new(paths.global_settings()));
        Self { paths, logs, sink, processes, accounts, settings, content_locks: Arc::default(), output: Arc::default(), groups_lock: Arc::default(), shortcuts_lock: Arc::default(), save_jobs: Default::default(), playtime }
    }

    pub async fn playtime_stats(&self) -> Result<crate::playtime::PlaytimeStats> {
        let names = self.all_records().await.into_iter().map(|(_, r)| (r.id, r.name)).collect();
        let playtime = self.playtime.clone();
        tokio::task::spawn_blocking(move || playtime.stats(&names)).await?
    }

    pub fn minecraft_root(&self) -> PathBuf {
        self.paths.minecraft_root()
    }

    pub fn instance_path(&self, id: &str) -> Result<PathBuf> {
        if !INSTANCE_ID.is_match(id) {
            bail!("Invalid instance id");
        }
        Ok(self.paths.instances().join(id))
    }

    fn instance_log(&self, id: &str, name: &str, message: impl AsRef<str>) {
        self.logs.write(message, name, LogLevel::Info, Some(id));
    }

    pub async fn read_instance(&self, id: &str) -> Result<InstanceRecord> {
        let path = self.instance_path(id)?.join("instance.json");
        let text = tokio::fs::read_to_string(&path).await.context("找不到實例設定")?;
        let mut record: InstanceRecord =
            serde_json::from_str(&text).map_err(|_| anyhow!("Instance configuration is invalid"))?;
        if record.id != id || record.game_path.is_empty() || record.version.is_empty() || record.name.is_empty() {
            bail!("Instance configuration is invalid");
        }
        record.gpu_adapter = record.gpu_adapter.as_deref().and_then(normalize_gpu_adapter);
        // Instances always live in their own folder; a stored path from before
        // the data folder moved must not send the game back to the old place.
        record.game_path = self.instance_path(id)?.to_string_lossy().into_owned();
        Ok(record)
    }

    pub async fn list(&self) -> Vec<InstanceSummary> {
        let dir = self.paths.instances();
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else { return vec![] };
        let mut out = vec![];
        while let Ok(Some(entry)) = entries.next_entry().await {
            if !entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let Ok(text) = tokio::fs::read_to_string(entry.path().join("instance.json")).await else { continue };
            let Ok(record) = serde_json::from_str::<InstanceRecord>(&text) else { continue };
            let icon = crate::images::saved_icon(record.icon.as_deref())
                .or_else(|| crate::images::local_instance_icon(&entry.path()));
            out.push(InstanceSummary::from_record(&record, icon));
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }

    pub async fn update(&self, payload: UpdateInstancePayload) -> Result<InstanceSummary> {
        if payload.name.trim().is_empty() {
            bail!("Instance name is required");
        }
        if let Some(gpu) = &payload.gpu_adapter {
            if normalize_gpu_adapter(gpu).is_none() {
                bail!("GPU adapter is invalid");
            }
        }
        let settings = LaunchSettings {
            min_memory: payload.min_memory,
            max_memory: payload.max_memory,
            jvm_args: payload.jvm_args.clone(),
            java_path_override: payload.java_path_override.clone(),
            gpu_adapter: payload.gpu_adapter.as_deref().and_then(normalize_gpu_adapter),
        };
        validate_launch_settings(&settings)?;
        let mut record = self.read_instance(&payload.id).await?;
        record.name = payload.name.trim().to_string();
        record.min_memory = payload.min_memory;
        record.max_memory = payload.max_memory;
        record.jvm_args = payload.jvm_args.iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect();
        record.java_path_override = payload.java_path_override.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        record.gpu_adapter = settings.gpu_adapter;
        record.offline_mode = payload.offline_mode;
        record.offline_username = payload.offline_username.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        let mut inherited = vec![];
        for key in payload.inherited_settings {
            if !inherited.contains(&key) {
                inherited.push(key);
            }
        }
        record.inherited_settings = inherited;
        if let Some(name) = &record.offline_username {
            validate_offline_username(name)?;
        }
        crate::util::write_atomic(
            &self.instance_path(&record.id)?.join("instance.json"),
            &serde_json::to_vec_pretty(&record)?,
        )
        .await?;
        Ok(InstanceSummary::from_record(&record, None))
    }

    /// Binds the instance to a server, or unbinds it with `None`.
    pub async fn set_server(
        &self,
        id: &str,
        server: Option<crate::server::ServerBinding>,
    ) -> Result<InstanceSummary> {
        let server = server.map(|s| s.normalized()).transpose()?;
        // No content lock: the binding only matters at the next launch, so it
        // can change while the game runs.
        let mut record = self.read_instance(id).await?;
        record.server = server;
        crate::util::write_atomic(&self.instance_path(id)?.join("instance.json"), &serde_json::to_vec_pretty(&record)?)
            .await?;
        // Keep the old flow: binding a server also puts it on the home page.
        if let Some(server) = &record.server {
            self.ensure_server_shortcut(id, &server.address).await?;
        }
        Ok(InstanceSummary::from_record(&record, None))
    }

    pub async fn delete(&self, id: &str, delete_files: bool) -> Result<()> {
        self.with_content_lock(id, |instance| async move {
            if delete_files {
                tokio::fs::remove_dir_all(self.instance_path(&instance.id)?).await?;
            }
            Ok(())
        })
        .await
    }

    /// Hashes every game file of the instance and downloads what is missing
    /// or damaged.
    pub async fn verify(&self, id: &str) -> Result<crate::integrity::VerifyReport> {
        self.with_content_lock(id, |instance| async move {
            let logs = self.logs.clone();
            let (log_id, log_name) = (instance.id.clone(), instance.name.clone());
            let log: LogFn = Arc::new(move |m: String| logs.write(m, &log_name, LogLevel::Info, Some(&log_id)));
            self.instance_log(&instance.id, &instance.name, "開始驗證遊戲檔案");
            let version = version::resolve_version(&self.minecraft_root(), &instance.version).await?;
            let ctx = InstallCtx::new(CancellationToken::new(), crate::concurrency::recommended_concurrency(), log);
            let report = crate::integrity::verify_and_repair(&version, crate::integrity::Depth::Full, &ctx).await?;
            self.instance_log(
                &instance.id,
                &instance.name,
                format!("驗證完成：檢查 {} 個檔案，修復 {} 個", report.checked, report.repaired),
            );
            Ok(report)
        })
        .await
    }

    /// Opens (creating it when needed) `mods`, `resourcepacks` or `shaderpacks`.
    pub async fn open_content_directory(&self, id: &str, folder: &str) -> Result<()> {
        if !["mods", "resourcepacks", "shaderpacks"].contains(&folder) {
            bail!("資料夾不正確");
        }
        self.read_instance(id).await?;
        let path = self.instance_path(id)?.join(folder);
        tokio::fs::create_dir_all(&path).await?;
        crate::util::open_path(&path)
    }

    pub async fn open_directory(&self, id: &str) -> Result<()> {
        self.read_instance(id).await?;
        crate::util::open_path(&self.instance_path(id)?)
    }

    /// Runs `task` while holding the instance's content lock.
    pub async fn with_content_lock<T, F, Fut>(&self, id: &str, task: F) -> Result<T>
    where
        F: FnOnce(InstanceRecord) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let path = self.instance_path(id)?;
        {
            let mut locks = self.content_locks.lock().unwrap();
            if locks.contains(id) {
                bail!("Another content installation is in progress");
            }
            if self.processes.is_active(id) {
                bail!("Stop the game before installing content");
            }
            locks.insert(id.to_string());
        }
        let result = async {
            let instance = self.read_instance(id).await?;
            let same = std::fs::canonicalize(&instance.game_path).ok() == std::fs::canonicalize(&path).ok();
            if !same {
                bail!("Instance directory is invalid");
            }
            task(instance).await
        }
        .await;
        self.content_locks.lock().unwrap().remove(id);
        result
    }

    pub(crate) fn is_locked(&self, id: &str) -> bool {
        self.content_locks.lock().unwrap().contains(id)
    }

    // ------------------------------------------------------------ install --

    /// Creates and installs a new instance. Removes everything on failure.
    pub async fn create(
        &self,
        payload: CreateInstancePayload,
        cancel: CancellationToken,
        concurrency: usize,
        before_commit: Option<BeforeCommit>,
        on_progress: Option<ProgressFn>,
    ) -> Result<InstanceRecord> {
        let name = payload.name.trim().to_string();
        if name.is_empty() || payload.version.is_empty() {
            bail!("Instance name and Minecraft version are required");
        }
        let loader = payload.loader.unwrap_or_default();
        let list = version::get_version_list(Some(&cancel)).await?;
        let mc = list
            .versions
            .into_iter()
            .find(|v| v.id == payload.version)
            .ok_or_else(|| anyhow!("The selected Minecraft version no longer exists"))?;
        if loader != Loader::Vanilla && mc.kind != "release" {
            bail!("Forge, Fabric, and NeoForge can only be installed on release versions");
        }
        let id = uuid::Uuid::new_v4().to_string();
        let game_path = self.paths.instances().join(&id);
        let mut instance = InstanceRecord {
            icon: None,
            id: id.clone(),
            name: name.clone(),
            minecraft_version: mc.id.clone(),
            version: mc.id.clone(),
            loader,
            game_path: game_path.to_string_lossy().into_owned(),
            min_memory: 1024,
            max_memory: 4096,
            jvm_args: vec![],
            java_major_version: 8,
            java_path_override: None,
            gpu_adapter: None,
            offline_mode: false,
            offline_username: None,
            inherited_settings: SETTING_KEYS.to_vec(),
            group: None,
            server: None,
            extra: Map::new(),
        };
        self.instance_log(&id, &name, format!("開始安裝 Instance：{name} ({})", mc.id));
        tokio::fs::create_dir_all(&game_path).await?;
        let result = self
            .install_into(&mut instance, &mc, payload.loader_version.as_deref(), &cancel, concurrency, before_commit, on_progress)
            .await;
        if result.is_err() {
            let _ = tokio::fs::remove_dir_all(&game_path).await;
        }
        result.map(|_| instance)
    }

    #[allow(clippy::too_many_arguments)]
    async fn install_into(
        &self,
        instance: &mut InstanceRecord,
        mc: &MinecraftVersion,
        loader_version: Option<&str>,
        cancel: &CancellationToken,
        concurrency: usize,
        before_commit: Option<BeforeCommit>,
        on_progress: Option<ProgressFn>,
    ) -> Result<()> {
        let (id, name) = (instance.id.clone(), instance.name.clone());
        let logs = self.logs.clone();
        let log_id = id.clone();
        let log_name = name.clone();
        let log: LogFn = Arc::new(move |m: String| logs.write(m, &log_name, LogLevel::Info, Some(&log_id)));
        let ctx = InstallCtx::new(cancel.clone(), concurrency, log.clone());
        let sink = self.sink.clone();
        let report = |percent: f64| -> Result<()> {
            ctx.check()?;
            emit(sink.as_ref(), names::INSTALL_PROGRESS, &percent);
            if let Some(cb) = &on_progress {
                cb(percent);
            }
            Ok(())
        };
        let root = self.minecraft_root();
        self.instance_log(&id, &name, "Instance 資料夾已建立");
        report(5.0)?;

        let json = installer::install_vanilla(mc, &root, &ctx).await?;
        self.instance_log(&id, &name, "Minecraft Vanilla 檔案安裝完成");
        instance.java_major_version = json
            .pointer("/javaVersion/majorVersion")
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .unwrap_or(8);
        let java = crate::java::find_java(&root, instance.java_major_version, Some(cancel), log.as_ref()).await?;
        let vanilla = version::resolve_version(&root, &mc.id).await?;
        self.instance_log(&id, &name, format!("開始下載 libraries：{} 個檔案", vanilla.libraries.len()));
        installer::install_libraries(&vanilla, &ctx, |done, total, lib| {
            if done == total || done % 10 == 0 {
                log(format!("libraries 進度：{done}/{total}（{lib}）"));
            }
        })
        .await?;
        self.instance_log(&id, &name, "libraries 下載完成");
        self.instance_log(
            &id,
            &name,
            format!("開始下載 assets：{} bytes", vanilla.asset_index.as_ref().map(|a| a.total_size).unwrap_or(0)),
        );
        let report_ref = &report;
        installer::install_assets(&vanilla, &root, &ctx, |done, total| {
            let _ = report_ref(10.0 + ((done as f64 / total.max(1) as f64) * 55.0).round());
            if done == total || done % 100 == 0 {
                log(format!("assets 進度：{done}/{total}"));
            }
        })
        .await?;
        self.instance_log(&id, &name, "assets 下載完成");
        report(65.0)?;

        if instance.loader != Loader::Vanilla {
            self.instance_log(&id, &name, format!("開始安裝 Mod Loader：{}", instance.loader.as_str()));
            instance.version = match instance.loader {
                Loader::Fabric => installer::fabric::install_fabric(&mc.id, &root, loader_version, &ctx).await?,
                Loader::Forge => forge::install(forge::Flavor::Forge, &mc.id, &root, &java, loader_version, &ctx).await?,
                Loader::Neoforge => {
                    forge::install(forge::Flavor::NeoForge, &mc.id, &root, &java, loader_version, &ctx).await?
                }
                Loader::Vanilla => unreachable!(),
            };
            let resolved = version::resolve_version(&root, &instance.version).await?;
            installer::install_libraries(&resolved, &ctx, |done, total, lib| {
                if done == total || done % 10 == 0 {
                    log(format!("Mod Loader libraries：{done}/{total}（{lib}）"));
                }
            })
            .await?;
            self.instance_log(&id, &name, "Mod Loader 安裝完成");
        }

        report(95.0)?;
        ctx.check()?;
        if let Some(hook) = before_commit {
            *instance = hook(instance.clone()).await?;
        }
        crate::util::write_atomic(
            &PathBuf::from(&instance.game_path).join("instance.json"),
            &serde_json::to_vec_pretty(&instance)?,
        )
        .await?;
        self.instance_log(&id, &name, "Instance 設定已寫入");
        report(100.0)?;
        Ok(())
    }

    // --------------------------------------------------------------- java --

    /// The installed Java runtimes and which one each instance's version gets.
    pub async fn java_scan(&self) -> Result<crate::java_scan::JavaScan> {
        let instances = self.list().await;
        let global = self.settings.read().await?;
        let manual: Vec<PathBuf> = instances
            .iter()
            .filter_map(|i| i.java_path_override.as_deref())
            .chain(global.launch.java_path_override.as_deref())
            .map(|p| PathBuf::from(p.trim()))
            .collect();
        let installs = crate::java_scan::scan(&self.minecraft_root(), &manual).await;
        let majors: std::collections::BTreeSet<u32> = instances.iter().map(|i| i.java_major_version).collect();
        let picks = majors
            .into_iter()
            .map(|major| crate::java_scan::JavaPick {
                major,
                path: crate::java_scan::ranked(&installs, major).first().map(|i| i.path.clone()),
            })
            .collect();
        Ok(crate::java_scan::JavaScan { installs, picks })
    }

    // ------------------------------------------------------------- launch --

    async fn resolve_java(&self, instance: &InstanceRecord, settings: &LaunchSettings) -> Result<PathBuf> {
        if let Some(path) = settings.java_path_override.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            let java = PathBuf::from(path);
            if !java.is_file() {
                bail!("Java 路徑不存在：{path}");
            }
            let required = instance.java_major_version;
            match crate::java::java_major_version(&java).await {
                Some(major) if crate::java_scan::is_compatible(required, major) => {}
                Some(major) => bail!(
                    "指定的 Java 是 {major} 版，但這個實例需要 Java {required}。請到設定的「Java 執行環境」改選 Java {required} 或「自動選擇」：{path}"
                ),
                None => bail!("指定的 Java 無法執行，請到設定的「Java 執行環境」重新選擇：{path}"),
            }
            return Ok(java);
        }
        let logs = self.logs.clone();
        let (id, name) = (instance.id.clone(), instance.name.clone());
        crate::java::find_java(
            &self.minecraft_root(),
            instance.java_major_version,
            None,
            &move |m: String| logs.write(m, &name, LogLevel::Info, Some(&id)),
        )
        .await
    }

    pub async fn launch(&self, id: &str) -> Result<()> {
        self.launch_joining(id, None).await
    }

    /// Launches the instance; `join` (a server shortcut) overrides the
    /// instance's own auto-join binding.
    pub async fn launch_joining(&self, id: &str, join: Option<crate::server::ServerBinding>) -> Result<()> {
        self.instance_path(id)?;
        if self.is_locked(id) {
            bail!("Content installation is in progress");
        }
        if !self.processes.is_active(id) {
            self.output.lock().unwrap().remove(id);
        }
        let instance = self.read_instance(id).await?;
        let join = join.or_else(|| instance.server.clone().filter(|s| s.auto_join));
        let server = join.as_ref().map(|s| s.address.clone());
        let this = self.clone();
        let instance_id = id.to_string();
        self.processes
            .launch(id, server, move |cancel| async move { this.spawn_game(&instance_id, join, cancel).await })
            .await
    }

    async fn spawn_game(
        &self,
        id: &str,
        join: Option<crate::server::ServerBinding>,
        cancel: CancellationToken,
    ) -> Result<tokio::process::Child> {
        let instance = self.read_instance(id).await?;
        let global = self.settings.read().await?;
        let settings = resolve_launch_settings(&instance.launch_settings(), &instance.inherited_settings, &global);
        validate_launch_settings(&settings)?;
        crate::util::check_cancel(&cancel)?;
        self.instance_log(id, &instance.name, "Preparing Minecraft...");
        let account = if instance.offline_mode { None } else { self.accounts.valid_selected().await? };
        if !instance.offline_mode && account.is_none() {
            bail!("Please sign in with a Minecraft account before launching");
        }
        let java = self.resolve_java(&instance, &settings).await?;
        crate::util::check_cancel(&cancel)?;
        crate::gpu::apply_gpu_preference(&java, settings.gpu_adapter.as_deref()).await?;
        self.instance_log(id, &instance.name, format!("Java: {}", java.display()));
        self.instance_log(
            id,
            &instance.name,
            format!("GPU: {}", crate::gpu::gpu_adapter_name(settings.gpu_adapter.as_deref()).await),
        );
        crate::util::check_cancel(&cancel)?;

        let root = self.minecraft_root();
        let version = version::resolve_version(&root, &instance.version).await?;
        // Quick check (existence and size) so a missing or truncated file is
        // downloaded again instead of crashing the game.
        {
            let logs = self.logs.clone();
            let (log_id, log_name) = (id.to_string(), instance.name.clone());
            let log: LogFn = Arc::new(move |m: String| logs.write(m, &log_name, LogLevel::Info, Some(&log_id)));
            let ctx = InstallCtx::new(cancel.clone(), crate::concurrency::recommended_concurrency(), log);
            crate::integrity::verify_and_repair(&version, crate::integrity::Depth::Quick, &ctx).await?;
        }
        let game_path = PathBuf::from(&instance.game_path);
        let (natives, game_assets) = {
            let version = version.clone();
            let root = root.clone();
            let game_path = game_path.clone();
            tokio::task::spawn_blocking(move || -> Result<(PathBuf, PathBuf)> {
                let natives = launch::extract_natives(&version)?;
                let assets = crate::installer::prepare_legacy_assets(&root, &game_path, &version.assets)?
                    .unwrap_or_else(|| root.join("assets"));
                Ok((natives, assets))
            })
            .await??
        };
        let profile = match &account {
            Some(a) => GameProfile { id: a.id.clone(), name: a.username.clone() },
            None => {
                let name = offline_username(&instance)?;
                GameProfile { id: launch::offline_uuid(&name), name }
            }
        };
        let mut extra_game_args = vec![];
        if let Some(server) = join.as_ref() {
            extra_game_args = crate::server::join_arguments(server, version.quick_play_multiplayer).await?;
            self.instance_log(id, &instance.name, format!("加入伺服器：{}", server.address));
        }
        let options = LaunchOptions {
            game_path: game_path.clone(),
            java_path: java.clone(),
            profile,
            access_token: account.as_ref().map(|a| a.minecraft_access_token.clone()).unwrap_or_else(|| "0".into()),
            user_type: if instance.offline_mode { "legacy".into() } else { "msa".into() },
            xuid: account.as_ref().map(|a| a.xbox_xuid.clone()),
            launcher_name: LAUNCHER_NAME.into(),
            launcher_version: env!("CARGO_PKG_VERSION").into(),
            min_memory: settings.min_memory,
            max_memory: settings.max_memory,
            extra_jvm_args: settings.jvm_args.clone(),
            extra_game_args,
        };
        let args = launch::build_arguments(&version, &options, &natives, &game_assets);
        tokio::fs::create_dir_all(&game_path).await?;
        let mut command = tokio::process::Command::new(&java);
        command
            .args(&args)
            .current_dir(&game_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        crate::util::hide_window(&mut command);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn().context("無法建立遊戲程序")?;
        self.forward_logs(&mut child, id, &instance.name);
        Ok(child)
    }

    /// Last lines of game output kept for crash diagnosis.
    pub fn recent_output(&self, id: &str) -> Vec<String> {
        self.output.lock().unwrap().get(id).map(|lines| lines.iter().cloned().collect()).unwrap_or_default()
    }

    fn forward_logs(&self, child: &mut tokio::process::Child, id: &str, name: &str) {
        type Output = Arc<Mutex<std::collections::HashMap<String, std::collections::VecDeque<String>>>>;
        fn pipe<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
            reader: R,
            logs: Logs,
            output: Output,
            id: String,
            name: String,
        ) {
            tokio::spawn(async move {
                let mut lines = tokio::io::BufReader::new(reader).lines();
                let mut level = LogLevel::Info;
                let mut event = None;
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.contains("<log4j:Event") {
                        event = log4j_event_level(&line);
                    }
                    let text = normalize_log_output(&line);
                    if text.is_empty() {
                        continue;
                    }
                    level = game_line_level(&text, level, event);
                    {
                        let mut output = output.lock().unwrap();
                        let buffer = output.entry(id.clone()).or_default();
                        // Output is trimmed for display; keep stack frames
                        // indented so the crash parser recognises them.
                        buffer.extend(text.lines().map(|l| {
                            if l.starts_with("at ") { format!("\t{l}") } else { l.to_string() }
                        }));
                        while buffer.len() > OUTPUT_TAIL {
                            buffer.pop_front();
                        }
                    }
                    logs.write(text, &name, level, Some(&id));
                }
            });
        }
        if let Some(stdout) = child.stdout.take() {
            pipe(stdout, self.logs.clone(), self.output.clone(), id.to_string(), name.to_string());
        }
        if let Some(stderr) = child.stderr.take() {
            pipe(stderr, self.logs.clone(), self.output.clone(), id.to_string(), name.to_string());
        }
    }

    pub async fn stop(&self, id: &str) -> Result<()> {
        self.processes.stop(id).await
    }
}

pub fn instance_dir_is(path: &Path, expected: &Path) -> bool {
    std::fs::canonicalize(path).ok() == std::fs::canonicalize(expected).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn classifies_game_output_levels() {
        use super::game_line_level as level;
        let info = LogLevel::Info;
        assert_eq!(level("[12:00:01] [Render thread/ERROR]: boom", info, None), LogLevel::Error);
        assert_eq!(level("[19Nov2026 17:07:44.395] [main/WARN] [mixin/]: x", info, None), LogLevel::Warn);
        assert_eq!(level("at net.minecraft.Foo.bar(Foo.java:1)", LogLevel::Error, None), LogLevel::Error);
        assert_eq!(level("java.lang.IllegalStateException: x", info, None), LogLevel::Warn);
        assert_eq!(level("plain message", LogLevel::Error, None), LogLevel::Info);
        assert_eq!(level("message of an xml event", info, Some(LogLevel::Error)), LogLevel::Error);
        assert_eq!(super::log4j_event_level(r#"<log4j:Event logger="x" level="WARN" thread="main">"#), Some(LogLevel::Warn));
    }

    use super::*;

    fn record() -> InstanceRecord {
        serde_json::from_value(serde_json::json!({
            "id": "abc", "name": "My World!", "version": "1.20.1", "gamePath": "/x", "minecraftVersion": "1.20.1",
            "loader": "fabric", "customField": 1
        }))
        .unwrap()
    }

    #[test]
    fn reads_with_defaults_and_preserves_unknown_fields() {
        let r = record();
        assert_eq!(r.min_memory, 1024);
        assert_eq!(r.java_major_version, 8);
        assert_eq!(r.loader, Loader::Fabric);
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["customField"], 1);
        assert_eq!(json["gamePath"], "/x");
    }

    #[test]
    fn offline_names() {
        let mut r = record();
        assert_eq!(offline_username(&r).unwrap(), "MyWorld");
        r.name = "世界".into();
        assert_eq!(offline_username(&r).unwrap(), "Player");
        r.offline_username = Some("ab".into());
        assert!(offline_username(&r).is_err());
    }

    #[test]
    fn normalizes_log4j() {
        let out = normalize_log_output("<log4j:Event logger=\"x\"><log4j:Message><![CDATA[Hello]]></log4j:Message>");
        assert_eq!(out, "Hello");
    }

    #[tokio::test]
    async fn global_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = GlobalSettingsStore::new(dir.path().join("g.json"));
        assert_eq!(store.read().await.unwrap(), GlobalSettings::default());
        let mut s = GlobalSettings::default();
        s.launch.jvm_args = vec![" -Da ".into(), "".into()];
        s.launch.gpu_adapter = Some("10de&2684&16f310de".into());
        s.forced_settings = vec![SettingKey::Memory, SettingKey::Memory];
        let saved = store.save(s).await.unwrap();
        assert_eq!(saved.launch.jvm_args, vec!["-Da"]);
        assert_eq!(saved.forced_settings, vec![SettingKey::Memory]);
        assert_eq!(store.read().await.unwrap(), saved);
        tokio::fs::write(dir.path().join("g.json"), r#"{"maxMemory": 8192}"#).await.unwrap();
        assert_eq!(store.read().await.unwrap().launch.max_memory, 8192);
    }
}
