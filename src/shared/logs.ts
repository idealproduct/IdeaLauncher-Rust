export interface LauncherLog {
  id: number;
  timestamp: string;
  level: "info" | "warn" | "error";
  source: string;
  sourceId?: string;
  message: string;
}
export const LOG_LIMIT = 10000;
