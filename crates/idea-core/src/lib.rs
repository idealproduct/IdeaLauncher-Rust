//! IdeaLauncher core library.
//!
//! Everything that used to live in the Electron main process (and the XMCL
//! libraries it relied on) is implemented here without any UI dependency.
//! The Tauri shell in `src-tauri` exposes these services as commands and
//! forwards [`events::EventSink`] notifications to the web UI.

pub mod auth;
pub mod backdrop_luma;
pub mod concurrency;
pub mod content;
pub mod crash;
pub mod events;
pub mod gpu;
pub mod groups;
pub mod http;
pub mod icon_cutout;
pub mod images;
pub mod import;
pub mod installer;
pub mod integrity;
pub mod instances;
pub mod java;
pub mod java_scan;
pub mod launch;
pub mod launcher;
pub mod logs;
pub mod paths;
pub mod playtime;
pub mod process;
pub mod saves;
pub mod screenshots;
pub mod server;
pub mod shortcuts;
pub mod skins;
pub mod storage;
pub mod util;
pub mod version;
pub mod wallpaper_backdrop;
pub mod worldmap;

pub use anyhow::{anyhow, bail, Context, Error, Result};

mod core;
pub use crate::core::Core;
