export interface MapDimension {
  id: string;
  /** Regions of 512×512 blocks that have a file. */
  regions: [number, number][];
  minY: number;
  maxY: number;
  /** Has a ceiling, so the map starts below it. */
  covered: boolean;
}
export interface MapMarker {
  kind: "player" | "spawn";
  dimension: string;
  x: number;
  z: number;
}
export interface WorldMapInfo {
  session: number;
  dimensions: MapDimension[];
  markers: MapMarker[];
  hasTextures: boolean;
}
export interface MapArea {
  session: number;
  dimension: string;
  x: number;
  z: number;
  /** Blocks above this height are left out. */
  cut: number;
}
export interface MapBlock {
  y: number;
  block: string;
  biome: string;
}

export function dimensionLabel(id: string): string {
  const names: Record<string, string> = {
    "minecraft:overworld": "主世界",
    "minecraft:the_nether": "地獄",
    "minecraft:the_end": "終界",
  };
  return names[id] ?? id;
}
