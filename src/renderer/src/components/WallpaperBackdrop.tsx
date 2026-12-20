import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { currentMonitor, getCurrentWindow } from "@tauri-apps/api/window";

interface Geometry {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** Where the window's client area sits on screen (physical px) and its DPI scale. */
interface Origin {
  x: number;
  y: number;
  scale: number;
}

let cachedKey: string | undefined;
let cachedUrl: string | undefined;

/** Fetches the desktop wallpaper, reusing the cached image when unchanged. */
export async function loadWallpaper(): Promise<string | undefined> {
  const result = await window.api.getWallpaper(cachedKey);
  if (!result) {
    cachedKey = cachedUrl = undefined;
  } else if (result.dataUrl) {
    cachedKey = result.key;
    cachedUrl = result.dataUrl;
  }
  return cachedUrl;
}

// Whether a live wallpaper (Lively Wallpaper, Wallpaper Engine) is on screen;
// shown as a status in Settings.
let liveActive = false;
const liveListeners = new Set<() => void>();
function setLiveActive(value: boolean): void {
  if (liveActive === value) return;
  liveActive = value;
  if (!value) liveMeasuredFps = 0;
  liveListeners.forEach((listener) => listener());
}
// Frames per second actually drawn, measured over about one second.
let liveMeasuredFps = 0;
function setLiveMeasuredFps(value: number): void {
  if (liveMeasuredFps === value) return;
  liveMeasuredFps = value;
  liveListeners.forEach((listener) => listener());
}
function subscribeLive(listener: () => void): () => void {
  liveListeners.add(listener);
  return () => liveListeners.delete(listener);
}
export function useLiveWallpaperActive(): boolean {
  return useSyncExternalStore(subscribeLive, () => liveActive);
}
export function useLiveWallpaperFps(): number {
  return useSyncExternalStore(subscribeLive, () => liveMeasuredFps);
}

/** Frame rate while the launcher is not focused (e.g. while playing). */
const BACKGROUND_FPS = 5;
/** How often to look for a live wallpaper app when none is running. */
const DETECT_INTERVAL_MS = 3000;
const MAX_FRAME_WIDTH = 1920;

/**
 * Paints the desktop wallpaper behind the launcher, lined up with where the
 * window sits on its monitor so it reads as a see-through window, but
 * without the desktop icons a truly transparent window would show. When a
 * live wallpaper app runs, its frames are streamed on top of the still image.
 */
export default function WallpaperBackdrop({
  dim,
  live,
  fps,
}: {
  dim: number;
  live: boolean;
  fps: number;
}): React.JSX.Element {
  const [url, setUrl] = useState<string | undefined>(cachedUrl);
  const [geometry, setGeometry] = useState<Geometry>();
  const [showLive, setShowLive] = useState(false);
  const origin = useRef<Origin>({ x: 0, y: 0, scale: window.devicePixelRatio || 1 });
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    let active = true;
    const win = getCurrentWindow();
    const refreshImage = (): void => {
      void loadWallpaper()
        .then((value) => {
          if (active) setUrl(value);
        })
        .catch((reason: unknown) => {
          void window.api
            .writeLog(`無法讀取桌布：${reason instanceof Error ? reason.message : String(reason)}`, "warn")
            .catch(() => undefined);
        });
    };
    const refreshGeometry = async (): Promise<void> => {
      try {
        const [monitor, position, scale] = await Promise.all([
          currentMonitor(),
          win.innerPosition(),
          win.scaleFactor(),
        ]);
        if (!active) return;
        origin.current = { x: position.x, y: position.y, scale };
        if (!monitor) {
          setGeometry(undefined);
          return;
        }
        setGeometry({
          left: (monitor.position.x - position.x) / scale,
          top: (monitor.position.y - position.y) / scale,
          width: monitor.size.width / scale,
          height: monitor.size.height / scale,
        });
      } catch {
        if (active) setGeometry(undefined);
      }
    };

    refreshImage();
    void refreshGeometry();
    const unlisteners = [
      win.onMoved(() => void refreshGeometry()),
      win.onResized(() => void refreshGeometry()),
      win.onScaleChanged(() => void refreshGeometry()),
      // The wallpaper may have changed while the launcher was in the background.
      win.onFocusChanged(({ payload: focused }) => {
        if (focused) refreshImage();
      }),
    ];
    return () => {
      active = false;
      unlisteners.forEach((promise) => void promise.then((unlisten) => unlisten()));
    };
  }, []);

  // Live wallpaper: pull one frame at a time, so a slow capture never queues up.
  useEffect(() => {
    if (!live) {
      setShowLive(false);
      setLiveActive(false);
      return;
    }
    let stopped = false;
    let timer: number | undefined;
    let windowStart = performance.now();
    let windowFrames = 0;
    const schedule = (delay: number): void => {
      if (!stopped) timer = window.setTimeout(() => void tick(), delay);
    };
    const stop = (): void => {
      setShowLive(false);
      setLiveActive(false);
    };
    const tick = async (): Promise<void> => {
      if (stopped) return;
      // Minimised or hidden: nothing to show, check back later.
      if (document.visibilityState === "hidden") {
        schedule(1000);
        return;
      }
      const started = performance.now();
      try {
        const maxWidth = Math.min(
          MAX_FRAME_WIDTH,
          Math.round(window.innerWidth * (window.devicePixelRatio || 1)),
        );
        const buffer = await window.api.getLiveWallpaperFrame(maxWidth);
        if (stopped) return;
        if (buffer.byteLength <= 16) {
          stop();
          schedule(DETECT_INTERVAL_MS);
          return;
        }
        const header = new DataView(buffer, 0, 16);
        const x = header.getInt32(0, true);
        const y = header.getInt32(4, true);
        const width = header.getInt32(8, true);
        const height = header.getInt32(12, true);
        const bitmap = await createImageBitmap(
          new Blob([new Uint8Array(buffer, 16)], { type: "image/jpeg" }),
        );
        const canvas = canvasRef.current;
        if (stopped || !canvas) {
          bitmap.close();
          return;
        }
        if (canvas.width !== bitmap.width) canvas.width = bitmap.width;
        if (canvas.height !== bitmap.height) canvas.height = bitmap.height;
        canvas.getContext("2d")?.drawImage(bitmap, 0, 0);
        bitmap.close();
        // Position it in CSS px; updated directly to avoid a render per frame.
        const { x: originX, y: originY, scale } = origin.current;
        canvas.style.transform = `translate3d(${(x - originX) / scale}px, ${(y - originY) / scale}px, 0)`;
        canvas.style.width = `${width / scale}px`;
        canvas.style.height = `${height / scale}px`;
        setShowLive(true);
        setLiveActive(true);
        windowFrames += 1;
        const now = performance.now();
        if (now - windowStart >= 1000) {
          setLiveMeasuredFps(Math.round((windowFrames * 1000) / (now - windowStart)));
          windowStart = now;
          windowFrames = 0;
        }
        const target = document.hasFocus() ? fps : Math.min(fps, BACKGROUND_FPS);
        schedule(Math.max(0, 1000 / target - (performance.now() - started)));
      } catch {
        stop();
        schedule(DETECT_INTERVAL_MS * 2);
      }
    };
    void tick();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [live, fps]);

  return (
    <div className="wallpaper-backdrop" aria-hidden="true">
      {url && (
        <div
          className="wallpaper-image"
          style={{
            backgroundImage: `url("${url}")`,
            ...(geometry
              ? {
                  left: 0,
                  top: 0,
                  right: "auto",
                  bottom: "auto",
                  width: geometry.width,
                  height: geometry.height,
                  transform: `translate3d(${geometry.left}px, ${geometry.top}px, 0)`,
                }
              : {}),
          }}
        />
      )}
      {live && (
        <canvas
          ref={canvasRef}
          className="wallpaper-live"
          style={{ opacity: showLive ? 1 : 0 }}
        />
      )}
      <div className="wallpaper-dim" style={{ opacity: dim / 100 }} />
    </div>
  );
}
