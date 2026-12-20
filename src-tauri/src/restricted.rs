//! Window that loads official CurseForge download pages for files whose
//! authors disallow third-party downloads (port of `RestrictedBrowser.ts`).
//! The window has no Tauri capabilities, so remote pages cannot reach the
//! launcher API; files arrive through normal browser downloads and are
//! verified by the core before use.

use anyhow::{anyhow, bail, Result};
use idea_core::content::pack::safe_relative_path;
use idea_core::content::types::{DownloadTask, RestrictedDownload};
use idea_core::Core;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::webview::DownloadEvent;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

struct Session {
    label: String,
    directory: PathBuf,
    pending: Vec<RestrictedDownload>,
    /// file id → file currently downloading
    active: HashMap<u64, RestrictedDownload>,
}

#[derive(Clone)]
pub struct RestrictedBrowser {
    app: AppHandle,
    core: Core,
    sessions: Arc<Mutex<HashMap<String, Session>>>,
}

fn allowed_page(url: &url::Url) -> bool {
    url.scheme() == "https"
        && matches!(url.host_str(), Some(h) if h == "curseforge.com" || h == "www.curseforge.com" || h.ends_with(".forgecdn.net"))
}

fn url_file_name(url: &url::Url) -> Option<String> {
    url.path_segments()?.last().map(|s| urlencoding::decode(s).map(|c| c.into_owned()).unwrap_or_else(|_| s.to_string()))
}

impl RestrictedBrowser {
    pub fn new(app: AppHandle, core: Core) -> Self {
        Self { app, core, sessions: Arc::default() }
    }

    fn label(task_id: &str) -> String {
        format!("restricted-{}", task_id.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', ""))
    }

    /// Closes the window and forgets the session for a finished task.
    pub fn finish(&self, task_id: &str) {
        let session = self.sessions.lock().unwrap().remove(task_id);
        let label = session.map(|s| s.label).unwrap_or_else(|| Self::label(task_id));
        if let Some(window) = self.app.get_webview_window(&label) {
            let _ = window.destroy();
        }
    }

    pub fn open(&self, task: &DownloadTask, directory: PathBuf) -> Result<()> {
        let pending: Vec<RestrictedDownload> = task.restricted_files.iter().filter(|f| !f.received).cloned().collect();
        if pending.is_empty() {
            bail!("此項目沒有待下載的受限檔案");
        }
        let label = Self::label(&task.id);
        if let Some(window) = self.app.get_webview_window(&label) {
            // Reload the current page and bring the window forward.
            let _ = window.show();
            let _ = window.set_focus();
            let next = self.sessions.lock().unwrap().get(&task.id).and_then(|s| s.pending.first().cloned());
            if let Some(next) = next {
                let _ = window.navigate(url::Url::parse(&next.url)?);
            }
            return Ok(());
        }
        let first = url::Url::parse(&pending[0].url)?;
        self.sessions.lock().unwrap().insert(
            task.id.clone(),
            Session { label: label.clone(), directory, pending: pending.clone(), active: HashMap::new() },
        );

        let nav_task = task.id.clone();
        let nav_self = self.clone();
        let dl_task = task.id.clone();
        let dl_self = self.clone();
        let close_task = task.id.clone();
        let close_self = self.clone();
        let window = WebviewWindowBuilder::new(&self.app, &label, WebviewUrl::External(first))
            .title(format!("CurseForge 批次下載 · {} 個檔案", pending.len()))
            .inner_size(1100.0, 800.0)
            .min_inner_size(640.0, 480.0)
            .additional_browser_args(crate::BROWSER_ARGS)
            .on_navigation(move |url| {
                let ok = allowed_page(url);
                if !ok {
                    nav_self.core.content.report_failure(&nav_task, "已阻擋非 CurseForge 的頁面");
                }
                ok
            })
            .on_download(move |_webview, event| dl_self.handle_download(&dl_task, event))
            .build()
            .map_err(|e| anyhow!("無法開啟下載視窗：{e}"))?;
        window.on_window_event(move |event| {
            if let tauri::WindowEvent::Destroyed = event {
                close_self.sessions.lock().unwrap().remove(&close_task);
            }
        });
        Ok(())
    }

    fn handle_download(&self, task_id: &str, event: DownloadEvent<'_>) -> bool {
        match event {
            DownloadEvent::Requested { url, destination } => {
                let mut sessions = self.sessions.lock().unwrap();
                let Some(session) = sessions.get_mut(task_id) else { return false };
                let suggested = destination
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .or_else(|| url_file_name(&url));
                let from_cdn = url.scheme() == "https" && url.host_str().map_or(false, |h| h.ends_with(".forgecdn.net"));
                let found = session.pending.iter().position(|f| {
                    let name = f.file_name.to_lowercase();
                    suggested.as_deref().map(str::to_lowercase).as_deref() == Some(name.as_str())
                        || (from_cdn && url_file_name(&url).map(|n| n.to_lowercase()) == Some(name.clone()))
                });
                let Some(index) = found else {
                    drop(sessions);
                    self.core.content.report_failure(task_id, "下載檔名與指定版本不符，請下載頁面上標示的版本");
                    return false;
                };
                let file = session.pending.remove(index);
                let Ok(name) = safe_relative_path(&file.file_name).map(str::to_string) else {
                    return false;
                };
                if name.contains('/') {
                    return false;
                }
                *destination = session.directory.join(file.file_id.to_string()).join(&name);
                if let Some(parent) = destination.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                session.active.insert(file.file_id, file);
                true
            }
            DownloadEvent::Finished { url, path, success } => {
                let (file, next, label) = {
                    let mut sessions = self.sessions.lock().unwrap();
                    let Some(session) = sessions.get_mut(task_id) else { return true };
                    let key = session
                        .active
                        .iter()
                        .find(|(_, f)| {
                            path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_lowercase())
                                == Some(f.file_name.to_lowercase())
                                || url_file_name(&url).map(|n| n.to_lowercase()) == Some(f.file_name.to_lowercase())
                        })
                        .map(|(k, _)| *k)
                        .or_else(|| session.active.keys().next().copied());
                    let file = key.and_then(|k| session.active.remove(&k));
                    if let (Some(f), false) = (&file, success) {
                        // Let the user retry this file.
                        session.pending.insert(0, f.clone());
                    }
                    (file, session.pending.first().cloned(), session.label.clone())
                };
                let Some(file) = file else { return true };
                let this = self.clone();
                let task = task_id.to_string();
                tauri::async_runtime::spawn(async move {
                    if success {
                        let saved = path.unwrap_or_default();
                        this.core.content.record_progress(&task, file.file_id, &file.file_name, std::fs::metadata(&saved).map(|m| m.len()).unwrap_or(0));
                        if let Err(error) = this.core.content.record_local(&task, file.file_id, &saved).await {
                            this.core.content.report_failure(&task, &format!("{error:#}"));
                        }
                    } else {
                        this.core.content.report_failure(&task, &format!("「{}」下載未完成，可重新開啟頁面下載", file.project_name));
                    }
                    if let Some(window) = this.app.get_webview_window(&label) {
                        match next {
                            Some(next) => {
                                if let Ok(url) = url::Url::parse(&next.url) {
                                    let _ = window.set_title(&format!("CurseForge · {}", next.project_name));
                                    let _ = window.navigate(url);
                                }
                            }
                            None if success => {
                                let _ = window.destroy();
                            }
                            None => {}
                        }
                    }
                });
                true
            }
            _ => true,
        }
    }
}
