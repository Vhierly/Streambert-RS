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
import type { BootstrapStatus } from "./types/catalog";
import type { WatchProgress } from "./types/player";

vi.mock("@/pages/DetailPage", () => ({
  DetailPage: ({ onBack }: { onBack: () => void }) => (
    <button type="button" onClick={onBack}>
      Back
    </button>
  ),
}));

const INITIAL_ENTRY: WatchProgress = {
  key: "tv:101:s2e4",
  media_kind: "Tv",
  tmdb_id: 101,
  season: 2,
  episode: 4,
  position_secs: 600,
  duration_secs: 3600,
  updated_at: 1_700_000_000,
  title: "Severance",
  poster_path: null,
  backdrop_path: null,
  episode_name: "Woe's Hollow",
};

const LATER_ENTRY: WatchProgress = {
  ...INITIAL_ENTRY,
  key: "movie:202",
  media_kind: "Movie",
  tmdb_id: 202,
  season: null,
  episode: null,
  title: "Arrival",
  episode_name: null,
};

function mockAppStartup(initialBootstrap: BootstrapStatus) {
  vi.spyOn(api, "bootstrap").mockResolvedValue(initialBootstrap);
  vi.spyOn(api, "fetchHomeTrending").mockResolvedValue({
    hero: null,
    trending_all: [{ id: 202, title: "Arrival", media_type: "movie" }],
    trending_movies: [],
    trending_tv: [],
  });
  vi.spyOn(api, "checkNewEpisodes").mockResolvedValue([]);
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

describe("App continue watching ordering (#288)", () => {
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

  it("ignores a stale list response after removal and still applies a later valid refresh", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });

    let resolveStaleList!: (list: WatchProgress[]) => void;
    const staleList = new Promise<WatchProgress[]>((resolve) => {
      resolveStaleList = resolve;
    });
    const listSpy = vi
      .spyOn(api, "listWatchProgress")
      .mockResolvedValueOnce([INITIAL_ENTRY])
      .mockImplementationOnce(() => staleList)
      .mockResolvedValueOnce([LATER_ENTRY]);
    const removeSpy = vi
      .spyOn(api, "removeWatchProgress")
      .mockResolvedValueOnce([]);

    render(<App />);
    expect(await screen.findByText("Severance")).toBeInTheDocument();

    // Open detail and return, starting a list refresh that is held pending.
    fireEvent.click(screen.getByRole("button", { name: "Continue Severance" }));
    fireEvent.click(await screen.findByRole("button", { name: "Back" }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(2);
    });
    expect(screen.getByRole("button", { name: "Continue Severance" })).toBeInTheDocument();

    // Removal resolves first, clearing the card.
    fireEvent.click(
      screen.getByRole("button", { name: "Remove Severance from Continue watching" }),
    );
    await waitFor(() => {
      expect(removeSpy).toHaveBeenCalledWith(INITIAL_ENTRY.key);
      expect(screen.queryByText("Severance")).not.toBeInTheDocument();
    });

    // Earlier list response arrives containing the removed entry; must stay gone.
    await act(async () => {
      resolveStaleList([INITIAL_ENTRY]);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.queryByText("Severance")).not.toBeInTheDocument();

    // A later valid refresh still updates the list.
    fireEvent.click(screen.getByRole("button", { name: "Arrival" }));
    fireEvent.click(await screen.findByRole("button", { name: "Back" }));
    expect(
      await screen.findByRole("button", { name: "Continue Arrival" }),
    ).toBeInTheDocument();
    expect(listSpy).toHaveBeenCalledTimes(3);
  });
});
