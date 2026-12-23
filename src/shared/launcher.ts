export const settingKeys = [
  "memory",
  "jvmArgs",
  "javaPathOverride",
  "gpuAdapter",
] as const;
export type SettingKey = (typeof settingKeys)[number];

export interface LaunchSettings {
  minMemory: number;
  maxMemory: number;
  jvmArgs: string[];
  javaPathOverride?: string;
  gpuAdapter?: string;
}

export interface GlobalSettings extends LaunchSettings {
  forcedSettings: SettingKey[];
}

export const defaultGlobalSettings: GlobalSettings = {
  minMemory: 1024,
  maxMemory: 4096,
  jvmArgs: [],
  forcedSettings: [],
};

export interface InstanceSummary extends LaunchSettings {
  icon?: string;
  id: string;
  name: string;
  minecraftVersion: string;
  loader: "vanilla" | "forge" | "fabric" | "neoforge";
  javaMajorVersion: number;
  offlineMode: boolean;
  offlineUsername?: string;
  inheritedSettings: SettingKey[];
  group?: string;
  server?: ServerBinding;
}

export type UpdateInstancePayload = Omit<
  InstanceSummary,
  "minecraftVersion" | "loader" | "javaMajorVersion" | "group" | "server"
>;

/** Server shortcut: the multiplayer server an instance is bound to. */
export interface ServerBinding {
  /** `host`, `host:port` or `[ipv6]:port`. */
  address: string;
  /** Join the server as soon as the game starts. */
  autoJoin: boolean;
}

/** Home page shortcut: launch an instance and join a server. */
export interface ServerShortcut {
  id: string;
  instanceId: string;
  /** Shown instead of the address when set. */
  name?: string;
  address: string;
}

export interface NewServerShortcut {
  instanceId: string;
  name?: string;
  address: string;
}

export interface MotdSpan {
  text: string;
  /** `#rrggbb` */
  color?: string;
  bold?: boolean;
  italic?: boolean;
  underlined?: boolean;
  strikethrough?: boolean;
  obfuscated?: boolean;
}

export interface ServerStatus {
  address: string;
  versionName: string;
  protocol: number;
  playersOnline: number;
  playersMax: number;
  playerSample: string[];
  motd: MotdSpan[];
  motdText: string;
  favicon?: string;
  latencyMs: number;
}

export interface InstanceGroup {
  name: string;
  collapsed: boolean;
}

export type ImportLauncher = "curseforge" | "prism";

export interface ImportLocation {
  launcher: ImportLauncher;
  path: string;
  found: boolean;
}

export interface ImportCandidate {
  launcher: ImportLauncher;
  sourcePath: string;
  name: string;
  minecraftVersion: string;
  loader?: InstanceSummary["loader"] | null;
  loaderLabel: string;
  loaderVersion?: string | null;
  group?: string | null;
  icon?: string | null;
  sizeBytes: number;
  warnings: string[];
  settings: string[];
  error?: string | null;
}

export interface ImportScan {
  candidates: ImportCandidate[];
  groups: InstanceGroup[];
}

export interface ImportInstancesPayload {
  instances: {
    launcher: ImportLauncher;
    sourcePath: string;
    name: string;
    group?: string;
  }[];
  groups: InstanceGroup[];
}

export interface GpuAdapterSummary {
  id: string;
  name: string;
  vendorId: string;
  deviceId: string;
  subsysId: string;
}

export interface JavaInstall {
  path: string;
  major: number;
  version: string;
  vendor: string;
  arch: string;
  jdk: boolean;
  source: string;
  /** Runs natively on this computer; others are never picked automatically. */
  native: boolean;
}

export interface JavaScan {
  installs: JavaInstall[];
  /** Automatic choice per version the instances need; no path = download. */
  picks: { major: number; path: string | null }[];
}

export interface InstanceProcessState {
  instanceId: string;
  status: "starting" | "running" | "stopping" | "exited" | "failed";
  pid?: number;
  startedAt: string;
  exitCode?: number | null;
  error?: string;
  stopped?: boolean;
  /** Server joined on launch, if any. */
  server?: string;
}

export function isProcessActive(state?: InstanceProcessState): boolean {
  return !!state && ["starting", "running", "stopping"].includes(state.status);
}

export function validateLaunchSettings(settings: LaunchSettings): void {
  if (
    !settings ||
    !Number.isInteger(settings.minMemory) ||
    !Number.isInteger(settings.maxMemory) ||
    settings.minMemory < 256 ||
    settings.maxMemory < settings.minMemory ||
    settings.maxMemory > 65536
  ) {
    throw new Error(
      "記憶體必須介於 256 MB 至 65536 MB，且最大值不可小於最小值",
    );
  }
  if (
    !Array.isArray(settings.jvmArgs) ||
    settings.jvmArgs.some(
      (arg) => typeof arg !== "string" || /[\r\n\0]/.test(arg),
    )
  ) {
    throw new Error("JVM 參數格式不正確，請每行輸入一個參數");
  }
  if (
    settings.javaPathOverride !== undefined &&
    typeof settings.javaPathOverride !== "string"
  ) {
    throw new Error("Java 路徑格式不正確");
  }
  if (
    settings.gpuAdapter !== undefined &&
    (typeof settings.gpuAdapter !== "string" ||
      !/^[0-9A-F]{4}&[0-9A-F]{4}&[0-9A-F]{8}$/i.test(settings.gpuAdapter))
  ) {
    throw new Error("GPU 設定格式不正確");
  }
}

export function validateSettingKeys(
  keys: unknown,
): asserts keys is SettingKey[] {
  if (!Array.isArray(keys) || keys.some((key) => !settingKeys.includes(key))) {
    throw new Error("設定繼承選項不正確");
  }
}

export function resolveLaunchSettings<
  T extends LaunchSettings & { inheritedSettings?: SettingKey[] },
>(instance: T, global: GlobalSettings): T {
  const resolved = { ...instance };
  const useGlobal = (key: SettingKey): boolean =>
    global.forcedSettings.includes(key) ||
    !!instance.inheritedSettings?.includes(key);
  if (useGlobal("memory")) {
    resolved.minMemory = global.minMemory;
    resolved.maxMemory = global.maxMemory;
  }
  if (useGlobal("jvmArgs")) resolved.jvmArgs = [...global.jvmArgs];
  if (useGlobal("javaPathOverride"))
    resolved.javaPathOverride = global.javaPathOverride;
  if (useGlobal("gpuAdapter")) resolved.gpuAdapter = global.gpuAdapter;
  return resolved;
}
