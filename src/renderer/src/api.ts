// Tauri implementation of the `window.api` bridge the UI used under Electron.
// Command names mirror the old IPC channels; see src-tauri/src/commands.rs.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

type Callback<T> = (value: T) => void;

function subscribe<T>(event: string, callback: Callback<T>): () => void {
  let disposed = false;
  let unlisten: UnlistenFn | undefined;
  void listen<T>(event, (e) => callback(e.payload)).then((fn) => {
    if (disposed) fn();
    else unlisten = fn;
  });
  return () => {
    disposed = true;
    unlisten?.();
  };
}

// Tauri rejects with the Rust error string; keep `Error` semantics for the UI.
async function call<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    throw error instanceof Error ? error : new Error(String(error));
  }
}

const api: Window["api"] = {
  getLogs: () => call("logs_list"),
  writeLog: (message, level) => call("logs_renderer", { message, level }),
  onLogsChanged: (cb) => subscribe("logs:changed", cb),

  loginMicrosoft: () => call("auth_microsoft"),
  getAccounts: () => call("auth_get_accounts"),
  getSelectedAccount: () => call("auth_get_selected_account"),
  setSelectedAccount: (xuid) => call("auth_set_selected_account", { xuid }),
  logout: (xuid) => call("auth_logout", { xuid }),

  getMinecraftVersions: () => call("get_minecraft_versions"),
  getGpuAdapters: () => call("get_gpus"),
  scanJava: () => call("java_scan"),
  chooseJava: () => call("java_choose"),
  getBackdropLuma: (cols) =>
    call("appearance_backdrop_luma", { cols: cols ?? null }),
  setClearMode: (enabled) =>
    call("appearance_set_clear_mode", { enabled }),
  getInstances: () => call("get_instances"),
  getInstanceGroups: () => call("groups_list"),
  createInstanceGroup: (name) => call("groups_create", { name }),
  renameInstanceGroup: (name, newName) =>
    call("groups_rename", { name, newName }),
  deleteInstanceGroup: (name) => call("groups_delete", { name }),
  setInstanceGroupCollapsed: (name, collapsed) =>
    call("groups_set_collapsed", { name, collapsed }),
  setInstanceGroup: (instanceId, group) =>
    call("instance_set_group", { instanceId, group: group ?? null }),
  getImportLocations: () => call("import_locations"),
  chooseImportDirectory: (start) =>
    call("import_choose_directory", { start: start ?? null }),
  scanImport: (launcher, path) => call("import_scan", { launcher, path }),
  importInstances: (payload) => call("import_instances", { payload }),
  openInstanceDirectory: (instanceId) =>
    call("open_instance_directory", { instanceId }),
  openContentDirectory: (instanceId, folder) =>
    call("open_content_directory", { instanceId, folder }),
  verifyInstance: (instanceId) => call("verify_instance", { instanceId }),
  getLocalContent: (instanceId) => call("content_local_list", { instanceId }),
  setContentEnabled: (payload) => call("content_set_enabled", { payload }),
  removeContent: (payload) => call("content_remove", { payload }),
  getContentUpdates: (instanceId) => call("content_updates", { instanceId }),
  checkAppUpdate: () => call("app_check_update"),
  installAppUpdate: () => call("app_install_update"),
  onAppUpdateProgress: (cb) => subscribe("updater:progress", cb),
  updateInstance: (payload) => call("update_instance", { payload }),
  setInstanceServer: (instanceId, server) =>
    call("instance_set_server", { instanceId, server: server ?? null }),
  pingServer: (address) => call("server_ping", { address }),
  getServerShortcuts: () => call("server_shortcuts"),
  addServerShortcut: (shortcut) =>
    call("server_shortcut_add", { shortcut }),
  removeServerShortcut: (id) => call("server_shortcut_remove", { id }),
  launchServerShortcut: (id) => call("server_shortcut_launch", { id }),
  launchInstance: (instanceId) => call("launch_instance", { instanceId }),
  stopInstance: (instanceId) => call("stop_instance", { instanceId }),
  getProcessStates: () => call("get_process_states"),
  onProcessState: (cb) => subscribe("instance-process-state", cb),
  diagnoseCrash: (instanceId) => call("crash_diagnose", { instanceId }),
  applyCrashFix: (instanceId, action) =>
    call("crash_apply_fix", { instanceId, action }),
  openCrashFile: (instanceId, path) =>
    call("crash_open_file", { instanceId, path }),
  getGlobalSettings: () => call("get_global_settings"),
  saveGlobalSettings: (settings) => call("save_global_settings", { settings }),
  deleteInstance: (instanceId, deleteFiles = false) =>
    call("delete_instance", { instanceId, deleteFiles }),
  createInstance: (payload) => call("instances_enqueue", { payload }),
  onInstanceInstallProgress: (cb) => subscribe("install-progress", cb),
  onInstanceLog: (cb) => subscribe("instance-log", cb),

  getDownloads: () => call("downloads_list"),
  acceptDownloadRisk: (id) => call("downloads_accept_security", { id }),
  cancelDownload: (id) => call("downloads_cancel", { id }),
  setDownloadConcurrency: (value) =>
    call("downloads_set_concurrency", { value }),
  getDownloadSettings: () => call("downloads_settings"),
  chooseDownloadDirectory: () => call("downloads_choose_directory"),
  resetDownloadDirectory: () => call("downloads_reset_directory"),
  openDownloadDirectory: (id) => call("downloads_open_directory", { id }),
  openRestrictedDownloads: (id) => call("downloads_open_restricted", { id }),
  selectDownloadFiles: (id) => call("downloads_select_files", { id }),
  onDownloadsChanged: (cb) => subscribe("downloads:changed", cb),

  getStorageInfo: () => call("storage_info"),
  chooseStorageDirectory: () => call("storage_choose_directory"),
  planStorageMove: (path) => call("storage_plan", { path: path ?? null }),
  moveStorage: (path, removeSource) =>
    call("storage_move", { path: path ?? null, removeSource }),
  cancelStorageMove: () => call("storage_cancel_move"),
  onStorageProgress: (cb) => subscribe("storage:progress", cb),
  restartApp: () => call("app_restart"),

  prepareShareCode: (text) => call("share_prepare_code", { text }),
  shareInstance: (instanceId) => call("share_instance", { instanceId }),
  exportInstance: (instanceId, includeConfig) =>
    call("share_export", { instanceId, includeConfig }),

  getSaves: (instanceId) => call("saves_list", { instanceId }),
  backupWorld: (instanceId, folder) =>
    call("saves_backup", { instanceId, folder }),
  restoreWorld: (payload) => call("saves_restore", { payload }),
  importWorld: (instanceId) => call("saves_import", { instanceId }),
  copyWorld: (payload) => call("saves_copy", { payload }),
  deleteWorldBackup: (instanceId, backupId) =>
    call("saves_delete_backup", { instanceId, backupId }),
  openWorldBackups: (instanceId) => call("saves_open_backups", { instanceId }),
  cancelSaveJob: (instanceId) => call("saves_cancel", { instanceId }),
  onSavesProgress: (cb) => subscribe("saves:progress", cb),
  openWorldMap: (instanceId, folder) =>
    call("world_map_open", { instanceId, folder }),
  closeWorldMap: (session) => call("world_map_close", { session }),
  getMapStart: (request) => call("world_map_start", { ...request }),
  getMapTile: (request) => call("world_map_tile", { ...request }),
  getMapMesh: (request) => call("world_map_mesh", { ...request }),
  getMapTextures: (session, ids) =>
    call("world_map_textures", { session, ids }),
  getMapBlock: (request) => call("world_map_block", { ...request }),

  getSkinProfile: () => call("skins_profile"),
  getLooks: () => call("skins_looks"),
  importSkin: () => call("skins_import"),
  saveCurrentSkin: () => call("skins_save_current"),
  updateLook: (payload) => call("skins_update", { payload }),
  deleteLook: (id) => call("skins_delete", { id }),
  applyLook: (payload) => call("skins_apply", { payload }),

  getPlaytime: () => call("playtime_stats"),
  getScreenshots: () => call("screenshots_list"),
  getScreenshotThumbnail: (item) => call("screenshots_thumbnail", { item }),
  getScreenshotImage: (item) => call("screenshots_image", { item }),
  deleteScreenshot: (item) => call("screenshots_delete", { item }),
  openScreenshot: (item) => call("screenshots_open", { item }),

  enqueuePack: (payload) => call("content_enqueue_pack", { payload }),
  getContentConfiguration: () => call("content_configured"),
  searchContent: (query) => call("content_search", { query }),
  getContentFiles: (payload) => call("content_files", { payload }),
  openContentProject: (projectId) =>
    call("content_open_project", { projectId }),
  installContent: (payload) => call("content_install", { payload }),
  preparePack: () => call("content_prepare_pack"),
  discardPack: (token) => call("content_discard_pack", { token }),
  importPack: (payload) => call("content_import_pack", { payload }),
};

window.api = api;

export default api;
