import { useEffect, useState } from "react";
import { Alert, Button, Form, Spin, Switch, Table, message } from "antd";
import {
  defaultL10nSettings,
  type L10nSettings,
  type NameEntry,
} from "../../../shared/l10n";
import { setL10nSettings } from "../hooks/useLocalization";

const errorText = (reason: unknown, fallback: string): string =>
  reason instanceof Error ? reason.message : fallback;

/** Settings tab: Chinese names for CurseForge content. */
export default function LocalizationSettings(): React.JSX.Element {
  const [settings, setSettings] = useState<L10nSettings>(defaultL10nSettings);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [names, setNames] = useState<NameEntry[]>([]);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    void Promise.all([
      window.api.getL10nSettings(),
      window.api.getCustomChineseNames(),
    ])
      .then(([value, custom]) => {
        if (!active) return;
        setSettings(value);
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

  const toggle = async (showChineseNames: boolean): Promise<void> => {
    setSaving(true);
    try {
      const value = await window.api.saveL10nSettings({
        ...settings,
        showChineseNames,
      });
      setSettings(value);
      setL10nSettings(value);
    } catch (reason) {
      message.error(errorText(reason, "儲存失敗"));
    } finally {
      setSaving(false);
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
    <section className="launch-setting-section">
      <h3>中文模組名稱</h3>
      <Form layout="vertical">
        <Form.Item
          label="顯示中文名稱"
          extra="在探索內容與實例內容清單中，以中文名稱為主、英文名稱為輔。不論是否開啟，都可以用中文名稱搜尋 CurseForge。"
        >
          <Switch
            checked={settings.showChineseNames}
            loading={saving}
            onChange={(value) => void toggle(value)}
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
  );
}
