import type { AppBackupExport } from "../../types/backup";
import type { DohSettings } from "../../types/catalog";
import type { DownloadSettings } from "../../types/downloads";
import type {
  CustomCollection,
  LibraryEntry,
  ScrobbleSettings,
  SyncProvider,
} from "../../types/library";
import type { StremioAddon, WatchProgress } from "../../types/player";
import type {
  BlockedRequestEntry,
  DiscordRpcSettings,
  PrivacyFilterSettings,
} from "../../types/privacy";
import type { DemoBackupRecord, DemoRuntimeState } from "./state";

export interface DemoBackupSettings {
  tmdb_language?: string;
  doh_settings?: DohSettings;
  privacy_filter_settings?: PrivacyFilterSettings;
  privacy_block_stats?: {
    blocked_total: number;
    recent_blocked: BlockedRequestEntry[];
  };
  discord_rpc_settings?: DiscordRpcSettings;
  stremio_addons?: StremioAddon[];
  watch_progress_v1?: WatchProgress[];
  [key: string]: unknown;
}

export interface DemoBackupSyncState {
  provider: SyncProvider;
  last_synced_at: number;
  last_summary: string;
}

export interface DemoBackupLibrary {
  entries?: LibraryEntry[];
  collections?: CustomCollection[];
  sync_states?: DemoBackupSyncState[];
  scrobble_settings?: ScrobbleSettings;
  [key: string]: unknown;
}

export interface DemoBackupData {
  settings?: DemoBackupSettings;
  library?: DemoBackupLibrary;
  download_settings?: DownloadSettings;
  [key: string]: unknown;
}

export interface DemoBackupEnvelope {
  version: number;
  exportedAt: string;
  sha256?: string;
  data: DemoBackupData;
}

export interface ParsedDemoBackup extends DemoBackupEnvelope {
  legacy: boolean;
}

export function canonicalJson(value: unknown): string {
  return JSON.stringify(sortJsonValue(value));
}

function sortJsonValue(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(sortJsonValue);
  }
  if (value && typeof value === "object") {
    const record = value as Record<string, unknown>;
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(record).sort()) {
      if (record[key] !== undefined) {
        out[key] = sortJsonValue(record[key]);
      }
    }
    return out;
  }
  return value;
}

export async function computeSha256Hex(text: string): Promise<string> {
  const subtle = typeof globalThis !== "undefined" ? globalThis.crypto?.subtle : undefined;
  if (subtle && typeof TextEncoder !== "undefined") {
    const data = new TextEncoder().encode(text);
    const digest = await subtle.digest("SHA-256", data);
    return Array.from(new Uint8Array(digest))
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("");
  }
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (ch + i), 0x85ebca6b) >>> 0;
  }
  return `${h1.toString(16).padStart(8, "0")}${h2.toString(16).padStart(8, "0")}`.repeat(4);
}

function isObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function normalizeLegacyDemoBackup(obj: Record<string, unknown>): DemoBackupData {
  const rawSettings = isObject(obj.settings) ? obj.settings : {};
  const settings: DemoBackupSettings = {};
  if (typeof rawSettings.tmdb_language === "string") {
    settings.tmdb_language = rawSettings.tmdb_language;
  }
  if (isObject(rawSettings.doh)) {
    const doh = rawSettings.doh;
    settings.doh_settings = {
      enabled: Boolean(doh.enabled),
      provider: (typeof doh.provider === "string" ? doh.provider : "cloudflare") as DohSettings["provider"],
      custom_url: typeof doh.custom_url === "string" ? doh.custom_url : "",
    };
  }
  if (isObject(rawSettings.privacy)) {
    const privacy = rawSettings.privacy;
    settings.privacy_filter_settings = {
      enabled: Boolean(privacy.enabled),
      custom_blocked_domains: Array.isArray(privacy.custom_domains)
        ? privacy.custom_domains.filter((d): d is string => typeof d === "string")
        : [],
    };
  }
  if (isObject(rawSettings.discord)) {
    const discord = rawSettings.discord;
    settings.discord_rpc_settings = {
      enabled: Boolean(discord.enabled),
      client_id:
        typeof discord.client_id === "string" ? discord.client_id : "1522558650076627076",
      show_timestamps: Boolean(discord.show_timestamps),
    };
  }
  const data: DemoBackupData = {
    settings,
    library: {
      entries: Array.isArray(obj.library_entries)
        ? (obj.library_entries as LibraryEntry[])
        : [],
      collections: Array.isArray(obj.collections)
        ? (obj.collections as CustomCollection[])
        : [],
      sync_states: [],
    },
  };
  if (isObject(obj.download_settings)) {
    data.download_settings = obj.download_settings as unknown as DownloadSettings;
  }
  return data;
}

function validateBackupData(raw: unknown): DemoBackupData {
  if (!isObject(raw)) {
    throw new Error("Backup data payload must be a JSON object.");
  }
  if (raw.settings !== undefined) {
    if (!isObject(raw.settings)) {
      throw new Error("Backup settings payload must be a JSON object.");
    }
    if (Object.keys(raw.settings).some((k) => !k.trim())) {
      throw new Error("Backup settings contains an empty key.");
    }
    if (raw.settings.doh_settings === null) {
      throw new Error("Backup contains null doh_settings.");
    }
    if (raw.settings.discord_rpc_settings === null) {
      throw new Error("Backup contains null discord_rpc_settings.");
    }
    if (
      raw.settings.watch_progress_v1 !== undefined &&
      !Array.isArray(raw.settings.watch_progress_v1)
    ) {
      throw new Error("Backup watch_progress_v1 must be an array.");
    }
    if (
      raw.settings.stremio_addons !== undefined &&
      !Array.isArray(raw.settings.stremio_addons)
    ) {
      throw new Error("Backup stremio_addons must be an array.");
    }
  }
  if (raw.library !== undefined) {
    if (!isObject(raw.library)) {
      throw new Error("Backup library payload must be a JSON object.");
    }
    if (raw.library.entries !== undefined && !Array.isArray(raw.library.entries)) {
      throw new Error("Backup library entries must be an array.");
    }
    if (
      raw.library.collections !== undefined &&
      !Array.isArray(raw.library.collections)
    ) {
      throw new Error("Backup library collections must be an array.");
    }
  }
  if (raw.download_settings !== undefined && !isObject(raw.download_settings)) {
    throw new Error("Backup download_settings must be a JSON object.");
  }
  return raw as DemoBackupData;
}

export function parseDemoBackup(backupJson: string): ParsedDemoBackup {
  let parsed: unknown;
  try {
    parsed = JSON.parse(backupJson);
  } catch {
    throw new Error("Invalid backup JSON syntax.");
  }
  if (!isObject(parsed)) {
    throw new Error("Backup JSON must be an object.");
  }
  const version = parsed.version;
  if (typeof version !== "number" || !Number.isInteger(version) || ![1, 2].includes(version)) {
    throw new Error("Backup version is missing or unsupported.");
  }
  const hasData = Object.prototype.hasOwnProperty.call(parsed, "data");
  if (!hasData) {
    if (version !== 1) {
      throw new Error("Backup envelope missing data payload.");
    }
    return {
      version: 1,
      exportedAt: typeof parsed.exported_at === "string" ? parsed.exported_at : "",
      data: normalizeLegacyDemoBackup(parsed),
      legacy: true,
    };
  }
  const exportedAt = typeof parsed.exportedAt === "string" ? parsed.exportedAt : "";
  const sha256 = parsed.sha256;
  if (sha256 !== undefined && typeof sha256 !== "string") {
    throw new Error("Backup sha256 must be a string.");
  }
  if (version === 2 && (typeof sha256 !== "string" || !sha256.trim())) {
    throw new Error("v2 backup envelope is missing required sha256 checksum.");
  }
  return {
    version,
    exportedAt,
    ...(typeof sha256 === "string" ? { sha256 } : {}),
    data: validateBackupData(parsed.data),
    legacy: false,
  };
}

export async function verifyDemoBackupChecksum(parsed: ParsedDemoBackup): Promise<boolean> {
  if (!parsed.sha256) {
    return false;
  }
  const expected = await computeSha256Hex(canonicalJson(parsed.data));
  return parsed.sha256 === expected;
}

export async function buildDemoBackupRecord(
  demoState: DemoRuntimeState,
  prefix = "streambert-backup",
): Promise<{
  exportResult: AppBackupExport;
  record: DemoBackupRecord;
}> {
  const exportedAt = new Date().toISOString();
  const watchProgress = Object.values(demoState.watchProgress)
    .map((entry) => ({
      ...entry,
      poster_path: entry.poster_path ?? null,
      backdrop_path: entry.backdrop_path ?? null,
      episode_name: entry.episode_name ?? null,
    }))
    .sort((a, b) => a.key.localeCompare(b.key));
  const settings: DemoBackupSettings = {
    tmdb_language: demoState.tmdbLanguage,
    doh_settings: { ...demoState.doh },
    privacy_filter_settings: {
      enabled: demoState.privacyStats.enabled,
      custom_blocked_domains: [...demoState.privacyStats.custom_domains],
    },
    privacy_block_stats: {
      blocked_total: demoState.privacyStats.blocked_total,
      recent_blocked: demoState.privacyStats.recent_blocked.map((entry) => ({ ...entry })),
    },
    discord_rpc_settings: {
      enabled: demoState.discordStatus.enabled,
      client_id: demoState.discordStatus.client_id,
      show_timestamps: demoState.discordStatus.show_timestamps,
    },
  };
  if (demoState.addons.length > 0) {
    settings.stremio_addons = demoState.addons.map((addon) => ({
      ...addon,
      types: [...addon.types],
    }));
  }
  if (watchProgress.length > 0) {
    settings.watch_progress_v1 = watchProgress;
  }
  const library: DemoBackupLibrary = {
    entries: demoState.libraryEntries.map((entry) => ({
      ...entry,
      genres: [...entry.genres],
    })),
    collections: demoState.collections.map((collection) => ({
      ...collection,
      entry_ids: [...collection.entry_ids],
    })),
    sync_states: demoState.syncStatuses
      .filter(
        (status): status is typeof status & { last_synced_at: number; last_summary: string } =>
          status.last_synced_at !== null && status.last_summary !== null,
      )
      .map((status) => ({
        provider: status.provider,
        last_synced_at: status.last_synced_at,
        last_summary: status.last_summary,
      })),
    scrobble_settings: { ...demoState.scrobbleSettings },
  };
  const data: DemoBackupData = {
    settings,
    library,
    download_settings: { ...demoState.downloadSettings },
  };
  const sha256 = await computeSha256Hex(canonicalJson(data));
  const envelope: DemoBackupEnvelope = { version: 2, exportedAt, sha256, data };
  const backupJson = JSON.stringify(envelope, null, 2);
  const stamp = exportedAt.replace(/[:.]/g, "-");
  const fileName = `${prefix}-${stamp}.json`;
  const savedPath = `demo://backups/${fileName}`;
  const record: DemoBackupRecord = {
    file_name: fileName,
    size_bytes: backupJson.length,
    modified_at: exportedAt,
    backup_json: backupJson,
  };
  return {
    record,
    exportResult: {
      backup_json: backupJson,
      saved_path: savedPath,
      file_name: fileName,
      settings_count: Object.keys(settings).length,
      library_entries_count: library.entries?.length ?? 0,
      collections_count: library.collections?.length ?? 0,
      sha256,
    },
  };
}
