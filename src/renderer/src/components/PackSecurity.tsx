import { Alert, Checkbox, Collapse, Tag } from "antd";
import type {
  PackSecurity as Security,
  SecurityFinding,
  UnofficialFile,
} from "../../../shared/content";

const limits =
  "檢查只能比對已公開的惡意程式特徵，沒有發現不代表檔案一定安全。";

function originText(file: UnofficialFile): string {
  if (file.origin === "external") return `從 ${file.host} 下載`;
  if (file.origin === "unknown") return "暫時無法查證來源";
  if (file.executable) return "可執行的程式或指令檔";
  return "CurseForge 和 Modrinth 上都找不到";
}

export function FindingList({
  findings,
}: {
  findings: SecurityFinding[];
}): React.JSX.Element {
  return (
    <ul className="security-list">
      {findings.map((finding) => (
        <li key={`${finding.path}:${finding.reason}`}>
          <strong>{finding.path}</strong>
          <Tag color={finding.severity === "known" ? "red" : "orange"}>
            {finding.severity === "known" ? "已知惡意程式" : "可疑"}
          </Tag>
          <p>{finding.reason}</p>
          {finding.location && <p>位置：{finding.location}</p>}
        </li>
      ))}
    </ul>
  );
}

export function FindingAlert({
  findings,
}: {
  findings: SecurityFinding[];
}): React.JSX.Element {
  const known = findings.some((finding) => finding.severity === "known");
  return (
    <Alert
      showIcon
      type={known ? "error" : "warning"}
      title={
        known ? "發現符合已知惡意程式的檔案，建議不要安裝" : "發現可疑的檔案"
      }
      description={
        <>
          <p>
            {known
              ? "惡意模組可能會竊取帳號、密碼與瀏覽器資料。"
              : "這些寫法也可能出現在正常模組裡，請先向模組包作者確認。"}
          </p>
          <FindingList findings={findings} />
        </>
      }
    />
  );
}

/** Safety check result shown before a modpack is imported. */
export default function PackSecurity({
  security,
  accepted,
  disabled,
  onAccept,
}: {
  security: Security;
  accepted: boolean;
  disabled: boolean;
  onAccept: (value: boolean) => void;
}): React.JSX.Element {
  const { findings, unofficial, incomplete } = security;
  const details = [
    unofficial.length > 0 && {
      key: "unofficial",
      label: `${unofficial.length} 個檔案不是來自官方平台，或無法查證`,
      children: (
        <ul className="security-list">
          {unofficial.map((file) => (
            <li key={file.path}>
              <strong>{file.path}</strong>
              <p>{originText(file)}</p>
            </li>
          ))}
        </ul>
      ),
    },
    incomplete.length > 0 && {
      key: "incomplete",
      label: `${incomplete.length} 個檔案無法完整檢查`,
      children: (
        <ul className="security-list">
          {incomplete.map((path) => (
            <li key={path}>
              <strong>{path}</strong>
            </li>
          ))}
        </ul>
      ),
    },
  ].filter((item) => item !== false);
  return (
    <div className="pack-security">
      {findings.length > 0 ? (
        <FindingAlert findings={findings} />
      ) : (
        <Alert
          showIcon
          type={details.length ? "warning" : "info"}
          title={
            details.length
              ? "未發現已知惡意程式，但有檔案需要留意"
              : "包內檔案未發現已知惡意程式"
          }
          description={`${limits}下載項目會在安裝前另外檢查。`}
        />
      )}
      {details.length > 0 && <Collapse size="small" defaultActiveKey="unofficial" items={details} />}
      {findings.length > 0 && (
        <Checkbox
          checked={accepted}
          disabled={disabled}
          onChange={(event) => onAccept(event.target.checked)}
        >
          我了解風險，仍要安裝這個模組包
        </Checkbox>
      )}
    </div>
  );
}
