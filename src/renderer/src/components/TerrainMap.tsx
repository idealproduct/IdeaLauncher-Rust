import { useEffect, useRef, useState } from "react";
import {
  dimensionLabel,
  type MapBlock,
  type MapDimension,
  type MapMarker,
} from "../../../shared/worldmap";

const REGION = 512;
const MIN_SCALE = 1 / 64;
const MAX_SCALE = 16;
const PARALLEL = 3;
/** Pixels kept for regions out of sight (about 100 MB). */
const KEPT_PIXELS = 24_000_000;

export interface MapView {
  x: number;
  z: number;
  /** Screen pixels per block. */
  scale: number;
}

interface LoadedTile {
  image: HTMLCanvasElement;
  step: number;
  cut: number;
}

export function markerLabel(marker: MapMarker): string {
  return marker.kind === "player" ? "玩家" : "重生點";
}

/** Map from above: drag to move, wheel to zoom, double click for 3D. */
export default function TerrainMap({
  session,
  dimension,
  markers,
  cut,
  view,
  revision,
  onOpen3d,
}: {
  session: number;
  dimension: MapDimension;
  markers: MapMarker[];
  cut: number;
  /** Changed in place, so moving the map does not render React. */
  view: React.RefObject<MapView>;
  /** Changes when `view` was moved from outside. */
  revision: number;
  onOpen3d: () => void;
}): React.JSX.Element {
  const canvas = useRef<HTMLCanvasElement>(null);
  const redraw = useRef<() => void>(() => undefined);
  const drag = useRef<{ x: number; y: number } | undefined>(undefined);
  const [pointer, setPointer] = useState<{ x: number; z: number }>();
  const [block, setBlock] = useState<MapBlock | null>();
  const [loading, setLoading] = useState(0);
  const [failed, setFailed] = useState(0);

  const tiles = useRef(new Map<string, LoadedTile>());
  useEffect(() => tiles.current.clear(), [session, dimension.id]);

  useEffect(() => {
    const element = canvas.current!;
    const context = element.getContext("2d")!;
    const loaded = tiles.current;
    const running = new Set<string>();
    const broken = new Set<string>();
    let disposed = false;
    let frame = 0;

    const visible = (): { key: string; x: number; z: number; far: number }[] => {
      const { x, z, scale } = view.current;
      const [halfX, halfZ] = [
        element.clientWidth / 2 / scale,
        element.clientHeight / 2 / scale,
      ];
      return dimension.regions
        .filter(
          ([rx, rz]) =>
            (rx + 1) * REGION > x - halfX &&
            rx * REGION < x + halfX &&
            (rz + 1) * REGION > z - halfZ &&
            rz * REGION < z + halfZ,
        )
        .map(([rx, rz]) => ({
          key: `${rx},${rz}`,
          x: rx,
          z: rz,
          far: Math.hypot((rx + 0.5) * REGION - x, (rz + 0.5) * REGION - z),
        }));
    };

    const load = (): void => {
      if (disposed) return;
      const perPixel = 1 / view.current.scale / window.devicePixelRatio;
      const step = 2 ** Math.max(0, Math.min(5, Math.floor(Math.log2(perPixel))));
      const wanted = visible()
        .filter(({ key }) => {
          const tile = loaded.get(key);
          return (
            !running.has(key) &&
            !broken.has(key) &&
            (!tile || tile.step > step || tile.cut !== cut)
          );
        })
        .sort((a, b) => a.far - b.far);
      setLoading(wanted.length + running.size);
      for (const { key, x, z } of wanted.slice(0, PARALLEL - running.size)) {
        running.add(key);
        window.api
          .getMapTile({ session, dimension: dimension.id, x, z, step, cut })
          .then((data) => {
            if (disposed) return;
            const size = REGION / step;
            const image = document.createElement("canvas");
            image.width = image.height = size;
            image
              .getContext("2d")!
              .putImageData(
                new ImageData(new Uint8ClampedArray(data), size, size),
                0,
                0,
              );
            loaded.set(key, { image, step, cut });
          })
          .catch(() => {
            broken.add(key);
            if (!disposed) setFailed(broken.size);
          })
          .finally(() => {
            running.delete(key);
            draw();
          });
      }
    };

    const forget = (): void => {
      let pixels = 0;
      for (const { image } of loaded.values()) pixels += image.width ** 2;
      if (pixels <= KEPT_PIXELS) return;
      const inView = new Set(visible().map(({ key }) => key));
      const { x, z } = view.current;
      const far = (key: string): number => {
        const [rx, rz] = key.split(",").map(Number);
        return Math.hypot((rx + 0.5) * REGION - x, (rz + 0.5) * REGION - z);
      };
      const others = [...loaded.keys()]
        .filter((key) => !inView.has(key))
        .sort((a, b) => far(b) - far(a));
      for (const key of others) {
        if (pixels <= KEPT_PIXELS) break;
        pixels -= loaded.get(key)!.image.width ** 2;
        loaded.delete(key);
      }
    };

    const paint = (): void => {
      frame = 0;
      if (disposed) return;
      const ratio = window.devicePixelRatio;
      const [width, height] = [element.clientWidth, element.clientHeight];
      if (
        element.width !== Math.round(width * ratio) ||
        element.height !== Math.round(height * ratio)
      ) {
        element.width = Math.round(width * ratio);
        element.height = Math.round(height * ratio);
      }
      const { x, z, scale } = view.current;
      const screenX = (value: number): number => (value - x) * scale + width / 2;
      const screenY = (value: number): number => (value - z) * scale + height / 2;
      context.setTransform(ratio, 0, 0, ratio, 0, 0);
      context.clearRect(0, 0, width, height);
      for (const { key, x: rx, z: rz } of visible()) {
        // Whole pixels, or thin lines show between regions.
        const snap = (value: number): number => Math.round(value * ratio) / ratio;
        const left = snap(screenX(rx * REGION));
        const top = snap(screenY(rz * REGION));
        const right = snap(screenX((rx + 1) * REGION));
        const bottom = snap(screenY((rz + 1) * REGION));
        const tile = loaded.get(key);
        if (tile) {
          context.imageSmoothingEnabled = scale * tile.step * ratio < 1;
          context.drawImage(tile.image, left, top, right - left, bottom - top);
        } else {
          context.fillStyle = "rgba(255, 255, 255, 0.05)";
          context.fillRect(left, top, right - left, bottom - top);
        }
      }
      context.font = "600 13px system-ui, sans-serif";
      context.textBaseline = "middle";
      for (const marker of markers) {
        if (marker.dimension !== dimension.id) continue;
        const [mx, my] = [screenX(marker.x), screenY(marker.z)];
        context.beginPath();
        context.arc(mx, my, 6, 0, Math.PI * 2);
        context.fillStyle = marker.kind === "player" ? "#ff5d5d" : "#ffd65c";
        context.fill();
        context.lineWidth = 2;
        context.strokeStyle = "#ffffff";
        context.stroke();
        context.lineWidth = 3;
        context.strokeStyle = "rgba(0, 0, 0, 0.75)";
        // Both are often at the same place, so their names go to either side.
        const right = marker.kind === "player";
        context.textAlign = right ? "left" : "right";
        const labelX = right ? mx + 11 : mx - 11;
        context.strokeText(markerLabel(marker), labelX, my);
        context.fillStyle = "#ffffff";
        context.fillText(markerLabel(marker), labelX, my);
      }
      forget();
      load();
    };
    const draw = (): void => {
      if (!frame && !disposed) frame = requestAnimationFrame(paint);
    };
    redraw.current = draw;
    setFailed(0);
    draw();

    // React listens to wheel events passively, which cannot stop scrolling.
    const wheel = (event: WheelEvent): void => {
      event.preventDefault();
      const box = element.getBoundingClientRect();
      zoom(
        element,
        view.current,
        Math.exp(-event.deltaY * 0.0015),
        event.clientX - box.left,
        event.clientY - box.top,
      );
      draw();
    };
    element.addEventListener("wheel", wheel, { passive: false });
    const observer = new ResizeObserver(draw);
    observer.observe(element);
    return () => {
      disposed = true;
      cancelAnimationFrame(frame);
      element.removeEventListener("wheel", wheel);
      observer.disconnect();
    };
  }, [session, dimension, markers, cut, view]);

  useEffect(() => redraw.current(), [revision]);

  useEffect(() => {
    setBlock(undefined);
    if (!pointer) return;
    let active = true;
    const timer = setTimeout(() => {
      window.api
        .getMapBlock({ session, dimension: dimension.id, ...pointer, cut })
        .then((value) => active && setBlock(value))
        .catch(() => undefined);
    }, 120);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [session, dimension.id, cut, pointer?.x, pointer?.z]);

  return (
    <div className="terrain-stage">
      <canvas
        ref={canvas}
        className="terrain-canvas"
        role="img"
        aria-label={`${dimensionLabel(dimension.id)}俯視地圖，拖曳或按方向鍵移動，滾輪或加減鍵縮放`}
        tabIndex={0}
        onPointerDown={(event) => {
          event.currentTarget.setPointerCapture(event.pointerId);
          drag.current = { x: event.clientX, y: event.clientY };
        }}
        onPointerMove={(event) => {
          const box = event.currentTarget.getBoundingClientRect();
          const current = view.current;
          if (drag.current) {
            current.x -= (event.clientX - drag.current.x) / current.scale;
            current.z -= (event.clientY - drag.current.y) / current.scale;
            drag.current = { x: event.clientX, y: event.clientY };
            redraw.current();
          }
          setPointer({
            x: Math.floor(
              current.x +
                (event.clientX - box.left - box.width / 2) / current.scale,
            ),
            z: Math.floor(
              current.z +
                (event.clientY - box.top - box.height / 2) / current.scale,
            ),
          });
        }}
        onPointerUp={() => (drag.current = undefined)}
        onPointerCancel={() => (drag.current = undefined)}
        onPointerLeave={() => setPointer(undefined)}
        onDoubleClick={(event) => {
          const box = event.currentTarget.getBoundingClientRect();
          const current = view.current;
          current.x += (event.clientX - box.left - box.width / 2) / current.scale;
          current.z += (event.clientY - box.top - box.height / 2) / current.scale;
          onOpen3d();
        }}
        onKeyDown={(event) => {
          const current = view.current;
          const move = {
            ArrowLeft: [-1, 0],
            ArrowRight: [1, 0],
            ArrowUp: [0, -1],
            ArrowDown: [0, 1],
          }[event.key];
          if (move) {
            current.x += (move[0] * 80) / current.scale;
            current.z += (move[1] * 80) / current.scale;
          } else if ("+=-".includes(event.key)) {
            const box = event.currentTarget;
            zoom(
              box,
              current,
              event.key === "-" ? 1 / 1.4 : 1.4,
              box.clientWidth / 2,
              box.clientHeight / 2,
            );
          } else return;
          event.preventDefault();
          redraw.current();
        }}
      />
      <div className="terrain-status">
        {pointer ? (
          <span>
            X {pointer.x} · Z {pointer.z}
            {block &&
              ` · 高度 ${block.y} · ${block.block.replace("minecraft:", "")} · ${block.biome.replace("minecraft:", "")}`}
          </span>
        ) : (
          <span>拖曳移動 · 滾輪縮放 · 點兩下看那裡的 3D</span>
        )}
        {loading > 0 && <span>讀取中，剩 {loading} 區</span>}
        {failed > 0 && <span>{failed} 區無法讀取</span>}
      </div>
    </div>
  );
}

/** Keeps the point below the pointer in place. */
function zoom(
  element: HTMLElement,
  view: MapView,
  factor: number,
  x: number,
  y: number,
): void {
  const scale = Math.max(MIN_SCALE, Math.min(MAX_SCALE, view.scale * factor));
  const [dx, dy] = [x - element.clientWidth / 2, y - element.clientHeight / 2];
  view.x += dx / view.scale - dx / scale;
  view.z += dy / view.scale - dy / scale;
  view.scale = scale;
}
