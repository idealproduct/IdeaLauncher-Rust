export interface L10nSettings {
  /** Show Chinese names for CurseForge projects and installed mods. */
  showChineseNames: boolean;
}

export interface NameEntry {
  slug: string;
  en: string;
  zh: string;
}

export const defaultL10nSettings: L10nSettings = {
  showChineseNames: true,
};
