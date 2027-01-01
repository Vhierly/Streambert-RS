import { beforeEach, describe, expect, it, vi } from "vitest";
import { resolveMediaImageUrl } from "../types/catalog";
import { api, isDemoMode, isTauriRuntime, resetDemoState } from "./ipc";

describe("IPC layer and Demo Mode bridge", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();
  });

  it("detects non-Tauri runtime in jsdom and routes api calls through Demo Mode without throwing", async () => {
    expect(isTauriRuntime()).toBe(false);
    expect(isDemoMode()).toBe(true);

    const trending = await api.fetchHomeTrending();
    expect(trending.hero).not.toBeNull();
    expect(trending.trending_all.length).toBeGreaterThanOrEqual(4);
    expect(trending.trending_movies.length).toBeGreaterThanOrEqual(4);
    expect(trending.trending_tv.length).toBeGreaterThanOrEqual(4);
  });

  it("starts with has_tmdb_token=true when ?demo=1 and manages token transitions without leaking raw token", async () => {
    window.history.replaceState({}, "", "/?demo=1");
    resetDemoState();
    const demoBoot = await api.bootstrap();
    expect(demoBoot.has_tmdb_token).toBe(true);

    window.history.replaceState({}, "", "/");
    resetDemoState();
    const freshBoot = await api.bootstrap();
    expect(freshBoot.has_tmdb_token).toBe(false);

    const secretToken = "tmdb_read_token_super_secret_12345";
    const afterSet = await api.setTmdbToken(secretToken);
    expect(afterSet.has_tmdb_token).toBe(true);
    expect(JSON.stringify(afterSet)).not.toContain(secretToken);

    const afterClear = await api.clearTmdbToken();
    expect(afterClear.has_tmdb_token).toBe(false);

    await expect(api.setTmdbToken("   ")).rejects.toThrow();
  });

  it("validates TMDB tokens in Demo Mode with explicit or stored credentials", async () => {
    const token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJl";
    await expect(api.testTmdbToken()).rejects.toThrow(/No TMDB token is saved/i);
    await expect(api.testTmdbToken("   ")).rejects.toThrow(/No TMDB token is saved/i);
    await expect(api.testTmdbToken(token)).resolves.toBeUndefined();
    await api.setTmdbToken(token);
    await expect(api.testTmdbToken()).resolves.toBeUndefined();
    await expect(api.testTmdbToken("   ")).resolves.toBeUndefined();
  });

  it("filters discoverCatalog by AnimeTv mode and min_rating", async () => {
    const allAnime = await api.discoverCatalog(
      {
        mode: "AnimeTv",
        genres: [],
        year_preset: "",
        min_rating: 0,
        provider_id: null,
        orig_lang: "",
        sort_by: "PopularityDesc",
      },
      1,
      "US",
      null,
    );

    expect(allAnime.media_kind).toBe("Tv");
    expect(allAnime.results.length).toBeGreaterThanOrEqual(2);
    expect(allAnime.results.some((item) => (item.name ?? item.title ?? "").includes("Frieren"))).toBe(
      true,
    );
    for (const item of allAnime.results) {
      expect(item.original_language).toBe("ja");
      expect(item.genre_ids).toContain(16);
    }

    const highRatedAnime = await api.discoverCatalog(
      {
        mode: "AnimeTv",
        genres: [],
        year_preset: "",
        min_rating: 8.8,
        provider_id: null,
        orig_lang: "",
        sort_by: "VoteAverageDesc",
      },
      1,
      "US",
      null,
    );
    expect(highRatedAnime.results.length).toBeGreaterThan(0);
    for (const item of highRatedAnime.results) {
      expect(item.vote_average ?? 0).toBeGreaterThanOrEqual(8.8);
    }
  });

  it("filters smartSearch by SearchTab (Anime, Person, Movie)", async () => {
    const animeResults = await api.smartSearch("Frieren", 1, "Anime");
    expect(animeResults.results.length).toBeGreaterThanOrEqual(1);
    expect(animeResults.results[0].name).toContain("Frieren");

    const personResults = await api.smartSearch("Denis", 1, "Person");
    expect(personResults.results.length).toBeGreaterThanOrEqual(1);
    expect(personResults.results[0].media_type).toBe("person");

    const movieResults = await api.smartSearch("Dune", 1, "Movie");
    expect(movieResults.results.length).toBeGreaterThanOrEqual(1);
    for (const item of movieResults.results) {
      expect(item.media_type).toBe("movie");
    }

    const animeMismatch = await api.smartSearch("Dune", 1, "Anime");
    expect(animeMismatch.results).toHaveLength(0);
  });

  it("validates DoH settings in Demo Mode and simulates connectivity probe", async () => {
    await expect(
      api.setDohSettings({
        enabled: true,
        provider: "custom",
        custom_url: "http://insecure.example/dns-query",
      }),
    ).rejects.toThrow();

    const applied = await api.setDohSettings({
      enabled: true,
      provider: "quad9",
      custom_url: "",
    });
    expect(applied.ok).toBe(true);
    expect(applied.settings.enabled).toBe(true);
    expect(applied.settings.provider).toBe("quad9");
    expect(applied.active_server).toContain("https://");

    const persisted = await api.getDohSettings();
    expect(persisted.provider).toBe("quad9");
    expect(persisted.enabled).toBe(true);

    const probe = await api.testDohConnection();
    expect(probe.ok).toBe(true);
    expect(probe.latency_ms).toBeGreaterThanOrEqual(0);
    expect(probe.error).toBeNull();
  });

  it("fetches demo media detail with AniList seasons, TV season episodes, and person credits", async () => {
    const animeDetail = await api.fetchMediaDetail("Tv", 209867);
    expect(animeDetail.is_anime).toBe(true);
    expect(Array.isArray(animeDetail.anilist_seasons)).toBe(true);
    expect((animeDetail.anilist_seasons as unknown[]).length).toBeGreaterThanOrEqual(2);

    const season = await api.fetchTvSeason(209867, 1);
    expect(Array.isArray(season.episodes)).toBe(true);
    expect((season.episodes as unknown[]).length).toBeGreaterThan(0);

    const person = await api.fetchPersonCredits(137427);
    expect(person.name).toBeTruthy();
    expect(person.combined_credits).toBeTruthy();
  });

  it("resolves SVG data URIs unchanged and prefixes TMDB image paths", () => {
    const svgUri = "data:image/svg+xml;utf8,%3Csvg%3E%3C/svg%3E";
    expect(resolveMediaImageUrl(svgUri)).toBe(svgUri);
    expect(resolveMediaImageUrl("https://example.com/poster.png")).toBe(
      "https://example.com/poster.png",
    );
    expect(resolveMediaImageUrl("/abc.jpg")).toBe("https://image.tmdb.org/t/p/w500/abc.jpg");
    expect(resolveMediaImageUrl("/abc.jpg", "w1280")).toBe(
      "https://image.tmdb.org/t/p/w1280/abc.jpg",
    );
    expect(resolveMediaImageUrl(null)).toBeNull();
    expect(resolveMediaImageUrl("   ")).toBeNull();
  });

  it("invokes Tauri core with exact snake_case command names and camelCase args when __TAURI_INTERNALS__ is present", async () => {
    vi.resetModules();
    const invokeMock = vi.fn().mockResolvedValue({ page: 1, total_pages: 1, results: [] });
    vi.doMock("@tauri-apps/api/core", () => ({
      invoke: invokeMock,
    }));

    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    const tauriIpc = await import("./ipc");
    expect(tauriIpc.isTauriRuntime()).toBe(true);

    const filters = {
      mode: "Movie" as const,
      genres: [878],
      year_preset: "2024",
      min_rating: 7.5,
      provider_id: 8,
      orig_lang: "en",
      sort_by: "PopularityDesc" as const,
    };
    await tauriIpc.api.discoverCatalog(filters, 2, "US", "2026-01-01");
    expect(invokeMock).toHaveBeenCalledWith("discover_catalog", {
      filters,
      page: 2,
      watchRegion: "US",
      todayYmd: "2026-01-01",
    });

    await tauriIpc.api.fetchMediaDetail("Tv", 42);
    expect(invokeMock).toHaveBeenCalledWith("fetch_media_detail", {
      mediaKind: "Tv",
      id: 42,
    });

    await tauriIpc.api.fetchTvSeason(42, 1);
    expect(invokeMock).toHaveBeenCalledWith("fetch_tv_season", {
      tvId: 42,
      seasonNumber: 1,
    });

    await tauriIpc.api.fetchPersonCredits(99);
    expect(invokeMock).toHaveBeenCalledWith("fetch_person_credits", {
      personId: 99,
    });

    vi.doUnmock("@tauri-apps/api/core");
  });

  it("routes catalog queries through /__tmdb_proxy when ?liveProxy=1 without exposing tokens", async () => {
    window.history.replaceState({}, "", "/?liveProxy=1");
    resetDemoState();

    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith("/__tmdb_proxy/trending/")) {
        return new Response(
          JSON.stringify({
            results: [
              {
                id: 693134,
                media_type: "movie",
                title: "Dune: Part Two",
                backdrop_path: "/xOMo8BRK7PfcJv9JCnx7s5hj0PX.jpg",
                poster_path: "/1pdfLvkbY9ohJlCjQH2CZjjYVvJ.jpg",
                genre_ids: [878, 12],
                original_language: "en",
              },
            ],
          }),
          { status: 200 },
        );
      }
      if (url.startsWith("/__tmdb_proxy/discover/tv")) {
        return new Response(
          JSON.stringify({
            page: 1,
            total_pages: 1,
            results: [
              {
                id: 209867,
                name: "Frieren: Beyond Journey's End",
                poster_path: "/dqZENchTd7lp5zht7BdlqM7RBhD.jpg",
                genre_ids: [16, 18],
                original_language: "ja",
                origin_country: ["JP"],
              },
            ],
          }),
          { status: 200 },
        );
      }
      if (url.startsWith("/__tmdb_proxy/search/multi")) {
        return new Response(
          JSON.stringify({
            page: 1,
            total_pages: 1,
            results: [
              {
                id: 209867,
                media_type: "tv",
                name: "Frieren: Beyond Journey's End",
                genre_ids: [16],
                original_language: "ja",
                origin_country: ["JP"],
              },
              {
                id: 999,
                media_type: "movie",
                title: "Non Anime Movie",
                genre_ids: [18],
                original_language: "en",
              },
            ],
          }),
          { status: 200 },
        );
      }
      return new Response("{}", { status: 404 });
    });

    vi.stubGlobal("fetch", fetchMock);
    try {
      const boot = await api.bootstrap();
      expect(boot.has_tmdb_token).toBe(true);

      const home = await api.fetchHomeTrending();
      expect(home.hero?.title).toBe("Dune: Part Two");

      const animeDiscover = await api.discoverCatalog(
        {
          mode: "AnimeTv",
          genres: [],
          year_preset: "",
          min_rating: 0,
          provider_id: null,
          orig_lang: "en",
          sort_by: "PopularityDesc",
        },
        1,
        "US",
        "2026-12-06",
      );
      expect(animeDiscover.results[0]?.is_anime).toBe(true);
      expect(animeDiscover.results[0]?.media_type).toBe("tv");

      await api.discoverCatalog(
        {
          mode: "AnimeTv",
          genres: [],
          year_preset: "2020s",
          min_rating: 0,
          provider_id: null,
          orig_lang: "",
          sort_by: "ReleaseDateDesc",
        },
        1,
        "US",
        "2026-12-06",
      );
      const releaseUrl = fetchMock.mock.calls
        .map(([u]) => String(u))
        .find((u) => u.includes("sort_by=first_air_date.desc"));
      expect(releaseUrl).toBeDefined();
      expect(releaseUrl).toContain("first_air_date.gte=2020-01-01");
      expect(releaseUrl).toContain("first_air_date.lte=2026-12-06");
      expect(releaseUrl).not.toContain("2029-12-31");

      const searchAnime = await api.smartSearch("Frieren", 1, "Anime");
      expect(searchAnime.results).toHaveLength(1);
      expect(searchAnime.results[0]?.name).toContain("Frieren");

      for (const [callUrl] of fetchMock.mock.calls) {
        expect(String(callUrl)).toMatch(/^\/__tmdb_proxy\//);
        expect(String(callUrl)).not.toContain("Bearer");
      }
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("supports in-app Demo Preview inside Tauri runtime and exits Demo Preview when saving a real token", async () => {
    vi.resetModules();
    const invokeMock = vi.fn().mockResolvedValue({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.2.0",
    });
    vi.doMock("@tauri-apps/api/core", () => ({
      invoke: invokeMock,
    }));

    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    const tauriIpc = await import("./ipc");
    expect(tauriIpc.isTauriRuntime()).toBe(true);
    expect(tauriIpc.isDemoMode()).toBe(false);

    tauriIpc.setDemoPreview(true);
    expect(tauriIpc.isDemoMode()).toBe(true);
    const demoHome = await tauriIpc.api.fetchHomeTrending();
    expect(demoHome.hero).not.toBeNull();
    expect(invokeMock).not.toHaveBeenCalled();

    const bootAfterSave = await tauriIpc.api.setTmdbToken("real_tmdb_token_abc");
    expect(bootAfterSave.has_tmdb_token).toBe(true);
    expect(tauriIpc.isDemoMode()).toBe(false);
    expect(invokeMock).toHaveBeenCalledWith("set_tmdb_token", { token: "real_tmdb_token_abc" });

    vi.doUnmock("@tauri-apps/api/core");
  });

  it("plays seeded completed demo downloads in Demo Mode via registerLocalMedia", async () => {
    window.history.replaceState({}, "", "/?demo=1");
    resetDemoState();
    const snap = await api.getDownloadsSnapshot();
    const completed = snap.jobs.find((j) => j.status === "completed");
    expect(completed).toBeDefined();

    const registered = await api.registerLocalMedia(completed!.output_path);
    expect(registered.url).toMatch(/^https:\/\//);

    await expect(api.registerLocalMedia("D:\\unknown\\movie.mkv")).rejects.toThrow(/file picker/i);
  });

  it("invokes Backup & Restore Tauri commands with expected argument names when __TAURI_INTERNALS__ is present", async () => {
    vi.resetModules();
    const invokeMock = vi.fn().mockResolvedValue({});
    vi.doMock("@tauri-apps/api/core", () => ({
      invoke: invokeMock,
    }));

    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    const tauriIpc = await import("./ipc");

    await tauriIpc.api.exportAppBackup();
    expect(invokeMock).toHaveBeenCalledWith("export_app_backup", {});

    await tauriIpc.api.previewAppBackup('{"version":1}');
    expect(invokeMock).toHaveBeenCalledWith("preview_app_backup", {
      backupJson: '{"version":1}',
    });

    await tauriIpc.api.restoreAppBackup('{"version":1}', true);
    expect(invokeMock).toHaveBeenCalledWith("restore_app_backup", {
      backupJson: '{"version":1}',
      replaceExisting: true,
    });

    await tauriIpc.api.listLocalBackups();
    expect(invokeMock).toHaveBeenCalledWith("list_local_backups", {});

    await tauriIpc.api.restoreLocalBackup("backup.json", false);
    expect(invokeMock).toHaveBeenCalledWith("restore_local_backup", {
      fileName: "backup.json",
      replaceExisting: false,
    });

    await tauriIpc.api.previewLocalBackup("backup.json");
    expect(invokeMock).toHaveBeenCalledWith("preview_local_backup", {
      fileName: "backup.json",
    });

    await tauriIpc.api.deleteLocalBackup("backup.json");
    expect(invokeMock).toHaveBeenCalledWith("delete_local_backup", {
      fileName: "backup.json",
    });

    await tauriIpc.api.getAutoBackupSettings();
    expect(invokeMock).toHaveBeenCalledWith("get_auto_backup_settings", {});

    const autoSettings = { enabled: true, interval_hours: 24, max_retained: 5 };
    await tauriIpc.api.setAutoBackupSettings(autoSettings);
    expect(invokeMock).toHaveBeenCalledWith("set_auto_backup_settings", {
      settings: autoSettings,
    });

    vi.doUnmock("@tauri-apps/api/core");
  });

  it("verifies full api.* Tauri IPC command names and camelCase argument contracts when __TAURI_INTERNALS__ is present", async () => {
    vi.resetModules();
    const invokeMock = vi.fn().mockResolvedValue({});
    vi.doMock("@tauri-apps/api/core", () => ({
      invoke: invokeMock,
    }));

    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    const tauriIpc = await import("./ipc");
    const a = tauriIpc.api;

    const cases: Array<[() => Promise<unknown>, string, Record<string, unknown>]> = [
      [() => a.bootstrap(), "bootstrap", {}],
      [() => a.testTmdbToken("tok"), "test_tmdb_token", { token: "tok" }],
      [() => a.clearTmdbToken(), "clear_tmdb_token", {}],
      [() => a.setTmdbLanguage("ja-JP"), "set_tmdb_language", { language: "ja-JP" }],
      [() => a.getDohSettings(), "get_doh_settings", {}],
      [
        () => a.setDohSettings({ enabled: true, provider: "cloudflare", custom_url: "" }),
        "set_doh_settings",
        { settings: { enabled: true, provider: "cloudflare", custom_url: "" } },
      ],
      [() => a.testDohConnection(), "test_doh_connection", {}],
      [() => a.fetchHomeTrending(), "fetch_home_trending", {}],
      [() => a.smartSearch("frieren", 2, "Anime"), "smart_search", { query: "frieren", page: 2, tab: "Anime" }],
      [() => a.listStremioAddons(), "list_stremio_addons", {}],
      [() => a.addStremioAddon("https://addon.example/manifest.json"), "add_stremio_addon", { url: "https://addon.example/manifest.json" }],
      [() => a.removeStremioAddon("a1"), "remove_stremio_addon", { addonId: "a1" }],
      [() => a.toggleStremioAddon("a1", false), "toggle_stremio_addon", { addonId: "a1", enabled: false }],
      [() => a.pingStremioAddon("a1"), "ping_stremio_addon", { addonId: "a1" }],
      [() => a.fetchStremioStreams("Tv", "tt1", 1, 2), "fetch_stremio_streams", { mediaKind: "Tv", imdbId: "tt1", season: 1, episode: 2 }],
      [() => a.fetchSkipSegments(10, 1, 2, 30, 1440, "tt1", true), "fetch_skip_segments", { tmdbId: 10, season: 1, episode: 2, malId: 30, episodeLengthSecs: 1440, imdbId: "tt1", isAnime: true }],
      [() => a.registerLocalMedia("C:\\Videos\\ep.mkv"), "register_local_media", { filePath: "C:\\Videos\\ep.mkv" }],
      [() => a.convertSubtitleText("raw"), "convert_subtitle_text", { raw: "raw" }],
      [() => a.detectExternalPlayers(), "detect_external_players", {}],
      [() => a.launchExternalPlayer("mpv", "http://127.0.0.1:4444/local/t", 12, "Title", "https://ref"), "launch_external_player", { kind: "mpv", target: "http://127.0.0.1:4444/local/t", startSecs: 12, title: "Title", referer: "https://ref" }],
      [() => a.getWatchProgress("Tv", 10, 1, 2), "get_watch_progress", { mediaKind: "Tv", tmdbId: 10, season: 1, episode: 2 }],
      [() => a.startMagnetStream("magnet:?xt=urn:btih:0123", 0), "start_magnet_stream", { magnetUri: "magnet:?xt=urn:btih:0123", fileIdx: 0 }],
      [() => a.getMagnetStreamStatus("tok1"), "get_magnet_stream_status", { token: "tok1" }],
      [() => a.stopMagnetStream("tok1"), "stop_magnet_stream", { token: "tok1" }],
      [() => a.getFfmpegStatus(), "get_ffmpeg_status", {}],
      [() => a.ensureFfmpeg(), "ensure_ffmpeg", {}],
      [() => a.searchOnlineSubtitles("Movie", "tt1"), "search_online_subtitles", { mediaKind: "Movie", imdbId: "tt1", season: null, episode: null }],
      [() => a.fetchSubtitleVtt("https://subs.example/a.srt"), "fetch_subtitle_vtt", { url: "https://subs.example/a.srt" }],
      [() => a.extractEmbeddedSubtitle("tok1", 2), "extract_embedded_subtitle", { token: "tok1", subIdx: 2 }],
      [() => a.listWatchProgress(), "list_watch_progress", {}],
      [() => a.removeWatchProgress("movie:1"), "remove_watch_progress", { key: "movie:1" }],
      [() => a.clearWatchProgress(), "clear_watch_progress", {}],
      [() => a.checkNewEpisodes(true), "check_new_episodes", { force: true }],
      [
        () => a.saveWatchProgress("Tv", 10, 1, 2, 120, 1440, { title: "Show", posterPath: "/p.jpg", backdropPath: "/b.jpg", episodeName: "Ep 2" }),
        "save_watch_progress",
        { mediaKind: "Tv", tmdbId: 10, season: 1, episode: 2, positionSecs: 120, durationSecs: 1440, title: "Show", posterPath: "/p.jpg", backdropPath: "/b.jpg", episodeName: "Ep 2" },
      ],
      [() => a.getDownloadsSnapshot(), "get_downloads_snapshot", {}],
      [() => a.enqueueDownload({ title: "Ep", url: "https://cdn.example/a.mp4" }), "enqueue_download", { req: { title: "Ep", url: "https://cdn.example/a.mp4" } }],
      [() => a.enqueueBatchDownloads([{ title: "Ep", url: "https://cdn.example/a.mp4" }]), "enqueue_batch_downloads", { reqs: [{ title: "Ep", url: "https://cdn.example/a.mp4" }] }],
      [() => a.pauseDownload("j1"), "pause_download", { id: "j1" }],
      [() => a.resumeDownload("j1"), "resume_download", { id: "j1" }],
      [() => a.retryDownload("j1"), "retry_download", { id: "j1" }],
      [() => a.cancelDownload("j1"), "cancel_download", { id: "j1" }],
      [() => a.removeDownload("j1", false), "remove_download", { id: "j1", deleteFile: false }],
      [() => a.clearCompletedDownloads(), "clear_completed_downloads", {}],
      [() => a.pauseAllDownloads(), "pause_all_downloads", {}],
      [() => a.resumeAllDownloads(), "resume_all_downloads", {}],
      [() => a.retryAllFailedDownloads(), "retry_all_failed_downloads", {}],
      [() => a.moveDownloadToTop("j1"), "move_download_to_top", { id: "j1" }],
      [() => a.openDownloadFolder("j1"), "open_download_folder", { id: "j1" }],
      [
        () =>
          a.updateDownloadSettings({
            download_dir: "C:\\DL",
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 512,
            auto_resume_on_startup: true,
          }),
        "update_download_settings",
        {
          settings: {
            download_dir: "C:\\DL",
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 512,
            auto_resume_on_startup: true,
          },
        },
      ],
      [() => a.confirmAppExit(true), "confirm_app_exit", { pauseDownloads: true }],
      [() => a.listLibraryEntries("watching"), "list_library_entries", { status: "watching" }],
      [() => a.getLibraryEntry("e1"), "get_library_entry", { id: "e1" }],
      [
        () => a.upsertLibraryEntry({ media_kind: "Movie", title: "Dune", status: "completed" }),
        "upsert_library_entry",
        { req: { media_kind: "Movie", title: "Dune", status: "completed" } },
      ],
      [() => a.deleteLibraryEntry("e1"), "delete_library_entry", { id: "e1" }],
      [() => a.listCustomCollections(), "list_custom_collections", {}],
      [() => a.createCustomCollection("Favs", "Top"), "create_custom_collection", { name: "Favs", description: "Top" }],
      [() => a.deleteCustomCollection("c1"), "delete_custom_collection", { collectionId: "c1" }],
      [() => a.addEntryToCollection("c1", "e1"), "add_entry_to_collection", { collectionId: "c1", entryId: "e1" }],
      [() => a.removeEntryFromCollection("c1", "e1"), "remove_entry_from_collection", { collectionId: "c1", entryId: "e1" }],
      [() => a.getLibraryStats(), "get_library_stats", {}],
      [() => a.getAiringCalendar("2026-01-01", "2026-01-31"), "get_airing_calendar", { fromYmd: "2026-01-01", toYmd: "2026-01-31" }],
      [() => a.importLibraryFile("imdb_csv", "data"), "import_library_file", { format: "imdb_csv", content: "data" }],
      [() => a.getSyncStatuses(), "get_sync_statuses", {}],
      [() => a.startOAuthPkce("trakt", "cid"), "start_oauth_pkce", { provider: "trakt", clientId: "cid", clientSecret: null }],
      [() => a.startOAuthPkce("anilist", "62623", "client-secret-1"), "start_oauth_pkce", { provider: "anilist", clientId: "62623", clientSecret: "client-secret-1" }],
      [() => a.completeOAuthCode("trakt", "code1"), "complete_oauth_code", { provider: "trakt", code: "code1" }],
      [() => a.syncCloudProvider("trakt", "cid"), "sync_cloud_provider", { provider: "trakt", clientId: "cid" }],
      [() => a.disconnectCloudProvider("trakt"), "disconnect_cloud_provider", { provider: "trakt" }],
      [() => a.getScrobbleSettings(), "get_scrobble_settings", {}],
      [
        () =>
          a.updateScrobbleSettings({
            completion_threshold_pct: 90,
            auto_update_library: true,
            auto_scrobble_anilist: true,
            auto_scrobble_trakt: false,
          }),
        "update_scrobble_settings",
        {
          settings: {
            completion_threshold_pct: 90,
            auto_update_library: true,
            auto_scrobble_anilist: true,
            auto_scrobble_trakt: false,
          },
        },
      ],
      [() => a.flushScrobbleQueue("anilist"), "flush_scrobble_queue", { provider: "anilist" }],
      [
        () =>
          a.saveWatchProgress("Tv", 20, 1, 3, 1300, 1440, {
            title: "Anime",
            imdbId: "tt22248376",
            anilistId: 154587,
            isAnime: true,
            totalEpisodes: 28,
          }),
        "save_watch_progress",
        {
          mediaKind: "Tv",
          tmdbId: 20,
          season: 1,
          episode: 3,
          positionSecs: 1300,
          durationSecs: 1440,
          title: "Anime",
          posterPath: null,
          backdropPath: null,
          episodeName: null,
          imdbId: "tt22248376",
          anilistId: 154587,
          isAnime: true,
          totalEpisodes: 28,
        },
      ],
      [() => a.getPrivacyStats(), "get_privacy_stats", {}],
      [
        () => a.setPrivacySettings({ enabled: true, custom_blocked_domains: ["ads.example"] }),
        "set_privacy_settings",
        { settings: { enabled: true, custom_blocked_domains: ["ads.example"] } },
      ],
      [() => a.resetPrivacyStats(), "reset_privacy_stats", {}],
      [() => a.checkPrivacyUrl("https://doubleclick.net"), "check_privacy_url", { url: "https://doubleclick.net" }],
      [() => a.getDiscordRpcStatus(), "get_discord_rpc_status", {}],
      [
        () => a.setDiscordRpcSettings({ enabled: true, client_id: "123", show_timestamps: true }),
        "set_discord_rpc_settings",
        { settings: { enabled: true, client_id: "123", show_timestamps: true } },
      ],
      [
        () =>
          a.updateDiscordActivity({
            details: "Dune",
            state: null,
            large_text: null,
            start_timestamp: null,
            end_timestamp: null,
          }),
        "update_discord_activity",
        {
          activity: {
            details: "Dune",
            state: null,
            large_text: null,
            start_timestamp: null,
            end_timestamp: null,
          },
        },
      ],
      [() => a.clearDiscordActivity(), "clear_discord_activity", {}],
    ];

    for (const [callFn, cmd, args] of cases) {
      invokeMock.mockClear();
      await callFn();
      expect(invokeMock).toHaveBeenCalledWith(cmd, args);
    }

    vi.doUnmock("@tauri-apps/api/core");
  });

  it("never initializes Demo Mode in Tauri runtime when calling api.bootstrap()", async () => {
    vi.resetModules();
    const invokeMock = vi.fn().mockResolvedValue({
      has_tmdb_token: true,
      tmdb_language: "en-US",
      doh: { enabled: false, provider: "cloudflare", custom_url: "" },
      app_version: "0.6.6",
    });
    const demoRuntimeFactory = vi.fn(() => {
      throw new Error("Demo runtime must not be loaded in Tauri production mode");
    });

    vi.doMock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
    vi.doMock("./demo/runtime", demoRuntimeFactory);

    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    const freshIpc = await import("./ipc");
    expect(freshIpc.isTauriRuntime()).toBe(true);
    expect(freshIpc.isDemoMode()).toBe(false);

    const boot = await freshIpc.api.bootstrap();
    expect(boot.app_version).toBe("0.6.6");
    expect(invokeMock).toHaveBeenCalledWith("bootstrap", {});
    expect(demoRuntimeFactory).not.toHaveBeenCalled();

    vi.doUnmock("./demo/runtime");
    vi.doUnmock("@tauri-apps/api/core");
  });
});
