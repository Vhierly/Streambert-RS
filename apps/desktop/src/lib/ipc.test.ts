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

    vi.doUnmock("@tauri-apps/api/core");
  });
});
