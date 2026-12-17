import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";
import type { NewEpisodeAlert } from "@/types/catalog";
import type { DownloadJob, DownloadStatus } from "@/types/downloads";
import { isTauriRuntime } from "./ipc";

export const NOTIFICATION_PREFS_STORAGE_KEY = "streambert_notification_prefs_v1";
export const NOTIFICATION_PREFS_EVENT_NAME = "streambert:notification-prefs-changed";

export interface NotificationPreferences {
  desktopEnabled: boolean;
  downloadAlerts: boolean;
  newEpisodeAlerts: boolean;
}

export const DEFAULT_NOTIFICATION_PREFERENCES: NotificationPreferences = {
  desktopEnabled: true,
  downloadAlerts: true,
  newEpisodeAlerts: true,
};

let memoryNotificationPreferences: NotificationPreferences = {
  ...DEFAULT_NOTIFICATION_PREFERENCES,
};

export function sanitizeNotificationPreferences(raw: unknown): NotificationPreferences {
  if (!raw || typeof raw !== "object") {
    return { ...DEFAULT_NOTIFICATION_PREFERENCES };
  }
  const obj = raw as Record<string, unknown>;
  return {
    desktopEnabled:
      typeof obj.desktopEnabled === "boolean"
        ? obj.desktopEnabled
        : DEFAULT_NOTIFICATION_PREFERENCES.desktopEnabled,
    downloadAlerts:
      typeof obj.downloadAlerts === "boolean"
        ? obj.downloadAlerts
        : DEFAULT_NOTIFICATION_PREFERENCES.downloadAlerts,
    newEpisodeAlerts:
      typeof obj.newEpisodeAlerts === "boolean"
        ? obj.newEpisodeAlerts
        : DEFAULT_NOTIFICATION_PREFERENCES.newEpisodeAlerts,
  };
}

export function loadNotificationPreferences(): NotificationPreferences {
  try {
    const ls = typeof window !== "undefined" ? window.localStorage : undefined;
    const raw = ls?.getItem(NOTIFICATION_PREFS_STORAGE_KEY);
    if (raw === undefined || raw === null) {
      return { ...memoryNotificationPreferences };
    }
    const parsed: unknown = JSON.parse(raw);
    const clean = sanitizeNotificationPreferences(parsed);
    memoryNotificationPreferences = clean;
    return { ...clean };
  } catch {
    return { ...memoryNotificationPreferences };
  }
}

export function saveNotificationPreferences(
  prefs: NotificationPreferences,
): NotificationPreferences {
  const clean = sanitizeNotificationPreferences(prefs);
  memoryNotificationPreferences = clean;
  try {
    const ls = typeof window !== "undefined" ? window.localStorage : undefined;
    ls?.setItem(NOTIFICATION_PREFS_STORAGE_KEY, JSON.stringify(clean));
  } catch {
    // Ignore storage errors in restricted environments.
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(new CustomEvent(NOTIFICATION_PREFS_EVENT_NAME, { detail: clean }));
  }
  return { ...clean };
}

export function resetNotificationPreferences(): void {
  memoryNotificationPreferences = { ...DEFAULT_NOTIFICATION_PREFERENCES };
  try {
    const ls = typeof window !== "undefined" ? window.localStorage : undefined;
    ls?.removeItem(NOTIFICATION_PREFS_STORAGE_KEY);
  } catch {
    // Ignore storage errors in restricted environments.
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(
      new CustomEvent(NOTIFICATION_PREFS_EVENT_NAME, {
        detail: { ...DEFAULT_NOTIFICATION_PREFERENCES },
      }),
    );
  }
}

export interface DownloadTransition {
  job: DownloadJob;
  kind: "completed" | "failed";
}

export function countActiveDownloads(jobs: DownloadJob[]): number {
  let count = 0;
  for (const job of jobs) {
    if (job.status === "queued" || job.status === "downloading") {
      count += 1;
    }
  }
  return count;
}

export function detectDownloadTransitions(
  prevStatuses: Map<string, DownloadStatus> | null,
  nextJobs: DownloadJob[],
): {
  transitions: DownloadTransition[];
  nextStatuses: Map<string, DownloadStatus>;
} {
  const nextStatuses = new Map<string, DownloadStatus>();
  for (const job of nextJobs) {
    nextStatuses.set(job.id, job.status);
  }

  if (prevStatuses === null) {
    return { transitions: [], nextStatuses };
  }

  const transitions: DownloadTransition[] = [];
  for (const job of nextJobs) {
    const prev = prevStatuses.get(job.id);
    const wasInFlight = prev === "queued" || prev === "downloading";
    if (!wasInFlight) {
      continue;
    }
    if (job.status === "completed") {
      transitions.push({ job, kind: "completed" });
    } else if (job.status === "failed") {
      transitions.push({ job, kind: "failed" });
    }
  }

  return { transitions, nextStatuses };
}

function formatEpisodeTag(job: DownloadJob): string {
  if (job.season !== null && job.episode !== null) {
    return ` S${String(job.season).padStart(2, "0")}E${String(job.episode).padStart(2, "0")}`;
  }
  return "";
}

function clampReason(raw: string | null | undefined): string {
  const normalized = (raw ?? "").replace(/\s+/g, " ").trim();
  if (!normalized) {
    return "";
  }
  if (normalized.length <= 120) {
    return normalized;
  }
  return `${normalized.slice(0, 117)}...`;
}

export function formatDownloadNotification(transition: DownloadTransition): {
  title: string;
  body: string;
} {
  const label = `${transition.job.title}${formatEpisodeTag(transition.job)}`;
  if (transition.kind === "completed") {
    return {
      title: "Download complete",
      body: `${label} is ready to watch offline.`,
    };
  }
  const reason = clampReason(transition.job.error_message);
  return {
    title: "Download failed",
    body: reason ? `${label} failed: ${reason}` : `${label} failed to download.`,
  };
}

export function formatNewEpisodesNotification(alerts: NewEpisodeAlert[]): {
  title: string;
  body: string;
} | null {
  if (alerts.length === 0) {
    return null;
  }
  if (alerts.length === 1) {
    const alert = alerts[0];
    const epTag = `S${String(alert.season_number).padStart(2, "0")}E${String(
      alert.episode_number,
    ).padStart(2, "0")}`;
    return {
      title: "New episode available",
      body: `${alert.title} ${epTag}${alert.episode_name ? ` — ${alert.episode_name}` : ""}`,
    };
  }
  const first = alerts[0];
  return {
    title: `${alerts.length} new episodes available`,
    body: `${first.title} and ${alerts.length - 1} more series have new episodes.`,
  };
}

export async function isWindowUnfocused(): Promise<boolean> {
  if (typeof document !== "undefined") {
    if (document.hidden) {
      return true;
    }
    if (typeof document.hasFocus === "function" && !document.hasFocus()) {
      return true;
    }
  }
  if (!isTauriRuntime()) {
    return false;
  }
  try {
    const win = getCurrentWindow();
    const [minimized, focused] = await Promise.all([
      win.isMinimized().catch(() => false),
      win.isFocused().catch(() => true),
    ]);
    return Boolean(minimized || !focused);
  } catch {
    return false;
  }
}

export async function minimizeMainWindow(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return false;
  }
  try {
    await getCurrentWindow().minimize();
    return true;
  } catch {
    return false;
  }
}

export type DesktopNotificationCategory = "downloads" | "newEpisodes" | "test";

export async function sendDesktopNotification(options: {
  title: string;
  body: string;
  category: DesktopNotificationCategory;
  force?: boolean;
}): Promise<boolean> {
  if (!isTauriRuntime()) {
    return false;
  }
  const prefs = loadNotificationPreferences();
  if (!options.force) {
    if (!prefs.desktopEnabled) {
      return false;
    }
    if (options.category === "downloads" && !prefs.downloadAlerts) {
      return false;
    }
    if (options.category === "newEpisodes" && !prefs.newEpisodeAlerts) {
      return false;
    }
    if (!(await isWindowUnfocused())) {
      return false;
    }
  }

  try {
    let granted = await isPermissionGranted();
    if (!granted) {
      const permission = await requestPermission();
      granted = permission === "granted";
    }
    if (!granted) {
      return false;
    }
    sendNotification({
      title: options.title,
      body: options.body,
    });
    return true;
  } catch {
    return false;
  }
}
