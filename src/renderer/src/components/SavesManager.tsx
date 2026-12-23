import { useCallback, useEffect, useState } from "react";
import {
  Alert,
  Button,
  Empty,
  Modal,
  Popconfirm,
  Progress,
  Radio,
  Select,
  Spin,
  Tag,
  message,
} from "antd";
import {
  CompassOutlined,
  CopyOutlined,
  FolderOpenOutlined,
  GlobalOutlined,
  ImportOutlined,
  ReloadOutlined,
  SaveOutlined,
} from "@ant-design/icons";
import type { InstanceSummary } from "../../../shared/launcher";
import {
  gameModeLabel,
  type SavesOverview,
  type SavesProgress,
  type World,
  type WorldBackup,
} from "../../../shared/saves";
import WorldMap from "./WorldMap";

const errorText = (error: unknown): string =>
  error instanceof Error ? error.message : "存檔作業失敗";
const time = (value?: number): string =>
  value ? new Date(value).toLocaleString("zh-TW", { hour12: false }) : "未知";
const size = (value: number): string =>
  value >= 1024 ** 3
    ? `${(value / 1024 ** 3).toFixed(2)} GB`
    : `${(value / 1024 ** 2).toFixed(1)} MB`;

/** Instance detail tab: back up, restore and copy worlds. */
export default function SavesManager({
  instance,
  instances,
  locked,
}: {
  instance: InstanceSummary;
  instances: InstanceSummary[];
  locked: boolean;
}): React.JSX.Element {
  const [data, setData] = useState<SavesOverview>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<SavesProgress>();
  const [restoring, setRestoring] = useState<WorldBackup>();
  const [replace, setReplace] = useState(false);
  const [copying, setCopying] = useState<World>();
  const [targetId, setTargetId] = useState<string>();
  const [showOthers, setShowOthers] = useState(false);
  const [viewing, setViewing] = useState<World>();

  const load = useCallback(async (): Promise<void> => {
    try {
      setData(await window.api.getSaves(instance.id));
      setError("");
    } catch (reason) {
      setError(errorText(reason));
    }
  }, [instance.id]);
  // Reload when the game closes: it has just saved the world.
  useEffect(() => void load(), [load, locked]);
  useEffect(
    () =>
      window.api.onSavesProgress(
        (value) => value.instanceId === instance.id && setProgress(value),
      ),
    [instance.id],
  );

  const run = async (
    action: () => Promise<string | null>,
    done: (result: string) => string,
  ): Promise<void> => {
    setBusy(true);
    setProgress(undefined);
    try {
      const result = await action();
      if (result !== null) message.success(done(result));
    } catch (reason) {
      message.error(errorText(reason));
    } finally {
      setBusy(false);
      await load();
    }
  };

  const disabled = busy || locked;
  const backups = data?.backups ?? [];
  const own = backups.filter((b) => b.fromGame || b.instanceId === instance.id);
  const others = backups.filter((b) => !own.includes(b));
  const target = instances.find((item) => item.id === targetId);
  const copyVersion = copying?.version ?? instance.minecraftVersion;
  const exists = (backup?: WorldBackup): boolean =>
    !!data?.worlds.some(
      (world) => world.folder.toLowerCase() === backup?.folder.toLowerCase(),
    );

  const versionWarning = (from: string, to?: string): React.JSX.Element | null =>
    from && to && from !== to ? (
      <Alert
        showIcon
        type="warning"
        title={`世界是 ${from}，實例是 ${to}`}
        description="用較舊的版本開啟較新的世界，可能會損壞這份複本或打不開。"
      />
    ) : null;

  const renderBackup = (backup: WorldBackup): React.JSX.Element => (
    <li key={backup.id}>
      <div className="save-info">
        <strong>{backup.worldName}</strong>
        {backup.automatic && <Tag color="gold">取代前自動備份</Tag>}
        {backup.fromGame && <Tag>遊戲內備份</Tag>}
        <p>
          {time(backup.createdAt)} · {size(backup.size)}
          {backup.minecraftVersion && ` · ${backup.minecraftVersion}`}
          {backup.instanceId &&
            backup.instanceId !== instance.id &&
            ` · 來自「${backup.instanceName}」`}
        </p>
      </div>
      <div className="save-actions">
        <Button
          size="small"
          disabled={disabled}
          onClick={() => {
            setReplace(false);
            setRestoring(backup);
          }}
        >
          還原
        </Button>
        <Popconfirm
          title="刪除這份備份？"
          description="檔案會移到資源回收筒。"
          okText="刪除"
          cancelText="取消"
          okButtonProps={{ danger: true }}
          onConfirm={() =>
            run(
              async () => {
                await window.api.deleteWorldBackup(instance.id, backup.id);
                return "";
              },
              () => "已將備份移到資源回收筒",
            )
          }
        >
          <Button size="small" danger disabled={busy}>
            刪除
          </Button>
        </Popconfirm>
      </div>
    </li>
  );

  return (
    <div className="saves-manager">
      {locked && (
        <Alert
          showIcon
          type="info"
          title="遊戲正在執行，關閉後才能備份、還原或複製存檔。"
        />
      )}
      {error && <Alert showIcon type="error" title={error} />}
      {busy && progress && (
        <div className="saves-progress">
          <span>{progress.message}</span>
          <Progress percent={Math.round(progress.percent)} />
          <Button
            size="small"
            onClick={() => void window.api.cancelSaveJob(instance.id)}
          >
            取消
          </Button>
        </div>
      )}
      <section>
        <header className="saves-heading">
          <h2>世界</h2>
          <div className="save-actions">
            <Button
              icon={<ImportOutlined />}
              disabled={disabled}
              onClick={() =>
                void run(
                  () => window.api.importWorld(instance.id),
                  (folder) => `已加入世界「${folder}」`,
                )
              }
            >
              從 zip 匯入
            </Button>
            <Button
              icon={<ReloadOutlined />}
              disabled={busy}
              onClick={() => void load()}
            >
              重新整理
            </Button>
          </div>
        </header>
        {!data && !error && <Spin />}
        {data?.worlds.length === 0 && (
          <Empty description="這個實例還沒有單人世界" />
        )}
        <ul className="save-list">
          {data?.worlds.map((world) => (
            <li key={world.folder}>
              {world.icon ? (
                <img src={world.icon} alt="" />
              ) : (
                <span className="save-icon">
                  <GlobalOutlined />
                </span>
              )}
              <div className="save-info">
                <strong>{world.name ?? world.folder}</strong>
                <Tag>{gameModeLabel(world)}</Tag>
                {world.inUse && <Tag color="green">使用中</Tag>}
                <p>
                  {world.folder} · {size(world.size)}
                  {world.version && ` · ${world.version}`} · 上次遊玩{" "}
                  {time(world.lastPlayed)}
                </p>
              </div>
              <div className="save-actions">
                <Button
                  size="small"
                  icon={<CompassOutlined />}
                  onClick={() => setViewing(world)}
                >
                  查看地形
                </Button>
                <Button
                  size="small"
                  type="primary"
                  icon={<SaveOutlined />}
                  disabled={disabled || world.inUse}
                  onClick={() =>
                    void run(
                      () => window.api.backupWorld(instance.id, world.folder),
                      () => `已備份「${world.name ?? world.folder}」`,
                    )
                  }
                >
                  備份
                </Button>
                <Button
                  size="small"
                  icon={<CopyOutlined />}
                  disabled={disabled || world.inUse || instances.length < 2}
                  onClick={() => {
                    setTargetId(undefined);
                    setCopying(world);
                  }}
                >
                  複製到…
                </Button>
              </div>
            </li>
          ))}
        </ul>
      </section>
      <section>
        <header className="saves-heading">
          <h2>備份</h2>
          <Button
            icon={<FolderOpenOutlined />}
            onClick={() =>
              void window.api
                .openWorldBackups(instance.id)
                .catch((reason) => message.error(errorText(reason)))
            }
          >
            開啟備份資料夾
          </Button>
        </header>
        <p className="page-description">
          備份存在啟動器的資料位置，刪除實例後仍會保留。
        </p>
        {data && !own.length && <Empty description="還沒有備份" />}
        <ul className="save-list">{own.map(renderBackup)}</ul>
        {others.length > 0 && (
          <Button
            className="my-3"
            size="small"
            onClick={() => setShowOthers((value) => !value)}
          >
            {showOthers
              ? "隱藏其他實例的備份"
              : `顯示其他實例的備份（${others.length}）`}
          </Button>
        )}
        {showOthers && (
          <ul className="save-list">{others.map(renderBackup)}</ul>
        )}
      </section>

      {viewing && (
        <WorldMap
          instanceId={instance.id}
          world={viewing}
          onClose={() => setViewing(undefined)}
        />
      )}

      <Modal
        title={`還原「${restoring?.worldName ?? ""}」`}
        open={!!restoring}
        okText={replace ? "備份目前世界並取代" : "還原成新世界"}
        okButtonProps={{ danger: replace }}
        cancelText="取消"
        onCancel={() => setRestoring(undefined)}
        onOk={() => {
          const backup = restoring!;
          setRestoring(undefined);
          void run(
            () =>
              window.api.restoreWorld({
                instanceId: instance.id,
                backupId: backup.id,
                replace,
              }),
            (folder) => `已還原到「${folder}」`,
          );
        }}
      >
        <div className="saves-dialog">
          <p>備份時間：{time(restoring?.createdAt)}</p>
          {exists(restoring) ? (
            <Radio.Group
              value={replace}
              onChange={(event) => setReplace(event.target.value)}
              options={[
                { value: false, label: "加入成另一個世界，不動目前的世界" },
                {
                  value: true,
                  label: `取代目前的「${restoring?.folder}」，會先自動備份它`,
                },
              ]}
            />
          ) : (
            <p>會加入成世界「{restoring?.folder}」。</p>
          )}
          {versionWarning(
            restoring?.minecraftVersion ?? "",
            instance.minecraftVersion,
          )}
        </div>
      </Modal>

      <Modal
        title={`複製「${copying?.name ?? copying?.folder ?? ""}」`}
        open={!!copying}
        okText="複製"
        cancelText="取消"
        okButtonProps={{ disabled: !target }}
        onCancel={() => setCopying(undefined)}
        onOk={() => {
          const world = copying!;
          setCopying(undefined);
          void run(
            () =>
              window.api.copyWorld({
                instanceId: instance.id,
                folder: world.folder,
                targetId: target!.id,
              }),
            (folder) => `已複製到「${target!.name}」的「${folder}」`,
          );
        }}
      >
        <div className="saves-dialog">
          <Select
            style={{ width: "100%" }}
            placeholder="選擇目標實例"
            value={targetId}
            onChange={setTargetId}
            options={instances
              .filter((item) => item.id !== instance.id)
              .map((item) => ({
                value: item.id,
                label: `${item.name}（${item.minecraftVersion} · ${item.loader}）`,
              }))}
          />
          <p className="page-description">
            原本的世界會留在這裡。目標已有同名世界時，會用新的資料夾名稱；模組不會一起複製。
          </p>
          {versionWarning(copyVersion, target?.minecraftVersion)}
        </div>
      </Modal>
    </div>
  );
}
