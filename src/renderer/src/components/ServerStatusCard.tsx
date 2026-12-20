import { ReloadOutlined } from "@ant-design/icons";
import { Button, Tooltip } from "antd";
import type { MotdSpan } from "../../../shared/launcher";
import type { ServerPing } from "../hooks/useServerStatus";

export function Motd({ spans }: { spans: MotdSpan[] }): React.JSX.Element {
  return (
    <span className="server-motd">
      {spans.map((span, index) => (
        <span
          key={index}
          className={span.obfuscated ? "server-motd-obfuscated" : undefined}
          style={{
            color: span.color,
            fontWeight: span.bold ? 700 : undefined,
            fontStyle: span.italic ? "italic" : undefined,
            textDecoration:
              [
                span.underlined ? "underline" : "",
                span.strikethrough ? "line-through" : "",
              ]
                .filter(Boolean)
                .join(" ") || undefined,
          }}
        >
          {span.text}
        </span>
      ))}
    </span>
  );
}

function latencyClass(ms: number): string {
  if (ms < 120) return "good";
  if (ms < 300) return "fair";
  return "poor";
}

/** Favicon, MOTD, players and latency of a bound server. */
export default function ServerStatusCard({
  address,
  ping,
  onRefresh,
  actions,
  compact,
}: {
  address: string;
  ping?: ServerPing;
  onRefresh: () => void;
  actions?: React.ReactNode;
  compact?: boolean;
}): React.JSX.Element {
  const status =
    ping?.state === "online" || ping?.state === "loading"
      ? ping.status
      : undefined;
  const loading = !ping || ping.state === "loading";
  const offline = ping?.state === "offline";
  return (
    <div className={`server-card${compact ? " compact" : ""}`}>
      <div className="server-card-icon">
        {status?.favicon ? (
          <img src={status.favicon} alt="" />
        ) : (
          <span aria-hidden="true">{address.slice(0, 1).toUpperCase()}</span>
        )}
      </div>
      <div className="server-card-body">
        <div className="server-card-title">
          <span
            className={`server-dot ${offline ? "offline" : loading && !status ? "pending" : "online"}`}
          />
          <span className="server-card-address">{address}</span>
          {status && (
            <span className="server-card-version">{status.versionName}</span>
          )}
        </div>
        <div className="server-card-motd">
          {offline ? (
            <span className="server-card-error">離線：{ping.error}</span>
          ) : status ? (
            <Motd spans={status.motd} />
          ) : (
            <span className="server-card-muted">正在取得伺服器狀態…</span>
          )}
        </div>
      </div>
      <div className="server-card-meta">
        {status && (
          <>
            <Tooltip
              title={
                status.playerSample.length
                  ? status.playerSample.join("、")
                  : undefined
              }
            >
              <span className="server-card-players">
                {status.playersOnline.toLocaleString()} /{" "}
                {status.playersMax.toLocaleString()} 位玩家
              </span>
            </Tooltip>
            <span className={`server-card-latency ${latencyClass(status.latencyMs)}`}>
              {status.latencyMs} ms
            </span>
          </>
        )}
        <div className="server-card-actions">
          <Tooltip title="重新整理">
            <Button
              size="small"
              type="text"
              icon={<ReloadOutlined />}
              loading={loading}
              onClick={onRefresh}
              aria-label="重新整理伺服器狀態"
            />
          </Tooltip>
          {actions}
        </div>
      </div>
    </div>
  );
}
