import { useEffect, useState } from "react";
import { Button, message } from "antd";
import { Link } from "react-router-dom";
import {
  isProcessActive,
  type InstanceProcessState,
  type InstanceSummary,
} from "../../../shared/launcher";
import { useProcessStates } from "../hooks/useProcessStates";
import { useServerStatus } from "../hooks/useServerStatus";
import ServerStatusCard from "./ServerStatusCard";

function ServerRow({
  instance,
  state,
  disabled,
}: {
  instance: InstanceSummary;
  state?: InstanceProcessState;
  disabled: boolean;
}): React.JSX.Element {
  const address = instance.server!.address;
  const { ping, refresh } = useServerStatus(address);
  const [launching, setLaunching] = useState(false);
  const active = isProcessActive(state);
  const launch = async (): Promise<void> => {
    setLaunching(true);
    try {
      await window.api.launchInstance(instance.id);
      message.success(
        instance.server?.autoJoin
          ? `Minecraft 已啟動，將自動加入 ${address}`
          : "Minecraft 已啟動",
      );
    } catch (error) {
      message.error(
        error instanceof Error ? error.message : "啟動 Minecraft 失敗",
      );
    } finally {
      setLaunching(false);
    }
  };
  return (
    <div className="home-server">
      <div className="home-server-instance">
        <span>{instance.name}</span>
        <span>
          {instance.loader === "vanilla" ? "" : `${instance.loader} `}
          {instance.minecraftVersion}
        </span>
      </div>
      <ServerStatusCard
        compact
        address={address}
        ping={ping}
        onRefresh={refresh}
        actions={
          <Button
            type="primary"
            size="small"
            loading={launching || state?.status === "starting"}
            disabled={disabled || active}
            onClick={() => void launch()}
          >
            {active
              ? "遊戲執行中"
              : instance.server?.autoJoin
                ? "加入伺服器"
                : "啟動遊戲"}
          </Button>
        }
      />
    </div>
  );
}

/** Home page list of instances bound to a server. */
export default function HomeServers(): React.JSX.Element | null {
  const [instances, setInstances] = useState<InstanceSummary[]>();
  const { states, loading, error } = useProcessStates();
  useEffect(() => {
    void window.api
      .getInstances()
      .then(setInstances)
      .catch(() => setInstances([]));
  }, []);
  if (!instances) return null;
  const bound = instances.filter((instance) => instance.server);
  return (
    <>
      <div className="home-section-heading">
        <h2>伺服器捷徑</h2>
        <span>一鍵啟動並加入常玩的伺服器</span>
      </div>
      {bound.length ? (
        <div className="home-servers">
          {bound.map((instance) => (
            <ServerRow
              key={instance.id}
              instance={instance}
              state={states[instance.id]}
              disabled={loading || !!error}
            />
          ))}
        </div>
      ) : (
        <p className="home-servers-empty">
          還沒有綁定伺服器。到 <Link to="/instances">遊戲實例</Link>{" "}
          開啟實例詳細頁，在「伺服器」分頁設定位址後就會出現在這裡。
        </p>
      )}
    </>
  );
}
