import { useEffect, useState } from "react";
import { defaultL10nSettings, type L10nSettings } from "../../../shared/l10n";

// Shared across pages: one settings load, one in-memory translation map on
// top of the launcher's on-disk cache.
let current: L10nSettings | undefined;
let loading: Promise<void> | undefined;
const listeners = new Set<(value: L10nSettings) => void>();
const translated = new Map<string, string>();

function publish(value: L10nSettings): void {
  current = value;
  listeners.forEach((listener) => listener(value));
}

function load(): Promise<void> {
  loading ??= window.api
    .getL10nSettings()
    .then(publish)
    .catch(() => publish(defaultL10nSettings))
    .finally(() => {
      loading = undefined;
    });
  return loading;
}

/** Call after saving settings so every page picks the change up. */
export function setL10nSettings(value: L10nSettings): void {
  publish(value);
}

export function useL10nSettings(): L10nSettings | undefined {
  const [value, setValue] = useState(current);
  useEffect(() => {
    listeners.add(setValue);
    if (!current) void load();
    else setValue(current);
    return () => {
      listeners.delete(setValue);
    };
  }, []);
  return value;
}

/** Whether summaries should be machine-translated right now. */
export function translationActive(settings?: L10nSettings): boolean {
  return !!settings?.translate && settings.hasKey;
}

/**
 * Translations of `texts` (keyed by source text) while translation is on.
 * Texts appear as soon as their batch returns; failures leave the source.
 */
export function useTranslations(
  texts: (string | undefined)[],
  enabled: boolean,
): { translations: Record<string, string>; error: string } {
  const [version, setVersion] = useState(0);
  const [error, setError] = useState("");
  const wanted = [
    ...new Set(texts.map((t) => t?.trim() ?? "").filter(Boolean)),
  ];
  const key = wanted.join("\u0000");

  useEffect(() => {
    if (!enabled) return;
    const missing = wanted.filter((text) => !translated.has(text));
    if (!missing.length) return;
    let active = true;
    const run = async (): Promise<void> => {
      try {
        for (let i = 0; i < missing.length; i += 50) {
          const batch = missing.slice(i, i + 50);
          const out = await window.api.translateTexts(batch);
          batch.forEach((text, index) => translated.set(text, out[index]));
          if (active) setVersion((v) => v + 1);
        }
        if (active) setError("");
      } catch (reason) {
        if (active)
          setError(reason instanceof Error ? reason.message : "翻譯失敗");
      }
    };
    void run();
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, enabled]);

  const translations: Record<string, string> = {};
  if (enabled)
    for (const text of wanted) {
      const value = translated.get(text);
      if (value && value !== text) translations[text] = value;
    }
  void version;
  return { translations, error };
}

export function clearTranslationMemory(): void {
  translated.clear();
}
