export type DohProvider = "cloudflare" | "google" | "quad9" | "adguard" | "custom";

export interface DohSettings {
  enabled: boolean;
  provider: DohProvider;
  custom_url: string;
}

export type SecretStorageBackend = "os_keyring" | "encrypted_file_fallback" | "memory";

export interface BootstrapStatus {
  has_tmdb_token: boolean;
  tmdb_language: string;
  doh: DohSettings;
  app_version: string;
  secret_storage_backend?: SecretStorageBackend;
}

export interface DohApplyResult {
  ok: boolean;
  active_server: string | null;
  settings: DohSettings;
}

export interface DohProbeDto {
  ok: boolean;
  latency_ms: number;
  active_server: string | null;
  error: string | null;
}

export type DiscoverMode = "Movie" | "Tv" | "AnimeTv" | "AnimeMovie";

export type MediaKind = "Movie" | "Tv";

export type DiscoverSort =
  | "PopularityDesc"
  | "VoteAverageDesc"
  | "ReleaseDateDesc"
  | "VoteCountDesc";

export type SearchTab = "All" | "Movie" | "Tv" | "Anime" | "Person";

export interface ExploreFilters {
  mode: DiscoverMode;
  genres: number[];
  year_preset: string;
  min_rating: number;
  provider_id: number | null;
  orig_lang: string;
  sort_by: DiscoverSort;
}

export interface AniListSeason {
  season_num: number;
  id: number;
  mal_id?: number | null;
  status?: string | null;
  next_airing_episode?: number | null;
  next_airing_at?: number | null;
  title: string;
  episodes: number | null;
  year: number;
  month: number;
}

export interface TvEpisode {
  id: number;
  name: string;
  overview?: string;
  episode_number: number;
  season_number: number;
  air_date?: string;
  runtime?: number | null;
  still_path?: string | null;
  vote_average?: number;
}

export interface TvSeasonSummary {
  id: number;
  name: string;
  season_number: number;
  episode_count?: number;
  air_date?: string;
  poster_path?: string | null;
  overview?: string;
}

export interface TvSeasonDetail {
  id: number;
  name: string;
  season_number: number;
  overview?: string;
  air_date?: string;
  poster_path?: string | null;
  episodes: TvEpisode[];
}

export interface TvEpisodeSummary {
  season_number?: number | null;
  episode_number?: number | null;
  air_date?: string | null;
}

export interface MediaItem {
  id: number;
  media_type?: string;
  title?: string;
  name?: string;
  overview?: string;
  poster_path?: string | null;
  backdrop_path?: string | null;
  profile_path?: string | null;
  vote_average?: number;
  vote_count?: number;
  release_date?: string;
  first_air_date?: string;
  genre_ids?: number[];
  genres?: Array<{ id: number; name: string }>;
  original_language?: string;
  origin_country?: string[];
  known_for_department?: string;
  is_anime?: boolean;
  anilist_seasons?: AniListSeason[];
  seasons?: TvSeasonSummary[];
  last_episode_to_air?: TvEpisodeSummary | null;
  next_episode_to_air?: TvEpisodeSummary | null;
  [key: string]: unknown;
}

export interface DiscoverResponse {
  media_kind: MediaKind;
  page: number;
  total_pages: number;
  results: MediaItem[];
}

export interface HomeTrendingResponse {
  hero: MediaItem | null;
  trending_all: MediaItem[];
  trending_movies: MediaItem[];
  trending_tv: MediaItem[];
}

export interface SmartSearchResponse {
  page: number;
  total_pages: number;
  results: MediaItem[];
}

export interface NewEpisodeAlert {
  tmdb_id: number;
  title: string;
  poster_path?: string | null;
  backdrop_path?: string | null;
  season_number: number;
  episode_number: number;
  episode_name: string;
  air_date: string;
  next_air_date?: string | null;
}

export function resolveMediaImageUrl(
  path: string | null | undefined,
  size?: string,
): string | null {
  if (!path) {
    return null;
  }
  const trimmed = path.trim();
  if (!trimmed) {
    return null;
  }
  if (
    trimmed.startsWith("/demo-art/") ||
    trimmed.startsWith("data:") ||
    trimmed.startsWith("https://") ||
    trimmed.startsWith("http://")
  ) {
    return trimmed;
  }
  const normalizedPath = trimmed.startsWith("/") ? trimmed : `/${trimmed}`;
  return `https://image.tmdb.org/t/p/${size ?? "w500"}${normalizedPath}`;
}
