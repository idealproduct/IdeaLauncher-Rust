import { useEffect, useMemo, useState } from "react";
import {
  Alert,
  Button,
  Input,
  Popconfirm,
  Segmented,
  Switch,
  Table,
  Tag,
  Tooltip,
  message,
} from "antd";
import {
  CloudDownloadOutlined,
  DeleteOutlined,
  FolderOpenOutlined,
  ReloadOutlined,
  SyncOutlined,
} from "@ant-design/icons";
import InstanceImage from "./InstanceImage";
import { useDownloads } from "../hooks/useDownloads";
import {
  translationActive,
  useL10nSettings,
  useTranslations,
} from "../hooks/useLocalization";
import ChineseNameEditor from "./ChineseNameEditor";
import "../assets/l10n.css";
import {
  contentFolders,
  contentLabels,
  type ContentUpdate,
  type LocalContent,
  type LocalContentKind,
} from "../../../shared/content";

const kinds: LocalContentKind[] = ["mod", "resourcepack", "shader"];

function formatSize(bytes: number): string {
  if (bytes <= 0) return "—";
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function errorText(error: unknown, fallback: string): string {
  return error instanceof Error ? error.message : fallback;
}

/** Lists, toggles, removes and updates the content inside one instance. */
export default function ContentManager({
  instanceId,
  locked,
}: {
  instanceId: string;
  /** True while the game runs: files cannot change then. */
  locked: boolean;
}): React.JSX.Element {
  const [items, setItems] = useState<LocalContent[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [kind, setKind] = useState<LocalContentKind>("mod");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const [busyPaths, setBusyPaths] = useState<string[]>([]);
  const [updates, setUpdates] = useState<ContentUpdate[]>();
  const [checking, setChecking] = useState(false);
  const [removing, setRemoving] = useState(false);
  const { tasks } = useDownloads();
  const finishedForInstance = tasks
    .filter(
      (task) => task.instanceId === instanceId && task.status === "complete",
    )
    .map((task) => task.id)
    .join(",");

  const load = async (): Promise<void> => {
    setLoading(true);
    try {
      setItems(await window.api.getLocalContent(instanceId));
      setError("");
    } catch (reason) {
      setError(errorText(reason, "無法讀取實例內容"));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    setSelected([]);
    setUpdates(undefined);
    void load();
    // Reload when an install into this instance finishes.
  }, [instanceId, finishedForInstance]);

  const updatesByPath = useMemo(
    () => new Map((updates ?? []).map((update) => [update.path, update])),
    [updates],
  );

  const visible = items.filter((item) => {
    if (item.kind !== kind) return false;
    const needle = query.trim().toLowerCase();
    if (!needle) return true;
    return [item.name, item.zhName, item.fileName, item.description]
      .filter(Boolean)
      .some((value) => value!.toLowerCase().includes(needle));
  });

  const l10n = useL10nSettings();
  const showZh = l10n?.showChineseNames ?? true;
  const { translations } = useTranslations(
    visible.map((item) => item.description),
    translationActive(l10n),
  );
  const renameItem = (path: string, zhName?: string): void =>
    setItems((list) =>
      list.map((item) => (item.path === path ? { ...item, zhName } : item)),
    );

  const toggle = async (
    item: LocalContent,
    enabled: boolean,
  ): Promise<void> => {
    setBusyPaths((current) => [...current, item.path]);
    try {
      await window.api.setContentEnabled({
        instanceId,
        path: item.path,
        enabled,
      });
      await load();
    } catch (reason) {
      message.error(errorText(reason, "無法變更啟用狀態"));
    } finally {
      setBusyPaths((current) => current.filter((path) => path !== item.path));
    }
  };

  const remove = async (paths: string[]): Promise<void> => {
    setRemoving(true);
    try {
      await window.api.removeContent({ instanceId, paths });
      message.success(`已將 ${paths.length} 個項目移到資源回收筒`);
      setSelected((current) => current.filter((path) => !paths.includes(path)));
      await load();
    } catch (reason) {
      message.error(errorText(reason, "移除失敗"));
    } finally {
      setRemoving(false);
    }
  };

  const checkUpdates = async (): Promise<void> => {
    setChecking(true);
    try {
      const found = await window.api.getContentUpdates(instanceId);
      setUpdates(found);
      if (found.length === 0)
        message.success("所有透過啟動器安裝的內容都是最新版本");
      else message.info(`有 ${found.length} 個項目可以更新`);
    } catch (reason) {
      message.error(errorText(reason, "無法檢查更新"));
    } finally {
      setChecking(false);
    }
  };

  const installUpdate = async (update: ContentUpdate): Promise<void> => {
    try {
      await window.api.installContent({
        projectId: update.projectId,
        fileId: update.fileId,
        instanceId,
        name: update.displayName,
        kind: update.kind,
      });
      setUpdates((current) => current?.filter((u) => u.path !== update.path));
    } catch (reason) {
      message.error(errorText(reason, `無法更新 ${update.displayName}`));
    }
  };

  const installAll = async (): Promise<void> => {
    const pending = (updates ?? []).filter((u) => u.kind === kind);
    for (const update of pending) await installUpdate(update);
    if (pending.length) message.success("已加入下載中心，完成後清單會自動更新");
  };

  const counts = Object.fromEntries(
    kinds.map((k) => [k, items.filter((item) => item.kind === k).length]),
  ) as Record<LocalContentKind, number>;
  const kindUpdates = (updates ?? []).filter((u) => u.kind === kind);

  return (
    <section className="content-manager">
      {locked && (
        <Alert
          showIcon
          type="info"
          title="遊戲執行中，關閉遊戲後才能啟用、停用或移除內容。"
        />
      )}
      {error && <Alert showIcon type="error" title={error} />}
      <div className="content-manager-toolbar">
        <Segmented
          value={kind}
          onChange={(value) => {
            setKind(value as LocalContentKind);
            setSelected([]);
          }}
          options={kinds.map((k) => ({
            value: k,
            label: `${contentLabels[k]} (${counts[k]})`,
          }))}
        />
        <Input.Search
          allowClear
          placeholder="搜尋名稱或檔名"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          style={{ maxWidth: 260 }}
        />
        <div className="content-manager-actions">
          <Tooltip title="只會檢查透過 IdeaLauncher 從 CurseForge 安裝的項目（包含模組包內的模組）">
            <Button
              icon={<SyncOutlined />}
              loading={checking}
              onClick={() => void checkUpdates()}
            >
              檢查更新
            </Button>
          </Tooltip>
          {kindUpdates.length > 0 && (
            <Button
              type="primary"
              icon={<CloudDownloadOutlined />}
              disabled={locked}
              onClick={() => void installAll()}
            >
              全部更新（{kindUpdates.length}）
            </Button>
          )}
          <Popconfirm
            title={`移除 ${selected.length} 個項目？`}
            description="檔案會移到資源回收筒，可以從那裡還原。"
            okText="移除"
            cancelText="取消"
            disabled={!selected.length || locked}
            onConfirm={() => remove(selected)}
          >
            <Button
              danger
              icon={<DeleteOutlined />}
              loading={removing}
              disabled={!selected.length || locked}
            >
              移除選取
            </Button>
          </Popconfirm>
          <Button
            icon={<FolderOpenOutlined />}
            onClick={() =>
              void window.api
                .openContentDirectory(instanceId, contentFolders[kind])
                .catch((reason) =>
                  message.error(errorText(reason, "無法開啟資料夾")),
                )
            }
          >
            開啟資料夾
          </Button>
          <Button
            icon={<ReloadOutlined />}
            loading={loading}
            onClick={() => void load()}
          />
        </div>
      </div>
      <Table<LocalContent>
        rowKey="path"
        size="small"
        loading={loading}
        dataSource={visible}
        pagination={visible.length > 50 ? { pageSize: 50 } : false}
        locale={{
          emptyText: query
            ? "沒有符合的項目"
            : `尚未安裝${contentLabels[kind]}，可從「探索內容」安裝或開啟資料夾放入檔案`,
        }}
        rowSelection={{
          selectedRowKeys: selected,
          onChange: (keys) => setSelected(keys as string[]),
          getCheckboxProps: () => ({ disabled: locked }),
        }}
        columns={[
          {
            key: "name",
            title: "名稱",
            render: (_, item) => {
              const update = updatesByPath.get(item.path);
              return (
                <div
                  className={`content-row ${item.enabled ? "" : "is-disabled"}`}
                >
                  <span className="content-row-icon">
                    <InstanceImage
                      icon={item.icon}
                      name={item.name ?? item.fileName}
                    />
                  </span>
                  <div className="content-row-text">
                    <strong
                      title={
                        item.description
                          ? (translations[item.description.trim()] ??
                            item.description)
                          : undefined
                      }
                    >
                      {showZh && item.zhName
                        ? item.zhName
                        : (item.name ?? item.fileName)}
                      {showZh && item.zhName && (
                        <span className="local-content-zh-name">
                          {item.name ?? item.fileName}
                        </span>
                      )}
                      {item.name && (
                        <ChineseNameEditor
                          name={item.name}
                          zhName={item.zhName}
                          onChange={(zhName) => renameItem(item.path, zhName)}
                        />
                      )}
                    </strong>
                    <span>
                      {item.name
                        ? item.fileName
                        : item.description
                          ? (translations[item.description.trim()] ??
                            item.description)
                          : ""}
                    </span>
                    {update && (
                      <Tag color="green">可更新：{update.displayName}</Tag>
                    )}
                  </div>
                </div>
              );
            },
          },
          {
            key: "version",
            title: "版本",
            width: 140,
            render: (_, item) => item.version ?? "—",
          },
          {
            key: "size",
            title: "大小",
            width: 90,
            render: (_, item) => formatSize(item.size),
          },
          {
            key: "enabled",
            title: "啟用",
            width: 70,
            render: (_, item) =>
              item.isDirectory ? (
                <Tooltip title="資料夾形式的資源包請在遊戲內啟用或停用">
                  <Switch size="small" checked disabled />
                </Tooltip>
              ) : (
                <Switch
                  size="small"
                  checked={item.enabled}
                  loading={busyPaths.includes(item.path)}
                  disabled={locked}
                  onChange={(checked) => void toggle(item, checked)}
                />
              ),
          },
          {
            key: "actions",
            title: "",
            width: 110,
            render: (_, item) => {
              const update = updatesByPath.get(item.path);
              return (
                <div className="content-row-actions">
                  {update && (
                    <Tooltip title={`更新為 ${update.fileName}`}>
                      <Button
                        size="small"
                        type="primary"
                        icon={<CloudDownloadOutlined />}
                        disabled={locked}
                        onClick={() => {
                          void installUpdate(update).then(() =>
                            message.success("已加入下載中心"),
                          );
                        }}
                      />
                    </Tooltip>
                  )}
                  <Popconfirm
                    title={`移除「${item.name ?? item.fileName}」？`}
                    description="檔案會移到資源回收筒。"
                    okText="移除"
                    cancelText="取消"
                    disabled={locked}
                    onConfirm={() => remove([item.path])}
                  >
                    <Button
                      size="small"
                      danger
                      icon={<DeleteOutlined />}
                      disabled={locked}
                    />
                  </Popconfirm>
                </div>
              );
            },
          },
        ]}
      />
    </section>
  );
}
