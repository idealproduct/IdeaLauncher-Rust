import { useEffect, useMemo, useState } from "react";
import {
  Alert,
  Button,
  Checkbox,
  Empty,
  Input,
  Modal,
  Radio,
  Space,
  Tag,
  message,
} from "antd";
import {
  FolderOpenOutlined,
  ReloadOutlined,
  WarningOutlined,
} from "@ant-design/icons";
import InstanceImage from "./InstanceImage";
import type {
  ImportCandidate,
  ImportLauncher,
  ImportLocation,
  ImportScan,
} from "../../../shared/launcher";

const launcherNames: Record<ImportLauncher, string> = {
  curseforge: "CurseForge",
  prism: "Prism Launcher",
};

export function formatBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(0)} MB`;
  return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
}

export default function ImportInstancesModal({
  open,
  onClose,
  onImported,
}: {
  open: boolean;
  onClose: () => void;
  onImported: () => void;
}): React.JSX.Element {
  const [launcher, setLauncher] = useState<ImportLauncher>("curseforge");
  const [locations, setLocations] = useState<ImportLocation[]>([]);
  const [paths, setPaths] = useState<Record<ImportLauncher, string>>({
    curseforge: "",
    prism: "",
  });
  const [scan, setScan] = useState<ImportScan | null>(null);
  const [scanError, setScanError] = useState("");
  const [scanning, setScanning] = useState(false);
  const [selected, setSelected] = useState<string[]>([]);
  const [keepGroups, setKeepGroups] = useState(true);
  const [importing, setImporting] = useState(false);

  const path = paths[launcher];

  const runScan = async (target: ImportLauncher, dir: string): Promise<void> => {
    setScan(null);
    setSelected([]);
    setScanError("");
    if (!dir.trim()) return;
    setScanning(true);
    try {
      const result = await window.api.scanImport(target, dir.trim());
      setScan(result);
      // Pre-select what can be imported without warnings.
      setSelected(
        result.candidates
          .filter((c) => !c.error && c.warnings.length === 0)
          .map((c) => c.sourcePath),
      );
    } catch (error) {
      setScanError(error instanceof Error ? error.message : "無法讀取資料夾");
    } finally {
      setScanning(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    void window.api
      .getImportLocations()
      .then((found) => {
        setLocations(found);
        const next = { curseforge: "", prism: "" };
        for (const location of found) next[location.launcher] = location.path;
        setPaths(next);
        const first =
          found.find((l) => l.launcher === launcher && l.found) ??
          found.find((l) => l.found);
        const target = first?.launcher ?? launcher;
        setLauncher(target);
        if (first) void runScan(target, first.path);
      })
      .catch(() => undefined);
    // Re-detect each time the dialog opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const candidates = scan?.candidates ?? [];
  const chosen = candidates.filter((c) => selected.includes(c.sourcePath));
  const totalBytes = chosen.reduce((sum, c) => sum + c.sizeBytes, 0);
  const hasGroups = launcher === "prism" && (scan?.groups.length ?? 0) > 0;
  const location = locations.find((l) => l.launcher === launcher);

  const importable = useMemo(
    () => candidates.filter((c) => !c.error).map((c) => c.sourcePath),
    [candidates],
  );

  const switchLauncher = (next: ImportLauncher): void => {
    setLauncher(next);
    void runScan(next, paths[next]);
  };

  const browse = async (): Promise<void> => {
    try {
      const dir = await window.api.chooseImportDirectory(path || undefined);
      if (!dir) return;
      setPaths((current) => ({ ...current, [launcher]: dir }));
      await runScan(launcher, dir);
    } catch (error) {
      message.error(error instanceof Error ? error.message : "無法選擇資料夾");
    }
  };

  const handleImport = async (): Promise<void> => {
    if (chosen.length === 0) {
      message.warning("請至少選擇一個實例");
      return;
    }
    setImporting(true);
    try {
      const usedGroups = new Set(
        chosen.map((c) => c.group).filter((g): g is string => !!g),
      );
      await window.api.importInstances({
        instances: chosen.map((c) => ({
          launcher: c.launcher,
          sourcePath: c.sourcePath,
          name: c.name,
          group: keepGroups ? (c.group ?? undefined) : undefined,
        })),
        groups:
          keepGroups && scan
            ? scan.groups.filter((g) => usedGroups.has(g.name))
            : [],
      });
      message.success(
        `已加入 ${chosen.length} 個匯入工作，可至下載中心查看進度`,
      );
      onImported();
      onClose();
    } catch (error) {
      message.error(error instanceof Error ? error.message : "匯入失敗");
    } finally {
      setImporting(false);
    }
  };

  const toggle = (candidate: ImportCandidate, checked: boolean): void => {
    setSelected((current) =>
      checked
        ? [...current, candidate.sourcePath]
        : current.filter((p) => p !== candidate.sourcePath),
    );
  };

  return (
    <Modal
      title={<span className="text-white">從其他啟動器匯入實例</span>}
      open={open}
      onCancel={onClose}
      width={760}
      className="dark-modal"
      footer={[
        <span key="size" className="import-footer-note">
          {chosen.length > 0 &&
            `已選 ${chosen.length} 個 · 約需 ${formatBytes(totalBytes)} 磁碟空間`}
        </span>,
        <Button key="cancel" onClick={onClose}>
          取消
        </Button>,
        <Button
          key="import"
          type="primary"
          loading={importing}
          disabled={chosen.length === 0}
          onClick={() => void handleImport()}
        >
          匯入選取的實例
        </Button>,
      ]}
    >
      <div className="import-body">
        <Radio.Group
          value={launcher}
          onChange={(event) =>
            switchLauncher(event.target.value as ImportLauncher)
          }
          optionType="button"
          buttonStyle="solid"
          options={[
            { label: "CurseForge", value: "curseforge" },
            { label: "Prism Launcher", value: "prism" },
          ]}
        />
        <div>
          <Space.Compact style={{ width: "100%" }}>
            <Input
              value={path}
              placeholder={
                launcher === "prism"
                  ? "Prism Launcher 資料夾（含 instances）"
                  : "CurseForge 的 Instances 資料夾"
              }
              onChange={(event) =>
                setPaths((current) => ({
                  ...current,
                  [launcher]: event.target.value,
                }))
              }
              onPressEnter={() => void runScan(launcher, path)}
            />
            <Button icon={<FolderOpenOutlined />} onClick={() => void browse()}>
              瀏覽…
            </Button>
            <Button
              icon={<ReloadOutlined />}
              loading={scanning}
              onClick={() => void runScan(launcher, path)}
            >
              掃描
            </Button>
          </Space.Compact>
          <p className="page-description mt-1">
            {location && !location.found && path === location.path
              ? `在預設位置找不到 ${launcherNames[launcher]}，請選擇它存放實例的資料夾。`
              : "可以選擇啟動器的資料夾、實例清單資料夾，或單一實例資料夾。"}
          </p>
        </div>

        {scanError && <Alert showIcon type="warning" title={scanError} />}

        {scan && (
          <>
            <div className="import-list-toolbar">
              <Checkbox
                checked={
                  importable.length > 0 &&
                  importable.every((p) => selected.includes(p))
                }
                indeterminate={
                  selected.length > 0 && selected.length < importable.length
                }
                onChange={(event) =>
                  setSelected(event.target.checked ? importable : [])
                }
              >
                全選（{candidates.length} 個實例）
              </Checkbox>
              {hasGroups && (
                <Checkbox
                  checked={keepGroups}
                  onChange={(event) => setKeepGroups(event.target.checked)}
                >
                  保留 Prism 的分組
                </Checkbox>
              )}
            </div>
            {candidates.length === 0 ? (
              <Empty description="沒有找到實例" />
            ) : (
              <ul className="import-list">
                {candidates.map((c) => (
                  <li
                    key={c.sourcePath}
                    className={c.error ? "import-item disabled" : "import-item"}
                  >
                    <Checkbox
                      disabled={!!c.error}
                      checked={selected.includes(c.sourcePath)}
                      onChange={(event) => toggle(c, event.target.checked)}
                    />
                    <div className="import-item-icon">
                      <InstanceImage icon={c.icon ?? undefined} name={c.name} />
                    </div>
                    <div className="import-item-body">
                      <div className="import-item-title">
                        <span title={c.sourcePath}>{c.name}</span>
                        {keepGroups && c.group && <Tag>{c.group}</Tag>}
                      </div>
                      <div className="import-item-meta">
                        {c.minecraftVersion && `Minecraft ${c.minecraftVersion}`}
                        {c.loaderLabel && ` · ${c.loaderLabel}`}
                        {` · ${formatBytes(c.sizeBytes)}`}
                      </div>
                      {c.settings.length > 0 && (
                        <div className="import-item-meta">
                          沿用原本的設定：{c.settings.join("、")}
                        </div>
                      )}
                      {c.error && (
                        <div className="import-item-error">{c.error}</div>
                      )}
                      {c.warnings.map((w) => (
                        <div key={w} className="import-item-warning">
                          <WarningOutlined /> {w}
                        </div>
                      ))}
                    </div>
                  </li>
                ))}
              </ul>
            )}
            <p className="page-description">
              匯入會安裝相同的 Minecraft 與載入器版本，並「複製」模組、設定與存檔，原啟動器的檔案不會被修改。
              複製會占用額外磁碟空間（每個實例旁顯示的大小），換來兩個啟動器互不干擾：在原啟動器更新或刪除實例，不會影響匯入的實例。
            </p>
          </>
        )}
      </div>
    </Modal>
  );
}
