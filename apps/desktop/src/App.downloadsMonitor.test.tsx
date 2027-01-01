// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
// Preload the lazy nav routes at module-eval time. First-time Vite transform
// under parallel Vitest workers can outlast Testing Library's 1s findBy timeout.
import "@/pages/ExplorePage";
import "@/pages/LibraryPage";
import "@/pages/DownloadsPage";
import "@/pages/SettingsPage";
import App from "./App";
import { api, resetDemoState } from "./lib/ipc";
import {
  NOTIFICATION_PREFS_STORAGE_KEY,
  resetNotificationPreferences,
} from "./lib/notifications";
import * as updaterModule from "./lib/updater";
import type { BootstrapStatus } from "./types/catalog";
import type { DownloadJob, DownloadQueueSnapshot } from "./types/downloads";

const {
  listenMock,
  isPermissionGrantedMock,
  requestPermissionMock,
  sendNotificationMock,
  minimizeMock,
  isMinimizedMock,
  isFocusedMock,
} = vi.hoisted(() => ({
  listenMock: vi.fn(),
  isPermissionGrantedMock: vi.fn(),
  requestPermissionMock: vi.fn(),
  sendNotificationMock: vi.fn(),
  minimizeMock: vi.fn(),
  isMinimizedMock: vi.fn(),
  isFocusedMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: listenMock,
}));

vi.mock("@tauri-apps/plugin-notification", () => ({
  isPermissionGranted: isPermissionGrantedMock,
  requestPermission: requestPermissionMock,
  sendNotification: sendNotificationMock,
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    minimize: minimizeMock,
    isMinimized: isMinimizedMock,
    isFocused: isFocusedMock,
  }),
}));

function makeJob(id: string, status: DownloadJob["status"], extra: Partial<DownloadJob> = {}): DownloadJob {
  return {
    id,
    title: extra.title ?? `Movie ${id}`,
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
    output_path: `C:/Downloads/${id}.mp4`,
    bytes_downloaded: status === "completed" ? 1024 : 256,
    total_bytes: 1024,
    segments_done: 0,
    segments_total: null,
    peers: 0,
    speed_bps: status === "downloading" ? 500_000 : 0,
    retries: 0,
    error_message: null,
    created_at: 10,
    updated_at: 10,
    ...extra,
  };
}

function makeSnapshot(jobs: DownloadJob[]): DownloadQueueSnapshot {
  return {
    jobs,
    settings: {
      download_dir: "C:/Downloads",
      max_concurrent: 2,
      disk_quota_mb: 0,
      speed_limit_kbps: 0,
      auto_resume_on_startup: false,
    },
    disk_used_bytes: 1024,
    disk_quota_bytes: null,
    tools: {
      ffmpeg_available: true,
      ffmpeg_path: "ffmpeg",
      yt_dlp_available: false,
      yt_dlp_path: null,
    },
  };
}

function mockTauriAppStartup(initialSnapshot: DownloadQueueSnapshot) {
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  const boot: BootstrapStatus = {
    has_tmdb_token: true,
    tmdb_language: "en-US",
    doh: { enabled: false, provider: "cloudflare", custom_url: "" },
    app_version: "0.6.6",
  };
  vi.spyOn(api, "bootstrap").mockResolvedValue(boot);
  vi.spyOn(api, "fetchHomeTrending").mockResolvedValue({
    hero: null,
    trending_all: [],
    trending_movies: [],
    trending_tv: [],
  });
  vi.spyOn(api, "listWatchProgress").mockResolvedValue([]);
  vi.spyOn(api, "checkNewEpisodes").mockResolvedValue([]);
  vi.spyOn(api, "getDownloadsSnapshot").mockResolvedValue(initialSnapshot);
  vi.spyOn(api, "detectExternalPlayers").mockResolvedValue([]);
  vi.spyOn(updaterModule, "checkForAppUpdate").mockResolvedValue({
    supported: false,
    update: null,
    info: null,
  });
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

describe("App global download monitor, notifications, and close guard (#140)", () => {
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
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();

    listenMock.mockReset();
    isPermissionGrantedMock.mockReset().mockResolvedValue(true);
    requestPermissionMock.mockReset().mockResolvedValue("granted");
    sendNotificationMock.mockReset();
    minimizeMock.mockReset().mockResolvedValue(undefined);
    isMinimizedMock.mockReset().mockResolvedValue(false);
    isFocusedMock.mockReset().mockResolvedValue(false);
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    if (originalStorageDescriptor) {
      Object.defineProperty(window, "localStorage", originalStorageDescriptor);
    }
    resetNotificationPreferences();
  });

  it("updates navbar Downloads badge in real time on Home and fires toast + OS notification on completion/failure", async () => {
    const handlers = new Map<string, (event: { payload: unknown }) => void>();
    const unlistenDownloadSpy = vi.fn();
    const unlistenCloseSpy = vi.fn();

    listenMock.mockImplementation(async (eventName: string, cb: (e: { payload: unknown }) => void) => {
      handlers.set(eventName, cb);
      return eventName === "downloads://snapshot" ? unlistenDownloadSpy : unlistenCloseSpy;
    });

    const initialJob = makeJob("dl-1", "downloading", { title: "Dune: Part Two" });
    const failingJob = makeJob("dl-2", "queued", { title: "Blade Runner 2049" });
    mockTauriAppStartup(makeSnapshot([initialJob, failingJob]));
    vi.spyOn(document, "hasFocus").mockReturnValue(false);

    const { unmount } = render(<App />);

    const downloadsNavBtn = await screen.findByRole("button", { name: /^Downloads/i });
    await waitFor(() => {
      expect(within(downloadsNavBtn).getByText("2")).toBeInTheDocument();
    });
    expect(listenMock).toHaveBeenCalledWith("downloads://snapshot", expect.any(Function));
    expect(listenMock).toHaveBeenCalledWith("app://close-confirm-requested", expect.any(Function));

    // Emit completion while still on Home page.
    await act(async () => {
      handlers.get("downloads://snapshot")?.({
        payload: makeSnapshot([
          makeJob("dl-1", "completed", { title: "Dune: Part Two" }),
          failingJob,
        ]),
      });
    });

    await waitFor(() => {
      expect(within(downloadsNavBtn).getByText("1")).toBeInTheDocument();
    });
    expect(await screen.findByText("Download complete")).toBeInTheDocument();
    expect(screen.getByText(/Dune: Part Two is ready to watch offline\./i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Play Offline/i })).toBeInTheDocument();
    expect(sendNotificationMock).toHaveBeenCalledWith({
      title: "Download complete",
      body: "Dune: Part Two is ready to watch offline.",
    });

    // Clicking View Downloads navigates to Downloads and does NOT register a duplicate downloads://snapshot listener.
    fireEvent.click(screen.getByRole("button", { name: "View Downloads" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Downloads" }),
    ).toBeInTheDocument();
    const snapshotListenerRegistrations = listenMock.mock.calls.filter(
      ([ev]) => ev === "downloads://snapshot",
    ).length;
    expect(snapshotListenerRegistrations).toBe(1);
    expect(screen.queryByText("Download complete")).not.toBeInTheDocument();

    // Emit failure transition.
    await act(async () => {
      handlers.get("downloads://snapshot")?.({
        payload: makeSnapshot([
          makeJob("dl-1", "completed", { title: "Dune: Part Two" }),
          makeJob("dl-2", "failed", {
            title: "Blade Runner 2049",
            error_message: "upstream 503",
          }),
        ]),
      });
    });

    expect(await screen.findByText("Download failed")).toBeInTheDocument();
    expect(screen.getByText(/Blade Runner 2049 failed: upstream 503/i)).toBeInTheDocument();
    expect(within(downloadsNavBtn).queryByText("1")).not.toBeInTheDocument();
    expect(sendNotificationMock).toHaveBeenCalledWith({
      title: "Download failed",
      body: "Blade Runner 2049 failed: upstream 503",
    });

    unmount();
    expect(unlistenDownloadSpy).toHaveBeenCalledTimes(1);
    expect(unlistenCloseSpy).toHaveBeenCalledTimes(1);
  });

  it("handles active-download close confirmation actions (Keep Downloading, Minimize, Pause & Quit)", async () => {
    const handlers = new Map<string, (event: { payload: unknown }) => void>();
    listenMock.mockImplementation(async (eventName: string, cb: (e: { payload: unknown }) => void) => {
      handlers.set(eventName, cb);
      return vi.fn();
    });

    mockTauriAppStartup(makeSnapshot([makeJob("dl-1", "downloading")]));
    const confirmExitSpy = vi.spyOn(api, "confirmAppExit").mockResolvedValue(undefined);

    render(<App />);
    await waitFor(() => {
      expect(handlers.has("app://close-confirm-requested")).toBe(true);
    });

    await act(async () => {
      handlers.get("app://close-confirm-requested")?.({ payload: { active_count: 1 } });
    });

    const dialog = await screen.findByRole("dialog", { name: /Active downloads in progress/i });
    expect(within(dialog).getByText(/1 download is still in progress\./i)).toBeInTheDocument();

    // 1. Keep Downloading dismisses dialog without exiting.
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep Downloading" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: /Active downloads in progress/i })).not.toBeInTheDocument();
    });
    expect(confirmExitSpy).not.toHaveBeenCalled();

    // 2. Minimize to Background closes dialog and minimizes window.
    await act(async () => {
      handlers.get("app://close-confirm-requested")?.({ payload: { active_count: 1 } });
    });
    const dialog2 = await screen.findByRole("dialog", { name: /Active downloads in progress/i });
    fireEvent.click(within(dialog2).getByRole("button", { name: /Minimize to Background/i }));
    await waitFor(() => {
      expect(minimizeMock).toHaveBeenCalledTimes(1);
    });

    // 3. Pause & Quit calls confirmAppExit(true).
    await act(async () => {
      handlers.get("app://close-confirm-requested")?.({ payload: { active_count: 1 } });
    });
    const dialog3 = await screen.findByRole("dialog", { name: /Active downloads in progress/i });
    fireEvent.click(within(dialog3).getByRole("button", { name: /Pause & Quit/i }));
    await waitFor(() => {
      expect(confirmExitSpy).toHaveBeenCalledWith(true);
    });
  });

  it("persists Desktop Notification settings in Settings and suppresses native OS notifications when disabled", async () => {
    const handlers = new Map<string, (event: { payload: unknown }) => void>();
    listenMock.mockImplementation(async (eventName: string, cb: (e: { payload: unknown }) => void) => {
      handlers.set(eventName, cb);
      return vi.fn();
    });

    mockTauriAppStartup(makeSnapshot([makeJob("dl-1", "downloading", { title: "Severance" })]));
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([]);
    vi.spyOn(api, "getPrivacyStats").mockResolvedValue({
      enabled: true,
      blocked_total: 0,
      builtin_rule_count: 45,
      custom_domains: [],
      recent_blocked: [],
    });
    vi.spyOn(api, "getDiscordRpcStatus").mockResolvedValue({
      enabled: false,
      connected: false,
      client_id: "123",
      show_timestamps: true,
      current_activity: null,
      last_error: null,
    });
    vi.spyOn(api, "listLocalBackups").mockResolvedValue([]);

    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /^Settings/i }));

    const masterSwitch = await screen.findByRole("switch", {
      name: "Enable Desktop Notifications",
    });
    expect(masterSwitch).toHaveAttribute("aria-checked", "true");

    fireEvent.click(masterSwitch);
    expect(masterSwitch).toHaveAttribute("aria-checked", "false");
    expect(JSON.parse(window.localStorage.getItem(NOTIFICATION_PREFS_STORAGE_KEY)!)).toMatchObject({
      desktopEnabled: false,
    });

    // Completing download still triggers in-app toast, but suppresses native OS notification.
    await act(async () => {
      handlers.get("downloads://snapshot")?.({
        payload: makeSnapshot([makeJob("dl-1", "completed", { title: "Severance" })]),
      });
    });

    expect(await screen.findByText("Download complete")).toBeInTheDocument();
    expect(sendNotificationMock).not.toHaveBeenCalled();

    // Unmount and re-mount: persisted preference remains false.
    cleanup();
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /^Settings/i }));
    const reloadedSwitch = await screen.findByRole("switch", {
      name: "Enable Desktop Notifications",
    });
    expect(reloadedSwitch).toHaveAttribute("aria-checked", "false");
  });
});
