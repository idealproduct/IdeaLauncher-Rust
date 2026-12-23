//! Shared content types (port of `src/shared/content.ts`).

use crate::launcher::Loader;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentKind {
    Modpack,
    Mod,
    Shader,
    Resourcepack,
}

impl ContentKind {
    pub const ALL: [ContentKind; 4] = [ContentKind::Modpack, ContentKind::Mod, ContentKind::Shader, ContentKind::Resourcepack];

    pub fn class_id(self) -> u32 {
        match self {
            ContentKind::Modpack => 4471,
            ContentKind::Mod => 6,
            ContentKind::Shader => 6552,
            ContentKind::Resourcepack => 12,
        }
    }
    pub fn from_class_id(id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.class_id() == id)
    }
    /// Destination folder inside an instance (`None` for modpacks).
    pub fn folder(self) -> Option<&'static str> {
        match self {
            ContentKind::Mod => Some("mods"),
            ContentKind::Shader => Some("shaderpacks"),
            ContentKind::Resourcepack => Some("resourcepacks"),
            ContentKind::Modpack => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContentProject {
    pub id: u64,
    pub name: String,
    pub summary: String,
    pub kind: ContentKind,
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub website_url: String,
    pub downloads: u64,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileHash {
    pub algo: u32,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileDependency {
    pub mod_id: u64,
    pub relation_type: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContentFile {
    pub id: u64,
    pub mod_id: u64,
    #[serde(default)]
    pub display_name: String,
    pub file_name: String,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub release_type: u32,
    #[serde(default)]
    pub file_date: String,
    #[serde(default)]
    pub file_length: u64,
    #[serde(default)]
    pub is_available: bool,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub hashes: Vec<FileHash>,
    #[serde(default)]
    pub dependencies: Vec<FileDependency>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSearch {
    pub query: String,
    pub kind: ContentKind,
    #[serde(default)]
    pub game_version: Option<String>,
    #[serde(default)]
    pub loader: Option<Loader>,
    #[serde(default)]
    pub index: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentPage<T> {
    pub data: Vec<T>,
    pub index: u32,
    pub total_count: u64,
    pub page_size: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Queued,
    Preparing,
    Downloading,
    Installing,
    Waiting,
    Canceling,
    Canceled,
    Complete,
    Failed,
}

impl DownloadStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, DownloadStatus::Complete | DownloadStatus::Failed | DownloadStatus::Canceled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RestrictedDownload {
    pub project_id: u64,
    pub file_id: u64,
    pub project_name: String,
    pub file_name: String,
    pub version: String,
    pub url: String,
    pub received: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    Modpack,
    Mod,
    Shader,
    Resourcepack,
    Instance,
}

impl From<ContentKind> for TaskKind {
    fn from(kind: ContentKind) -> Self {
        match kind {
            ContentKind::Modpack => TaskKind::Modpack,
            ContentKind::Mod => TaskKind::Mod,
            ContentKind::Shader => TaskKind::Shader,
            ContentKind::Resourcepack => TaskKind::Resourcepack,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DownloadTask {
    pub id: String,
    pub name: String,
    pub kind: TaskKind,
    pub status: DownloadStatus,
    pub message: String,
    pub percent: f64,
    pub completed_files: u64,
    pub total_files: u64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_file: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    pub restricted_files: Vec<RestrictedDownload>,
    /// Downloaded files that need the user's decision before installing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub security_findings: Vec<super::security::SecurityFinding>,
    pub cancelable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackFormat {
    Curseforge,
    Modrinth,
    /// Pasted share code.
    Share,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PackPreview {
    pub token: String,
    pub name: String,
    pub format: PackFormat,
    pub minecraft_version: String,
    pub loader: Loader,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loader_version: Option<String>,
    pub file_count: usize,
    pub needs_api_key: bool,
    /// Remarks about content that will not be installed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    pub security: super::security::PackSecurity,
}

/// Instance subset used for compatibility checks.
#[derive(Debug, Clone)]
pub struct InstanceTarget {
    pub minecraft_version: String,
    pub loader: Loader,
}

pub fn is_file_compatible(file: &ContentFile, instance: &InstanceTarget, kind: ContentKind) -> bool {
    if !file.is_available || !file.game_versions.contains(&instance.minecraft_version) {
        return false;
    }
    if kind != ContentKind::Mod {
        return kind != ContentKind::Modpack;
    }
    let tags: Vec<String> = file.game_versions.iter().map(|v| v.to_lowercase()).collect();
    instance.loader != Loader::Vanilla && tags.contains(&instance.loader.as_str().to_string())
}

pub fn positive_id(value: u64) -> Result<u64> {
    if value == 0 || value > 9_007_199_254_740_991 {
        bail!("專案或檔案 ID 不正確");
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(versions: &[&str]) -> ContentFile {
        ContentFile {
            id: 1,
            mod_id: 1,
            display_name: "x".into(),
            file_name: "x.jar".into(),
            game_versions: versions.iter().map(|s| s.to_string()).collect(),
            release_type: 1,
            file_date: String::new(),
            file_length: 1,
            is_available: true,
            download_url: None,
            hashes: vec![],
            dependencies: vec![],
        }
    }

    #[test]
    fn compatibility() {
        let fabric = InstanceTarget { minecraft_version: "1.20.1".into(), loader: Loader::Fabric };
        assert!(is_file_compatible(&file(&["1.20.1", "Fabric"]), &fabric, ContentKind::Mod));
        assert!(!is_file_compatible(&file(&["1.20.1", "Forge"]), &fabric, ContentKind::Mod));
        assert!(is_file_compatible(&file(&["1.20.1"]), &fabric, ContentKind::Shader));
        assert!(!is_file_compatible(&file(&["1.20.1"]), &fabric, ContentKind::Modpack));
        let vanilla = InstanceTarget { minecraft_version: "1.20.1".into(), loader: Loader::Vanilla };
        assert!(!is_file_compatible(&file(&["1.20.1", "Fabric"]), &vanilla, ContentKind::Mod));
    }

    #[test]
    fn task_serializes_camel_case() {
        let json = serde_json::to_value(DownloadStatus::Downloading).unwrap();
        assert_eq!(json, "downloading");
        assert!(positive_id(0).is_err());
    }
}
