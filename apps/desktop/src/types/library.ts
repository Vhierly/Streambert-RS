import type { MediaKind } from "./catalog";

export type LibraryStatus =
  | "watching"
  | "plan_to_watch"
  | "completed"
  | "on_hold"
  | "dropped";

export interface LibraryEntry {
  id: string;
  media_kind: MediaKind;
  tmdb_id: number | null;
  external_id: string | null;
  title: string;
  poster_path: string | null;
  backdrop_path: string | null;
  status: LibraryStatus;
  rating: number | null;
  episodes_watched: number;
  total_episodes: number | null;
  runtime_mins: number | null;
  genres: string[];
  next_air_date: string | null;
  notes: string | null;
  source: string;
  created_at: number;
  updated_at: number;
}

export interface UpsertLibraryEntryRequest {
  id?: string | null;
  media_kind: MediaKind;
  tmdb_id?: number | null;
  external_id?: string | null;
  title: string;
  poster_path?: string | null;
  backdrop_path?: string | null;
  status: LibraryStatus;
  rating?: number | null;
  episodes_watched?: number;
  total_episodes?: number | null;
  runtime_mins?: number | null;
  genres?: string[];
  next_air_date?: string | null;
  notes?: string | null;
  source?: string | null;
}

export interface CustomCollection {
  id: string;
  name: string;
  description: string | null;
  entry_ids: string[];
  created_at: number;
  updated_at: number;
}

export interface AiringCalendarItem {
  entry_id: string;
  title: string;
  media_kind: MediaKind;
  status: LibraryStatus;
  air_date: string;
  poster_path: string | null;
  episodes_watched: number;
  total_episodes: number | null;
}

export interface GenreStat {
  genre: string;
  count: number;
}

export interface StatusCounts {
  watching: number;
  plan_to_watch: number;
  completed: number;
  on_hold: number;
  dropped: number;
}

export interface LibraryStats {
  total_entries: number;
  movies_count: number;
  tv_count: number;
  status_counts: StatusCounts;
  total_episodes_watched: number;
  estimated_watch_hours: number;
  average_rating: number | null;
  top_genres: GenreStat[];
}

export type ImportFormat = "imdb_csv" | "letterboxd_csv" | "mal_xml";

export interface ImportSummary {
  format: ImportFormat;
  imported: number;
  updated: number;
  skipped: number;
  errors: string[];
}

export type SyncProvider = "anilist" | "trakt";

export interface ScrobbleSettings {
  completion_threshold_pct: number;
  auto_update_library: boolean;
  auto_scrobble_anilist: boolean;
  auto_scrobble_trakt: boolean;
}

export interface ScrobbleFlushResult {
  pushed: number;
  failed: number;
  remaining: number;
}

export interface SyncProviderStatus {
  provider: SyncProvider;
  connected: boolean;
  last_synced_at: number | null;
  last_summary: string | null;
  client_id?: string | null;
  auto_scrobble?: boolean;
  pending_scrobbles?: number;
  last_scrobble_at?: number | null;
  last_scrobble_error?: string | null;
  account_name?: string | null;
  expires_at?: number | null;
  has_refresh_token?: boolean;
  needs_reauth?: boolean;
}

export interface OAuthStartResult {
  provider: SyncProvider;
  authorize_url: string;
  redirect_uri: string;
  state: string;
}

export interface SyncRunResult {
  provider: SyncProvider;
  imported: number;
  updated: number;
  synced_at: number;
  pushed?: number;
  push_failed?: number;
}
