//! Self-update through GitHub Releases (`tauri-plugin-updater`). The UI asks
//! for the newest release with `app_check_update`, shows the notes and calls
//! `app_install_update`, which downloads, verifies the signature, runs the
//! installer and restarts the launcher.

use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<Update>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    version: String,
    current_version: String,
    notes: Option<String>,
    date: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    downloaded: u64,
    total: Option<u64>,
}

#[tauri::command]
pub async fn app_check_update(app: AppHandle, pending: State<'_, PendingUpdate>) -> Result<Option<UpdateInfo>, String> {
    let update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| format!("無法檢查更新：{e}"))?;
    let info = update.as_ref().map(|u| UpdateInfo {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
        notes: u.body.clone(),
        date: u.date.map(|d| d.to_string()),
    });
    *pending.0.lock().unwrap() = update;
    Ok(info)
}

#[tauri::command]
pub async fn app_install_update(app: AppHandle) -> Result<(), String> {
    let update = app
        .state::<PendingUpdate>()
        .0
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| "沒有可安裝的更新，請重新檢查".to_string())?;
    let core = app.state::<idea_core::Core>();
    if !core.instances.processes.states().iter().all(|s| !idea_core::launcher::is_process_active(Some(s))) {
        *app.state::<PendingUpdate>().0.lock().unwrap() = Some(update);
        return Err("請先關閉執行中的遊戲再更新啟動器".into());
    }
    core.logs.info(format!("開始下載啟動器更新 {}", update.version), "更新");
    let emitter = app.clone();
    let mut downloaded = 0u64;
    let result = update
        .download_and_install(
            move |chunk, total| {
                downloaded += chunk as u64;
                let _ = emitter.emit("updater:progress", Progress { downloaded, total });
            },
            || {},
        )
        .await;
    if let Err(error) = result {
        core.logs.error(format!("更新失敗：{error}"), "更新");
        return Err(format!("更新失敗：{error}"));
    }
    app.restart();
}
