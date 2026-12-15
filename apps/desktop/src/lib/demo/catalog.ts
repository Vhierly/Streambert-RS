import type {
  AniListSeason,
  DohProvider,
  DohSettings,
  ExploreFilters,
  MediaItem,
  MediaKind,
  SearchTab,
} from "../../types/catalog";
import { DEMO_ALL_MEDIA, DEMO_PEOPLE, type DemoCatalogItem } from "../demoData";
import { getDemoState } from "./state";

const ANIMATION_GENRE_ID = 16;
const MAX_CUSTOM_URL_LEN = 512;

const DOH_PRESET_URLS: Record<Exclude<DohProvider, "custom">, string> = {
  cloudflare: "https://1.1.1.1/dns-query",
  google: "https://8.8.8.8/dns-query",
  quad9: "https://9.9.9.9:5053/dns-query",
  adguard: "https://94.140.14.14/dns-query",
};

export function resolveDemoDohEndpoint(settings: DohSettings): string | null {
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

export function isAnimeItem(item: MediaItem): boolean {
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

export function filterDemoDiscover(filters: ExploreFilters): DemoCatalogItem[] {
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

export function filterDemoSearch(query: string, tab: SearchTab): MediaItem[] {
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

export function annotateMediaItem(item: MediaItem, fallbackMediaType?: string): MediaItem {
  const media_type = item.media_type ?? fallbackMediaType;
  const enriched: MediaItem = media_type ? { ...item, media_type } : { ...item };
  if (media_type === "movie" || media_type === "tv") {
    enriched.is_anime = isAnimeItem(enriched);
  }
  return enriched;
}

function resolveLiveYearBounds(preset: string): { gte: string | null; lte: string | null } {
  const trimmed = preset.trim();
  if (!trimmed) {
    return { gte: null, lte: null };
  }
  if (/^\d{4}$/.test(trimmed)) {
    return { gte: `${trimmed}-01-01`, lte: `${trimmed}-12-31` };
  }
  if (/^\d{4}s$/.test(trimmed)) {
    const start = Number.parseInt(trimmed.slice(0, 4), 10);
    return { gte: `${start}-01-01`, lte: `${start + 9}-12-31` };
  }
  if (trimmed === "classic") {
    return { gte: null, lte: "1989-12-31" };
  }
  return { gte: null, lte: null };
}

export function buildLiveDiscoverPath(
  filters: ExploreFilters,
  page: number,
  watchRegion: string,
  todayYmd: string,
): { path: string; mediaKind: MediaKind } {
  const mediaKind: MediaKind =
    filters.mode === "Movie" || filters.mode === "AnimeMovie" ? "Movie" : "Tv";
  const kind = mediaKind === "Movie" ? "movie" : "tv";
  const isAnime = filters.mode === "AnimeTv" || filters.mode === "AnimeMovie";

  const params = new URLSearchParams();
  params.set("include_adult", "false");
  params.set("page", String(Math.max(1, page)));

  let sortKey: string;
  switch (filters.sort_by) {
    case "VoteAverageDesc":
      sortKey = "vote_average.desc";
      break;
    case "VoteCountDesc":
      sortKey = "vote_count.desc";
      break;
    case "ReleaseDateDesc":
      sortKey = mediaKind === "Movie" ? "primary_release_date.desc" : "first_air_date.desc";
      break;
    case "PopularityDesc":
    default:
      sortKey = "popularity.desc";
      break;
  }
  params.set("sort_by", sortKey);

  const genreIds = Array.from(
    new Set([
      ...filters.genres.filter((g) => Number.isInteger(g) && g > 0),
      ...(isAnime ? [ANIMATION_GENRE_ID] : []),
    ]),
  );
  if (genreIds.length > 0) {
    params.set("with_genres", genreIds.join(","));
  }
  if (isAnime) {
    params.set("with_origin_country", "JP");
  } else if (filters.orig_lang.trim()) {
    params.set("with_original_language", filters.orig_lang.trim());
  }

  if (Number.isFinite(filters.min_rating) && filters.min_rating > 0) {
    params.set("vote_average.gte", String(filters.min_rating));
  }
  if (filters.sort_by === "VoteAverageDesc") {
    params.set("vote_count.gte", isAnime ? "80" : "150");
  } else if (Number.isFinite(filters.min_rating) && filters.min_rating > 0) {
    params.set("vote_count.gte", "30");
  }

  const { gte, lte } = resolveLiveYearBounds(filters.year_preset);
  const dateField = mediaKind === "Movie" ? "primary_release_date" : "first_air_date";
  if (gte) {
    params.set(`${dateField}.gte`, gte);
  }
  const today = todayYmd.trim();
  const effectiveLte =
    filters.sort_by === "ReleaseDateDesc" && today
      ? lte && lte <= today
        ? lte
        : today
      : lte;
  if (effectiveLte) {
    params.set(`${dateField}.lte`, effectiveLte);
  }

  if (filters.provider_id !== null) {
    params.set("with_watch_providers", String(filters.provider_id));
    params.set("watch_region", watchRegion.trim() || "US");
  }

  return {
    path: `/discover/${kind}?${params.toString()}`,
    mediaKind,
  };
}

export async function proxyTmdbGet<T>(pathWithQuery: string): Promise<T> {
  const sep = pathWithQuery.includes("?") ? "&" : "?";
  const url = `/__tmdb_proxy${pathWithQuery}${sep}language=${encodeURIComponent(getDemoState().tmdbLanguage)}`;
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(`TMDB proxy HTTP ${res.status}`);
  }
  return (await res.json()) as T;
}

const ANILIST_SEASONS_QUERY = `
query ($search: String, $type: MediaType) {
  Media(search: $search, type: $type, format_in: [TV, TV_SHORT]) {
    id
    episodes
    seasonYear
    startDate { year month }
    title { romaji english native }
    relations {
      edges {
        relationType
        node {
          id
          type
          format
          episodes
          seasonYear
          startDate { year month }
          title { romaji english native }
        }
      }
    }
  }
}`;

interface AniListProxyMedia {
  id: number;
  episodes?: number | null;
  seasonYear?: number | null;
  startDate?: { year?: number | null; month?: number | null } | null;
  title?: { romaji?: string | null; english?: string | null; native?: string | null } | null;
  relations?: {
    edges?: Array<{
      relationType: string;
      node: {
        id: number;
        type: string;
        format?: string | null;
        episodes?: number | null;
        seasonYear?: number | null;
        startDate?: { year?: number | null; month?: number | null } | null;
        title?: { romaji?: string | null; english?: string | null; native?: string | null } | null;
      };
    }>;
  } | null;
}

export async function fetchProxyAnilistSeasons(title: string): Promise<AniListSeason[]> {
  if (!title.trim()) {
    return [];
  }
  try {
    const res = await fetch("/__anilist_proxy", {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json" },
      body: JSON.stringify({
        query: ANILIST_SEASONS_QUERY,
        variables: { search: title, type: "ANIME" },
      }),
    });
    if (!res.ok) {
      return [];
    }
    const json = (await res.json()) as { data?: { Media?: AniListProxyMedia | null } };
    const media = json?.data?.Media;
    if (!media) {
      return [];
    }

    const pickTitle = (t?: { romaji?: string | null; english?: string | null; native?: string | null } | null) =>
      t?.english || t?.romaji || t?.native || "";

    const raw = [
      {
        id: media.id,
        title: pickTitle(media.title) || title,
        episodes: media.episodes ?? null,
        year: media.startDate?.year ?? media.seasonYear ?? 9999,
        month: media.startDate?.month ?? 0,
      },
      ...(media.relations?.edges ?? [])
        .filter(
          (edge) =>
            edge.relationType === "SEQUEL" &&
            edge.node.type === "ANIME" &&
            (edge.node.format === "TV" || edge.node.format === "TV_SHORT"),
        )
        .map((edge) => ({
          id: edge.node.id,
          title: pickTitle(edge.node.title),
          episodes: edge.node.episodes ?? null,
          year: edge.node.startDate?.year ?? edge.node.seasonYear ?? 9999,
          month: edge.node.startDate?.month ?? 0,
        })),
    ];

    raw.sort((a, b) => (a.year !== b.year ? a.year - b.year : a.month - b.month));
    return raw.map((entry, idx) => ({ season_num: idx + 1, ...entry }));
  } catch {
    return [];
  }
}
