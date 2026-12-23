import { useCallback, useEffect, useRef, useState } from "react";
import {
  Alert,
  Button,
  Empty,
  Modal,
  Popconfirm,
  Select,
  Spin,
  message,
} from "antd";
import {
  DeleteOutlined,
  ExportOutlined,
  LeftOutlined,
  ReloadOutlined,
  RightOutlined,
} from "@ant-design/icons";
import type { Screenshot } from "../../../shared/journal";

const errorText = (error: unknown): string =>
  error instanceof Error ? error.message : "無法讀取截圖";
const keyOf = (item: Screenshot): string =>
  `${item.instanceId}/${item.fileName}/${item.modified}`;
const refOf = ({ instanceId, fileName }: Screenshot) => ({
  instanceId,
  fileName,
});

/** Loads its picture near the viewport and drops it again far away. */
function Thumbnail({
  item,
  onOpen,
}: {
  item: Screenshot;
  onOpen: () => void;
}): React.JSX.Element {
  const box = useRef<HTMLButtonElement>(null);
  const [visible, setVisible] = useState(false);
  const [image, setImage] = useState<string>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const observer = new IntersectionObserver(
      ([entry]) => setVisible(entry.isIntersecting),
      { rootMargin: "600px" },
    );
    observer.observe(box.current!);
    return () => observer.disconnect();
  }, []);
  const { instanceId, fileName, modified } = item;
  useEffect(() => {
    if (!visible) {
      setImage(undefined);
      return;
    }
    let active = true;
    setFailed(false);
    // Pictures that only fly past while scrolling are not requested.
    const timer = window.setTimeout(() => {
      window.api
        .getScreenshotThumbnail({ instanceId, fileName })
        .then((value) => active && setImage(value))
        .catch(() => active && setFailed(true));
    }, 80);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [visible, instanceId, fileName, modified]);
  const label = `${item.instanceName}，${new Date(modified).toLocaleString("zh-TW", { hour12: false })}`;
  return (
    <button
      ref={box}
      type="button"
      className="shot"
      aria-label={label}
      onClick={onOpen}
    >
      {image ? (
        <img src={image} alt="" decoding="async" draggable={false} />
      ) : (
        failed && <em>無法讀取</em>
      )}
      <span>{item.instanceName}</span>
    </button>
  );
}

/** Screenshots of all instances, grouped by month. */
export default function ScreenshotWall(): React.JSX.Element {
  const [items, setItems] = useState<Screenshot[]>();
  const [error, setError] = useState("");
  const [instanceId, setInstanceId] = useState<string>();
  const [openKey, setOpenKey] = useState<string>();
  const [full, setFull] = useState<{ key: string; url: string }>();

  const load = useCallback(async (): Promise<void> => {
    try {
      setItems(await window.api.getScreenshots());
      setError("");
    } catch (reason) {
      setError(errorText(reason));
    }
  }, []);
  useEffect(() => void load(), [load]);

  const names = new Map(
    items?.map((item) => [item.instanceId, item.instanceName]),
  );
  const shown =
    items?.filter((item) => !instanceId || item.instanceId === instanceId) ??
    [];
  const index = shown.findIndex((item) => keyOf(item) === openKey);
  const current = shown[index];
  const step = (by: number): void => {
    const next = shown[index + by];
    if (next) setOpenKey(keyOf(next));
  };

  useEffect(() => {
    if (!current) return;
    let active = true;
    const key = keyOf(current);
    window.api
      .getScreenshotImage(refOf(current))
      .then((url) => active && setFull({ key, url }))
      .catch((reason) => active && message.error(errorText(reason)));
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openKey]);

  const months = new Map<string, Screenshot[]>();
  for (const item of shown) {
    const date = new Date(item.modified);
    const month = `${date.getFullYear()} 年 ${date.getMonth() + 1} 月`;
    const list = months.get(month);
    if (list) list.push(item);
    else months.set(month, [item]);
  }

  return (
    <div className="journal-panel">
      <div className="saves-heading">
        <Select
          allowClear
          style={{ minWidth: 240 }}
          placeholder="所有實例"
          aria-label="篩選實例"
          value={instanceId}
          onChange={setInstanceId}
          options={[...names].map(([value, label]) => ({ value, label }))}
        />
        <div className="save-actions">
          <Button icon={<ReloadOutlined />} onClick={() => void load()}>
            重新整理
          </Button>
        </div>
      </div>
      {error && <Alert showIcon type="error" title={error} />}
      {!items && !error && (
        <div className="settings-loading">
          <Spin />
        </div>
      )}
      {items && !shown.length && (
        <div className="journal-card">
          <Empty description="還沒有截圖，在遊戲裡按 F2 就會出現在這裡" />
        </div>
      )}
      {[...months].map(([month, list]) => (
        <section key={month}>
          <h2 data-adaptive-tone>
            {month}（{list.length}）
          </h2>
          <div className="shot-grid">
            {list.map((item) => (
              <Thumbnail
                key={keyOf(item)}
                item={item}
                onOpen={() => setOpenKey(keyOf(item))}
              />
            ))}
          </div>
        </section>
      ))}
      <Modal
        open={!!current}
        width="min(1200px, 92vw)"
        centered
        title={current?.instanceName}
        onCancel={() => {
          setOpenKey(undefined);
          setFull(undefined);
        }}
        footer={
          current && (
            <div className="shot-footer">
              <span>
                {new Date(current.modified).toLocaleString("zh-TW", {
                  hour12: false,
                })}{" "}
                · {(current.size / 1024 ** 2).toFixed(1)} MB
              </span>
              <Button
                icon={<LeftOutlined />}
                aria-label="上一張"
                disabled={index <= 0}
                onClick={() => step(-1)}
              />
              <Button
                icon={<RightOutlined />}
                aria-label="下一張"
                disabled={index >= shown.length - 1}
                onClick={() => step(1)}
              />
              <Button
                icon={<ExportOutlined />}
                onClick={() =>
                  void window.api
                    .openScreenshot(refOf(current))
                    .catch((reason) => message.error(errorText(reason)))
                }
              >
                用預設程式開啟
              </Button>
              <Popconfirm
                title="刪除這張截圖？"
                description="檔案會移到資源回收筒。"
                okText="刪除"
                cancelText="取消"
                okButtonProps={{ danger: true }}
                onConfirm={async () => {
                  const next = shown[index + 1] ?? shown[index - 1];
                  try {
                    await window.api.deleteScreenshot(refOf(current));
                    setOpenKey(next && keyOf(next));
                    await load();
                  } catch (reason) {
                    message.error(errorText(reason));
                  }
                }}
              >
                <Button danger icon={<DeleteOutlined />}>
                  刪除
                </Button>
              </Popconfirm>
            </div>
          )
        }
      >
        <div
          className="shot-full"
          onKeyDown={(event) => {
            if (event.key === "ArrowLeft") step(-1);
            if (event.key === "ArrowRight") step(1);
          }}
        >
          {current && full?.key === openKey ? (
            <img src={full?.url} alt={`${current.instanceName} 的截圖`} />
          ) : (
            <Spin />
          )}
        </div>
      </Modal>
    </div>
  );
}
