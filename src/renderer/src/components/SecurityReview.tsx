import { useState } from "react";
import { Button, Popconfirm, message } from "antd";
import type { DownloadTask } from "../../../shared/content";
import { FindingAlert } from "./PackSecurity";

const text = (error: unknown, fallback: string): string =>
  error instanceof Error ? error.message : fallback;

/** Lets the user stop or continue an install that paused on findings. */
export default function SecurityReview({
  task,
}: {
  task: DownloadTask;
}): React.JSX.Element {
  const [busy, setBusy] = useState(false);
  const run = async (
    action: () => Promise<void>,
    fallback: string,
  ): Promise<void> => {
    setBusy(true);
    try {
      await action();
    } catch (error) {
      message.error(text(error, fallback));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="pack-security">
      <FindingAlert findings={task.securityFindings ?? []} />
      <div className="download-actions">
        <Button
          type="primary"
          loading={busy}
          onClick={() =>
            void run(() => window.api.cancelDownload(task.id), "取消失敗")
          }
        >
          停止並刪除下載的檔案
        </Button>
        <Popconfirm
          title="確定仍要安裝？"
          description="這些檔案會在啟動遊戲時執行。"
          okText="仍要安裝"
          cancelText="返回"
          okButtonProps={{ danger: true }}
          onConfirm={() =>
            void run(() => window.api.acceptDownloadRisk(task.id), "無法繼續安裝")
          }
        >
          <Button danger disabled={busy}>
            仍要安裝
          </Button>
        </Popconfirm>
      </div>
    </div>
  );
}
