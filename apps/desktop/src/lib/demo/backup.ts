import type { AppBackupExport } from "../../types/backup";
import type { DohSettings } from "../../types/catalog";
import type { DownloadSettings } from "../../types/downloads";
import type { CustomCollection, LibraryEntry } from "../../types/library";
import type { DemoBackupRecord, DemoRuntimeState } from "./state";

export interface DemoBackupPayload {
  version: number;
  exported_at: string;
  sha256: string;
  settings: {
    tmdb_language: string;
    doh: DohSettings;
    privacy: {
      enabled: boolean;
      custom_domains: string[];
    };
    discord: {
      enabled: boolean;
      client_id: string;
      show_timestamps: boolean;
    };
  };
  download_settings?: DownloadSettings;
  library_entries: LibraryEntry[];
  collections: CustomCollection[];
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

export function parseDemoBackup(
  backupJson: string,
): Omit<DemoBackupPayload, "sha256"> & { sha256?: string } {
  let parsed: unknown;
  try {
    parsed = JSON.parse(backupJson);
  } catch {
    throw new Error("Invalid backup JSON syntax.");
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("Backup JSON must be an object.");
  }
  const obj = parsed as Record<string, unknown>;
  if (typeof obj.version !== "number" || obj.version < 1) {
    throw new Error("Backup version is missing or unsupported.");
  }
  if (typeof obj.exported_at !== "string" || !obj.exported_at.trim()) {
    throw new Error("Backup exported_at timestamp is missing.");
  }
  if (!obj.settings || typeof obj.settings !== "object") {
    throw new Error("Backup settings object is missing.");
  }
  if (!Array.isArray(obj.library_entries) || !Array.isArray(obj.collections)) {
    throw new Error("Backup library_entries or collections array is invalid.");
  }
  return obj as unknown as Omit<DemoBackupPayload, "sha256"> & { sha256?: string };
}

export async function buildDemoBackupRecord(
  demoState: DemoRuntimeState,
  prefix = "streambert-backup",
): Promise<{
  exportResult: AppBackupExport;
  record: DemoBackupRecord;
}> {
  const exportedAt = new Date().toISOString();
  const body = {
    version: 1,
    exported_at: exportedAt,
    settings: {
      tmdb_language: demoState.tmdbLanguage,
      doh: { ...demoState.doh },
      privacy: {
        enabled: demoState.privacyStats.enabled,
        custom_domains: [...demoState.privacyStats.custom_domains],
      },
      discord: {
        enabled: demoState.discordStatus.enabled,
        client_id: demoState.discordStatus.client_id,
        show_timestamps: demoState.discordStatus.show_timestamps,
      },
    },
    download_settings: { ...demoState.downloadSettings },
    library_entries: demoState.libraryEntries.map((e) => ({ ...e, genres: [...e.genres] })),
    collections: demoState.collections.map((c) => ({ ...c, entry_ids: [...c.entry_ids] })),
  };
  const sha256 = await computeSha256Hex(JSON.stringify(body));
  const payload: DemoBackupPayload = { ...body, sha256 };
  const backupJson = JSON.stringify(payload, null, 2);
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
      settings_count: 4,
      library_entries_count: body.library_entries.length,
      collections_count: body.collections.length,
      sha256,
    },
  };
}
