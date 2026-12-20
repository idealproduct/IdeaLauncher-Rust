import { useEffect, useState } from "react";
import { defaultL10nSettings, type L10nSettings } from "../../../shared/l10n";

// Shared across pages: one settings load, updates pushed to every user.
let current: L10nSettings | undefined;
let loading: Promise<void> | undefined;
const listeners = new Set<(value: L10nSettings) => void>();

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
