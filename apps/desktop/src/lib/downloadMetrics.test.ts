import { describe, expect, it } from "vitest";
import {
  estimateEtaSeconds,
  formatBytes,
  formatEta,
  formatSpeedLimit,
  type SmoothedSpeedEntry,
  updateSmoothedSpeeds,
} from "./downloadMetrics";
import type { DownloadJob } from "../types/downloads";

function makeJob(overrides: Partial<DownloadJob>): DownloadJob {
  return {
    id: "j1",
    title: "Test",
    url: "https://cdn.example.invalid/video.mp4",
    referer: null,
    kind: "http",
    status: "downloading",
    media_kind: "Movie",
    tmdb_id: 1,
    season: null,
    episode: null,
    file_idx: null,
    poster_path: null,
    output_path: "C:/DL/video.mp4",
    bytes_downloaded: 0,
    total_bytes: null,
    segments_done: 0,
    segments_total: null,
    peers: 0,
    speed_bps: 0,
    retries: 0,
    error_message: null,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

describe("downloadMetrics", () => {
  it("formats byte sizes and speed limits cleanly", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.00 MB");
    expect(formatSpeedLimit(0)).toBe("Unlimited");
    expect(formatSpeedLimit(512)).toBe("512 KB/s");
    expect(formatSpeedLimit(2048)).toBe("2 MB/s");
    expect(formatSpeedLimit(1536)).toBe("1.5 MB/s");
  });

  it("estimates ETA for HTTP/Magnet by total_bytes and for HLS by segment average", () => {
    const httpJob = makeJob({
      kind: "http",
      bytes_downloaded: 250_000,
      total_bytes: 1_000_000,
    });
    expect(estimateEtaSeconds(httpJob, 250_000)).toBe(3);

    const hlsJob = makeJob({
      kind: "hls",
      bytes_downloaded: 500_000,
      total_bytes: null,
      segments_done: 5,
      segments_total: 20,
    });
    // 100 KB/seg * 15 remaining segs = 1,500,000 bytes / 100,000 B/s = 15s
    expect(estimateEtaSeconds(hlsJob, 100_000)).toBe(15);

    expect(estimateEtaSeconds(makeJob({ status: "paused", total_bytes: 1000 }), 500)).toBeNull();
    expect(estimateEtaSeconds(httpJob, 0)).toBeNull();
  });

  it("formats ETA durations across seconds, minutes, and hours", () => {
    expect(formatEta(null)).toBeNull();
    expect(formatEta(0)).toBe("1s");
    expect(formatEta(45)).toBe("45s");
    expect(formatEta(125)).toBe("2m 5s");
    expect(formatEta(3660)).toBe("1h 1m");
  });

  it("smooths speeds with EMA and prunes completed jobs", () => {
    const cache = new Map<string, SmoothedSpeedEntry>();
    const first = updateSmoothedSpeeds(
      [makeJob({ id: "a", speed_bps: 1_000_000, updated_at: 10 })],
      cache,
    );
    expect(first.get("a")).toBe(1_000_000);

    // Same updated_at avoids double-counting duplicate snapshot renders.
    const dup = updateSmoothedSpeeds(
      [makeJob({ id: "a", speed_bps: 2_000_000, updated_at: 10 })],
      cache,
    );
    expect(dup.get("a")).toBe(1_000_000);

    const second = updateSmoothedSpeeds(
      [makeJob({ id: "a", speed_bps: 2_000_000, updated_at: 11 })],
      cache,
    );
    expect(second.get("a")).toBe(1_350_000);

    const pruned = updateSmoothedSpeeds(
      [makeJob({ id: "a", status: "completed", speed_bps: 0, updated_at: 12 })],
      cache,
    );
    expect(pruned.size).toBe(0);
    expect(cache.size).toBe(0);
  });
});
