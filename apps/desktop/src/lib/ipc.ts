import { invoke } from "@tauri-apps/api/core";
import type {
  BootstrapStatus,
  DiscoverResponse,
  DohApplyResult,
  DohProbeDto,
  DohProvider,
  DohSettings,
  ExploreFilters,
  HomeTrendingResponse,
  MediaItem,
  MediaKind,
  SearchTab,
  SmartSearchResponse,
  TvSeasonDetail,
} from "../types/catalog";
import {
  DEMO_ALL_MEDIA,
  DEMO_ANIME,
  DEMO_MOVIES,
  DEMO_PEOPLE,
  DEMO_TV_SEASONS,
  DEMO_TV_SERIES,
  makeCinemaBackdropSvg,
  type DemoCatalogItem,
} from "./demoData";

const ANIMATION_GENRE_ID = 16;
const MAX_CUSTOM_URL_LEN = 512;

const DOH_PRESET_URLS: Record<Exclude<DohProvider, "custom">, string> = {
  cloudflare: "https://1.1.1.1/dns-query",
  google: "https://8.8.8.8/dns-query",
  quad9: "https://9.9.9.9:5053/dns-query",
  adguard: "https://94.140.14.14/dns-query",
};

interface DemoRuntimeState {
  hasTmdbToken: boolean;
  tmdbLanguage: string;
  doh: DohSettings;
}

function hasDemoQueryFlag(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const params = new URLSearchParams(window.location.search);
  return params.get("demo") === "1";
}

function createInitialDemoState(): DemoRuntimeState {
  return {
    hasTmdbToken: hasDemoQueryFlag(),
    tmdbLanguage: "en-US",
    doh: {
      enabled: false,
      provider: "cloudflare",
      custom_url: "",
    },
  };
}

let demoState: DemoRuntimeState = createInitialDemoState();

export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const win = window as unknown as Record<string, unknown>;
  return "__TAURI_INTERNALS__" in win || "__TAURI__" in win;
}

export function isDemoMode(): boolean {
  return hasDemoQueryFlag() || !isTauriRuntime();
}

export function resetDemoState(): void {
  demoState = createInitialDemoState();
}

function cloneBootstrapStatus(): BootstrapStatus {
  return {
    has_tmdb_token: demoState.hasTmdbToken,
    tmdb_language: demoState.tmdbLanguage,
    doh: { ...demoState.doh },
    app_version: "0.1.0-demo",
  };
}

function resolveDemoDohEndpoint(settings: DohSettings): string | null {
  if (!settings.enabled) {
    return null;
  }
  if (settings.provider === "custom") {
    const trimmed = settings.custom_url.trim();
    if (!trimmed) {
      throw new Error("custom DoH URL must not be empty");
    }
    if (trimmed.length > MAX_CUSTOM_URL_LEN) {
      throw new Error(`custom DoH URL exceeds ${MAX_CUSTOM_URL_LEN} characters`);
    }
    let parsed: URL;
    try {
      parsed = new URL(trimmed);
    } catch {
      throw new Error("invalid DoH endpoint URL");
    }
    if (parsed.protocol !== "https:" || !parsed.hostname) {
      throw new Error("DoH endpoint URL must use https:// with a valid host");
    }
    return parsed.toString();
  }
  return DOH_PRESET_URLS[settings.provider];
}

function isAnimeItem(item: MediaItem): boolean {
  const genres = item.genre_ids ?? item.genres?.map((g) => g.id) ?? [];
  const hasAnimation = genres.includes(ANIMATION_GENRE_ID);
  const isJa = item.original_language === "ja";
  const isJp = item.origin_country?.includes("JP") ?? false;
  return hasAnimation && (isJa || isJp);
}

function matchesYearPreset(dateStr: string | undefined, preset: string): boolean {
  const trimmed = preset.trim();
  if (!trimmed) {
    return true;
  }
  if (!dateStr) {
    return false;
  }
  if (trimmed === "classic") {
    return dateStr <= "1989-12-31";
  }
  if (/^\d{4}$/.test(trimmed)) {
    return dateStr >= `${trimmed}-01-01` && dateStr <= `${trimmed}-12-31`;
  }
  if (/^\d{4}s$/.test(trimmed)) {
    const startYear = Number.parseInt(trimmed.slice(0, 4), 10);
    return dateStr >= `${startYear}-01-01` && dateStr <= `${startYear + 9}-12-31`;
  }
  return true;
}

function getItemDate(item: MediaItem): string {
  return item.release_date ?? item.first_air_date ?? "";
}

function filterDemoDiscover(filters: ExploreFilters): DemoCatalogItem[] {
  const targetMediaType =
    filters.mode === "Movie" || filters.mode === "AnimeMovie" ? "movie" : "tv";
  const wantAnime = filters.mode === "AnimeTv" || filters.mode === "AnimeMovie";

  const filtered = DEMO_ALL_MEDIA.filter((item) => {
    if (item.media_type !== targetMediaType) {
      return false;
    }
    if (wantAnime) {
      if (!isAnimeItem(item)) {
        return false;
      }
    } else if (filters.orig_lang.trim() && item.original_language !== filters.orig_lang.trim()) {
      return false;
    }

    if (filters.genres.length > 0) {
      const itemGenres = item.genre_ids ?? [];
      for (const genreId of filters.genres) {
        if (genreId > 0 && !itemGenres.includes(genreId)) {
          return false;
        }
      }
    }

    if (filters.min_rating > 0 && (item.vote_average ?? 0) < filters.min_rating) {
      return false;
    }

    if (!matchesYearPreset(getItemDate(item), filters.year_preset)) {
      return false;
    }

    if (
      filters.provider_id !== null &&
      !(item.demo_provider_ids ?? []).includes(filters.provider_id)
    ) {
      return false;
    }

    return true;
  });

  return [...filtered].sort((a, b) => {
    switch (filters.sort_by) {
      case "VoteAverageDesc":
        return (b.vote_average ?? 0) - (a.vote_average ?? 0);
      case "VoteCountDesc":
        return (b.vote_count ?? 0) - (a.vote_count ?? 0);
      case "ReleaseDateDesc":
        return getItemDate(b).localeCompare(getItemDate(a));
      case "PopularityDesc":
      default:
        return Number(b.popularity ?? 0) - Number(a.popularity ?? 0);
    }
  });
}

function filterDemoSearch(query: string, tab: SearchTab): MediaItem[] {
  const q = query.trim().toLowerCase();
  if (!q) {
    return [];
  }

  const pool: MediaItem[] = [...DEMO_ALL_MEDIA, ...DEMO_PEOPLE];
  return pool.filter((item) => {
    const haystack = [
      item.title ?? "",
      item.name ?? "",
      item.overview ?? "",
      item.known_for_department ?? "",
    ]
      .join(" ")
      .toLowerCase();

    if (!haystack.includes(q)) {
      return false;
    }

    switch (tab) {
      case "All":
        return true;
      case "Movie":
        return item.media_type === "movie";
      case "Tv":
        return item.media_type === "tv";
      case "Person":
        return item.media_type === "person";
      case "Anime":
        return (item.media_type === "movie" || item.media_type === "tv") && isAnimeItem(item);
      default:
        return false;
    }
  });
}

export const api = {
  async bootstrap(): Promise<BootstrapStatus> {
    if (isTauriRuntime()) {
      return invoke<BootstrapStatus>("bootstrap", {});
    }
    return cloneBootstrapStatus();
  },

  async setTmdbToken(token: string): Promise<BootstrapStatus> {
    if (isTauriRuntime()) {
      return invoke<BootstrapStatus>("set_tmdb_token", { token });
    }
    if (!token.trim()) {
      throw new Error("TMDB token cannot be empty");
    }
    demoState.hasTmdbToken = true;
    return cloneBootstrapStatus();
  },

  async clearTmdbToken(): Promise<BootstrapStatus> {
    if (isTauriRuntime()) {
      return invoke<BootstrapStatus>("clear_tmdb_token", {});
    }
    demoState.hasTmdbToken = false;
    return cloneBootstrapStatus();
  },

  async setTmdbLanguage(language: string): Promise<string> {
    if (isTauriRuntime()) {
      return invoke<string>("set_tmdb_language", { language });
    }
    const trimmed = language.trim();
    if (!trimmed) {
      throw new Error("TMDB language cannot be empty");
    }
    demoState.tmdbLanguage = trimmed;
    return trimmed;
  },

  async getDohSettings(): Promise<DohSettings> {
    if (isTauriRuntime()) {
      return invoke<DohSettings>("get_doh_settings", {});
    }
    return { ...demoState.doh };
  },

  async setDohSettings(settings: DohSettings): Promise<DohApplyResult> {
    if (isTauriRuntime()) {
      return invoke<DohApplyResult>("set_doh_settings", { settings });
    }
    const normalized: DohSettings = {
      enabled: settings.enabled,
      provider: settings.provider,
      custom_url: settings.custom_url.trim(),
    };
    const activeServer = resolveDemoDohEndpoint(normalized);
    demoState.doh = normalized;
    return {
      ok: true,
      active_server: activeServer,
      settings: { ...normalized },
    };
  },

  async testDohConnection(): Promise<DohProbeDto> {
    if (isTauriRuntime()) {
      return invoke<DohProbeDto>("test_doh_connection", {});
    }
    const activeServer = resolveDemoDohEndpoint(demoState.doh);
    return {
      ok: true,
      latency_ms: demoState.doh.enabled ? 24 : 18,
      active_server: activeServer,
      error: null,
    };
  },

  async fetchHomeTrending(): Promise<HomeTrendingResponse> {
    if (isTauriRuntime()) {
      return invoke<HomeTrendingResponse>("fetch_home_trending", {});
    }
    const trendingAll = [DEMO_MOVIES[0], DEMO_ANIME[0], DEMO_TV_SERIES[0], DEMO_TV_SERIES[1], DEMO_MOVIES[1], DEMO_ANIME[2]];
    return {
      hero: DEMO_MOVIES[0],
      trending_all: trendingAll,
      trending_movies: [...DEMO_MOVIES, DEMO_ANIME[3]],
      trending_tv: [...DEMO_TV_SERIES, DEMO_ANIME[0], DEMO_ANIME[1]],
    };
  },

  async discoverCatalog(
    filters: ExploreFilters,
    page = 1,
    watchRegion = "US",
    todayYmd: string | null = null,
  ): Promise<DiscoverResponse> {
    if (isTauriRuntime()) {
      return invoke<DiscoverResponse>("discover_catalog", {
        filters,
        page,
        watchRegion,
        todayYmd,
      });
    }
    const media_kind: MediaKind =
      filters.mode === "Movie" || filters.mode === "AnimeMovie" ? "Movie" : "Tv";
    return {
      media_kind,
      page: Math.max(1, page),
      total_pages: 1,
      results: filterDemoDiscover(filters),
    };
  },

  async smartSearch(
    query: string,
    page = 1,
    tab: SearchTab = "All",
  ): Promise<SmartSearchResponse> {
    if (isTauriRuntime()) {
      return invoke<SmartSearchResponse>("smart_search", {
        query,
        page,
        tab,
      });
    }
    const results = filterDemoSearch(query, tab);
    return {
      page: Math.max(1, page),
      total_pages: results.length > 0 ? 1 : 0,
      results,
    };
  },

  async fetchMediaDetail(mediaKind: MediaKind, id: number): Promise<MediaItem> {
    if (isTauriRuntime()) {
      return invoke<MediaItem>("fetch_media_detail", {
        mediaKind,
        id,
      });
    }
    const targetType = mediaKind === "Movie" ? "movie" : "tv";
    const found =
      DEMO_ALL_MEDIA.find((item) => item.id === id && item.media_type === targetType) ??
      DEMO_ALL_MEDIA.find((item) => item.id === id);

    if (!found) {
      throw new Error(`Demo media not found: ${mediaKind} #${id}`);
    }

    return {
      ...found,
      is_anime: isAnimeItem(found),
      credits: {
        cast: DEMO_PEOPLE,
        crew: [DEMO_PEOPLE[0]],
      },
      recommendations: {
        results: DEMO_ALL_MEDIA.filter((m) => m.id !== found.id).slice(0, 4),
      },
    };
  },

  async fetchTvSeason(tvId: number, seasonNumber: number): Promise<TvSeasonDetail> {
    if (isTauriRuntime()) {
      return invoke<TvSeasonDetail>("fetch_tv_season", {
        tvId,
        seasonNumber,
      });
    }
    const key = `${tvId}:${seasonNumber}`;
    if (DEMO_TV_SEASONS[key]) {
      return DEMO_TV_SEASONS[key];
    }
    const show = DEMO_ALL_MEDIA.find((m) => m.id === tvId && m.media_type === "tv");
    const showTitle = show?.name ?? show?.title ?? `Series #${tvId}`;
    return {
      id: tvId * 100 + seasonNumber,
      name: `Season ${seasonNumber}`,
      season_number: seasonNumber,
      overview: `Demo season ${seasonNumber} episodes for ${showTitle}.`,
      episodes: [
        {
          id: tvId * 1000 + seasonNumber * 10 + 1,
          name: "Episode 1",
          overview: `Opening episode of ${showTitle} Season ${seasonNumber}.`,
          episode_number: 1,
          season_number: seasonNumber,
          air_date: show?.first_air_date ?? "2024-01-01",
          runtime: 24,
          vote_average: show?.vote_average ?? 8.2,
          still_path: makeCinemaBackdropSvg({
            title: `S${seasonNumber} · Ep 1`,
            subtitle: showTitle,
            badge: `SEASON ${seasonNumber}`,
            accent: "#e50914",
            bgLeft: "#1a202d",
            bgRight: "#0a0c10",
          }),
        },
      ],
    };
  },

  async fetchPersonCredits(personId: number): Promise<MediaItem> {
    if (isTauriRuntime()) {
      return invoke<MediaItem>("fetch_person_credits", {
        personId,
      });
    }
    const person = DEMO_PEOPLE.find((p) => p.id === personId);
    if (!person) {
      throw new Error(`Demo person not found: #${personId}`);
    }
    return person;
  },
};
