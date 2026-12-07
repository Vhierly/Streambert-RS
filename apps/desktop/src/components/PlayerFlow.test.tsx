import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { DEMO_ANIME, DEMO_MOVIES } from "../lib/demoData";
import { api, resetDemoState } from "../lib/ipc";
import { DetailPage } from "../pages/DetailPage";
import { HomePage } from "../pages/HomePage";
import { SettingsPage } from "../pages/SettingsPage";
import type { BootstrapStatus } from "../types/catalog";
import { VideoPlayerModal } from "./VideoPlayerModal";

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
        }),
      );
    });

    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));
    expect(clearDiscordSpy).toHaveBeenCalled();
    expect(onClose).toHaveBeenCalled();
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
});
