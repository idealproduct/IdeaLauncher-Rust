import { useRef, useState } from "react";
import { Alert, Button, Checkbox, Input, Modal, Spin, message } from "antd";
import {
  CopyOutlined,
  ExportOutlined,
  ShareAltOutlined,
} from "@ant-design/icons";
import type { InstanceSummary } from "../../../shared/launcher";
import type { ShareSummary } from "../../../shared/share";

const errorText = (error: unknown): string =>
  error instanceof Error ? error.message : "分享失敗，請稍後再試";
const megabytes = (value: number): string =>
  `${(value / 1024 ** 2).toFixed(value < 1024 ** 2 ? 2 : 0)} MB`;
/** Longest message Discord accepts without Nitro. */
const CHAT_LIMIT = 2000;

function FileList({ files }: { files: string[] }): React.JSX.Element {
  return (
    <ul className="share-files">
      {files.map((file) => (
        <li key={file}>{file}</li>
      ))}
    </ul>
  );
}

/** "分享" button of an instance: share code and `.mrpack` export. */
export default function ShareInstance({
  instance,
}: {
  instance: InstanceSummary;
}): React.JSX.Element {
  const [open, setOpen] = useState(false);
  const [summary, setSummary] = useState<ShareSummary>();
  const [error, setError] = useState("");
  const [includeConfig, setIncludeConfig] = useState(false);
  const [exporting, setExporting] = useState(false);
  const sequence = useRef(0);

  const load = async (): Promise<void> => {
    const current = ++sequence.current;
    setOpen(true);
    setSummary(undefined);
    setError("");
    setIncludeConfig(false);
    try {
      const value = await window.api.shareInstance(instance.id);
      if (current === sequence.current) setSummary(value);
    } catch (reason) {
      if (current === sequence.current) setError(errorText(reason));
    }
  };
  const copy = async (): Promise<void> => {
    try {
      await navigator.clipboard.writeText(summary!.code);
      message.success("已複製分享碼");
    } catch {
      message.error("無法複製，請手動選取分享碼");
    }
  };
  const exportPack = async (): Promise<void> => {
    setExporting(true);
    try {
      const result = await window.api.exportInstance(
        instance.id,
        includeConfig,
      );
      if (result) {
        message.success(
          `已匯出（${megabytes(result.size)}）${result.skipped.length ? `，略過 ${result.skipped.length} 個無法打包的檔案` : ""}`,
        );
      }
    } catch (reason) {
      message.error(errorText(reason));
    } finally {
      setExporting(false);
    }
  };

  return (
    <>
      <Button icon={<ShareAltOutlined />} onClick={() => void load()}>
        分享
      </Button>
      <Modal
        title={`分享「${instance.name}」`}
        open={open}
        width={640}
        footer={null}
        maskClosable={!exporting}
        closable={!exporting}
        onCancel={() => {
          sequence.current++;
          setOpen(false);
        }}
      >
        {error && (
          <Alert
            showIcon
            type="error"
            title={error}
            action={
              <Button size="small" onClick={() => void load()}>
                重試
              </Button>
            }
          />
        )}
        {!summary && !error && (
          <div className="settings-loading">
            <Spin />
            <p>正在比對 CurseForge 與 Modrinth 上的檔案…</p>
          </div>
        )}
        {summary && (
          <div className="share-dialog">
            <section>
              <h3>分享碼</h3>
              <p className="page-description">
                朋友在「探索內容」按「貼上分享碼」，就會裝好相同的遊戲、載入器和{" "}
                {summary.included} 個檔案。
              </p>
              <Input.TextArea
                aria-label="分享碼"
                readOnly
                rows={4}
                value={summary.code}
                onFocus={(event) => event.target.select()}
              />
              <div className="share-row">
                <span>{summary.code.length.toLocaleString()} 個字元</span>
                <Button
                  type="primary"
                  icon={<CopyOutlined />}
                  onClick={() => void copy()}
                >
                  複製分享碼
                </Button>
              </div>
              {summary.code.length > CHAT_LIMIT && (
                <Alert
                  showIcon
                  type="info"
                  title="超過 Discord 單則訊息的 2,000 字上限，請改用文字檔傳送，或匯出模組包。"
                />
              )}
              {summary.missing.length > 0 && (
                <Alert
                  showIcon
                  type="warning"
                  title={`${summary.missing.length} 個檔案不在 CurseForge 或 Modrinth 上，分享碼帶不過去`}
                  description={<FileList files={summary.missing} />}
                />
              )}
              {summary.manual.length > 0 && (
                <Alert
                  showIcon
                  type="info"
                  title={`${summary.manual.length} 個檔案的作者只允許手動下載，安裝時朋友需要自己下載`}
                  description={<FileList files={summary.manual} />}
                />
              )}
            </section>
            <section>
              <h3>匯出模組包（.mrpack）</h3>
              <p className="page-description">
                其他支援 Modrinth 模組包的啟動器也能匯入。
                {summary.bundled > 0 &&
                  `有 ${summary.bundled} 個項目不在 Modrinth 上，會直接包進檔案（約 ${megabytes(summary.bundledBytes)}）。公開散布前，請先確認作者允許轉載。`}
              </p>
              {summary.configFolders.length > 0 && (
                <Checkbox
                  checked={includeConfig}
                  disabled={exporting}
                  onChange={(event) => setIncludeConfig(event.target.checked)}
                >
                  包含模組設定（{summary.configFolders.join("、")}）
                </Checkbox>
              )}
              {includeConfig && (
                <Alert
                  showIcon
                  type="warning"
                  title="有些模組會把伺服器位址、金鑰或個人偏好存在設定裡，分享前請先檢查。"
                />
              )}
              <div className="share-row">
                <span />
                <Button
                  icon={<ExportOutlined />}
                  loading={exporting}
                  onClick={() => void exportPack()}
                >
                  匯出
                </Button>
              </div>
            </section>
            <p className="page-description">
              會包含實例名稱。不會包含帳號、伺服器、啟動設定、存檔、遊戲選項和截圖
              {summary.disabled > 0 &&
                `，也不含已停用的 ${summary.disabled} 個內容`}
              。
            </p>
          </div>
        )}
      </Modal>
    </>
  );
}
