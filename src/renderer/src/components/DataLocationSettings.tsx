import { useEffect, useState } from "react";
import { Alert, Button, Checkbox, Modal, Progress, Tag } from "antd";
import { FolderOpenOutlined, UndoOutlined } from "@ant-design/icons";
import type {
  StorageInfo,
  StorageMovePlan,
  StorageMoveProgress,
  StorageMoveResult,
} from "../window-api";

function formatBytes(bytes: number): string {
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(0)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

const phaseText: Record<StorageMoveProgress["phase"], string> = {
  scanning: "正在整理檔案清單…",
  copying: "正在複製並檢查檔案…",
  updating: "正在更新設定中的路徑…",
  cleaning: "正在刪除原位置的資料…",
};

/** Settings section: where instances, game files, Java and settings live. */
export default function DataLocationSettings(): React.JSX.Element {
  const [info, setInfo] = useState<StorageInfo>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  /** The chosen folder (undefined: the default one) and what moving does. */
  const [pending, setPending] = useState<{
    path?: string;
    plan: StorageMovePlan;
  }>();
  const [removeSource, setRemoveSource] = useState(true);
  const [moving, setMoving] = useState(false);
  const [progress, setProgress] = useState<StorageMoveProgress>();
  const [result, setResult] = useState<StorageMoveResult>();

  useEffect(() => {
    void window.api
      .getStorageInfo()
      .then(setInfo)
      .catch((reason) =>
        setError(reason instanceof Error ? reason.message : "無法載入資料位置"),
      );
    return window.api.onStorageProgress(setProgress);
  }, []);

  const prepare = async (useDefault: boolean): Promise<void> => {
    setBusy(true);
    setError("");
    try {
      const path = useDefault
        ? undefined
        : await window.api.chooseStorageDirectory();
      if (path === null) return;
      const plan = await window.api.planStorageMove(path);
      setRemoveSource(true);
      setPending({ path, plan });
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "無法使用這個位置");
    } finally {
      setBusy(false);
    }
  };

  const start = async (): Promise<void> => {
    if (!pending) return;
    const { path, plan } = pending;
    setPending(undefined);
    setMoving(true);
    setProgress(undefined);
    try {
      setResult(
        await window.api.moveStorage(
          path,
          plan.mode === "copy" && removeSource,
        ),
      );
    } catch (reason) {
      setError(
        `${reason instanceof Error ? reason.message : "搬移失敗"}。原本的資料沒有變動，仍在使用中。`,
      );
    } finally {
      setMoving(false);
    }
  };

  const percent =
    progress && progress.totalBytes > 0
      ? Math.floor((progress.copiedBytes / progress.totalBytes) * 100)
      : 0;
  const plan = pending?.plan;
  const notEnoughKnown = plan?.freeBytes == null;

  return (
    <section className="launch-setting-section download-settings">
      <h3>
        資料存放位置{" "}
        {info?.isDefault && <Tag style={{ marginLeft: 8 }}>預設</Tag>}
      </h3>
      <p className="download-directory-path">{info?.current ?? "載入中…"}</p>
      <p className="page-description">
        帳號、設定、實例、遊戲檔案（版本、函式庫、資源）與 Java
        執行環境都存放在這裡，可以搬到空間較大的磁碟。啟動器本體不受影響；變更後需重新啟動啟動器。
      </p>
      {info && !info.available && (
        <Alert
          style={{ marginBottom: 16 }}
          type="warning"
          showIcon
          title="目前的資料位置無法存取"
          description="若資料在外接磁碟上，請先接上該磁碟再重新啟動；或選擇其他已有 IdeaLauncher 資料的資料夾。"
        />
      )}
      <div className="download-actions">
        <Button
          icon={<FolderOpenOutlined />}
          loading={busy}
          disabled={moving}
          onClick={() => void prepare(false)}
        >
          變更位置
        </Button>
        <Button
          icon={<UndoOutlined />}
          disabled={busy || moving || !info || info.isDefault}
          onClick={() => void prepare(true)}
        >
          還原預設位置
        </Button>
      </div>
      {error && (
        <Alert
          style={{ marginTop: 16 }}
          type="error"
          showIcon
          title={error}
          closable
          onClose={() => setError("")}
        />
      )}

      <Modal
        open={!!plan}
        title="變更資料存放位置"
        okText={plan?.mode === "copy" ? "開始搬移" : "切換並重新啟動"}
        cancelText="取消"
        onOk={() => void start()}
        onCancel={() => setPending(undefined)}
      >
        {plan && (
          <>
            <p>新位置：</p>
            <p className="download-directory-path">{plan.target}</p>
            {plan.mode === "useExisting" ? (
              <Alert
                type="info"
                showIcon
                title="這個資料夾已有 IdeaLauncher 資料"
                description="將直接改用該資料夾裡的資料，目前位置的資料不會被搬移或刪除。"
              />
            ) : (
              <>
                <p>
                  將複製 {plan.files.toLocaleString()} 個檔案，共{" "}
                  {formatBytes(plan.bytes)}
                  {!notEnoughKnown &&
                    `（目標磁碟剩餘 ${formatBytes(plan.freeBytes ?? 0)}）`}
                  。每個檔案複製後都會檢查，全部成功才會切換到新位置。
                </p>
                <Checkbox
                  checked={removeSource}
                  onChange={(e) => setRemoveSource(e.target.checked)}
                >
                  確認複製成功後，刪除原位置的資料
                </Checkbox>
                <p className="page-description" style={{ marginTop: 12 }}>
                  搬移期間請勿啟動遊戲或下載。完成後啟動器會重新啟動。
                </p>
              </>
            )}
          </>
        )}
      </Modal>

      <Modal
        open={moving}
        title="正在搬移資料"
        closable={false}
        mask={{ closable: false }}
        keyboard={false}
        footer={
          <Button onClick={() => void window.api.cancelStorageMove()}>
            取消搬移
          </Button>
        }
      >
        <p>{progress ? phaseText[progress.phase] : "準備中…"}</p>
        <Progress percent={percent} />
        {progress && progress.totalBytes > 0 && (
          <p className="page-description">
            {progress.copiedFiles.toLocaleString()} /{" "}
            {progress.totalFiles.toLocaleString()} 個檔案 ·{" "}
            {formatBytes(progress.copiedBytes)} /{" "}
            {formatBytes(progress.totalBytes)}
          </p>
        )}
        {progress?.currentFile && (
          <p
            className="page-description"
            style={{ overflowWrap: "anywhere" }}
          >
            {progress.currentFile}
          </p>
        )}
      </Modal>

      <Modal
        open={!!result}
        title="資料位置已變更"
        closable={false}
        mask={{ closable: false }}
        keyboard={false}
        footer={
          <Button type="primary" onClick={() => void window.api.restartApp()}>
            立即重新啟動
          </Button>
        }
      >
        {result && (
          <>
            <p>
              {result.mode === "copy"
                ? `已複製 ${result.copiedFiles.toLocaleString()} 個檔案（${formatBytes(result.copiedBytes)}）到：`
                : "將改用以下資料夾的資料："}
            </p>
            <p className="download-directory-path">{result.target}</p>
            {result.leftovers.length > 0 && (
              <Alert
                type="warning"
                showIcon
                title="部分舊資料無法刪除，可稍後手動刪除："
                description={result.leftovers.join("\n")}
              />
            )}
            <p>重新啟動後就會使用新的位置。</p>
          </>
        )}
      </Modal>
    </section>
  );
}
