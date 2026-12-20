import { useEffect, useRef, useState } from "react";
import { Alert, Checkbox, Drawer, Empty, Select, Tag } from "antd";
import { LOG_LIMIT, type LauncherLog } from "../../../shared/logs";

export function openLogs(sourceId?: string): void {
  window.dispatchEvent(
    new CustomEvent("launcher:open-logs", { detail: sourceId }),
  );
}

export default function LogWindow(): React.JSX.Element {
  const [open, setOpen] = useState(false);
  const [entries, setEntries] = useState<LauncherLog[]>([]);
  const [source, setSource] = useState("all");
  const [follow, setFollow] = useState(true);
  const [error, setError] = useState("");
  const output = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let active = true;
    const merge = (batch: LauncherLog[]): void => {
      if (active)
        setEntries((current) =>
          [
            ...new Map(
              [...current, ...batch].map((entry) => [entry.id, entry]),
            ).values(),
          ]
            .sort((a, b) => a.id - b.id)
            .slice(-LOG_LIMIT),
        );
    };
    const unsubscribe = window.api.onLogsChanged(merge);
    const restore: (() => void)[] = [];
    for (const method of ["log", "info", "warn", "error"] as const) {
      const original = console[method];
      console[method] = (...args: unknown[]) => {
        original.apply(console, args);
        const text = args
          .map((value) => {
            try {
              return value instanceof Error
                ? value.message
                : typeof value === "string"
                  ? value
                  : JSON.stringify(value);
            } catch {
              return "[無法序列化的輸出]";
            }
          })
          .join(" ");
        void window.api
          .writeLog(
            text,
            method === "error" ? "error" : method === "warn" ? "warn" : "info",
          )
          .catch(() => undefined);
      };
      restore.push(() => {
        console[method] = original;
      });
    }
    void window.api
      .getLogs()
      .then(merge)
      .catch((reason) => setError(String(reason)));
    const show = (event: Event): void => {
      setSource((event as CustomEvent<string>).detail || "all");
      setOpen(true);
    };
    const reportError = (event: ErrorEvent): void => {
      void window.api.writeLog(event.message).catch(() => undefined);
    };
    const reportRejection = (event: PromiseRejectionEvent): void => {
      void window.api
        .writeLog(
          event.reason instanceof Error
            ? event.reason.message
            : String(event.reason),
        )
        .catch(() => undefined);
    };
    window.addEventListener("launcher:open-logs", show);
    window.addEventListener("error", reportError);
    window.addEventListener("unhandledrejection", reportRejection);
    return () => {
      active = false;
      unsubscribe();
      restore.forEach((reset) => reset());
      window.removeEventListener("launcher:open-logs", show);
      window.removeEventListener("error", reportError);
      window.removeEventListener("unhandledrejection", reportRejection);
    };
  }, []);
  const visible = entries.filter(
    (entry) => source === "all" || (entry.sourceId || entry.source) === source,
  );
  useEffect(() => {
    if (follow && open && output.current)
      output.current.scrollTop = output.current.scrollHeight;
  }, [entries, source, follow, open]);
  const sources = new Map<string, string>();
  for (const entry of entries) {
    const key = entry.sourceId || entry.source;
    if (!sources.has(key) || entry.source !== "實例程序")
      sources.set(key, entry.source);
  }
  if (source !== "all" && !sources.has(source)) sources.set(source, "所選實例");
  return (
    <Drawer
      title="輸出日誌"
      placement="bottom"
      size="large"
      zIndex={1200}
      open={open}
      onClose={() => setOpen(false)}
      styles={{
        body: {
          display: "flex",
          flexDirection: "column",
          gap: 12,
          overflow: "hidden",
        },
        wrapper: { height: "min(560px, 80vh)" },
      }}
    >
      <div className="log-window-toolbar">
        <Select
          aria-label="日誌來源"
          value={source}
          onChange={setSource}
          style={{ minWidth: 190, maxWidth: "100%" }}
          options={[
            { value: "all", label: "所有輸出" },
            ...[...sources].map(([value, label]) => ({ value, label })),
          ]}
        />
        <Checkbox
          checked={follow}
          onChange={(event) => setFollow(event.target.checked)}
        >
          自動捲動
        </Checkbox>
        <span className="page-description">
          {visible.length} 筆 · 本次啟動最多保留 {LOG_LIMIT.toLocaleString()}{" "}
          筆，重啟即清除
        </span>
      </div>
      {error && <Alert type="error" title={error} />}
      <div
        ref={output}
        className="global-log-output"
        role="log"
        aria-label="啟動器輸出"
      >
        {!visible.length ? (
          <Empty description="尚無此來源的日誌" />
        ) : (
          visible.map((entry) => (
            <div key={entry.id} className={`log-line log-${entry.level}`}>
              <time>{new Date(entry.timestamp).toLocaleTimeString()}</time>{" "}
              <Tag>{entry.source}</Tag> <span>{entry.message}</span>
            </div>
          ))
        )}
      </div>
    </Drawer>
  );
}
