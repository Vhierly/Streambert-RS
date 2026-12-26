import type { AutoBackupSettings } from "../../types/backup";
import type { BootstrapStatus, DohSettings } from "../../types/catalog";
import type { DownloadJob, DownloadSettings } from "../../types/downloads";
import type {
  CustomCollection,
  LibraryEntry,
  ScrobbleSettings,
  SyncProvider,
  SyncProviderStatus,
} from "../../types/library";
import type { StremioAddon, WatchProgress } from "../../types/player";
import type { DiscordRpcStatus, PrivacyBlockStats } from "../../types/privacy";
import { hasDemoQueryFlag, hasLiveProxyQueryFlag } from "../runtimeEnv";

export interface DemoBackupRecord {
  file_name: string;
  size_bytes: number;
  modified_at: string;
  backup_json: string;
}

export interface DemoRuntimeState {
  hasTmdbToken: boolean;
  tmdbLanguage: string;
  doh: DohSettings;
  addons: StremioAddon[];
  watchProgress: Record<string, WatchProgress>;
  downloadJobs: DownloadJob[];
  downloadSettings: DownloadSettings;
  libraryEntries: LibraryEntry[];
  collections: CustomCollection[];
  syncStatuses: SyncProviderStatus[];
  scrobbleSettings: ScrobbleSettings;
  completedScrobbleKeys: Set<string>;
  pendingScrobbles: Record<SyncProvider, number>;
  privacyStats: PrivacyBlockStats;
  discordStatus: DiscordRpcStatus;
  localBackups: DemoBackupRecord[];
  autoBackupSettings: AutoBackupSettings;
}

export function createInitialDemoState(): DemoRuntimeState {
  const isShowcaseMode = hasDemoQueryFlag() || hasLiveProxyQueryFlag();
  return {
    hasTmdbToken: isShowcaseMode,
    tmdbLanguage: "en-US",
    doh: {
      enabled: false,
      provider: "cloudflare",
      custom_url: "",
    },
    addons: [],
    watchProgress: isShowcaseMode
      ? {
          "movie:693134": {
            key: "movie:693134",
            media_kind: "Movie",
            tmdb_id: 693134,
            season: null,
            episode: null,
            position_secs: 4180,
            duration_secs: 9960,
            updated_at: 1_700_000_200,
            title: "Dune: Part Two",
            poster_path: "/demo-art/poster-dune.jpg",
            backdrop_path: "/demo-art/backdrop-dune.jpg",
            episode_name: null,
          },
          "tv:209867:s1e1": {
            key: "tv:209867:s1e1",
            media_kind: "Tv",
            tmdb_id: 209867,
            season: 1,
            episode: 1,
            position_secs: 980,
            duration_secs: 1440,
            updated_at: 1_700_000_100,
            title: "Frieren: Beyond Journey's End",
            poster_path: "/demo-art/poster-frieren.jpg",
            backdrop_path: "/demo-art/backdrop-frieren.jpg",
            episode_name: "The Journey's End",
          },
        }
      : {},
    downloadJobs: isShowcaseMode
      ? [
          {
            id: "demo-dl-1",
            title: "Dune: Part Two",
            url: "https://cdn.example.invalid/dune-part-two.mp4",
            referer: null,
            kind: "http",
            status: "completed",
            media_kind: "Movie",
            tmdb_id: 693134,
            season: null,
            episode: null,
            file_idx: null,
            poster_path: "/demo-art/poster-dune.jpg",
            output_path: "C:\\Users\\Demo\\Downloads\\Streambert\\Dune_Part_Two.mp4",
            bytes_downloaded: 1_420_000_000,
            total_bytes: 1_420_000_000,
            segments_done: 0,
            segments_total: null,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: null,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_500,
          },
          {
            id: "demo-dl-2",
            title: "Frieren: Beyond Journey's End — S01E01",
            url: "https://cdn.example.invalid/frieren-s01e01/master.m3u8",
            referer: null,
            kind: "hls",
            status: "completed",
            media_kind: "Tv",
            tmdb_id: 209867,
            season: 1,
            episode: 1,
            file_idx: null,
            poster_path: "/demo-art/poster-frieren.jpg",
            output_path: "C:\\Users\\Demo\\Downloads\\Streambert\\Frieren_S01E01.mp4",
            bytes_downloaded: 380_000_000,
            total_bytes: 380_000_000,
            segments_done: 142,
            segments_total: 142,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: null,
            created_at: 1_700_000_600,
            updated_at: 1_700_000_900,
          },
        ]
      : [],
    downloadSettings: {
      download_dir: "C:\\Users\\Demo\\Downloads\\Streambert",
      max_concurrent: 2,
      disk_quota_mb: 0,
      speed_limit_kbps: 0,
      auto_resume_on_startup: false,
    },
    libraryEntries: isShowcaseMode
      ? [
          {
            id: "tmdb:movie:693134",
            media_kind: "Movie",
            tmdb_id: 693134,
            external_id: null,
            title: "Dune: Part Two",
            poster_path: "/demo-art/poster-dune.jpg",
            backdrop_path: "/demo-art/backdrop-dune.jpg",
            status: "completed",
            rating: 9,
            episodes_watched: 1,
            total_episodes: 1,
            runtime_mins: 166,
            genres: ["Science Fiction", "Adventure"],
            next_air_date: null,
            notes: null,
            source: "manual",
            created_at: 1_700_000_000,
            updated_at: 1_700_000_300,
          },
          {
            id: "tmdb:tv:209867",
            media_kind: "Tv",
            tmdb_id: 209867,
            external_id: null,
            title: "Frieren: Beyond Journey's End",
            poster_path: "/demo-art/poster-frieren.jpg",
            backdrop_path: "/demo-art/backdrop-frieren.jpg",
            status: "watching",
            rating: 10,
            episodes_watched: 12,
            total_episodes: 28,
            runtime_mins: 24,
            genres: ["Animation", "Adventure"],
            next_air_date: "2026-12-10",
            notes: null,
            source: "manual",
            created_at: 1_700_000_100,
            updated_at: 1_700_000_400,
          },
        ]
      : [],
    collections: isShowcaseMode
      ? [
          {
            id: "demo-col-weekend",
            name: "Weekend Cinema",
            description: "High-priority sci-fi and fantasy picks",
            entry_ids: ["tmdb:movie:693134", "tmdb:tv:209867"],
            created_at: 1_700_000_000,
            updated_at: 1_700_000_400,
          },
        ]
      : [],
    syncStatuses: [
      {
        provider: "anilist",
        connected: false,
        last_synced_at: null,
        last_summary: null,
        client_id: null,
        auto_scrobble: false,
        pending_scrobbles: 0,
        last_scrobble_at: null,
        last_scrobble_error: null,
        account_name: null,
        expires_at: null,
        has_refresh_token: false,
        needs_reauth: false,
      },
      {
        provider: "trakt",
        connected: false,
        last_synced_at: null,
        last_summary: null,
        client_id: null,
        auto_scrobble: false,
        pending_scrobbles: 0,
        last_scrobble_at: null,
        last_scrobble_error: null,
        account_name: null,
        expires_at: null,
        has_refresh_token: false,
        needs_reauth: false,
      },
    ],
    scrobbleSettings: {
      completion_threshold_pct: 85,
      auto_update_library: true,
      auto_scrobble_anilist: false,
      auto_scrobble_trakt: false,
    },
    completedScrobbleKeys: new Set<string>(),
    pendingScrobbles: {
      anilist: 0,
      trakt: 0,
    },
    privacyStats: {
      enabled: true,
      blocked_total: isShowcaseMode ? 12 : 0,
      builtin_rule_count: 45,
      custom_domains: [],
      recent_blocked: [],
    },
    discordStatus: {
      enabled: false,
      connected: false,
      client_id: "1522558650076627076",
      show_timestamps: true,
      current_activity: null,
      last_error: null,
    },
    localBackups: [],
    autoBackupSettings: {
      enabled: false,
      interval_hours: 24,
      max_retained: 5,
    },
  };
}

let demoState: DemoRuntimeState | null = null;
let appliedEpoch = -1;

export function getDemoState(): DemoRuntimeState {
  if (!demoState) {
    demoState = createInitialDemoState();
  }
  return demoState;
}

export function syncDemoResetEpoch(epoch: number): void {
  if (appliedEpoch !== epoch) {
    demoState = createInitialDemoState();
    appliedEpoch = epoch;
  }
}

export function resetDemoRuntimeState(epoch: number): void {
  demoState = createInitialDemoState();
  appliedEpoch = epoch;
}

export function cloneBootstrapStatus(state = getDemoState()): BootstrapStatus {
  return {
    has_tmdb_token: state.hasTmdbToken,
    tmdb_language: state.tmdbLanguage,
    doh: { ...state.doh },
    app_version: "0.6.3-demo",
    secret_storage_backend: "os_keyring",
  };
}
