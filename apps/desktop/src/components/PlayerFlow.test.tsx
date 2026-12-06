import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { DEMO_ANIME, DEMO_MOVIES } from "../lib/demoData";
import { api, resetDemoState } from "../lib/ipc";
import { DetailPage } from "../pages/DetailPage";
import { HomePage } from "../pages/HomePage";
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

  it("enables AAC audio remux when probing AC3/MKV and loads online Indonesian subtitles in VideoPlayerModal", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([
      {
        id: "org.mkv.test",
        name: "MKV Addon",
        version: "1.0.0",
        description: "Test MKV AC3 addon",
        logo: null,
        manifest_url: "https://addon.example.invalid/manifest.json",
        base_url: "https://addon.example.invalid",
        types: ["movie"],
        enabled: true,
      },
    ]);
    vi.spyOn(api, "fetchStremioStreams").mockResolvedValue([
      {
        id: "org.mkv.test:0",
        addon_id: "org.mkv.test",
        addon_name: "MKV Addon",
        title: "Dune.Part.Two.2024.1080p.BluRay.x265.EAC3.mkv",
        description: "1080p",
        quality: "1080p",
        url: null,
        external_url: null,
        info_hash: "0123456789abcdef0123456789abcdef01234567",
        magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        file_idx: 0,
        headers: {},
        is_hls: false,
        seeds: 85,
        score: 215,
      },
    ]);
    vi.spyOn(api, "fetchMediaDetail").mockResolvedValue({
      ...DEMO_MOVIES[0],
      external_ids: { imdb_id: "tt15239678" },
    });
    vi.spyOn(api, "startMagnetStream").mockResolvedValue({
      token: "mkv-token",
      torrent_id: 2,
      stream_url: "http://127.0.0.1:4444/torrent/mkv-token",
      remux_url: "http://127.0.0.1:4444/remux/mkv-token",
      file_name: "Dune.Part.Two.mkv",
      mime_type: "video/x-matroska",
      size_bytes: 2_400_000_000,
      duration_secs: 9960,
      needs_audio_remux: true,
      needs_video_transcode: false,
      audio_tracks: [
        {
          audio_idx: 0,
          lang: "eng",
          codec: "eac3",
          channels: "5.1",
          label: "ENG (EAC3 5.1)",
          needs_remux: true,
        },
      ],
      embedded_subs: [],
      peers: 22,
      download_speed_bps: 4_500_000,
      downloaded_bytes: 12_000_000,
      progress_pct: 0.5,
    });
    const fetchSubSpy = vi.spyOn(api, "fetchSubtitleVtt");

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
    fireEvent.click(await screen.findByRole("button", { name: /Play P2P/i }));

    const playerDialog = await screen.findByRole("dialog", { name: /Playing Dune: Part Two/i });
    expect(within(playerDialog).getByText(/AAC Audio Remux/i)).toBeInTheDocument();

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Subtitles/i }));
    const idSubBtn = await within(playerDialog).findByRole("button", { name: /Indonesian/i });
    fireEvent.click(idSubBtn);

    await waitFor(() => {
      expect(fetchSubSpy).toHaveBeenCalledWith("https://subs.example.invalid/id.srt");
    });

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Playback settings/i }));
    expect(within(playerDialog).getByText("ENG (EAC3 5.1)")).toBeInTheDocument();
  });

  it("renders Continue Watching rail on HomePage and removes items via callback", async () => {
    const data = await api.fetchHomeTrending();
    const onOpenDetail = vi.fn();
    const onRemove = vi.fn();

    render(
      <HomePage
        data={data}
        loading={false}
        continueWatching={[
          {
            key: "tv:209867:s1e2",
            media_kind: "Tv",
            tmdb_id: 209867,
            season: 1,
            episode: 2,
            position_secs: 600,
            duration_secs: 1440,
            updated_at: 1_700_000_500,
            title: "Frieren: Beyond Journey's End",
            backdrop_path: "/demo-art/backdrop-frieren.jpg",
            episode_name: "It Didn't Have to Be Magic",
          },
        ]}
        onRemoveContinueWatching={onRemove}
        onOpenDetail={onOpenDetail}
        onOpenExplore={vi.fn()}
      />,
    );

    expect(screen.getByText("Continue watching")).toBeInTheDocument();
    expect(screen.getByText("S1 E2")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Continue Frieren/i }));
    expect(onOpenDetail).toHaveBeenCalledWith(
      expect.objectContaining({ id: 209867, media_type: "tv" }),
    );

    fireEvent.click(
      screen.getByRole("button", { name: /Remove Frieren: Beyond Journey's End from Continue watching/i }),
    );
    expect(onRemove).toHaveBeenCalledWith("tv:209867:s1e2");
  });
});
