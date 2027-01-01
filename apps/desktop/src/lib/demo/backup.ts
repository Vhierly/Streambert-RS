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

function validateStringArray(value: unknown, label: string): void {
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string")) {
    throw new Error(`Backup ${label} must be an array of strings.`);
  }
}

function validateBackupData(raw: unknown): DemoBackupData {
  if (!isObject(raw)) {
    throw new Error("Backup data payload must be a JSON object.");
  }
  if (raw.settings !== undefined) {
    if (!isObject(raw.settings)) {
      throw new Error("Backup settings payload must be a JSON object.");
    }
    const settings = raw.settings;
    if (Object.keys(settings).some((k) => !k.trim())) {
      throw new Error("Backup settings contains an empty key.");
    }
    if (settings.doh_settings === null) {
      throw new Error("Backup contains null doh_settings.");
    }
    if (settings.doh_settings !== undefined) {
      if (!isObject(settings.doh_settings)) {
        throw new Error("Backup doh_settings must be a JSON object.");
      }
      if (
        typeof settings.doh_settings.provider !== "string" ||
        typeof settings.doh_settings.enabled !== "boolean"
      ) {
        throw new Error("Backup doh_settings is missing required fields.");
      }
    }
    if (settings.discord_rpc_settings === null) {
      throw new Error("Backup contains null discord_rpc_settings.");
    }
    if (settings.discord_rpc_settings !== undefined) {
      if (!isObject(settings.discord_rpc_settings)) {
        throw new Error("Backup discord_rpc_settings must be a JSON object.");
      }
      if (
        typeof settings.discord_rpc_settings.enabled !== "boolean" ||
        (settings.discord_rpc_settings.client_id !== undefined &&
          typeof settings.discord_rpc_settings.client_id !== "string")
      ) {
        throw new Error("Backup discord_rpc_settings is malformed.");
      }
    }
    if (settings.privacy_filter_settings !== undefined) {
      if (!isObject(settings.privacy_filter_settings)) {
        throw new Error("Backup privacy_filter_settings must be a JSON object.");
      }
      if (settings.privacy_filter_settings.custom_blocked_domains !== undefined) {
        validateStringArray(
          settings.privacy_filter_settings.custom_blocked_domains,
          "privacy_filter_settings.custom_blocked_domains",
        );
      }
    }
    if (settings.privacy_block_stats !== undefined) {
      if (!isObject(settings.privacy_block_stats)) {
        throw new Error("Backup privacy_block_stats must be a JSON object.");
      }
      const stats = settings.privacy_block_stats;
      if (typeof stats.blocked_total !== "number" || !Number.isFinite(stats.blocked_total)) {
        throw new Error("Backup privacy_block_stats.blocked_total must be a number.");
      }
      if (stats.recent_blocked !== undefined) {
        if (!Array.isArray(stats.recent_blocked)) {
          throw new Error("Backup privacy_block_stats.recent_blocked must be an array.");
        }
        stats.recent_blocked.forEach((entry, idx) => {
          if (
            !isObject(entry) ||
            typeof entry.domain !== "string" ||
            typeof entry.reason !== "string" ||
            typeof entry.blocked_at !== "number"
          ) {
            throw new Error(
              `Backup privacy_block_stats.recent_blocked[${idx}] is malformed.`,
            );
          }
        });
      }
    }
    if (settings.watch_progress_v1 !== undefined) {
      if (!Array.isArray(settings.watch_progress_v1)) {
        throw new Error("Backup watch_progress_v1 must be an array.");
      }
      settings.watch_progress_v1.forEach((entry, idx) => {
        if (!isObject(entry)) {
          throw new Error(`Backup watch_progress_v1[${idx}] must be a JSON object.`);
        }
        if (
          typeof entry.key !== "string" ||
          !entry.key.trim() ||
          typeof entry.position_secs !== "number" ||
          !Number.isFinite(entry.position_secs) ||
          typeof entry.duration_secs !== "number" ||
          !Number.isFinite(entry.duration_secs) ||
          typeof entry.updated_at !== "number" ||
          !Number.isFinite(entry.updated_at)
        ) {
          throw new Error(`Backup watch_progress_v1[${idx}] is malformed.`);
        }
      });
    }
    if (settings.stremio_addons !== undefined) {
      if (!Array.isArray(settings.stremio_addons)) {
        throw new Error("Backup stremio_addons must be an array.");
      }
      settings.stremio_addons.forEach((addon, idx) => {
        if (!isObject(addon)) {
          throw new Error(`Backup stremio_addons[${idx}] must be a JSON object.`);
        }
        if (
          typeof addon.id !== "string" ||
          !addon.id.trim() ||
          typeof addon.name !== "string"
        ) {
          throw new Error(`Backup stremio_addons[${idx}] is missing id or name.`);
        }
        if (addon.types !== undefined) {
          validateStringArray(addon.types, `stremio_addons[${idx}].types`);
        }
      });
    }
  }
  if (raw.library !== undefined) {
    if (!isObject(raw.library)) {
      throw new Error("Backup library payload must be a JSON object.");
    }
    const library = raw.library;
    if (library.entries !== undefined) {
      if (!Array.isArray(library.entries)) {
        throw new Error("Backup library entries must be an array.");
      }
      library.entries.forEach((entry, idx) => {
        if (!isObject(entry)) {
          throw new Error(`Backup library entries[${idx}] must be a JSON object.`);
        }
        if (
          typeof entry.id !== "string" ||
          !entry.id.trim() ||
          typeof entry.title !== "string"
        ) {
          throw new Error(`Backup library entries[${idx}] is missing id or title.`);
        }
        if (entry.genres !== undefined) {
          validateStringArray(entry.genres, `library entries[${idx}].genres`);
        }
      });
    }
    if (library.collections !== undefined) {
      if (!Array.isArray(library.collections)) {
        throw new Error("Backup library collections must be an array.");
      }
      library.collections.forEach((collection, idx) => {
        if (!isObject(collection)) {
          throw new Error(`Backup library collections[${idx}] must be a JSON object.`);
        }
        if (
          typeof collection.id !== "string" ||
          !collection.id.trim() ||
          typeof collection.name !== "string"
        ) {
          throw new Error(`Backup library collections[${idx}] is missing id or name.`);
        }
        if (
          !Array.isArray(collection.entry_ids) ||
          collection.entry_ids.some((id) => typeof id !== "string")
        ) {
          throw new Error(
            `Backup library collections[${idx}].entry_ids must be an array of strings.`,
          );
        }
      });
    }
    if (library.sync_states !== undefined) {
      if (!Array.isArray(library.sync_states)) {
        throw new Error("Backup library sync_states must be an array.");
      }
      library.sync_states.forEach((sync, idx) => {
        if (
          !isObject(sync) ||
          typeof sync.provider !== "string" ||
          typeof sync.last_synced_at !== "number" ||
          typeof sync.last_summary !== "string"
        ) {
          throw new Error(`Backup library sync_states[${idx}] is malformed.`);
        }
      });
    }
    if (library.scrobble_settings !== undefined && !isObject(library.scrobble_settings)) {
      throw new Error("Backup library scrobble_settings must be a JSON object.");
    }
  }
  if (raw.download_settings !== undefined) {
    if (!isObject(raw.download_settings)) {
      throw new Error("Backup download_settings must be a JSON object.");
    }
    const download = raw.download_settings;
    if (
      typeof download.download_dir !== "string" ||
      typeof download.max_concurrent !== "number" ||
      !Number.isFinite(download.max_concurrent) ||
      typeof download.disk_quota_mb !== "number" ||
      !Number.isFinite(download.disk_quota_mb) ||
      (download.speed_limit_kbps !== undefined &&
        download.speed_limit_kbps !== null &&
        typeof download.speed_limit_kbps !== "number") ||
      typeof download.auto_resume_on_startup !== "boolean"
    ) {
      throw new Error("Backup download_settings is malformed.");
    }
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
      data: validateBackupData(normalizeLegacyDemoBackup(parsed)),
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
    size_bytes: new TextEncoder().encode(backupJson).length,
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
