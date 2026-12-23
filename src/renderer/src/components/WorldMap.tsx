import { useEffect, useRef, useState } from "react";
import { Alert, Button, Modal, Segmented, Select, Slider, Spin } from "antd";
import { AimOutlined } from "@ant-design/icons";
import type { World } from "../../../shared/saves";
import {
  dimensionLabel,
  type MapDimension,
  type MapMarker,
  type WorldMapInfo,
} from "../../../shared/worldmap";
import Terrain3D from "./Terrain3D";
import TerrainMap, { markerLabel, type MapView } from "./TerrainMap";

const RANGES = [128, 256, 384, 512];

/** Below the bedrock roof, or everything. */
const defaultCut = (dimension: MapDimension): number =>
  dimension.covered ? 90 : dimension.maxY;

async function start(
  session: number,
  dimension: MapDimension,
  markers: MapMarker[],
): Promise<MapView & { empty?: boolean }> {
  const marker = markers.find((item) => item.dimension === dimension.id);
  if (marker) return { x: marker.x, z: marker.z, scale: 1 };
  const found = await window.api
    .getMapStart({
      session,
      dimension: dimension.id,
      cut: defaultCut(dimension),
    })
    .catch(() => null);
  if (found) return { x: found[0], z: found[1], scale: 1 };
  // The middle region of the list, so that something is on screen.
  const sorted = [...dimension.regions].sort(
    (a, b) => Math.hypot(...a) - Math.hypot(...b),
  );
  const [x, z] = sorted[0];
  return { x: x * 512 + 256, z: z * 512 + 256, scale: 1, empty: true };
}

/** Terrain of a world from above and in 3D. Only reads the world. */
export default function WorldMap({
  instanceId,
  world,
  onClose,
}: {
  instanceId: string;
  world: World;
  onClose: () => void;
}): React.JSX.Element {
  const [info, setInfo] = useState<WorldMapInfo>();
  const [error, setError] = useState("");
  const [dimension, setDimension] = useState<MapDimension>();
  const [mode, setMode] = useState<"flat" | "3d">("flat");
  const [range, setRange] = useState(256);
  const [cut, setCut] = useState(320);
  /** Follows the slider; the map is only read again when it is released. */
  const [slider, setSlider] = useState(320);
  const [revision, setRevision] = useState(0);
  const view = useRef<MapView>({ x: 0, z: 0, scale: 1 });

  /** The dimension being opened; the latest choice wins. */
  const pending = useRef<MapDimension>(undefined);
  const [switching, setSwitching] = useState(false);
  const [empty, setEmpty] = useState(false);

  const show = async (
    session: number,
    next: MapDimension,
    markers: MapMarker[],
  ): Promise<void> => {
    pending.current = next;
    setSwitching(true);
    const place = await start(session, next, markers);
    if (pending.current !== next) return;
    setSwitching(false);
    view.current = { x: place.x, z: place.z, scale: place.scale };
    setEmpty(!!place.empty);
    setCut(defaultCut(next));
    setSlider(defaultCut(next));
    setDimension(next);
  };

  useEffect(() => {
    let active = true;
    let session: number | undefined;
    window.api
      .openWorldMap(instanceId, world.folder)
      .then(async (value) => {
        session = value.session;
        if (!active) return void window.api.closeWorldMap(session);
        const player = value.markers.find((item) => item.kind === "player");
        await show(
          value.session,
          value.dimensions.find((item) => item.id === player?.dimension) ??
            value.dimensions[0],
          value.markers,
        );
        if (active) setInfo(value);
      })
      .catch((reason) => {
        if (active) {
          setError(reason instanceof Error ? reason.message : "無法開啟地圖");
        }
      });
    return () => {
      active = false;
      if (session !== undefined) void window.api.closeWorldMap(session);
    };
  }, [instanceId, world.folder]);

  const markers = info?.markers.filter((m) => m.dimension === dimension?.id);

  return (
    <Modal
      open
      centered
      footer={null}
      width="calc(100vw - 48px)"
      className="world-map"
      title={`「${world.name ?? world.folder}」的地形`}
      onCancel={onClose}
      // Escape and the arrow keys belong to the map while it has the focus.
      mask={{ closable: false }}
    >
      {error && <Alert showIcon type="error" title={error} />}
      {!info && !error && (
        <div className="terrain-stage terrain-opening">
          <Spin />
          <span>讀取世界和方塊材質…</span>
        </div>
      )}
      {info && dimension && (
        <>
          <div className="world-map-toolbar">
            <Segmented
              value={mode}
              onChange={setMode}
              options={[
                { value: "flat", label: "俯視地圖" },
                { value: "3d", label: "3D" },
              ]}
            />
            <Select
              aria-label="維度"
              value={dimension.id}
              loading={switching}
              popupMatchSelectWidth={false}
              onChange={(id) =>
                void show(
                  info.session,
                  info.dimensions.find((item) => item.id === id)!,
                  info.markers,
                )
              }
              options={info.dimensions.map((item) => ({
                value: item.id,
                label: dimensionLabel(item.id),
              }))}
            />
            {markers?.map((marker) => (
              <Button
                key={marker.kind}
                icon={<AimOutlined />}
                onClick={() => {
                  view.current.x = marker.x;
                  view.current.z = marker.z;
                  setRevision((value) => value + 1);
                }}
              >
                {markerLabel(marker)}
              </Button>
            ))}
            {mode === "3d" && (
              <Select
                aria-label="3D 範圍"
                value={range}
                onChange={setRange}
                options={RANGES.map((value) => ({
                  value,
                  label: `${value} × ${value} 格`,
                }))}
              />
            )}
            <label className="world-map-cut">
              <span>只看高度 {slider} 以下</span>
              <Slider
                min={dimension.minY}
                max={dimension.maxY}
                value={slider}
                onChange={setSlider}
                onChangeComplete={setCut}
              />
            </label>
          </div>
          {!info.hasTextures && (
            <Alert
              showIcon
              type="info"
              title="找不到這個版本的遊戲檔，方塊會以單色顯示。啟動過一次實例後就會有材質。"
            />
          )}
          {empty && (
            <Alert
              showIcon
              type="info"
              title="在這個維度找不到方塊，可能是空的維度"
            />
          )}
          {mode === "flat" ? (
            <TerrainMap
              session={info.session}
              dimension={dimension}
              markers={info.markers}
              cut={cut}
              view={view}
              revision={revision}
              onOpen3d={() => setMode("3d")}
            />
          ) : (
            <Terrain3D
              session={info.session}
              dimension={dimension}
              cut={cut}
              range={range}
              view={view}
              revision={revision}
            />
          )}
        </>
      )}
    </Modal>
  );
}
