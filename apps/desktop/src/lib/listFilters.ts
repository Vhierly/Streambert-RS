import type { MediaKind } from "@/types/catalog";
import type { DownloadJob, DownloadKind } from "@/types/downloads";
import type { LibraryEntry, LibraryStatus } from "@/types/library";
import type { WatchProgress } from "@/types/player";

export type LibraryMediaFilter = "all" | MediaKind;
export type LibrarySortOption = "updated" | "title" | "rating" | "progress";
export const DEFAULT_LIBRARY_SORT: LibrarySortOption = "updated";

export interface LibraryFilterOptions {
  status?: LibraryStatus | "all";
  query?: string;
  mediaType?: LibraryMediaFilter;
  sort?: LibrarySortOption;
}

export type DownloadStatusFilter = "all" | "active" | "completed" | "failed";
export type DownloadTransportFilter = "all" | DownloadKind;
export type DownloadSortOption = "newest" | "title" | "largest";
export const DEFAULT_DOWNLOAD_SORT: DownloadSortOption = "newest";

export interface DownloadFilterOptions {
  status?: DownloadStatusFilter;
  query?: string;
  transport?: DownloadTransportFilter;
  sort?: DownloadSortOption;
}

export type HistoryMediaFilter = "all" | MediaKind;

export interface WatchHistoryFilterOptions {
  query?: string;
  mediaType?: HistoryMediaFilter;
}

function normalizeQuery(query: string | undefined): string {
  return (query ?? "").trim().toLocaleLowerCase();
}

function compareTitles(a: string, b: string): number {
  return a.localeCompare(b, undefined, { sensitivity: "base" });
}

export function filterAndSortLibraryEntries(
  entries: LibraryEntry[],
  options: LibraryFilterOptions = {},
): LibraryEntry[] {
  const status = options.status ?? "all";
  const mediaType = options.mediaType ?? "all";
  const sort = options.sort ?? DEFAULT_LIBRARY_SORT;
  const query = normalizeQuery(options.query);

  const filtered = entries.filter((entry) => {
    if (status !== "all" && entry.status !== status) {
      return false;
    }
    if (mediaType !== "all" && entry.media_kind !== mediaType) {
      return false;
    }
    if (!query) {
      return true;
    }
    const haystack = `${entry.title} ${entry.genres.join(" ")}`.toLocaleLowerCase();
    return haystack.includes(query);
  });

  return filtered.sort((a, b) => {
    switch (sort) {
      case "title":
        return compareTitles(a.title, b.title) || b.updated_at - a.updated_at;
      case "rating": {
        const aHasRating = a.rating !== null;
        const bHasRating = b.rating !== null;
        if (aHasRating && bHasRating) {
          const diff = (b.rating as number) - (a.rating as number);
          if (diff !== 0) {
            return diff;
          }
        } else if (aHasRating !== bHasRating) {
          return aHasRating ? -1 : 1;
        }
        return compareTitles(a.title, b.title) || b.updated_at - a.updated_at;
      }
      case "progress": {
        const diff = b.episodes_watched - a.episodes_watched;
        return diff !== 0 ? diff : compareTitles(a.title, b.title);
      }
      case "updated":
      default:
        return b.updated_at - a.updated_at || compareTitles(a.title, b.title);
    }
  });
}

export function formatEpisodeTag(
  season: number | null | undefined,
  episode: number | null | undefined,
): string | null {
  if (season === null || season === undefined || episode === null || episode === undefined) {
    return null;
  }
  return `S${String(season).padStart(2, "0")}E${String(episode).padStart(2, "0")}`;
}

function matchesDownloadStatus(job: DownloadJob, status: DownloadStatusFilter): boolean {
  switch (status) {
    case "active":
      return job.status === "queued" || job.status === "downloading" || job.status === "paused";
    case "completed":
      return job.status === "completed";
    case "failed":
      return job.status === "failed" || job.status === "cancelled";
    case "all":
    default:
      return true;
  }
}

function matchesDownloadQuery(job: DownloadJob, query: string): boolean {
  if (!query) {
    return true;
  }
  if (job.title.toLocaleLowerCase().includes(query)) {
    return true;
  }
  if (job.season !== null && job.episode !== null) {
    const padded = formatEpisodeTag(job.season, job.episode)?.toLocaleLowerCase() ?? "";
    const compact = `s${job.season}e${job.episode}`;
    return padded.includes(query) || compact.includes(query);
  }
  return false;
}

function downloadSize(job: DownloadJob): number {
  return job.total_bytes ?? job.bytes_downloaded;
}

export function filterAndSortDownloadJobs(
  jobs: DownloadJob[],
  options: DownloadFilterOptions = {},
): DownloadJob[] {
  const status = options.status ?? "all";
  const transport = options.transport ?? "all";
  const sort = options.sort ?? DEFAULT_DOWNLOAD_SORT;
  const query = normalizeQuery(options.query);

  const filtered = jobs.filter((job) => {
    if (!matchesDownloadStatus(job, status)) {
      return false;
    }
    if (transport !== "all" && job.kind !== transport) {
      return false;
    }
    return matchesDownloadQuery(job, query);
  });

  return filtered.sort((a, b) => {
    switch (sort) {
      case "title":
        return compareTitles(a.title, b.title) || b.created_at - a.created_at;
      case "largest": {
        const diff = downloadSize(b) - downloadSize(a);
        return diff !== 0 ? diff : compareTitles(a.title, b.title);
      }
      case "newest":
      default:
        return (
          b.created_at - a.created_at ||
          b.updated_at - a.updated_at ||
          compareTitles(a.title, b.title)
        );
    }
  });
}

export function filterWatchHistory(
  entries: WatchProgress[],
  options: WatchHistoryFilterOptions = {},
): WatchProgress[] {
  const mediaType = options.mediaType ?? "all";
  const query = normalizeQuery(options.query);

  return entries.filter((entry) => {
    if (mediaType !== "all" && entry.media_kind !== mediaType) {
      return false;
    }
    if (!query) {
      return true;
    }
    const haystack = `${entry.title} ${entry.episode_name ?? ""}`.toLocaleLowerCase();
    return haystack.includes(query);
  });
}
