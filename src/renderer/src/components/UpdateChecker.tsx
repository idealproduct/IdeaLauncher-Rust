import { useEffect, useState } from "react";
import { Button, Modal, Progress, message } from "antd";
import type { AppUpdateInfo } from "../window-api";

const EVENT = "idealauncher:update-available";
const AUTO_UPDATE_KEY = "idealauncher:auto-update";

/** Whether the launcher looks for updates by itself at startup. Off by default. */
export function getAutoUpdateEnabled(): boolean {
  try {
    return window.localStorage.getItem(AUTO_UPDATE_KEY) === "true";
  } catch {
    return false;
  }
}

export function setAutoUpdateEnabled(enabled: boolean): void {
  try {
    window.localStorage.setItem(AUTO_UPDATE_KEY, String(enabled));
  } catch {
    // Storage unavailable: the switch falls back to off on the next start.
  }
}

/** Asks GitHub Releases for a newer launcher. Manual checks report every outcome. */
export async function checkForAppUpdate(
  manual = false,
): Promise<AppUpdateInfo | null> {
  try {
    const update = await window.api.checkAppUpdate();
    if (update)
      window.dispatchEvent(new CustomEvent(EVENT, { detail: update }));
    else if (manual) message.success("目前已是最新版本");
    return update;
  } catch (error) {
    if (manual)
      message.error(error instanceof Error ? error.message : "無法檢查更新");
    else void window.api.writeLog(String(error), "warn");
    return null;
  }
}

/**
 * Shows the install dialog when an update is found. With automatic updates on,
 * it also checks once at startup; otherwise only the manual check in Settings
 * looks for a new version.
 */
export default function UpdateChecker(): React.JSX.Element {
  const [update, setUpdate] = useState<AppUpdateInfo | null>(null);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState<{
    downloaded: number;
    total?: number;
  }>();

  useEffect(() => {
    const onAvailable = (event: Event): void =>
      setUpdate((event as CustomEvent<AppUpdateInfo>).detail);
    window.addEventListener(EVENT, onAvailable);
    const unsubscribe = window.api.onAppUpdateProgress(setProgress);
    const timer = getAutoUpdateEnabled()
      ? window.setTimeout(() => void checkForAppUpdate(false), 3000)
      : undefined;
    return () => {
      window.removeEventListener(EVENT, onAvailable);
      unsubscribe();
      window.clearTimeout(timer);
    };
  }, []);

  const install = async (): Promise<void> => {
    setInstalling(true);
    try {
      // On success the launcher restarts into the new version.
      await window.api.installAppUpdate();
    } catch (error) {
      message.error(error instanceof Error ? error.message : "更新失敗");
      setInstalling(false);
      setProgress(undefined);
    }
  };

  const percent =
    progress?.total && progress.total > 0
      ? Math.min(100, Math.round((progress.downloaded / progress.total) * 100))
      : undefined;

  return (
    <Modal
      title={<span className="text-white">有新版本的 IdeaLauncher</span>}
      open={!!update}
      closable={!installing}
      mask={{ closable: !installing }}
      onCancel={() => setUpdate(null)}
      className="dark-modal"
      footer={[
        <Button
          key="later"
          disabled={installing}
          onClick={() => setUpdate(null)}
        >
          稍後再說
        </Button>,
        <Button
          key="install"
          type="primary"
          loading={installing}
          onClick={() => void install()}
        >
          立即更新並重新啟動
        </Button>,
      ]}
    >
      {update && (
        <div className="update-dialog">
          <p>
            目前版本 {update.currentVersion}，最新版本{" "}
            <strong>{update.version}</strong>。
          </p>
          {update.notes && <pre className="update-notes">{update.notes}</pre>}
          {installing && (
            <Progress
              percent={percent ?? 0}
              status="active"
              format={() =>
                percent === undefined
                  ? `${((progress?.downloaded ?? 0) / 1024 / 1024).toFixed(1)} MB`
                  : `${percent}%`
              }
            />
          )}
        </div>
      )}
    </Modal>
  );
}
