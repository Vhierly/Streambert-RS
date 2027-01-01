import type {
  AppBackupExport,
  AppBackupPreview,
  AppBackupRestoreResult,
  AutoBackupSettings,
  LocalBackupEntry,
} from "../../types/backup";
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
} from "../../types/catalog";
import type {
  DownloadJob,
  DownloadQueueSnapshot,
  DownloadSettings,
  EnqueueDownloadRequest,
} from "../../types/downloads";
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
} from "../../types/library";
import type {
  AddonHealthResult,
  ExternalPlayerInfo,
  FfmpegStatus,
  MagnetStreamInfo,
  MagnetStreamStatus,
  OnlineSubtitleItem,
  RegisteredMedia,
  ResolvedStream,
  SkipSegment,
  StremioAddon,
  WatchProgress,
} from "../../types/player";
import type {
  DiscordActivity,
  DiscordRpcSettings,
  DiscordRpcStatus,
  PrivacyBlockStats,
  PrivacyFilterSettings,
} from "../../types/privacy";
import { DEMO_ALL_MEDIA, DEMO_ANIME, DEMO_MOVIES, DEMO_PEOPLE, DEMO_TV_SEASONS, DEMO_TV_SERIES } from "../demoData";
import type { DiagnosticLogExport } from "../ipc";
import { hasDemoQueryFlag, isLiveProxyMode } from "../runtimeEnv";
import { srtToVttClient } from "../subtitles";
import {
  buildDemoBackupRecord,
  computeSha256Hex,
  parseDemoBackup,
  verifyDemoBackupChecksum,
} from "./backup";
import {
  annotateMediaItem,
  buildLiveDiscoverPath,
  fetchProxyAnilistSeasons,
  filterDemoDiscover,
  filterDemoSearch,
  isAnimeItem,
  proxyTmdbGet,
  resolveDemoDohEndpoint,
} from "./catalog";
import {
  cloneBootstrapStatus,
  getDemoState,
  resetDemoRuntimeState,
  syncDemoResetEpoch,
} from "./state";

export { resetDemoRuntimeState, syncDemoResetEpoch };

function isDemoDownloadDirAvailable(downloadDir: string | undefined): boolean {
  if (downloadDir === undefined) {
    return true;
  }
  const trimmed = downloadDir.trim();
  if (!trimmed) {
    return true;
  }
  return trimmed.startsWith("/") || /^[A-Za-z]:[\\/]/.test(trimmed);
}

async function canonicalDemoLibraryId(req: UpsertLibraryEntryRequest): Promise<string> {
  const explicit = req.id?.trim();
  if (explicit) {
    return explicit;
  }
  const kindStr = req.media_kind === "Tv" ? "tv" : "movie";
  if (req.tmdb_id !== undefined && req.tmdb_id !== null) {
    return `tmdb:${kindStr}:${req.tmdb_id}`;
  }
  const externalId = req.external_id?.trim();
  if (externalId) {
    return `ext:${kindStr}:${externalId.toLowerCase()}`;
  }
  const trimmedTitle = req.title.trim();
  const lower = trimmedTitle.toLowerCase();
  const hasNonAscii = /[^\x00-\x7F]/.test(trimmedTitle);
  let slug = "";
  let lastDash = false;
  for (const c of lower) {
    if ((c >= "a" && c <= "z") || (c >= "0" && c <= "9")) {
      slug += c;
      lastDash = false;
    } else if (!lastDash && slug.length > 0) {
      slug += "-";
      lastDash = true;
    }
  }
  slug = slug.replace(/^-+|-+$/g, "");
  if (slug.length === 0 || hasNonAscii) {
    const digest = await computeSha256Hex(`${kindStr}:${lower}`);
    const hashHex = digest.slice(0, 16);
    return slug.length === 0
      ? `custom:${kindStr}:h-${hashHex}`
      : `custom:${kindStr}:${slug}-${hashHex}`;
  }
  return `custom:${kindStr}:${slug}`;
}

export const demoApi = {
  async bootstrap(): Promise<BootstrapStatus> {
    return cloneBootstrapStatus();
  },

  async setTmdbToken(token: string): Promise<BootstrapStatus> {
    if (!token.trim()) {
      throw new Error("TMDB token cannot be empty");
    }
    getDemoState().hasTmdbToken = true;
    return cloneBootstrapStatus();
  },

  async testTmdbToken(token?: string): Promise<void> {
    if (token?.trim()) {
      return;
    }
    if (!getDemoState().hasTmdbToken) {
      throw new Error("No TMDB token is saved. Enter a token to test.");
    }
  },

  async clearTmdbToken(): Promise<BootstrapStatus> {
    getDemoState().hasTmdbToken = false;
    return cloneBootstrapStatus();
  },

  async setTmdbLanguage(language: string): Promise<string> {
    const trimmed = language.trim();
    if (!trimmed) {
      throw new Error("TMDB language cannot be empty");
    }
    getDemoState().tmdbLanguage = trimmed;
    return trimmed;
  },

  async getDohSettings(): Promise<DohSettings> {
    return { ...getDemoState().doh };
  },

  async setDohSettings(settings: DohSettings): Promise<DohApplyResult> {
    const normalized: DohSettings = {
      enabled: settings.enabled,
      provider: settings.provider,
      custom_url: settings.custom_url.trim(),
    };
    const activeServer = resolveDemoDohEndpoint(normalized);
    getDemoState().doh = normalized;
    return {
      ok: true,
      active_server: activeServer,
      settings: { ...normalized },
    };
  },

  async testDohConnection(): Promise<DohProbeDto> {
    const demoState = getDemoState();
    const activeServer = resolveDemoDohEndpoint(demoState.doh);
    return {
      ok: true,
      latency_ms: demoState.doh.enabled ? 24 : 18,
      active_server: activeServer,
      error: null,
    };
  },

  async fetchHomeTrending(): Promise<HomeTrendingResponse> {
    if (isLiveProxyMode()) {
      const [allRes, movieRes, tvRes] = await Promise.all([
        proxyTmdbGet<{ results?: MediaItem[] }>("/trending/all/day"),
        proxyTmdbGet<{ results?: MediaItem[] }>("/trending/movie/day"),
        proxyTmdbGet<{ results?: MediaItem[] }>("/trending/tv/day"),
      ]);
      const trendingAll = (allRes.results ?? []).map((item) => annotateMediaItem(item));
      const trendingMovies = (movieRes.results ?? []).map((item) =>
        annotateMediaItem(item, "movie"),
      );
      const trendingTv = (tvRes.results ?? []).map((item) => annotateMediaItem(item, "tv"));
      const hero =
        trendingAll.find((item) => !!item.backdrop_path) ??
        trendingAll[0] ??
        trendingMovies[0] ??
        null;
      return {
        hero,
        trending_all: trendingAll,
        trending_movies: trendingMovies,
        trending_tv: trendingTv,
      };
    }
    const trendingAll = [
      DEMO_MOVIES[0],
      DEMO_ANIME[0],
      DEMO_TV_SERIES[0],
      DEMO_TV_SERIES[1],
      DEMO_MOVIES[1],
      DEMO_ANIME[2],
    ];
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
    if (isLiveProxyMode()) {
      const today = todayYmd ?? new Date().toISOString().slice(0, 10);
      const { path, mediaKind } = buildLiveDiscoverPath(filters, page, watchRegion, today);
      const fallbackType = mediaKind === "Movie" ? "movie" : "tv";
      const data = await proxyTmdbGet<{
        page?: number;
        total_pages?: number;
        results?: MediaItem[];
      }>(path);
      return {
        media_kind: mediaKind,
        page: data.page ?? Math.max(1, page),
        total_pages: data.total_pages ?? 1,
        results: (data.results ?? []).map((item) => annotateMediaItem(item, fallbackType)),
      };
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
    if (isLiveProxyMode()) {
      const trimmed = query.trim();
      if (!trimmed) {
        return { page: Math.max(1, page), total_pages: 0, results: [] };
      }
      const qs = new URLSearchParams({
        query: trimmed,
        page: String(Math.max(1, page)),
        include_adult: "false",
      });
      const data = await proxyTmdbGet<{
        page?: number;
        total_pages?: number;
        results?: MediaItem[];
      }>(`/search/multi?${qs.toString()}`);
      const valid = (data.results ?? [])
        .filter(
          (item) =>
            item.media_type === "movie" ||
            item.media_type === "tv" ||
            item.media_type === "person",
        )
        .map((item) => annotateMediaItem(item));
      const filtered = valid.filter((item) => {
        if (tab === "All") return true;
        if (tab === "Movie") return item.media_type === "movie";
        if (tab === "Tv") return item.media_type === "tv";
        if (tab === "Person") return item.media_type === "person";
        if (tab === "Anime") return (item.media_type === "movie" || item.media_type === "tv") && !!item.is_anime;
        return false;
      });
      return {
        page: data.page ?? Math.max(1, page),
        total_pages: data.total_pages ?? 1,
        results: filtered,
      };
    }
    const results = filterDemoSearch(query, tab);
    return {
      page: Math.max(1, page),
      total_pages: results.length > 0 ? 1 : 0,
      results,
    };
  },

  async fetchMediaDetail(mediaKind: MediaKind, id: number): Promise<MediaItem> {
    if (isLiveProxyMode()) {
      const kindPath = mediaKind === "Movie" ? "movie" : "tv";
      const append =
        mediaKind === "Movie"
          ? "credits,recommendations,videos,external_ids"
          : "credits,recommendations,videos,episode_groups,external_ids";
      const raw = await proxyTmdbGet<MediaItem>(
        `/${kindPath}/${id}?append_to_response=${append}`,
      );
      const enriched = annotateMediaItem(raw, kindPath);
      if (enriched.is_anime) {
        const title = enriched.title ?? enriched.name ?? "";
        const anilistSeasons = await fetchProxyAnilistSeasons(title);
        if (anilistSeasons.length > 0) {
          enriched.anilist_seasons = anilistSeasons;
        }
      }
      return enriched;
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
    if (isLiveProxyMode()) {
      return proxyTmdbGet<TvSeasonDetail>(`/tv/${tvId}/season/${seasonNumber}`);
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
          still_path: "/demo-art/still-frieren-1.jpg",
        },
      ],
    };
  },

  async fetchPersonCredits(personId: number): Promise<MediaItem> {
    if (isLiveProxyMode()) {
      const raw = await proxyTmdbGet<MediaItem>(
        `/person/${personId}?append_to_response=combined_credits`,
      );
      return { ...raw, media_type: "person" };
    }
    const person = DEMO_PEOPLE.find((p) => p.id === personId);
    if (!person) {
      throw new Error(`Demo person not found: #${personId}`);
    }
    return person;
  },

  async listStremioAddons(): Promise<StremioAddon[]> {
    return [...getDemoState().addons];
  },

  async addStremioAddon(url: string): Promise<StremioAddon[]> {
    const demoState = getDemoState();
    const trimmed = url.trim().replace(/^stremio:\/\//i, "https://");
    const withProto = /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
    const parsed = new URL(withProto);
    const cleanPath = parsed.pathname.replace(/\/+$/, "");
    const manifestPath = cleanPath.endsWith("/manifest.json")
      ? cleanPath
      : `${cleanPath}/manifest.json`;
    const manifestUrl = `${parsed.origin}${manifestPath}`;
    const baseUrl = `${parsed.origin}${manifestPath.slice(0, -"/manifest.json".length)}`;
    const id = `demo.${parsed.hostname}`;
    const addon: StremioAddon = {
      id,
      name: `${parsed.hostname} (Addon)`,
      version: "1.0.0",
      description: "Configured Stremio v1 stream addon.",
      logo: null,
      manifest_url: manifestUrl,
      base_url: baseUrl,
      types: ["movie", "series"],
      enabled: true,
    };
    const next = demoState.addons.filter((a) => a.id !== id);
    next.push(addon);
    demoState.addons = next;
    return [...demoState.addons];
  },

  async removeStremioAddon(addonId: string): Promise<StremioAddon[]> {
    const demoState = getDemoState();
    demoState.addons = demoState.addons.filter((a) => a.id !== addonId);
    return [...demoState.addons];
  },

  async toggleStremioAddon(addonId: string, enabled: boolean): Promise<StremioAddon[]> {
    const demoState = getDemoState();
    demoState.addons = demoState.addons.map((a) =>
      a.id === addonId ? { ...a, enabled } : a,
    );
    return [...demoState.addons];
  },

  async pingStremioAddon(addonId: string): Promise<AddonHealthResult> {
    return { addon_id: addonId, ok: true, latency_ms: 19, error: null };
  },

  async fetchStremioStreams(
    mediaKind: MediaKind,
    imdbId: string,
    season?: number,
    episode?: number,
  ): Promise<ResolvedStream[]> {
    const enabled = getDemoState().addons.filter((a) => a.enabled);
    if (enabled.length === 0) {
      return [];
    }
    return enabled.map((addon, idx) => ({
      id: `${addon.id}:${idx}`,
      addon_id: addon.id,
      addon_name: addon.name,
      title:
        mediaKind === "Tv"
          ? `${imdbId} S${season ?? 1}E${episode ?? 1} 1080p`
          : `${imdbId} 1080p Direct`,
      description: "Demo stream resolved via Stremio Addon Protocol v1",
      quality: "1080p",
      url: "https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/BigBuckBunny.mp4",
      external_url: null,
      info_hash: null,
      magnet_uri: null,
      headers: {},
      is_hls: false,
      seeds: 0,
      score: 1030,
    }));
  },

  async fetchSkipSegments(): Promise<SkipSegment[]> {
    if (isLiveProxyMode()) {
      return [];
    }
    return [
      { kind: "intro", start_secs: 5, end_secs: 90 },
      { kind: "outro", start_secs: 1320, end_secs: 1410 },
    ];
  },

  async registerLocalMedia(filePath: string): Promise<RegisteredMedia> {
    const demoJob = getDemoState().downloadJobs.find((j) => j.output_path === filePath);
    if (demoJob) {
      return {
        token: `demo-local-${demoJob.id}`,
        url: "https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/BigBuckBunny.mp4",
        file_name: demoJob.title || "Offline_Video.mp4",
        mime_type: "video/mp4",
        size_bytes: demoJob.bytes_downloaded || 158_000_000,
        duration_secs: 596,
        remux_url: null,
        needs_audio_remux: false,
        needs_video_transcode: false,
        audio_tracks: [],
        embedded_subs: [],
      };
    }
    throw new Error("Local path streaming requires the desktop Tauri runtime. Use the file picker instead.");
  },

  async convertSubtitleText(raw: string): Promise<string> {
    return srtToVttClient(raw);
  },

  async detectExternalPlayers(): Promise<ExternalPlayerInfo[]> {
    return [];
  },

  async launchExternalPlayer(): Promise<void> {
    return undefined;
  },

  async getWatchProgress(
    mediaKind: MediaKind,
    tmdbId: number,
    season?: number,
    episode?: number,
  ): Promise<WatchProgress | null> {
    const key =
      mediaKind === "Movie"
        ? `movie:${tmdbId}`
        : `tv:${tmdbId}:s${season ?? 1}e${episode ?? 1}`;
    return getDemoState().watchProgress[key] ?? null;
  },

  async startMagnetStream(): Promise<MagnetStreamInfo> {
    return {
      token: "demo-magnet-token",
      torrent_id: 1,
      stream_url: "https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/BigBuckBunny.mp4",
      remux_url: null,
      file_name: "Demo.P2P.1080p.mp4",
      mime_type: "video/mp4",
      size_bytes: 158_000_000,
      duration_secs: 596,
      needs_audio_remux: false,
      needs_video_transcode: false,
      audio_tracks: [],
      embedded_subs: [],
      peers: 12,
      download_speed_bps: 2_600_000,
      downloaded_bytes: 8_400_000,
      progress_pct: 5.3,
    };
  },

  async getMagnetStreamStatus(token: string): Promise<MagnetStreamStatus> {
    return {
      token,
      file_name: "Demo.P2P.1080p.mp4",
      peers: 14,
      download_speed_bps: 3_100_000,
      downloaded_bytes: 16_000_000,
      total_bytes: 158_000_000,
      progress_pct: 10.1,
      state: "live",
    };
  },

  async stopMagnetStream(): Promise<void> {
    return undefined;
  },

  async getFfmpegStatus(): Promise<FfmpegStatus> {
    return { available: true, executable_path: "ffmpeg (demo)" };
  },

  async ensureFfmpeg(): Promise<FfmpegStatus> {
    return { available: true, executable_path: "ffmpeg (demo)" };
  },

  async searchOnlineSubtitles(): Promise<OnlineSubtitleItem[]> {
    return [
      {
        id: "demo-sub-id",
        lang: "id",
        lang_label: "Indonesian",
        url: "https://subs.example.invalid/id.srt",
        source: "OpenSubtitles v3",
      },
      {
        id: "demo-sub-en",
        lang: "en",
        lang_label: "English",
        url: "https://subs.example.invalid/en.srt",
        source: "OpenSubtitles v3",
      },
    ];
  },

  async fetchSubtitleVtt(): Promise<string> {
    return "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nDemo subtitle line\n";
  },

  async extractEmbeddedSubtitle(): Promise<string> {
    return "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nEmbedded demo subtitle\n";
  },

  async listWatchProgress(): Promise<WatchProgress[]> {
    return Object.values(getDemoState().watchProgress).sort((a, b) => b.updated_at - a.updated_at);
  },

  async removeWatchProgress(key: string): Promise<WatchProgress[]> {
    const demoState = getDemoState();
    delete demoState.watchProgress[key];
    return Object.values(demoState.watchProgress).sort((a, b) => b.updated_at - a.updated_at);
  },

  async clearWatchProgress(): Promise<WatchProgress[]> {
    getDemoState().watchProgress = {};
    return [];
  },

  async checkNewEpisodes(): Promise<NewEpisodeAlert[]> {
    if (hasDemoQueryFlag()) {
      return [
        {
          tmdb_id: 209867,
          title: "Frieren: Beyond Journey's End",
          poster_path: "/demo-art/poster-frieren.jpg",
          backdrop_path: "/demo-art/backdrop-frieren.jpg",
          season_number: 1,
          episode_number: 2,
          episode_name: "It Didn't Have to Be Magic",
          air_date: "2026-12-06",
          next_air_date: "2026-12-13",
        },
      ];
    }
    return [];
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
    const state = getDemoState();
    const key =
      mediaKind === "Movie"
        ? `movie:${tmdbId}`
        : `tv:${tmdbId}:s${season ?? 1}e${episode ?? 1}`;
    const now = Math.floor(Date.now() / 1000);
    const entry: WatchProgress = {
      key,
      media_kind: mediaKind,
      tmdb_id: tmdbId,
      season: mediaKind === "Tv" ? (season ?? 1) : null,
      episode: mediaKind === "Tv" ? (episode ?? 1) : null,
      position_secs: positionSecs,
      duration_secs: durationSecs,
      updated_at: now,
      title: meta?.title ?? "",
      poster_path: meta?.posterPath ?? null,
      backdrop_path: meta?.backdropPath ?? null,
      episode_name: meta?.episodeName ?? null,
    };
    state.watchProgress[key] = entry;

    const threshold = state.scrobbleSettings.completion_threshold_pct;
    const completed =
      tmdbId > 0 &&
      durationSecs > 0 &&
      (positionSecs / durationSecs) * 100 >= threshold;
    if (completed && !state.completedScrobbleKeys.has(key)) {
      state.completedScrobbleKeys.add(key);
      if (state.scrobbleSettings.auto_update_library) {
        const canonicalId =
          mediaKind === "Movie" ? `tmdb:movie:${tmdbId}` : `tmdb:tv:${tmdbId}`;
        const existingIdx = state.libraryEntries.findIndex(
          (e) => e.id === canonicalId || (e.media_kind === mediaKind && e.tmdb_id === tmdbId),
        );
        const existing = existingIdx >= 0 ? state.libraryEntries[existingIdx] : null;
        if (existing || (meta?.title && meta.title.trim().length > 0)) {
          const nextEpisodes =
            mediaKind === "Movie"
              ? 1
              : Math.max(existing?.episodes_watched ?? 0, episode ?? 1);
          const totalEps =
            mediaKind === "Movie"
              ? existing?.total_episodes ?? 1
              : meta?.totalEpisodes ?? existing?.total_episodes ?? null;
          const nextStatus: LibraryStatus =
            mediaKind === "Movie" || (totalEps !== null && totalEps > 0 && nextEpisodes >= totalEps)
              ? "completed"
              : existing?.status === "plan_to_watch" ||
                  existing?.status === "on_hold" ||
                  existing?.status === "dropped" ||
                  !existing
                ? "watching"
                : existing.status;

          const updated: LibraryEntry = {
            id: existing?.id ?? canonicalId,
            media_kind: mediaKind,
            tmdb_id: tmdbId,
            external_id:
              existing?.external_id ??
              meta?.imdbId ??
              (meta?.anilistId ? `anilist:${meta.anilistId}` : null),
            title: existing?.title ?? meta?.title ?? "",
            poster_path: existing?.poster_path ?? meta?.posterPath ?? null,
            backdrop_path: existing?.backdrop_path ?? meta?.backdropPath ?? null,
            status: nextStatus,
            rating: existing?.rating ?? null,
            episodes_watched: totalEps && totalEps > 0 ? Math.min(nextEpisodes, totalEps) : nextEpisodes,
            total_episodes: totalEps,
            runtime_mins: existing?.runtime_mins ?? (durationSecs >= 60 ? Math.round(durationSecs / 60) : null),
            genres: existing?.genres ?? [],
            next_air_date: existing?.next_air_date ?? null,
            notes: existing?.notes ?? null,
            source: existing?.source ?? "playback",
            created_at: existing?.created_at ?? now,
            updated_at: now,
          };
          if (existingIdx >= 0) {
            state.libraryEntries[existingIdx] = updated;
          } else {
            state.libraryEntries.unshift(updated);
          }
        }
      }
      if (state.scrobbleSettings.auto_scrobble_anilist && meta?.isAnime) {
        const st = state.syncStatuses.find((s) => s.provider === "anilist");
        if (st?.connected) {
          st.last_scrobble_at = now;
        } else {
          state.pendingScrobbles.anilist += 1;
        }
      }
      if (state.scrobbleSettings.auto_scrobble_trakt) {
        const st = state.syncStatuses.find((s) => s.provider === "trakt");
        if (st?.connected) {
          st.last_scrobble_at = now;
        } else {
          state.pendingScrobbles.trakt += 1;
        }
      }
    }

    return entry;
  },

  async getDownloadsSnapshot(): Promise<DownloadQueueSnapshot> {
    const demoState = getDemoState();
    const diskUsed = demoState.downloadJobs.reduce((acc, j) => acc + j.bytes_downloaded, 0);
    const quotaMb = demoState.downloadSettings.disk_quota_mb;
    const statusRank: Record<DownloadJob["status"], number> = {
      downloading: 0,
      queued: 1,
      paused: 2,
      failed: 3,
      completed: 4,
      cancelled: 5,
    };
    const jobs = [...demoState.downloadJobs].sort((a, b) => {
      const rankDiff = statusRank[a.status] - statusRank[b.status];
      if (rankDiff !== 0) {
        return rankDiff;
      }
      if (a.status === "queued") {
        const aIdx = demoState.downloadJobs.indexOf(a);
        const bIdx = demoState.downloadJobs.indexOf(b);
        return aIdx - bIdx;
      }
      return b.created_at - a.created_at;
    });
    return {
      jobs,
      settings: { ...demoState.downloadSettings },
      disk_used_bytes: diskUsed,
      disk_quota_bytes: quotaMb > 0 ? quotaMb * 1024 * 1024 : null,
      tools: {
        ffmpeg_available: true,
        ffmpeg_path: "ffmpeg (demo)",
        yt_dlp_available: true,
        yt_dlp_path: "yt-dlp (demo)",
      },
    };
  },

  async enqueueDownload(req: EnqueueDownloadRequest): Promise<DownloadJob> {
    const batch = await demoApi.enqueueBatchDownloads([req]);
    return batch[0];
  },

  async enqueueBatchDownloads(reqs: EnqueueDownloadRequest[]): Promise<DownloadJob[]> {
    const demoState = getDemoState();
    if (reqs.length === 0) {
      throw new Error("at least one download item is required");
    }
    const used = demoState.downloadJobs.reduce((acc, j) => acc + j.bytes_downloaded, 0);
    const quotaMb = demoState.downloadSettings.disk_quota_mb;
    if (quotaMb > 0 && used >= quotaMb * 1024 * 1024) {
      throw new Error("disk quota exceeded");
    }
    const now = Math.floor(Date.now() / 1000);
    const created: DownloadJob[] = reqs.map((req, idx) => {
      const trimmedUrl = req.url.trim();
      const isMagnet = trimmedUrl.toLowerCase().startsWith("magnet:?");
      if (
        !isMagnet &&
        !trimmedUrl.startsWith("http://") &&
        !trimmedUrl.startsWith("https://")
      ) {
        throw new Error(`Unsupported URL protocol: ${trimmedUrl}`);
      }
      const isHls = !isMagnet && trimmedUrl.toLowerCase().includes(".m3u8");
      const safeName = req.title.replace(/[^a-zA-Z0-9._-]+/g, "_") || `download_${idx + 1}`;
      const ext = isMagnet ? "mkv" : isHls ? "ts" : "mp4";
      return {
        id: `demo-dl-${now}-${Math.random().toString(36).slice(2, 7)}`,
        title: req.title.trim(),
        url: trimmedUrl,
        referer: req.referer ?? null,
        kind: isMagnet ? "magnet" : isHls ? "hls" : "http",
        status: "queued",
        media_kind: req.media_kind ?? null,
        tmdb_id: req.tmdb_id ?? null,
        season: req.season ?? null,
        episode: req.episode ?? null,
        file_idx: req.file_idx ?? null,
        poster_path: req.poster_path ?? null,
        output_path: `${demoState.downloadSettings.download_dir}\\${safeName}.${ext}`,
        bytes_downloaded: 0,
        total_bytes: null,
        segments_done: 0,
        segments_total: isHls ? 10 : null,
        peers: isMagnet ? 12 : 0,
        speed_bps: isMagnet ? 4_500_000 : 0,
        retries: 0,
        error_message: null,
        created_at: now + idx,
        updated_at: now + idx,
      };
    });
    demoState.downloadJobs = [...created, ...demoState.downloadJobs];
    return created;
  },

  async pauseDownload(id: string): Promise<DownloadJob> {
    const found = getDemoState().downloadJobs.find((j) => j.id === id);
    if (!found) {
      throw new Error(`download job not found: ${id}`);
    }
    found.status = "paused";
    found.updated_at = Math.floor(Date.now() / 1000);
    return { ...found };
  },

  async resumeDownload(id: string): Promise<DownloadJob> {
    const found = getDemoState().downloadJobs.find((j) => j.id === id);
    if (!found) {
      throw new Error(`download job not found: ${id}`);
    }
    found.status = "queued";
    found.error_message = null;
    found.updated_at = Math.floor(Date.now() / 1000);
    return { ...found };
  },

  async retryDownload(id: string): Promise<DownloadJob> {
    const found = getDemoState().downloadJobs.find((j) => j.id === id);
    if (!found) {
      throw new Error(`download job not found: ${id}`);
    }
    found.retries += 1;
    found.status = "queued";
    found.error_message = null;
    found.updated_at = Math.floor(Date.now() / 1000);
    return { ...found };
  },

  async cancelDownload(id: string): Promise<DownloadJob> {
    const found = getDemoState().downloadJobs.find((j) => j.id === id);
    if (!found) {
      throw new Error(`download job not found: ${id}`);
    }
    found.status = "cancelled";
    found.updated_at = Math.floor(Date.now() / 1000);
    return { ...found };
  },

  async removeDownload(id: string): Promise<void> {
    const demoState = getDemoState();
    demoState.downloadJobs = demoState.downloadJobs.filter((j) => j.id !== id);
  },

  async clearCompletedDownloads(): Promise<number> {
    const demoState = getDemoState();
    const before = demoState.downloadJobs.length;
    demoState.downloadJobs = demoState.downloadJobs.filter(
      (j) => j.status !== "completed" && j.status !== "cancelled",
    );
    return before - demoState.downloadJobs.length;
  },

  async pauseAllDownloads(): Promise<number> {
    const now = Math.floor(Date.now() / 1000);
    let count = 0;
    for (const job of getDemoState().downloadJobs) {
      if (job.status === "queued" || job.status === "downloading") {
        job.status = "paused";
        job.speed_bps = 0;
        job.peers = 0;
        job.updated_at = now;
        count += 1;
      }
    }
    return count;
  },

  async resumeAllDownloads(): Promise<number> {
    const now = Math.floor(Date.now() / 1000);
    let count = 0;
    for (const job of getDemoState().downloadJobs) {
      if (job.status === "paused") {
        job.status = "queued";
        job.error_message = null;
        job.updated_at = now;
        count += 1;
      }
    }
    return count;
  },

  async retryAllFailedDownloads(): Promise<number> {
    const now = Math.floor(Date.now() / 1000);
    let count = 0;
    for (const job of getDemoState().downloadJobs) {
      if (job.status === "failed") {
        job.retries += 1;
        job.status = "queued";
        job.error_message = null;
        job.updated_at = now;
        count += 1;
      }
    }
    return count;
  },

  async moveDownloadToTop(id: string): Promise<DownloadJob> {
    const jobs = getDemoState().downloadJobs;
    const idx = jobs.findIndex((j) => j.id === id);
    if (idx < 0) {
      throw new Error(`download job not found: ${id}`);
    }
    const [job] = jobs.splice(idx, 1);
    if (job.status !== "queued") {
      jobs.splice(idx, 0, job);
      throw new Error(`cannot prioritize job in '${job.status}' state`);
    }
    job.updated_at = Math.floor(Date.now() / 1000);
    jobs.unshift(job);
    return { ...job };
  },

  async openDownloadFolder(id: string): Promise<void> {
    const found = getDemoState().downloadJobs.find((j) => j.id === id);
    if (!found) {
      throw new Error(`download job not found: ${id}`);
    }
    if (found.status !== "completed") {
      throw new Error(`cannot open folder for download in '${found.status}' state`);
    }
  },

  async updateDownloadSettings(settings: DownloadSettings): Promise<DownloadSettings> {
    const demoState = getDemoState();
    const normalized: DownloadSettings = {
      download_dir: settings.download_dir.trim() || demoState.downloadSettings.download_dir,
      max_concurrent: Math.max(1, Math.min(4, Math.round(settings.max_concurrent || 2))),
      disk_quota_mb: Math.max(0, Math.floor(settings.disk_quota_mb || 0)),
      speed_limit_kbps: Math.max(0, Math.floor(settings.speed_limit_kbps || 0)),
      auto_resume_on_startup: Boolean(settings.auto_resume_on_startup),
    };
    demoState.downloadSettings = normalized;
    return { ...normalized };
  },

  async confirmAppExit(pauseDownloads: boolean): Promise<void> {
    if (pauseDownloads) {
      await this.pauseAllDownloads();
    }
  },

  async listLibraryEntries(status: LibraryStatus | null = null): Promise<LibraryEntry[]> {
    const demoState = getDemoState();
    const list = status
      ? demoState.libraryEntries.filter((e) => e.status === status)
      : demoState.libraryEntries;
    return [...list].sort((a, b) => b.updated_at - a.updated_at);
  },

  async getLibraryEntry(id: string): Promise<LibraryEntry | null> {
    return getDemoState().libraryEntries.find((e) => e.id === id) ?? null;
  },

  async upsertLibraryEntry(req: UpsertLibraryEntryRequest): Promise<LibraryEntry> {
    const demoState = getDemoState();
    const id = await canonicalDemoLibraryId(req);
    const now = Math.floor(Date.now() / 1000);
    const existingIdx = demoState.libraryEntries.findIndex((e) => e.id === id);
    const existing = existingIdx >= 0 ? demoState.libraryEntries[existingIdx] : null;
    const saved: LibraryEntry = {
      id,
      media_kind: req.media_kind,
      tmdb_id: req.tmdb_id ?? existing?.tmdb_id ?? null,
      external_id: req.external_id ?? existing?.external_id ?? null,
      title: req.title.trim(),
      poster_path: req.poster_path ?? existing?.poster_path ?? null,
      backdrop_path: req.backdrop_path ?? existing?.backdrop_path ?? null,
      status: req.status,
      rating: req.rating !== undefined ? req.rating : existing?.rating ?? null,
      episodes_watched: req.episodes_watched ?? existing?.episodes_watched ?? 0,
      total_episodes: req.total_episodes ?? existing?.total_episodes ?? null,
      runtime_mins: req.runtime_mins ?? existing?.runtime_mins ?? null,
      genres: req.genres && req.genres.length > 0 ? req.genres : existing?.genres ?? [],
      next_air_date: req.next_air_date ?? existing?.next_air_date ?? null,
      notes: req.notes ?? existing?.notes ?? null,
      source: req.source ?? existing?.source ?? "manual",
      created_at: existing?.created_at ?? now,
      updated_at: now,
    };
    if (existingIdx >= 0) {
      demoState.libraryEntries[existingIdx] = saved;
    } else {
      demoState.libraryEntries.unshift(saved);
    }
    return saved;
  },

  async deleteLibraryEntry(id: string): Promise<void> {
    const demoState = getDemoState();
    demoState.libraryEntries = demoState.libraryEntries.filter((e) => e.id !== id);
    demoState.collections = demoState.collections.map((c) => ({
      ...c,
      entry_ids: c.entry_ids.filter((eid) => eid !== id),
    }));
  },

  async listCustomCollections(): Promise<CustomCollection[]> {
    return [...getDemoState().collections];
  },

  async createCustomCollection(
    name: string,
    description: string | null = null,
  ): Promise<CustomCollection> {
    const now = Math.floor(Date.now() / 1000);
    const col: CustomCollection = {
      id: `demo-col-${now}-${Math.random().toString(36).slice(2, 7)}`,
      name: name.trim(),
      description,
      entry_ids: [],
      created_at: now,
      updated_at: now,
    };
    getDemoState().collections.unshift(col);
    return col;
  },

  async deleteCustomCollection(collectionId: string): Promise<void> {
    const demoState = getDemoState();
    demoState.collections = demoState.collections.filter((c) => c.id !== collectionId);
  },

  async addEntryToCollection(collectionId: string, entryId: string): Promise<void> {
    const col = getDemoState().collections.find((c) => c.id === collectionId);
    if (col && !col.entry_ids.includes(entryId)) {
      col.entry_ids = [...col.entry_ids, entryId];
    }
  },

  async removeEntryFromCollection(collectionId: string, entryId: string): Promise<void> {
    const col = getDemoState().collections.find((c) => c.id === collectionId);
    if (col) {
      col.entry_ids = col.entry_ids.filter((id) => id !== entryId);
    }
  },

  async getLibraryStats(): Promise<LibraryStats> {
    const entries = getDemoState().libraryEntries;
    const statusCounts = {
      watching: 0,
      plan_to_watch: 0,
      completed: 0,
      on_hold: 0,
      dropped: 0,
    };
    let moviesCount = 0;
    let tvCount = 0;
    let totalEpisodes = 0;
    let totalMins = 0;
    let ratingSum = 0;
    let ratingCount = 0;
    const genreMap = new Map<string, number>();

    for (const e of entries) {
      statusCounts[e.status] += 1;
      totalEpisodes += e.episodes_watched;
      if (e.media_kind === "Movie") {
        moviesCount += 1;
        if (e.status === "completed" || e.episodes_watched > 0) {
          totalMins += e.runtime_mins ?? 110;
        }
      } else {
        tvCount += 1;
        totalMins += e.episodes_watched * (e.runtime_mins ?? 24);
      }
      if (e.rating) {
        ratingSum += e.rating;
        ratingCount += 1;
      }
      for (const g of e.genres) {
        genreMap.set(g, (genreMap.get(g) ?? 0) + 1);
      }
    }

    const topGenres = Array.from(genreMap.entries())
      .map(([genre, count]) => ({ genre, count }))
      .sort((a, b) => b.count - a.count || a.genre.localeCompare(b.genre))
      .slice(0, 12);

    return {
      total_entries: entries.length,
      movies_count: moviesCount,
      tv_count: tvCount,
      status_counts: statusCounts,
      total_episodes_watched: totalEpisodes,
      estimated_watch_hours: Math.round((totalMins / 60) * 10) / 10,
      average_rating: ratingCount > 0 ? Math.round((ratingSum / ratingCount) * 10) / 10 : null,
      top_genres: topGenres,
    };
  },

  async getAiringCalendar(
    fromYmd: string | null = null,
    toYmd: string | null = null,
  ): Promise<AiringCalendarItem[]> {
    return getDemoState().libraryEntries
      .filter((e) => {
        if (!e.next_air_date) {
          return false;
        }
        if (fromYmd && e.next_air_date < fromYmd) {
          return false;
        }
        if (toYmd && e.next_air_date > toYmd) {
          return false;
        }
        return true;
      })
      .map((e) => ({
        entry_id: e.id,
        title: e.title,
        media_kind: e.media_kind,
        status: e.status,
        air_date: e.next_air_date!,
        poster_path: e.poster_path,
        episodes_watched: e.episodes_watched,
        total_episodes: e.total_episodes,
      }))
      .sort((a, b) => a.air_date.localeCompare(b.air_date));
  },

  async importLibraryFile(format: ImportFormat, content: string): Promise<ImportSummary> {
    const demoState = getDemoState();
    let imported = 0;
    let updated = 0;
    const lines = content
      .replace(/^\uFEFF/, "")
      .split(/\r?\n/)
      .filter((l) => l.trim().length > 0);
    if (format === "mal_xml") {
      const blocks = content.match(/<anime>[\s\S]*?<\/anime>/g) ?? [];
      for (const blk of blocks) {
        const title = (blk.match(/<series_title>(?:<!\[CDATA\[)?([\s\S]*?)(?:\]\]>)?<\/series_title>/)?.[1] ?? "").trim();
        if (!title) {
          continue;
        }
        const malId = (blk.match(/<series_animedb_id>(.*?)<\/series_animedb_id>/)?.[1] ?? "").trim();
        const ext = malId ? `mal:${malId}` : undefined;
        const existed = ext && demoState.libraryEntries.some((e) => e.external_id === ext);
        await demoApi.upsertLibraryEntry({
          media_kind: "Tv",
          external_id: ext,
          title,
          status: "watching",
          source: "mal",
        });
        if (existed) updated += 1;
        else imported += 1;
      }
    } else if (lines.length > 1) {
      for (const row of lines.slice(1)) {
        const cols = row.split(",");
        const title = (format === "imdb_csv" ? cols[2] ?? cols[3] : cols[1] ?? cols[0] ?? "")
          .replace(/^"|"$/g, "")
          .trim();
        if (!title) {
          continue;
        }
        const ext = (cols[0] ?? "").trim() || undefined;
        const existed = demoState.libraryEntries.some((e) => e.title === title);
        await demoApi.upsertLibraryEntry({
          media_kind: "Movie",
          external_id: ext,
          title,
          status: "completed",
          source: format === "imdb_csv" ? "imdb" : "letterboxd",
        });
        if (existed) updated += 1;
        else imported += 1;
      }
    }
    return { format, imported, updated, skipped: 0, errors: [] };
  },

  async getSyncStatuses(): Promise<SyncProviderStatus[]> {
    const state = getDemoState();
    return state.syncStatuses.map((s) => ({
      ...s,
      auto_scrobble:
        s.provider === "anilist"
          ? state.scrobbleSettings.auto_scrobble_anilist
          : state.scrobbleSettings.auto_scrobble_trakt,
      pending_scrobbles: state.pendingScrobbles[s.provider] ?? 0,
    }));
  },

  async startOAuthPkce(
    provider: SyncProvider,
    clientId: string,
    _clientSecret: string | null = null,
  ): Promise<OAuthStartResult> {
    const found = getDemoState().syncStatuses.find((s) => s.provider === provider);
    if (found) {
      found.connected = true;
      found.client_id = clientId.trim() || null;
      found.account_name = provider === "anilist" ? "demo_anilist_user" : "demo_trakt_user";
      found.expires_at = Math.floor(Date.now() / 1000) + 90 * 24 * 60 * 60;
      found.has_refresh_token = true;
      found.needs_reauth = false;
    }
    return {
      provider,
      authorize_url: `https://oauth.example.invalid/${provider}?client_id=${encodeURIComponent(clientId)}&code_challenge_method=S256`,
      redirect_uri: "http://127.0.0.1:45678/callback",
      state: "demo-pkce-state",
    };
  },

  async completeOAuthCode(provider: SyncProvider): Promise<void> {
    const found = getDemoState().syncStatuses.find((s) => s.provider === provider);
    if (found) {
      found.connected = true;
      found.account_name = provider === "anilist" ? "demo_anilist_user" : "demo_trakt_user";
      found.expires_at = Math.floor(Date.now() / 1000) + 90 * 24 * 60 * 60;
      found.has_refresh_token = true;
      found.needs_reauth = false;
    }
  },

  async syncCloudProvider(provider: SyncProvider, clientId: string): Promise<SyncRunResult> {
    const state = getDemoState();
    const found = state.syncStatuses.find((s) => s.provider === provider);
    const effectiveClientId = clientId.trim() || found?.client_id?.trim() || "";
    if (!effectiveClientId) {
      throw new Error("OAuth client ID is required; reconnect or provide a client ID");
    }
    const now = Math.floor(Date.now() / 1000);
    const pushed = state.pendingScrobbles[provider] ?? 0;
    state.pendingScrobbles[provider] = 0;
    if (found) {
      found.connected = true;
      found.client_id = effectiveClientId;
      found.last_synced_at = now;
      found.last_summary =
        pushed > 0 ? `1 imported, 0 updated, ${pushed} pushed` : "1 imported, 0 updated";
      found.account_name =
        found.account_name ??
        (provider === "anilist" ? "demo_anilist_user" : "demo_trakt_user");
      found.expires_at = Math.floor(Date.now() / 1000) + 90 * 24 * 60 * 60;
      found.has_refresh_token = true;
      found.needs_reauth = false;
      if (pushed > 0) {
        found.last_scrobble_at = now;
      }
    }
    return { provider, imported: 1, updated: 0, synced_at: now, pushed, push_failed: 0 };
  },

  async disconnectCloudProvider(provider: SyncProvider): Promise<void> {
    const state = getDemoState();
    const found = state.syncStatuses.find((s) => s.provider === provider);
    if (found) {
      found.connected = false;
      found.last_synced_at = null;
      found.last_summary = null;
      found.client_id = null;
      found.auto_scrobble = false;
      found.pending_scrobbles = 0;
      found.last_scrobble_at = null;
      found.last_scrobble_error = null;
      found.account_name = null;
      found.expires_at = null;
      found.has_refresh_token = false;
      found.needs_reauth = false;
    }
    state.pendingScrobbles[provider] = 0;
    if (provider === "anilist") {
      state.scrobbleSettings.auto_scrobble_anilist = false;
    } else {
      state.scrobbleSettings.auto_scrobble_trakt = false;
    }
  },

  async getScrobbleSettings(): Promise<ScrobbleSettings> {
    return { ...getDemoState().scrobbleSettings };
  },

  async updateScrobbleSettings(settings: ScrobbleSettings): Promise<ScrobbleSettings> {
    const threshold = Math.min(99, Math.max(50, Math.round(settings.completion_threshold_pct)));
    const next: ScrobbleSettings = {
      completion_threshold_pct: Number.isFinite(threshold) ? threshold : 85,
      auto_update_library: Boolean(settings.auto_update_library),
      auto_scrobble_anilist: Boolean(settings.auto_scrobble_anilist),
      auto_scrobble_trakt: Boolean(settings.auto_scrobble_trakt),
    };
    const state = getDemoState();
    state.scrobbleSettings = next;
    for (const st of state.syncStatuses) {
      st.auto_scrobble =
        st.provider === "anilist" ? next.auto_scrobble_anilist : next.auto_scrobble_trakt;
    }
    return { ...next };
  },

  async flushScrobbleQueue(provider: SyncProvider | null = null): Promise<ScrobbleFlushResult> {
    const state = getDemoState();
    const targets: SyncProvider[] = provider ? [provider] : ["anilist", "trakt"];
    const now = Math.floor(Date.now() / 1000);
    let pushed = 0;
    for (const p of targets) {
      const st = state.syncStatuses.find((s) => s.provider === p);
      if (st?.connected && state.pendingScrobbles[p] > 0) {
        pushed += state.pendingScrobbles[p];
        state.pendingScrobbles[p] = 0;
        st.last_scrobble_at = now;
        st.last_scrobble_error = null;
      }
    }
    const remaining = targets.reduce((acc, p) => acc + (state.pendingScrobbles[p] ?? 0), 0);
    return { pushed, failed: 0, remaining };
  },

  async getPrivacyStats(): Promise<PrivacyBlockStats> {
    const demoState = getDemoState();
    return {
      ...demoState.privacyStats,
      custom_domains: [...demoState.privacyStats.custom_domains],
      recent_blocked: demoState.privacyStats.recent_blocked.map((e) => ({ ...e })),
    };
  },

  async setPrivacySettings(settings: PrivacyFilterSettings): Promise<PrivacyBlockStats> {
    const demoState = getDemoState();
    const cleaned = Array.from(
      new Set(
        settings.custom_blocked_domains
          .map((d) =>
            d
              .trim()
              .toLowerCase()
              .replace(/^https?:\/\//, "")
              .split("/")[0]
              .split(":")[0]
              .replace(/^\*\./, "")
              .replace(/^\.+|\.+$/g, ""),
          )
          .filter((d) => d.includes(".") && !/\s/.test(d)),
      ),
    );
    demoState.privacyStats = {
      ...demoState.privacyStats,
      enabled: settings.enabled,
      custom_domains: cleaned,
    };
    return demoApi.getPrivacyStats();
  },

  async resetPrivacyStats(): Promise<PrivacyBlockStats> {
    const demoState = getDemoState();
    demoState.privacyStats = {
      ...demoState.privacyStats,
      blocked_total: 0,
      recent_blocked: [],
    };
    return demoApi.getPrivacyStats();
  },

  async checkPrivacyUrl(url: string): Promise<boolean> {
    const demoState = getDemoState();
    if (!demoState.privacyStats.enabled) {
      return false;
    }
    try {
      const host = new URL(url).hostname.toLowerCase();
      const matched = demoState.privacyStats.custom_domains.some(
        (d) => host === d || host.endsWith(`.${d}`),
      );
      if (matched || host.includes("doubleclick") || host.includes("googlesyndication")) {
        demoState.privacyStats.blocked_total += 1;
        demoState.privacyStats.recent_blocked.unshift({
          domain: host,
          reason: matched ? "Custom blocklist" : "Built-in ad/tracker filter",
          blocked_at: Math.floor(Date.now() / 1000),
        });
        demoState.privacyStats.recent_blocked = demoState.privacyStats.recent_blocked.slice(0, 25);
        return true;
      }
      return false;
    } catch {
      return false;
    }
  },

  async getDiscordRpcStatus(): Promise<DiscordRpcStatus> {
    return { ...getDemoState().discordStatus };
  },

  async setDiscordRpcSettings(settings: DiscordRpcSettings): Promise<DiscordRpcStatus> {
    const demoState = getDemoState();
    demoState.discordStatus = {
      ...demoState.discordStatus,
      enabled: settings.enabled,
      client_id: settings.client_id.trim() || "1522558650076627076",
      show_timestamps: settings.show_timestamps,
      current_activity: settings.enabled ? demoState.discordStatus.current_activity : null,
      last_error: null,
    };
    return demoApi.getDiscordRpcStatus();
  },

  async updateDiscordActivity(activity: DiscordActivity): Promise<DiscordRpcStatus> {
    const demoState = getDemoState();
    if (demoState.discordStatus.enabled) {
      demoState.discordStatus.current_activity = { ...activity };
    }
    return demoApi.getDiscordRpcStatus();
  },

  async clearDiscordActivity(): Promise<DiscordRpcStatus> {
    getDemoState().discordStatus.current_activity = null;
    return demoApi.getDiscordRpcStatus();
  },

  async exportAppBackup(): Promise<AppBackupExport> {
    const demoState = getDemoState();
    const { record, exportResult } = await buildDemoBackupRecord(demoState);
    demoState.localBackups = [record, ...demoState.localBackups].slice(0, 20);
    return exportResult;
  },

  async previewAppBackup(backupJson: string): Promise<AppBackupPreview> {
    const parsed = parseDemoBackup(backupJson);
    const settings = parsed.data.settings ?? {};
    const library = parsed.data.library ?? {};
    const entries = Array.isArray(library.entries) ? library.entries : [];
    const collections = Array.isArray(library.collections) ? library.collections : [];
    const watchProgress = Array.isArray(settings.watch_progress_v1)
      ? settings.watch_progress_v1
      : [];
    const downloadSettings = parsed.data.download_settings;
    return {
      version: parsed.version,
      exported_at: parsed.exportedAt,
      sha256_verified:
        typeof parsed.sha256 === "string" &&
        parsed.sha256.length > 0 &&
        (await verifyDemoBackupChecksum(parsed)),
      settings_count: Object.keys(settings).length,
      library_entries_count: entries.length,
      collections_count: collections.length,
      watch_progress_count: watchProgress.length,
      has_download_settings: Boolean(downloadSettings),
      download_dir_available: isDemoDownloadDirAvailable(downloadSettings?.download_dir),
    };
  },

  async restoreAppBackup(
    backupJson: string,
    replaceExisting: boolean,
  ): Promise<AppBackupRestoreResult> {
    const demoState = getDemoState();
    const parsed = parseDemoBackup(backupJson);
    if (
      parsed.sha256 !== undefined &&
      !(await verifyDemoBackupChecksum(parsed))
    ) {
      throw new Error("backup SHA-256 checksum mismatch");
    }
    const downloadSettings = parsed.data.download_settings;
    if (
      downloadSettings &&
      !isDemoDownloadDirAvailable(downloadSettings.download_dir)
    ) {
      throw new Error(
        `download settings restore failed (state rolled back): download directory '${downloadSettings.download_dir}' is unavailable`,
      );
    }
    const settings = parsed.data.settings ?? {};
    const library = parsed.data.library ?? {};
    const parsedEntries = Array.isArray(library.entries) ? library.entries : [];
    const parsedCollections = Array.isArray(library.collections)
      ? library.collections
      : [];
    const safety = await buildDemoBackupRecord(demoState, "safety-backup");
    demoState.localBackups = [safety.record, ...demoState.localBackups].slice(0, 20);

    let settingsRestored = 0;
    if (typeof settings.tmdb_language === "string" && settings.tmdb_language.trim()) {
      demoState.tmdbLanguage = settings.tmdb_language;
      settingsRestored += 1;
    }
    if (settings.doh_settings && typeof settings.doh_settings === "object") {
      const doh = settings.doh_settings;
      const allowedProviders = ["cloudflare", "google", "quad9", "adguard", "custom"];
      if (allowedProviders.includes(doh.provider)) {
        demoState.doh = {
          enabled: Boolean(doh.enabled),
          provider: doh.provider,
          custom_url: typeof doh.custom_url === "string" ? doh.custom_url : "",
        };
        settingsRestored += 1;
      }
    }
    if (
      settings.privacy_filter_settings &&
      typeof settings.privacy_filter_settings === "object"
    ) {
      const privacy = settings.privacy_filter_settings;
      demoState.privacyStats = {
        ...demoState.privacyStats,
        enabled: Boolean(privacy.enabled),
        custom_domains: Array.isArray(privacy.custom_blocked_domains)
          ? privacy.custom_blocked_domains.filter((d): d is string => typeof d === "string")
          : [],
      };
      settingsRestored += 1;
    }
    if (settings.privacy_block_stats && typeof settings.privacy_block_stats === "object") {
      const stats = settings.privacy_block_stats;
      demoState.privacyStats = {
        ...demoState.privacyStats,
        blocked_total:
          typeof stats.blocked_total === "number" && Number.isFinite(stats.blocked_total)
            ? Math.max(0, Math.floor(stats.blocked_total))
            : demoState.privacyStats.blocked_total,
        recent_blocked: Array.isArray(stats.recent_blocked)
          ? stats.recent_blocked
              .filter(
                (entry): entry is { domain: string; reason: string; blocked_at: number } =>
                  Boolean(entry) &&
                  typeof entry === "object" &&
                  typeof entry.domain === "string" &&
                  typeof entry.reason === "string" &&
                  typeof entry.blocked_at === "number",
              )
              .map((entry) => ({ ...entry }))
          : [],
      };
      settingsRestored += 1;
    }
    if (
      settings.discord_rpc_settings &&
      typeof settings.discord_rpc_settings === "object"
    ) {
      const discord = settings.discord_rpc_settings;
      demoState.discordStatus = {
        ...demoState.discordStatus,
        enabled: Boolean(discord.enabled),
        client_id: discord.client_id || "1522558650076627076",
        show_timestamps: Boolean(discord.show_timestamps),
      };
      settingsRestored += 1;
    }
    if (Array.isArray(settings.stremio_addons)) {
      const restoredAddons = settings.stremio_addons.map((addon) => ({
        ...addon,
        types: Array.isArray(addon.types) ? [...addon.types] : [],
      }));
      if (replaceExisting) {
        demoState.addons = restoredAddons;
      } else {
        const addonMap = new Map(demoState.addons.map((addon) => [addon.id, addon]));
        for (const addon of restoredAddons) {
          addonMap.set(addon.id, addon);
        }
        demoState.addons = Array.from(addonMap.values());
      }
      settingsRestored += 1;
    } else if (replaceExisting) {
      demoState.addons = [];
    }
    if (Array.isArray(settings.watch_progress_v1)) {
      const restoredProgress = settings.watch_progress_v1.map((entry) => ({
        ...entry,
        poster_path: entry.poster_path ?? null,
        backdrop_path: entry.backdrop_path ?? null,
        episode_name: entry.episode_name ?? null,
      }));
      if (replaceExisting) {
        demoState.watchProgress = Object.fromEntries(
          restoredProgress.map((entry) => [entry.key, entry]),
        );
      } else {
        const nextProgress = { ...demoState.watchProgress };
        for (const entry of restoredProgress) {
          const existing = nextProgress[entry.key];
          if (!existing || entry.updated_at >= existing.updated_at) {
            nextProgress[entry.key] = entry;
          }
        }
        demoState.watchProgress = nextProgress;
      }
      settingsRestored += 1;
    } else if (replaceExisting) {
      demoState.watchProgress = {};
    }
    if (downloadSettings) {
      demoState.downloadSettings = { ...downloadSettings };
    }

    if (replaceExisting) {
      demoState.libraryEntries = parsedEntries.map((e) => ({
        ...e,
        genres: [...(e.genres ?? [])],
      }));
      demoState.collections = parsedCollections.map((c) => ({
        ...c,
        entry_ids: [...(c.entry_ids ?? [])],
      }));
    } else {
      const entryMap = new Map(demoState.libraryEntries.map((e) => [e.id, e]));
      for (const e of parsedEntries) {
        entryMap.set(e.id, { ...e, genres: [...(e.genres ?? [])] });
      }
      demoState.libraryEntries = Array.from(entryMap.values());

      const colMap = new Map(demoState.collections.map((c) => [c.id, c]));
      for (const c of parsedCollections) {
        const existing = colMap.get(c.id);
        if (existing) {
          const mergedIds = Array.from(new Set([...existing.entry_ids, ...(c.entry_ids ?? [])]));
          colMap.set(c.id, { ...c, entry_ids: mergedIds });
        } else {
          colMap.set(c.id, { ...c, entry_ids: [...(c.entry_ids ?? [])] });
        }
      }
      demoState.collections = Array.from(colMap.values());
    }
    if (library.scrobble_settings && typeof library.scrobble_settings === "object") {
      const scrobble = library.scrobble_settings;
      demoState.scrobbleSettings = {
        completion_threshold_pct:
          typeof scrobble.completion_threshold_pct === "number"
            ? Math.min(99, Math.max(50, Math.round(scrobble.completion_threshold_pct)))
            : demoState.scrobbleSettings.completion_threshold_pct,
        auto_update_library: Boolean(scrobble.auto_update_library),
        auto_scrobble_anilist: Boolean(scrobble.auto_scrobble_anilist),
        auto_scrobble_trakt: Boolean(scrobble.auto_scrobble_trakt),
      };
      for (const status of demoState.syncStatuses) {
        status.auto_scrobble =
          status.provider === "anilist"
            ? demoState.scrobbleSettings.auto_scrobble_anilist
            : demoState.scrobbleSettings.auto_scrobble_trakt;
      }
    }
    if (Array.isArray(library.sync_states)) {
      for (const sync of library.sync_states) {
        const status = demoState.syncStatuses.find((s) => s.provider === sync.provider);
        if (status) {
          status.last_synced_at = sync.last_synced_at;
          status.last_summary = sync.last_summary;
        }
      }
    }

    return {
      settings_restored: settingsRestored,
      library_entries_restored: parsedEntries.length,
      collections_restored: parsedCollections.length,
      safety_backup_path: safety.exportResult.saved_path,
    };
  },

  async listLocalBackups(): Promise<LocalBackupEntry[]> {
    return getDemoState().localBackups.map(({ file_name, size_bytes, modified_at }) => ({
      file_name,
      size_bytes,
      modified_at,
    }));
  },

  async restoreLocalBackup(
    fileName: string,
    replaceExisting: boolean,
  ): Promise<AppBackupRestoreResult> {
    const found = getDemoState().localBackups.find((b) => b.file_name === fileName);
    if (!found) {
      throw new Error(`Backup file not found: ${fileName}`);
    }
    return demoApi.restoreAppBackup(found.backup_json, replaceExisting);
  },

  async previewLocalBackup(fileName: string): Promise<AppBackupPreview> {
    const found = getDemoState().localBackups.find((b) => b.file_name === fileName);
    if (!found) {
      throw new Error(`Backup file not found: ${fileName}`);
    }
    return demoApi.previewAppBackup(found.backup_json);
  },

  async deleteLocalBackup(fileName: string): Promise<void> {
    const demoState = getDemoState();
    const next = demoState.localBackups.filter((b) => b.file_name !== fileName);
    if (next.length === demoState.localBackups.length) {
      throw new Error(`Backup file not found: ${fileName}`);
    }
    demoState.localBackups = next;
  },

  async getAutoBackupSettings(): Promise<AutoBackupSettings> {
    return { ...getDemoState().autoBackupSettings };
  },

  async setAutoBackupSettings(settings: AutoBackupSettings): Promise<AutoBackupSettings> {
    const demoState = getDemoState();
    demoState.autoBackupSettings = {
      enabled: Boolean(settings.enabled),
      interval_hours: Math.min(720, Math.max(1, Math.round(settings.interval_hours))),
      max_retained: Math.min(50, Math.max(1, Math.round(settings.max_retained))),
    };
    return demoApi.getAutoBackupSettings();
  },

  async exportDiagnosticLogs(): Promise<DiagnosticLogExport> {
    const stamp = new Date().toISOString().replace(/[:.]/g, "-");
    const fileName = `streambert-diagnostics-${stamp}.log`;
    const logsDir = "C:\\Users\\Demo\\AppData\\Roaming\\Streambert\\logs";
    const logsText = [
      "# Streambert-RS Diagnostic Logs (demo mode)",
      "2026-12-09T12:00:00Z INFO streambert_desktop_lib: initialized app state",
      "2026-12-09T12:00:01Z WARN streambert_desktop_lib::state: demo mode active, local log files simulated",
    ].join("\n");
    return {
      logs_text: logsText,
      saved_path: `${logsDir}\\${fileName}`,
      file_name: fileName,
      logs_dir: logsDir,
      file_count: 1,
      line_count: 2,
    };
  },
};
