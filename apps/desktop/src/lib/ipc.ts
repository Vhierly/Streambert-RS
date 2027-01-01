import { invoke } from "@tauri-apps/api/core";
import type {
  BootstrapStatus,
  DiscoverResponse,
  DohApplyResult,
  DohProbeDto,
  DohSettings,
  ExploreFilters,
  HomeTrendingResponse,
  MediaItem,
  MediaKind,
  NewEpisodeAlert,
  SearchTab,
  SmartSearchResponse,
  TvSeasonDetail,
} from "../types/catalog";
import type {
  AddonHealthResult,
  ExternalPlayerInfo,
  ExternalPlayerKind,
  FfmpegStatus,
  MagnetStreamInfo,
  MagnetStreamStatus,
  OnlineSubtitleItem,
  RegisteredMedia,
  ResolvedStream,
  SkipSegment,
  StremioAddon,
  WatchProgress,
} from "../types/player";
import type {
  DownloadJob,
  DownloadQueueSnapshot,
  DownloadSettings,
  EnqueueDownloadRequest,
} from "../types/downloads";
import type {
  AiringCalendarItem,
  CustomCollection,
  ImportFormat,
  ImportSummary,
  LibraryEntry,
  LibraryStats,
  LibraryStatus,
  OAuthStartResult,
  ScrobbleFlushResult,
  ScrobbleSettings,
  SyncProvider,
  SyncProviderStatus,
  SyncRunResult,
  UpsertLibraryEntryRequest,
} from "../types/library";
import type {
  DiscordActivity,
  DiscordRpcSettings,
  DiscordRpcStatus,
  PrivacyBlockStats,
  PrivacyFilterSettings,
} from "../types/privacy";
import type {
  AppBackupExport,
  AppBackupPreview,
  AppBackupRestoreResult,
  AutoBackupSettings,
  LocalBackupEntry,
} from "../types/backup";
import { hasDemoQueryFlag, isLiveProxyMode, isTauriRuntime } from "./runtimeEnv";

export { isLiveProxyMode, isTauriRuntime };

let discordRpcQueue: Promise<unknown> = Promise.resolve();

function enqueueDiscordRpc<T>(op: () => Promise<T>): Promise<T> {
  const next = discordRpcQueue.then(op, op);
  discordRpcQueue = next.then(
    () => undefined,
    () => undefined,
  );
  return next;
}

type DemoRuntimeModule = typeof import("./demo/runtime");
let demoRuntimePromise: Promise<DemoRuntimeModule> | null = null;
let loadedDemoRuntime: DemoRuntimeModule | null = null;
let demoStateEpoch = 0;

function getLoadedDemoRuntime(): DemoRuntimeModule | null {
  if (!loadedDemoRuntime) {
    return null;
  }
  loadedDemoRuntime.syncDemoResetEpoch(demoStateEpoch);
  return loadedDemoRuntime;
}

async function loadDemoRuntime(): Promise<DemoRuntimeModule> {
  if (!demoRuntimePromise) {
    demoRuntimePromise = import("./demo/runtime").then((mod) => {
      loadedDemoRuntime = mod;
      return mod;
    });
  }
  const mod = await demoRuntimePromise;
  mod.syncDemoResetEpoch(demoStateEpoch);
  return mod;
}

function callDemo<T>(fn: (demo: DemoRuntimeModule["demoApi"]) => Promise<T>): Promise<T> {
  const loaded = getLoadedDemoRuntime();
  if (loaded) {
    return fn(loaded.demoApi);
  }
  return loadDemoRuntime().then((mod) => fn(mod.demoApi));
}

let demoPreviewEnabled = false;

export interface DiagnosticLogExport {
  logs_text: string;
  saved_path: string;
  file_name: string;
  logs_dir: string;
  file_count: number;
  line_count: number;
}

export function isDemoPreviewEnabled(): boolean {
  return demoPreviewEnabled;
}

export function setDemoPreview(enabled: boolean): void {
  demoPreviewEnabled = enabled;
}

export function isDemoMode(): boolean {
  return demoPreviewEnabled || hasDemoQueryFlag() || isLiveProxyMode() || !isTauriRuntime();
}

export function resetDemoState(): void {
  demoPreviewEnabled = false;
  demoStateEpoch += 1;
  loadedDemoRuntime?.resetDemoRuntimeState(demoStateEpoch);
}

export const api = {
  async bootstrap(): Promise<BootstrapStatus> {
    if (!isDemoMode()) {
      return invoke<BootstrapStatus>("bootstrap", {});
    }
    return callDemo((d) => d.bootstrap());
  },

  async setTmdbToken(token: string): Promise<BootstrapStatus> {
    if (isTauriRuntime()) {
      demoPreviewEnabled = false;
    }
    if (!isDemoMode()) {
      return invoke<BootstrapStatus>("set_tmdb_token", { token });
    }
    return callDemo((d) => d.setTmdbToken(token));
  },

  async testTmdbToken(token?: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("test_tmdb_token", { token });
    }
    return callDemo((d) => d.testTmdbToken(token));
  },

  async clearTmdbToken(): Promise<BootstrapStatus> {
    if (!isDemoMode()) {
      return invoke<BootstrapStatus>("clear_tmdb_token", {});
    }
    return callDemo((d) => d.clearTmdbToken());
  },

  async setTmdbLanguage(language: string): Promise<string> {
    if (!isDemoMode()) {
      return invoke<string>("set_tmdb_language", { language });
    }
    return callDemo((d) => d.setTmdbLanguage(language));
  },

  async getDohSettings(): Promise<DohSettings> {
    if (!isDemoMode()) {
      return invoke<DohSettings>("get_doh_settings", {});
    }
    return callDemo((d) => d.getDohSettings());
  },

  async setDohSettings(settings: DohSettings): Promise<DohApplyResult> {
    if (!isDemoMode()) {
      return invoke<DohApplyResult>("set_doh_settings", { settings });
    }
    return callDemo((d) => d.setDohSettings(settings));
  },

  async testDohConnection(): Promise<DohProbeDto> {
    if (!isDemoMode()) {
      return invoke<DohProbeDto>("test_doh_connection", {});
    }
    return callDemo((d) => d.testDohConnection());
  },

  async fetchHomeTrending(): Promise<HomeTrendingResponse> {
    if (!isDemoMode()) {
      return invoke<HomeTrendingResponse>("fetch_home_trending", {});
    }
    return callDemo((d) => d.fetchHomeTrending());
  },

  async discoverCatalog(
    filters: ExploreFilters,
    page = 1,
    watchRegion = "US",
    todayYmd: string | null = null,
  ): Promise<DiscoverResponse> {
    if (!isDemoMode()) {
      return invoke<DiscoverResponse>("discover_catalog", {
        filters,
        page,
        watchRegion,
        todayYmd,
      });
    }
    return callDemo((d) => d.discoverCatalog(filters, page, watchRegion, todayYmd));
  },

  async smartSearch(
    query: string,
    page = 1,
    tab: SearchTab = "All",
  ): Promise<SmartSearchResponse> {
    if (!isDemoMode()) {
      return invoke<SmartSearchResponse>("smart_search", {
        query,
        page,
        tab,
      });
    }
    return callDemo((d) => d.smartSearch(query, page, tab));
  },

  async fetchMediaDetail(mediaKind: MediaKind, id: number): Promise<MediaItem> {
    if (!isDemoMode()) {
      return invoke<MediaItem>("fetch_media_detail", {
        mediaKind,
        id,
      });
    }
    return callDemo((d) => d.fetchMediaDetail(mediaKind, id));
  },

  async fetchTvSeason(tvId: number, seasonNumber: number): Promise<TvSeasonDetail> {
    if (!isDemoMode()) {
      return invoke<TvSeasonDetail>("fetch_tv_season", {
        tvId,
        seasonNumber,
      });
    }
    return callDemo((d) => d.fetchTvSeason(tvId, seasonNumber));
  },

  async fetchPersonCredits(personId: number): Promise<MediaItem> {
    if (!isDemoMode()) {
      return invoke<MediaItem>("fetch_person_credits", {
        personId,
      });
    }
    return callDemo((d) => d.fetchPersonCredits(personId));
  },

  async listStremioAddons(): Promise<StremioAddon[]> {
    if (!isDemoMode()) {
      return invoke<StremioAddon[]>("list_stremio_addons", {});
    }
    return callDemo((d) => d.listStremioAddons());
  },

  async addStremioAddon(url: string): Promise<StremioAddon[]> {
    if (!isDemoMode()) {
      return invoke<StremioAddon[]>("add_stremio_addon", { url });
    }
    return callDemo((d) => d.addStremioAddon(url));
  },

  async removeStremioAddon(addonId: string): Promise<StremioAddon[]> {
    if (!isDemoMode()) {
      return invoke<StremioAddon[]>("remove_stremio_addon", { addonId });
    }
    return callDemo((d) => d.removeStremioAddon(addonId));
  },

  async toggleStremioAddon(addonId: string, enabled: boolean): Promise<StremioAddon[]> {
    if (!isDemoMode()) {
      return invoke<StremioAddon[]>("toggle_stremio_addon", { addonId, enabled });
    }
    return callDemo((d) => d.toggleStremioAddon(addonId, enabled));
  },

  async pingStremioAddon(addonId: string): Promise<AddonHealthResult> {
    if (!isDemoMode()) {
      return invoke<AddonHealthResult>("ping_stremio_addon", { addonId });
    }
    return callDemo((d) => d.pingStremioAddon(addonId));
  },

  async fetchStremioStreams(
    mediaKind: MediaKind,
    imdbId: string,
    season?: number,
    episode?: number,
  ): Promise<ResolvedStream[]> {
    if (!isDemoMode()) {
      return invoke<ResolvedStream[]>("fetch_stremio_streams", {
        mediaKind,
        imdbId,
        season: season ?? null,
        episode: episode ?? null,
      });
    }
    return callDemo((d) => d.fetchStremioStreams(mediaKind, imdbId, season, episode));
  },

  async fetchSkipSegments(
    tmdbId: number,
    season: number,
    episode: number,
    malId?: number | null,
    episodeLengthSecs?: number | null,
    imdbId?: string | null,
    isAnime?: boolean | null,
  ): Promise<SkipSegment[]> {
    if (!isDemoMode()) {
      return invoke<SkipSegment[]>("fetch_skip_segments", {
        tmdbId,
        season,
        episode,
        malId: malId ?? null,
        episodeLengthSecs: episodeLengthSecs ?? null,
        imdbId: imdbId ?? null,
        isAnime: isAnime ?? null,
      });
    }
    return callDemo((d) => d.fetchSkipSegments());
  },

  async registerLocalMedia(filePath: string): Promise<RegisteredMedia> {
    if (!isDemoMode()) {
      return invoke<RegisteredMedia>("register_local_media", { filePath });
    }
    return callDemo((d) => d.registerLocalMedia(filePath));
  },

  async convertSubtitleText(raw: string): Promise<string> {
    if (!isDemoMode()) {
      return invoke<string>("convert_subtitle_text", { raw });
    }
    return callDemo((d) => d.convertSubtitleText(raw));
  },

  async detectExternalPlayers(): Promise<ExternalPlayerInfo[]> {
    if (!isDemoMode()) {
      return invoke<ExternalPlayerInfo[]>("detect_external_players", {});
    }
    return callDemo((d) => d.detectExternalPlayers());
  },

  async launchExternalPlayer(
    kind: ExternalPlayerKind,
    target: string,
    startSecs?: number | null,
    title?: string | null,
    referer?: string | null,
  ): Promise<void> {
    if (!isDemoMode()) {
      await invoke<void>("launch_external_player", {
        kind,
        target,
        startSecs: startSecs ?? null,
        title: title ?? null,
        referer: referer ?? null,
      });
      return;
    }
    return callDemo((d) => d.launchExternalPlayer());
  },

  async getWatchProgress(
    mediaKind: MediaKind,
    tmdbId: number,
    season?: number,
    episode?: number,
  ): Promise<WatchProgress | null> {
    if (!isDemoMode()) {
      return invoke<WatchProgress | null>("get_watch_progress", {
        mediaKind,
        tmdbId,
        season: season ?? null,
        episode: episode ?? null,
      });
    }
    return callDemo((d) => d.getWatchProgress(mediaKind, tmdbId, season, episode));
  },

  async startMagnetStream(
    magnetUri: string,
    fileIdx?: number | null,
  ): Promise<MagnetStreamInfo> {
    if (!isDemoMode()) {
      return invoke<MagnetStreamInfo>("start_magnet_stream", {
        magnetUri,
        fileIdx: fileIdx ?? null,
      });
    }
    return callDemo((d) => d.startMagnetStream());
  },

  async getMagnetStreamStatus(token: string): Promise<MagnetStreamStatus> {
    if (!isDemoMode()) {
      return invoke<MagnetStreamStatus>("get_magnet_stream_status", { token });
    }
    return callDemo((d) => d.getMagnetStreamStatus(token));
  },

  async stopMagnetStream(token: string): Promise<void> {
    if (!isDemoMode()) {
      await invoke<void>("stop_magnet_stream", { token });
      return;
    }
    return callDemo((d) => d.stopMagnetStream());
  },

  async getFfmpegStatus(): Promise<FfmpegStatus> {
    if (!isDemoMode()) {
      return invoke<FfmpegStatus>("get_ffmpeg_status", {});
    }
    return callDemo((d) => d.getFfmpegStatus());
  },

  async ensureFfmpeg(): Promise<FfmpegStatus> {
    if (!isDemoMode()) {
      return invoke<FfmpegStatus>("ensure_ffmpeg", {});
    }
    return callDemo((d) => d.ensureFfmpeg());
  },

  async searchOnlineSubtitles(
    mediaKind: MediaKind,
    imdbId: string,
    season?: number,
    episode?: number,
  ): Promise<OnlineSubtitleItem[]> {
    if (!isDemoMode()) {
      return invoke<OnlineSubtitleItem[]>("search_online_subtitles", {
        mediaKind,
        imdbId,
        season: season ?? null,
        episode: episode ?? null,
      });
    }
    return callDemo((d) => d.searchOnlineSubtitles());
  },

  async fetchSubtitleVtt(url: string): Promise<string> {
    if (!isDemoMode()) {
      return invoke<string>("fetch_subtitle_vtt", { url });
    }
    return callDemo((d) => d.fetchSubtitleVtt());
  },

  async extractEmbeddedSubtitle(token: string, subIdx: number): Promise<string> {
    if (!isDemoMode()) {
      return invoke<string>("extract_embedded_subtitle", { token, subIdx });
    }
    return callDemo((d) => d.extractEmbeddedSubtitle());
  },

  async listWatchProgress(): Promise<WatchProgress[]> {
    if (!isDemoMode()) {
      return invoke<WatchProgress[]>("list_watch_progress", {});
    }
    return callDemo((d) => d.listWatchProgress());
  },

  async removeWatchProgress(key: string): Promise<WatchProgress[]> {
    if (!isDemoMode()) {
      return invoke<WatchProgress[]>("remove_watch_progress", { key });
    }
    return callDemo((d) => d.removeWatchProgress(key));
  },

  async clearWatchProgress(): Promise<WatchProgress[]> {
    if (!isDemoMode()) {
      return invoke<WatchProgress[]>("clear_watch_progress", {});
    }
    return callDemo((d) => d.clearWatchProgress());
  },

  async checkNewEpisodes(force = false): Promise<NewEpisodeAlert[]> {
    if (!isDemoMode()) {
      return invoke<NewEpisodeAlert[]>("check_new_episodes", { force });
    }
    return callDemo((d) => d.checkNewEpisodes());
  },

  async saveWatchProgress(
    mediaKind: MediaKind,
    tmdbId: number,
    season: number | undefined,
    episode: number | undefined,
    positionSecs: number,
    durationSecs: number,
    meta?: {
      title?: string;
      posterPath?: string | null;
      backdropPath?: string | null;
      episodeName?: string | null;
      imdbId?: string | null;
      anilistId?: number | null;
      isAnime?: boolean;
      totalEpisodes?: number | null;
    },
  ): Promise<WatchProgress> {
    if (!isDemoMode()) {
      const payload: Record<string, unknown> = {
        mediaKind,
        tmdbId,
        season: season ?? null,
        episode: episode ?? null,
        positionSecs,
        durationSecs,
        title: meta?.title ?? null,
        posterPath: meta?.posterPath ?? null,
        backdropPath: meta?.backdropPath ?? null,
        episodeName: meta?.episodeName ?? null,
      };
      if (meta?.imdbId !== undefined) {
        payload.imdbId = meta.imdbId;
      }
      if (meta?.anilistId !== undefined) {
        payload.anilistId = meta.anilistId;
      }
      if (meta?.isAnime !== undefined) {
        payload.isAnime = meta.isAnime;
      }
      if (meta?.totalEpisodes !== undefined) {
        payload.totalEpisodes = meta.totalEpisodes;
      }
      return invoke<WatchProgress>("save_watch_progress", payload);
    }
    return callDemo((d) =>
      d.saveWatchProgress(mediaKind, tmdbId, season, episode, positionSecs, durationSecs, meta),
    );
  },

  async getDownloadsSnapshot(): Promise<DownloadQueueSnapshot> {
    if (!isDemoMode()) {
      return invoke<DownloadQueueSnapshot>("get_downloads_snapshot", {});
    }
    return callDemo((d) => d.getDownloadsSnapshot());
  },

  async enqueueDownload(req: EnqueueDownloadRequest): Promise<DownloadJob> {
    if (!isDemoMode()) {
      return invoke<DownloadJob>("enqueue_download", { req });
    }
    return callDemo((d) => d.enqueueDownload(req));
  },

  async enqueueBatchDownloads(reqs: EnqueueDownloadRequest[]): Promise<DownloadJob[]> {
    if (!isDemoMode()) {
      return invoke<DownloadJob[]>("enqueue_batch_downloads", { reqs });
    }
    return callDemo((d) => d.enqueueBatchDownloads(reqs));
  },

  async pauseDownload(id: string): Promise<DownloadJob> {
    if (!isDemoMode()) {
      return invoke<DownloadJob>("pause_download", { id });
    }
    return callDemo((d) => d.pauseDownload(id));
  },

  async resumeDownload(id: string): Promise<DownloadJob> {
    if (!isDemoMode()) {
      return invoke<DownloadJob>("resume_download", { id });
    }
    return callDemo((d) => d.resumeDownload(id));
  },

  async retryDownload(id: string): Promise<DownloadJob> {
    if (!isDemoMode()) {
      return invoke<DownloadJob>("retry_download", { id });
    }
    return callDemo((d) => d.retryDownload(id));
  },

  async cancelDownload(id: string): Promise<DownloadJob> {
    if (!isDemoMode()) {
      return invoke<DownloadJob>("cancel_download", { id });
    }
    return callDemo((d) => d.cancelDownload(id));
  },

  async removeDownload(id: string, deleteFile = true): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("remove_download", { id, deleteFile });
    }
    return callDemo((d) => d.removeDownload(id));
  },

  async clearCompletedDownloads(): Promise<number> {
    if (!isDemoMode()) {
      return invoke<number>("clear_completed_downloads", {});
    }
    return callDemo((d) => d.clearCompletedDownloads());
  },

  async pauseAllDownloads(): Promise<number> {
    if (!isDemoMode()) {
      return invoke<number>("pause_all_downloads", {});
    }
    return callDemo((d) => d.pauseAllDownloads());
  },

  async resumeAllDownloads(): Promise<number> {
    if (!isDemoMode()) {
      return invoke<number>("resume_all_downloads", {});
    }
    return callDemo((d) => d.resumeAllDownloads());
  },

  async retryAllFailedDownloads(): Promise<number> {
    if (!isDemoMode()) {
      return invoke<number>("retry_all_failed_downloads", {});
    }
    return callDemo((d) => d.retryAllFailedDownloads());
  },

  async moveDownloadToTop(id: string): Promise<DownloadJob> {
    if (!isDemoMode()) {
      return invoke<DownloadJob>("move_download_to_top", { id });
    }
    return callDemo((d) => d.moveDownloadToTop(id));
  },

  async openDownloadFolder(id: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("open_download_folder", { id });
    }
    return callDemo((d) => d.openDownloadFolder(id));
  },

  async updateDownloadSettings(settings: DownloadSettings): Promise<DownloadSettings> {
    if (!isDemoMode()) {
      return invoke<DownloadSettings>("update_download_settings", { settings });
    }
    return callDemo((d) => d.updateDownloadSettings(settings));
  },

  async confirmAppExit(pauseDownloads: boolean): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("confirm_app_exit", { pauseDownloads });
    }
    return callDemo((d) => d.confirmAppExit(pauseDownloads));
  },

  async listLibraryEntries(status: LibraryStatus | null = null): Promise<LibraryEntry[]> {
    if (!isDemoMode()) {
      return invoke<LibraryEntry[]>("list_library_entries", { status });
    }
    return callDemo((d) => d.listLibraryEntries(status));
  },

  async getLibraryEntry(id: string): Promise<LibraryEntry | null> {
    if (!isDemoMode()) {
      return invoke<LibraryEntry | null>("get_library_entry", { id });
    }
    return callDemo((d) => d.getLibraryEntry(id));
  },

  async upsertLibraryEntry(req: UpsertLibraryEntryRequest): Promise<LibraryEntry> {
    if (!isDemoMode()) {
      return invoke<LibraryEntry>("upsert_library_entry", { req });
    }
    return callDemo((d) => d.upsertLibraryEntry(req));
  },

  async deleteLibraryEntry(id: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("delete_library_entry", { id });
    }
    return callDemo((d) => d.deleteLibraryEntry(id));
  },

  async listCustomCollections(): Promise<CustomCollection[]> {
    if (!isDemoMode()) {
      return invoke<CustomCollection[]>("list_custom_collections", {});
    }
    return callDemo((d) => d.listCustomCollections());
  },

  async createCustomCollection(
    name: string,
    description: string | null = null,
  ): Promise<CustomCollection> {
    if (!isDemoMode()) {
      return invoke<CustomCollection>("create_custom_collection", { name, description });
    }
    return callDemo((d) => d.createCustomCollection(name, description));
  },

  async deleteCustomCollection(collectionId: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("delete_custom_collection", { collectionId });
    }
    return callDemo((d) => d.deleteCustomCollection(collectionId));
  },

  async addEntryToCollection(collectionId: string, entryId: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("add_entry_to_collection", { collectionId, entryId });
    }
    return callDemo((d) => d.addEntryToCollection(collectionId, entryId));
  },

  async removeEntryFromCollection(collectionId: string, entryId: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("remove_entry_from_collection", { collectionId, entryId });
    }
    return callDemo((d) => d.removeEntryFromCollection(collectionId, entryId));
  },

  async getLibraryStats(): Promise<LibraryStats> {
    if (!isDemoMode()) {
      return invoke<LibraryStats>("get_library_stats", {});
    }
    return callDemo((d) => d.getLibraryStats());
  },

  async getAiringCalendar(
    fromYmd: string | null = null,
    toYmd: string | null = null,
  ): Promise<AiringCalendarItem[]> {
    if (!isDemoMode()) {
      return invoke<AiringCalendarItem[]>("get_airing_calendar", { fromYmd, toYmd });
    }
    return callDemo((d) => d.getAiringCalendar(fromYmd, toYmd));
  },

  async importLibraryFile(format: ImportFormat, content: string): Promise<ImportSummary> {
    if (!isDemoMode()) {
      return invoke<ImportSummary>("import_library_file", { format, content });
    }
    return callDemo((d) => d.importLibraryFile(format, content));
  },

  async getSyncStatuses(): Promise<SyncProviderStatus[]> {
    if (!isDemoMode()) {
      return invoke<SyncProviderStatus[]>("get_sync_statuses", {});
    }
    return callDemo((d) => d.getSyncStatuses());
  },

  async startOAuthPkce(
    provider: SyncProvider,
    clientId: string,
    clientSecret: string | null = null,
  ): Promise<OAuthStartResult> {
    if (!isDemoMode()) {
      return invoke<OAuthStartResult>("start_oauth_pkce", { provider, clientId, clientSecret });
    }
    return callDemo((d) => d.startOAuthPkce(provider, clientId, clientSecret));
  },

  async completeOAuthCode(provider: SyncProvider, code: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("complete_oauth_code", { provider, code });
    }
    return callDemo((d) => d.completeOAuthCode(provider));
  },

  async syncCloudProvider(provider: SyncProvider, clientId: string): Promise<SyncRunResult> {
    if (!isDemoMode()) {
      return invoke<SyncRunResult>("sync_cloud_provider", { provider, clientId });
    }
    return callDemo((d) => d.syncCloudProvider(provider, clientId));
  },

  async disconnectCloudProvider(provider: SyncProvider): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("disconnect_cloud_provider", { provider });
    }
    return callDemo((d) => d.disconnectCloudProvider(provider));
  },

  async getScrobbleSettings(): Promise<ScrobbleSettings> {
    if (!isDemoMode()) {
      return invoke<ScrobbleSettings>("get_scrobble_settings", {});
    }
    return callDemo((d) => d.getScrobbleSettings());
  },

  async updateScrobbleSettings(settings: ScrobbleSettings): Promise<ScrobbleSettings> {
    if (!isDemoMode()) {
      return invoke<ScrobbleSettings>("update_scrobble_settings", { settings });
    }
    return callDemo((d) => d.updateScrobbleSettings(settings));
  },

  async flushScrobbleQueue(provider: SyncProvider | null = null): Promise<ScrobbleFlushResult> {
    if (!isDemoMode()) {
      return invoke<ScrobbleFlushResult>("flush_scrobble_queue", { provider });
    }
    return callDemo((d) => d.flushScrobbleQueue(provider));
  },

  async getPrivacyStats(): Promise<PrivacyBlockStats> {
    if (!isDemoMode()) {
      return invoke<PrivacyBlockStats>("get_privacy_stats", {});
    }
    return callDemo((d) => d.getPrivacyStats());
  },

  async setPrivacySettings(settings: PrivacyFilterSettings): Promise<PrivacyBlockStats> {
    if (!isDemoMode()) {
      return invoke<PrivacyBlockStats>("set_privacy_settings", { settings });
    }
    return callDemo((d) => d.setPrivacySettings(settings));
  },

  async resetPrivacyStats(): Promise<PrivacyBlockStats> {
    if (!isDemoMode()) {
      return invoke<PrivacyBlockStats>("reset_privacy_stats", {});
    }
    return callDemo((d) => d.resetPrivacyStats());
  },

  async checkPrivacyUrl(url: string): Promise<boolean> {
    if (!isDemoMode()) {
      return invoke<boolean>("check_privacy_url", { url });
    }
    return callDemo((d) => d.checkPrivacyUrl(url));
  },

  async getDiscordRpcStatus(): Promise<DiscordRpcStatus> {
    if (!isDemoMode()) {
      return invoke<DiscordRpcStatus>("get_discord_rpc_status", {});
    }
    return callDemo((d) => d.getDiscordRpcStatus());
  },

  async setDiscordRpcSettings(settings: DiscordRpcSettings): Promise<DiscordRpcStatus> {
    if (!isDemoMode()) {
      return enqueueDiscordRpc(() =>
        invoke<DiscordRpcStatus>("set_discord_rpc_settings", { settings }),
      );
    }
    return callDemo((d) => d.setDiscordRpcSettings(settings));
  },

  async updateDiscordActivity(activity: DiscordActivity): Promise<DiscordRpcStatus> {
    if (!isDemoMode()) {
      return enqueueDiscordRpc(() =>
        invoke<DiscordRpcStatus>("update_discord_activity", { activity }),
      );
    }
    return callDemo((d) => d.updateDiscordActivity(activity));
  },

  async clearDiscordActivity(): Promise<DiscordRpcStatus> {
    if (!isDemoMode()) {
      return enqueueDiscordRpc(() => invoke<DiscordRpcStatus>("clear_discord_activity", {}));
    }
    return callDemo((d) => d.clearDiscordActivity());
  },

  async exportAppBackup(): Promise<AppBackupExport> {
    if (!isDemoMode()) {
      return invoke<AppBackupExport>("export_app_backup", {});
    }
    return callDemo((d) => d.exportAppBackup());
  },

  async previewAppBackup(backupJson: string): Promise<AppBackupPreview> {
    if (!isDemoMode()) {
      return invoke<AppBackupPreview>("preview_app_backup", { backupJson });
    }
    return callDemo((d) => d.previewAppBackup(backupJson));
  },

  async restoreAppBackup(
    backupJson: string,
    replaceExisting: boolean,
  ): Promise<AppBackupRestoreResult> {
    if (!isDemoMode()) {
      return invoke<AppBackupRestoreResult>("restore_app_backup", {
        backupJson,
        replaceExisting,
      });
    }
    return callDemo((d) => d.restoreAppBackup(backupJson, replaceExisting));
  },

  async listLocalBackups(): Promise<LocalBackupEntry[]> {
    if (!isDemoMode()) {
      return invoke<LocalBackupEntry[]>("list_local_backups", {});
    }
    return callDemo((d) => d.listLocalBackups());
  },

  async restoreLocalBackup(
    fileName: string,
    replaceExisting: boolean,
  ): Promise<AppBackupRestoreResult> {
    if (!isDemoMode()) {
      return invoke<AppBackupRestoreResult>("restore_local_backup", {
        fileName,
        replaceExisting,
      });
    }
    return callDemo((d) => d.restoreLocalBackup(fileName, replaceExisting));
  },

  async previewLocalBackup(fileName: string): Promise<AppBackupPreview> {
    if (!isDemoMode()) {
      return invoke<AppBackupPreview>("preview_local_backup", { fileName });
    }
    return callDemo((d) => d.previewLocalBackup(fileName));
  },

  async deleteLocalBackup(fileName: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("delete_local_backup", { fileName });
    }
    return callDemo((d) => d.deleteLocalBackup(fileName));
  },

  async getAutoBackupSettings(): Promise<AutoBackupSettings> {
    if (!isDemoMode()) {
      return invoke<AutoBackupSettings>("get_auto_backup_settings", {});
    }
    return callDemo((d) => d.getAutoBackupSettings());
  },

  async setAutoBackupSettings(settings: AutoBackupSettings): Promise<AutoBackupSettings> {
    if (!isDemoMode()) {
      return invoke<AutoBackupSettings>("set_auto_backup_settings", { settings });
    }
    return callDemo((d) => d.setAutoBackupSettings(settings));
  },

  async exportDiagnosticLogs(): Promise<DiagnosticLogExport> {
    if (!isDemoMode()) {
      return invoke<DiagnosticLogExport>("export_diagnostic_logs", {});
    }
    return callDemo((d) => d.exportDiagnosticLogs());
  },
};
