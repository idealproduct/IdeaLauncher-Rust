import { useCallback, useEffect, useRef, useState } from "react";
import { Alert, Button, Modal, Spin, Tag, message } from "antd";
import {
  CheckOutlined,
  FileTextOutlined,
  PlayCircleOutlined,
  ToolOutlined,
} from "@ant-design/icons";
import type {
  CrashConfidence,
  CrashDiagnosis,
  CrashFixAction,
  CrashSource,
} from "../../../shared/crash";
import { openLogs } from "./LogWindow";

/** Opens the crash assistant for the last run of an instance. */
export function openCrashDiagnosis(instanceId: string): void {
  window.dispatchEvent(
    new CustomEvent("launcher:open-crash", { detail: instanceId }),
  );
}

const confidenceTag: Record<CrashConfidence, { color: string; label: string }> =
  {
    high: { color: "red", label: "很可能" },
    medium: { color: "orange", label: "可能" },
    low: { color: "default", label: "參考" },
  };

const sourceLabel: Record<CrashSource["kind"], string> = {
  crashReport: "崩潰報告",
  latestLog: "latest.log",
  hsErr: "Java 錯誤記錄",
  output: "遊戲輸出",
};

function actionKey(action: CrashFixAction): string {
  return JSON.stringify(action);
}

function actionLabel(action: CrashFixAction): string {
  switch (action.type) {
    case "disableMod":
      return `停用「${action.name}」`;
    case "setMemory":
      return `最大記憶體改為 ${action.maxMemory} MB`;
    case "setJava":
      return `改用 Java ${action.major}`;
    case "verifyFiles":
      return "驗證並修復檔案";
  }
}

export default function CrashDiagnosisModal(): React.JSX.Element {
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [diagnosis, setDiagnosis] = useState<CrashDiagnosis | null>(null);
  const [applied, setApplied] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string>();
  const [relaunching, setRelaunching] = useState(false);
  const handled = useRef(new Set<string>());
  const current = useRef<string | undefined>(undefined);

  const diagnose = useCallback(async (instanceId: string) => {
    current.current = instanceId;
    setOpen(true);
    setLoading(true);
    setDiagnosis(null);
    setApplied({});
    try {
      const result = await window.api.diagnoseCrash(instanceId);
      if (current.current !== instanceId) return;
      if (!result) {
        setOpen(false);
        message.info("遊戲仍在執行中");
        return;
      }
      setDiagnosis(result);
    } catch (error) {
      if (current.current !== instanceId) return;
      setOpen(false);
      message.error(error instanceof Error ? error.message : "無法分析崩潰");
    } finally {
      if (current.current === instanceId) setLoading(false);
    }
  }, []);

  useEffect(() => {
    const unsubscribe = window.api.onProcessState((state) => {
      // Only runs that ended on their own with an error code; launch errors
      // (no exit code) are already shown where the game was started.
      if (
        state.status !== "failed" ||
        state.exitCode === undefined ||
        state.stopped
      )
        return;
      const key = `${state.instanceId}@${state.startedAt}`;
      if (handled.current.has(key)) return;
      handled.current.add(key);
      // Let the last output lines and log files settle first.
      window.setTimeout(() => void diagnose(state.instanceId), 800);
    });
    const show = (event: Event): void => {
      const id = (event as CustomEvent<string>).detail;
      if (id) void diagnose(id);
    };
    window.addEventListener("launcher:open-crash", show);
    return () => {
      unsubscribe();
      window.removeEventListener("launcher:open-crash", show);
    };
  }, [diagnose]);

  const apply = async (action: CrashFixAction): Promise<void> => {
    if (!diagnosis) return;
    const key = actionKey(action);
    setBusy(key);
    try {
      const result = await window.api.applyCrashFix(
        diagnosis.instanceId,
        action,
      );
      setApplied((value) => ({ ...value, [key]: result }));
      message.success(result);
    } catch (error) {
      message.error(error instanceof Error ? error.message : "無法套用修正");
    } finally {
      setBusy(undefined);
    }
  };

  const relaunch = async (): Promise<void> => {
    if (!diagnosis) return;
    setRelaunching(true);
    try {
      await window.api.launchInstance(diagnosis.instanceId);
      setOpen(false);
    } catch (error) {
      message.error(error instanceof Error ? error.message : "啟動失敗");
    } finally {
      setRelaunching(false);
    }
  };

  const close = (): void => {
    current.current = undefined;
    setOpen(false);
  };

  const files = diagnosis?.sources.filter((source) => source.path) ?? [];
  const anyApplied = Object.keys(applied).length > 0;

  return (
    <Modal
      title={
        <span className="text-white">
          {diagnosis
            ? `「${diagnosis.instanceName}」崩潰了`
            : "正在分析崩潰原因"}
        </span>
      }
      open={open}
      onCancel={close}
      width={760}
      className="dark-modal crash-dialog"
      footer={
        diagnosis
          ? [
              ...files.map((source) => (
                <Button
                  key={source.path}
                  icon={<FileTextOutlined />}
                  onClick={() =>
                    void window.api
                      .openCrashFile(diagnosis.instanceId, source.path!)
                      .catch((error: unknown) =>
                        message.error(
                          error instanceof Error ? error.message : "無法開啟",
                        ),
                      )
                  }
                >
                  {sourceLabel[source.kind]}
                </Button>
              )),
              <Button
                key="logs"
                onClick={() => {
                  close();
                  openLogs(diagnosis.instanceId);
                }}
              >
                查看日誌
              </Button>,
              <Button
                key="launch"
                type={anyApplied ? "primary" : "default"}
                icon={<PlayCircleOutlined />}
                loading={relaunching}
                onClick={() => void relaunch()}
              >
                重新啟動
              </Button>,
            ]
          : null
      }
    >
      {loading && (
        <div className="crash-loading">
          <Spin />
          <span>正在讀取崩潰報告與日誌…</span>
        </div>
      )}
      {diagnosis && (
        <div className="crash-body">
          <Alert
            type="error"
            showIcon
            title={
              diagnosis.exitCode !== undefined
                ? `遊戲異常結束（退出碼 ${diagnosis.exitCode}）`
                : "遊戲異常結束"
            }
            description={
              diagnosis.exception && (
                <span className="crash-meta">{diagnosis.exception}</span>
              )
            }
          />
          <div className="crash-findings">
            {diagnosis.findings.map((finding, index) => (
              <section className="crash-finding" key={index}>
                <header>
                  <Tag color={confidenceTag[finding.confidence].color}>
                    {confidenceTag[finding.confidence].label}
                  </Tag>
                  <strong>{finding.title}</strong>
                </header>
                <p>{finding.detail}</p>
                {finding.mods.length > 0 && (
                  <div className="crash-mods">
                    {finding.mods.map((mod) => (
                      <Tag key={mod.path ?? mod.name} title={mod.path}>
                        {mod.name}
                        {mod.version ? ` ${mod.version}` : ""}
                      </Tag>
                    ))}
                  </div>
                )}
                {finding.actions.length > 0 && (
                  <div className="crash-actions">
                    {finding.actions.map((action) => {
                      const key = actionKey(action);
                      const done = applied[key];
                      return (
                        <Button
                          key={key}
                          size="small"
                          type={done ? "default" : "primary"}
                          ghost={!done}
                          icon={done ? <CheckOutlined /> : <ToolOutlined />}
                          loading={busy === key}
                          disabled={!!done || (!!busy && busy !== key)}
                          title={done}
                          onClick={() => void apply(action)}
                        >
                          {done ? "已套用" : actionLabel(action)}
                        </Button>
                      );
                    })}
                  </div>
                )}
                {finding.evidence.length > 0 && (
                  <details>
                    <summary>相關記錄</summary>
                    <pre>{finding.evidence.join("\n")}</pre>
                  </details>
                )}
              </section>
            ))}
          </div>
          {diagnosis.logExcerpt && (
            <details className="crash-excerpt">
              <summary>日誌節錄（錯誤前後）</summary>
              <pre>{diagnosis.logExcerpt}</pre>
            </details>
          )}
        </div>
      )}
    </Modal>
  );
}
