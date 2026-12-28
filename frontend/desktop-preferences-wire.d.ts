export type UiLanguage = "auto" | "de" | "en";
export type ResolvedLanguage = "de" | "en";
export type IconChoice = "blue" | "sunset" | "aurora" | "turquoise" | "rose" | "storm";
export type Palette = "graphite" | "atlantic" | "copper" | "petrol";
export type Theme = "auto" | "light" | "dark";
export type ByteUnits = "decimal" | "binary";
export type DiffTool = "xcode" | "fastra" | "bbedit";

export interface DesktopPreferencesWire {
  language: UiLanguage;
  icon: IconChoice;
  theme: Theme;
  palette: Palette;
  byteUnits: ByteUnits;
  localFolderSizes: boolean;
  networkDiscovery: boolean;
  verifyFtpUploads: boolean;
  restoreSession: boolean;
  diffTool: DiffTool;
}

export type PreferencePatchWire = { [Field in keyof DesktopPreferencesWire]?: DesktopPreferencesWire[Field] | null };

export interface DesktopPreferencesLoadErrorWire {
  code: string;
  message: string;
}

export interface PreferencesSnapshotWire {
  preferences: DesktopPreferencesWire;
  revision: number;
  needsMigration: boolean;
  loadError: DesktopPreferencesLoadErrorWire | null;
  activeLanguage: ResolvedLanguage;
  regionalLocale: string;
  numericLocale: string;
  languageRestartRequired: boolean;
}

export interface DiffToolAvailabilityWire {
  id: DiffTool;
  available: boolean;
  detail: string;
}
