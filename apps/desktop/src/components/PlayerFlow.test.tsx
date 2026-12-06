import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { DEMO_ANIME, DEMO_MOVIES } from "../lib/demoData";
import { api, resetDemoState } from "../lib/ipc";
import { DetailPage } from "../pages/DetailPage";
import { SettingsPage } from "../pages/SettingsPage";
import type { BootstrapStatus } from "../types/catalog";

describe("Cinema Video Player, Stream Source Picker & Addon Settings", () => {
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

  it("opens StreamSourceModal from Watch Movie, launches VideoPlayerModal with direct stream, toggles settings/CC/mute, and exits", async () => {
    render(
      <DetailPage
        item={DEMO_MOVIES[0]}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    const watchBtn = await screen.findByRole("button", { name: /Watch Movie/i });
    fireEvent.click(watchBtn);

    const sourceDialog = await screen.findByRole("dialog");
    const directTab = within(sourceDialog).getByRole("tab", { name: /Direct URL/i });
    fireEvent.mouseDown(directTab);
    fireEvent.click(directTab);

    const urlInput = await within(sourceDialog).findByLabelText(/Direct stream URL/i);
    fireEvent.change(urlInput, {
      target: { value: "https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/BigBuckBunny.mp4" },
    });

    fireEvent.submit(urlInput.closest("form")!);

    const playerDialog = await screen.findByRole("dialog", { name: /Playing Dune: Part Two/i });
    expect(within(playerDialog).getByRole("heading", { name: "Dune: Part Two" })).toBeInTheDocument();

    // Open Playback Settings popover
    const settingsBtn = within(playerDialog).getByRole("button", { name: /Playback settings/i });
    fireEvent.click(settingsBtn);
    expect(within(playerDialog).getByText(/Playback speed/i)).toBeInTheDocument();
    fireEvent.click(within(playerDialog).getByRole("button", { name: "1.5x" }));

    // Open Subtitles popover
    const subsBtn = within(playerDialog).getByRole("button", { name: /Subtitles/i });
    fireEvent.click(subsBtn);
    expect(within(playerDialog).getByText(/Timing offset/i)).toBeInTheDocument();

    // Keyboard mute shortcut
    fireEvent.keyDown(window, { key: "m" });
    expect(within(playerDialog).getByRole("button", { name: /Unmute/i })).toBeInTheDocument();

    // Exit player cleanly
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: /Playing Dune: Part Two/i })).not.toBeInTheDocument();
    });
  });

  it("opens StreamSourceModal for a specific TV episode card", async () => {
    render(
      <DetailPage
        item={DEMO_ANIME[0]}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    const epCardBtn = await screen.findByRole("button", {
      name: /Play episode 1:/i,
    });
    fireEvent.click(epCardBtn);

    const sourceDialog = await screen.findByRole("dialog");
    expect(within(sourceDialog).getByText(/S1 E1/i)).toBeInTheDocument();
  });

  it("adds, pings, toggles, and removes a Stremio addon in SettingsPage", async () => {
    const boot: BootstrapStatus = {
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.1.0-demo",
    };

    render(
      <SettingsPage
        bootstrap={boot}
        onBootstrapUpdated={vi.fn()}
        onDohUpdated={vi.fn()}
        onOpenTokenModal={vi.fn()}
      />,
    );

    const addonInput = await screen.findByLabelText(/Install Stremio addon URL/i);
    await screen.findByText(/No Stremio addons configured yet/i);
    fireEvent.change(addonInput, {
      target: { value: "https://addon.example.invalid/manifest.json" },
    });
    fireEvent.submit(addonInput.closest("form")!);

    expect(await screen.findByText(/addon\.example\.invalid \(Addon\)/i)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^Ping$/i }));
    expect(await screen.findByText(/OK 19 ms/i)).toBeInTheDocument();

    const enableSwitch = screen.getByRole("switch", {
      name: /Enable addon\.example\.invalid \(Addon\)/i,
    });
    fireEvent.click(enableSwitch);

    const removeBtn = screen.getByRole("button", {
      name: /Remove addon\.example\.invalid \(Addon\)/i,
    });
    fireEvent.click(removeBtn);

    await waitFor(() => {
      expect(screen.queryByText(/addon\.example\.invalid \(Addon\)/i)).not.toBeInTheDocument();
    });
  });

  it("plays a Stremio magnet P2P stream via Play P2P, shows peer telemetry, and stops stream on exit", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([
      {
        id: "org.p2p.test",
        name: "P2P Torrent Addon",
        version: "1.0.0",
        description: "Test magnet addon",
        logo: null,
        manifest_url: "https://addon.example.invalid/manifest.json",
        base_url: "https://addon.example.invalid",
        types: ["movie"],
        enabled: true,
      },
    ]);
    vi.spyOn(api, "fetchStremioStreams").mockResolvedValue([
      {
        id: "org.p2p.test:0",
        addon_id: "org.p2p.test",
        addon_name: "P2P Torrent Addon",
        title: "Dune Part Two 1080p BluRay",
        description: "1080p",
        quality: "1080p",
        url: null,
        external_url: null,
        info_hash: "0123456789abcdef0123456789abcdef01234567",
        magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        file_idx: 0,
        headers: {},
        is_hls: false,
        seeds: 120,
        score: 220,
      },
    ]);
    const startSpy = vi.spyOn(api, "startMagnetStream");
    const stopSpy = vi.spyOn(api, "stopMagnetStream");
    vi.spyOn(api, "fetchMediaDetail").mockResolvedValue({
      ...DEMO_MOVIES[0],
      external_ids: { imdb_id: "tt15239678" },
    });

    render(
      <DetailPage
        item={{
          ...DEMO_MOVIES[0],
          external_ids: { imdb_id: "tt15239678" },
        }}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: /Watch Movie/i }));
    const playP2pBtn = await screen.findByRole("button", { name: /Play P2P/i });
    fireEvent.click(playP2pBtn);

    await waitFor(() => {
      expect(startSpy).toHaveBeenCalledWith(
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        0,
      );
    });

    const playerDialog = await screen.findByRole("dialog", { name: /Playing Dune: Part Two/i });
    const peerBadges = await within(playerDialog).findAllByText(/14 peers/i);
    expect(peerBadges.length).toBeGreaterThanOrEqual(1);

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    await waitFor(() => {
      expect(stopSpy).toHaveBeenCalledWith("demo-magnet-token");
    });
  });
});
