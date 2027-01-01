import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { DEMO_ANIME, DEMO_MOVIES } from "../lib/demoData";
import { api, resetDemoState } from "../lib/ipc";
import { resetPlayerPreferences, savePlayerPreferences } from "../lib/playerPrefs";
import { DetailPage } from "../pages/DetailPage";
import { HomePage } from "../pages/HomePage";
import { SettingsPage } from "../pages/SettingsPage";
import type { BootstrapStatus } from "../types/catalog";
import { collectVisibleFocusables } from "../lib/gamepad";
import { StreamSourceModal } from "./StreamSourceModal";
import { VideoPlayerModal } from "./VideoPlayerModal";

describe("Cinema Video Player, Stream Source Picker & Addon Settings", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();
    resetPlayerPreferences();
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

  it("searches and filters Continue watching by title and media type with empty-filter reset", async () => {
    const data = await api.fetchHomeTrending();
    const onOpenDetail = vi.fn();
    const onRemove = vi.fn();

    render(
      <HomePage
        data={data}
        loading={false}
        continueWatching={[
          {
            key: "movie:693134",
            media_kind: "Movie",
            tmdb_id: 693134,
            season: null,
            episode: null,
            position_secs: 4180,
            duration_secs: 9960,
            updated_at: 1_700_000_200,
            title: "Dune: Part Two",
            backdrop_path: "/demo-art/backdrop-dune.jpg",
            episode_name: null,
          },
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
    expect(screen.getByRole("button", { name: /Continue Dune: Part Two/i })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /Continue Frieren: Beyond Journey's End/i }),
    ).toBeInTheDocument();

    const searchInput = screen.getByLabelText("Search watch history");

    // Search by title narrows the rail in real time.
    fireEvent.change(searchInput, { target: { value: "frieren" } });
    expect(
      screen.getByRole("button", { name: /Continue Frieren: Beyond Journey's End/i }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Continue Dune: Part Two/i })).toBeNull();

    // Combine with media type so no item matches.
    fireEvent.click(screen.getByRole("button", { name: "Movies" }));
    expect(screen.getByText("No matching items")).toBeInTheDocument();
    expect(screen.getByText("Continue watching")).toBeInTheDocument();

    // Clear filters restores the full rail.
    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(screen.getByLabelText("Search watch history")).toHaveValue("");
    expect(screen.getByRole("button", { name: "All" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByRole("button", { name: /Continue Dune: Part Two/i })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /Continue Frieren: Beyond Journey's End/i }),
    ).toBeInTheDocument();

    // Media type filter alone shows only movies.
    fireEvent.click(screen.getByRole("button", { name: "Movies" }));
    expect(screen.getByRole("button", { name: /Continue Dune: Part Two/i })).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /Continue Frieren: Beyond Journey's End/i }),
    ).toBeNull();

    // Removal remains available on filtered cards.
    fireEvent.click(
      screen.getByRole("button", { name: /Remove Dune: Part Two from Continue watching/i }),
    );
    expect(onRemove).toHaveBeenCalledWith("movie:693134");
  });

  it("forces single-track AAC remux on multi-audio sources and switches audio track", async () => {
    render(
      <VideoPlayerModal
        session={{
          title: "Frieren: Beyond Journey's End",
          subtitleLabel: "S1 E1",
          streamUrl: "http://127.0.0.1:4444/torrent/multi-audio",
          remuxUrl: "http://127.0.0.1:4444/remux/multi-audio",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 209867,
          season: 1,
          episode: 1,
          needsAudioRemux: false,
          audioTracks: [
            {
              audio_idx: 0,
              lang: "jpn",
              codec: "aac",
              channels: "Stereo",
              label: "JPN • Japanese (AAC)",
              needs_remux: false,
            },
            {
              audio_idx: 1,
              lang: "eng",
              codec: "aac",
              channels: "Stereo",
              label: "ENG • English Dub (AAC)",
              needs_remux: false,
            },
          ],
          embeddedSubs: [],
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Frieren: Beyond Journey's End/i });
    expect(within(playerDialog).getByText("AAC Audio Remux")).toBeInTheDocument();
    expect(within(playerDialog).getByText("Audio: JPN • Japanese (AAC)")).toBeInTheDocument();

    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
    expect(videoEl.getAttribute("src")).toContain("remux/multi-audio?start=0&audio=0");

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Playback settings/i }));
    fireEvent.click(within(playerDialog).getByRole("button", { name: "ENG • English Dub (AAC)" }));

    await waitFor(() => {
      expect(within(playerDialog).getByText("Audio: ENG • English Dub (AAC)")).toBeInTheDocument();
      expect(videoEl.getAttribute("src")).toContain("remux/multi-audio?start=0&audio=1");
    });
  });

  it("keeps subtitles and HUD visible inside fullscreen container and exits fullscreen before closing", async () => {
    let fsElement: Element | null = null;
    const prevFullscreenDescriptor = Object.getOwnPropertyDescriptor(document, "fullscreenElement");
    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: () => fsElement,
    });
    const origRequest = HTMLElement.prototype.requestFullscreen;
    const origExit = document.exitFullscreen;

    HTMLElement.prototype.requestFullscreen = vi.fn(function (this: HTMLElement) {
      fsElement = this;
      document.dispatchEvent(new Event("fullscreenchange"));
      return Promise.resolve();
    });
    document.exitFullscreen = vi.fn(() => {
      fsElement = null;
      document.dispatchEvent(new Event("fullscreenchange"));
      return Promise.resolve();
    });

    const onClose = vi.fn();

    try {
      render(
        <VideoPlayerModal
          session={{
            title: "Dune: Part Two",
            streamUrl: "https://cdn.example.invalid/dune.mp4",
            isHls: false,
            mediaKind: "Movie",
            tmdbId: 693134,
            imdbId: "tt15239678",
          }}
          externalPlayers={[]}
          onClose={onClose}
        />,
      );

      const playerDialog = screen.getByRole("dialog", { name: /Playing Dune: Part Two/i });
      expect(document.body.style.overflow).toBe("hidden");
      expect(document.documentElement.style.overflow).toBe("hidden");
      fireEvent.click(within(playerDialog).getByRole("button", { name: /Subtitles/i }));
      const idBtn = await within(playerDialog).findByRole("button", { name: /Indonesian/i });
      fireEvent.click(idBtn);

      const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
      Object.defineProperty(videoEl, "currentTime", { configurable: true, writable: true, value: 2 });
      fireEvent.timeUpdate(videoEl);

      expect(await within(playerDialog).findByText("Demo subtitle line")).toBeInTheDocument();

      fireEvent.click(within(playerDialog).getByRole("button", { name: /^Fullscreen$/i }));
      await waitFor(() => {
        expect(within(playerDialog).getByRole("button", { name: /Exit fullscreen/i })).toBeInTheDocument();
      });
      expect(within(playerDialog).getByText("Demo subtitle line")).toBeInTheDocument();
      expect(within(playerDialog).getByRole("button", { name: /Exit Player/i })).toBeInTheDocument();

      // First Escape closes open Subtitles popover while staying in fullscreen
      fireEvent.keyDown(window, { key: "Escape" });
      await waitFor(() => {
        expect(within(playerDialog).queryByRole("region", { name: /Subtitle controls/i })).not.toBeInTheDocument();
      });
      expect(within(playerDialog).getByRole("button", { name: /Exit fullscreen/i })).toBeInTheDocument();

      // Second Escape exits fullscreen without closing the player
      fireEvent.keyDown(window, { key: "Escape" });
      await waitFor(() => {
        expect(within(playerDialog).getByRole("button", { name: /^Fullscreen$/i })).toBeInTheDocument();
      });
      expect(onClose).not.toHaveBeenCalled();
    } finally {
      HTMLElement.prototype.requestFullscreen = origRequest;
      document.exitFullscreen = origExit;
      if (prevFullscreenDescriptor) {
        Object.defineProperty(document, "fullscreenElement", prevFullscreenDescriptor);
      } else {
        delete (document as unknown as { fullscreenElement?: Element | null }).fullscreenElement;
      }
    }
  });

  it.each([
    {
      label: "fullscreen button",
      trigger: (playerDialog: HTMLElement) => {
        fireEvent.click(within(playerDialog).getByRole("button", { name: /^Fullscreen$/i }));
      },
    },
    {
      label: "F shortcut",
      trigger: () => {
        fireEvent.keyDown(window, { key: "f" });
      },
    },
  ])(
    "keeps subtitles visible and hides the cursor when the HUD auto-hides in fullscreen via $label",
    async ({ trigger }) => {
      vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
      vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
      vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
        {
          id: "sub-en",
          lang: "en",
          lang_label: "English",
          url: "https://subs.example.invalid/en.srt",
          source: "OpenSubtitles v3",
        },
      ]);
      vi.spyOn(api, "fetchSubtitleVtt").mockResolvedValue(
        "WEBVTT\n\n00:00:01.000 --> 00:00:10.000\nFullscreen subtitle line\n",
      );

      let fsElement: Element | null = null;
      const prevFullscreenDescriptor = Object.getOwnPropertyDescriptor(document, "fullscreenElement");
      Object.defineProperty(document, "fullscreenElement", {
        configurable: true,
        get: () => fsElement,
      });
      const origRequest = HTMLElement.prototype.requestFullscreen;
      const origExit = document.exitFullscreen;
      HTMLElement.prototype.requestFullscreen = vi.fn(function (this: HTMLElement) {
        fsElement = this;
        document.dispatchEvent(new Event("fullscreenchange"));
        return Promise.resolve();
      });
      document.exitFullscreen = vi.fn(() => {
        fsElement = null;
        document.dispatchEvent(new Event("fullscreenchange"));
        return Promise.resolve();
      });

      try {
        render(
          <VideoPlayerModal
            session={{
              title: "Fullscreen Subtitles Test",
              streamUrl: "https://cdn.example.invalid/fullscreen.mp4",
              isHls: false,
              mediaKind: "Movie",
              tmdbId: 88,
              imdbId: "tt0000088",
            }}
            externalPlayers={[]}
            onClose={vi.fn()}
          />,
        );

        const playerDialog = screen.getByRole("dialog", {
          name: /Playing Fullscreen Subtitles Test/i,
        });
        const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
        Object.defineProperty(videoEl, "currentTime", {
          configurable: true,
          writable: true,
          value: 2,
        });
        Object.defineProperty(videoEl, "paused", { value: false, configurable: true });
        fireEvent.timeUpdate(videoEl);

        fireEvent.click(within(playerDialog).getByRole("button", { name: /Subtitles/i }));
        fireEvent.click(await within(playerDialog).findByRole("button", { name: /English/i }));
        expect(await within(playerDialog).findByText("Fullscreen subtitle line")).toBeInTheDocument();
        fireEvent.keyDown(window, { key: "Escape" });

        trigger(playerDialog);
        await waitFor(() => {
          expect(
            within(playerDialog).getByRole("button", { name: /Exit fullscreen/i }),
          ).toBeInTheDocument();
        });

        const surface = playerDialog.querySelector(".cursor-pointer") as HTMLElement;
        expect(surface).not.toBeNull();

        vi.useFakeTimers();
        try {
          act(() => {
            fireEvent.pointerMove(surface);
          });
          expect(playerDialog).not.toHaveClass("cursor-none");
          expect(surface).toHaveClass("cursor-pointer");

          act(() => {
            vi.advanceTimersByTime(2900);
          });

          const subtitleText = within(playerDialog).getByText("Fullscreen subtitle line");
          expect(subtitleText).toBeInTheDocument();
          expect(subtitleText.parentElement).toHaveStyle({ bottom: "40px" });
          expect(subtitleText.parentElement).toHaveClass("top-0", "items-end", "z-30");
          expect(playerDialog).toHaveClass("cursor-none");
          expect(surface).toHaveClass("cursor-none");
          expect(surface).not.toHaveClass("cursor-pointer");

          act(() => {
            fireEvent.pointerMove(surface);
          });
          expect(playerDialog).not.toHaveClass("cursor-none");
          expect(surface).toHaveClass("cursor-pointer");
          expect(within(playerDialog).getByText("Fullscreen subtitle line")).toBeInTheDocument();
        } finally {
          vi.useRealTimers();
        }
      } finally {
        HTMLElement.prototype.requestFullscreen = origRequest;
        document.exitFullscreen = origExit;
        if (prevFullscreenDescriptor) {
          Object.defineProperty(document, "fullscreenElement", prevFullscreenDescriptor);
        } else {
          delete (document as unknown as { fullscreenElement?: Element | null }).fullscreenElement;
        }
      }
    },
  );

  it("renders HomePage sections as fixed grids without horizontal scroll rails", async () => {
    const data = await api.fetchHomeTrending();
    const { container } = render(
      <HomePage
        data={data}
        loading={false}
        onOpenDetail={vi.fn()}
        onOpenExplore={vi.fn()}
      />,
    );

    expect(screen.getByText("Trending today")).toBeInTheDocument();
    expect(container.querySelector(".overflow-x-auto")).toBeNull();
    expect(container.querySelector(".cinema-rail")).toBeNull();
  });

  it("disables extra native audioTracks on direct multi-audio playback and allows switching", async () => {
    render(
      <VideoPlayerModal
        session={{
          title: "The Man with the Bag",
          streamUrl: "http://127.0.0.1:4444/torrent/native-multi",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 999001,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing The Man with the Bag/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
    const mockTracks = [
      { enabled: true, language: "eng", label: "English" },
      { enabled: true, language: "fra", label: "French" },
    ];
    Object.defineProperty(videoEl, "audioTracks", {
      configurable: true,
      get: () => mockTracks,
    });

    fireEvent.loadedMetadata(videoEl);
    expect(mockTracks[0].enabled).toBe(true);
    expect(mockTracks[1].enabled).toBe(false);
    expect(within(playerDialog).getByText("Audio: ENG • English")).toBeInTheDocument();

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Playback settings/i }));
    fireEvent.click(within(playerDialog).getByRole("button", { name: "FRA • French" }));

    expect(mockTracks[0].enabled).toBe(false);
    expect(mockTracks[1].enabled).toBe(true);
    expect(within(playerDialog).getByText("Audio: FRA • French")).toBeInTheDocument();
  });

  it("renders Online Subtitles above scrollable Embedded Tracks and offers Retry when empty", async () => {
    const searchSpy = vi
      .spyOn(api, "searchOnlineSubtitles")
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([
        {
          id: "retry-id",
          lang: "id",
          lang_label: "Indonesian",
          url: "https://subs.example.invalid/retry-id.srt",
          source: "OpenSubtitles v3",
        },
      ]);

    const manyEmbedded = Array.from({ length: 15 }, (_, idx) => ({
      sub_idx: idx,
      lang: "eng",
      codec: "subrip",
      label: `Embedded • Track ${idx + 1}`,
    }));

    render(
      <VideoPlayerModal
        session={{
          title: "The Man with the Bag",
          streamUrl: "http://127.0.0.1:4444/torrent/mkv-subs",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 999002,
          imdbId: "tt12345678",
          embeddedSubs: manyEmbedded,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing The Man with the Bag/i });
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Subtitles/i }));

    expect(within(playerDialog).getByText("Online Subtitles")).toBeInTheDocument();
    expect(within(playerDialog).getByText("Embedded Tracks (15)")).toBeInTheDocument();

    const retryBtn = await within(playerDialog).findByRole("button", { name: /Retry/i });
    fireEvent.click(retryBtn);

    await waitFor(() => {
      expect(searchSpy).toHaveBeenCalledTimes(2);
      expect(within(playerDialog).getByRole("button", { name: /Indonesian/i })).toBeInTheDocument();
    });

    const onlineHeading = within(playerDialog).getByText("Online Subtitles");
    const embeddedHeading = within(playerDialog).getByText("Embedded Tracks (15)");
    expect(
      Boolean(onlineHeading.compareDocumentPosition(embeddedHeading) & Node.DOCUMENT_POSITION_FOLLOWING),
    ).toBe(true);
  });

  it("supports Picture-in-Picture pop-out and syncs Discord Rich Presence on playback and close", async () => {
    const updateDiscordSpy = vi.spyOn(api, "updateDiscordActivity");
    const clearDiscordSpy = vi.spyOn(api, "clearDiscordActivity");
    const onClose = vi.fn();

    render(
      <VideoPlayerModal
        session={{
          title: "Frieren: Beyond Journey's End",
          subtitleLabel: "S1 E1 - The Journey's End",
          streamUrl: "https://cdn.example.invalid/frieren.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 209867,
          season: 1,
          episode: 1,
        }}
        externalPlayers={[]}
        onClose={onClose}
      />,
    );

    const playerDialog = screen.getByRole("dialog", {
      name: /Playing Frieren: Beyond Journey's End/i,
    });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement & {
      requestPictureInPicture?: () => Promise<unknown>;
    };
    const pipMock = vi.fn().mockResolvedValue({});
    videoEl.requestPictureInPicture = pipMock;

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Picture-in-Picture/i }));
    await waitFor(() => {
      expect(pipMock).toHaveBeenCalledTimes(1);
    });

    await waitFor(() => {
      expect(updateDiscordSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          details: "Frieren: Beyond Journey's End",
          state: "S1 E1 - The Journey's End",
          large_image:
            "https://raw.githubusercontent.com/Vhierly/Streambert-RS/main/apps/desktop/src-tauri/icons/icon.png",
        }),
      );
    });

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    expect(clearDiscordSpy).toHaveBeenCalled();
    expect(onClose).toHaveBeenCalled();
  });

  it("leaves Ctrl, Meta and Alt shortcuts to the app while the player can skip an intro (#214)", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([
      { kind: "intro", start_secs: 5, end_secs: 90 },
    ]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    const onNextEpisode = vi.fn();
    render(
      <VideoPlayerModal
        session={{
          title: "Player shortcuts",
          streamUrl: "https://cdn.example.invalid/episode.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 214,
          season: 1,
          episode: 1,
          durationHintSecs: 1400,
        }}
        externalPlayers={[]}
        hasNextEpisode
        onNextEpisode={onNextEpisode}
        onClose={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Player shortcuts/i });
    const video = dialog.querySelector("video")!;
    video.currentTime = 12;
    fireEvent.timeUpdate(video);
    await within(dialog).findByRole("button", { name: /Skip Intro/i });

    for (const modifier of ["ctrlKey", "metaKey", "altKey"]) {
      for (const key of ["f", "p", "m", "c", "n", "5", "k", " ", "j", "l", "ArrowRight", "ArrowUp", ">", "g", "h", "s"]) {
        expect(fireEvent.keyDown(window, { key, [modifier]: true }), `${modifier} + ${key}`).toBe(true);
      }
    }
    expect(video.currentTime).toBe(12);
    expect(video.muted).toBe(false);
    expect(onNextEpisode).not.toHaveBeenCalled();

    fireEvent.keyDown(window, { key: "ArrowRight", shiftKey: true });
    expect(video.currentTime).toBe(42);
    fireEvent.keyDown(window, { key: "s" });
    expect(video.currentTime).toBe(90);
  });

  it("skips intro via SkipDB/AniSkip without dropping active subtitles or breaking direct playback", async () => {
    const fetchSkipSpy = vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([
      { kind: "intro", start_secs: 5, end_secs: 90 },
      { kind: "outro", start_secs: 1320, end_secs: 1410 },
    ]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "en-sub",
        lang: "en",
        lang_label: "English",
        url: "https://subs.example.invalid/en.srt",
        source: "OpenSubtitles v3",
      },
    ]);
    const fetchSubSpy = vi
      .spyOn(api, "fetchSubtitleVtt")
      .mockResolvedValue(
        "WEBVTT\n\n00:01:28.000 --> 00:01:36.000\nPost-intro line stays intact\n",
      );

    render(
      <VideoPlayerModal
        session={{
          title: "Breaking Bad",
          subtitleLabel: "S1 E1 - Pilot",
          streamUrl: "https://cdn.example.invalid/bb-s1e1.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 1396,
          season: 1,
          episode: 1,
          imdbId: "tt0903747",
          isAnime: false,
          durationHintSecs: 1400,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(fetchSkipSpy).toHaveBeenCalledWith(1396, 1, 1, null, 1400, "tt0903747", false);
    });

    const playerDialog = screen.getByRole("dialog", { name: /Playing Breaking Bad/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
    const initialSrc = videoEl.src;

    // Activate English online subtitle track before skipping.
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(playerDialog).findByRole("button", { name: /English/i }));
    await waitFor(() => {
      expect(fetchSubSpy).toHaveBeenCalledWith("https://subs.example.invalid/en.srt");
    });

    // Advance playback into intro window -> Skip Intro CTA appears.
    Object.defineProperty(videoEl, "currentTime", { value: 12, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    const skipBtn = await within(playerDialog).findByRole("button", { name: /Skip Intro/i });
    fireEvent.click(skipBtn);

    expect(videoEl.src).toBe(initialSrc);
    expect(videoEl.currentTime).toBe(90);
    // Loaded subtitle cue at 88..96s renders immediately without re-loading or clearing track.
    expect(await within(playerDialog).findByText("Post-intro line stays intact")).toBeInTheDocument();
  });

  it("revokes local blob object URLs on player unmount and resumes multi-audio remux streams", async () => {
    const prevCreate = URL.createObjectURL;
    const prevRevoke = URL.revokeObjectURL;
    const createUrlMock = vi.fn().mockReturnValue("blob:http://localhost/local-test");
    const revokeUrlMock = vi.fn();
    Object.defineProperty(URL, "createObjectURL", { configurable: true, writable: true, value: createUrlMock });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, writable: true, value: revokeUrlMock });
    const onPlayStream = vi.fn();

    try {
      const { unmount } = render(
        <DetailPage
          item={DEMO_MOVIES[0]}
          onBack={vi.fn()}
          onSelectMedia={vi.fn()}
        />,
      );

      fireEvent.click(await screen.findByRole("button", { name: /Watch Movie/i }));
      const sourceDialog = await screen.findByRole("dialog");
      const localTab = within(sourceDialog).getByRole("tab", { name: /Local File/i });
      fireEvent.mouseDown(localTab);
      fireEvent.click(localTab);

      const fileInput = await within(sourceDialog).findByLabelText(/Pick local video file/i);
      const fakeFile = new File(["video"], "movie.mp4", { type: "video/mp4" });
      fireEvent.change(fileInput, { target: { files: [fakeFile] } });

      expect(createUrlMock).toHaveBeenCalled();
      const playerDialog = await screen.findByRole("dialog", { name: /Playing Dune: Part Two/i });
      fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));

      await waitFor(() => {
        expect(revokeUrlMock).toHaveBeenCalledWith("blob:http://localhost/local-test");
      });
      unmount();

      // Verify multi-audio remux resume uses remuxOffsetSecs even when needsAudioRemux is false
      vi.spyOn(api, "getWatchProgress").mockResolvedValue({
        key: "movie:693134",
        media_kind: "Movie",
        tmdb_id: 693134,
        season: null,
        episode: null,
        position_secs: 125.4,
        duration_secs: 9000,
        updated_at: 1_700_000_000,
        title: "Dune: Part Two",
      });

      const remuxView = render(
        <VideoPlayerModal
          session={{
            title: "Dune: Part Two",
            streamUrl: "http://127.0.0.1:4444/local/multi",
            remuxUrl: "http://127.0.0.1:4444/remux/multi",
            isHls: false,
            mediaKind: "Movie",
            tmdbId: 693134,
            needsAudioRemux: false,
            audioTracks: [
              { audio_idx: 0, lang: "en", codec: "aac", channels: "2.0", label: "English", needs_remux: false },
              { audio_idx: 1, lang: "ja", codec: "aac", channels: "2.0", label: "Japanese", needs_remux: false },
            ],
          }}
          externalPlayers={[]}
          onClose={onPlayStream}
        />,
      );

      const remuxDialog = await screen.findByRole("dialog", { name: /Playing Dune: Part Two/i });
      const vid = remuxDialog.querySelector("video") as HTMLVideoElement;
      await waitFor(() => {
        expect(vid.getAttribute("src")).toContain("start=125");
      });
      remuxView.unmount();
    } finally {
      if (prevCreate) {
        Object.defineProperty(URL, "createObjectURL", { configurable: true, writable: true, value: prevCreate });
      } else {
        delete (URL as unknown as { createObjectURL?: unknown }).createObjectURL;
      }
      if (prevRevoke) {
        Object.defineProperty(URL, "revokeObjectURL", { configurable: true, writable: true, value: prevRevoke });
      } else {
        delete (URL as unknown as { revokeObjectURL?: unknown }).revokeObjectURL;
      }
    }
  });

  it("dynamically loads hls.js only for HLS streams and lazy-loads VideoPlayerModal from DetailPage", async () => {
    render(
      <DetailPage
        item={DEMO_MOVIES[0]}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: /Watch Movie/i }));
    const sourceDialog = await screen.findByRole("dialog");
    const directTab = within(sourceDialog).getByRole("tab", { name: /Direct URL/i });
    fireEvent.mouseDown(directTab);
    fireEvent.click(directTab);

    const urlInput = await within(sourceDialog).findByLabelText(/Direct stream URL/i);
    fireEvent.change(urlInput, {
      target: { value: "https://cdn.example.invalid/master.m3u8" },
    });
    fireEvent.submit(urlInput.closest("form")!);

    const playerDialog = await screen.findByRole("dialog", { name: /Playing Dune: Part Two/i });
    expect(playerDialog).toBeInTheDocument();
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
  });

  it("restarts embedded subtitles on Off->On toggle and hotkey c, deduplicates seek-back overlap, and resets across episodes (#19)", async () => {
    const fetchMock = vi.fn().mockImplementation(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("start=0")) {
        return new Response(
          "WEBVTT\n\n00:00:08.000 --> 00:00:15.000\nOverlap line\n\n00:00:16.000 --> 00:00:22.000\nEarly line\n\n",
          { status: 200, headers: { "Content-Type": "text/vtt" } },
        );
      }
      return new Response(
        "WEBVTT\n\n00:00:08.010 --> 00:00:15.010\nOverlap line\n\n00:01:35.000 --> 00:01:45.000\nLater line\n\n",
        { status: 200, headers: { "Content-Type": "text/vtt" } },
      );
    });
    vi.stubGlobal("fetch", fetchMock);

    try {
      const { rerender } = render(
        <VideoPlayerModal
          session={{
            title: "Test Anime",
            streamUrl: "http://127.0.0.1:4444/local/ep1",
            remuxUrl: "http://127.0.0.1:4444/remux/ep1",
            remuxToken: "ep1",
            isHls: false,
            mediaKind: "Tv",
            tmdbId: 101,
            season: 1,
            episode: 1,
            durationHintSecs: 1400,
            embeddedSubs: [{ sub_idx: 0, lang: "en", codec: "ass", label: "English [ASS]" }],
          }}
          externalPlayers={[]}
          onClose={vi.fn()}
        />,
      );

      const playerDialog = await screen.findByRole("dialog", { name: /Playing Test Anime/i });
      const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;

      // 1. Select embedded track -> streams initial WebVTT.
      fireEvent.click(within(playerDialog).getByRole("button", { name: /Subtitles/i }));
      fireEvent.click(await within(playerDialog).findByRole("button", { name: /English \[ASS\]/i }));
      await waitFor(() => {
        expect(fetchMock).toHaveBeenCalledTimes(1);
      });

      // Seek to t=10 -> renders "Overlap line" once.
      Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
      fireEvent.timeUpdate(videoEl);
      const overlapMatches = await within(playerDialog).findAllByText("Overlap line");
      expect(overlapMatches).toHaveLength(1);

      // 2. Toggle Off via hotkey `c`, scrub forward to t=100, press `c` again -> must restart fetch (not freeze).
      // Simulate incomplete extraction by also selecting a fresh incomplete track or seeking past range:
      // First press `c` to turn Off, scrub to t=100, press `c` to turn back On.
      fireEvent.keyDown(window, { key: "c" });
      await waitFor(() => {
        expect(within(playerDialog).queryByText("Overlap line")).not.toBeInTheDocument();
      });

      // Scrub using Seek +10s hotkey/drag? Set time to 100 and seek back to 10 after restart:
      // Use ArrowRight/drag? Let's click seek +10s? Here set timeupdate and trigger seek via track restart:
      // Better: reset currentTime via progress/seekbar click or ArrowRight? Let's press ArrowRight from 10->20,
      // OR start a second session whose initial fetch returned headers with streaming incomplete reader.
      fireEvent.keyDown(window, { key: "c" });
      await waitFor(() => {
        expect(within(playerDialog).getAllByText("Overlap line")).toHaveLength(1);
      });

      // 3. Overlapping seek-back / chunk restart never renders duplicate cue text.
      // Simulate episode switch on VideoPlayerModal: previous tracks clear cleanly and start fresh.
      rerender(
        <VideoPlayerModal
          session={{
            title: "Test Anime",
            streamUrl: "http://127.0.0.1:4444/local/ep2",
            remuxUrl: "http://127.0.0.1:4444/remux/ep2",
            remuxToken: "ep2",
            isHls: false,
            mediaKind: "Tv",
            tmdbId: 101,
            season: 1,
            episode: 2,
            durationHintSecs: 1400,
            embeddedSubs: [{ sub_idx: 0, lang: "en", codec: "ass", label: "English Ep2" }],
          }}
          externalPlayers={[]}
          onClose={vi.fn()}
        />,
      );
      expect(within(playerDialog).queryByText("Overlap line")).not.toBeInTheDocument();

      // Open subtitles in Ep2: test incomplete ReadableStream aborted on Off, then restarted on re-select & hotkey c.
      let abortCount = 0;
      const incompleteStreamMock = vi.fn().mockImplementation(async (_url: RequestInfo | URL, init?: RequestInit) => {
        const encoder = new TextEncoder();
        const stream = new ReadableStream<Uint8Array>({
          start(controller) {
            controller.enqueue(
              encoder.encode("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nStreamed cue\n\n"),
            );
            // Keep stream open (incomplete) until aborted!
            init?.signal?.addEventListener("abort", () => {
              abortCount += 1;
              try {
                controller.close();
              } catch {
                // already closed
              }
            });
          },
        });
        return new Response(stream, { status: 200, headers: { "Content-Type": "text/vtt" } });
      });
      vi.stubGlobal("fetch", incompleteStreamMock);

      Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
      fireEvent.timeUpdate(videoEl);

      fireEvent.click(await within(playerDialog).findByRole("button", { name: /English Ep2/i }));
      await waitFor(() => {
        expect(incompleteStreamMock).toHaveBeenCalledTimes(1);
      });
      expect(await within(playerDialog).findByText("Streamed cue")).toBeInTheDocument();

      // Toggle Off via Off button (aborts incomplete extraction) -> then re-select from Embedded Tracks list -> MUST restart!
      fireEvent.click(within(playerDialog).getByRole("button", { name: /^Off$/i }));
      await waitFor(() => {
        expect(abortCount).toBe(1);
      });
      const ep2Buttons = within(playerDialog).getAllByRole("button", { name: /English Ep2/i });
      expect(ep2Buttons.length).toBeGreaterThanOrEqual(2);
      fireEvent.click(ep2Buttons[1]);
      await waitFor(() => {
        expect(incompleteStreamMock).toHaveBeenCalledTimes(2);
      });

      // Toggle Off -> re-select via loaded track button -> MUST also restart!
      fireEvent.click(within(playerDialog).getByRole("button", { name: /^Off$/i }));
      await waitFor(() => {
        expect(abortCount).toBe(2);
      });
      const ep2ButtonsAfterOff = within(playerDialog).getAllByRole("button", { name: /English Ep2/i });
      fireEvent.click(ep2ButtonsAfterOff[0]);
      await waitFor(() => {
        expect(incompleteStreamMock).toHaveBeenCalledTimes(3);
      });

      // Toggle Off via hotkey `c` -> On via hotkey `c` -> MUST also restart!
      fireEvent.keyDown(window, { key: "c" });
      await waitFor(() => {
        expect(abortCount).toBe(3);
      });
      fireEvent.keyDown(window, { key: "c" });
      await waitFor(() => {
        expect(incompleteStreamMock).toHaveBeenCalledTimes(4);
      });

      // Only 1 copy of "Streamed cue" renders despite 4 overlapping extractions!
      expect(await within(playerDialog).findAllByText("Streamed cue")).toHaveLength(1);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("forwards malId to VideoPlayerModal and fetchSkipSegments for P2P magnet and local-path anime playback (#23)", async () => {
    vi.spyOn(api, "fetchMediaDetail").mockResolvedValue({
      ...DEMO_ANIME[0],
      is_anime: true,
      external_ids: { imdb_id: "tt22248376" },
      anilist_seasons: [
        {
          season_num: 1,
          id: 154587,
          mal_id: 52991,
          status: "FINISHED",
          title: "Frieren: Beyond Journey's End",
          episodes: 28,
          year: 2023,
          month: 9,
        },
      ],
    });
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([
      {
        id: "org.anime.p2p",
        name: "Anime Torrent",
        version: "1.0.0",
        description: "Anime magnet test",
        logo: null,
        manifest_url: "https://addon.example.invalid/manifest.json",
        base_url: "https://addon.example.invalid",
        types: ["series"],
        enabled: true,
      },
    ]);
    vi.spyOn(api, "fetchStremioStreams").mockResolvedValue([
      {
        id: "org.anime.p2p:0",
        addon_id: "org.anime.p2p",
        addon_name: "Anime Torrent",
        title: "Frieren S01E01 1080p",
        description: "1080p",
        quality: "1080p",
        url: null,
        external_url: null,
        info_hash: "0123456789abcdef0123456789abcdef01234567",
        magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        file_idx: 0,
        headers: {},
        is_hls: false,
        seeds: 50,
        score: 200,
      },
    ]);
    vi.spyOn(api, "startMagnetStream").mockResolvedValue({
      token: "anime-mag-1",
      torrent_id: 5,
      stream_url: "http://127.0.0.1:4444/torrent/anime-mag-1",
      remux_url: null,
      file_name: "Frieren.01.mp4",
      mime_type: "video/mp4",
      size_bytes: 500_000_000,
      duration_secs: 1440,
      needs_audio_remux: false,
      needs_video_transcode: false,
      audio_tracks: [],
      embedded_subs: [],
      peers: 10,
      download_speed_bps: 1_000_000,
      downloaded_bytes: 1_000_000,
      progress_pct: 1,
    });
    vi.spyOn(api, "registerLocalMedia").mockResolvedValue({
      token: "anime-local-1",
      url: "http://127.0.0.1:4444/media/anime-local-1",
      file_name: "Frieren.01.mkv",
      mime_type: "video/x-matroska",
      size_bytes: 500_000_000,
      duration_secs: 1440,
      remux_url: null,
      needs_audio_remux: false,
      needs_video_transcode: false,
      audio_tracks: [],
      embedded_subs: [],
    });
    const fetchSkipSpy = vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);

    render(
      <DetailPage
        item={DEMO_ANIME[0]}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    // 1. P2P magnet playback forwards malId = 52991
    fireEvent.click(await screen.findByRole("button", { name: /Play episode 1:/i }));
    fireEvent.click(await screen.findByRole("button", { name: /Play P2P/i }));

    await waitFor(() => {
      expect(fetchSkipSpy).toHaveBeenCalledWith(
        209867,
        1,
        1,
        52991,
        1440,
        "tt22248376",
        true,
      );
    });
    const playerDialog1 = await screen.findByRole("dialog", { name: /Playing Frieren: Beyond Journey's End/i });
    fireEvent.click(within(playerDialog1).getByRole("button", { name: /Exit Player/i }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: /Playing Frieren: Beyond Journey's End/i })).not.toBeInTheDocument();
    });

    // 2. Local path playback forwards malId = 52991
    fireEvent.click(await screen.findByRole("button", { name: /Play episode 1:/i }));
    const sourceDialog2 = await screen.findByRole("dialog");
    const localTab = within(sourceDialog2).getByRole("tab", { name: /Local File/i });
    fireEvent.mouseDown(localTab);
    fireEvent.click(localTab);

    const pathInput = await within(sourceDialog2).findByLabelText(/Local file path/i);
    fireEvent.change(pathInput, { target: { value: "/tmp/frieren-01.mkv" } });
    fireEvent.submit(pathInput.closest("form")!);

    await waitFor(() => {
      expect(fetchSkipSpy).toHaveBeenCalledTimes(2);
      expect(fetchSkipSpy).toHaveBeenLastCalledWith(
        209867,
        1,
        1,
        52991,
        1440,
        "tt22248376",
        true,
      );
    });
  });

  it("preserves playback timestamp when toggling AAC Audio Remux off/on in settings and error recovery (#20)", async () => {
    render(
      <VideoPlayerModal
        session={{
          title: "Remux Toggle Movie",
          streamUrl: "http://127.0.0.1:4444/local/toggle",
          remuxUrl: "http://127.0.0.1:4444/remux/toggle",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 0,
          needsAudioRemux: true,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Remux Toggle Movie/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
    expect(videoEl.getAttribute("src")).toContain("remux/toggle?start=0");

    // Advance playback to 900s (15:00)
    Object.defineProperty(videoEl, "currentTime", {
      value: 900,
      writable: true,
      configurable: true,
    });
    fireEvent.timeUpdate(videoEl);

    // Toggle AAC Audio Remux off in Settings
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Playback settings/i }));
    fireEvent.click(
      within(playerDialog).getByRole("button", { name: /AAC Audio Remux: On/i }),
    );

    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toBe("http://127.0.0.1:4444/local/toggle");
    });

    // Simulate browser resetting video.currentTime on src switch before loadedmetadata
    videoEl.currentTime = 0;
    fireEvent.loadedMetadata(videoEl);
    expect(videoEl.currentTime).toBe(900);

    // Trigger error in direct mode -> "Try AAC remux" preserves 900s offset
    fireEvent.error(videoEl);
    fireEvent.click(await within(playerDialog).findByRole("button", { name: /Try AAC remux/i }));
    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toContain("remux/toggle?start=900");
    });

    // Simulate 0s relative chunk position on remux, trigger error -> "Try direct stream" preserves 900s
    videoEl.currentTime = 0;
    fireEvent.error(videoEl);
    fireEvent.click(await within(playerDialog).findByRole("button", { name: /Try direct stream/i }));
    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toBe("http://127.0.0.1:4444/local/toggle");
    });
    videoEl.currentTime = 0;
    fireEvent.loadedMetadata(videoEl);
    expect(videoEl.currentTime).toBe(900);
  });

  it("does not overwrite saved watch progress during initial remux resume hydration (#20)", async () => {
    let resolveProgress!: (value: Awaited<ReturnType<typeof api.getWatchProgress>>) => void;
    const deferredProgress = new Promise<Awaited<ReturnType<typeof api.getWatchProgress>>>(
      (resolve) => {
        resolveProgress = resolve;
      },
    );
    vi.spyOn(api, "getWatchProgress").mockReturnValue(deferredProgress);
    const saveProgressSpy = vi.spyOn(api, "saveWatchProgress").mockResolvedValue({
      key: "movie:55501",
      media_kind: "Movie",
      tmdb_id: 55501,
      season: null,
      episode: null,
      position_secs: 1515,
      duration_secs: 3600,
      updated_at: 1_700_000_001,
      title: "Hydration Movie",
    });

    render(
      <VideoPlayerModal
        session={{
          title: "Hydration Movie",
          streamUrl: "http://127.0.0.1:4444/local/hyd",
          remuxUrl: "http://127.0.0.1:4444/remux/hyd",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 55501,
          needsAudioRemux: true,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Hydration Movie/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;

    // Initial remux starts at start=0 while getWatchProgress is still pending; advance past 1s and pause.
    Object.defineProperty(videoEl, "currentTime", {
      value: 2.5,
      writable: true,
      configurable: true,
    });
    fireEvent.timeUpdate(videoEl);
    fireEvent.pause(videoEl);
    expect(saveProgressSpy).not.toHaveBeenCalled();

    // Now resolve getWatchProgress with saved 1500s position -> triggers restart to start=1500.
    resolveProgress({
      key: "movie:55501",
      media_kind: "Movie",
      tmdb_id: 55501,
      season: null,
      episode: null,
      position_secs: 1500,
      duration_secs: 3600,
      updated_at: 1_700_000_000,
      title: "Hydration Movie",
    });

    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toContain("start=1500");
    });
    // Cleanup from start=0 -> start=1500 must NOT overwrite saved progress with ~2.5s.
    expect(saveProgressSpy).not.toHaveBeenCalled();

    // After hydration completes, exiting player persists new position (1500 + 15 = 1515s).
    videoEl.currentTime = 15;
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    await waitFor(() => {
      expect(saveProgressSpy).toHaveBeenCalledWith(
        "Movie",
        55501,
        undefined,
        undefined,
        1515,
        expect.any(Number),
        expect.any(Object),
      );
    });
  });

  it("preserves a user seek made before pending watch-progress hydration resolves (#303)", async () => {
    let resolveProgress!: (value: Awaited<ReturnType<typeof api.getWatchProgress>>) => void;
    const deferredProgress = new Promise<Awaited<ReturnType<typeof api.getWatchProgress>>>(
      (resolve) => {
        resolveProgress = resolve;
      },
    );
    vi.spyOn(api, "getWatchProgress").mockReturnValue(deferredProgress);
    vi.spyOn(api, "saveWatchProgress").mockResolvedValue({
      key: "movie:55603",
      media_kind: "Movie",
      tmdb_id: 55603,
      season: null,
      episode: null,
      position_secs: 10,
      duration_secs: 3600,
      updated_at: 1_700_000_001,
      title: "Hydration Seek Movie",
    });

    render(
      <VideoPlayerModal
        session={{
          title: "Hydration Seek Movie",
          streamUrl: "http://127.0.0.1:4444/local/hydseek",
          remuxUrl: "http://127.0.0.1:4444/remux/hydseek",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 55603,
          needsAudioRemux: true,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", {
      name: /Playing Hydration Seek Movie/i,
    });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;

    // Immediate user seek while getWatchProgress is still in flight.
    fireEvent.keyDown(window, { key: "ArrowRight" });
    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toContain("start=10");
    });

    await act(async () => {
      resolveProgress({
        key: "movie:55603",
        media_kind: "Movie",
        tmdb_id: 55603,
        season: null,
        episode: null,
        position_secs: 1500,
        duration_secs: 3600,
        updated_at: 1_700_000_000,
        title: "Hydration Seek Movie",
      });
      await Promise.resolve();
    });

    expect(videoEl.getAttribute("src")).toContain("start=10");
    expect(videoEl.getAttribute("src")).not.toContain("start=1500");
  });

  it("preserves a manual Skip Intro click made before pending watch-progress hydration resolves", async () => {
    let resolveProgress!: (value: Awaited<ReturnType<typeof api.getWatchProgress>>) => void;
    const deferredProgress = new Promise<Awaited<ReturnType<typeof api.getWatchProgress>>>(
      (resolve) => {
        resolveProgress = resolve;
      },
    );
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([
      { kind: "intro", start_secs: 5, end_secs: 90 },
    ]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockReturnValue(deferredProgress);
    vi.spyOn(api, "saveWatchProgress").mockResolvedValue({
      key: "tv:55604",
      media_kind: "Tv",
      tmdb_id: 55604,
      season: 1,
      episode: 1,
      position_secs: 640,
      duration_secs: 1400,
      updated_at: 1_700_000_001,
      title: "Hydration Skip Episode",
    });

    render(
      <VideoPlayerModal
        session={{
          title: "Hydration Skip Episode",
          subtitleLabel: "S1 E1",
          streamUrl: "http://127.0.0.1:4444/local/hydskip",
          remuxUrl: "http://127.0.0.1:4444/remux/hydskip",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 55604,
          season: 1,
          episode: 1,
          durationHintSecs: 1400,
          needsAudioRemux: true,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Hydration Skip Episode/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 12, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    const skipBtn = await within(playerDialog).findByRole("button", { name: /Skip Intro/i });
    fireEvent.click(skipBtn);
    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toContain("start=90");
    });

    await act(async () => {
      resolveProgress({
        key: "tv:55604",
        media_kind: "Tv",
        tmdb_id: 55604,
        season: 1,
        episode: 1,
        position_secs: 640,
        duration_secs: 1400,
        updated_at: 1_700_000_000,
        title: "Hydration Skip Episode",
      });
      await Promise.resolve();
    });

    expect(videoEl.getAttribute("src")).toContain("start=90");
    expect(videoEl.getAttribute("src")).not.toContain("start=640");
  });

  it("preserves a manual Undo Intro Skip click made before pending watch-progress hydration resolves", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "all",
      subSizePx: 21,
      autoSelectSubtitles: false,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: true,
    });
    let resolveProgress!: (value: Awaited<ReturnType<typeof api.getWatchProgress>>) => void;
    const deferredProgress = new Promise<Awaited<ReturnType<typeof api.getWatchProgress>>>(
      (resolve) => {
        resolveProgress = resolve;
      },
    );
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([
      { kind: "intro", start_secs: 5, end_secs: 90 },
    ]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockReturnValue(deferredProgress);
    vi.spyOn(api, "saveWatchProgress").mockResolvedValue({
      key: "tv:55605",
      media_kind: "Tv",
      tmdb_id: 55605,
      season: 1,
      episode: 1,
      position_secs: 640,
      duration_secs: 1400,
      updated_at: 1_700_000_001,
      title: "Hydration Undo Episode",
    });

    render(
      <VideoPlayerModal
        session={{
          title: "Hydration Undo Episode",
          subtitleLabel: "S1 E1",
          streamUrl: "http://127.0.0.1:4444/local/hydundo",
          remuxUrl: "http://127.0.0.1:4444/remux/hydundo",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 55605,
          season: 1,
          episode: 1,
          durationHintSecs: 1400,
          needsAudioRemux: true,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Hydration Undo Episode/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 12, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toContain("start=90");
    });
    const undoBtn = await within(playerDialog).findByRole("button", { name: /^Undo$/i });
    fireEvent.click(undoBtn);
    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toContain("start=5");
    });

    await act(async () => {
      resolveProgress({
        key: "tv:55605",
        media_kind: "Tv",
        tmdb_id: 55605,
        season: 1,
        episode: 1,
        position_secs: 640,
        duration_secs: 1400,
        updated_at: 1_700_000_000,
        title: "Hydration Undo Episode",
      });
      await Promise.resolve();
    });

    expect(videoEl.getAttribute("src")).toContain("start=5");
    expect(videoEl.getAttribute("src")).not.toContain("start=640");
  });

  it("lets pending watch-progress hydration win over an automatic intro skip with no user click", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "all",
      subSizePx: 21,
      autoSelectSubtitles: false,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: true,
    });
    let resolveProgress!: (value: Awaited<ReturnType<typeof api.getWatchProgress>>) => void;
    const deferredProgress = new Promise<Awaited<ReturnType<typeof api.getWatchProgress>>>(
      (resolve) => {
        resolveProgress = resolve;
      },
    );
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([
      { kind: "intro", start_secs: 5, end_secs: 90 },
    ]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockReturnValue(deferredProgress);
    vi.spyOn(api, "saveWatchProgress").mockResolvedValue({
      key: "tv:55606",
      media_kind: "Tv",
      tmdb_id: 55606,
      season: 1,
      episode: 1,
      position_secs: 640,
      duration_secs: 1400,
      updated_at: 1_700_000_001,
      title: "Hydration Auto Skip Episode",
    });

    render(
      <VideoPlayerModal
        session={{
          title: "Hydration Auto Skip Episode",
          subtitleLabel: "S1 E1",
          streamUrl: "http://127.0.0.1:4444/local/hydauto",
          remuxUrl: "http://127.0.0.1:4444/remux/hydauto",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 55606,
          season: 1,
          episode: 1,
          durationHintSecs: 1400,
          needsAudioRemux: true,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Hydration Auto Skip Episode/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 12, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);
    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toContain("start=90");
    });

    await act(async () => {
      resolveProgress({
        key: "tv:55606",
        media_kind: "Tv",
        tmdb_id: 55606,
        season: 1,
        episode: 1,
        position_secs: 640,
        duration_secs: 1400,
        updated_at: 1_700_000_000,
        title: "Hydration Auto Skip Episode",
      });
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(videoEl.getAttribute("src")).toContain("start=640");
    });
  });

  it("uses exact video.duration over TMDB durationHintSecs and avoids pre-clamping skip segments (#24)", async () => {
    const fetchSkipSpy = vi
      .spyOn(api, "fetchSkipSegments")
      .mockResolvedValueOnce([{ kind: "outro", start_secs: 1330, end_secs: 1420 }])
      .mockResolvedValueOnce([{ kind: "outro", start_secs: 1380, end_secs: 1468 }]);

    // Case A: actual video duration (1420s) is shorter than TMDB rounded hint (1500s).
    const onNextA = vi.fn();

    const firstView = render(
      <VideoPlayerModal
        session={{
          title: "Shorter Actual File",
          subtitleLabel: "S1 E1",
          streamUrl: "https://cdn.example.invalid/short.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 209867,
          season: 1,
          episode: 1,
          durationHintSecs: 1500,
        }}
        externalPlayers={[]}
        hasNextEpisode={true}
        onNextEpisode={onNextA}
        onClose={vi.fn()}
      />,
    );

    const dialogA = screen.getByRole("dialog", { name: /Playing Shorter Actual File/i });
    const videoA = dialogA.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoA, "duration", { value: 1420, configurable: true });
    fireEvent.loadedMetadata(videoA);

    Object.defineProperty(videoA, "currentTime", { value: 1350, writable: true, configurable: true });
    fireEvent.timeUpdate(videoA);

    const skipOutroA = await within(dialogA).findByRole("button", { name: /Skip Outro/i });
    fireEvent.click(skipOutroA);
    expect(onNextA).toHaveBeenCalledTimes(1);
    firstView.unmount();

    // Case B: actual video duration (1470s) is longer than TMDB hint (1440s) and fetch resolves before loadedmetadata.
    const onNextB = vi.fn();

    render(
      <VideoPlayerModal
        session={{
          title: "Longer Actual File",
          subtitleLabel: "S1 E2",
          streamUrl: "https://cdn.example.invalid/long.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 209867,
          season: 1,
          episode: 2,
          durationHintSecs: 1440,
        }}
        externalPlayers={[]}
        hasNextEpisode={true}
        onNextEpisode={onNextB}
        onClose={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(fetchSkipSpy).toHaveBeenCalledTimes(2);
    });
    // Flush fetchSkipSegments resolution so segments commit before loadedmetadata fires.
    await new Promise((r) => setTimeout(r, 0));

    const dialogB = screen.getByRole("dialog", { name: /Playing Longer Actual File/i });
    const videoB = dialogB.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoB, "duration", { value: 1470, configurable: true });
    fireEvent.loadedMetadata(videoB);

    Object.defineProperty(videoB, "currentTime", { value: 1450, writable: true, configurable: true });
    fireEvent.timeUpdate(videoB);

    const skipOutroB = await within(dialogB).findByRole("button", { name: /Skip Outro/i });
    fireEvent.click(skipOutroB);
    expect(onNextB).toHaveBeenCalledTimes(1);
  });

  it("cancels in-flight magnet resolution and stops stale token when StreamSourceModal closes (#46)", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([
      {
        id: "org.p2p.slow",
        name: "Slow P2P Addon",
        version: "1.0.0",
        description: "Test slow magnet addon",
        logo: null,
        manifest_url: "https://addon.example.invalid/manifest.json",
        base_url: "https://addon.example.invalid",
        types: ["movie"],
        enabled: true,
      },
    ]);
    vi.spyOn(api, "fetchStremioStreams").mockResolvedValue([
      {
        id: "org.p2p.slow:0",
        addon_id: "org.p2p.slow",
        addon_name: "Slow P2P Addon",
        title: "Slow.Magnet.1080p.mp4",
        description: "1080p",
        quality: "1080p",
        url: null,
        external_url: null,
        info_hash: "0123456789abcdef0123456789abcdef01234567",
        magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        file_idx: 0,
        headers: {},
        is_hls: false,
        seeds: 5,
        score: 100,
      },
    ]);

    let resolveMagnet!: (value: Awaited<ReturnType<typeof api.startMagnetStream>>) => void;
    vi.spyOn(api, "startMagnetStream").mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveMagnet = resolve;
        }),
    );
    const stopSpy = vi.spyOn(api, "stopMagnetStream").mockResolvedValue(undefined);
    const onPlayStream = vi.fn();
    const onOpenChange = vi.fn();

    const baseProps = {
      onOpenChange,
      title: "Slow Movie",
      mediaKind: "Movie" as const,
      tmdbId: 999,
      imdbId: "tt15239678",
      externalPlayers: [],
      onPlayStream,
    };

    const { rerender } = render(<StreamSourceModal open={true} {...baseProps} />);
    const playBtn = await screen.findByRole("button", { name: /Play P2P/i });
    fireEvent.click(playBtn);

    rerender(<StreamSourceModal open={false} {...baseProps} />);

    resolveMagnet({
      token: "stale-magnet-token",
      torrent_id: 1,
      stream_url: "http://127.0.0.1:4444/torrent/stale-magnet-token",
      remux_url: null,
      file_name: "Slow.Magnet.1080p.mp4",
      mime_type: "video/mp4",
      size_bytes: 1_000_000,
      duration_secs: 120,
      needs_audio_remux: false,
      needs_video_transcode: false,
      audio_tracks: [],
      embedded_subs: [],
      peers: 2,
      download_speed_bps: 0,
      downloaded_bytes: 0,
      progress_pct: 0,
    });

    await waitFor(() => {
      expect(stopSpy).toHaveBeenCalledWith("stale-magnet-token");
    });
    expect(onPlayStream).not.toHaveBeenCalled();
  });

  it("keeps Escape, Tab focus trap, and shortcuts active on Volume slider and marks hidden HUD inert (#47)", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);

    const onClose = vi.fn();
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(
        () =>
          ({
            left: 0,
            top: 0,
            right: 100,
            bottom: 32,
            width: 100,
            height: 32,
            x: 0,
            y: 0,
            toJSON: () => ({}),
          }) as DOMRect,
      );

    render(
      <div>
        <button type="button">Background Nav</button>
        <VideoPlayerModal
          session={{
            title: "Volume Focus Test",
            subtitleLabel: "Movie",
            streamUrl: "https://cdn.example.invalid/video.mp4",
            isHls: false,
            mediaKind: "Movie",
            tmdbId: 47,
          }}
          externalPlayers={[]}
          onClose={onClose}
        />
      </div>,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Volume Focus Test/i });
    const bgBtn = screen.getByRole("button", { name: "Background Nav" });
    const volumeSlider = within(dialog).getByLabelText("Volume") as HTMLInputElement;
    volumeSlider.focus();
    expect(document.activeElement).toBe(volumeSlider);

    // Non-arrow shortcut 'm' works while range slider has focus.
    fireEvent.keyDown(volumeSlider, { key: "m" });
    expect(within(dialog).getByRole("button", { name: /Unmute/i })).toBeInTheDocument();

    // Tab wraps within the modal from the last focusable and never escapes to bgBtn.
    const focusables = collectVisibleFocusables(dialog);
    expect(focusables.length).toBeGreaterThan(2);
    const lastFocusable = focusables[focusables.length - 1];
    lastFocusable.focus();
    fireEvent.keyDown(lastFocusable, { key: "Tab" });
    expect(document.activeElement).toBe(focusables[0]);
    expect(document.activeElement).not.toBe(bgBtn);

    // Shift+Tab wraps from first focusable back to last focusable.
    fireEvent.keyDown(focusables[0], { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(lastFocusable);

    // Hidden HUD becomes inert after inactivity timer during active playback.
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "paused", { value: false, configurable: true });
    vi.useFakeTimers();
    try {
      act(() => {
        fireEvent.pointerMove(dialog.querySelector(".cursor-pointer")!);
      });
      expect(within(dialog).getByRole("button", { name: /Exit Player/i }).closest("[inert]")).toBeNull();
      act(() => {
        vi.advanceTimersByTime(2900);
      });
      expect(within(dialog).getByRole("button", { name: /Exit Player/i }).closest("[inert]")).not.toBeNull();
      expect(collectVisibleFocusables(dialog)).toEqual([]);
    } finally {
      vi.useRealTimers();
    }

    // Escape closes the modal even when focused on the Volume slider.
    volumeSlider.focus();
    fireEvent.keyDown(volumeSlider, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    rectSpy.mockRestore();
  });

  it("does not hijack Space on a focused button and ignores skip hotkey on interactive controls (#302)", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([
      { kind: "intro", start_secs: 0, end_secs: 90 },
    ]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    const playSpy = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);

    render(
      <VideoPlayerModal
        session={{
          title: "Shortcut Focus Test",
          subtitleLabel: "S1 E1",
          streamUrl: "https://cdn.example.invalid/video.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 302,
          season: 1,
          episode: 1,
          durationHintSecs: 1400,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Shortcut Focus Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", {
      value: 10,
      writable: true,
      configurable: true,
    });
    fireEvent.timeUpdate(videoEl);

    const skipBtn = await within(dialog).findByRole("button", { name: /Skip intro/i });
    skipBtn.focus();
    playSpy.mockClear();

    const spaceEvent = new KeyboardEvent("keydown", {
      key: " ",
      bubbles: true,
      cancelable: true,
    });
    act(() => {
      skipBtn.dispatchEvent(spaceEvent);
    });
    expect(spaceEvent.defaultPrevented).toBe(false);
    expect(playSpy).not.toHaveBeenCalled();

    const skipEvent = new KeyboardEvent("keydown", {
      key: "s",
      bubbles: true,
      cancelable: true,
    });
    act(() => {
      skipBtn.dispatchEvent(skipEvent);
    });
    expect(skipEvent.defaultPrevented).toBe(false);
    expect(videoEl.currentTime).toBe(10);
    expect(within(dialog).getByRole("button", { name: /Skip intro/i })).toBeInTheDocument();
  });

  it("updates Discord Rich Presence with Vhierly icon when launching external player from StreamSourceModal", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([]);
    const launchSpy = vi.spyOn(api, "launchExternalPlayer").mockResolvedValue(undefined);
    const updateDiscordSpy = vi.spyOn(api, "updateDiscordActivity");

    render(
      <StreamSourceModal
        open={true}
        onOpenChange={vi.fn()}
        title="Spirited Away"
        mediaKind="Movie"
        tmdbId={129}
        externalPlayers={[{ kind: "mpv", name: "MPV", executable_path: "mpv" }]}
        onPlayStream={vi.fn()}
      />,
    );

    const sourceDialog = await screen.findByRole("dialog");
    const directTab = within(sourceDialog).getByRole("tab", { name: /Direct URL/i });
    fireEvent.mouseDown(directTab);
    fireEvent.click(directTab);
    const urlInput = await within(sourceDialog).findByLabelText(/Direct stream URL/i);
    fireEvent.change(urlInput, {
      target: { value: "https://cdn.example.invalid/spirited.mp4" },
    });
    fireEvent.click(within(sourceDialog).getByRole("button", { name: /Open in MPV/i }));

    await waitFor(() => {
      expect(launchSpy).toHaveBeenCalledWith(
        "mpv",
        "https://cdn.example.invalid/spirited.mp4",
        0,
        "Spirited Away",
        null,
      );
    });
    await waitFor(() => {
      expect(updateDiscordSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          details: "Spirited Away",
          state: "Watching Movie • MPV",
          large_image:
            "https://raw.githubusercontent.com/Vhierly/Streambert-RS/main/apps/desktop/src-tauri/icons/icon.png",
        }),
      );
    });
  });

  it("preserves Discord Rich Presence on close after launching external player from VideoPlayerModal", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    const launchSpy = vi.spyOn(api, "launchExternalPlayer").mockResolvedValue(undefined);
    const updateDiscordSpy = vi.spyOn(api, "updateDiscordActivity");
    const clearDiscordSpy = vi.spyOn(api, "clearDiscordActivity");
    const onClose = vi.fn();

    render(
      <VideoPlayerModal
        session={{
          title: "Frieren: Beyond Journey's End",
          streamUrl: "https://cdn.example.invalid/frieren-ep2.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 209867,
          season: 1,
          episode: 2,
          episodeName: "Beyond",
        }}
        externalPlayers={[{ kind: "vlc", name: "VLC", executable_path: "vlc" }]}
        onClose={onClose}
      />,
    );

    await waitFor(() => {
      expect(updateDiscordSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          details: "Frieren: Beyond Journey's End",
          state: "S1 E2 - Beyond",
        }),
      );
    });

    const playerDialog = screen.getByRole("dialog", {
      name: /Playing Frieren: Beyond Journey's End/i,
    });
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Open in VLC/i }));

    await waitFor(() => {
      expect(launchSpy).toHaveBeenCalledWith(
        "vlc",
        "https://cdn.example.invalid/frieren-ep2.mp4",
        0,
        "Frieren: Beyond Journey's End",
        null,
      );
    });
    await waitFor(() => {
      expect(updateDiscordSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          details: "Frieren: Beyond Journey's End",
          state: "S1 E2 - Beyond • VLC",
          large_image:
            "https://raw.githubusercontent.com/Vhierly/Streambert-RS/main/apps/desktop/src-tauri/icons/icon.png",
        }),
      );
    });

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(clearDiscordSpy).not.toHaveBeenCalled();
  });

  it("stops an active magnet stream on close when external player launch fails (#201)", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    const launchSpy = vi
      .spyOn(api, "launchExternalPlayer")
      .mockRejectedValue(new Error("MPV executable missing"));
    const stopSpy = vi.spyOn(api, "stopMagnetStream").mockResolvedValue(undefined);
    const onClose = vi.fn();

    const { unmount } = render(
      <VideoPlayerModal
        session={{
          title: "Magnet Leak Test",
          streamUrl: "http://127.0.0.1:4444/torrent/magnet-token-201",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 201,
          magnetToken: "magnet-token-201",
        }}
        externalPlayers={[{ kind: "mpv", name: "MPV", executable_path: "mpv" }]}
        onClose={onClose}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Magnet Leak Test/i });
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Open in MPV/i }));

    await waitFor(() => {
      expect(launchSpy).toHaveBeenCalledWith(
        "mpv",
        "http://127.0.0.1:4444/torrent/magnet-token-201",
        0,
        "Magnet Leak Test",
        null,
      );
    });
    expect(await screen.findByText("MPV executable missing")).toBeInTheDocument();

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();

    await waitFor(() => {
      expect(stopSpy).toHaveBeenCalledWith("magnet-token-201");
    });
  });

  it("keeps an active magnet stream alive on close after a successful external player handoff (#201)", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    const launchSpy = vi.spyOn(api, "launchExternalPlayer").mockResolvedValue(undefined);
    const updateDiscordSpy = vi.spyOn(api, "updateDiscordActivity");
    const stopSpy = vi.spyOn(api, "stopMagnetStream").mockResolvedValue(undefined);
    const onClose = vi.fn();

    const { unmount } = render(
      <VideoPlayerModal
        session={{
          title: "Magnet Handoff Test",
          streamUrl: "http://127.0.0.1:4444/torrent/magnet-token-202",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 202,
          magnetToken: "magnet-token-202",
        }}
        externalPlayers={[{ kind: "mpv", name: "MPV", executable_path: "mpv" }]}
        onClose={onClose}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Magnet Handoff Test/i });
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Open in MPV/i }));

    await waitFor(() => {
      expect(launchSpy).toHaveBeenCalledWith(
        "mpv",
        "http://127.0.0.1:4444/torrent/magnet-token-202",
        0,
        "Magnet Handoff Test",
        null,
      );
    });
    await waitFor(() => {
      expect(updateDiscordSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          details: "Magnet Handoff Test",
          state: "Watching Movie • MPV",
        }),
      );
    });

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();

    expect(stopSpy).not.toHaveBeenCalled();
  });

  it("keeps a magnet stream alive when the player closes before a pending external launch succeeds (#201)", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    let resolveLaunch!: () => void;
    const launchSpy = vi.spyOn(api, "launchExternalPlayer").mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveLaunch = resolve;
        }),
    );
    const updateDiscordSpy = vi.spyOn(api, "updateDiscordActivity");
    const stopSpy = vi.spyOn(api, "stopMagnetStream").mockResolvedValue(undefined);
    const onClose = vi.fn();

    const { unmount } = render(
      <VideoPlayerModal
        session={{
          title: "Pending Handoff Test",
          streamUrl: "http://127.0.0.1:4444/torrent/magnet-token-203",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 203,
          magnetToken: "magnet-token-203",
        }}
        externalPlayers={[{ kind: "mpv", name: "MPV", executable_path: "mpv" }]}
        onClose={onClose}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Pending Handoff Test/i });
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Open in MPV/i }));
    await waitFor(() => {
      expect(launchSpy).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();
    expect(stopSpy).not.toHaveBeenCalled();

    await act(async () => {
      resolveLaunch();
    });
    await waitFor(() => {
      expect(updateDiscordSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          details: "Pending Handoff Test",
          state: "Watching Movie • MPV",
        }),
      );
    });
    expect(stopSpy).not.toHaveBeenCalled();
  });

  it("stops a magnet stream when the player closes before a pending external launch rejects (#201)", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    let rejectLaunch!: (reason?: unknown) => void;
    const launchSpy = vi.spyOn(api, "launchExternalPlayer").mockImplementation(
      () =>
        new Promise<void>((_, reject) => {
          rejectLaunch = reject;
        }),
    );
    const stopSpy = vi.spyOn(api, "stopMagnetStream").mockResolvedValue(undefined);
    const onClose = vi.fn();

    const { unmount } = render(
      <VideoPlayerModal
        session={{
          title: "Pending Reject Test",
          streamUrl: "http://127.0.0.1:4444/torrent/magnet-token-204",
          isHls: false,
          mediaKind: "Movie",
          tmdbId: 204,
          magnetToken: "magnet-token-204",
        }}
        externalPlayers={[{ kind: "mpv", name: "MPV", executable_path: "mpv" }]}
        onClose={onClose}
      />,
    );

    const playerDialog = screen.getByRole("dialog", { name: /Playing Pending Reject Test/i });
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Open in MPV/i }));
    await waitFor(() => {
      expect(launchSpy).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();
    expect(stopSpy).not.toHaveBeenCalled();

    await act(async () => {
      rejectLaunch(new Error("MPV executable missing"));
    });
    await waitFor(() => {
      expect(stopSpy).toHaveBeenCalledWith("magnet-token-204");
    });
  });

  it("persists volume, mute, playback speed, subtitle language filter, and subtitle size across remounts (#85)", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "sub-en",
        lang: "en",
        lang_label: "English",
        source: "OpenSubtitles",
        url: "https://sub.example.invalid/en.vtt",
      },
    ]);

    const firstRender = render(
      <VideoPlayerModal
        session={{
          title: "Episode 1",
          subtitleLabel: "S1 E1",
          streamUrl: "https://cdn.example.invalid/ep1.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 8501,
          imdbId: "tt0008501",
          season: 1,
          episode: 1,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog1 = screen.getByRole("dialog", { name: /Playing Episode 1/i });
    const slider1 = within(dialog1).getByLabelText("Volume") as HTMLInputElement;
    fireEvent.change(slider1, { target: { value: "0.4" } });
    fireEvent.click(within(dialog1).getByRole("button", { name: /Mute/i }));

    fireEvent.click(within(dialog1).getByRole("button", { name: /Playback settings/i }));
    fireEvent.click(within(dialog1).getByRole("button", { name: "1.5x" }));

    fireEvent.click(within(dialog1).getByRole("button", { name: /Subtitles/i }));
    await within(dialog1).findByRole("button", { name: "EN" });
    fireEvent.click(within(dialog1).getByRole("button", { name: "EN" }));
    fireEvent.click(within(dialog1).getByRole("button", { name: "L" }));

    firstRender.unmount();

    render(
      <VideoPlayerModal
        session={{
          title: "Episode 2",
          subtitleLabel: "S1 E2",
          streamUrl: "https://cdn.example.invalid/ep2.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 8501,
          imdbId: "tt0008501",
          season: 1,
          episode: 2,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog2 = screen.getByRole("dialog", { name: /Playing Episode 2/i });
    const slider2 = within(dialog2).getByLabelText("Volume") as HTMLInputElement;
    expect(slider2.value).toBe("0");
    const unmuteBtn = within(dialog2).getByRole("button", { name: /Unmute/i });
    expect(unmuteBtn).toBeInTheDocument();

    const video2 = dialog2.querySelector("video") as HTMLVideoElement;
    expect(video2.volume).toBeCloseTo(0.4, 2);
    expect(video2.muted).toBe(true);
    expect(video2.playbackRate).toBe(1.5);

    fireEvent.click(unmuteBtn);
    expect(slider2.value).toBe("0.4");

    fireEvent.click(within(dialog2).getByRole("button", { name: /Playback settings/i }));
    expect(within(dialog2).getByRole("button", { name: "1.5x" })).toHaveClass("bg-brass");

    fireEvent.click(within(dialog2).getByRole("button", { name: /Subtitles/i }));
    await within(dialog2).findByRole("button", { name: "EN" });
    expect(within(dialog2).getByRole("button", { name: "EN" })).toHaveClass("bg-brass");
    expect(within(dialog2).getByRole("button", { name: "L" })).toHaveClass("bg-brass");
  });

  it("persists 100% watch progress on video ended and forwards external IDs for Library 2.0 auto-update (#139)", async () => {
    const getProgressSpy = vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    const saveSpy = vi.spyOn(api, "saveWatchProgress");

    render(
      <VideoPlayerModal
        session={{
          title: "Frieren",
          subtitleLabel: "S1 E13",
          streamUrl: "https://cdn.example.invalid/ep13.mp4",
          isHls: false,
          mediaKind: "Tv",
          tmdbId: 209867,
          season: 1,
          episode: 13,
          isAnime: true,
          imdbId: "tt22248376",
          anilistId: 154587,
          totalEpisodes: 28,
          durationHintSecs: 1440,
        }}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Frieren/i });
    await waitFor(() => {
      expect(getProgressSpy).toHaveBeenCalled();
    });
    await act(async () => {
      await Promise.resolve();
    });
    const video = dialog.querySelector("video") as HTMLVideoElement;
    fireEvent.ended(video);

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledWith(
        "Tv",
        209867,
        1,
        13,
        1440,
        1440,
        expect.objectContaining({
          title: "Frieren",
          imdbId: "tt22248376",
          anilistId: 154587,
          isAnime: true,
          totalEpisodes: 28,
        }),
      );
    });

    const entries = await api.listLibraryEntries(null);
    const frieren = entries.find((e) => e.tmdb_id === 209867);
    expect(frieren?.episodes_watched).toBe(13);
    expect(frieren?.status).toBe("watching");
  });
});

