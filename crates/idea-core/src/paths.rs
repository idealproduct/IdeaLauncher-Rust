use std::path::{Path, PathBuf};

/// Filesystem layout of the launcher. The default data directory matches the
/// Electron `userData` directory (`<config>/idealauncher`) so instances created
/// by the TypeScript version keep working; the user can move it elsewhere
/// (see [`crate::storage`]).
#[derive(Debug, Clone)]
pub struct LauncherPaths {
    data: PathBuf,
    downloads: PathBuf,
}

impl LauncherPaths {
    pub fn new(data: impl Into<PathBuf>, downloads: impl Into<PathBuf>) -> Self {
        Self { data: data.into(), downloads: downloads.into() }
    }

    pub fn default_paths() -> Self {
        let data = crate::storage::resolve_data_dir(&crate::storage::default_data_dir());
        let downloads = dirs::download_dir().unwrap_or_else(|| data.join("downloads"));
        Self::new(data, downloads)
    }

    pub fn data(&self) -> &Path {
        &self.data
    }
    pub fn default_downloads(&self) -> &Path {
        &self.downloads
    }
    pub fn accounts(&self) -> PathBuf {
        self.data.join("accounts.json")
    }
    pub fn microsoft_tokens(&self) -> PathBuf {
        self.data.join("microsoft-tokens.enc")
    }
    pub fn global_settings(&self) -> PathBuf {
        self.data.join("global-settings.json")
    }
    pub fn download_settings(&self) -> PathBuf {
        self.data.join("download-settings.json")
    }
    pub fn instance_groups(&self) -> PathBuf {
        self.data.join("instance-groups.json")
    }
    pub fn server_shortcuts(&self) -> PathBuf {
        self.data.join("server-shortcuts.json")
    }
    pub fn minecraft_root(&self) -> PathBuf {
        self.data.join("minecraft")
    }
    pub fn instances(&self) -> PathBuf {
        self.minecraft_root().join("instances")
    }
    pub fn temp(&self) -> PathBuf {
        std::env::temp_dir()
    }
}
