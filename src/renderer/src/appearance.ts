// Appearance preferences (background theme). Stored locally per device: they
// only affect this launcher window, not game launches.
import { useSyncExternalStore } from "react";

/** clear: the window itself is see-through, showing only the wallpaper. */
export type BackgroundMode = "default" | "clear";

export interface AppearanceSettings {
  background: BackgroundMode;
}

export const defaultAppearance: AppearanceSettings = {
  background: "default",
};

const STORAGE_KEY = "idealauncher.appearance";
const listeners = new Set<() => void>();

function load(): AppearanceSettings {
  try {
    const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "null") as { background?: unknown } | null;
    if (!raw || typeof raw !== "object") return defaultAppearance;
    // "transparent" was the removed capture-based see-through mode; its users
    // wanted the wallpaper to show, which "clear" now does. Only known keys are
    // kept, so obsolete ones (wallpaperDim, liveWallpaper, liveFps) vanish on the next save.
    return {
      background: raw.background === "clear" || raw.background === "transparent" ? "clear" : "default",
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
  current = { ...current, ...patch };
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
