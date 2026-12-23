import InstanceImage from "../components/InstanceImage";
import { openLogs } from "../components/LogWindow";
import { useState, useEffect, useRef } from "react";
import {
  ArrowLeftOutlined,
  DeleteOutlined,
  EditOutlined,
  DownOutlined,
  FileTextOutlined,
  FolderOutlined,
  ImportOutlined,
  RightOutlined,
  FolderOpenOutlined,
  SafetyCertificateOutlined,
  SaveOutlined,
} from "@ant-design/icons";
import {
  Alert,
  Button,
  Checkbox,
  Dropdown,
  Form,
  Input,
  Modal,
  Popconfirm,
  Radio,
  Select,
  Tabs,
  message,
} from "antd";
import ContentManager from "../components/ContentManager";
import ImportInstancesModal from "../components/ImportInstancesModal";
import SavesManager from "../components/SavesManager";
import ShareInstance from "../components/ShareInstance";
import ServerShortcut from "../components/ServerShortcut";
import type { MinecraftVersion } from "../window-api";
import LaunchSettingsFields from "../components/LaunchSettingsFields";
import ProcessStatus from "../components/ProcessStatus";
import { useProcessStates } from "../hooks/useProcessStates";
import { useDownloads } from "../hooks/useDownloads";
import {
  isProcessActive,
  resolveLaunchSettings,
  validateLaunchSettings,
  type GlobalSettings,
  type InstanceGroup,
  type SettingKey,
} from "../../../shared/launcher";

const UNGROUPED = "\u0000ungrouped";

type GroupDialog =
  | { mode: "create"; instanceId?: string }
  | { mode: "rename"; original: string };

type Instance = Awaited<ReturnType<typeof window.api.getInstances>>[number];
type GpuAdapter = Awaited<ReturnType<typeof window.api.getGpuAdapters>>[number];
export default function Instances(): React.JSX.Element {
  const { tasks } = useDownloads();
  const completedInstalls = tasks
    .filter((task) => task.status === "complete" && task.instanceId)
    .map((task) => task.id)
    .join(",");

  // 定義控制新增 Instance 介面（Modal）開關的狀態
  const [isModalOpen, setIsModalOpen] = useState(false);
  const [versions, setVersions] = useState<MinecraftVersion[]>([]);
  const [selectedVersion, setSelectedVersion] = useState<string | null>(null);
  const [versionType, setVersionType] = useState<"release" | "snapshot">(
    "release",
  );
  const [selectedLoader, setSelectedLoader] = useState<
    "vanilla" | "forge" | "fabric" | "neoforge"
  >("vanilla");
  const [isInstalling, setIsInstalling] = useState(false);
  const [instanceName, setInstanceName] = useState<string>("");
  const [instances, setInstances] = useState<Instance[]>([]);
  const [gpuAdapters, setGpuAdapters] = useState<GpuAdapter[]>([]);
  const [isLoadingInstances, setIsLoadingInstances] = useState(true);
  const [selectedInstance, setSelectedInstance] = useState<Instance | null>(
    null,
  );
  const [isSettingsOpen, setIsSettingsOpen] = useState(false);
  const [editingName, setEditingName] = useState("");
  const [editingMinMemory, setEditingMinMemory] = useState(1024);
  const [editingMaxMemory, setEditingMaxMemory] = useState(4096);
  const [editingJvmArgs, setEditingJvmArgs] = useState("");
  const [editingJavaPath, setEditingJavaPath] = useState("");
  const [editingGpuAdapter, setEditingGpuAdapter] = useState<
    string | undefined
  >(undefined);
  const [inheritedSettings, setInheritedSettings] = useState<SettingKey[]>([]);
  const [globalSettings, setGlobalSettings] = useState<GlobalSettings>();
  const [settingsLoadError, setSettingsLoadError] = useState("");
  const [editingOfflineMode, setEditingOfflineMode] = useState(false);
  const [editingOfflineUsername, setEditingOfflineUsername] = useState("");
  const [isSavingSettings, setIsSavingSettings] = useState(false);
  const [isDeletingInstance, setIsDeletingInstance] = useState(false);
  const [isDeleteConfirmOpen, setIsDeleteConfirmOpen] = useState(false);
  const [pendingLaunches, setPendingLaunches] = useState<string[]>([]);
  const [detailTab, setDetailTab] = useState("settings");
  const [verifying, setVerifying] = useState<string[]>([]);
  const [groups, setGroups] = useState<InstanceGroup[]>([]);
  const [isImportOpen, setIsImportOpen] = useState(false);
  const [groupDialog, setGroupDialog] = useState<GroupDialog | null>(null);
  const [groupName, setGroupName] = useState("");
  const [isSavingGroup, setIsSavingGroup] = useState(false);
  const [deletingGroup, setDeletingGroup] = useState<{
    name: string;
    count: number;
  } | null>(null);
  const {
    states: processStates,
    loading: processesLoading,
    error: processesError,
  } = useProcessStates();
  const fetchInstances = async (): Promise<void> => {
    try {
      const [list, groupList] = await Promise.all([
        window.api.getInstances(),
        window.api.getInstanceGroups(),
      ]);
      setInstances(list);
      setGroups(groupList);
    } catch (error) {
      console.error("Failed to load instances in renderer:", error);
      message.error("無法載入 Instance 清單");
    } finally {
      setIsLoadingInstances(false);
    }
  };
  useEffect(() => {
    void fetchInstances();
  }, [completedInstalls]);

  useEffect(() => {
    async function fetchVersions(): Promise<void> {
      try {
        // 透過 preload 暴露的 api 取得資料
        const result = await window.api.getMinecraftVersions();
        if (result.success) {
          const data = result.data;
          setVersions(data);
        }
      } catch (error) {
        console.error("Failed to load versions in renderer:", error);
      }
    }

    void fetchVersions();
    void Promise.resolve().then(fetchInstances);
    void window.api
      .getGpuAdapters()
      .then(setGpuAdapters)
      .catch((error: unknown) => {
        console.error("Failed to load GPU adapters in renderer:", error);
        message.error("無法載入 GPU 清單");
      });
  }, []);

  // 點擊「新增 Instance」按鈕時開啟
  const showModal = (): void => {
    setIsModalOpen(true);
  };

  // 點擊確定或取消時關閉
  const handleCancel = (): void => {
    setIsModalOpen(false);
  };

  const handleOk = async (): Promise<void> => {
    // 這裡可以處理送出新增 Instance 的邏輯
    if (!instanceName.trim() || !selectedVersion) {
      message.warning("請輸入 Instance 名稱並選擇 Minecraft 版本");
      return;
    }

    setIsInstalling(true);
    try {
      await window.api.createInstance({
        name: instanceName,
        version: selectedVersion,
        loader: selectedLoader,
      });
      await fetchInstances();
      message.success("已加入背景安裝，可至下載中心查看進度");
      setIsModalOpen(false);
    } catch (error) {
      message.error(
        error instanceof Error ? error.message : "安裝 Minecraft 失敗",
      );
    } finally {
      setIsInstalling(false);
    }
  };

  const openInstanceSettings = (instance: Instance): void => {
    setSelectedInstance(instance);
    setEditingName(instance.name);
    setEditingMinMemory(instance.minMemory);
    setEditingMaxMemory(instance.maxMemory);
    setEditingJvmArgs(instance.jvmArgs.join("\n"));
    setEditingJavaPath(instance.javaPathOverride ?? "");
    setEditingGpuAdapter(instance.gpuAdapter);
    setInheritedSettings(instance.inheritedSettings);
    setGlobalSettings(undefined);
    setSettingsLoadError("");
    void window.api
      .getGlobalSettings()
      .then(setGlobalSettings)
      .catch((error: unknown) => {
        setSettingsLoadError(
          error instanceof Error ? error.message : "無法載入全域設定",
        );
      });
    setEditingOfflineMode(instance.offlineMode);
    setEditingOfflineUsername(instance.offlineUsername ?? "");
    setDetailTab("settings");
    setIsSettingsOpen(true);
  };

  const handleLaunch = async (instanceId: string): Promise<void> => {
    setPendingLaunches((current) => [...current, instanceId]);
    try {
      await window.api.launchInstance(instanceId);
      message.success("Minecraft 已啟動");
    } catch (error) {
      message.error(
        error instanceof Error ? error.message : "啟動 Minecraft 失敗",
      );
    } finally {
      setPendingLaunches((current) =>
        current.filter((id) => id !== instanceId),
      );
    }
  };

  const handleVerify = async (instanceId: string): Promise<void> => {
    setVerifying((current) => [...current, instanceId]);
    const hide = message.loading(
      "正在驗證遊戲檔案，檔案較多時需要一點時間…",
      0,
    );
    try {
      const report = await window.api.verifyInstance(instanceId);
      message.success(
        report.repaired
          ? `已修復 ${report.repaired} 個缺少或損毀的檔案（共檢查 ${report.checked} 個）`
          : `${report.checked} 個遊戲檔案都完整`,
      );
    } catch (error) {
      message.error(error instanceof Error ? error.message : "驗證檔案失敗");
    } finally {
      hide();
      setVerifying((current) => current.filter((id) => id !== instanceId));
    }
  };

  const handleStop = async (instanceId: string): Promise<void> => {
    try {
      await window.api.stopInstance(instanceId);
      message.info("已送出強制停止要求");
    } catch (error) {
      message.error(error instanceof Error ? error.message : "停止遊戲失敗");
    }
  };

  const processControls = (
    instanceId: string,
    size?: "small",
  ): React.JSX.Element => {
    const state = processStates[instanceId];
    return isProcessActive(state) ? (
      <Popconfirm
        title="強制停止遊戲？"
        description="未儲存的遊戲進度將會遺失。"
        okText="強制停止"
        cancelText="取消"
        onConfirm={() => handleStop(instanceId)}
        disabled={state?.status === "stopping"}
      >
        <Button danger size={size} loading={state?.status === "stopping"}>
          {size ? "停止" : "強制停止"}
        </Button>
      </Popconfirm>
    ) : (
      <Button
        type="primary"
        size={size}
        loading={pendingLaunches.includes(instanceId)}
        disabled={processesLoading || !!processesError}
        onClick={() => void handleLaunch(instanceId)}
      >
        啟動遊戲
      </Button>
    );
  };

  const runGroupAction = async (
    action: () => Promise<InstanceGroup[]>,
  ): Promise<boolean> => {
    try {
      setGroups(await action());
      setInstances(await window.api.getInstances());
      return true;
    } catch (error) {
      message.error(error instanceof Error ? error.message : "分組操作失敗");
      return false;
    }
  };

  const moveToGroup = (instanceId: string, group?: string): Promise<boolean> =>
    runGroupAction(() => window.api.setInstanceGroup(instanceId, group));

  const openGroupDialog = (dialog: GroupDialog): void => {
    setGroupDialog(dialog);
    setGroupName(dialog.mode === "rename" ? dialog.original : "");
  };

  const submitGroupDialog = async (): Promise<void> => {
    if (!groupDialog) return;
    const name = groupName.trim();
    if (!name) {
      message.warning("請輸入分組名稱");
      return;
    }
    setIsSavingGroup(true);
    try {
      if (groupDialog.mode === "rename") {
        setGroups(
          await window.api.renameInstanceGroup(groupDialog.original, name),
        );
      } else {
        setGroups(await window.api.createInstanceGroup(name));
        if (groupDialog.instanceId)
          setGroups(
            await window.api.setInstanceGroup(groupDialog.instanceId, name),
          );
      }
      setInstances(await window.api.getInstances());
      if (
        groupDialog.mode === "create" &&
        groupDialog.instanceId &&
        selectedInstance?.id === groupDialog.instanceId
      )
        setSelectedInstance({ ...selectedInstance, group: name });
      setGroupDialog(null);
    } catch (error) {
      message.error(error instanceof Error ? error.message : "分組操作失敗");
    } finally {
      setIsSavingGroup(false);
    }
  };

  const confirmDeleteGroup = (name: string, count: number): void => {
    setDeletingGroup({ name, count });
  };

  const handleDeleteGroup = async (): Promise<void> => {
    if (!deletingGroup) return;
    setIsSavingGroup(true);
    await runGroupAction(() =>
      window.api.deleteInstanceGroup(deletingGroup.name),
    );
    setIsSavingGroup(false);
    setDeletingGroup(null);
  };

  // A single click waits briefly so a double click can launch instead.
  const CLICK_DELAY_MS = 350;
  const clickTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(clickTimer.current), []);

  const handleCardClick = (instance: Instance): void => {
    window.clearTimeout(clickTimer.current);
    clickTimer.current = window.setTimeout(() => {
      clickTimer.current = undefined;
      openInstanceSettings(instance);
    }, CLICK_DELAY_MS);
  };

  const handleCardDoubleClick = (instance: Instance): void => {
    window.clearTimeout(clickTimer.current);
    clickTimer.current = undefined;
    const state = processStates[instance.id];
    if (isProcessActive(state)) {
      message.info(`「${instance.name}」已經在執行中`);
      return;
    }
    if (pendingLaunches.includes(instance.id) || processesLoading || processesError)
      return;
    void handleLaunch(instance.id);
  };

  const cardMenu = (instance: Instance) => {
    const active = isProcessActive(processStates[instance.id]);
    return {
      items: [
        active
          ? { key: "stop", label: "強制停止", danger: true }
          : { key: "launch", label: "啟動遊戲" },
        { key: "open", label: "開啟設定" },
        { type: "divider" as const },
        {
          key: "move",
          label: "移動到分組",
          children: [
            ...groups.map((g) => ({
              key: `g:${g.name}`,
              label: g.name,
              disabled: instance.group === g.name,
            })),
            ...(groups.length > 0 ? [{ type: "divider" as const }] : []),
            { key: "none", label: "移出分組", disabled: !instance.group },
            { key: "new", label: "新增分組…" },
          ],
        },
      ],
      onClick: ({
        key,
        domEvent,
      }: {
        key: string;
        domEvent: React.SyntheticEvent;
      }) => {
        domEvent.stopPropagation();
        if (key === "launch") void handleLaunch(instance.id);
        else if (key === "stop") void handleStop(instance.id);
        else if (key === "open") openInstanceSettings(instance);
        else if (key === "new")
          openGroupDialog({ mode: "create", instanceId: instance.id });
        else if (key === "none") void moveToGroup(instance.id, undefined);
        else if (key.startsWith("g:")) void moveToGroup(instance.id, key.slice(2));
      },
    };
  };

  const renderCard = (instance: Instance): React.JSX.Element => (
    <Dropdown key={instance.id} menu={cardMenu(instance)} trigger={["contextMenu"]}>
      <article
        className="instance-card group relative flex cursor-pointer select-none flex-col overflow-hidden rounded-xl border border-slate-800 bg-slate-800/50 p-3 transition-all duration-300 hover:-translate-y-0.5 hover:border-slate-700 hover:shadow-lg hover:shadow-indigo-500/10"
        title={`${instance.name}\nMinecraft ${instance.minecraftVersion} · ${instance.loader}\n點一下開啟設定，點兩下啟動遊戲，右鍵更多選項`}
        onClick={() => handleCardClick(instance)}
        onDoubleClick={() => handleCardDoubleClick(instance)}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            if (event.ctrlKey) void handleLaunch(instance.id);
            else openInstanceSettings(instance);
          }
        }}
        role="button"
        tabIndex={0}
      >
        <div className="flex items-start justify-between gap-2">
          <div className="instance-card-icon flex h-10 w-10 items-center justify-center rounded-lg bg-indigo-600/20 text-indigo-400 transition-colors group-hover:bg-indigo-600 group-hover:text-white">
            <InstanceImage icon={instance.icon} name={instance.name} />
          </div>
          {pendingLaunches.includes(instance.id) &&
          !isProcessActive(processStates[instance.id]) ? (
            <ProcessStatus
              state={{
                instanceId: instance.id,
                status: "starting",
                startedAt: "",
              }}
            />
          ) : (
            processStates[instance.id] && (
              <ProcessStatus state={processStates[instance.id]} />
            )
          )}
        </div>
        <h2 className="mt-2 truncate text-sm font-semibold text-white">
          {instance.name}
        </h2>
      </article>
    </Dropdown>
  );

  const handleSaveSettings = async (): Promise<void> => {
    if (!selectedInstance || !editingName.trim()) {
      message.warning("請輸入 Instance 名稱");
      return;
    }
    setIsSavingSettings(true);
    try {
      const payload = {
        id: selectedInstance.id,
        name: editingName,
        minMemory: editingMinMemory,
        maxMemory: editingMaxMemory,
        jvmArgs: editingJvmArgs
          .split(/\r?\n/)
          .map((arg) => arg.trim())
          .filter(Boolean),
        javaPathOverride: editingJavaPath.trim() || undefined,
        gpuAdapter: editingGpuAdapter,
        offlineMode: editingOfflineMode,
        offlineUsername: editingOfflineUsername.trim() || undefined,
        inheritedSettings,
      };
      validateLaunchSettings(payload);
      if (globalSettings)
        validateLaunchSettings(resolveLaunchSettings(payload, globalSettings));
      await window.api.updateInstance(payload);
      await fetchInstances();
      setIsSettingsOpen(false);
      message.success("Instance 設定已儲存");
    } catch (error) {
      message.error(
        error instanceof Error ? error.message : "儲存 Instance 設定失敗",
      );
    } finally {
      setIsSavingSettings(false);
    }
  };

  const handleDeleteInstance = async (deleteFiles: boolean): Promise<void> => {
    if (!selectedInstance) return;

    setIsDeletingInstance(true);
    try {
      await window.api.deleteInstance(selectedInstance.id, deleteFiles);
      await fetchInstances();
      setIsSettingsOpen(false);
      setIsDeleteConfirmOpen(false);
      setSelectedInstance(null);
      message.success("Instance 已刪除");
    } catch (error) {
      message.error(
        error instanceof Error ? error.message : "刪除 Instance 失敗",
      );
    } finally {
      setIsDeletingInstance(false);
    }
  };

  const confirmDeleteInstance = (): void => {
    setIsDeleteConfirmOpen(true);
  };

  const filteredVersions = versions.filter((v) => v.type === versionType);

  return (
    <main className="instances-page launcher-page text-slate-100 p-6">
      {processesError && <Alert showIcon type="error" title={processesError} />}
      <div hidden={isSettingsOpen}>
        {/* <!-- 頁面標題 --> */}
        <header className="relative mb-6 flex items-start justify-between">
          <div data-adaptive-tone>
            <h1 className="text-2xl font-bold tracking-tight">我的遊戲實例</h1>
            <p className="text-slate-400 text-sm">
              管理你的 Minecraft 世界，選擇實例即可調整設定。
            </p>
          </div>
          <div className="instance-actions relative flex items-start gap-2">
            <button
              type="button"
              onClick={() => openLogs()}
              className="flex items-center gap-2 rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white shadow-lg shadow-indigo-500/20 transition-all hover:bg-indigo-500 active:scale-95"
            >
              <FileTextOutlined className="h-4 w-4" />
              開啟日誌
            </button>
            <Button
              icon={<FolderOutlined />}
              onClick={() => openGroupDialog({ mode: "create" })}
            >
              新增分組
            </Button>
            <Button
              icon={<ImportOutlined />}
              onClick={() => setIsImportOpen(true)}
            >
              從其他啟動器匯入
            </Button>
            <button
              onClick={showModal}
              className="rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white shadow-lg shadow-indigo-500/20 transition-all hover:bg-indigo-500 active:scale-95 flex items-center gap-2"
            >
              <svg
                className="h-4 w-4"
                fill="none"
                viewBox="0 0 24 24"
                aria-hidden="true"
              >
                <path
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  strokeWidth="2"
                  d="M12 4v16m8-8H4"
                />
              </svg>
              新增 Instance
            </button>
          </div>
        </header>

        {/* <!-- Card Grid 容器 --> */}
        {isLoadingInstances ? (
          <p className="py-12 text-center text-sm text-slate-400">
            載入 Instance 中...
          </p>
        ) : instances.length === 0 ? (
          <div className="rounded-xl border border-dashed border-slate-700 px-6 py-12 text-center">
            <p className="text-sm text-slate-400">目前沒有 Instance</p>
            <p className="mt-1 text-xs text-slate-500">
              點擊右上角「新增 Instance」開始建立，或從 CurseForge、Prism Launcher 匯入。
            </p>
          </div>
        ) : groups.length === 0 ? (
          <div className="instance-grid">
            {instances.map(renderCard)}
          </div>
        ) : (
          <div className="instance-groups">
            {[...groups.map((g) => g.name), UNGROUPED].map((name) => {
              const members = instances.filter((instance) =>
                name === UNGROUPED
                  ? !instance.group ||
                    !groups.some((g) => g.name === instance.group)
                  : instance.group === name,
              );
              if (name === UNGROUPED && members.length === 0) return null;
              const group = groups.find((g) => g.name === name);
              const collapsed = !!group?.collapsed;
              return (
                <section
                  key={name}
                  className="instance-group"
                >
                  <header className="instance-group-header">
                    <button
                      type="button"
                      className="instance-group-toggle"
                      aria-expanded={!collapsed}
                      disabled={!group}
                      onClick={() =>
                        group &&
                        void runGroupAction(() =>
                          window.api.setInstanceGroupCollapsed(
                            name,
                            !collapsed,
                          ),
                        )
                      }
                    >
                      {group &&
                        (collapsed ? <RightOutlined /> : <DownOutlined />)}
                      <span className="instance-group-name">
                        {group ? name : "未分組"}
                      </span>
                      <span className="instance-group-count">
                        {members.length}
                      </span>
                    </button>
                    {group && (
                      <div className="instance-group-tools">
                        <Button
                          type="text"
                          size="small"
                          icon={<EditOutlined />}
                          onClick={() =>
                            openGroupDialog({ mode: "rename", original: name })
                          }
                        >
                          重新命名
                        </Button>
                        <Button
                          type="text"
                          size="small"
                          danger
                          icon={<DeleteOutlined />}
                          onClick={() =>
                            confirmDeleteGroup(name, members.length)
                          }
                        >
                          刪除分組
                        </Button>
                      </div>
                    )}
                  </header>
                  {!collapsed &&
                    (members.length === 0 ? (
                      <p className="instance-group-empty">
                        這個分組還沒有實例，可以在實例的設定頁選擇分組。
                      </p>
                    ) : (
                      <div className="instance-grid">
                        {members.map(renderCard)}
                      </div>
                    ))}
                </section>
              );
            })}
          </div>
        )}
      </div>
      {/* 3. 新增 Instance 的彈跳視窗介面 (Modal) */}
      <Modal
        title={<span className="text-white">新增 Instance</span>}
        open={isModalOpen}
        onOk={handleOk}
        onCancel={handleCancel}
        confirmLoading={isInstalling}
        okText="確認新增"
        cancelText="取消"
        className="dark-modal"
      >
        <div className="py-4">
          <Form layout="vertical">
            <Form.Item
              label={<span className="text-slate-300">Instance 名稱</span>}
            >
              <Input
                placeholder="請輸入 Instance 名稱"
                value={instanceName}
                onChange={(e) => setInstanceName(e.target.value)}
                className="bg-slate-800 text-white border-slate-700"
              />
            </Form.Item>
            <Form.Item
              label={<span className="text-slate-300">Minecraft 版本</span>}
            >
              <Radio.Group
                value={versionType}
                onChange={(event) => {
                  const nextVersionType = event.target.value as
                    "release" | "snapshot";
                  if (
                    nextVersionType === "snapshot" &&
                    selectedLoader !== "vanilla"
                  ) {
                    message.warning(
                      "Forge、Fabric 與 NeoForge 僅支援 Release 版本",
                    );
                    return;
                  }
                  setVersionType(nextVersionType);
                  setSelectedVersion(null);
                }}
                optionType="button"
                buttonStyle="solid"
                options={[
                  { label: "Release", value: "release" },
                  { label: "Snapshot", value: "snapshot" },
                ]}
                className="mb-3"
              />
              <Select
                value={selectedVersion || undefined}
                options={filteredVersions.map((v) => ({
                  value: String(v.id),
                  label: String(v.id ?? ""),
                }))}
                placeholder="選擇 Minecraft 版本"
                onChange={(value) => setSelectedVersion(value as string)}
                style={{ width: "100%" }}
              />
            </Form.Item>
            <Form.Item
              label={<span className="text-slate-300">Mod Loader</span>}
            >
              <Radio.Group
                value={selectedLoader}
                onChange={(event) => {
                  const loader = event.target.value as
                    "vanilla" | "forge" | "fabric" | "neoforge";
                  setSelectedLoader(loader);
                  if (loader !== "vanilla" && versionType !== "release") {
                    setVersionType("release");
                    setSelectedVersion(null);
                  }
                }}
                options={[
                  { label: "Vanilla", value: "vanilla" },
                  { label: "Forge", value: "forge" },
                  { label: "Fabric", value: "fabric" },
                  { label: "NeoForge", value: "neoforge" },
                ]}
              />
              {selectedLoader !== "vanilla" && (
                <p className="mt-2 text-xs text-slate-400">
                  Forge、Fabric 與 NeoForge 僅支援 Release 版本。
                </p>
              )}
            </Form.Item>
            <p className="page-description">
              實例會在背景安裝，進度與取消操作可至下載中心查看。
            </p>
            <button
              type="button"
              onClick={() => openLogs()}
              className="mt-4 flex items-center gap-2 rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white shadow-lg shadow-indigo-500/20 transition-all hover:bg-indigo-500 active:scale-95"
            >
              <FileTextOutlined className="h-4 w-4" />
              開啟日誌
            </button>
          </Form>
        </div>
      </Modal>

      {isSettingsOpen && selectedInstance && (
        <section className="instance-detail-page" aria-label="Instance detail">
          <header className="detail-heading">
            <div data-adaptive-tone>
              <Button
                type="text"
                icon={<ArrowLeftOutlined />}
                onClick={() => setIsSettingsOpen(false)}
              >
                返回實例清單
              </Button>
              <h1>{selectedInstance.name}</h1>
              <p>
                Minecraft {selectedInstance.minecraftVersion} ·{" "}
                {selectedInstance.loader} · Java{" "}
                {selectedInstance.javaMajorVersion}
              </p>
            </div>
            <div className="detail-actions">
              <Button
                icon={<FolderOpenOutlined />}
                onClick={() => {
                  void window.api
                    .openInstanceDirectory(selectedInstance.id)
                    .catch((reason) =>
                      message.error(
                        reason instanceof Error
                          ? reason.message
                          : "無法開啟實例資料夾",
                      ),
                    );
                }}
              >
                開啟實例資料夾
              </Button>
              <ShareInstance instance={selectedInstance} />
              <Button
                icon={<FileTextOutlined />}
                onClick={() => {
                  openLogs(selectedInstance.id);
                }}
              >
                遊戲日誌
              </Button>
              <Button
                icon={<SafetyCertificateOutlined />}
                loading={verifying.includes(selectedInstance.id)}
                disabled={isProcessActive(processStates[selectedInstance.id])}
                title="檢查遊戲檔案的完整性，並重新下載缺少或損毀的檔案"
                onClick={() => void handleVerify(selectedInstance.id)}
              >
                驗證並修復檔案
              </Button>
              {processControls(selectedInstance.id)}
              {detailTab === "settings" && (
                <Button
                  type="primary"
                  icon={<SaveOutlined />}
                  loading={isSavingSettings}
                  disabled={!globalSettings}
                  onClick={() => void handleSaveSettings()}
                >
                  儲存設定
                </Button>
              )}
            </div>
          </header>
          <div className="process-summary" aria-live="polite">
            <ProcessStatus state={processStates[selectedInstance.id]} />
            {processStates[selectedInstance.id]?.pid && (
              <span>PID {processStates[selectedInstance.id].pid}</span>
            )}
            <span>執行中代表遊戲程序已建立；設定變更於下次啟動生效。</span>
          </div>
          {processStates[selectedInstance.id]?.error && (
            <Alert
              showIcon
              type="error"
              title={processStates[selectedInstance.id].error}
            />
          )}
          <Tabs
            activeKey={detailTab}
            onChange={setDetailTab}
            items={[
              {
                key: "settings",
                label: "設定",
                children: (
                  <>
                    {settingsLoadError && (
                      <Alert showIcon type="error" title={settingsLoadError} />
                    )}
                    {!globalSettings && !settingsLoadError && (
                      <p className="page-description">載入全域設定中…</p>
                    )}
                    <div className="space-y-4 py-4">
                      <Form
                        layout="vertical"
                        disabled={isSavingSettings || !globalSettings}
                      >
                        <Form.Item
                          label={
                            <span className="text-slate-300">
                              Instance 名稱
                            </span>
                          }
                        >
                          <Input
                            value={editingName}
                            onChange={(event) =>
                              setEditingName(event.target.value)
                            }
                          />
                        </Form.Item>
                        <Form.Item
                          label={<span className="text-slate-300">分組</span>}
                          extra="變更會立即生效，不需要按「儲存設定」。"
                        >
                          <div className="flex gap-2">
                            <Select
                              style={{ flex: 1, minWidth: 0 }}
                              value={selectedInstance.group ?? ""}
                              options={[
                                { value: "", label: "未分組" },
                                ...groups.map((g) => ({
                                  value: g.name,
                                  label: g.name,
                                })),
                              ]}
                              onChange={(value: string) => {
                                const group = value || undefined;
                                void moveToGroup(selectedInstance.id, group).then(
                                  (ok) =>
                                    ok &&
                                    setSelectedInstance((current) =>
                                      current ? { ...current, group } : current,
                                    ),
                                );
                              }}
                            />
                            <Button
                              icon={<FolderOutlined />}
                              onClick={() =>
                                openGroupDialog({
                                  mode: "create",
                                  instanceId: selectedInstance.id,
                                })
                              }
                            >
                              新增分組
                            </Button>
                          </div>
                        </Form.Item>
                        <LaunchSettingsFields
                          disabled={isSavingSettings || !globalSettings}
                          value={{
                            minMemory: editingMinMemory,
                            maxMemory: editingMaxMemory,
                            jvmArgs: editingJvmArgs.split(/\r?\n/),
                            javaPathOverride: editingJavaPath,
                            gpuAdapter: editingGpuAdapter,
                          }}
                          onChange={(value) => {
                            setEditingMinMemory(value.minMemory);
                            setEditingMaxMemory(value.maxMemory);
                            setEditingJvmArgs(value.jvmArgs.join("\n"));
                            setEditingJavaPath(value.javaPathOverride ?? "");
                            setEditingGpuAdapter(value.gpuAdapter);
                          }}
                          adapters={gpuAdapters}
                          javaMajorVersion={selectedInstance.javaMajorVersion}
                          global={globalSettings}
                          inherited={inheritedSettings}
                          onInheritedChange={setInheritedSettings}
                        />
                        <Checkbox
                          checked={editingOfflineMode}
                          onChange={(event) =>
                            setEditingOfflineMode(event.target.checked)
                          }
                        >
                          離線模式（不需要登入 Microsoft 帳號）
                        </Checkbox>
                        {editingOfflineMode && (
                          <Form.Item
                            label={
                              <span className="text-slate-300">
                                離線玩家名稱
                              </span>
                            }
                            extra="3-16 個英數字或底線；留空會使用 Instance 名稱。"
                          >
                            <Input
                              value={editingOfflineUsername}
                              maxLength={16}
                              onChange={(event) =>
                                setEditingOfflineUsername(event.target.value)
                              }
                              placeholder="例如：Steve_123"
                            />
                          </Form.Item>
                        )}
                      </Form>
                      <Button
                        danger
                        disabled={isProcessActive(
                          processStates[selectedInstance.id],
                        )}
                        loading={isDeletingInstance}
                        onClick={confirmDeleteInstance}
                      >
                        刪除 Instance
                      </Button>
                    </div>
                  </>
                ),
              },
              {
                key: "server",
                label: "伺服器",
                children: (
                  <ServerShortcut
                    instance={selectedInstance}
                    onChange={(updated) => {
                      const server = updated.server;
                      setSelectedInstance((current) =>
                        current ? { ...current, server } : current,
                      );
                      setInstances((current) =>
                        current.map((item) =>
                          item.id === updated.id ? { ...item, server } : item,
                        ),
                      );
                    }}
                  />
                ),
              },
              {
                key: "saves",
                label: "存檔",
                children: (
                  <SavesManager
                    key={selectedInstance.id}
                    instance={selectedInstance}
                    instances={instances}
                    locked={isProcessActive(processStates[selectedInstance.id])}
                  />
                ),
              },
              {
                key: "content",
                label: "內容管理",
                children: (
                  <ContentManager
                    instanceId={selectedInstance.id}
                    locked={isProcessActive(processStates[selectedInstance.id])}
                  />
                ),
              },
            ]}
          />
        </section>
      )}

      <ImportInstancesModal
        open={isImportOpen}
        onClose={() => setIsImportOpen(false)}
        onImported={() => void fetchInstances()}
      />

      <Modal
        title={
          <span className="text-white">
            {groupDialog?.mode === "rename" ? "重新命名分組" : "新增分組"}
          </span>
        }
        open={!!groupDialog}
        onOk={() => void submitGroupDialog()}
        onCancel={() => setGroupDialog(null)}
        confirmLoading={isSavingGroup}
        okText={groupDialog?.mode === "rename" ? "重新命名" : "建立"}
        cancelText="取消"
        className="dark-modal"
        destroyOnHidden
      >
        <Input
          autoFocus
          maxLength={60}
          value={groupName}
          placeholder="分組名稱，例如：模組包、生存、測試"
          onChange={(event) => setGroupName(event.target.value)}
          onPressEnter={() => void submitGroupDialog()}
        />
      </Modal>

      <Modal
        title={
          <span className="text-white">
            刪除分組「{deletingGroup?.name ?? ""}」？
          </span>
        }
        open={!!deletingGroup}
        onOk={() => void handleDeleteGroup()}
        onCancel={() => setDeletingGroup(null)}
        confirmLoading={isSavingGroup}
        okText="刪除分組"
        okButtonProps={{ danger: true }}
        cancelText="取消"
        className="dark-modal"
      >
        <p className="text-slate-300">
          {deletingGroup && deletingGroup.count > 0
            ? `裡面的 ${deletingGroup.count} 個實例會移到「未分組」，實例和遊戲檔案都不會被刪除。`
            : "這個分組是空的。"}
        </p>
      </Modal>

      <Modal
        title={<span className="text-white">刪除 Instance</span>}
        open={isDeleteConfirmOpen}
        onCancel={() => setIsDeleteConfirmOpen(false)}
        footer={[
          <Button key="cancel" onClick={() => setIsDeleteConfirmOpen(false)}>
            取消
          </Button>,
          <Button
            key="keep"
            danger
            loading={isDeletingInstance}
            onClick={() => void handleDeleteInstance(false)}
          >
            刪除並保留資料夾
          </Button>,
          <Button
            key="delete"
            danger
            type="primary"
            loading={isDeletingInstance}
            onClick={() => void handleDeleteInstance(true)}
          >
            刪除並刪除資料夾
          </Button>,
        ]}
        className="dark-modal"
      >
        <p className="text-slate-300">
          確定要刪除「{selectedInstance?.name ?? ""}」嗎？請選擇是否保留
          Instance 資料夾。
        </p>
      </Modal>
    </main>
  );
}
