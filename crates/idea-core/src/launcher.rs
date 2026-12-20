//! Shared launcher types (port of `src/shared/launcher.ts`).

use anyhow::{bail, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingKey {
    Memory,
    JvmArgs,
    JavaPathOverride,
    GpuAdapter,
}

pub const SETTING_KEYS: [SettingKey; 4] = [
    SettingKey::Memory,
    SettingKey::JvmArgs,
    SettingKey::JavaPathOverride,
    SettingKey::GpuAdapter,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Loader {
    #[default]
    Vanilla,
    Forge,
    Fabric,
    Neoforge,
}

impl Loader {
    pub fn as_str(self) -> &'static str {
        match self {
            Loader::Vanilla => "vanilla",
            Loader::Forge => "forge",
            Loader::Fabric => "fabric",
            Loader::Neoforge => "neoforge",
        }
    }
    /// CurseForge `modLoaderType` ids.
    pub fn curseforge_id(self) -> u32 {
        match self {
            Loader::Vanilla => 0,
            Loader::Forge => 1,
            Loader::Fabric => 4,
            Loader::Neoforge => 6,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchSettings {
    pub min_memory: i64,
    pub max_memory: i64,
    pub jvm_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java_path_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_adapter: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSettings {
    #[serde(flatten)]
    pub launch: LaunchSettings,
    #[serde(default)]
    pub forced_settings: Vec<SettingKey>,
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            launch: LaunchSettings {
                min_memory: 1024,
                max_memory: 4096,
                jvm_args: vec![],
                java_path_override: None,
                gpu_adapter: None,
            },
            forced_settings: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuAdapterSummary {
    pub id: String,
    pub name: String,
    pub vendor_id: String,
    pub device_id: String,
    pub subsys_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcessStatus {
    Starting,
    Running,
    Stopping,
    Exited,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceProcessState {
    pub instance_id: String,
    pub status: ProcessStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<bool>,
    /// Server joined on launch, if any.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub server: Option<String>,
}

pub fn is_process_active(state: Option<&InstanceProcessState>) -> bool {
    matches!(
        state.map(|s| s.status),
        Some(ProcessStatus::Starting | ProcessStatus::Running | ProcessStatus::Stopping)
    )
}

static GPU_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^[0-9A-F]{4}&[0-9A-F]{4}&[0-9A-F]{8}$").unwrap());

pub fn validate_launch_settings(settings: &LaunchSettings) -> Result<()> {
    if settings.min_memory < 256
        || settings.max_memory < settings.min_memory
        || settings.max_memory > 65536
    {
        bail!("記憶體必須介於 256 MB 至 65536 MB，且最大值不可小於最小值");
    }
    if settings
        .jvm_args
        .iter()
        .any(|arg| arg.contains(['\r', '\n', '\0']))
    {
        bail!("JVM 參數格式不正確，請每行輸入一個參數");
    }
    if let Some(gpu) = &settings.gpu_adapter {
        if !GPU_RE.is_match(gpu) {
            bail!("GPU 設定格式不正確");
        }
    }
    Ok(())
}

/// Applies forced global settings and per-instance inheritance.
pub fn resolve_launch_settings(
    instance: &LaunchSettings,
    inherited: &[SettingKey],
    global: &GlobalSettings,
) -> LaunchSettings {
    let mut resolved = instance.clone();
    let use_global =
        |key: SettingKey| global.forced_settings.contains(&key) || inherited.contains(&key);
    if use_global(SettingKey::Memory) {
        resolved.min_memory = global.launch.min_memory;
        resolved.max_memory = global.launch.max_memory;
    }
    if use_global(SettingKey::JvmArgs) {
        resolved.jvm_args = global.launch.jvm_args.clone();
    }
    if use_global(SettingKey::JavaPathOverride) {
        resolved.java_path_override = global.launch.java_path_override.clone();
    }
    if use_global(SettingKey::GpuAdapter) {
        resolved.gpu_adapter = global.launch.gpu_adapter.clone();
    }
    resolved
}

/// Normalizes `VEN_xxxx&DEV_xxxx&SUBSYS_xxxxxxxx` or `xxxx&xxxx&xxxxxxxx`.
pub fn normalize_gpu_adapter(value: &str) -> Option<String> {
    static VEN: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^VEN_").unwrap());
    static DEV: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)&DEV_").unwrap());
    static SUB: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)&SUBSYS_").unwrap());
    let v = value.trim();
    let v = VEN.replace(v, "");
    let v = DEV.replace(&v, "&");
    let v = SUB.replace(&v, "&").to_uppercase();
    GPU_RE.is_match(&v).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> LaunchSettings {
        LaunchSettings {
            min_memory: 1024,
            max_memory: 2048,
            jvm_args: vec!["-Dlocal=true".into()],
            java_path_override: Some("C:/java.exe".into()),
            gpu_adapter: None,
        }
    }

    #[test]
    fn validates_memory_and_args() {
        assert!(validate_launch_settings(&settings()).is_ok());
        let mut bad = settings();
        bad.max_memory = 100;
        assert!(validate_launch_settings(&bad).is_err());
        let mut bad = settings();
        bad.jvm_args = vec!["-a\n-b".into()];
        assert!(validate_launch_settings(&bad).is_err());
        let mut bad = settings();
        bad.gpu_adapter = Some("nope".into());
        assert!(validate_launch_settings(&bad).is_err());
    }

    #[test]
    fn resolves_inherited_and_forced() {
        let mut global = GlobalSettings::default();
        global.launch.jvm_args = vec!["-Dglobal".into()];
        global.forced_settings = vec![SettingKey::Memory];
        let resolved = resolve_launch_settings(&settings(), &[SettingKey::JvmArgs], &global);
        assert_eq!(resolved.min_memory, 1024);
        assert_eq!(resolved.max_memory, 4096);
        assert_eq!(resolved.jvm_args, vec!["-Dglobal".to_string()]);
        assert_eq!(resolved.java_path_override.as_deref(), Some("C:/java.exe"));
    }

    #[test]
    fn normalizes_gpu_ids() {
        assert_eq!(
            normalize_gpu_adapter("VEN_10de&DEV_2684&SUBSYS_16f310de").as_deref(),
            Some("10DE&2684&16F310DE")
        );
        assert_eq!(normalize_gpu_adapter("bad"), None);
    }

    #[test]
    fn serializes_like_typescript() {
        let json = serde_json::to_value(GlobalSettings::default()).unwrap();
        assert_eq!(json["minMemory"], 1024);
        assert_eq!(json["forcedSettings"], serde_json::json!([]));
        let key: SettingKey = serde_json::from_str("\"javaPathOverride\"").unwrap();
        assert_eq!(key, SettingKey::JavaPathOverride);
    }
}
