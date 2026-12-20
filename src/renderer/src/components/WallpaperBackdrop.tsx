import { useEffect, useState } from "react";
import { currentMonitor, getCurrentWindow } from "@tauri-apps/api/window";

interface Geometry {
  left: number;
  top: number;
  width: number;
  height: number;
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

/**
 * Paints the desktop wallpaper behind the launcher, lined up with where the
 * window sits on its monitor so it reads as a see-through window, but
 * without the desktop icons a truly transparent window would show.
 */
export default function WallpaperBackdrop({ dim }: { dim: number }): React.JSX.Element {
  const [url, setUrl] = useState<string | undefined>(cachedUrl);
  const [geometry, setGeometry] = useState<Geometry>();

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
      <div className="wallpaper-dim" style={{ opacity: dim / 100 }} />
    </div>
  );
}
