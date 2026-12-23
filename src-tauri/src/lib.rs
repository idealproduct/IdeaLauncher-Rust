mod commands;
mod presence;
mod restricted;
mod storage;
mod updater;

use idea_core::events::EventSink;
use idea_core::paths::LauncherPaths;
use idea_core::Core;
use idea_core::icon_cutout::IconCutout;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

/// WebView2 arguments; must match `additionalBrowserArgs` in tauri.conf.json, because every webview of the app shares one WebView2 environment. Keeps wry's defaults and asks for the high-performance (discrete) GPU, so the glass effects do not stutter on a laptop's iGPU.
pub(crate) const BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --force_high_performance_gpu";

/// Forwards core events to every webview, like `webContents.send` did, and
/// feeds instance process states to Discord Rich Presence.
struct TauriSink(AppHandle, presence::Presence);

impl EventSink for TauriSink {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        if event == idea_core::events::names::PROCESS_STATE {
            if let Ok(state) = serde_json::from_value(payload.clone()) {
                self.1.on_process_state(state);
            }
        }
        if let Some(window) = self.0.get_webview_window("main") {
            let _ = window.emit(event, payload);
        }
    }
}

/// The window as an integer HWND for [`IconCutout`]; 0 off Windows.
pub(crate) fn window_handle(window: &tauri::Window) -> isize {
    #[cfg(windows)]
    {
        window.hwnd().map(|hwnd| hwnd.0 as isize).unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        0
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Truly transparent background: desktop icons hidden behind the window.
    // Created first so a stale cut-out from a crash is removed at once.
    let cutout = Arc::new(IconCutout::new(idea_core::storage::default_data_dir().join("icon-cutout.active")));
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        idea_core::icon_cutout::force_clear();
        default_hook(info);
    }));
    let exit_cutout = cutout.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updater::PendingUpdate::default())
        .manage(storage::StorageMove::default())
        .manage(cutout)
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            let cutout = window.state::<Arc<IconCutout>>();
            match event {
                WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
                | WindowEvent::Focused(_) => {
                    if cutout.enabled() {
                        cutout.sync_window(window_handle(window));
                    }
                }
                WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed => cutout.clear(),
                _ => {}
            }
        })
        .setup(|app| {
            let paths = LauncherPaths::default_paths();
            let presence = presence::Presence::start(paths.clone());
            let core = Core::new(paths, std::sync::Arc::new(TauriSink(app.handle().clone(), presence)));
            let browser = restricted::RestrictedBrowser::new(app.handle().clone(), core.clone());
            let hook_browser = browser.clone();
            core.content.set_finish_hook(std::sync::Arc::new(move |task_id: &str| hook_browser.finish(task_id)));
            app.manage(core);
            app.manage(browser);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            updater::app_check_update,
            updater::app_install_update,
            commands::logs_list,
            commands::logs_renderer,
            commands::auth_microsoft,
            commands::auth_get_accounts,
            commands::auth_get_selected_account,
            commands::auth_set_selected_account,
            commands::auth_logout,
            commands::get_minecraft_versions,
            commands::get_gpus,
            commands::java_scan,
            commands::java_choose,
            commands::appearance_set_clear_mode,
            commands::appearance_backdrop_luma,
            commands::get_instances,
            commands::open_instance_directory,
            commands::open_content_directory,
            commands::verify_instance,
            commands::update_instance,
            commands::instance_set_server,
            commands::server_ping,
            commands::server_shortcuts,
            commands::server_shortcut_add,
            commands::server_shortcut_remove,
            commands::server_shortcut_launch,
            commands::launch_instance,
            commands::stop_instance,
            commands::get_process_states,
            commands::get_global_settings,
            commands::save_global_settings,
            commands::delete_instance,
            commands::instances_enqueue,
            commands::downloads_list,
            commands::downloads_cancel,
            commands::downloads_set_concurrency,
            commands::downloads_settings,
            commands::downloads_choose_directory,
            commands::downloads_reset_directory,
            commands::downloads_open_directory,
            commands::downloads_open_restricted,
            commands::downloads_select_files,
            commands::content_enqueue_pack,
            commands::content_configured,
            commands::content_search,
            commands::content_files,
            commands::content_open_project,
            commands::content_install,
            commands::content_local_list,
            commands::content_set_enabled,
            commands::content_remove,
            commands::content_updates,
            commands::content_prepare_pack,
            commands::downloads_accept_security,
            commands::content_discard_pack,
            commands::content_import_pack,
            commands::share_prepare_code,
            commands::share_instance,
            commands::share_export,
            commands::saves_list,
            commands::saves_backup,
            commands::saves_restore,
            commands::saves_import,
            commands::saves_copy,
            commands::saves_delete_backup,
            commands::saves_open_backups,
            commands::saves_cancel,
            commands::world_map_open,
            commands::world_map_close,
            commands::world_map_start,
            commands::world_map_tile,
            commands::world_map_mesh,
            commands::world_map_textures,
            commands::world_map_block,
            commands::skins_profile,
            commands::skins_looks,
            commands::skins_import,
            commands::skins_save_current,
            commands::skins_update,
            commands::skins_delete,
            commands::skins_apply,
            commands::playtime_stats,
            commands::screenshots_list,
            commands::screenshots_thumbnail,
            commands::screenshots_image,
            commands::screenshots_delete,
            commands::screenshots_open,
            commands::groups_list,
            commands::groups_create,
            commands::groups_rename,
            commands::groups_delete,
            commands::groups_set_collapsed,
            commands::instance_set_group,
            commands::import_locations,
            commands::import_choose_directory,
            commands::import_scan,
            commands::import_instances,
            commands::crash_diagnose,
            commands::crash_apply_fix,
            commands::crash_open_file,
            storage::storage_info,
            storage::storage_choose_directory,
            storage::storage_plan,
            storage::storage_move,
            storage::storage_cancel_move,
            storage::app_restart,
        ])
        .build(tauri::generate_context!())
        .expect("error while running IdeaLauncher")
        .run(move |_, event| {
            if let tauri::RunEvent::Exit = event {
                exit_cutout.clear();
            }
        });
}
