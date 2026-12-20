import { useEffect, useState } from "react";
import {
  Button,
  Form,
  Spin,
  Alert,
  Tabs,
  Slider,
  Switch,
  Segmented,
  Tag,
  message,
} from "antd";
import {
  SaveOutlined,
  FolderOpenOutlined,
  CheckCircleFilled,
} from "@ant-design/icons";
import october from "../assets/october.png";
import {
  liveFpsOptions,
  setAppearance,
  useAppearance,
  type BackgroundMode,
  type LiveFps,
} from "../appearance";
import {
  loadWallpaper,
  useLiveWallpaperActive,
  useLiveWallpaperFps,
} from "../components/WallpaperBackdrop";
import LaunchSettingsFields from "../components/LaunchSettingsFields";
import {
  checkForAppUpdate,
  getAutoUpdateEnabled,
  setAutoUpdateEnabled,
} from "../components/UpdateChecker";
import { getVersion } from "@tauri-apps/api/app";
import {
  defaultGlobalSettings,
  validateLaunchSettings,
  type GlobalSettings,
  type GpuAdapterSummary,
} from "../../../shared/launcher";

export default function Settings(): React.JSX.Element {
  const [settings, setSettings] = useState<GlobalSettings>(
    defaultGlobalSettings,
  );
  const [adapters, setAdapters] = useState<GpuAdapterSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [downloadDirectory, setDownloadDirectory] = useState("");
  const [directoryBusy, setDirectoryBusy] = useState(false);
  const [directoryError, setDirectoryError] = useState("");
  const [tab, setTab] = useState("launch");
  const [concurrency, setConcurrency] = useState(4);
  const [recommended, setRecommended] = useState(4);
  const [concurrencyBusy, setConcurrencyBusy] = useState(false);
  const [appVersion, setAppVersion] = useState("");
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [autoUpdate, setAutoUpdate] = useState(getAutoUpdateEnabled);
  const appearance = useAppearance();
  const liveActive = useLiveWallpaperActive();
  const liveFps = useLiveWallpaperFps();
  const [wallpaper, setWallpaper] = useState<string>();
  const [wallpaperState, setWallpaperState] = useState<
    "idle" | "loading" | "ready" | "missing" | "error"
  >("idle");
  const [wallpaperError, setWallpaperError] = useState("");

  useEffect(() => {
    if (tab !== "appearance") return;
    let active = true;
    setWallpaperState("loading");
    void loadWallpaper()
      .then((url) => {
        if (!active) return;
        setWallpaper(url);
        setWallpaperState(url ? "ready" : "missing");
      })
      .catch((reason: unknown) => {
        if (!active) return;
        setWallpaperError(
          reason instanceof Error ? reason.message : String(reason),
        );
        setWallpaperState("error");
      });
    return () => {
      active = false;
    };
  }, [tab]);

  const backgroundOptions: {
    value: BackgroundMode;
    title: string;
    description: string;
    preview?: string;
  }[] = [
    {
      value: "default",
      title: "預設",
      description: "IdeaLauncher 原本的深色主題與背景圖。",
      preview: october,
    },
    {
      value: "transparent",
      title: "透明",
      description:
        "透出目前的桌面桌布（不顯示桌面圖示），介面元件改用霧面玻璃，呈現層次感。",
      preview: wallpaper,
    },
    {
      value: "clear",
      title: "真透明",
      description:
        "視窗直接透出桌布與動態桌布（Lively、Wallpaper Engine），流暢不耗 CPU；不會顯示桌面圖示或後方的其他視窗。玻璃元件無法模糊背景。",
    },
  ];

  useEffect(() => {
    void getVersion()
      .then(setAppVersion)
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    let active = true;
    void window.api
      .getDownloadSettings()
      .then((value) => {
        if (active) {
          setDownloadDirectory(value.directory);
          setConcurrency(value.concurrency);
          setRecommended(value.recommendedConcurrency);
        }
      })
      .catch((reason) => {
        if (active)
          setDirectoryError(
            reason instanceof Error ? reason.message : "無法載入下載位置",
          );
      });
    void window.api
      .getGlobalSettings()
      .then((value) => {
        if (active) setSettings(value);
      })
      .catch((reason: unknown) => {
        if (active)
          setError(
            reason instanceof Error ? reason.message : "無法載入全域設定",
          );
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    void window.api
      .getGpuAdapters()
      .then((value) => {
        if (active) setAdapters(value);
      })
      .catch(() => {
        if (active)
          message.warning("無法偵測顯示卡，仍可使用系統自動選擇或保留原設定");
      });
    return () => {
      active = false;
    };
  }, []);

  const save = async (): Promise<void> => {
    const normalized = {
      ...settings,
      jvmArgs: settings.jvmArgs.map((arg) => arg.trim()).filter(Boolean),
    };
    try {
      validateLaunchSettings(normalized);
      setSaving(true);
      setSettings(await window.api.saveGlobalSettings(normalized));
      message.success("全域設定已儲存，將於下次啟動遊戲時套用");
    } catch (reason) {
      message.error(reason instanceof Error ? reason.message : "儲存失敗");
    } finally {
      setSaving(false);
    }
  };
  const chooseDirectory = async (reset = false): Promise<void> => {
    setDirectoryBusy(true);
    try {
      const value = reset
        ? await window.api.resetDownloadDirectory()
        : await window.api.chooseDownloadDirectory();
      setDownloadDirectory(value.directory);
      setDirectoryError("");
    } catch (reason) {
      setDirectoryError(
        reason instanceof Error ? reason.message : "無法設定下載位置",
      );
    } finally {
      setDirectoryBusy(false);
    }
  };

  return (
    <main className="launcher-page settings-page">
      <div className="page-eyebrow">MAKE IT YOURS</div>
      <div className="settings-heading">
        <div>
          <h1>設定</h1>
          <p className="page-description">管理啟動偏好與背景下載。</p>
        </div>
        {tab === "launch" && (
          <Button
            type="primary"
            icon={<SaveOutlined />}
            loading={saving}
            disabled={loading || !!error}
            onClick={() => void save()}
          >
            儲存設定
          </Button>
        )}
      </div>
      <Tabs
        activeKey={tab}
        onChange={setTab}
        items={[
          {
            key: "appearance",
            label: "背景設定",
            children: (
              <section className="launch-setting-section">
                <h3>背景主題</h3>
                <p className="page-description">
                  選擇啟動器的背景樣式，變更會立即套用。
                </p>
                <div
                  className="background-options"
                  role="radiogroup"
                  aria-label="背景主題"
                >
                  {backgroundOptions.map((option) => {
                    const selected = appearance.background === option.value;
                    return (
                      <button
                        key={option.value}
                        type="button"
                        role="radio"
                        aria-checked={selected}
                        className={`background-option${selected ? " is-selected" : ""}`}
                        onClick={() =>
                          setAppearance({ background: option.value })
                        }
                      >
                        <span
                          className={`background-preview background-preview-${option.value}`}
                          style={
                            option.preview
                              ? { backgroundImage: `url("${option.preview}")` }
                              : undefined
                          }
                        >
                          <span className="background-preview-sidebar" />
                          <span className="background-preview-card" />
                          <span className="background-preview-card is-small" />
                        </span>
                        <span className="background-option-text">
                          <strong>
                            {option.title}
                            {selected && <CheckCircleFilled />}
                          </strong>
                          <span>{option.description}</span>
                        </span>
                      </button>
                    );
                  })}
                </div>
                {appearance.background === "clear" && (
                  <Alert
                    style={{ marginTop: 24 }}
                    type="info"
                    showIcon
                    title="若最大化後動態桌布停止，請在 Lively / Wallpaper Engine 的應用程式規則中把 IdeaLauncher 設為繼續播放。"
                  />
                )}
                {appearance.background === "transparent" && (
                  <Form layout="vertical" style={{ marginTop: 24 }}>
                    <Form.Item
                      label={`桌布暗度：${appearance.wallpaperDim}%`}
                      extra="調暗桌布以提高文字可讀性。"
                    >
                      <Slider
                        min={0}
                        max={80}
                        step={5}
                        marks={{ 0: "0%", 40: "40%", 80: "80%" }}
                        value={appearance.wallpaperDim}
                        onChange={(value) =>
                          setAppearance({ wallpaperDim: value })
                        }
                      />
                    </Form.Item>
                    <Form.Item
                      label="動態桌布"
                      extra="支援 Lively Wallpaper 與 Wallpaper Engine，同樣不會顯示桌面圖示。啟動器在背景時會降到每秒 5 張、最小化時暫停，以減少效能負擔。"
                    >
                      <div className="live-wallpaper-row">
                        <Switch
                          checked={appearance.liveWallpaper}
                          onChange={(checked) =>
                            setAppearance({ liveWallpaper: checked })
                          }
                        />
                        <span>顯示動態桌布</span>
                        {appearance.liveWallpaper && (
                          <Tag color={liveActive ? "success" : "default"}>
                            {liveActive
                              ? liveFps > 0
                                ? `正在顯示動態桌布 · 實際 ${liveFps} FPS`
                                : "正在顯示動態桌布"
                              : "未偵測到，使用靜態桌布"}
                          </Tag>
                        )}
                      </div>
                    </Form.Item>
                    {appearance.liveWallpaper && (
                      <Form.Item
                        label="動態桌布更新頻率"
                        extra="45、60 FPS 會使用較多 CPU；實際張數受擷取速度限制，可在上方看到目前的實際 FPS。"
                      >
                        <Segmented<LiveFps>
                          value={appearance.liveFps}
                          options={liveFpsOptions.map((value) => ({
                            value,
                            label: `${value} FPS`,
                          }))}
                          onChange={(value) =>
                            setAppearance({ liveFps: value })
                          }
                        />
                      </Form.Item>
                    )}
                  </Form>
                )}
                {appearance.background !== "clear" &&
                  wallpaperState === "missing" &&
                  !liveActive && (
                  <Alert
                    type="info"
                    showIcon
                    title="找不到桌布圖片"
                    description="桌面目前可能使用純色背景。透明主題會改用預設的漸層背景，設定桌布圖片後切回啟動器即會更新。"
                  />
                )}
                {appearance.background !== "clear" &&
                  wallpaperState === "error" && (
                  <Alert
                    type="warning"
                    showIcon
                    title="無法讀取桌布"
                    description={wallpaperError}
                  />
                )}
              </section>
            ),
          },
          {
            key: "downloads",
            label: "下載設定",
            children: (
              <>
                <section className="launch-setting-section download-settings">
                  <h3>下載資料夾</h3>
                  <p className="download-directory-path">
                    {downloadDirectory || "載入中…"}
                  </p>
                  <p className="page-description">
                    預設使用本機下載資料夾。每個項目會建立獨立子資料夾，包含自動下載及內建瀏覽器下載的檔案；變更僅套用到之後加入的下載。
                  </p>
                  <div className="download-actions">
                    <Button
                      icon={<FolderOpenOutlined />}
                      loading={directoryBusy}
                      onClick={() => void chooseDirectory()}
                    >
                      變更資料夾
                    </Button>
                    <Button
                      disabled={directoryBusy}
                      onClick={() => void chooseDirectory(true)}
                    >
                      還原本機下載資料夾
                    </Button>
                  </div>
                  <Form layout="vertical" style={{ marginTop: 24 }}>
                    <Form.Item
                      label="下載線程數（同時下載的檔案數）"
                      extra={`範圍 1–36。依此電腦可用 CPU 與記憶體，建議 ${recommended} 線程。變更套用至之後加入的任務。`}
                    >
                      <div className="download-thread-value">
                        {concurrency} threads
                      </div>
                      <Slider
                        min={1}
                        max={36}
                        step={1}
                        marks={{ 1: "1", 12: "12", 24: "24", 36: "36" }}
                        value={concurrency}
                        disabled={concurrencyBusy}
                        onChange={(value) => {
                          if (value !== null) setConcurrency(value);
                        }}
                      />
                      <Button
                        onClick={() => setConcurrency(recommended)}
                        disabled={concurrencyBusy}
                      >
                        使用電腦建議值
                      </Button>
                      <Button
                        style={{ marginLeft: 12 }}
                        loading={concurrencyBusy}
                        onClick={() => {
                          setConcurrencyBusy(true);
                          void window.api
                            .setDownloadConcurrency(concurrency)
                            .then((value) => {
                              setConcurrency(value.concurrency);
                              message.success("下載線程數已儲存");
                            })
                            .catch((reason) =>
                              message.error(
                                reason instanceof Error
                                  ? reason.message
                                  : "儲存失敗",
                              ),
                            )
                            .finally(() => setConcurrencyBusy(false));
                        }}
                      >
                        儲存線程數
                      </Button>
                    </Form.Item>
                  </Form>
                  <p className="page-description">
                    完成、失敗或取消後會清理該任務建立的暫存資料夾，保留已安裝內容與其他下載檔案。
                  </p>
                  {directoryError && (
                    <Alert type="error" title={directoryError} />
                  )}
                </section>
              </>
            ),
          },
          {
            key: "launch",
            label: "啟動設定",
            children: (
              <>
                <Alert
                  type="info"
                  showIcon
                  title="預設值與強制套用"
                  description="新實例會繼承全域預設值；舊實例保留原設定。勾選「強制套用所有實例」可覆蓋該項個別設定；取消強制套用後，原本的自訂值會恢復。變更僅於下次啟動時生效。"
                />
                {error && (
                  <Alert
                    className="settings-error"
                    type="error"
                    showIcon
                    title={error}
                  />
                )}
                {loading ? (
                  <div className="settings-loading">
                    <Spin />
                  </div>
                ) : (
                  !error && (
                    <Form
                      layout="vertical"
                      className="global-settings-form"
                      disabled={saving}
                    >
                      <LaunchSettingsFields
                        disabled={saving}
                        value={settings}
                        onChange={(value) =>
                          setSettings((current) => ({ ...current, ...value }))
                        }
                        adapters={adapters}
                        forced={settings.forcedSettings}
                        onForcedChange={(forcedSettings) =>
                          setSettings((current) => ({
                            ...current,
                            forcedSettings,
                          }))
                        }
                      />
                    </Form>
                  )
                )}
              </>
            ),
          },
          {
            key: "about",
            label: "關於與更新",
            children: (
              <section className="launch-setting-section">
                <h3>IdeaLauncher {appVersion && `v${appVersion}`}</h3>
                <p className="page-description">
                  {autoUpdate
                    ? "啟動時會自動檢查 GitHub 上的新版本，"
                    : "自動更新已關閉，請按「檢查更新」手動更新，"}
                  更新檔會先驗證簽章才安裝。
                </p>
                <p className="auto-update-toggle">
                  <Switch
                    checked={autoUpdate}
                    onChange={(checked) => {
                      setAutoUpdate(checked);
                      setAutoUpdateEnabled(checked);
                    }}
                  />{" "}
                  自動更新（啟動時自動檢查新版本）
                </p>
                <Button
                  loading={checkingUpdate}
                  onClick={() => {
                    setCheckingUpdate(true);
                    void checkForAppUpdate(true).finally(() =>
                      setCheckingUpdate(false),
                    );
                  }}
                >
                  檢查更新
                </Button>
              </section>
            ),
          },
        ]}
      />
    </main>
  );
}
