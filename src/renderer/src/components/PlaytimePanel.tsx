import { useCallback, useEffect, useState } from "react";
import { Alert, Empty, Spin, Tag, Tooltip } from "antd";
import { formatPlaytime, type PlaytimeStats } from "../../../shared/journal";

const shortDate = (date: string): string => {
  const [, month, day] = date.split("-");
  return `${Number(month)}/${Number(day)}`;
};

/** A round axis top in hours that fits the longest day. */
function axisTop(longest: number): number {
  const hours = longest / 3_600_000;
  return [0.5, 1, 2, 4, 6, 8, 12, 16, 24].find((value) => value >= hours) ?? 24;
}

/** Play time totals, the last 30 days and a list of instances. */
export default function PlaytimePanel(): React.JSX.Element {
  const [stats, setStats] = useState<PlaytimeStats>();
  const [error, setError] = useState("");
  const load = useCallback(async (): Promise<void> => {
    try {
      setStats(await window.api.getPlaytime());
      setError("");
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "無法讀取遊玩紀錄");
    }
  }, []);
  useEffect(() => {
    void load();
    const timer = window.setInterval(() => void load(), 60_000);
    return () => window.clearInterval(timer);
  }, [load]);

  if (error) return <Alert showIcon type="error" title={error} />;
  if (!stats)
    return (
      <div className="settings-loading">
        <Spin />
      </div>
    );
  if (!stats.sessions)
    return (
      <div className="journal-card">
        <Empty description="還沒有紀錄。從現在起，用啟動器玩遊戲就會開始累計。" />
      </div>
    );

  const top = axisTop(Math.max(...stats.days.map((day) => day.played)));
  const week = stats.days.slice(-7).reduce((sum, day) => sum + day.played, 0);
  const most = stats.instances[0].played || 1;
  return (
    <div className="journal-panel">
      <div className="journal-tiles">
        <div className="journal-card">
          <span>總遊玩時間</span>
          <strong>{formatPlaytime(stats.total)}</strong>
        </div>
        <div className="journal-card">
          <span>最近 7 天</span>
          <strong>{formatPlaytime(week)}</strong>
        </div>
        <div className="journal-card">
          <span>遊玩次數</span>
          <strong>{stats.sessions.toLocaleString()} 次</strong>
        </div>
      </div>
      <section className="journal-card">
        <h2>最近 30 天每日遊玩時間</h2>
        <div className="day-chart">
          {[top, top / 2, 0].map((value) => (
            <span
              key={value}
              className="day-grid"
              style={{ bottom: `${(value / top) * 100}%` }}
            >
              {value < 1 && value > 0 ? `${value * 60} 分` : `${value} 時`}
            </span>
          ))}
          <ol>
            {stats.days.map((day) => (
              <Tooltip
                key={day.date}
                title={`${shortDate(day.date)}：${formatPlaytime(day.played)}`}
              >
                <li
                  tabIndex={0}
                  aria-label={`${shortDate(day.date)} ${formatPlaytime(day.played)}`}
                >
                  {day.played > 0 && (
                    <i
                      style={{
                        height: `${Math.min(100, day.played / 36_000 / top)}%`,
                      }}
                    />
                  )}
                </li>
              </Tooltip>
            ))}
          </ol>
        </div>
        <div className="day-labels">
          <span>{shortDate(stats.days[0].date)}</span>
          <span>{shortDate(stats.days[15].date)}</span>
          <span>今天</span>
        </div>
      </section>
      <section className="journal-card">
        <h2>各實例</h2>
        <ul className="playtime-list">
          {stats.instances.map((item) => (
            <li key={item.instanceId}>
              <div>
                <strong>{item.name}</strong>
                {item.running && <Tag color="green">遊玩中</Tag>}
                <span>{formatPlaytime(item.played)}</span>
              </div>
              <i style={{ width: `${(item.played / most) * 100}%` }} />
              <p>
                {item.sessions} 次 · 上次遊玩{" "}
                {new Date(item.lastPlayed).toLocaleString("zh-TW", {
                  hour12: false,
                })}
              </p>
            </li>
          ))}
        </ul>
      </section>
      <p className="page-description">
        從 {new Date(stats.since ?? 0).toLocaleDateString("zh-TW")}{" "}
        開始記錄，只存在這台電腦。
      </p>
    </div>
  );
}
