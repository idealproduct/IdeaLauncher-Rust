import { useEffect, useState } from "react";
import {
  Button,
  Form,
  Input,
  Modal,
  Popconfirm,
  Select,
  Tooltip,
  message,
} from "antd";
import { DeleteOutlined, PlusOutlined } from "@ant-design/icons";
import { Link } from "react-router-dom";
import {
  isProcessActive,
  type InstanceProcessState,
  type InstanceSummary,
  type ServerShortcut,
} from "../../../shared/launcher";
import { useProcessStates } from "../hooks/useProcessStates";
import { useServerStatus } from "../hooks/useServerStatus";
import ServerStatusCard from "./ServerStatusCard";

function errorText(error: unknown, fallback: string): string {
  return error instanceof Error ? error.message : fallback;
}

/**
 * Quick client-side check of `host`, `host:port` or `[ipv6]:port`; the
 * launcher validates again when saving.
 */
export function addressProblem(input: string): string | undefined {
  const value = input.trim();
  if (!value) return "請輸入伺服器位址";
  if (/\s/.test(value) || value.length > 260) return "伺服器位址格式不正確";
  let host = value;
  let port: string | undefined;
  const bracketed = /^\[([^\]]+)\](?::(.*))?$/.exec(value);
  if (bracketed) {
    host = bracketed[1];
    port = bracketed[2];
  } else if ((value.match(/:/g) ?? []).length === 1) {
    [host, port] = value.split(":");
  }
  if (!host) return "伺服器位址格式不正確";
  if (port !== undefined) {
    const number = Number(port);
    if (!/^\d+$/.test(port) || number < 1 || number > 65535)
      return "連接埠必須是 1 到 65535 之間的數字";
  }
  return undefined;
}

function ShortcutRow({
  shortcut,
  instance,
  state,
  disabled,
  onRemove,
}: {
  shortcut: ServerShortcut;
  instance: InstanceSummary;
  state?: InstanceProcessState;
  disabled: boolean;
  onRemove: () => Promise<void>;
}): React.JSX.Element {
  const { ping, refresh } = useServerStatus(shortcut.address);
  const [launching, setLaunching] = useState(false);
  const active = isProcessActive(state);
  const launch = async (): Promise<void> => {
    setLaunching(true);
    try {
      await window.api.launchServerShortcut(shortcut.id);
      message.success(`Minecraft 已啟動，將自動加入 ${shortcut.address}`);
    } catch (error) {
      message.error(errorText(error, "啟動 Minecraft 失敗"));
    } finally {
      setLaunching(false);
    }
  };
  return (
    <div className="home-server">
      <div className="home-server-instance">
        {shortcut.name && (
          <span className="home-server-name">{shortcut.name}</span>
        )}
        <span>{instance.name}</span>
        <span>
          {instance.loader === "vanilla" ? "" : `${instance.loader} `}
          {instance.minecraftVersion}
        </span>
      </div>
      <ServerStatusCard
        compact
        address={shortcut.address}
        ping={ping}
        onRefresh={refresh}
        actions={
          <>
            <Popconfirm
              title="移除這個捷徑？"
              description="只會移除首頁捷徑，不會刪除遊戲實例或檔案。"
              okText="移除"
              cancelText="取消"
              okButtonProps={{ danger: true }}
              onConfirm={onRemove}
            >
              <Tooltip title="移除捷徑">
                <Button
                  size="small"
                  type="text"
                  icon={<DeleteOutlined />}
                  aria-label="移除這個捷徑"
                />
              </Tooltip>
            </Popconfirm>
            <Button
              type="primary"
              size="small"
              loading={launching || state?.status === "starting"}
              disabled={disabled || active}
              onClick={() => void launch()}
            >
              {active ? "遊戲執行中" : "加入伺服器"}
            </Button>
          </>
        }
      />
    </div>
  );
}

interface ShortcutForm {
  instanceId: string;
  name?: string;
  address: string;
}

function AddShortcutModal({
  open,
  instances,
  onClose,
  onSaved,
}: {
  open: boolean;
  instances: InstanceSummary[];
  onClose: () => void;
  onSaved: (shortcuts: ServerShortcut[]) => void;
}): React.JSX.Element {
  const [form] = Form.useForm<ShortcutForm>();
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (open) form.resetFields();
  }, [open, form]);

  const save = async (): Promise<void> => {
    const values = await form.validateFields();
    setSaving(true);
    try {
      const shortcuts = await window.api.addServerShortcut({
        instanceId: values.instanceId,
        name: values.name?.trim() || undefined,
        address: values.address.trim(),
      });
      onSaved(shortcuts);
      message.success("已新增伺服器捷徑");
      onClose();
    } catch (error) {
      message.error(errorText(error, "新增捷徑失敗"));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title="新增伺服器捷徑"
      open={open}
      okText="新增"
      cancelText="取消"
      confirmLoading={saving}
      okButtonProps={{ disabled: !instances.length }}
      onOk={() => void save().catch(() => undefined)}
      onCancel={onClose}
      destroyOnHidden
    >
      {instances.length ? (
        <Form form={form} layout="vertical" disabled={saving} preserve={false}>
          <Form.Item
            name="instanceId"
            label="遊戲實例"
            rules={[{ required: true, message: "請選擇遊戲實例" }]}
          >
            <Select
              placeholder="選擇要啟動的實例"
              showSearch
              optionFilterProp="label"
              options={instances.map((instance) => ({
                value: instance.id,
                label: instance.name,
              }))}
            />
          </Form.Item>
          <Form.Item
            name="name"
            label="捷徑名稱（選填）"
            rules={[{ max: 60, message: "名稱最多 60 個字" }]}
          >
            <Input placeholder="例如：朋友的生存服" maxLength={60} />
          </Form.Item>
          <Form.Item
            name="address"
            label="伺服器位址"
            extra="例如 play.example.com 或 127.0.0.1:25566；沒有填連接埠時會使用 SRV 紀錄或預設的 25565。"
            rules={[
              {
                validator: (_, value?: string) => {
                  const problem = addressProblem(value ?? "");
                  return problem
                    ? Promise.reject(new Error(problem))
                    : Promise.resolve();
                },
              },
            ]}
          >
            <Input
              placeholder="play.example.com"
              maxLength={260}
              onPressEnter={() => void save().catch(() => undefined)}
            />
          </Form.Item>
        </Form>
      ) : (
        <p className="page-description">
          還沒有遊戲實例。先到 <Link to="/instances">遊戲實例</Link>{" "}
          建立一個，再回來新增捷徑。
        </p>
      )}
    </Modal>
  );
}

/** Home page list of server shortcuts the player adds and removes. */
export default function HomeServers(): React.JSX.Element | null {
  const [instances, setInstances] = useState<InstanceSummary[]>();
  const [shortcuts, setShortcuts] = useState<ServerShortcut[]>();
  const [adding, setAdding] = useState(false);
  const { states, loading, error } = useProcessStates();

  useEffect(() => {
    void window.api
      .getInstances()
      .then(setInstances)
      .catch(() => setInstances([]));
    void window.api
      .getServerShortcuts()
      .then(setShortcuts)
      .catch((reason: unknown) => {
        setShortcuts([]);
        message.error(errorText(reason, "讀取伺服器捷徑失敗"));
      });
  }, []);

  if (!instances || !shortcuts) return null;
  const byId = new Map(instances.map((instance) => [instance.id, instance]));
  const visible = shortcuts.filter((shortcut) => byId.has(shortcut.instanceId));

  const remove = async (id: string): Promise<void> => {
    try {
      setShortcuts(await window.api.removeServerShortcut(id));
      message.success("已移除捷徑");
    } catch (reason) {
      message.error(errorText(reason, "移除捷徑失敗"));
    }
  };

  const addButton = (
    <Button
      size="small"
      icon={<PlusOutlined />}
      onClick={() => setAdding(true)}
    >
      新增捷徑
    </Button>
  );

  return (
    <>
      <div className="home-section-heading" data-adaptive-tone>
        <h2>伺服器捷徑</h2>
        <div className="home-section-actions">
          <span>一鍵啟動並加入常玩的伺服器</span>
          {visible.length > 0 && addButton}
        </div>
      </div>
      {visible.length ? (
        <div className="home-servers">
          {visible.map((shortcut) => (
            <ShortcutRow
              key={shortcut.id}
              shortcut={shortcut}
              instance={byId.get(shortcut.instanceId)!}
              state={states[shortcut.instanceId]}
              disabled={loading || !!error}
              onRemove={() => remove(shortcut.id)}
            />
          ))}
        </div>
      ) : (
        <div className="home-servers-empty">
          <span>還沒有伺服器捷徑。新增後就能從這裡一鍵啟動實例並加入伺服器。</span>
          {addButton}
        </div>
      )}
      <AddShortcutModal
        open={adding}
        instances={instances}
        onClose={() => setAdding(false)}
        onSaved={setShortcuts}
      />
    </>
  );
}
