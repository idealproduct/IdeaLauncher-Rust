import { useState } from "react";
import { Button, Input, Popover, Space, Tooltip, message } from "antd";
import { TranslationOutlined } from "@ant-design/icons";

/** Small button that lets the user set (or clear) a project's Chinese name. */
export default function ChineseNameEditor({
  slug,
  name,
  zhName,
  onChange,
  disabled,
}: {
  slug?: string;
  /** English name the entry is matched by. */
  name: string;
  zhName?: string;
  onChange: (zhName?: string) => void;
  disabled?: boolean;
}): React.JSX.Element {
  const [open, setOpen] = useState(false);
  const [value, setValue] = useState(zhName ?? "");
  const [saving, setSaving] = useState(false);

  const save = async (zh: string): Promise<void> => {
    setSaving(true);
    try {
      const result = await window.api.setChineseName({
        slug: slug ?? "",
        en: name,
        zh: zh.trim(),
      });
      onChange(result ?? undefined);
      setOpen(false);
      message.success(zh.trim() ? "已設定中文名稱" : "已清除中文名稱");
    } catch (reason) {
      message.error(reason instanceof Error ? reason.message : "儲存失敗");
    } finally {
      setSaving(false);
    }
  };

  return (
    <Popover
      trigger="click"
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (next) setValue(zhName ?? "");
      }}
      title={`「${name}」的中文名稱`}
      content={
        <Space.Compact style={{ width: 280 }}>
          <Input
            autoFocus
            value={value}
            maxLength={60}
            placeholder="留空則清除"
            onChange={(event) => setValue(event.target.value)}
            onPressEnter={() => void save(value)}
          />
          <Button
            type="primary"
            loading={saving}
            onClick={() => void save(value)}
          >
            儲存
          </Button>
        </Space.Compact>
      }
    >
      <Tooltip title="設定中文名稱">
        <Button
          size="small"
          type="text"
          disabled={disabled}
          icon={<TranslationOutlined />}
          aria-label="設定中文名稱"
          onClick={(event) => event.stopPropagation()}
        />
      </Tooltip>
    </Popover>
  );
}
