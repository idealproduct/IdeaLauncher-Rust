import LogWindow, { openLogs } from "./components/LogWindow";
import React from "react";
import {
  FolderOutlined,
  HomeFilled,
  LogoutOutlined,
  PlusOutlined,
  SettingOutlined,
  CompassOutlined,
  DownloadOutlined,
  FileTextOutlined,
  PictureOutlined,
  SkinOutlined,
} from "@ant-design/icons";
import type { MenuProps } from "antd";
import {
  Avatar,
  Button,
  ConfigProvider,
  Divider,
  Layout,
  Menu,
  Select,
  Tag,
  message,
  theme,
} from "antd";
import october from "./assets/october.png";
import appIcon from "./assets/app-icon.png";
import { Route, Routes, useLocation, useNavigate } from "react-router-dom";
import Home from "./pages/Home";
import Instances from "./pages/Instances";
import Settings from "./pages/Settings";
import Discover from "./pages/Discover";
import Downloads from "./pages/Downloads";
import Journal from "./pages/Journal";
import Skins from "./pages/Skins";
import DownloadPrompt from "./components/DownloadPrompt";
import UpdateChecker from "./components/UpdateChecker";
import CrashDiagnosisModal from "./components/CrashDiagnosis";
import { useDownloads } from "./hooks/useDownloads";
import { isDownloadActive } from "../../shared/content";
import { useEffect, useState } from "react";
import { useAppearance } from "./appearance";
import { useAdaptiveTone } from "./adaptiveTone";

const { Sider, Content } = Layout;

const baseTokens = {
  colorPrimary: "#36cbb5",
  colorBgBase: "#101b24",
  colorBgContainer: "#15232e",
  colorBgElevated: "#192a36",
  colorBorder: "#304653",
  colorText: "#edf5f7",
  colorTextSecondary: "#a5b8c3",
  borderRadius: 10,
  fontFamily: '"Segoe UI", "Microsoft JhengHei", sans-serif',
  controlHeight: 38,
};

// 真透明 background: translucent surfaces so the wallpaper shows
// through; the frosted blur itself comes from CSS (.theme-glass).
const glassTokens = {
  ...baseTokens,
  colorBgContainer: "rgba(255, 255, 255, 0.07)",
  colorBgElevated: "rgba(18, 30, 40, 0.72)",
  colorBgLayout: "transparent",
  colorBorder: "rgba(255, 255, 255, 0.16)",
  colorBorderSecondary: "rgba(255, 255, 255, 0.1)",
  colorText: "#f4f9fb",
  colorTextSecondary: "#c9d8df",
  colorFillTertiary: "rgba(255, 255, 255, 0.08)",
  colorFillSecondary: "rgba(255, 255, 255, 0.12)",
  borderRadius: 12,
};

const onSearch = (value: string) => {
  console.log("search:", value);
};

const items: MenuProps["items"] = [
  {
    key: "/",
    icon: <HomeFilled />,
    label: "Home",
  },
  {
    key: "/instances",
    icon: <FolderOutlined />,
    label: "Instances",
  },
  { key: "/discover", icon: <CompassOutlined />, label: "探索內容" },
  { key: "/downloads", icon: <DownloadOutlined />, label: "下載中心" },
  { key: "/skins", icon: <SkinOutlined />, label: "造型" },
  { key: "/journal", icon: <PictureOutlined />, label: "遊玩紀錄" },
];

const settingItems: MenuProps["items"] = [
  {
    key: "/settings",
    icon: <SettingOutlined />,
    label: "Settings",
  },
];

interface AccountSummary {
  xboxXuid: string;
  username: string;
  avatar?: string;
  expiresAt: number;
  isExpired: boolean;
}

const App: React.FC = () => {
  const [accounts, setAccounts] = useState<AccountSummary[]>([]);
  const [selectedAccount, setSelectedAccount] = useState<string>();
  const [isAccountLoading, setIsAccountLoading] = useState(true);
  const [isAccountMenuOpen, setIsAccountMenuOpen] = useState(false);
  const navigate = useNavigate();
  const { pathname } = useLocation();
  const { tasks: downloads } = useDownloads();
  const activeDownloads = downloads.filter(isDownloadActive).length;
  const appearance = useAppearance();
  const clear = appearance.background === "clear";
  const glass = clear;

  // On <html> so popups antd portals into <body> (modals, dropdowns) match.
  useEffect(() => {
    document.documentElement.classList.toggle("theme-glass", glass);
    document.documentElement.classList.toggle("theme-clear", clear);
  }, [clear]);

  // Text on the wallpaper turns dark over bright areas.
  useAdaptiveTone(clear);

  // Truly transparent: only the wallpaper shows behind the window.
  useEffect(() => {
    void window.api.setClearMode(clear).catch(() => undefined);
  }, [clear]);

  const accountOptions = accounts.map((account) => ({
    value: String(account.xboxXuid),
    label: account.username,
    account,
  }));

  const handleAccountChange = async (xuid: string): Promise<void> => {
    setSelectedAccount(xuid);
    await window.api.setSelectedAccount(xuid);
  };

  const refreshAccounts = async (): Promise<void> => {
    const list = await window.api.getAccounts();
    const savedAccount = await window.api.getSelectedAccount();
    setAccounts(list);
    if (
      savedAccount &&
      list.some((account) => account.xboxXuid === savedAccount)
    ) {
      setSelectedAccount(savedAccount);
    } else if (list[0]) {
      setSelectedAccount(list[0].xboxXuid);
      await window.api.setSelectedAccount(list[0].xboxXuid);
    } else {
      setSelectedAccount(undefined);
    }
  };

  const login = async (): Promise<void> => {
    try {
      await window.api.loginMicrosoft();
      await refreshAccounts();
      setIsAccountMenuOpen(false);
      message.success("帳號登入成功");
    } catch (error) {
      message.error(error instanceof Error ? error.message : "登入失敗");
    }
  };

  useEffect(() => {
    const load = async (): Promise<void> => {
      try {
        await refreshAccounts();
      } catch (error) {
        message.error(error instanceof Error ? error.message : "無法載入帳號");
      } finally {
        setIsAccountLoading(false);
      }
    };
    void load();
  }, []);

  const selectedAccountInfo = accounts.find(
    (account) => account.xboxXuid === selectedAccount,
  );

  const logout = async (): Promise<void> => {
    if (!selectedAccount) return;
    try {
      const nextAccounts = await window.api.logout(selectedAccount);
      setAccounts(nextAccounts);
      const nextSelectedAccount = await window.api.getSelectedAccount();
      setSelectedAccount(nextSelectedAccount);
      setIsAccountMenuOpen(false);
      message.success("帳號已登出");
    } catch (error) {
      message.error(error instanceof Error ? error.message : "登出失敗");
    }
  };

  return (
    <ConfigProvider
      theme={{
        algorithm: theme.darkAlgorithm,
        token: glass ? glassTokens : baseTokens,
      }}
    >
      <Layout className="launcher-shell h-full w-full">
        <Sider
          collapsible
          collapsed={true}
          collapsedWidth={72}
          trigger={null}
          className="launcher-sidebar"
          data-adaptive-tone
        >
          <div
            className="launcher-brand"
            title="IdeaLauncher"
            aria-label="IdeaLauncher"
          >
            <img src={appIcon} alt="" draggable={false} />
          </div>

          <div className="sidebar-navigation flex flex-col">
            <ConfigProvider
              theme={{
                components: {
                  Menu: {
                    itemHeight: 48,
                    collapsedWidth: 72,
                    collapsedIconSize: 22,
                    iconSize: 22,
                    darkItemBg: "transparent",
                    darkItemSelectedBg: glass
                      ? "rgba(255, 255, 255, 0.16)"
                      : "#244b4b",
                    darkItemSelectedColor: glass ? "#ffffff" : "#73ead6",
                    darkItemHoverBg: glass
                      ? "rgba(255, 255, 255, 0.08)"
                      : undefined,
                  },
                },
              }}
            >
              <Menu
                theme="dark"
                mode="inline"
                selectedKeys={[pathname]}
                items={items}
                onClick={({ key }) => navigate(key)}
              />

              <div className="mt-auto">
                <Menu
                  theme="dark"
                  mode="inline"
                  selectedKeys={[pathname]}
                  items={settingItems}
                  onClick={({ key }) => navigate(key)}
                />
              </div>
            </ConfigProvider>
          </div>
        </Sider>

        <Content
          className="launcher-content relative bg-cover bg-center w-full h-full"
          style={
            glass
              ? undefined
              : {
                  backgroundImage: `linear-gradient(90deg, rgba(10, 21, 29, .30), rgba(10, 21, 29, .30)), url(${october})`,
                }
          }
        >
          {/* Toned as a whole, so its tint and its text always agree. */}
          <div className="launcher-topbar" data-adaptive-tone>
            <span className="launcher-wordmark">
              IDEA<span>LAUNCHER</span>
            </span>
            <div className="topbar-actions">
              <Button
                type="text"
                icon={<FileTextOutlined />}
                onClick={() => openLogs()}
              >
                日誌
              </Button>
              <Button
                type="text"
                icon={<DownloadOutlined />}
                onClick={() => navigate("/downloads")}
              >
                下載{activeDownloads ? ` (${activeDownloads})` : ""}
              </Button>
              <div className="launcher-account">
                <ConfigProvider
                  theme={
                    glass
                      ? {
                          components: {
                            Select: {
                              selectorBg: "rgba(255, 255, 255, 0.08)",
                              optionActiveBg: "rgba(255, 255, 255, 0.1)",
                              optionSelectedBg: "rgba(255, 255, 255, 0.18)",
                              optionSelectedColor: "#ffffff",
                            },
                          },
                        }
                      : {
                          token: {
                            colorBgElevated: "#071b38",
                            colorText: "#e6f0ff",
                            colorTextSecondary: "#9bb2d1",
                            colorBorder: "#244b7a",
                          },
                          components: {
                            Select: {
                              selectorBg: "#0b2346",
                              optionActiveBg: "#12345f",
                              optionSelectedBg: "#1b477a",
                              optionSelectedColor: "#ffffff",
                              colorTextPlaceholder: "#9bb2d1",
                            },
                          },
                        }
                  }
                >
                  <Select
                    key={accounts.map((account) => account.xboxXuid).join("|")}
                    className="account-select"
                    loading={isAccountLoading}
                    style={{
                      width: "clamp(180px, 24vw, 280px)",
                      maxWidth: "calc(100vw - 1.5rem)",
                    }}
                    value={selectedAccount}
                    open={isAccountMenuOpen}
                    onOpenChange={setIsAccountMenuOpen}
                    showSearch={{ optionFilterProp: "label", onSearch }}
                    placeholder="選擇 Minecraft 帳號"
                    onChange={handleAccountChange}
                    options={accountOptions}
                    optionRender={(option) => {
                      const account = option.data.account;
                      return (
                        <div className="flex items-center gap-3 py-1">
                          <Avatar
                            size={30}
                            src={account.avatar}
                            className="bg-cyan-700"
                          >
                            {account.username[0]}
                          </Avatar>
                          <div className="min-w-0 flex-1">
                            <div className="truncate font-medium text-slate-100">
                              {account.username}
                            </div>
                            <div className="text-xs text-slate-400">
                              {account.isExpired ? "需要重新登入" : "已連線"}
                            </div>
                          </div>
                          <Tag
                            color={account.isExpired ? "warning" : "success"}
                          >
                            {account.isExpired ? "過期" : "有效"}
                          </Tag>
                        </div>
                      );
                    }}
                    popupRender={(menu) => (
                      <div className="account-popup w-full max-w-[calc(100vw-2rem)] rounded-xl bg-[#071b38] p-1">
                        {menu}
                        <Divider className="my-2 border-slate-700" />
                        {selectedAccountInfo?.isExpired && (
                          <div className="mb-2 rounded-lg bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                            啟動時會嘗試自動更新授權；若 Microsoft
                            要求重新驗證，請重新登入。
                          </div>
                        )}
                        <div className="flex flex-wrap gap-2">
                          <Button
                            type="text"
                            icon={<PlusOutlined />}
                            className="flex-1 text-slate-200"
                            onMouseDown={(event) => event.preventDefault()}
                            onClick={login}
                          >
                            新增帳號
                          </Button>
                          <Button
                            type="text"
                            danger
                            icon={<LogoutOutlined />}
                            disabled={!selectedAccount}
                            onMouseDown={(event) => event.preventDefault()}
                            onClick={logout}
                          >
                            登出
                          </Button>
                        </div>
                      </div>
                    )}
                  />
                </ConfigProvider>
              </div>
            </div>
          </div>
          <Routes>
            <Route path="/" element={<Home />} />

            <Route path="/instances" element={<Instances />} />

            <Route path="/settings" element={<Settings />} />
            <Route path="/discover" element={<Discover />} />
            <Route path="/downloads" element={<Downloads />} />
            <Route path="/journal" element={<Journal />} />
            <Route
              path="/skins"
              element={<Skins key={selectedAccount ?? ""} />}
            />
          </Routes>
          <LogWindow />
          <DownloadPrompt tasks={downloads} />
        </Content>
      </Layout>
      <UpdateChecker />
      <CrashDiagnosisModal />
    </ConfigProvider>
  );
};

export default App;
