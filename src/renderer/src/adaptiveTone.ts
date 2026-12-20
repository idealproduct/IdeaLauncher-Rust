// 真透明: text that sits directly on the wallpaper switches between light and
// dark so it stays readable. The launcher samples the wallpaper's brightness
// behind the window (a small luma grid) about once a second; every element
// marked with data-adaptive-tone gets data-tone="light" (bright background,
// use dark text) or "dark" from the grid cells under it. Non-primary buttons,
// segmented controls and muted text inside pages are toned one by one.
import { useEffect } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";

export interface LumaGrid {
  cols: number;
  rows: number;
  luma: number[];
}

/** Switch to dark text above this average luma… */
export const LIGHT_ABOVE = 150;
/** …and back to light text below this one, so the tone does not flicker. */
export const DARK_BELOW = 120;
const INTERVAL_MS = 1000;
const SETTLE_MS = 150;

export type Tone = "light" | "dark";

/** Average luma of the grid cells under a viewport rectangle (CSS px). */
export function averageLuma(
  grid: LumaGrid,
  rect: { left: number; top: number; right: number; bottom: number },
  viewport: { width: number; height: number },
): number | undefined {
  if (!grid.cols || !grid.rows || viewport.width <= 0 || viewport.height <= 0)
    return undefined;
  const clamp = (value: number, max: number) =>
    Math.min(max, Math.max(0, value));
  const x0 = clamp(Math.floor((rect.left / viewport.width) * grid.cols), grid.cols - 1);
  const x1 = clamp(Math.ceil((rect.right / viewport.width) * grid.cols) - 1, grid.cols - 1);
  const y0 = clamp(Math.floor((rect.top / viewport.height) * grid.rows), grid.rows - 1);
  const y1 = clamp(Math.ceil((rect.bottom / viewport.height) * grid.rows) - 1, grid.rows - 1);
  if (rect.right <= 0 || rect.bottom <= 0 || rect.left >= viewport.width || rect.top >= viewport.height)
    return undefined;
  let sum = 0;
  let count = 0;
  for (let y = y0; y <= Math.max(y0, y1); y++) {
    for (let x = x0; x <= Math.max(x0, x1); x++) {
      sum += grid.luma[y * grid.cols + x] ?? 0;
      count++;
    }
  }
  return count ? sum / count : undefined;
}

/** Next tone with hysteresis around the two thresholds. */
export function nextTone(current: Tone | undefined, luma: number): Tone {
  if (current === "light") return luma < DARK_BELOW ? "dark" : "light";
  return luma > LIGHT_ABOVE ? "light" : "dark";
}

/**
 * Controls and muted text inside page content that sit on the wallpaper get
 * their own tone (data-tone-auto + data-tone), since a region's average says
 * little about the few pixels behind one small button.
 */
const PAGE_ROOT = ".launcher-page";
const BUTTONS = ".ant-btn:not(.ant-btn-primary):not(.ant-btn-variant-solid)";
const SEGMENTED = ".ant-segmented";
const MUTED = [
  ".ant-typography-secondary",
  ".page-description",
  ".home-section-heading > span",
  ".home-section-actions > span",
  ".ant-empty-description",
  ".instance-group-empty",
  ".server-card-muted",
  ".text-slate-400",
].join(", ");
/** Elements on a tinted surface keep the surface's light text. */
const ON_SURFACE = [
  ".home-hero",
  ".instances-page article",
  ".instances-page > div > div.border-dashed",
  ".content-card",
  ".content-progress",
  ".download-task",
  ".download-location",
  ".process-summary",
  ".pack-preview",
  ".background-option",
  ".server-card",
  ".home-servers-empty",
  ".global-log-output",
  ".update-notes",
  ".content-tabs",
  ".ant-modal",
  ".ant-drawer",
  ".ant-popover",
  ".ant-dropdown",
  ".ant-card",
].join(", ");

type AutoKind = "button" | "segmented" | "muted";

function toneElement(
  element: HTMLElement,
  grid: LumaGrid,
  viewport: { width: number; height: number },
): void {
  const rect = element.getBoundingClientRect();
  if (!rect.width || !rect.height) return;
  const luma = averageLuma(grid, rect, viewport);
  if (luma === undefined) return; // off screen: keep the last tone
  const current = element.dataset.tone as Tone | undefined;
  const tone = nextTone(current, luma);
  if (tone !== current) element.dataset.tone = tone;
}

function applyTones(grid: LumaGrid): void {
  const viewport = { width: window.innerWidth, height: window.innerHeight };
  document
    .querySelectorAll<HTMLElement>("[data-adaptive-tone]")
    .forEach((element) => toneElement(element, grid, viewport));

  const kinds: [AutoKind, string][] = [
    ["button", BUTTONS],
    ["segmented", SEGMENTED],
    ["muted", MUTED],
  ];
  document.querySelectorAll<HTMLElement>(PAGE_ROOT).forEach((root) => {
    for (const [kind, selector] of kinds) {
      root.querySelectorAll<HTMLElement>(selector).forEach((element) => {
        if (element.closest(ON_SURFACE)) {
          if (element.dataset.toneAuto) {
            delete element.dataset.toneAuto;
            delete element.dataset.tone;
          }
          return;
        }
        if (element.dataset.toneAuto !== kind) element.dataset.toneAuto = kind;
        toneElement(element, grid, viewport);
      });
    }
  });
}

function clearTones(): void {
  document.querySelectorAll<HTMLElement>("[data-tone], [data-tone-auto]").forEach((element) => {
    delete element.dataset.tone;
    delete element.dataset.toneAuto;
  });
}

/** Keeps data-tone up to date while `enabled` (the 真透明 background). */
export function useAdaptiveTone(enabled: boolean): void {
  useEffect(() => {
    if (!enabled) return;
    let disposed = false;
    let grid: LumaGrid | undefined;
    let timer: number | undefined;
    let sampling = false;
    let frame = 0;

    const schedule = (delay: number): void => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void sample(), delay);
    };

    const sample = async (): Promise<void> => {
      if (disposed) return;
      if (document.hidden) return; // resumed by visibilitychange
      if (sampling) return schedule(INTERVAL_MS);
      sampling = true;
      try {
        const next = await window.api.getBackdropLuma(48);
        if (disposed) return;
        if (next) {
          grid = next;
          applyTones(next);
        }
      } catch {
        // Sampling is best effort; keep the last tones.
      } finally {
        sampling = false;
        if (!disposed) schedule(INTERVAL_MS);
      }
    };

    // Re-apply the last grid at most once a frame.
    const reapply = (): void => {
      if (!grid || frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (grid) applyTones(grid);
      });
    };
    // Pages, headings and buttons come and go.
    const observer = new MutationObserver(reapply);
    observer.observe(document.body, { childList: true, subtree: true });
    // Scrolling moves controls over other parts of the wallpaper.
    document.addEventListener("scroll", reapply, { capture: true, passive: true });

    const onVisibility = (): void => {
      if (!document.hidden) schedule(0);
    };
    document.addEventListener("visibilitychange", onVisibility);
    // Moving or resizing changes what lies behind: sample once it settles.
    const settle = (): void => schedule(SETTLE_MS);
    const onResize = (): void => {
      reapply(); // layout changed against the last grid…
      settle(); // …and the backdrop behind it may have too
    };
    window.addEventListener("resize", onResize);
    const appWindow = getCurrentWindow();
    const unlisten = [appWindow.onMoved(settle), appWindow.onResized(settle)];

    schedule(0);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      cancelAnimationFrame(frame);
      observer.disconnect();
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("resize", onResize);
      document.removeEventListener("scroll", reapply, { capture: true });
      unlisten.forEach((pending) =>
        void pending.then((stop) => stop()).catch(() => undefined),
      );
      clearTones();
    };
  }, [enabled]);
}
