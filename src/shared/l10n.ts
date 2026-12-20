export type TranslationProvider = "deepl" | "microsoft";

export interface L10nSettings {
  /** Show Chinese names for CurseForge projects and installed mods. */
  showChineseNames: boolean;
  /** Machine-translate summaries and descriptions. */
  translate: boolean;
  provider: TranslationProvider;
  /** Azure region for Microsoft Translator (empty for global resources). */
  region: string;
  /** Whether an API key is stored (the key itself never reaches the UI). */
  hasKey: boolean;
}

export interface NameEntry {
  slug: string;
  en: string;
  zh: string;
}

export const defaultL10nSettings: L10nSettings = {
  showChineseNames: true,
  translate: false,
  provider: "deepl",
  region: "",
  hasKey: false,
};

export const providerLabels: Record<TranslationProvider, string> = {
  deepl: "DeepL",
  microsoft: "Microsoft Translator",
};
