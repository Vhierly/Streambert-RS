import type { MediaKind } from "./catalog";

export type DownloadKind = "http" | "hls" | "magnet";

export type DownloadStatus =
  | "queued"
  | "downloading"
  | "paused"
  | "completed"
  | "failed"
  | "cancelled";

export interface DownloadJob {
  id: string;
  title: string;
  url: string;
  referer: string | null;
  kind: DownloadKind;
  status: DownloadStatus;
  media_kind: MediaKind | null;
  tmdb_id: number | null;
  season: number | null;
  episode: number | null;
  file_idx?: number | null;
  poster_path: string | null;
  output_path: string;
  bytes_downloaded: number;
  total_bytes: number | null;
  segments_done: number;
  segments_total: number | null;
  peers?: number;
  speed_bps?: number;
  retries: number;
  error_message: string | null;
  created_at: number;
  updated_at: number;
}

export interface EnqueueDownloadRequest {
  title: string;
  url: string;
  referer?: string | null;
  filename?: string | null;
  media_kind?: MediaKind | null;
  tmdb_id?: number | null;
  season?: number | null;
  episode?: number | null;
  file_idx?: number | null;
  poster_path?: string | null;
}

export interface DownloadSettings {
  download_dir: string;
  max_concurrent: number;
  disk_quota_mb: number;
  speed_limit_kbps: number;
  auto_resume_on_startup: boolean;
}

export interface DownloadToolsStatus {
  ffmpeg_available: boolean;
  ffmpeg_path: string | null;
  yt_dlp_available: boolean;
  yt_dlp_path: string | null;
}

export interface DownloadQueueSnapshot {
  jobs: DownloadJob[];
  settings: DownloadSettings;
  disk_used_bytes: number;
  disk_quota_bytes: number | null;
  tools: DownloadToolsStatus;
}
