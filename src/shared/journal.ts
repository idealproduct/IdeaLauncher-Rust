export interface InstancePlaytime {
  instanceId: string;
  name: string;
  /** Milliseconds. */
  played: number;
  sessions: number;
  lastPlayed: number;
  running: boolean;
}
export interface PlaytimeStats {
  total: number;
  sessions: number;
  since?: number;
  instances: InstancePlaytime[];
  /** The last 30 days, oldest first. */
  days: { date: string; played: number }[];
}
export interface ScreenshotRef {
  instanceId: string;
  fileName: string;
}
export interface Screenshot extends ScreenshotRef {
  instanceName: string;
  size: number;
  modified: number;
}

export function formatPlaytime(ms: number): string {
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) return ms > 0 ? "不到 1 分鐘" : "0 分鐘";
  const hours = Math.floor(minutes / 60);
  if (!hours) return `${minutes} 分鐘`;
  return minutes % 60 ? `${hours} 小時 ${minutes % 60} 分` : `${hours} 小時`;
}
