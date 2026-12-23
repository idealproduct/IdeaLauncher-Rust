//! Tauri commands. Names mirror the former Electron IPC channels
//! (`auth:getAccounts` → `auth_get_accounts`, ...).

use crate::restricted::RestrictedBrowser;
use idea_core::auth::AccountSummary;
use idea_core::content::service::{
    EnqueueInstancePayload, ImportInstancesPayload, EnqueuePackPayload, InstallContentPayload, SelectResult, TaskRef,
};
use idea_core::content::local::{ContentUpdate, LocalContent, RemoveContentPayload, ToggleContentPayload};
use idea_core::content::settings::DownloadSettings;
use idea_core::groups::InstanceGroup;
use idea_core::import::{ImportLauncher, ImportLocation, ImportScan};
use idea_core::integrity::VerifyReport;
use idea_core::content::types::*;
use idea_core::instances::{InstanceSummary, UpdateInstancePayload};
use idea_core::java_scan::{JavaInstall, JavaScan};
use idea_core::launcher::{GlobalSettings, GpuAdapterSummary, InstanceProcessState, Loader};
use idea_core::logs::{LauncherLog, LogLevel};
use idea_core::content::share::{ExportResult, ShareSummary};
use idea_core::saves::{CopyWorldPayload, RestorePayload, SavesOverview};
use idea_core::worldmap::{BlockInfo, Bounds, WorldMapInfo};
use idea_core::playtime::PlaytimeStats;
use idea_core::screenshots::{Screenshot, ScreenshotRef};
use idea_core::skins::{ApplyLookPayload, ApplyResult, Look, LookView, SkinProfile, UpdateLookPayload};
use idea_core::server::{ServerBinding, ServerStatus};
use idea_core::shortcuts::{NewServerShortcut, ServerShortcut};
use idea_core::Core;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::ipc::Response;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

type CmdResult<T> = Result<T, String>;

fn err(error: anyhow::Error) -> String {
    format!("{error:#}")
}

#[derive(Serialize)]
pub struct Success {
    success: bool,
}
const OK: Success = Success { success: true };

// ----------------------------------------------------------------- logs --

#[tauri::command]
pub fn logs_list(core: State<'_, Core>) -> Vec<LauncherLog> {
    core.logs.snapshot()
}

#[tauri::command]
pub fn logs_renderer(core: State<'_, Core>, message: String, level: Option<String>) {
    let level = match level.as_deref() {
        Some("info") => LogLevel::Info,
        Some("warn") => LogLevel::Warn,
        _ => LogLevel::Error,
    };
    let message: String = message.chars().take(16000).collect();
    core.logs.write(message, "介面", level, None);
}

// ----------------------------------------------------------------- auth --

#[tauri::command]
pub async fn auth_microsoft(app: AppHandle, core: State<'_, Core>) -> CmdResult<Option<AccountSummary>> {
    core.logs.info("開始 Microsoft 帳號登入", "帳號");
    let opener = move |url: &str| -> anyhow::Result<()> {
        app.opener().open_url(url, None::<&str>).map_err(|e| anyhow::anyhow!("無法開啟瀏覽器：{e}"))
    };
    let account = match core.accounts.microsoft.login(&opener).await {
        Ok(account) => account,
        Err(error) => {
            core.logs.error(format!("{error:#}"), "帳號");
            return Err(err(error));
        }
    };
    let xuid = account.xbox_xuid.clone();
    core.accounts.add(account).map_err(err)?;
    core.logs.info("Microsoft 帳號登入完成", "帳號");
    Ok(core.accounts.accounts().into_iter().find(|a| a.xbox_xuid == xuid))
}

#[tauri::command]
pub async fn auth_get_accounts(core: State<'_, Core>) -> CmdResult<Vec<AccountSummary>> {
    if let Err(error) = core.accounts.valid_selected().await {
        core.logs.warn(format!("{error:#}"), "帳號");
    }
    Ok(core.accounts.accounts())
}

#[tauri::command]
pub fn auth_get_selected_account(core: State<'_, Core>) -> Option<String> {
    core.accounts.selected_id()
}

#[tauri::command]
pub fn auth_set_selected_account(core: State<'_, Core>, xuid: String) -> CmdResult<Vec<AccountSummary>> {
    core.accounts.set_selected(&xuid).map_err(err)
}

#[tauri::command]
pub async fn auth_logout(core: State<'_, Core>, xuid: String) -> CmdResult<Vec<AccountSummary>> {
    core.accounts.remove(&xuid).await.map_err(err)
}

// ------------------------------------------------------------ instances --

#[tauri::command]
pub async fn get_minecraft_versions(core: State<'_, Core>) -> CmdResult<Value> {
    Ok(match idea_core::version::get_version_list(None).await {
        Ok(list) => json!({ "success": true, "data": list.versions }),
        Err(error) => {
            core.logs.error(format!("Failed to fetch versions: {error:#}"), "啟動器");
            json!({ "success": false, "data": [], "error": format!("{error:#}") })
        }
    })
}

#[tauri::command]
pub async fn get_gpus() -> Vec<GpuAdapterSummary> {
    idea_core::gpu::gpu_adapters().await
}

#[tauri::command]
pub async fn java_scan(core: State<'_, Core>) -> CmdResult<JavaScan> {
    core.instances.java_scan().await.map_err(err)
}

/// Lets the user pick a Java executable that the scan did not find.
#[tauri::command]
pub async fn java_choose(app: AppHandle) -> CmdResult<Option<JavaInstall>> {
    let mut dialog = app.dialog().file().set_title("選擇 bin 資料夾裡的 java.exe");
    if cfg!(windows) {
        dialog = dialog.add_filter("Java", &["exe"]);
    }
    let Some(mut path) = dialog.blocking_pick_file().and_then(|p| p.into_path().ok()) else { return Ok(None) };
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    match name.as_str() {
        "java.exe" | "java" => {}
        // The console-less twin; its output cannot be read.
        "javaw.exe" => path.set_file_name("java.exe"),
        _ => return Err("請選擇 Java 安裝位置的 bin 資料夾裡的 java.exe".into()),
    }
    match idea_core::java_scan::probe(&path, "手動指定").await {
        Some(install) => Ok(Some(install)),
        None => Err("這個 Java 無法執行，請選擇其他的 Java".into()),
    }
}

// ----------------------------------------------------------- appearance --

/// Truly transparent background: show only the wallpaper behind this window
/// (desktop icons cut out, a wallpaper backdrop right below it; kept in step
/// as it moves, removed when minimised, closed or disabled).
#[tauri::command]
pub fn appearance_set_clear_mode(window: tauri::Window, enabled: bool) -> CmdResult<()> {
    let target = window.clone();
    // The backdrop window belongs to the event loop thread.
    window
        .run_on_main_thread(move || {
            let cutout = target.state::<std::sync::Arc<idea_core::icon_cutout::IconCutout>>();
            cutout.set_enabled(enabled);
            cutout.sync_window(crate::window_handle(&target));
        })
        .map_err(|e| e.to_string())
}

/// Brightness grid of the wallpaper behind this window (真透明), so text can
/// switch between light and dark. `None` when minimised or unavailable.
#[tauri::command]
pub async fn appearance_backdrop_luma(
    window: tauri::Window,
    cols: Option<u32>,
) -> CmdResult<Option<idea_core::backdrop_luma::LumaGrid>> {
    if window.is_minimized().unwrap_or(false) || !window.is_visible().unwrap_or(true) {
        return Ok(None);
    }
    // The client area, which is what the page's innerWidth/innerHeight cover.
    let position = window.inner_position().map_err(|e| e.to_string())?;
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let area = idea_core::icon_cutout::Rect {
        left: position.x,
        top: position.y,
        right: position.x + size.width as i32,
        bottom: position.y + size.height as i32,
    };
    let cols = cols.unwrap_or(idea_core::backdrop_luma::DEFAULT_COLUMNS);
    tokio::task::spawn_blocking(move || idea_core::backdrop_luma::sample(area, cols))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
pub async fn get_instances(core: State<'_, Core>) -> CmdResult<Vec<InstanceSummary>> {
    Ok(core.instances.list().await)
}

#[tauri::command]
pub async fn open_instance_directory(core: State<'_, Core>, instance_id: String) -> CmdResult<()> {
    core.instances.open_directory(&instance_id).await.map_err(|e| format!("無法開啟實例資料夾：{e:#}"))
}

#[tauri::command]
pub async fn open_content_directory(core: State<'_, Core>, instance_id: String, folder: String) -> CmdResult<()> {
    core.instances.open_content_directory(&instance_id, &folder).await.map_err(|e| format!("無法開啟資料夾：{e:#}"))
}

#[tauri::command]
pub async fn verify_instance(core: State<'_, Core>, instance_id: String) -> CmdResult<VerifyReport> {
    core.instances.verify(&instance_id).await.map_err(|e| {
        core.logs.error(format!("{e:#}"), "驗證檔案");
        err(e)
    })
}

#[tauri::command]
pub async fn update_instance(core: State<'_, Core>, payload: UpdateInstancePayload) -> CmdResult<InstanceSummary> {
    core.instances.update(payload).await.map_err(err)
}

#[tauri::command]
pub async fn instance_set_server(
    core: State<'_, Core>,
    instance_id: String,
    server: Option<ServerBinding>,
) -> CmdResult<InstanceSummary> {
    core.instances.set_server(&instance_id, server).await.map_err(err)
}

#[tauri::command]
pub async fn server_shortcuts(core: State<'_, Core>) -> CmdResult<Vec<ServerShortcut>> {
    core.instances.server_shortcuts().await.map_err(err)
}

#[tauri::command]
pub async fn server_shortcut_add(core: State<'_, Core>, shortcut: NewServerShortcut) -> CmdResult<Vec<ServerShortcut>> {
    core.instances.add_server_shortcut(shortcut).await.map_err(err)
}

/// Removes only the shortcut, never the instance or its files.
#[tauri::command]
pub async fn server_shortcut_remove(core: State<'_, Core>, id: String) -> CmdResult<Vec<ServerShortcut>> {
    core.instances.remove_server_shortcut(&id).await.map_err(err)
}

/// Starts the shortcut's instance and joins its server.
#[tauri::command]
pub async fn server_shortcut_launch(core: State<'_, Core>, id: String) -> CmdResult<Success> {
    core.instances.launch_server_shortcut(&id).await.map_err(err)?;
    Ok(OK)
}

#[tauri::command]
pub async fn server_ping(address: String) -> CmdResult<ServerStatus> {
    idea_core::server::ping(&address).await.map_err(err)
}

#[tauri::command]
pub async fn launch_instance(core: State<'_, Core>, instance_id: String) -> CmdResult<Success> {
    core.instances.launch(&instance_id).await.map_err(err)?;
    Ok(OK)
}

#[tauri::command]
pub async fn stop_instance(core: State<'_, Core>, instance_id: String) -> CmdResult<Success> {
    core.instances.stop(&instance_id).await.map_err(err)?;
    Ok(OK)
}

#[tauri::command]
pub fn get_process_states(core: State<'_, Core>) -> Vec<InstanceProcessState> {
    core.instances.processes.states()
}

#[tauri::command]
pub async fn get_global_settings(core: State<'_, Core>) -> CmdResult<GlobalSettings> {
    core.instances.settings.read().await.map_err(err)
}

#[tauri::command]
pub async fn save_global_settings(core: State<'_, Core>, settings: GlobalSettings) -> CmdResult<GlobalSettings> {
    core.instances.settings.save(settings).await.map_err(err)
}

#[tauri::command]
pub async fn delete_instance(core: State<'_, Core>, instance_id: String, delete_files: Option<bool>) -> CmdResult<Success> {
    core.instances.delete(&instance_id, delete_files == Some(true)).await.map_err(err)?;
    Ok(OK)
}

#[tauri::command]
pub async fn instances_enqueue(core: State<'_, Core>, payload: EnqueueInstancePayload) -> CmdResult<TaskRef> {
    core.content.enqueue_instance(payload).await.map_err(err)
}

// ------------------------------------------------------------ downloads --

#[tauri::command]
pub fn downloads_list(core: State<'_, Core>) -> Vec<DownloadTask> {
    core.content.downloads()
}

#[tauri::command]
pub async fn downloads_cancel(core: State<'_, Core>, id: String) -> CmdResult<()> {
    core.content.cancel(&id).await.map_err(err)
}

#[tauri::command]
pub async fn downloads_set_concurrency(core: State<'_, Core>, value: usize) -> CmdResult<DownloadSettings> {
    core.content.set_concurrency(value).await.map_err(err)
}

#[tauri::command]
pub async fn downloads_settings(core: State<'_, Core>) -> CmdResult<DownloadSettings> {
    core.content.download_settings().await.map_err(err)
}

#[tauri::command]
pub async fn downloads_choose_directory(app: AppHandle, core: State<'_, Core>) -> CmdResult<DownloadSettings> {
    let current = core.content.download_settings().await.map_err(err)?;
    let picked = app
        .dialog()
        .file()
        .set_title("選擇下載資料夾")
        .set_directory(&current.directory)
        .blocking_pick_folder();
    match picked.and_then(|p| p.into_path().ok()) {
        Some(path) => core.content.save_directory(&path.to_string_lossy()).await.map_err(err),
        None => Ok(current),
    }
}

#[tauri::command]
pub async fn downloads_reset_directory(core: State<'_, Core>) -> CmdResult<DownloadSettings> {
    core.content.reset_directory().await.map_err(err)
}

#[tauri::command]
pub async fn downloads_open_directory(core: State<'_, Core>, id: Option<String>) -> CmdResult<()> {
    core.content.open_directory(id.as_deref()).await.map_err(err)
}

#[tauri::command]
pub async fn downloads_open_restricted(
    core: State<'_, Core>,
    browser: State<'_, RestrictedBrowser>,
    id: String,
) -> CmdResult<()> {
    let (task, directory) = core.content.restricted_target(&id).await.map_err(err)?;
    browser.open(&task, directory).map_err(err)
}

#[tauri::command]
pub async fn downloads_select_files(app: AppHandle, core: State<'_, Core>, id: String) -> CmdResult<SelectResult> {
    let default = core.content.download_settings().await.map_err(err)?.directory;
    let picked = app
        .dialog()
        .file()
        .set_title("一次選取已下載的 CurseForge 檔案")
        .set_directory(default)
        .blocking_pick_files();
    let paths: Vec<_> = picked.unwrap_or_default().into_iter().filter_map(|p| p.into_path().ok()).collect();
    if paths.is_empty() {
        return Ok(SelectResult { matched: 0, rejected: vec![] });
    }
    core.content.select_files(&id, paths).await.map_err(err)
}

// -------------------------------------------------------------- content --

#[derive(Serialize)]
pub struct Configured {
    configured: bool,
}

#[tauri::command]
pub fn content_configured(core: State<'_, Core>) -> Configured {
    Configured { configured: core.content.configured() }
}

#[tauri::command]
pub async fn content_search(core: State<'_, Core>, query: ContentSearch) -> CmdResult<ContentPage<ContentProject>> {
    core.content.search(query).await.map_err(err)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesPayload {
    project_id: u64,
    index: Option<u32>,
    game_version: Option<String>,
    loader: Option<Loader>,
}

#[tauri::command]
pub async fn content_files(core: State<'_, Core>, payload: FilesPayload) -> CmdResult<ContentPage<ContentFile>> {
    core.content
        .files(payload.project_id, payload.index, payload.game_version, payload.loader)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn content_open_project(app: AppHandle, core: State<'_, Core>, project_id: u64) -> CmdResult<()> {
    let url = core.content.project_url(project_id).await.map_err(err)?;
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn content_local_list(core: State<'_, Core>, instance_id: String) -> CmdResult<Vec<LocalContent>> {
    core.content.local_content(&instance_id).await.map_err(err)
}

#[tauri::command]
pub async fn content_set_enabled(core: State<'_, Core>, payload: ToggleContentPayload) -> CmdResult<String> {
    core.content.set_content_enabled(payload).await.map_err(err)
}

#[tauri::command]
pub async fn content_remove(core: State<'_, Core>, payload: RemoveContentPayload) -> CmdResult<Success> {
    core.content.remove_content(payload).await.map_err(err)?;
    Ok(OK)
}

#[tauri::command]
pub async fn content_updates(core: State<'_, Core>, instance_id: String) -> CmdResult<Vec<ContentUpdate>> {
    core.content.content_updates(&instance_id).await.map_err(err)
}

#[tauri::command]
pub async fn content_install(core: State<'_, Core>, payload: InstallContentPayload) -> CmdResult<TaskRef> {
    core.content.install(payload).await.map_err(err)
}

#[tauri::command]
pub async fn content_enqueue_pack(core: State<'_, Core>, payload: EnqueuePackPayload) -> CmdResult<TaskRef> {
    core.content.enqueue_pack(payload).await.map_err(err)
}

#[tauri::command]
pub async fn content_prepare_pack(app: AppHandle, core: State<'_, Core>) -> CmdResult<Option<PackPreview>> {
    let picked = app
        .dialog()
        .file()
        .set_title("匯入外部模組包")
        .add_filter("Minecraft 模組包", &["zip", "mrpack"])
        .blocking_pick_file();
    let Some(path) = picked.and_then(|p| p.into_path().ok()) else { return Ok(None) };
    core.content.prepare_pack(&path).await.map(Some).map_err(err)
}

/// Reads a pasted share code; installing goes through the same preview.
#[tauri::command]
pub async fn share_prepare_code(core: State<'_, Core>, text: String) -> CmdResult<PackPreview> {
    core.content.prepare_share_code(&text).await.map_err(err)
}

#[tauri::command]
pub async fn share_instance(core: State<'_, Core>, instance_id: String) -> CmdResult<ShareSummary> {
    core.content.share_instance(&instance_id).await.map_err(err)
}

#[tauri::command]
pub async fn share_export(
    app: AppHandle,
    core: State<'_, Core>,
    instance_id: String,
    include_config: bool,
) -> CmdResult<Option<ExportResult>> {
    let instance = core.instances.read_instance(&instance_id).await.map_err(err)?;
    let name: String =
        instance.name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let picked = app
        .dialog()
        .file()
        .set_title("匯出模組包")
        .set_file_name(format!("{}.mrpack", name.trim_end_matches(['.', ' '])))
        .add_filter("Modrinth 模組包", &["mrpack"])
        .blocking_save_file();
    let Some(path) = picked.and_then(|p| p.into_path().ok()) else { return Ok(None) };
    core.content.export_instance(&instance_id, path, include_config).await.map(Some).map_err(err)
}

#[tauri::command]
pub async fn content_discard_pack(core: State<'_, Core>, token: String) -> CmdResult<()> {
    core.content.discard_pack(&token).await;
    Ok(())
}

#[tauri::command]
pub async fn downloads_accept_security(core: State<'_, Core>, id: String) -> CmdResult<()> {
    core.content.accept_security(&id).map_err(err)
}

#[derive(Deserialize)]
pub struct ImportPayload {
    token: String,
    name: String,
    #[serde(default, rename = "acceptRisk")]
    accept_risk: bool,
}

#[tauri::command]
pub async fn content_import_pack(core: State<'_, Core>, payload: ImportPayload) -> CmdResult<TaskRef> {
    core.content.import_pack(&payload.token, &payload.name, payload.accept_risk).await.map_err(err)
}

// ---------------------------------------------------------------- saves --

#[tauri::command]
pub async fn saves_list(core: State<'_, Core>, instance_id: String) -> CmdResult<SavesOverview> {
    core.instances.saves(&instance_id).await.map_err(err)
}

#[tauri::command]
pub async fn saves_backup(core: State<'_, Core>, instance_id: String, folder: String) -> CmdResult<String> {
    core.instances.backup_world(&instance_id, &folder).await.map_err(err)
}

#[tauri::command]
pub async fn saves_restore(core: State<'_, Core>, payload: RestorePayload) -> CmdResult<String> {
    core.instances.restore_world(payload).await.map_err(err)
}

/// Lets the user pick a zip and adds its world as a new one.
#[tauri::command]
pub async fn saves_import(app: AppHandle, core: State<'_, Core>, instance_id: String) -> CmdResult<Option<String>> {
    let picked = app
        .dialog()
        .file()
        .set_title("選擇世界的 zip 檔")
        .add_filter("世界備份", &["zip"])
        .blocking_pick_file();
    let Some(path) = picked.and_then(|p| p.into_path().ok()) else { return Ok(None) };
    core.instances.restore_archive(&instance_id, path, false).await.map(Some).map_err(err)
}

#[tauri::command]
pub async fn saves_copy(core: State<'_, Core>, payload: CopyWorldPayload) -> CmdResult<String> {
    core.instances.copy_world(payload).await.map_err(err)
}

#[tauri::command]
pub async fn saves_delete_backup(core: State<'_, Core>, instance_id: String, backup_id: String) -> CmdResult<()> {
    core.instances.delete_backup(&instance_id, &backup_id).await.map_err(err)
}

#[tauri::command]
pub async fn saves_open_backups(core: State<'_, Core>, instance_id: String) -> CmdResult<()> {
    core.instances.open_backups(&instance_id).await.map_err(err)
}

#[tauri::command]
pub fn saves_cancel(core: State<'_, Core>, instance_id: String) {
    core.instances.cancel_save_job(&instance_id);
}

// ------------------------------------------------------------- world map --

#[tauri::command]
pub async fn world_map_open(core: State<'_, Core>, instance_id: String, folder: String) -> CmdResult<WorldMapInfo> {
    core.world_maps.open(&instance_id, &folder).await.map_err(err)
}

#[tauri::command]
pub fn world_map_close(core: State<'_, Core>, session: u64) {
    core.world_maps.close(Some(session));
}

/// Where to start looking in a dimension without a player or spawn point.
#[tauri::command]
pub async fn world_map_start(
    core: State<'_, Core>,
    session: u64,
    dimension: String,
    cut: i32,
) -> CmdResult<Option<[i32; 2]>> {
    core.world_maps.with(session, move |world| world.start(&dimension, cut)).await.map_err(err)
}

/// RGBA pixels of one region.
#[tauri::command]
pub async fn world_map_tile(
    core: State<'_, Core>,
    session: u64,
    dimension: String,
    x: i32,
    z: i32,
    step: u32,
    cut: i32,
) -> CmdResult<Response> {
    core.world_maps
        .with(session, move |world| world.tile(&dimension, x, z, step, cut))
        .await
        .map(Response::new)
        .map_err(err)
}

/// 3D geometry of 4×4 chunks; the layout is described in `worldmap/mesh.rs`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn world_map_mesh(
    core: State<'_, Core>,
    session: u64,
    dimension: String,
    x: i32,
    z: i32,
    cut: i32,
    bounds: [i32; 4],
) -> CmdResult<Response> {
    let [x0, z0, x1, z1] = bounds;
    core.world_maps
        .with(session, move |world| world.mesh(&dimension, x, z, cut, Bounds { x0, z0, x1, z1 }))
        .await
        .map(Response::new)
        .map_err(err)
}

/// 16×16 RGBA pixels per texture, one after another.
#[tauri::command]
pub async fn world_map_textures(core: State<'_, Core>, session: u64, ids: Vec<u16>) -> CmdResult<Response> {
    core.world_maps.with(session, move |world| Ok(world.textures(&ids))).await.map(Response::new).map_err(err)
}

#[tauri::command]
pub async fn world_map_block(
    core: State<'_, Core>,
    session: u64,
    dimension: String,
    x: i32,
    z: i32,
    cut: i32,
) -> CmdResult<Option<BlockInfo>> {
    core.world_maps.with(session, move |world| world.block(&dimension, x, z, cut)).await.map_err(err)
}

// ---------------------------------------------------------------- skins --

#[tauri::command]
pub async fn skins_profile(core: State<'_, Core>) -> CmdResult<Option<SkinProfile>> {
    core.skins.profile().await.map_err(err)
}

#[tauri::command]
pub async fn skins_looks(core: State<'_, Core>) -> CmdResult<Vec<LookView>> {
    core.skins.looks().await.map_err(err)
}

#[tauri::command]
pub async fn skins_import(app: AppHandle, core: State<'_, Core>) -> CmdResult<Option<Look>> {
    let picked = app.dialog().file().set_title("選擇皮膚圖片").add_filter("PNG 圖片", &["png"]).blocking_pick_file();
    let Some(path) = picked.and_then(|p| p.into_path().ok()) else { return Ok(None) };
    core.skins.import(&path).await.map(Some).map_err(err)
}

#[tauri::command]
pub async fn skins_save_current(core: State<'_, Core>) -> CmdResult<Look> {
    core.skins.save_current().await.map_err(err)
}

#[tauri::command]
pub async fn skins_update(core: State<'_, Core>, payload: UpdateLookPayload) -> CmdResult<()> {
    core.skins.update(payload).await.map_err(err)
}

#[tauri::command]
pub async fn skins_delete(core: State<'_, Core>, id: String) -> CmdResult<()> {
    core.skins.delete(&id).await.map_err(err)
}

#[tauri::command]
pub async fn skins_apply(core: State<'_, Core>, payload: ApplyLookPayload) -> CmdResult<ApplyResult> {
    core.skins.apply(payload).await.map_err(err)
}

// -------------------------------------------- play time and screenshots --

#[tauri::command]
pub async fn playtime_stats(core: State<'_, Core>) -> CmdResult<PlaytimeStats> {
    core.instances.playtime_stats().await.map_err(err)
}

#[tauri::command]
pub async fn screenshots_list(core: State<'_, Core>) -> CmdResult<Vec<Screenshot>> {
    core.instances.screenshots().await.map_err(err)
}

#[tauri::command]
pub async fn screenshots_thumbnail(core: State<'_, Core>, item: ScreenshotRef) -> CmdResult<String> {
    core.instances.screenshot_thumbnail(item).await.map_err(err)
}

#[tauri::command]
pub async fn screenshots_image(core: State<'_, Core>, item: ScreenshotRef) -> CmdResult<String> {
    core.instances.screenshot_image(item).await.map_err(err)
}

#[tauri::command]
pub async fn screenshots_delete(core: State<'_, Core>, item: ScreenshotRef) -> CmdResult<()> {
    core.instances.delete_screenshot(item).await.map_err(err)
}

#[tauri::command]
pub async fn screenshots_open(core: State<'_, Core>, item: ScreenshotRef) -> CmdResult<()> {
    core.instances.open_screenshot(item).map_err(err)
}

// --------------------------------------------------------------- groups --

#[tauri::command]
pub async fn groups_list(core: State<'_, Core>) -> CmdResult<Vec<InstanceGroup>> {
    Ok(core.instances.groups().await)
}

#[tauri::command]
pub async fn groups_create(core: State<'_, Core>, name: String) -> CmdResult<Vec<InstanceGroup>> {
    core.instances.create_group(&name).await.map_err(err)
}

#[tauri::command]
pub async fn groups_rename(core: State<'_, Core>, name: String, new_name: String) -> CmdResult<Vec<InstanceGroup>> {
    core.instances.rename_group(&name, &new_name).await.map_err(err)
}

#[tauri::command]
pub async fn groups_delete(core: State<'_, Core>, name: String) -> CmdResult<Vec<InstanceGroup>> {
    core.instances.delete_group(&name).await.map_err(err)
}

#[tauri::command]
pub async fn groups_set_collapsed(core: State<'_, Core>, name: String, collapsed: bool) -> CmdResult<Vec<InstanceGroup>> {
    core.instances.set_group_collapsed(&name, collapsed).await.map_err(err)
}

#[tauri::command]
pub async fn instance_set_group(
    core: State<'_, Core>,
    instance_id: String,
    group: Option<String>,
) -> CmdResult<Vec<InstanceGroup>> {
    core.instances.set_instance_group(&instance_id, group.as_deref()).await.map_err(err)
}

// --------------------------------------------------------------- import --

#[tauri::command]
pub fn import_locations() -> Vec<ImportLocation> {
    idea_core::import::default_locations()
}

#[tauri::command]
pub async fn import_choose_directory(app: AppHandle, start: Option<String>) -> CmdResult<Option<String>> {
    let mut dialog = app.dialog().file().set_title("選擇其他啟動器的實例資料夾");
    if let Some(start) = start.filter(|s| std::path::Path::new(s).is_dir()) {
        dialog = dialog.set_directory(start);
    }
    Ok(dialog.blocking_pick_folder().and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn import_scan(launcher: ImportLauncher, path: String) -> CmdResult<ImportScan> {
    tokio::task::spawn_blocking(move || idea_core::import::scan(launcher, std::path::Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
pub async fn import_instances(core: State<'_, Core>, payload: ImportInstancesPayload) -> CmdResult<Vec<TaskRef>> {
    core.content.import_instances(payload).await.map_err(err)
}

// ------------------------------------------------------- crash diagnosis --

#[tauri::command]
pub async fn crash_diagnose(
    core: State<'_, Core>,
    instance_id: String,
) -> CmdResult<Option<idea_core::crash::CrashDiagnosis>> {
    core.diagnose_crash(&instance_id).await.map_err(|e| {
        core.logs.error(format!("崩潰診斷失敗：{e:#}"), "崩潰診斷");
        err(e)
    })
}

#[tauri::command]
pub async fn crash_apply_fix(
    core: State<'_, Core>,
    instance_id: String,
    action: idea_core::crash::FixAction,
) -> CmdResult<String> {
    let result = core.apply_crash_fix(&instance_id, action).await.map_err(err)?;
    core.logs.write(&result, "崩潰診斷", LogLevel::Info, Some(&instance_id));
    Ok(result)
}

#[tauri::command]
pub async fn crash_open_file(core: State<'_, Core>, instance_id: String, path: String) -> CmdResult<()> {
    let path = core.crash_file_path(&instance_id, &path).await.map_err(err)?;
    idea_core::util::open_path(&path).map_err(err)
}
