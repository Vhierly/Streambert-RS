import { invoke } from "@tauri-apps/api/core";
import type {
  AniListSeason,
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
  LocalBackupEntry,
} from "../types/backup";
import { srtToVttClient } from "./subtitles";
import {
  DEMO_ALL_MEDIA,
  DEMO_ANIME,
  DEMO_MOVIES,
  DEMO_PEOPLE,
  DEMO_TV_SEASONS,
  DEMO_TV_SERIES,
  type DemoCatalogItem,
} from "./demoData";

const ANIMATION_GENRE_ID = 16;
const MAX_CUSTOM_URL_LEN = 512;

let discordRpcQueue: Promise<unknown> = Promise.resolve();

function enqueueDiscordRpc<T>(op: () => Promise<T>): Promise<T> {
  const next = discordRpcQueue.then(op, op);
  discordRpcQueue = next.then(
    () => undefined,
    () => undefined,
  );
  return next;
}

const DOH_PRESET_URLS: Record<Exclude<DohProvider, "custom">, string> = {
  cloudflare: "https://1.1.1.1/dns-query",
  google: "https://8.8.8.8/dns-query",
  quad9: "https://9.9.9.9:5053/dns-query",
  adguard: "https://94.140.14.14/dns-query",
};

interface DemoBackupRecord {
  file_name: string;
  size_bytes: number;
  modified_at: string;
  backup_json: string;
}

interface DemoRuntimeState {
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
  privacyStats: PrivacyBlockStats;
  discordStatus: DiscordRpcStatus;
  localBackups: DemoBackupRecord[];
}

function hasDemoQueryFlag(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const params = new URLSearchParams(window.location.search);
  return params.get("demo") === "1";
}

function hasLiveProxyQueryFlag(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const params = new URLSearchParams(window.location.search);
  return params.get("liveProxy") === "1";
}

function createInitialDemoState(): DemoRuntimeState {
  return {
    hasTmdbToken: hasDemoQueryFlag() || hasLiveProxyQueryFlag(),
    tmdbLanguage: "en-US",
    doh: {
      enabled: false,
      provider: "cloudflare",
      custom_url: "",
    },
    addons: [],
    watchProgress: hasDemoQueryFlag()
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
    downloadJobs: hasDemoQueryFlag()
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
            bytes_downloaded: 1_840_000_000,
            total_bytes: 1_840_000_000,
            segments_done: 0,
            segments_total: null,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: null,
            created_at: 1_700_000_000,
            updated_at: 1_700_000_500,
          },
        ]
      : [],
    downloadSettings: {
      download_dir: "C:\\Users\\Demo\\Downloads\\Streambert",
      max_concurrent: 2,
      disk_quota_mb: 0,
    },
    libraryEntries: hasDemoQueryFlag()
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
    collections: [],
    syncStatuses: [
      { provider: "anilist", connected: false, last_synced_at: null, last_summary: null, client_id: null },
      { provider: "trakt", connected: false, last_synced_at: null, last_summary: null, client_id: null },
    ],
    privacyStats: {
      enabled: true,
      blocked_total: hasDemoQueryFlag() ? 12 : 0,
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
  };
}

let demoState: DemoRuntimeState = createInitialDemoState();
let demoPreviewEnabled = false;

export interface DiagnosticLogExport {
  logs_text: string;
  saved_path: string;
  file_name: string;
  logs_dir: string;
  file_count: number;
  line_count: number;
}

export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const win = window as unknown as Record<string, unknown>;
  return "__TAURI_INTERNALS__" in win || "__TAURI__" in win;
}

export function isLiveProxyMode(): boolean {
  return !isTauriRuntime() && hasLiveProxyQueryFlag();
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
  demoState = createInitialDemoState();
}

function cloneBootstrapStatus(): BootstrapStatus {
  return {
    has_tmdb_token: demoState.hasTmdbToken,
    tmdb_language: demoState.tmdbLanguage,
    doh: { ...demoState.doh },
    app_version: "0.5.4-demo",
    secret_storage_backend: "os_keyring",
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

function annotateMediaItem(item: MediaItem, fallbackMediaType?: string): MediaItem {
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

function buildLiveDiscoverPath(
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

async function proxyTmdbGet<T>(pathWithQuery: string): Promise<T> {
  const sep = pathWithQuery.includes("?") ? "&" : "?";
  const url = `/__tmdb_proxy${pathWithQuery}${sep}language=${encodeURIComponent(demoState.tmdbLanguage)}`;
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

async function fetchProxyAnilistSeasons(title: string): Promise<AniListSeason[]> {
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

async function computeSha256Hex(text: string): Promise<string> {
  const subtle = typeof globalThis !== "undefined" ? globalThis.crypto?.subtle : undefined;
  if (subtle && typeof TextEncoder !== "undefined") {
    const data = new TextEncoder().encode(text);
    const digest = await subtle.digest("SHA-256", data);
    return Array.from(new Uint8Array(digest))
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("");
  }
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (ch + i), 0x85ebca6b) >>> 0;
  }
  return `${h1.toString(16).padStart(8, "0")}${h2.toString(16).padStart(8, "0")}`.repeat(4);
}

interface DemoBackupPayload {
  version: number;
  exported_at: string;
  sha256: string;
  settings: {
    tmdb_language: string;
    doh: DohSettings;
    privacy: {
      enabled: boolean;
      custom_domains: string[];
    };
    discord: {
      enabled: boolean;
      client_id: string;
      show_timestamps: boolean;
    };
  };
  download_settings?: DownloadSettings;
  library_entries: LibraryEntry[];
  collections: CustomCollection[];
}

function parseDemoBackup(backupJson: string): Omit<DemoBackupPayload, "sha256"> & { sha256?: string } {
  let parsed: unknown;
  try {
    parsed = JSON.parse(backupJson);
  } catch {
    throw new Error("Invalid backup JSON syntax.");
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("Backup JSON must be an object.");
  }
  const obj = parsed as Record<string, unknown>;
  if (typeof obj.version !== "number" || obj.version < 1) {
    throw new Error("Backup version is missing or unsupported.");
  }
  if (typeof obj.exported_at !== "string" || !obj.exported_at.trim()) {
    throw new Error("Backup exported_at timestamp is missing.");
  }
  if (!obj.settings || typeof obj.settings !== "object") {
    throw new Error("Backup settings object is missing.");
  }
  if (!Array.isArray(obj.library_entries) || !Array.isArray(obj.collections)) {
    throw new Error("Backup library_entries or collections array is invalid.");
  }
  return obj as unknown as Omit<DemoBackupPayload, "sha256"> & { sha256?: string };
}

async function buildDemoBackupRecord(prefix = "streambert-backup"): Promise<{
  exportResult: AppBackupExport;
  record: DemoBackupRecord;
}> {
  const exportedAt = new Date().toISOString();
  const body = {
    version: 1,
    exported_at: exportedAt,
    settings: {
      tmdb_language: demoState.tmdbLanguage,
      doh: { ...demoState.doh },
      privacy: {
        enabled: demoState.privacyStats.enabled,
        custom_domains: [...demoState.privacyStats.custom_domains],
      },
      discord: {
        enabled: demoState.discordStatus.enabled,
        client_id: demoState.discordStatus.client_id,
        show_timestamps: demoState.discordStatus.show_timestamps,
      },
    },
    download_settings: { ...demoState.downloadSettings },
    library_entries: demoState.libraryEntries.map((e) => ({ ...e, genres: [...e.genres] })),
    collections: demoState.collections.map((c) => ({ ...c, entry_ids: [...c.entry_ids] })),
  };
  const sha256 = await computeSha256Hex(JSON.stringify(body));
  const payload: DemoBackupPayload = { ...body, sha256 };
  const backupJson = JSON.stringify(payload, null, 2);
  const stamp = exportedAt.replace(/[:.]/g, "-");
  const fileName = `${prefix}-${stamp}.json`;
  const savedPath = `demo://backups/${fileName}`;
  const record: DemoBackupRecord = {
    file_name: fileName,
    size_bytes: backupJson.length,
    modified_at: exportedAt,
    backup_json: backupJson,
  };
  return {
    record,
    exportResult: {
      backup_json: backupJson,
      saved_path: savedPath,
      file_name: fileName,
      settings_count: 4,
      library_entries_count: body.library_entries.length,
      collections_count: body.collections.length,
      sha256,
    },
  };
}

export const api = {
  async bootstrap(): Promise<BootstrapStatus> {
    if (!isDemoMode()) {
      return invoke<BootstrapStatus>("bootstrap", {});
    }
    return cloneBootstrapStatus();
  },

  async setTmdbToken(token: string): Promise<BootstrapStatus> {
    if (isTauriRuntime()) {
      demoPreviewEnabled = false;
    }
    if (!isDemoMode()) {
      return invoke<BootstrapStatus>("set_tmdb_token", { token });
    }
    if (!token.trim()) {
      throw new Error("TMDB token cannot be empty");
    }
    demoState.hasTmdbToken = true;
    return cloneBootstrapStatus();
  },

  async clearTmdbToken(): Promise<BootstrapStatus> {
    if (!isDemoMode()) {
      return invoke<BootstrapStatus>("clear_tmdb_token", {});
    }
    demoState.hasTmdbToken = false;
    return cloneBootstrapStatus();
  },

  async setTmdbLanguage(language: string): Promise<string> {
    if (!isDemoMode()) {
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
    if (!isDemoMode()) {
      return invoke<DohSettings>("get_doh_settings", {});
    }
    return { ...demoState.doh };
  },

  async setDohSettings(settings: DohSettings): Promise<DohApplyResult> {
    if (!isDemoMode()) {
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
    if (!isDemoMode()) {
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
    if (!isDemoMode()) {
      return invoke<HomeTrendingResponse>("fetch_home_trending", {});
    }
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
    if (!isDemoMode()) {
      return invoke<DiscoverResponse>("discover_catalog", {
        filters,
        page,
        watchRegion,
        todayYmd,
      });
    }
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
    if (!isDemoMode()) {
      return invoke<SmartSearchResponse>("smart_search", {
        query,
        page,
        tab,
      });
    }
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
    if (!isDemoMode()) {
      return invoke<MediaItem>("fetch_media_detail", {
        mediaKind,
        id,
      });
    }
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
    if (!isDemoMode()) {
      return invoke<TvSeasonDetail>("fetch_tv_season", {
        tvId,
        seasonNumber,
      });
    }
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
    if (!isDemoMode()) {
      return invoke<MediaItem>("fetch_person_credits", {
        personId,
      });
    }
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
    if (!isDemoMode()) {
      return invoke<StremioAddon[]>("list_stremio_addons", {});
    }
    return [...demoState.addons];
  },

  async addStremioAddon(url: string): Promise<StremioAddon[]> {
    if (!isDemoMode()) {
      return invoke<StremioAddon[]>("add_stremio_addon", { url });
    }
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
    if (!isDemoMode()) {
      return invoke<StremioAddon[]>("remove_stremio_addon", { addonId });
    }
    demoState.addons = demoState.addons.filter((a) => a.id !== addonId);
    return [...demoState.addons];
  },

  async toggleStremioAddon(addonId: string, enabled: boolean): Promise<StremioAddon[]> {
    if (!isDemoMode()) {
      return invoke<StremioAddon[]>("toggle_stremio_addon", { addonId, enabled });
    }
    demoState.addons = demoState.addons.map((a) =>
      a.id === addonId ? { ...a, enabled } : a,
    );
    return [...demoState.addons];
  },

  async pingStremioAddon(addonId: string): Promise<AddonHealthResult> {
    if (!isDemoMode()) {
      return invoke<AddonHealthResult>("ping_stremio_addon", { addonId });
    }
    return { addon_id: addonId, ok: true, latency_ms: 19, error: null };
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
    const enabled = demoState.addons.filter((a) => a.enabled);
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
    if (isLiveProxyMode()) {
      return [];
    }
    return [
      { kind: "intro", start_secs: 5, end_secs: 90 },
      { kind: "outro", start_secs: 1320, end_secs: 1410 },
    ];
  },

  async registerLocalMedia(filePath: string): Promise<RegisteredMedia> {
    if (!isDemoMode()) {
      return invoke<RegisteredMedia>("register_local_media", { filePath });
    }
    const demoJob = demoState.downloadJobs.find((j) => j.output_path === filePath);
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
    if (!isDemoMode()) {
      return invoke<string>("convert_subtitle_text", { raw });
    }
    return srtToVttClient(raw);
  },

  async detectExternalPlayers(): Promise<ExternalPlayerInfo[]> {
    if (!isDemoMode()) {
      return invoke<ExternalPlayerInfo[]>("detect_external_players", {});
    }
    return [];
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
    }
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
    const key =
      mediaKind === "Movie"
        ? `movie:${tmdbId}`
        : `tv:${tmdbId}:s${season ?? 1}e${episode ?? 1}`;
    return demoState.watchProgress[key] ?? null;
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
    if (!isDemoMode()) {
      return invoke<MagnetStreamStatus>("get_magnet_stream_status", { token });
    }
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

  async stopMagnetStream(token: string): Promise<void> {
    if (!isDemoMode()) {
      await invoke<void>("stop_magnet_stream", { token });
    }
  },

  async getFfmpegStatus(): Promise<FfmpegStatus> {
    if (!isDemoMode()) {
      return invoke<FfmpegStatus>("get_ffmpeg_status", {});
    }
    return { available: true, executable_path: "ffmpeg (demo)" };
  },

  async ensureFfmpeg(): Promise<FfmpegStatus> {
    if (!isDemoMode()) {
      return invoke<FfmpegStatus>("ensure_ffmpeg", {});
    }
    return { available: true, executable_path: "ffmpeg (demo)" };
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

  async fetchSubtitleVtt(url: string): Promise<string> {
    if (!isDemoMode()) {
      return invoke<string>("fetch_subtitle_vtt", { url });
    }
    return "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nDemo subtitle line\n";
  },

  async extractEmbeddedSubtitle(token: string, subIdx: number): Promise<string> {
    if (!isDemoMode()) {
      return invoke<string>("extract_embedded_subtitle", { token, subIdx });
    }
    return "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nEmbedded demo subtitle\n";
  },

  async listWatchProgress(): Promise<WatchProgress[]> {
    if (!isDemoMode()) {
      return invoke<WatchProgress[]>("list_watch_progress", {});
    }
    return Object.values(demoState.watchProgress).sort((a, b) => b.updated_at - a.updated_at);
  },

  async removeWatchProgress(key: string): Promise<WatchProgress[]> {
    if (!isDemoMode()) {
      return invoke<WatchProgress[]>("remove_watch_progress", { key });
    }
    delete demoState.watchProgress[key];
    return Object.values(demoState.watchProgress).sort((a, b) => b.updated_at - a.updated_at);
  },

  async clearWatchProgress(): Promise<WatchProgress[]> {
    if (!isDemoMode()) {
      return invoke<WatchProgress[]>("clear_watch_progress", {});
    }
    demoState.watchProgress = {};
    return [];
  },

  async checkNewEpisodes(force = false): Promise<NewEpisodeAlert[]> {
    if (!isDemoMode()) {
      return invoke<NewEpisodeAlert[]>("check_new_episodes", { force });
    }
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
    },
  ): Promise<WatchProgress> {
    if (!isDemoMode()) {
      return invoke<WatchProgress>("save_watch_progress", {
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
      });
    }
    const key =
      mediaKind === "Movie"
        ? `movie:${tmdbId}`
        : `tv:${tmdbId}:s${season ?? 1}e${episode ?? 1}`;
    const entry: WatchProgress = {
      key,
      media_kind: mediaKind,
      tmdb_id: tmdbId,
      season: mediaKind === "Tv" ? (season ?? 1) : null,
      episode: mediaKind === "Tv" ? (episode ?? 1) : null,
      position_secs: positionSecs,
      duration_secs: durationSecs,
      updated_at: Math.floor(Date.now() / 1000),
      title: meta?.title ?? "",
      poster_path: meta?.posterPath ?? null,
      backdrop_path: meta?.backdropPath ?? null,
      episode_name: meta?.episodeName ?? null,
    };
    demoState.watchProgress[key] = entry;
    return entry;
  },

  async getDownloadsSnapshot(): Promise<DownloadQueueSnapshot> {
    if (!isDemoMode()) {
      return invoke<DownloadQueueSnapshot>("get_downloads_snapshot", {});
    }
    const diskUsed = demoState.downloadJobs.reduce((acc, j) => acc + j.bytes_downloaded, 0);
    const quotaMb = demoState.downloadSettings.disk_quota_mb;
    return {
      jobs: [...demoState.downloadJobs].sort((a, b) => b.created_at - a.created_at),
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
    if (!isDemoMode()) {
      return invoke<DownloadJob>("enqueue_download", { req });
    }
    const batch = await api.enqueueBatchDownloads([req]);
    return batch[0];
  },

  async enqueueBatchDownloads(reqs: EnqueueDownloadRequest[]): Promise<DownloadJob[]> {
    if (!isDemoMode()) {
      return invoke<DownloadJob[]>("enqueue_batch_downloads", { reqs });
    }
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
    if (!isDemoMode()) {
      return invoke<DownloadJob>("pause_download", { id });
    }
    const found = demoState.downloadJobs.find((j) => j.id === id);
    if (!found) {
      throw new Error(`download job not found: ${id}`);
    }
    found.status = "paused";
    found.updated_at = Math.floor(Date.now() / 1000);
    return { ...found };
  },

  async resumeDownload(id: string): Promise<DownloadJob> {
    if (!isDemoMode()) {
      return invoke<DownloadJob>("resume_download", { id });
    }
    const found = demoState.downloadJobs.find((j) => j.id === id);
    if (!found) {
      throw new Error(`download job not found: ${id}`);
    }
    found.status = "queued";
    found.error_message = null;
    found.updated_at = Math.floor(Date.now() / 1000);
    return { ...found };
  },

  async retryDownload(id: string): Promise<DownloadJob> {
    if (!isDemoMode()) {
      return invoke<DownloadJob>("retry_download", { id });
    }
    const found = demoState.downloadJobs.find((j) => j.id === id);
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
    if (!isDemoMode()) {
      return invoke<DownloadJob>("cancel_download", { id });
    }
    const found = demoState.downloadJobs.find((j) => j.id === id);
    if (!found) {
      throw new Error(`download job not found: ${id}`);
    }
    found.status = "cancelled";
    found.updated_at = Math.floor(Date.now() / 1000);
    return { ...found };
  },

  async removeDownload(id: string, deleteFile = true): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("remove_download", { id, deleteFile });
    }
    demoState.downloadJobs = demoState.downloadJobs.filter((j) => j.id !== id);
  },

  async clearCompletedDownloads(): Promise<number> {
    if (!isDemoMode()) {
      return invoke<number>("clear_completed_downloads", {});
    }
    const before = demoState.downloadJobs.length;
    demoState.downloadJobs = demoState.downloadJobs.filter(
      (j) => j.status !== "completed" && j.status !== "cancelled",
    );
    return before - demoState.downloadJobs.length;
  },

  async updateDownloadSettings(settings: DownloadSettings): Promise<DownloadSettings> {
    if (!isDemoMode()) {
      return invoke<DownloadSettings>("update_download_settings", { settings });
    }
    const normalized: DownloadSettings = {
      download_dir: settings.download_dir.trim() || demoState.downloadSettings.download_dir,
      max_concurrent: Math.max(1, Math.min(4, Math.round(settings.max_concurrent || 2))),
      disk_quota_mb: Math.max(0, Math.floor(settings.disk_quota_mb || 0)),
    };
    demoState.downloadSettings = normalized;
    return { ...normalized };
  },

  async listLibraryEntries(status: LibraryStatus | null = null): Promise<LibraryEntry[]> {
    if (!isDemoMode()) {
      return invoke<LibraryEntry[]>("list_library_entries", { status });
    }
    const list = status
      ? demoState.libraryEntries.filter((e) => e.status === status)
      : demoState.libraryEntries;
    return [...list].sort((a, b) => b.updated_at - a.updated_at);
  },

  async getLibraryEntry(id: string): Promise<LibraryEntry | null> {
    if (!isDemoMode()) {
      return invoke<LibraryEntry | null>("get_library_entry", { id });
    }
    return demoState.libraryEntries.find((e) => e.id === id) ?? null;
  },

  async upsertLibraryEntry(req: UpsertLibraryEntryRequest): Promise<LibraryEntry> {
    if (!isDemoMode()) {
      return invoke<LibraryEntry>("upsert_library_entry", { req });
    }
    const kindStr = req.media_kind === "Tv" ? "tv" : "movie";
    const id =
      req.id?.trim() ||
      (req.tmdb_id
        ? `tmdb:${kindStr}:${req.tmdb_id}`
        : req.external_id
          ? `ext:${req.external_id.toLowerCase()}`
          : `custom:${req.title.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-")}`);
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
    if (!isDemoMode()) {
      return invoke<void>("delete_library_entry", { id });
    }
    demoState.libraryEntries = demoState.libraryEntries.filter((e) => e.id !== id);
    demoState.collections = demoState.collections.map((c) => ({
      ...c,
      entry_ids: c.entry_ids.filter((eid) => eid !== id),
    }));
  },

  async listCustomCollections(): Promise<CustomCollection[]> {
    if (!isDemoMode()) {
      return invoke<CustomCollection[]>("list_custom_collections", {});
    }
    return [...demoState.collections];
  },

  async createCustomCollection(
    name: string,
    description: string | null = null,
  ): Promise<CustomCollection> {
    if (!isDemoMode()) {
      return invoke<CustomCollection>("create_custom_collection", { name, description });
    }
    const now = Math.floor(Date.now() / 1000);
    const col: CustomCollection = {
      id: `demo-col-${now}-${Math.random().toString(36).slice(2, 7)}`,
      name: name.trim(),
      description,
      entry_ids: [],
      created_at: now,
      updated_at: now,
    };
    demoState.collections.unshift(col);
    return col;
  },

  async deleteCustomCollection(collectionId: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("delete_custom_collection", { collectionId });
    }
    demoState.collections = demoState.collections.filter((c) => c.id !== collectionId);
  },

  async addEntryToCollection(collectionId: string, entryId: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("add_entry_to_collection", { collectionId, entryId });
    }
    const col = demoState.collections.find((c) => c.id === collectionId);
    if (col && !col.entry_ids.includes(entryId)) {
      col.entry_ids = [...col.entry_ids, entryId];
    }
  },

  async removeEntryFromCollection(collectionId: string, entryId: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("remove_entry_from_collection", { collectionId, entryId });
    }
    const col = demoState.collections.find((c) => c.id === collectionId);
    if (col) {
      col.entry_ids = col.entry_ids.filter((id) => id !== entryId);
    }
  },

  async getLibraryStats(): Promise<LibraryStats> {
    if (!isDemoMode()) {
      return invoke<LibraryStats>("get_library_stats", {});
    }
    const entries = demoState.libraryEntries;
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
    if (!isDemoMode()) {
      return invoke<AiringCalendarItem[]>("get_airing_calendar", { fromYmd, toYmd });
    }
    return demoState.libraryEntries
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
    if (!isDemoMode()) {
      return invoke<ImportSummary>("import_library_file", { format, content });
    }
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
        await api.upsertLibraryEntry({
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
        await api.upsertLibraryEntry({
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
    if (!isDemoMode()) {
      return invoke<SyncProviderStatus[]>("get_sync_statuses", {});
    }
    return demoState.syncStatuses.map((s) => ({ ...s }));
  },

  async startOAuthPkce(provider: SyncProvider, clientId: string): Promise<OAuthStartResult> {
    if (!isDemoMode()) {
      return invoke<OAuthStartResult>("start_oauth_pkce", { provider, clientId });
    }
    const found = demoState.syncStatuses.find((s) => s.provider === provider);
    if (found) {
      found.connected = true;
      found.client_id = clientId.trim() || null;
    }
    return {
      provider,
      authorize_url: `https://oauth.example.invalid/${provider}?client_id=${encodeURIComponent(clientId)}&code_challenge_method=S256`,
      redirect_uri: "http://127.0.0.1:45678/callback",
      state: "demo-pkce-state",
    };
  },

  async completeOAuthCode(provider: SyncProvider, code: string): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("complete_oauth_code", { provider, code });
    }
    const found = demoState.syncStatuses.find((s) => s.provider === provider);
    if (found) {
      found.connected = true;
    }
  },

  async syncCloudProvider(provider: SyncProvider, clientId: string): Promise<SyncRunResult> {
    if (!isDemoMode()) {
      return invoke<SyncRunResult>("sync_cloud_provider", { provider, clientId });
    }
    const found = demoState.syncStatuses.find((s) => s.provider === provider);
    const effectiveClientId = clientId.trim() || found?.client_id?.trim() || "";
    if (!effectiveClientId) {
      throw new Error("OAuth client ID is required; reconnect or provide a client ID");
    }
    const now = Math.floor(Date.now() / 1000);
    if (found) {
      found.connected = true;
      found.client_id = effectiveClientId;
      found.last_synced_at = now;
      found.last_summary = "1 imported, 0 updated";
    }
    return { provider, imported: 1, updated: 0, synced_at: now };
  },

  async disconnectCloudProvider(provider: SyncProvider): Promise<void> {
    if (!isDemoMode()) {
      return invoke<void>("disconnect_cloud_provider", { provider });
    }
    const found = demoState.syncStatuses.find((s) => s.provider === provider);
    if (found) {
      found.connected = false;
      found.last_synced_at = null;
      found.last_summary = null;
      found.client_id = null;
    }
  },

  async getPrivacyStats(): Promise<PrivacyBlockStats> {
    if (!isDemoMode()) {
      return invoke<PrivacyBlockStats>("get_privacy_stats", {});
    }
    return {
      ...demoState.privacyStats,
      custom_domains: [...demoState.privacyStats.custom_domains],
      recent_blocked: demoState.privacyStats.recent_blocked.map((e) => ({ ...e })),
    };
  },

  async setPrivacySettings(settings: PrivacyFilterSettings): Promise<PrivacyBlockStats> {
    if (!isDemoMode()) {
      return invoke<PrivacyBlockStats>("set_privacy_settings", { settings });
    }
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
    return api.getPrivacyStats();
  },

  async resetPrivacyStats(): Promise<PrivacyBlockStats> {
    if (!isDemoMode()) {
      return invoke<PrivacyBlockStats>("reset_privacy_stats", {});
    }
    demoState.privacyStats = {
      ...demoState.privacyStats,
      blocked_total: 0,
      recent_blocked: [],
    };
    return api.getPrivacyStats();
  },

  async checkPrivacyUrl(url: string): Promise<boolean> {
    if (!isDemoMode()) {
      return invoke<boolean>("check_privacy_url", { url });
    }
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
    if (!isDemoMode()) {
      return invoke<DiscordRpcStatus>("get_discord_rpc_status", {});
    }
    return { ...demoState.discordStatus };
  },

  async setDiscordRpcSettings(settings: DiscordRpcSettings): Promise<DiscordRpcStatus> {
    if (!isDemoMode()) {
      return enqueueDiscordRpc(() =>
        invoke<DiscordRpcStatus>("set_discord_rpc_settings", { settings }),
      );
    }
    demoState.discordStatus = {
      ...demoState.discordStatus,
      enabled: settings.enabled,
      client_id: settings.client_id.trim() || "1522558650076627076",
      show_timestamps: settings.show_timestamps,
      current_activity: settings.enabled ? demoState.discordStatus.current_activity : null,
      last_error: null,
    };
    return api.getDiscordRpcStatus();
  },

  async updateDiscordActivity(activity: DiscordActivity): Promise<DiscordRpcStatus> {
    if (!isDemoMode()) {
      return enqueueDiscordRpc(() =>
        invoke<DiscordRpcStatus>("update_discord_activity", { activity }),
      );
    }
    if (demoState.discordStatus.enabled) {
      demoState.discordStatus.current_activity = { ...activity };
    }
    return api.getDiscordRpcStatus();
  },

  async clearDiscordActivity(): Promise<DiscordRpcStatus> {
    if (!isDemoMode()) {
      return enqueueDiscordRpc(() => invoke<DiscordRpcStatus>("clear_discord_activity", {}));
    }
    demoState.discordStatus.current_activity = null;
    return api.getDiscordRpcStatus();
  },

  async exportAppBackup(): Promise<AppBackupExport> {
    if (!isDemoMode()) {
      return invoke<AppBackupExport>("export_app_backup", {});
    }
    const { record, exportResult } = await buildDemoBackupRecord();
    demoState.localBackups = [record, ...demoState.localBackups].slice(0, 20);
    return exportResult;
  },

  async previewAppBackup(backupJson: string): Promise<AppBackupPreview> {
    if (!isDemoMode()) {
      return invoke<AppBackupPreview>("preview_app_backup", { backupJson });
    }
    const parsed = parseDemoBackup(backupJson);
    const { sha256, ...withoutHash } = parsed;
    const expectedHash = await computeSha256Hex(JSON.stringify(withoutHash));
    const settingsCount = Object.keys(parsed.settings ?? {}).length;
    return {
      version: parsed.version,
      exported_at: parsed.exported_at,
      sha256_verified: typeof sha256 === "string" && sha256.length > 0 && sha256 === expectedHash,
      settings_count: settingsCount,
      library_entries_count: parsed.library_entries.length,
      collections_count: parsed.collections.length,
      has_download_settings: Boolean(parsed.download_settings),
    };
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
    const parsed = parseDemoBackup(backupJson);
    const safety = await buildDemoBackupRecord("safety-backup");
    demoState.localBackups = [safety.record, ...demoState.localBackups].slice(0, 20);

    let settingsRestored = 0;
    if (parsed.settings?.tmdb_language) {
      demoState.tmdbLanguage = parsed.settings.tmdb_language;
      settingsRestored += 1;
    }
    if (parsed.settings?.doh) {
      demoState.doh = { ...parsed.settings.doh };
      settingsRestored += 1;
    }
    if (parsed.settings?.privacy) {
      demoState.privacyStats = {
        ...demoState.privacyStats,
        enabled: Boolean(parsed.settings.privacy.enabled),
        custom_domains: Array.isArray(parsed.settings.privacy.custom_domains)
          ? [...parsed.settings.privacy.custom_domains]
          : [],
      };
      settingsRestored += 1;
    }
    if (parsed.settings?.discord) {
      demoState.discordStatus = {
        ...demoState.discordStatus,
        enabled: Boolean(parsed.settings.discord.enabled),
        client_id: parsed.settings.discord.client_id || "1522558650076627076",
        show_timestamps: Boolean(parsed.settings.discord.show_timestamps),
      };
      settingsRestored += 1;
    }
    if (parsed.download_settings) {
      demoState.downloadSettings = { ...parsed.download_settings };
    }

    if (replaceExisting) {
      demoState.libraryEntries = parsed.library_entries.map((e) => ({
        ...e,
        genres: [...(e.genres ?? [])],
      }));
      demoState.collections = parsed.collections.map((c) => ({
        ...c,
        entry_ids: [...(c.entry_ids ?? [])],
      }));
    } else {
      const entryMap = new Map(demoState.libraryEntries.map((e) => [e.id, e]));
      for (const e of parsed.library_entries) {
        entryMap.set(e.id, { ...e, genres: [...(e.genres ?? [])] });
      }
      demoState.libraryEntries = Array.from(entryMap.values());

      const colMap = new Map(demoState.collections.map((c) => [c.id, c]));
      for (const c of parsed.collections) {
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

    return {
      settings_restored: settingsRestored,
      library_entries_restored: parsed.library_entries.length,
      collections_restored: parsed.collections.length,
      safety_backup_path: safety.exportResult.saved_path,
    };
  },

  async listLocalBackups(): Promise<LocalBackupEntry[]> {
    if (!isDemoMode()) {
      return invoke<LocalBackupEntry[]>("list_local_backups", {});
    }
    return demoState.localBackups.map(({ file_name, size_bytes, modified_at }) => ({
      file_name,
      size_bytes,
      modified_at,
    }));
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
    const found = demoState.localBackups.find((b) => b.file_name === fileName);
    if (!found) {
      throw new Error(`Backup file not found: ${fileName}`);
    }
    return api.restoreAppBackup(found.backup_json, replaceExisting);
  },

  async exportDiagnosticLogs(): Promise<DiagnosticLogExport> {
    if (!isDemoMode()) {
      return invoke<DiagnosticLogExport>("export_diagnostic_logs", {});
    }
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
