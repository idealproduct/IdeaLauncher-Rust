//! Settings commands for the data folder: where it is, and moving it.

use idea_core::storage::{self, MovePlan, MoveResult, StorageInfo};
use idea_core::Core;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;
use tokio_util::sync::CancellationToken;

/// The move in progress, if any.
#[derive(Default)]
pub struct StorageMove(Mutex<Option<CancellationToken>>);

type CmdResult<T> = Result<T, String>;

fn err(error: anyhow::Error) -> String {
    format!("{error:#}")
}

#[tauri::command]
pub fn storage_info(core: State<'_, Core>) -> StorageInfo {
    storage::info(core.paths.data(), &storage::default_data_dir())
}

/// Folder picker; returns the chosen folder or None when canceled.
#[tauri::command]
pub async fn storage_choose_directory(app: AppHandle, core: State<'_, Core>) -> CmdResult<Option<String>> {
    let start = core.paths.data().parent().map(PathBuf::from).unwrap_or_default();
    let picked = app.dialog().file().set_title("選擇資料存放位置").set_directory(start).blocking_pick_folder();
    Ok(picked.and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().into_owned()))
}

/// What moving to `path` (or back to the default folder) would do.
#[tauri::command]
pub async fn storage_plan(core: State<'_, Core>, path: Option<String>) -> CmdResult<MovePlan> {
    let current = core.paths.data().to_path_buf();
    let chosen = path.map(PathBuf::from).unwrap_or_else(storage::default_data_dir);
    tokio::task::spawn_blocking(move || storage::plan(&current, &chosen)).await.map_err(|e| e.to_string())?.map_err(err)
}

/// Moves the data to `path` (None: the default folder). The launcher must
/// restart afterwards; the UI calls `app_restart`.
#[tauri::command]
pub async fn storage_move(
    app: AppHandle,
    core: State<'_, Core>,
    state: State<'_, StorageMove>,
    path: Option<String>,
    remove_source: bool,
) -> CmdResult<MoveResult> {
    if core.instances.processes.states().iter().any(|s| idea_core::launcher::is_process_active(Some(s))) {
        return Err("請先關閉執行中的遊戲再搬移資料".into());
    }
    if core.content.downloads().iter().any(|t| !t.status.is_terminal()) {
        return Err("請等下載與安裝完成（或取消）後再搬移資料".into());
    }
    let cancel = {
        let mut slot = state.0.lock().unwrap();
        if slot.is_some() {
            return Err("資料正在搬移中".into());
        }
        let token = CancellationToken::new();
        *slot = Some(token.clone());
        token
    };
    let current = core.paths.data().to_path_buf();
    let default = storage::default_data_dir();
    let chosen = path.map(PathBuf::from).unwrap_or_else(|| default.clone());
    core.logs.info(format!("開始搬移資料：{} → {}", current.display(), chosen.display()), "資料位置");
    let emitter = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        storage::move_data(&current, &default, &chosen, remove_source, &cancel, &|progress| {
            let _ = emitter.emit("storage:progress", progress);
        })
    })
    .await;
    *state.0.lock().unwrap() = None;
    match result {
        Ok(Ok(done)) => {
            core.logs.info(format!("資料已搬移到 {}，重新啟動後生效", done.target), "資料位置");
            for path in &done.leftovers {
                core.logs.warn(format!("無法刪除舊資料：{path}"), "資料位置");
            }
            Ok(done)
        }
        Ok(Err(error)) => {
            core.logs.error(format!("資料搬移失敗：{error:#}"), "資料位置");
            Err(err(error))
        }
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
pub fn storage_cancel_move(state: State<'_, StorageMove>) {
    if let Some(token) = state.0.lock().unwrap().as_ref() {
        token.cancel();
    }
}

#[tauri::command]
pub fn app_restart(app: AppHandle) {
    app.restart();
}
