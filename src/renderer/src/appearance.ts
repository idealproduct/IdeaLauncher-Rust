// Appearance preferences (background theme). Stored locally per device: they
// only affect this launcher window, not game launches.
import { useSyncExternalStore } from "react";

/** transparent: painted copy of the wallpaper; clear: the window itself is see-through. */
export type BackgroundMode = "default" | "transparent" | "clear";

export interface AppearanceSettings {
  background: BackgroundMode;
  /** Darkening over the wallpaper, 0–80 (%). Keeps text readable. */
  wallpaperDim: number;
  /** Show animated wallpapers from Lively Wallpaper / Wallpaper Engine. */
  liveWallpaper: boolean;
  /** Live wallpaper frames per second while the launcher is focused. */
  liveFps: LiveFps;
}

export const liveFpsOptions = [10, 20, 30, 45, 60] as const;
export type LiveFps = (typeof liveFpsOptions)[number];

export const defaultAppearance: AppearanceSettings = {
  background: "default",
  wallpaperDim: 25,
  liveWallpaper: true,
  liveFps: 20,
};

function normalizeFps(value: unknown): LiveFps {
  return liveFpsOptions.find((option) => option === value) ?? defaultAppearance.liveFps;
}

const STORAGE_KEY = "idealauncher.appearance";
const listeners = new Set<() => void>();

function clampDim(value: unknown): number {
  const number = typeof value === "number" && Number.isFinite(value) ? value : defaultAppearance.wallpaperDim;
  return Math.min(80, Math.max(0, Math.round(number)));
}

function load(): AppearanceSettings {
  try {
    const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "null") as Partial<AppearanceSettings> | null;
    if (!raw || typeof raw !== "object") return defaultAppearance;
    return {
      background:
        raw.background === "transparent" || raw.background === "clear"
          ? raw.background
          : "default",
      wallpaperDim: clampDim(raw.wallpaperDim),
      liveWallpaper: raw.liveWallpaper !== false,
      liveFps: normalizeFps(raw.liveFps),
    };
  } catch {
    return defaultAppearance;
  }
}

let current = load();

export function getAppearance(): AppearanceSettings {
  return current;
}

export function setAppearance(patch: Partial<AppearanceSettings>): void {
  current = {
    ...current,
    ...patch,
    wallpaperDim: clampDim(patch.wallpaperDim ?? current.wallpaperDim),
    liveFps: normalizeFps(patch.liveFps ?? current.liveFps),
  };
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(current));
  } catch {
    // Storage full or unavailable: keep the in-memory value for this session.
  }
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useAppearance(): AppearanceSettings {
  return useSyncExternalStore(subscribe, getAppearance);
}
