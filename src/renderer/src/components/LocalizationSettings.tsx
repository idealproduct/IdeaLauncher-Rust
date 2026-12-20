import { useEffect, useState } from "react";
import {
  Alert,
  Button,
  Form,
  Input,
  Radio,
  Space,
  Spin,
  Switch,
  Table,
  message,
} from "antd";
import { SaveOutlined } from "@ant-design/icons";
import {
  defaultL10nSettings,
  providerLabels,
  type L10nSettings,
  type NameEntry,
  type TranslationProvider,
} from "../../../shared/l10n";
import {
  clearTranslationMemory,
  setL10nSettings,
} from "../hooks/useLocalization";

const errorText = (reason: unknown, fallback: string): string =>
  reason instanceof Error ? reason.message : fallback;

const keyHelp: Record<TranslationProvider, string> = {
  deepl:
    "到 DeepL 官網申請「DeepL API Free」，每月免費 50 萬字元，金鑰結尾是 :fx。",
  microsoft:
    "在 Azure 建立 Translator 資源（F0 免費方案每月 200 萬字元），複製「金鑰 1」與資源所在區域。",
};

/** Settings tab: Chinese names and machine translation of content. */
export default function LocalizationSettings(): React.JSX.Element {
  const [settings, setSettings] = useState<L10nSettings>(defaultL10nSettings);
  const [apiKey, setApiKey] = useState("");
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [cacheEntries, setCacheEntries] = useState<number>();
  const [names, setNames] = useState<NameEntry[]>([]);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    void Promise.all([
      window.api.getL10nSettings(),
      window.api.getTranslationCacheInfo(),
      window.api.getCustomChineseNames(),
    ])
      .then(([value, cache, custom]) => {
        if (!active) return;
        setSettings(value);
        setCacheEntries(cache.entries);
        setNames(custom);
      })
      .catch((reason) => {
        if (active) setError(errorText(reason, "無法載入在地化設定"));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  const save = async (key?: string): Promise<void> => {
    setSaving(true);
    try {
      const value = await window.api.saveL10nSettings(settings, key);
      setSettings(value);
      setL10nSettings(value);
      setApiKey("");
      message.success(
        key === "" ? "已移除翻譯服務金鑰" : "在地化設定已儲存",
      );
    } catch (reason) {
      message.error(errorText(reason, "儲存失敗"));
    } finally {
      setSaving(false);
    }
  };

  const test = async (): Promise<void> => {
    setTesting(true);
    try {
      const result = await window.api.testTranslator();
      message.success(`翻譯服務可用：「Hello, world!」→「${result}」`);
    } catch (reason) {
      message.error(errorText(reason, "翻譯服務測試失敗"));
    } finally {
      setTesting(false);
    }
  };

  const removeName = async (entry: NameEntry): Promise<void> => {
    try {
      await window.api.setChineseName({ ...entry, zh: "" });
      setNames(await window.api.getCustomChineseNames());
    } catch (reason) {
      message.error(errorText(reason, "無法移除"));
    }
  };

  if (loading)
    return (
      <div className="settings-loading">
        <Spin />
      </div>
    );
  if (error) return <Alert type="error" showIcon title={error} />;

  return (
    <>
      <section className="launch-setting-section">
        <h3>中文模組名稱</h3>
        <Form layout="vertical">
          <Form.Item
            label="顯示中文名稱"
            extra="在探索內容與實例內容清單中，以中文名稱為主、英文名稱為輔。也可以直接用中文名稱搜尋 CurseForge。"
          >
            <Switch
              checked={settings.showChineseNames}
              onChange={(showChineseNames) =>
                setSettings((s) => ({ ...s, showChineseNames }))
              }
            />
          </Form.Item>
        </Form>
        <p className="page-description">
          內建常見模組的中文名稱；在探索內容的版本視窗或實例內容清單中可為任何模組自訂名稱，自訂值會優先使用。
        </p>
        {names.length > 0 && (
          <Table<NameEntry>
            size="small"
            rowKey={(entry) => `${entry.slug}|${entry.en}`}
            dataSource={names}
            pagination={names.length > 10 ? { pageSize: 10 } : false}
            columns={[
              { title: "英文名稱", dataIndex: "en" },
              {
                title: "自訂中文名稱",
                dataIndex: "zh",
                render: (zh: string) => zh || "（隱藏內建名稱）",
              },
              {
                title: "",
                width: 90,
                render: (_, entry) => (
                  <Button size="small" onClick={() => void removeName(entry)}>
                    還原
                  </Button>
                ),
              },
            ]}
          />
        )}
      </section>
      <section className="launch-setting-section">
        <h3>自動翻譯簡介</h3>
        <Form layout="vertical">
          <Form.Item
            label="將模組與模組包簡介翻成繁體中文"
            extra="使用你自己的翻譯服務金鑰；翻譯結果會快取在本機，同一段文字只會送出一次。"
          >
            <Switch
              checked={settings.translate}
              onChange={(translate) =>
                setSettings((s) => ({ ...s, translate }))
              }
            />
          </Form.Item>
          <Form.Item label="翻譯服務">
            <Radio.Group
              value={settings.provider}
              onChange={(event) =>
                setSettings((s) => ({ ...s, provider: event.target.value }))
              }
              options={(["deepl", "microsoft"] as const).map((value) => ({
                value,
                label: providerLabels[value],
              }))}
            />
          </Form.Item>
          <Form.Item
            label={settings.hasKey ? "API 金鑰（已儲存，留空則保留）" : "API 金鑰"}
            extra={`${keyHelp[settings.provider]} 金鑰以 Windows 使用者帳號加密保存在本機。`}
          >
            <Input.Password
              value={apiKey}
              autoComplete="off"
              maxLength={200}
              placeholder={settings.hasKey ? "••••••••" : "貼上金鑰"}
              onChange={(event) => setApiKey(event.target.value)}
            />
          </Form.Item>
          {settings.provider === "microsoft" && (
            <Form.Item
              label="Azure 區域"
              extra="例如 eastasia；全球（Global）資源請留空。"
            >
              <Input
                value={settings.region}
                maxLength={40}
                onChange={(event) =>
                  setSettings((s) => ({ ...s, region: event.target.value }))
                }
              />
            </Form.Item>
          )}
        </Form>
        {settings.translate && !settings.hasKey && !apiKey.trim() && (
          <Alert
            showIcon
            type="warning"
            title="需要金鑰才能翻譯"
            description="沒有金鑰時仍會顯示中文名稱，但簡介維持原文。"
          />
        )}
        <Space wrap style={{ marginTop: 16 }}>
          <Button
            type="primary"
            icon={<SaveOutlined />}
            loading={saving}
            onClick={() => void save(apiKey.trim() || undefined)}
          >
            儲存
          </Button>
          <Button
            loading={testing}
            disabled={!settings.hasKey}
            onClick={() => void test()}
          >
            測試金鑰
          </Button>
          {settings.hasKey && (
            <Button danger disabled={saving} onClick={() => void save("")}>
              移除金鑰
            </Button>
          )}
          <Button
            disabled={!cacheEntries}
            onClick={() =>
              void window.api
                .clearTranslationCache()
                .then((info) => {
                  setCacheEntries(info.entries);
                  clearTranslationMemory();
                  message.success("已清除翻譯快取");
                })
                .catch((reason) =>
                  message.error(errorText(reason, "無法清除快取")),
                )
            }
          >
            清除翻譯快取{cacheEntries ? `（${cacheEntries} 筆）` : ""}
          </Button>
        </Space>
        <p className="page-description" style={{ marginTop: 16 }}>
          翻譯內容為機器翻譯，僅供參考；送出的只有 CurseForge
          上公開的簡介文字，不含你的帳號或實例資訊。
        </p>
      </section>
    </>
  );
}
