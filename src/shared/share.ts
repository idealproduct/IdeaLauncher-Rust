export interface ShareSummary {
  code: string;
  /** Files the code covers. */
  included: number;
  /** Paths on neither CurseForge nor Modrinth. */
  missing: string[];
  /** Paths the friend has to download by hand. */
  manual: string[];
  /** Files the export packs in because Modrinth does not have them. */
  bundled: number;
  bundledBytes: number;
  disabled: number;
  configFolders: string[];
}
export interface ExportResult {
  path: string;
  size: number;
  skipped: string[];
}
