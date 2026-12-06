import type { MediaKind } from "./catalog";

export interface StremioAddon {
  id: string;
  name: string;
  version: string;
  description: string;
  logo: string | null;
  manifest_url: string;
  base_url: string;
  types: string[];
  enabled: boolean;
}

export interface ResolvedStream {
  id: string;
  addon_id: string;
  addon_name: string;
  title: string;
  description: string;
  quality: string;
  url: string | null;
  external_url: string | null;
  info_hash: string | null;
  magnet_uri: string | null;
  headers: Record<string, string>;
  is_hls: boolean;
  seeds: number;
  score: number;
}

export interface AddonHealthResult {
  addon_id: string;
  ok: boolean;
  latency_ms: number;
  error: string | null;
}

export type SkipKind = "intro" | "outro" | "recap";

export interface SkipSegment {
  kind: SkipKind;
  start_secs: number;
  end_secs: number;
}

export interface RegisteredMedia {
  token: string;
  url: string;
  file_name: string;
  mime_type: string;
  size_bytes: number;
}

export type ExternalPlayerKind = "mpv" | "vlc";

export interface ExternalPlayerInfo {
  kind: ExternalPlayerKind;
  name: string;
  executable_path: string;
}

export interface WatchProgress {
  key: string;
  media_kind: MediaKind;
  tmdb_id: number;
  season: number | null;
  episode: number | null;
  position_secs: number;
  duration_secs: number;
  updated_at: number;
}

export interface SubtitleCue {
  startSecs: number;
  endSecs: number;
  text: string;
}

export interface LoadedSubtitleTrack {
  id: string;
  label: string;
  vtt: string;
}

export interface PlaybackSession {
  title: string;
  subtitleLabel?: string;
  streamUrl: string;
  isHls: boolean;
  mediaKind: MediaKind;
  tmdbId: number;
  season?: number;
  episode?: number;
  isAnime?: boolean;
  imdbId?: string | null;
  malId?: number | null;
  durationHintSecs?: number | null;
  referer?: string | null;
}
