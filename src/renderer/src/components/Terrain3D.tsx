import { useEffect, useRef, useState } from "react";
import { Alert } from "antd";
import { dimensionLabel, type MapDimension } from "../../../shared/worldmap";
import { TerrainRenderer, TILE_BLOCKS, type Camera } from "../terrain";
import type { MapView } from "./TerrainMap";

const PARALLEL = 3;
/** Geometry on the graphics card; the rest of the area is left out. */
const MAX_BYTES = 640 * 1024 * 1024;

/** Part of a world in 3D, cut out like a model. */
export default function Terrain3D({
  session,
  dimension,
  cut,
  range,
  view,
  revision,
}: {
  session: number;
  dimension: MapDimension;
  cut: number;
  /** Blocks along each side. */
  range: number;
  view: React.RefObject<MapView>;
  revision: number;
}): React.JSX.Element {
  const canvas = useRef<HTMLCanvasElement>(null);
  const camera = useRef<Camera>({
    target: [0, 64, 0],
    yaw: 0.6,
    pitch: 0.65,
    distance: 260,
  });
  const redraw = useRef<() => void>(() => undefined);
  const drag = useRef<{ x: number; y: number; pan: boolean } | undefined>(
    undefined,
  );
  const [progress, setProgress] = useState({ done: 0, total: 1, empty: true });
  const [error, setError] = useState("");
  const [limited, setLimited] = useState(false);

  useEffect(() => {
    const element = canvas.current!;
    let disposed = false;
    let frame = 0;
    let renderer: TerrainRenderer;
    try {
      renderer = new TerrainRenderer(element);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "無法啟動 3D 檢視");
      return;
    }
    setError("");
    setLimited(false);

    const paint = (): void => {
      frame = 0;
      const ratio = window.devicePixelRatio;
      const width = Math.round(element.clientWidth * ratio);
      const height = Math.round(element.clientHeight * ratio);
      if (element.width !== width || element.height !== height) {
        element.width = width;
        element.height = height;
      }
      renderer.render(camera.current);
    };
    const draw = (): void => {
      if (!frame && !disposed) frame = requestAnimationFrame(paint);
    };
    redraw.current = draw;

    // Chunks are 16 blocks: the area starts and ends between two of them.
    const align = (value: number): number => Math.round(value / 16) * 16;
    const [x0, z0] = [
      align(view.current.x - range / 2),
      align(view.current.z - range / 2),
    ];
    const bounds: [number, number, number, number] = [
      x0,
      z0,
      x0 + range,
      z0 + range,
    ];
    const center = [x0 + range / 2, z0 + range / 2];
    Object.assign(camera.current, {
      target: [center[0], camera.current.target[1], center[1]],
      distance: range * 1.3,
    });
    draw();
    const area = { session, dimension: dimension.id, cut };
    void window.api
      .getMapBlock({
        ...area,
        x: Math.floor(view.current.x),
        z: Math.floor(view.current.z),
      })
      .then((block) => {
        if (disposed || !block) return;
        camera.current.target[1] = block.y;
        draw();
      })
      .catch(() => undefined);

    const wanted: [number, number][] = [];
    const [firstX, firstZ, lastX, lastZ] = bounds.map((value, index) =>
      Math.floor((value - (index > 1 ? 1 : 0)) / TILE_BLOCKS),
    );
    for (let x = firstX; x <= lastX; x++) {
      for (let z = firstZ; z <= lastZ; z++) wanted.push([x, z]);
    }
    const far = ([x, z]: [number, number]): number =>
      Math.hypot(
        (x + 0.5) * TILE_BLOCKS - center[0],
        (z + 0.5) * TILE_BLOCKS - center[1],
      );
    wanted.sort((a, b) => far(a) - far(b));
    const total = wanted.length;
    let done = 0;
    setProgress({ done, total, empty: true });
    const work = async (): Promise<void> => {
      for (;;) {
        const next = wanted.shift();
        if (!next || disposed) return;
        const [x, z] = next;
        const mesh = await window.api.getMapMesh({ ...area, x, z, bounds });
        if (disposed) return;
        const missing = renderer.missingTextures(mesh);
        if (missing.length) {
          const pixels = await window.api.getMapTextures(session, missing);
          if (disposed) return;
          renderer.addTextures(missing, pixels);
        }
        renderer.addTile(x, z, mesh);
        done += 1;
        if (renderer.size > MAX_BYTES && wanted.length) {
          wanted.length = 0;
          setLimited(true);
          done = total;
        }
        setProgress({ done, total, empty: renderer.size === 0 });
        draw();
      }
    };
    for (let index = 0; index < PARALLEL; index++) {
      work().catch((reason) => {
        if (!disposed) {
          setError(reason instanceof Error ? reason.message : "無法讀取地形");
        }
      });
    }

    const wheel = (event: WheelEvent): void => {
      event.preventDefault();
      zoom(camera.current, Math.exp(event.deltaY * 0.0012));
      draw();
    };
    const lost = (event: Event): void => {
      event.preventDefault();
      setError("顯示卡中斷了 3D 檢視，請切回地圖再試一次");
    };
    element.addEventListener("wheel", wheel, { passive: false });
    element.addEventListener("webglcontextlost", lost);
    const observer = new ResizeObserver(draw);
    observer.observe(element);
    return () => {
      disposed = true;
      cancelAnimationFrame(frame);
      observer.disconnect();
      element.removeEventListener("wheel", wheel);
      element.removeEventListener("webglcontextlost", lost);
      renderer.dispose();
    };
  }, [session, dimension.id, cut, range, view, revision]);

  /** Moves over the ground, relative to where the camera looks. */
  const pan = (right: number, forward: number): void => {
    const { target, yaw } = camera.current;
    target[0] += Math.cos(yaw) * right - Math.sin(yaw) * forward;
    target[2] += -Math.sin(yaw) * right - Math.cos(yaw) * forward;
    // The flat map and the next range continue from here.
    [view.current.x, view.current.z] = [target[0], target[2]];
  };
  const turn = (yaw: number, pitch: number): void => {
    const current = camera.current;
    current.yaw += yaw;
    current.pitch = Math.max(-0.2, Math.min(1.55, current.pitch + pitch));
  };

  return (
    <div className="terrain-stage">
      <canvas
        ref={canvas}
        className="terrain-canvas"
        role="img"
        aria-label={`${dimensionLabel(dimension.id)} 3D 地形，拖曳旋轉，右鍵拖曳或 WASD 移動，滾輪縮放`}
        tabIndex={0}
        onContextMenu={(event) => event.preventDefault()}
        onPointerDown={(event) => {
          event.currentTarget.setPointerCapture(event.pointerId);
          drag.current = {
            x: event.clientX,
            y: event.clientY,
            pan: event.button !== 0 || event.shiftKey,
          };
        }}
        onPointerMove={(event) => {
          const last = drag.current;
          if (!last) return;
          const [dx, dy] = [event.clientX - last.x, event.clientY - last.y];
          if (last.pan) {
            const blocks = camera.current.distance / 700;
            pan(-dx * blocks, dy * blocks * 1.3);
          } else {
            turn(-dx * 0.006, dy * 0.005);
          }
          drag.current = { ...last, x: event.clientX, y: event.clientY };
          redraw.current();
        }}
        onPointerUp={() => (drag.current = undefined)}
        onPointerCancel={() => (drag.current = undefined)}
        onKeyDown={(event) => {
          const step = camera.current.distance / 25;
          const key = event.key.toLowerCase();
          if (key === "w") pan(0, step);
          else if (key === "s") pan(0, -step);
          else if (key === "a") pan(-step, 0);
          else if (key === "d") pan(step, 0);
          else if (key === "arrowleft") turn(-0.12, 0);
          else if (key === "arrowright") turn(0.12, 0);
          else if (key === "arrowup") turn(0, 0.08);
          else if (key === "arrowdown") turn(0, -0.08);
          else if (key === "+" || key === "=") zoom(camera.current, 0.8);
          else if (key === "-") zoom(camera.current, 1.25);
          else return;
          event.preventDefault();
          redraw.current();
        }}
      />
      {error && (
        <Alert className="terrain-notice" showIcon type="error" title={error} />
      )}
      {!error && progress.done === progress.total && progress.empty && (
        <Alert
          className="terrain-notice"
          showIcon
          type="info"
          title="這個範圍沒有可顯示的地形，請在地圖上選別的位置"
        />
      )}
      <div className="terrain-status">
        <span>拖曳旋轉 · 右鍵拖曳或 WASD 移動 · 滾輪縮放</span>
        {!error && progress.done < progress.total && (
          <span>
            建立地形 {progress.done} / {progress.total}
          </span>
        )}
        {limited && <span>這裡的地形太複雜，只顯示中間的部分</span>}
      </div>
    </div>
  );
}

function zoom(camera: Camera, factor: number): void {
  camera.distance = Math.max(8, Math.min(2400, camera.distance * factor));
}
