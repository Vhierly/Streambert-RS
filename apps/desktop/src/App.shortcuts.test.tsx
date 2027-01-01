// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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
  // Settings page dependencies.
  vi.spyOn(api, "listStremioAddons").mockResolvedValue([]);
  vi.spyOn(api, "detectExternalPlayers").mockResolvedValue([]);
  vi.spyOn(api, "getFfmpegStatus").mockResolvedValue({ available: false, executable_path: null });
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
    client_id: "",
    show_timestamps: true,
    current_activity: null,
    last_error: null,
  });
  vi.spyOn(api, "listLocalBackups").mockResolvedValue([]);
  vi.spyOn(api, "getScrobbleSettings").mockResolvedValue({
    completion_threshold_pct: 85,
    auto_update_library: true,
    auto_scrobble_anilist: false,
    auto_scrobble_trakt: false,
  });
  vi.spyOn(api, "getDohSettings").mockResolvedValue({
    enabled: false,
    provider: "cloudflare",
    custom_url: "",
  });
}

function pressShortcut(init: KeyboardEventInit) {
  fireEvent.keyDown(window, init);
}

function navButton(name: string) {
  return within(screen.getByRole("navigation", { name: "Main navigation" })).getByRole(
    "button",
    { name },
  );
}

describe("App global keyboard shortcuts (#146)", () => {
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

  it("navigates with Ctrl+1..5 and Ctrl+,", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    render(<App />);
    await screen.findByRole("button", { name: "Home" });

    const routes: Array<[number, string]> = [
      [1, "Home"],
      [2, "Explore"],
      [3, "Library"],
      [4, "Downloads"],
      [5, "Settings"],
    ];

    for (const [digit, name] of routes) {
      pressShortcut({ key: String(digit), ctrlKey: true });
      await waitFor(() => expect(navButton(name)).toHaveAttribute("aria-current", "page"));
    }

    pressShortcut({ key: ",", ctrlKey: true });
    await waitFor(() => expect(navButton("Settings")).toHaveAttribute("aria-current", "page"));
    expect(await screen.findByRole("heading", { level: 1, name: "Settings" })).toBeInTheDocument();
  });

  it("opens the shortcuts sheet from Settings and with ?, and closes it with Escape", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    render(<App />);
    await screen.findByRole("button", { name: "Home" });

    // The header no longer carries a Shortcuts trigger; Search stays in place.
    const header = screen.getByRole("banner");
    expect(within(header).queryByRole("button", { name: "Shortcuts" })).not.toBeInTheDocument();
    expect(within(header).getByRole("button", { name: "Search" })).toBeInTheDocument();

    pressShortcut({ key: ",", ctrlKey: true });
    await waitFor(() => expect(navButton("Settings")).toHaveAttribute("aria-current", "page"));
    await screen.findByRole("heading", { level: 1, name: "Settings" });

    fireEvent.click(screen.getByRole("button", { name: "Keyboard shortcuts" }));
    const dialog = await screen.findByRole("dialog", { name: /keyboard shortcuts/i });
    expect(within(dialog).getByText("App navigation")).toBeInTheDocument();
    expect(within(dialog).getByText("Video player")).toBeInTheDocument();

    // Dialog owns the keyboard: navigation is ignored while it is open.
    pressShortcut({ key: "3", ctrlKey: true });
    expect(screen.getByRole("dialog", { name: /keyboard shortcuts/i })).toBeInTheDocument();
    const libraryButton = Array.from(
      document.querySelectorAll("nav[aria-label='Main navigation'] button"),
    ).find((button) => button.textContent === "Library");
    expect(libraryButton).toBeDefined();
    expect(libraryButton).not.toHaveAttribute("aria-current", "page");

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: /keyboard shortcuts/i })).not.toBeInTheDocument(),
    );
  });

  it("opens the shortcuts sheet with ? and Ctrl+/ and ignores them while typing in the search query", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    render(<App />);
    await screen.findByRole("button", { name: "Home" });

    pressShortcut({ key: "?" });
    await screen.findByRole("dialog", { name: /keyboard shortcuts/i });
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /keyboard shortcuts/i })).not.toBeInTheDocument());

    pressShortcut({ key: "/" });
    await screen.findByRole("dialog", { name: "Smart search" });

    const query = screen.getByLabelText("Search query");
    fireEvent.keyDown(query, { key: "?" });
    expect(screen.queryByRole("dialog", { name: /keyboard shortcuts/i })).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "Smart search" })).toBeInTheDocument();
  });

  it("opens Smart Search with / and closes it with Escape", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    render(<App />);
    await screen.findByRole("button", { name: "Home" });

    pressShortcut({ key: "/" });
    const search = await screen.findByRole("dialog", { name: "Smart search" });
    expect(within(search).getByLabelText("Search query")).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Smart search" })).not.toBeInTheDocument());
  });

  it("does not navigate away with Alt+ArrowLeft outside a detail page", async () => {
    mockAppStartup({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    render(<App />);
    await screen.findByRole("button", { name: "Home" });

    pressShortcut({ key: "ArrowLeft", altKey: true });
    expect(navButton("Home")).toHaveAttribute("aria-current", "page");
  });
});