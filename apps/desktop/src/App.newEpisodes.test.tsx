import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
// Preload the lazy nav routes at module-eval time. First-time Vite transform
// under parallel Vitest workers can outlast Testing Library's 1s findBy timeout.
import "@/pages/ExplorePage";
import "@/pages/LibraryPage";
import "@/pages/DownloadsPage";
import "@/pages/SettingsPage";
import App from "./App";
import { api, resetDemoState } from "./lib/ipc";
import * as updaterModule from "./lib/updater";
import type { BootstrapStatus, NewEpisodeAlert } from "./types/catalog";

const INITIAL_ALERT: NewEpisodeAlert = {
  tmdb_id: 101,
  title: "Severance",
  poster_path: null,
  backdrop_path: null,
  season_number: 2,
  episode_number: 4,
  episode_name: "Woe's Hollow",
  air_date: "2026-12-01",
  next_air_date: null,
};

const UPDATED_ALERT: NewEpisodeAlert = {
  ...INITIAL_ALERT,
  title: "セヴェランス",
  episode_name: "悲嘆の谷",
};

function mockAppStartup(initialBootstrap: BootstrapStatus) {
  vi.spyOn(api, "bootstrap").mockResolvedValue(initialBootstrap);
  vi.spyOn(api, "fetchHomeTrending").mockResolvedValue({
    hero: null,
    trending_all: [],
    trending_movies: [],
    trending_tv: [],
  });
  vi.spyOn(api, "listWatchProgress").mockResolvedValue([]);
  vi.spyOn(api, "getDownloadsSnapshot").mockResolvedValue({
    jobs: [],
    settings: {
      download_dir: "/tmp",
      max_concurrent: 2,
      disk_quota_mb: 0,
      speed_limit_kbps: 0,
      auto_resume_on_startup: false,
    },
    disk_used_bytes: 0,
    disk_quota_bytes: null,
    tools: {
      ffmpeg_available: true,
      ffmpeg_path: "/usr/bin/ffmpeg",
      yt_dlp_available: true,
      yt_dlp_path: "/usr/bin/yt-dlp",
    },
  });
  vi.spyOn(updaterModule, "checkForAppUpdate").mockResolvedValue({
    supported: false,
    update: null,
    info: null,
  });
}

describe("App newEpisodes state invalidation (#76)", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("refreshes newEpisodes on language change and clears them when token is cleared", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    const checkSpy = vi
      .spyOn(api, "checkNewEpisodes")
      .mockResolvedValueOnce([INITIAL_ALERT])
      .mockResolvedValueOnce([UPDATED_ALERT]);
    vi.spyOn(api, "setTmdbLanguage").mockResolvedValue("ja-JP");
    vi.spyOn(api, "clearTmdbToken").mockResolvedValue({
      has_tmdb_token: false,
      tmdb_language: "ja-JP",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });

    render(<App />);

    expect(await screen.findByText("New episodes")).toBeInTheDocument();
    expect(screen.getByText("Severance")).toBeInTheDocument();
    expect(checkSpy).toHaveBeenCalledWith(false);

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    const langSelect = await screen.findByLabelText("Metadata language");
    fireEvent.change(langSelect, { target: { value: "ja-JP" } });

    await waitFor(() => {
      expect(checkSpy).toHaveBeenCalledTimes(2);
      expect(checkSpy).toHaveBeenLastCalledWith(false);
    });

    fireEvent.click(screen.getByRole("button", { name: "Home" }));
    expect(await screen.findByText("セヴェランス")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.click(await screen.findByRole("button", { name: /Clear Token/i }));

    await waitFor(() => {
      expect(api.clearTmdbToken).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(screen.getByRole("button", { name: "Home" }));
    await waitFor(() => {
      expect(screen.queryByText("New episodes")).not.toBeInTheDocument();
      expect(screen.queryByText("セヴェランス")).not.toBeInTheDocument();
    });
  });

  it("ignores stale out-of-order new-episode responses from earlier checks (#287)", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    let resolveInitial!: (alerts: NewEpisodeAlert[]) => void;
    let resolveUpdated!: (alerts: NewEpisodeAlert[]) => void;
    const initialCheck = new Promise<NewEpisodeAlert[]>((resolve) => {
      resolveInitial = resolve;
    });
    const updatedCheck = new Promise<NewEpisodeAlert[]>((resolve) => {
      resolveUpdated = resolve;
    });
    const checkSpy = vi
      .spyOn(api, "checkNewEpisodes")
      .mockImplementationOnce(() => initialCheck)
      .mockImplementationOnce(() => updatedCheck);
    vi.spyOn(api, "setTmdbLanguage").mockResolvedValue("ja-JP");

    render(<App />);
    await waitFor(() => {
      expect(checkSpy).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.change(await screen.findByLabelText("Metadata language"), {
      target: { value: "ja-JP" },
    });
    await waitFor(() => {
      expect(checkSpy).toHaveBeenCalledTimes(2);
    });

    // Latest request resolves first.
    resolveUpdated([UPDATED_ALERT]);
    fireEvent.click(screen.getByRole("button", { name: "Home" }));
    expect(await screen.findByText("セヴェランス")).toBeInTheDocument();

    // Earlier request resolving later must not overwrite the newer alerts.
    resolveInitial([INITIAL_ALERT]);
    await waitFor(() => {
      expect(screen.queryByText("Severance")).not.toBeInTheDocument();
    });
    expect(screen.getByText("セヴェランス")).toBeInTheDocument();
  });

  it("keeps the checking indicator while the newest new-episode request is pending (#287)", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    let resolveInitial!: (alerts: NewEpisodeAlert[]) => void;
    let resolveUpdated!: (alerts: NewEpisodeAlert[]) => void;
    const initialCheck = new Promise<NewEpisodeAlert[]>((resolve) => {
      resolveInitial = resolve;
    });
    const updatedCheck = new Promise<NewEpisodeAlert[]>((resolve) => {
      resolveUpdated = resolve;
    });
    const checkSpy = vi
      .spyOn(api, "checkNewEpisodes")
      .mockImplementationOnce(() => initialCheck)
      .mockImplementationOnce(() => updatedCheck);
    vi.spyOn(api, "setTmdbLanguage").mockResolvedValue("ja-JP");

    render(<App />);
    await waitFor(() => {
      expect(checkSpy).toHaveBeenCalledTimes(1);
    });
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.change(await screen.findByLabelText("Metadata language"), {
      target: { value: "ja-JP" },
    });
    await waitFor(() => {
      expect(checkSpy).toHaveBeenCalledTimes(2);
    });

    resolveInitial([INITIAL_ALERT]);
    await act(async () => {
      await Promise.resolve();
    });
    fireEvent.click(screen.getByRole("button", { name: "Home" }));
    expect(await screen.findByText("Checking for new episodes…")).toBeInTheDocument();
    expect(screen.queryByText("Severance")).not.toBeInTheDocument();

    resolveUpdated([UPDATED_ALERT]);
    expect(await screen.findByText("セヴェランス")).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.queryByText("Checking for new episodes…")).not.toBeInTheDocument();
    });
  });

  it("refreshes newEpisodes on backup restore when TMDB token is configured", async () => {
    const boot: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    };
    mockAppStartup(boot);
    const checkSpy = vi
      .spyOn(api, "checkNewEpisodes")
      .mockResolvedValueOnce([INITIAL_ALERT])
      .mockResolvedValueOnce([UPDATED_ALERT]);
    const exported = await api.exportAppBackup();

    render(<App />);
    expect(await screen.findByText("Severance")).toBeInTheDocument();
    expect(checkSpy).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    const fileInput = await screen.findByLabelText(/Choose backup JSON file/i);
    const backupFile = new File([exported.backup_json], exported.file_name, {
      type: "application/json",
    });
    if (typeof backupFile.text !== "function") {
      Object.defineProperty(backupFile, "text", {
        value: async () => exported.backup_json,
      });
    }
    fireEvent.change(fileInput, { target: { files: [backupFile] } });
    expect(await screen.findByText("Checksum verified")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Restore Backup" }));
    fireEvent.click(screen.getByRole("button", { name: /Confirm Restore \(Merge\)/i }));

    await waitFor(() => {
      expect(checkSpy).toHaveBeenCalledTimes(2);
      expect(checkSpy).toHaveBeenLastCalledWith(false);
    });

    fireEvent.click(screen.getByRole("button", { name: "Home" }));
    expect(await screen.findByText("セヴェランス")).toBeInTheDocument();
  });
});
