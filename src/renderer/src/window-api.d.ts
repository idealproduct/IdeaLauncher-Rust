import type { ExportResult, ShareSummary } from "../../shared/share";
import type { ApplyResult, Look, SkinProfile } from "../../shared/skins";
import type {
  PlaytimeStats,
  Screenshot,
  ScreenshotRef,
} from "../../shared/journal";
import type { SavesOverview, SavesProgress } from "../../shared/saves";
import type { MapArea, MapBlock, WorldMapInfo } from "../../shared/worldmap";
import type { LauncherLog } from "../../shared/logs";
import type { CrashDiagnosis, CrashFixAction } from "../../shared/crash";
import type {
  ContentSearch,
  ContentProject,
  ContentFile,
  ContentPage,
  DownloadTask,
  ContentKind,
  PackPreview,
  LocalContent,
  ContentUpdate,
} from "../../shared/content";
import type {
  GlobalSettings,
  GpuAdapterSummary,
  ImportInstancesPayload,
  ImportLauncher,
  ImportLocation,
  ImportScan,
  InstanceGroup,
  InstanceSummary,
  InstanceProcessState,
  JavaInstall,
  JavaScan,
  NewServerShortcut,
  ServerBinding,
  ServerShortcut,
  ServerStatus,
  UpdateInstancePayload,
} from "../../shared/launcher";

export interface MinecraftVersion {
  id: string;
  type: string;
  url: string;
  time: string;
  releaseTime: string;
  sha1?: string;
}

export interface StorageInfo {
  current: string;
  default: string;
  isDefault: boolean;
  /** False when the folder cannot be reached, such as an unplugged drive. */
  available: boolean;
}

export interface StorageMovePlan {
  /** Where the data will live (may be an IdeaLauncher subfolder of the chosen one). */
  target: string;
  /** useExisting: the folder already holds launcher data; nothing is copied. */
  mode: "copy" | "useExisting";
  files: number;
  bytes: number;
  freeBytes?: number | null;
}

export interface StorageMoveProgress {
  phase: "scanning" | "copying" | "updating" | "cleaning";
  copiedFiles: number;
  totalFiles: number;
  copiedBytes: number;
  totalBytes: number;
  currentFile?: string;
}

export interface StorageMoveResult {
  target: string;
  mode: StorageMovePlan["mode"];
  copiedFiles: number;
  copiedBytes: number;
  removedSource: boolean;
  leftovers: string[];
}

export interface AppUpdateInfo {
  version: string;
  currentVersion: string;
  notes?: string;
  date?: string;
}

export interface VerifyReport {
  checked: number;
  repaired: number;
}

interface AccountSummary {
  username: string;
  xboxXuid: string;
  avatar?: string;
  expiresAt: number;
  isExpired: boolean;
}

declare global {
  interface Window {
    api: {
      getLogs(): Promise<LauncherLog[]>;
      writeLog(
        message: string,
        level?: "info" | "warn" | "error",
      ): Promise<void>;
      onLogsChanged(callback: (entries: LauncherLog[]) => void): () => void;
      getDownloads(): Promise<DownloadTask[]>;
      cancelDownload(id: string): Promise<void>;
      acceptDownloadRisk(id: string): Promise<void>;
      setDownloadConcurrency(value: number): Promise<{
        directory: string;
        concurrency: number;
        recommendedConcurrency: number;
      }>;
      getDownloadSettings(): Promise<{
        directory: string;
        concurrency: number;
        recommendedConcurrency: number;
      }>;
      chooseDownloadDirectory(): Promise<{
        directory: string;
        concurrency: number;
        recommendedConcurrency: number;
      }>;
      resetDownloadDirectory(): Promise<{
        directory: string;
        concurrency: number;
        recommendedConcurrency: number;
      }>;
      openDownloadDirectory(id?: string): Promise<void>;
      openRestrictedDownloads(id: string): Promise<void>;
      selectDownloadFiles(
        id: string,
      ): Promise<{ matched: number; rejected: string[] }>;
      onDownloadsChanged(callback: (tasks: DownloadTask[]) => void): () => void;
      getStorageInfo(): Promise<StorageInfo>;
      chooseStorageDirectory(): Promise<string | null>;
      /** Omit path for the default folder. */
      planStorageMove(path?: string): Promise<StorageMovePlan>;
      moveStorage(
        path: string | undefined,
        removeSource: boolean,
      ): Promise<StorageMoveResult>;
      cancelStorageMove(): Promise<void>;
      onStorageProgress(
        callback: (progress: StorageMoveProgress) => void,
      ): () => void;
      restartApp(): Promise<void>;
      enqueuePack(payload: {
        projectId: number;
        fileId: number;
        name: string;
      }): Promise<{ taskId: string }>;
      getContentConfiguration(): Promise<{ configured: boolean }>;
      searchContent(query: ContentSearch): Promise<ContentPage<ContentProject>>;
      getContentFiles(payload: {
        projectId: number;
        index?: number;
        gameVersion?: string;
        loader?: InstanceSummary["loader"];
      }): Promise<ContentPage<ContentFile>>;
      openContentProject(projectId: number): Promise<void>;
      installContent(payload: {
        projectId: number;
        fileId: number;
        instanceId: string;
        name?: string;
        kind?: ContentKind;
      }): Promise<{ taskId: string }>;
      preparePack(selection?: {
        projectId: number;
        fileId: number;
      }): Promise<PackPreview | null>;
      discardPack(token: string): Promise<void>;
      importPack(payload: {
        token: string;
        name: string;
        acceptRisk?: boolean;
      }): Promise<{ taskId: string }>;
      prepareShareCode(text: string): Promise<PackPreview>;
      shareInstance(instanceId: string): Promise<ShareSummary>;
      /** Asks where to save; `null` when the user cancels. */
      exportInstance(
        instanceId: string,
        includeConfig: boolean,
      ): Promise<ExportResult | null>;
      getSaves(instanceId: string): Promise<SavesOverview>;
      /** Resolves to the file name of the new zip. */
      backupWorld(instanceId: string, folder: string): Promise<string>;
      /** Restores and copies resolve to the folder the world went to. */
      restoreWorld(payload: {
        instanceId: string;
        backupId: string;
        replace: boolean;
      }): Promise<string>;
      importWorld(instanceId: string): Promise<string | null>;
      copyWorld(payload: {
        instanceId: string;
        folder: string;
        targetId: string;
      }): Promise<string>;
      deleteWorldBackup(instanceId: string, backupId: string): Promise<void>;
      openWorldBackups(instanceId: string): Promise<void>;
      cancelSaveJob(instanceId: string): Promise<void>;
      onSavesProgress(callback: (value: SavesProgress) => void): () => void;
      /** Opens a world for reading only; closes the one opened before. */
      openWorldMap(instanceId: string, folder: string): Promise<WorldMapInfo>;
      closeWorldMap(session: number): Promise<void>;
      /** A place with terrain, or `null` when none was found. */
      getMapStart(
        request: Omit<MapArea, "x" | "z">,
      ): Promise<[number, number] | null>;
      /** RGBA pixels, `512 / step` squared. */
      getMapTile(request: MapArea & { step: number }): Promise<ArrayBuffer>;
      /** `x` and `z` count tiles of 64 blocks; bounds are x0, z0, x1, z1. */
      getMapMesh(
        request: MapArea & { bounds: [number, number, number, number] },
      ): Promise<ArrayBuffer>;
      getMapTextures(session: number, ids: number[]): Promise<ArrayBuffer>;
      getMapBlock(request: MapArea): Promise<MapBlock | null>;
      /** `null` when nobody is signed in. */
      getSkinProfile(): Promise<SkinProfile | null>;
      getLooks(): Promise<Look[]>;
      importSkin(): Promise<Look | null>;
      saveCurrentSkin(): Promise<Look>;
      updateLook(
        payload: Pick<Look, "id" | "name" | "variant" | "cape">,
      ): Promise<void>;
      deleteLook(id: string): Promise<void>;
      /** Changes the account's skin and cape. */
      applyLook(payload: {
        id: string;
        accountId: string;
      }): Promise<ApplyResult>;
      getPlaytime(): Promise<PlaytimeStats>;
      getScreenshots(): Promise<Screenshot[]>;
      /** Pictures resolve to data URLs. */
      getScreenshotThumbnail(item: ScreenshotRef): Promise<string>;
      getScreenshotImage(item: ScreenshotRef): Promise<string>;
      deleteScreenshot(item: ScreenshotRef): Promise<void>;
      openScreenshot(item: ScreenshotRef): Promise<void>;
      loginMicrosoft(): Promise<unknown>;
      getAccounts(): Promise<AccountSummary[]>;
      getSelectedAccount(): Promise<string | undefined>;
      setSelectedAccount(xuid: string): Promise<unknown>;
      logout(xuid: string): Promise<AccountSummary[]>;
      getMinecraftVersions(): Promise<{
        success: boolean;
        data: MinecraftVersion[];
        error?: string;
      }>;
      getGpuAdapters(): Promise<GpuAdapterSummary[]>;
      scanJava(): Promise<JavaScan>;
      /** Asks for a Java executable; null when the dialog is dismissed. */
      chooseJava(): Promise<JavaInstall | null>;
      /** Truly transparent mode: show only the wallpaper (no icons, no other windows) behind the launcher. */
      setClearMode(enabled: boolean): Promise<void>;
      /** 真透明: brightness (0–255 luma grid) of the wallpaper behind the window; null when minimised. */
      getBackdropLuma(
        cols?: number,
      ): Promise<import("./adaptiveTone").LumaGrid | null>;
      getInstances(): Promise<InstanceSummary[]>;
      getInstanceGroups(): Promise<InstanceGroup[]>;
      createInstanceGroup(name: string): Promise<InstanceGroup[]>;
      renameInstanceGroup(
        name: string,
        newName: string,
      ): Promise<InstanceGroup[]>;
      deleteInstanceGroup(name: string): Promise<InstanceGroup[]>;
      setInstanceGroupCollapsed(
        name: string,
        collapsed: boolean,
      ): Promise<InstanceGroup[]>;
      setInstanceGroup(
        instanceId: string,
        group?: string,
      ): Promise<InstanceGroup[]>;
      getImportLocations(): Promise<ImportLocation[]>;
      chooseImportDirectory(start?: string): Promise<string | null>;
      scanImport(launcher: ImportLauncher, path: string): Promise<ImportScan>;
      importInstances(
        payload: ImportInstancesPayload,
      ): Promise<{ taskId: string }[]>;
      openInstanceDirectory(instanceId: string): Promise<void>;
      openContentDirectory(instanceId: string, folder: string): Promise<void>;
      verifyInstance(instanceId: string): Promise<VerifyReport>;
      getLocalContent(instanceId: string): Promise<LocalContent[]>;
      setContentEnabled(payload: {
        instanceId: string;
        path: string;
        enabled: boolean;
      }): Promise<string>;
      removeContent(payload: {
        instanceId: string;
        paths: string[];
      }): Promise<{ success: true }>;
      getContentUpdates(instanceId: string): Promise<ContentUpdate[]>;
      checkAppUpdate(): Promise<AppUpdateInfo | null>;
      installAppUpdate(): Promise<void>;
      onAppUpdateProgress(
        callback: (progress: { downloaded: number; total?: number }) => void,
      ): () => void;
      updateInstance(payload: UpdateInstancePayload): Promise<InstanceSummary>;
      setInstanceServer(
        instanceId: string,
        server?: ServerBinding,
      ): Promise<InstanceSummary>;
      pingServer(address: string): Promise<ServerStatus>;
      getServerShortcuts(): Promise<ServerShortcut[]>;
      addServerShortcut(shortcut: NewServerShortcut): Promise<ServerShortcut[]>;
      /** Removes only the shortcut, never the instance. */
      removeServerShortcut(id: string): Promise<ServerShortcut[]>;
      /** Starts the shortcut's instance and joins its server. */
      launchServerShortcut(id: string): Promise<{ success: true }>;
      launchInstance(instanceId: string): Promise<{ success: true }>;
      stopInstance(instanceId: string): Promise<{ success: true }>;
      getProcessStates(): Promise<InstanceProcessState[]>;
      onProcessState(
        callback: (state: InstanceProcessState) => void,
      ): () => void;
      diagnoseCrash(instanceId: string): Promise<CrashDiagnosis | null>;
      applyCrashFix(
        instanceId: string,
        action: CrashFixAction,
      ): Promise<string>;
      openCrashFile(instanceId: string, path: string): Promise<void>;
      getGlobalSettings(): Promise<GlobalSettings>;
      saveGlobalSettings(settings: GlobalSettings): Promise<GlobalSettings>;
      deleteInstance(
        instanceId: string,
        deleteFiles?: boolean,
      ): Promise<{ success: true }>;
      createInstance(payload: {
        name: string;
        version: string;
        loader: "vanilla" | "forge" | "fabric" | "neoforge";
      }): Promise<unknown>;
      onInstanceInstallProgress(
        callback: (percent: number) => void,
      ): () => void;
      onInstanceLog(
        callback: (log: {
          instanceId: string;
          instanceName: string;
          timestamp: string;
          message: string;
        }) => void,
      ): () => void;
    };
  }
}
