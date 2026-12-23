import { useCallback, useEffect, useState } from "react";
import {
  Alert,
  Button,
  Empty,
  Form,
  Input,
  Modal,
  Popconfirm,
  Radio,
  Select,
  Spin,
  Tag,
  message,
} from "antd";
import {
  DeleteOutlined,
  EditOutlined,
  ReloadOutlined,
  SaveOutlined,
  UploadOutlined,
} from "@ant-design/icons";
import SkinViewer, { CapeImage, SkinFront } from "../components/SkinViewer";
import type { CapeChoice, Look, SkinProfile } from "../../../shared/skins";

const errorText = (error: unknown): string =>
  error instanceof Error ? error.message : "操作失敗，請稍後再試";

function capeText(cape: CapeChoice): string {
  if (cape.mode === "show") return `披風：${cape.name}`;
  return cape.mode === "hide" ? "不顯示披風" : "披風不變";
}

export default function Skins(): React.JSX.Element {
  const [profile, setProfile] = useState<SkinProfile | null>();
  const [profileError, setProfileError] = useState("");
  const [looks, setLooks] = useState<Look[]>();
  const [looksError, setLooksError] = useState("");
  const [selectedId, setSelectedId] = useState<string>();
  const [editing, setEditing] = useState<Look>();
  const [busy, setBusy] = useState(false);

  const loadProfile = useCallback(async (): Promise<void> => {
    setProfile(undefined);
    setProfileError("");
    try {
      setProfile(await window.api.getSkinProfile());
    } catch (error) {
      setProfile(null);
      setProfileError(errorText(error));
    }
  }, []);
  const loadLooks = useCallback(async (): Promise<void> => {
    try {
      setLooks(await window.api.getLooks());
      setLooksError("");
    } catch (error) {
      setLooksError(errorText(error));
    }
  }, []);
  useEffect(() => {
    void loadProfile();
    void loadLooks();
  }, [loadProfile, loadLooks]);

  const run = async (action: () => Promise<void>): Promise<void> => {
    setBusy(true);
    try {
      await action();
    } catch (error) {
      message.error(errorText(error));
    } finally {
      setBusy(false);
      await loadLooks();
    }
  };
  const isActive = (look: Look): boolean =>
    !!profile?.texture &&
    look.texture === profile.texture &&
    look.variant === profile.variant;

  const selected = looks?.find((look) => look.id === selectedId);
  const shownCape =
    selected?.cape.mode === "show"
      ? selected.cape.id
      : selected?.cape.mode === "hide"
        ? undefined
        : profile?.capes.find((cape) => cape.active)?.id;
  const missingCape =
    !!profile &&
    selected?.cape.mode === "show" &&
    !profile.capes.some((cape) => cape.id === shownCape);

  const apply = (look: Look): Promise<void> =>
    run(async () => {
      const result = await window.api.applyLook({
        id: look.id,
        accountId: profile!.accountId,
      });
      setProfile(result.profile);
      setSelectedId(undefined);
      if (result.capeError) {
        message.warning(`皮膚已更換，但披風沒有：${result.capeError}`);
      } else {
        message.success(
          `已換上「${look.name}」${result.savedPrevious ? `，原本的皮膚已收藏為「${result.savedPrevious}」` : ""}`,
        );
      }
    });

  return (
    <main className="launcher-page skins-page">
      <header className="discover-heading">
        <div data-adaptive-tone>
          <h1>造型</h1>
          <p className="page-description">
            收藏多套皮膚和披風，隨時切換。換上之後，伺服器和朋友也會看到。
          </p>
        </div>
        <div className="download-actions">
          <Button
            icon={<SaveOutlined />}
            disabled={busy || !profile}
            onClick={() =>
              void run(async () => {
                await window.api.saveCurrentSkin();
                await loadProfile();
                message.success("已收藏目前的造型");
              })
            }
          >
            收藏目前造型
          </Button>
          <Button
            type="primary"
            icon={<UploadOutlined />}
            disabled={busy}
            onClick={() =>
              void run(async () => {
                const look = await window.api.importSkin();
                if (look) setSelectedId(look.id);
              })
            }
          >
            加入皮膚
          </Button>
        </div>
      </header>
      {profileError && (
        <Alert
          showIcon
          type="error"
          title={profileError}
          action={
            <Button size="small" onClick={() => void loadProfile()}>
              重試
            </Button>
          }
        />
      )}
      {profile === null && !profileError && (
        <Alert
          showIcon
          type="info"
          title="登入 Minecraft 帳號後才能更換造型，現在仍可以整理收藏。"
        />
      )}
      <div className="skins-layout">
        <section className="skin-stage">
          <div className="skin-stage-title">
            <strong>
              {selected ? selected.name : (profile?.username ?? "預覽")}
            </strong>
            <Tag color={selected ? undefined : "green"}>
              {selected ? "預覽" : "目前使用中"}
            </Tag>
            <Button
              type="text"
              size="small"
              icon={<ReloadOutlined />}
              aria-label="重新讀取帳號造型"
              disabled={busy}
              onClick={() => void loadProfile()}
            />
          </div>
          {profile === undefined && !selected ? (
            <div className="settings-loading">
              <Spin />
            </div>
          ) : (
            <SkinViewer
              image={selected ? selected.image : profile?.image}
              variant={selected?.variant ?? profile?.variant ?? "classic"}
              capeImage={
                profile?.capes.find((cape) => cape.id === shownCape)?.image
              }
            />
          )}
          {missingCape && (
            <Alert
              showIcon
              type="warning"
              title="目前帳號沒有這套造型的披風，請先編輯造型。"
            />
          )}
          {selected && (
            <div className="save-actions">
              <Button onClick={() => setSelectedId(undefined)}>
                看目前造型
              </Button>
              <Popconfirm
                title={`把「${selected.name}」換到帳號 ${profile?.username ?? ""}？`}
                description="目前的皮膚會先自動收藏。"
                okText="換上"
                cancelText="取消"
                onConfirm={() => apply(selected)}
              >
                <Button
                  type="primary"
                  loading={busy}
                  disabled={!profile || missingCape}
                >
                  換上這套
                </Button>
              </Popconfirm>
            </div>
          )}
        </section>
        <div className="skins-side">
          <section>
            <h2>收藏</h2>
            {looksError && <Alert showIcon type="error" title={looksError} />}
            {looks?.length === 0 && (
              <Empty description="還沒有收藏，加入一張皮膚 PNG 開始吧" />
            )}
            <ul className="look-grid">
              {looks?.map((look) => (
                <li
                  key={look.id}
                  className={look.id === selectedId ? "selected" : undefined}
                >
                  <button
                    type="button"
                    aria-pressed={look.id === selectedId}
                    onClick={() => setSelectedId(look.id)}
                  >
                    <SkinFront image={look.image} variant={look.variant} />
                    <strong>{look.name}</strong>
                    <span>
                      {look.variant === "slim" ? "細手臂" : "一般手臂"} ·{" "}
                      {capeText(look.cape)}
                    </span>
                    {isActive(look) && <Tag color="green">使用中</Tag>}
                  </button>
                  <div className="save-actions">
                    <Button
                      size="small"
                      type="text"
                      icon={<EditOutlined />}
                      aria-label={`編輯 ${look.name}`}
                      disabled={busy}
                      onClick={() => setEditing({ ...look })}
                    />
                    <Popconfirm
                      title={`刪除「${look.name}」？`}
                      description="只會移除收藏，不影響帳號目前的造型。圖片會移到資源回收筒。"
                      okText="刪除"
                      cancelText="取消"
                      okButtonProps={{ danger: true }}
                      onConfirm={() =>
                        run(() => window.api.deleteLook(look.id))
                      }
                    >
                      <Button
                        size="small"
                        type="text"
                        danger
                        icon={<DeleteOutlined />}
                        aria-label={`刪除 ${look.name}`}
                        disabled={busy}
                      />
                    </Popconfirm>
                  </div>
                </li>
              ))}
            </ul>
          </section>
          {profile && (
            <section>
              <h2>帳號擁有的披風</h2>
              {profile.capes.length === 0 ? (
                <p className="page-description">這個帳號還沒有披風。</p>
              ) : (
                <ul className="cape-grid">
                  {profile.capes.map((cape) => (
                    <li key={cape.id}>
                      <CapeImage image={cape.image} />
                      <span>{cape.name}</span>
                      {cape.active && <Tag color="green">使用中</Tag>}
                    </li>
                  ))}
                </ul>
              )}
              <p className="page-description">
                想換披風，請編輯一套造型並指定披風，再換上它。
              </p>
            </section>
          )}
        </div>
      </div>

      <Modal
        title="編輯造型"
        open={!!editing}
        okText="儲存"
        cancelText="取消"
        okButtonProps={{ disabled: !editing?.name.trim() }}
        onCancel={() => setEditing(undefined)}
        onOk={() => {
          const { id, name, variant, cape } = editing!;
          setEditing(undefined);
          setSelectedId(id);
          void run(() => window.api.updateLook({ id, name, variant, cape }));
        }}
      >
        {editing && (
          <Form layout="vertical">
            <Form.Item label="名稱">
              <Input
                value={editing.name}
                maxLength={60}
                onChange={(event) =>
                  setEditing({ ...editing, name: event.target.value })
                }
              />
            </Form.Item>
            <Form.Item label="手臂">
              <Radio.Group
                value={editing.variant}
                onChange={(event) =>
                  setEditing({ ...editing, variant: event.target.value })
                }
                options={[
                  { value: "classic", label: "一般（Steve）" },
                  { value: "slim", label: "細（Alex）" },
                ]}
              />
            </Form.Item>
            <Form.Item label="披風">
              <Select
                value={
                  editing.cape.mode === "show"
                    ? editing.cape.id
                    : editing.cape.mode
                }
                onChange={(value) => {
                  const cape = profile?.capes.find((item) => item.id === value);
                  setEditing({
                    ...editing,
                    cape: cape
                      ? { mode: "show", id: cape.id, name: cape.name }
                      : { mode: value === "hide" ? "hide" : "keep" },
                  });
                }}
                options={[
                  { value: "keep", label: "維持原本的披風" },
                  { value: "hide", label: "不顯示披風" },
                  ...(profile?.capes.map((cape) => ({
                    value: cape.id,
                    label: cape.name,
                  })) ?? []),
                  ...(editing.cape.mode === "show" &&
                  !profile?.capes.some(
                    (cape) =>
                      editing.cape.mode === "show" &&
                      cape.id === editing.cape.id,
                  )
                    ? [
                        {
                          value: editing.cape.id,
                          label: `${editing.cape.name}（目前帳號沒有）`,
                          disabled: true,
                        },
                      ]
                    : []),
                ]}
              />
            </Form.Item>
          </Form>
        )}
      </Modal>
    </main>
  );
}
