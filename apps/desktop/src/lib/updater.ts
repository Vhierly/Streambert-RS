import { relaunch } from "@tauri-apps/plugin-process";
import { check, type DownloadEvent, type Update } from "@tauri-apps/plugin-updater";
import { isTauriRuntime } from "./ipc";

export const GITHUB_RELEASES_URL = "https://github.com/Vhierly/Streambert-RS/releases";

export type AppUpdateStatus =
  | "idle"
  | "checking"
  | "available"
  | "up-to-date"
  | "downloading"
  | "installing"
  | "ready-to-restart"
  | "unsupported"
  | "error";

export interface AppUpdateInfo {
  version: string;
  currentVersion: string;
  date: string | null;
  body: string | null;
}

export interface AppUpdateProgress {
  downloadedBytes: number;
  totalBytes: number | null;
  percent: number | null;
}

export interface AppUpdateState {
  status: AppUpdateStatus;
  info: AppUpdateInfo | null;
  progress: AppUpdateProgress | null;
  error: string | null;
  lastCheckedAt: string | null;
}

export interface CheckForAppUpdateResult {
  supported: boolean;
  update: Update | null;
  info: AppUpdateInfo | null;
}

function clampMessage(msg: string): string {
  const normalized = msg.replace(/\s+/g, " ").trim();
  if (normalized.length <= 240) {
    return normalized;
  }
  return `${normalized.slice(0, 237)}...`;
}

export function formatUpdaterError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err ?? "");
  const lower = raw.toLowerCase();

  if (
    lower.includes("pubkey") ||
    lower.includes("public key") ||
    lower.includes("minisign") ||
    lower.includes("invalid signature") ||
    lower.includes("signature")
  ) {
    return "Updater signing key is not configured or signature verification failed. You can still download installers from GitHub Releases.";
  }

  if (
    lower.includes("404") ||
    lower.includes("not found") ||
    lower.includes("latest.json") ||
    lower.includes("could not fetch a valid release json") ||
    lower.includes("valid release json")
  ) {
    return "No signed auto-update manifest (latest.json) was found on GitHub Releases yet.";
  }

  if (!raw.trim()) {
    return "Failed to check for updates from GitHub Releases.";
  }

  return clampMessage(raw);
}

export async function checkForAppUpdate(): Promise<CheckForAppUpdateResult> {
  if (!isTauriRuntime()) {
    return {
      supported: false,
      update: null,
      info: null,
    };
  }

  const update = await check();
  if (!update) {
    return {
      supported: true,
      update: null,
      info: null,
    };
  }

  return {
    supported: true,
    update,
    info: {
      version: update.version,
      currentVersion: update.currentVersion,
      date: update.date ?? null,
      body: update.body ?? null,
    },
  };
}

export async function downloadAndInstallUpdate(
  update: Update,
  onProgress?: (progress: AppUpdateProgress, phase: "downloading" | "installing") => void,
): Promise<void> {
  let totalBytes: number | null = null;
  let downloadedBytes = 0;

  await update.downloadAndInstall((event: DownloadEvent) => {
    if (event.event === "Started") {
      totalBytes = event.data.contentLength ?? null;
      downloadedBytes = 0;
      onProgress?.(
        {
          downloadedBytes,
          totalBytes,
          percent: totalBytes && totalBytes > 0 ? 0 : null,
        },
        "downloading",
      );
      return;
    }

    if (event.event === "Progress") {
      downloadedBytes += event.data.chunkLength;
      const percent =
        totalBytes && totalBytes > 0
          ? Math.min(100, Math.max(0, Math.round((downloadedBytes / totalBytes) * 100)))
          : null;
      onProgress?.(
        {
          downloadedBytes,
          totalBytes,
          percent,
        },
        "downloading",
      );
      return;
    }

    if (event.event === "Finished") {
      onProgress?.(
        {
          downloadedBytes,
          totalBytes,
          percent: 100,
        },
        "installing",
      );
    }
  });
}

export async function relaunchApplication(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await relaunch();
}
