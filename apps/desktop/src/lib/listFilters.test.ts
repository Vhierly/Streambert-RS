import { describe, expect, it } from "vitest";
import type { DownloadJob } from "@/types/downloads";
import type { LibraryEntry } from "@/types/library";
import type { WatchProgress } from "@/types/player";
import {
  filterAndSortDownloadJobs,
  filterAndSortLibraryEntries,
  filterWatchHistory,
  formatEpisodeTag,
} from "./listFilters";

function makeEntry(overrides: Partial<LibraryEntry>): LibraryEntry {
  return {
    id: "entry",
    media_kind: "Movie",
    tmdb_id: 1,
    external_id: null,
    title: "Untitled",
    poster_path: null,
    backdrop_path: null,
    status: "plan_to_watch",
    rating: null,
    episodes_watched: 0,
    total_episodes: null,
    runtime_mins: null,
    genres: [],
    next_air_date: null,
    notes: null,
    source: "manual",
    created_at: 100,
    updated_at: 100,
    ...overrides,
  };
}

const libraryEntries: LibraryEntry[] = [
  makeEntry({
    id: "dune",
    title: "Dune: Part Two",
    media_kind: "Movie",
    status: "completed",
    rating: 9,
    episodes_watched: 1,
    genres: ["Science Fiction", "Adventure"],
    updated_at: 300,
  }),
  makeEntry({
    id: "frieren",
    title: "Frieren: Beyond Journey's End",
    media_kind: "Tv",
    status: "watching",
    rating: 10,
    episodes_watched: 12,
    genres: ["Animation", "Adventure"],
    updated_at: 400,
  }),
  makeEntry({
    id: "arrival",
    title: "Arrival",
    media_kind: "Movie",
    status: "watching",
    rating: null,
    episodes_watched: 1,
    genres: ["Science Fiction", "Drama"],
    updated_at: 200,
  }),
];

describe("listFilters", () => {
  it("combines library search, media type, status, and sort", () => {
    expect(filterAndSortLibraryEntries(libraryEntries).map((e) => e.id)).toEqual([
      "frieren",
      "dune",
      "arrival",
    ]);

    expect(
      filterAndSortLibraryEntries(libraryEntries, {
        query: "  adventure ",
        mediaType: "Movie",
        status: "completed",
        sort: "title",
      }).map((e) => e.id),
    ).toEqual(["dune"]);

    expect(
      filterAndSortLibraryEntries(libraryEntries, { query: "science fiction" }).map((e) => e.id),
    ).toEqual(["dune", "arrival"]);

    expect(
      filterAndSortLibraryEntries(libraryEntries, { sort: "title" }).map((e) => e.id),
    ).toEqual(["arrival", "dune", "frieren"]);

    // Highest Rated puts rated entries first, then unrated, each by title.
    expect(
      filterAndSortLibraryEntries(libraryEntries, { sort: "rating" }).map((e) => e.id),
    ).toEqual(["frieren", "dune", "arrival"]);

    expect(
      filterAndSortLibraryEntries(libraryEntries, { sort: "progress" }).map((e) => e.id),
    ).toEqual(["frieren", "arrival", "dune"]);
  });

  it("formats episode tags and combines download search, transport, status, and sort", () => {
    expect(formatEpisodeTag(1, 5)).toBe("S01E05");
    expect(formatEpisodeTag(12, 3)).toBe("S12E03");
    expect(formatEpisodeTag(null, 1)).toBeNull();
    expect(formatEpisodeTag(1, null)).toBeNull();

    const jobs: DownloadJob[] = [
      {
        id: "http",
        title: "Dune: Part Two",
        url: "https://example.invalid/dune.mp4",
        referer: null,
        kind: "http",
        status: "completed",
        media_kind: "Movie",
        tmdb_id: 693134,
        season: null,
        episode: null,
        poster_path: null,
        output_path: "dune.mp4",
        bytes_downloaded: 1_420_000_000,
        total_bytes: 1_420_000_000,
        segments_done: 0,
        segments_total: null,
        retries: 0,
        error_message: null,
        created_at: 100,
        updated_at: 200,
      },
      {
        id: "hls",
        title: "Frieren: Beyond Journey's End",
        url: "https://example.invalid/frieren.m3u8",
        referer: null,
        kind: "hls",
        status: "completed",
        media_kind: "Tv",
        tmdb_id: 209867,
        season: 1,
        episode: 5,
        poster_path: null,
        output_path: "frieren.mp4",
        bytes_downloaded: 380_000_000,
        total_bytes: 380_000_000,
        segments_done: 10,
        segments_total: 10,
        retries: 0,
        error_message: null,
        created_at: 300,
        updated_at: 300,
      },
      {
        id: "magnet",
        title: "Small Magnet",
        url: "magnet:?xt=urn:btih:abc",
        referer: null,
        kind: "magnet",
        status: "downloading",
        media_kind: null,
        tmdb_id: null,
        season: 2,
        episode: 1,
        poster_path: null,
        output_path: "magnet.mkv",
        bytes_downloaded: 50,
        total_bytes: null,
        segments_done: 0,
        segments_total: null,
        retries: 0,
        error_message: null,
        created_at: 200,
        updated_at: 250,
      },
    ];

    expect(filterAndSortDownloadJobs(jobs).map((j) => j.id)).toEqual(["hls", "magnet", "http"]);
    expect(
      filterAndSortDownloadJobs(jobs, { sort: "title" }).map((j) => j.id),
    ).toEqual(["http", "hls", "magnet"]);
    expect(
      filterAndSortDownloadJobs(jobs, { sort: "largest" }).map((j) => j.id),
    ).toEqual(["http", "hls", "magnet"]);

    // Episode tag search is case-insensitive; transport and status combine with it.
    expect(
      filterAndSortDownloadJobs(jobs, {
        query: "e05",
        transport: "all",
        status: "completed",
      }).map((j) => j.id),
    ).toEqual(["hls"]);
    expect(
      filterAndSortDownloadJobs(jobs, {
        query: "MAGNET",
        transport: "http",
      }),
    ).toEqual([]);
    expect(
      filterAndSortDownloadJobs(jobs, {
        status: "active",
        transport: "magnet",
      }).map((j) => j.id),
    ).toEqual(["magnet"]);
  });

  it("filters watch history by title and media type", () => {
    const history: WatchProgress[] = [
      {
        key: "movie:1",
        media_kind: "Movie",
        tmdb_id: 1,
        season: null,
        episode: null,
        position_secs: 10,
        duration_secs: 100,
        updated_at: 200,
        title: "Dune: Part Two",
        poster_path: null,
        backdrop_path: null,
        episode_name: null,
      },
      {
        key: "tv:2:s1e2",
        media_kind: "Tv",
        tmdb_id: 2,
        season: 1,
        episode: 2,
        position_secs: 10,
        duration_secs: 100,
        updated_at: 100,
        title: "Frieren: Beyond Journey's End",
        poster_path: null,
        backdrop_path: null,
        episode_name: "Magic",
      },
    ];

    expect(filterWatchHistory(history).map((e) => e.key)).toEqual([
      "movie:1",
      "tv:2:s1e2",
    ]);
    expect(filterWatchHistory(history, { query: "frieren" }).map((e) => e.key)).toEqual([
      "tv:2:s1e2",
    ]);
    expect(
      filterWatchHistory(history, { query: "magic", mediaType: "Tv" }).map((e) => e.key),
    ).toEqual(["tv:2:s1e2"]);
    expect(filterWatchHistory(history, { query: "dune", mediaType: "Tv" })).toEqual([]);
  });
});
