// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_NOTIFICATION_PREFERENCES,
  NOTIFICATION_PREFS_STORAGE_KEY,
  detectDownloadTransitions,
  formatDownloadNotification,
  formatNewEpisodesNotification,
  loadNotificationPreferences,
  resetNotificationPreferences,
  sanitizeNotificationPreferences,
  saveNotificationPreferences,
  sendDesktopNotification,
} from "./notifications";
import type { DownloadJob, DownloadStatus } from "@/types/downloads";

const {
  isPermissionGrantedMock,
  requestPermissionMock,
  sendNotificationMock,
  isMinimizedMock,
  isFocusedMock,
} = vi.hoisted(() => ({
  isPermissionGrantedMock: vi.fn(),
  requestPermissionMock: vi.fn(),
  sendNotificationMock: vi.fn(),
  isMinimizedMock: vi.fn(),
  isFocusedMock: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-notification", () => ({
  isPermissionGranted: isPermissionGrantedMock,
  requestPermission: requestPermissionMock,
  sendNotification: sendNotificationMock,
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isMinimized: isMinimizedMock,
    isFocused: isFocusedMock,
    minimize: vi.fn().mockResolvedValue(undefined),
  }),
}));

function makeJob(id: string, status: DownloadStatus, extra: Partial<DownloadJob> = {}): DownloadJob {
  return {
    id,
    title: extra.title ?? `Job ${id}`,
    url: `https://cdn.example.invalid/${id}.mp4`,
    referer: null,
    kind: "http",
    status,
    media_kind: "Movie",
    tmdb_id: 1,
    season: null,
    episode: null,
    file_idx: null,
    poster_path: null,
    output_path: `C:/DL/${id}.mp4`,
    bytes_downloaded: 0,
    total_bytes: 1024,
    segments_done: 0,
    segments_total: null,
    peers: 0,
    speed_bps: 0,
    retries: 0,
    error_message: null,
    created_at: 10,
    updated_at: 10,
    ...extra,
  };
}

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.get(key) ?? null;
    },
    key(index: number) {
      return Array.from(map.keys())[index] ?? null;
    },
    removeItem(key: string) {
      map.delete(key);
    },
    setItem(key: string, value: string) {
      map.set(key, String(value));
    },
  };
}

describe("notifications preferences, transitions, and native dispatch", () => {
  let mockStorage: Storage;
  let originalStorageDescriptor: PropertyDescriptor | undefined;

  beforeEach(() => {
    originalStorageDescriptor = Object.getOwnPropertyDescriptor(window, "localStorage");
    mockStorage = createMemoryStorage();
    Object.defineProperty(window, "localStorage", {
      value: mockStorage,
      configurable: true,
    });
    resetNotificationPreferences();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    isPermissionGrantedMock.mockReset();
    requestPermissionMock.mockReset();
    sendNotificationMock.mockReset();
    isMinimizedMock.mockReset().mockResolvedValue(false);
    isFocusedMock.mockReset().mockResolvedValue(false);
  });

  afterEach(() => {
    vi.restoreAllMocks();
    if (originalStorageDescriptor) {
      Object.defineProperty(window, "localStorage", originalStorageDescriptor);
    }
    resetNotificationPreferences();
  });

  it("loads defaults, sanitizes corrupt data, and persists notification preferences", () => {
    expect(loadNotificationPreferences()).toEqual(DEFAULT_NOTIFICATION_PREFERENCES);

    expect(sanitizeNotificationPreferences(null)).toEqual(DEFAULT_NOTIFICATION_PREFERENCES);
    expect(
      sanitizeNotificationPreferences({
        desktopEnabled: false,
        downloadAlerts: "nope",
        newEpisodeAlerts: false,
      }),
    ).toEqual({
      desktopEnabled: false,
      downloadAlerts: true,
      newEpisodeAlerts: false,
    });

    const saved = saveNotificationPreferences({
      desktopEnabled: true,
      downloadAlerts: false,
      newEpisodeAlerts: true,
    });
    expect(saved).toEqual({
      desktopEnabled: true,
      downloadAlerts: false,
      newEpisodeAlerts: true,
    });
    expect(JSON.parse(window.localStorage.getItem(NOTIFICATION_PREFS_STORAGE_KEY)!)).toEqual(saved);

    window.localStorage.setItem(NOTIFICATION_PREFS_STORAGE_KEY, "{broken json");
    expect(loadNotificationPreferences()).toEqual(saved);
  });

  it("detects only queued/downloading -> completed/failed transitions without re-firing", () => {
    const initialJobs = [
      makeJob("dl-1", "downloading"),
      makeJob("dl-2", "queued"),
      makeJob("done-old", "completed"),
      makeJob("fail-old", "failed", { error_message: "404" }),
    ];

    const first = detectDownloadTransitions(null, initialJobs);
    expect(first.transitions).toHaveLength(0);

    const second = detectDownloadTransitions(first.nextStatuses, [
      makeJob("dl-1", "completed"),
      makeJob("dl-2", "paused"),
      makeJob("done-old", "completed"),
      makeJob("fail-old", "failed", { error_message: "404" }),
      makeJob("restored-done", "completed"),
    ]);
    expect(second.transitions.map((t) => [t.job.id, t.kind])).toEqual([["dl-1", "completed"]]);

    // Repeating same completed snapshot must not re-fire.
    const third = detectDownloadTransitions(second.nextStatuses, [
      makeJob("dl-1", "completed"),
      makeJob("dl-2", "cancelled"),
    ]);
    expect(third.transitions).toHaveLength(0);

    // Retrying a failed job -> queued -> failed emits again.
    const fourth = detectDownloadTransitions(third.nextStatuses, [
      makeJob("dl-retried", "queued"),
    ]);
    expect(fourth.transitions).toHaveLength(0);
    const fifth = detectDownloadTransitions(fourth.nextStatuses, [
      makeJob("dl-retried", "failed", { error_message: "network timeout" }),
    ]);
    expect(fifth.transitions.map((t) => [t.job.id, t.kind])).toEqual([["dl-retried", "failed"]]);
  });

  it("formats download and new episode notification copy cleanly", () => {
    const ep = makeJob("ep-1", "completed", {
      title: "Frieren",
      media_kind: "Tv",
      season: 1,
      episode: 5,
    });
    expect(formatDownloadNotification({ job: ep, kind: "completed" })).toEqual({
      title: "Download complete",
      body: "Frieren S01E05 is ready to watch offline.",
    });

    const failed = makeJob("f-1", "failed", {
      title: "Dune",
      error_message: "  connection   reset by peer  ",
    });
    expect(formatDownloadNotification({ job: failed, kind: "failed" })).toEqual({
      title: "Download failed",
      body: "Dune failed: connection reset by peer",
    });

    expect(formatNewEpisodesNotification([])).toBeNull();
    expect(
      formatNewEpisodesNotification([
        {
          tmdb_id: 1,
          title: "Severance",
          poster_path: null,
          backdrop_path: null,
          season_number: 2,
          episode_number: 4,
          episode_name: "Woe's Hollow",
          air_date: "2026-12-01",
          next_air_date: null,
        },
      ]),
    ).toEqual({
      title: "New episode available",
      body: "Severance S02E04 — Woe's Hollow",
    });
  });

  it("gates native OS notifications by runtime, preferences, focus, and permission", async () => {
    // Non-Tauri runtime: never fires.
    await expect(
      sendDesktopNotification({
        title: "Test",
        body: "Body",
        category: "downloads",
        force: true,
      }),
    ).resolves.toBe(false);
    expect(sendNotificationMock).not.toHaveBeenCalled();

    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    isFocusedMock.mockResolvedValue(true);
    isPermissionGrantedMock.mockResolvedValue(true);

    // Focused window suppresses non-forced alerts.
    await expect(
      sendDesktopNotification({ title: "Done", body: "Ready", category: "downloads" }),
    ).resolves.toBe(false);
    expect(sendNotificationMock).not.toHaveBeenCalled();

    // Unfocused window fires and requests permission when needed.
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    isPermissionGrantedMock.mockResolvedValueOnce(false);
    requestPermissionMock.mockResolvedValueOnce("granted");

    await expect(
      sendDesktopNotification({ title: "Done", body: "Ready", category: "downloads" }),
    ).resolves.toBe(true);
    expect(requestPermissionMock).toHaveBeenCalledTimes(1);
    expect(sendNotificationMock).toHaveBeenCalledWith({ title: "Done", body: "Ready" });

    // Disabled download alerts suppresses downloads category.
    saveNotificationPreferences({
      desktopEnabled: true,
      downloadAlerts: false,
      newEpisodeAlerts: true,
    });
    await expect(
      sendDesktopNotification({ title: "Done", body: "Ready", category: "downloads" }),
    ).resolves.toBe(false);

    // Disabled master toggle suppresses all non-forced notifications.
    saveNotificationPreferences({
      desktopEnabled: false,
      downloadAlerts: true,
      newEpisodeAlerts: true,
    });
    await expect(
      sendDesktopNotification({ title: "Ep", body: "Out", category: "newEpisodes" }),
    ).resolves.toBe(false);
    expect(sendNotificationMock).toHaveBeenCalledTimes(1);
  });
});
