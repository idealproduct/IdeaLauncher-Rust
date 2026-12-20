import { useEffect, useState } from "react";
import { Button, Checkbox, Form, Input, Popconfirm, message } from "antd";
import type { InstanceSummary } from "../../../shared/launcher";
import { useServerStatus } from "../hooks/useServerStatus";
import ServerStatusCard from "./ServerStatusCard";

/**
 * Instance detail tab: bind the instance to a server (joined on every launch)
 * and see its status. Saving also adds a home page shortcut.
 */
export default function ServerShortcut({
  instance,
  onChange,
}: {
  instance: InstanceSummary;
  onChange: (instance: InstanceSummary) => void;
}): React.JSX.Element {
  const bound = instance.server;
  const [address, setAddress] = useState(bound?.address ?? "");
  const [autoJoin, setAutoJoin] = useState(bound?.autoJoin ?? true);
  const [saving, setSaving] = useState(false);
  const { ping, refresh } = useServerStatus(bound?.address);

  useEffect(() => {
    setAddress(instance.server?.address ?? "");
    setAutoJoin(instance.server?.autoJoin ?? true);
  }, [instance.id, instance.server?.address, instance.server?.autoJoin]);

  const dirty =
    address.trim() !== (bound?.address ?? "") ||
    (!!bound && autoJoin !== bound.autoJoin);

  const save = async (server?: { address: string; autoJoin: boolean }) => {
    setSaving(true);
    try {
      const updated = await window.api.setInstanceServer(instance.id, server);
      onChange(updated);
      message.success(
        server ? "已儲存伺服器，首頁也會出現這個捷徑" : "已移除伺服器綁定",
      );
    } catch (error) {
      message.error(error instanceof Error ? error.message : "儲存伺服器失敗");
    } finally {
      setSaving(false);
    }
  };

  const minor = Number(instance.minecraftVersion.split(".")[1] ?? 0);
  const quickPlay =
    instance.minecraftVersion.startsWith("1.") ? minor >= 20 : true;

  return (
    <div className="space-y-4 py-4">
      {bound && (
        <ServerStatusCard
          address={bound.address}
          ping={ping}
          onRefresh={refresh}
        />
      )}
      <Form layout="vertical" disabled={saving}>
        <Form.Item
          label={<span className="text-slate-300">伺服器位址</span>}
          extra="例如 play.example.com 或 127.0.0.1:25566；沒有填連接埠時會使用 SRV 紀錄或預設的 25565。"
        >
          <Input
            value={address}
            placeholder="play.example.com"
            maxLength={260}
            onChange={(event) => setAddress(event.target.value)}
            onPressEnter={() =>
              address.trim() && void save({ address, autoJoin })
            }
          />
        </Form.Item>
        <Checkbox
          checked={autoJoin}
          onChange={(event) => setAutoJoin(event.target.checked)}
        >
          啟動遊戲後直接加入這個伺服器
        </Checkbox>
        <p className="page-description mt-2">
          {quickPlay
            ? "這個版本支援快速遊玩（Quick Play），遊戲載入完成後會自動連線。"
            : "這個版本會用 --server 參數在啟動後連線；部分模組可能會讓自動連線失效。"}
        </p>
        <div className="mt-4 flex gap-2">
          <Button
            type="primary"
            loading={saving}
            disabled={!address.trim() || (!!bound && !dirty)}
            onClick={() => void save({ address, autoJoin })}
          >
            {bound ? "儲存變更" : "綁定伺服器"}
          </Button>
          {bound && (
            <Popconfirm
              title="移除伺服器綁定？"
              description="只會移除綁定，不影響遊戲內的伺服器清單與首頁捷徑。"
              okText="移除"
              cancelText="取消"
              onConfirm={() => save(undefined)}
            >
              <Button danger>移除綁定</Button>
            </Popconfirm>
          )}
        </div>
      </Form>
    </div>
  );
}
