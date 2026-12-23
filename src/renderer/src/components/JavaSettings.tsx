import { FolderOpenOutlined, ReloadOutlined } from "@ant-design/icons";
import { Alert, Button, Form, Select, Tag } from "antd";
import { useCallback, useEffect, useState } from "react";
import type {
  InstanceSummary,
  JavaInstall,
  JavaScan,
} from "../../../shared/launcher";

interface Props {
  /** The chosen path; empty means automatic. */
  value: string;
  onChange: (path: string) => void;
  disabled: boolean;
  /** Java version of the edited instance; absent in the global settings. */
  required?: number;
  /** Global settings only: the choice applies to every instance. */
  forced?: boolean;
}

const AUTO = "";

const samePath = (a: string, b: string): boolean =>
  a.replaceAll("/", "\\").toLowerCase() ===
  b.replaceAll("/", "\\").toLowerCase();

// Mirrors `java_scan::is_compatible`.
const fits = (required: number, major: number): boolean =>
  major === required || (required === 16 && major === 17);

const title = (java: JavaInstall): string =>
  `Java ${java.version}（${java.vendor} ${java.jdk ? "JDK" : "JRE"}${java.native ? "" : `，${java.arch}`}）`;

const errorText = (reason: unknown, fallback: string): string =>
  reason instanceof Error ? reason.message : fallback;

export default function JavaSettings(props: Props): React.JSX.Element {
  const { value, onChange, disabled, required, forced = false } = props;
  const [scan, setScan] = useState<JavaScan>();
  const [instances, setInstances] = useState<InstanceSummary[]>([]);
  const [picked, setPicked] = useState<JavaInstall>();
  const [scanning, setScanning] = useState(false);
  const [error, setError] = useState("");

  const refresh = useCallback(async (): Promise<void> => {
    setScanning(true);
    setError("");
    try {
      const [found, list] = await Promise.all([
        window.api.scanJava(),
        window.api.getInstances(),
      ]);
      setScan(found);
      setInstances(list);
    } catch (reason) {
      setError(errorText(reason, "無法偵測 Java"));
    } finally {
      setScanning(false);
    }
  }, []);
  useEffect(() => {
    void refresh();
  }, [refresh, required]);

  const browse = async (): Promise<void> => {
    setError("");
    try {
      const java = await window.api.chooseJava();
      if (!java) return;
      if (required !== undefined && !fits(required, java.major)) {
        setError(
          `選到的是 Java ${java.version}，但這個實例需要 Java ${required}，因此沒有套用。`,
        );
        return;
      }
      setPicked(java);
      onChange(java.path);
    } catch (reason) {
      setError(errorText(reason, "無法使用這個 Java"));
    }
  };

  const installs = [...(scan?.installs ?? [])];
  if (picked && !installs.some((java) => samePath(java.path, picked.path)))
    installs.push(picked);
  const find = (path: string): JavaInstall | undefined =>
    installs.find((java) => samePath(java.path, path));
  const selected = value ? find(value) : undefined;

  const autoDetail = (major: number): React.ReactNode => {
    const pick = scan?.picks.find((item) => item.major === major);
    if (!pick) return null;
    const java = pick.path ? find(pick.path) : undefined;
    return java ? (
      <>
        {title(java)}
        <small>{java.path}</small>
      </>
    ) : (
      "電腦上沒有，安裝或啟動時會自動下載"
    );
  };

  // Global settings: who follows this choice, by the Java version they need.
  const followers = new Map<number, string[]>();
  if (required === undefined)
    for (const instance of instances) {
      const inherits =
        forced || instance.inheritedSettings.includes("javaPathOverride");
      if (!inherits && (value || instance.javaPathOverride)) continue;
      const names = followers.get(instance.javaMajorVersion) ?? [];
      followers.set(instance.javaMajorVersion, [...names, instance.name]);
    }
  const groups = [...followers].sort(([a], [b]) => a - b);
  const broken = selected
    ? groups.filter(([major]) => !fits(major, selected.major))
    : [];

  return (
    <>
      <Form.Item
        label="使用的 Java"
        extra={
          required === undefined
            ? "自動選擇會依每個實例需要的版本，使用電腦上已安裝的 Java；沒有合適的才下載。"
            : `這個實例需要 Java ${required}，其他版本無法選取。`
        }
      >
        <div className="java-picker">
          <Select
            aria-label="使用的 Java"
            loading={scanning}
            disabled={disabled}
            value={selected?.path ?? value}
            onChange={onChange}
            options={[
              { value: AUTO, label: "自動選擇（建議）" },
              ...(value && !selected
                ? [{ value, label: `自訂路徑：${value}` }]
                : []),
              ...installs.map((java) => ({
                value: java.path,
                label: title(java),
                disabled: required !== undefined && !fits(required, java.major),
              })),
            ]}
            optionRender={(option) => {
              const java = option.value ? find(String(option.value)) : undefined;
              return (
                <div className="java-option">
                  {option.label}
                  {java && (
                    <small>
                      {java.source} · {java.path}
                    </small>
                  )}
                </div>
              );
            }}
          />
          <Button
            icon={<FolderOpenOutlined />}
            disabled={disabled}
            onClick={() => void browse()}
          >
            瀏覽
          </Button>
          <Button
            icon={<ReloadOutlined />}
            loading={scanning}
            onClick={() => void refresh()}
          >
            重新偵測
          </Button>
        </div>
      </Form.Item>
      {error && <Alert type="error" showIcon title={error} />}
      {selected && <p className="java-path">{selected.path}</p>}
      {value && !selected && scan && !scanning && (
        <Alert
          type="warning"
          showIcon
          title="掃描時沒有找到這個 Java，它可能已被移除"
          description="改成「自動選擇」就會使用電腦上其他合適的 Java。"
        />
      )}
      {selected && required !== undefined && !fits(required, selected.major) && (
        <Alert
          type="warning"
          showIcon
          title={`指定的是 Java ${selected.major}，但這個實例需要 Java ${required}，會無法啟動`}
          description="請改成「自動選擇」，或選擇版本相符的 Java。"
        />
      )}
      {broken.length > 0 && (
        <Alert
          type="warning"
          showIcon
          title={`有實例需要別的版本，指定 Java ${selected!.major} 後會無法啟動`}
          description={broken
            .map(([major, names]) => `Java ${major}：${names.join("、")}`)
            .join("；")}
        />
      )}
      {!value && required !== undefined && scan && (
        <div className="java-auto">
          <Tag color="green">自動套用</Tag>
          <span>{autoDetail(required)}</span>
        </div>
      )}
      {!value &&
        scan &&
        groups.map(([major, names]) => (
          <div className="java-auto" key={major}>
            <Tag color="green">Java {major}</Tag>
            <span>
              {autoDetail(major)}
              <small>用於：{names.join("、")}</small>
            </span>
          </div>
        ))}
    </>
  );
}
