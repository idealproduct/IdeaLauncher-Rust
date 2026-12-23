export interface World {
  folder: string;
  name?: string;
  lastPlayed?: number;
  gameType?: number;
  hardcore: boolean;
  version?: string;
  size: number;
  icon?: string;
  inUse: boolean;
}
export interface WorldBackup {
  id: string;
  fileName: string;
  size: number;
  instanceId: string;
  instanceName: string;
  minecraftVersion: string;
  folder: string;
  worldName: string;
  createdAt: number;
  /** Made before the launcher replaced the world. */
  automatic: boolean;
  /** Made by Minecraft's own backup button. */
  fromGame: boolean;
}
export interface SavesOverview {
  worlds: World[];
  backups: WorldBackup[];
}
export interface SavesProgress {
  instanceId: string;
  message: string;
  percent: number;
}

export function gameModeLabel(world: World): string {
  if (world.hardcore) return "極限";
  return ["生存", "創造", "冒險", "旁觀"][world.gameType ?? 0] ?? "生存";
}
