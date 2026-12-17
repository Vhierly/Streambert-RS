import type { DownloadJob } from "@/types/downloads";

export interface SmoothedSpeedEntry {
  emaBps: number;
  lastUpdatedAt: number;
}

const SPEED_EMA_ALPHA = 0.35;

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  const decimals = idx >= 2 ? 2 : idx === 1 ? 1 : 0;
  return `${value.toFixed(decimals)} ${units[idx]}`;
}

export function formatSpeedLimit(kbps: number): string {
  if (!Number.isFinite(kbps) || kbps <= 0) {
    return "Unlimited";
  }
  if (kbps >= 1024) {
    const mbps = kbps / 1024;
    const formatted = Number.isInteger(mbps) ? String(mbps) : mbps.toFixed(1);
    return `${formatted} MB/s`;
  }
  return `${Math.floor(kbps)} KB/s`;
}

export function updateSmoothedSpeeds(
  jobs: DownloadJob[],
  cache: Map<string, SmoothedSpeedEntry>,
): Map<string, number> {
  const activeIds = new Set<string>();
  const result = new Map<string, number>();

  for (const job of jobs) {
    if (job.status !== "downloading") {
      continue;
    }
    activeIds.add(job.id);
    const raw = job.speed_bps ?? 0;
    const prev = cache.get(job.id);
    let ema = raw;
    if (prev) {
      if (raw <= 0) {
        ema = prev.emaBps * (1 - SPEED_EMA_ALPHA);
        if (ema < 1) {
          ema = 0;
        }
      } else if (prev.lastUpdatedAt === job.updated_at) {
        ema = prev.emaBps;
      } else {
        ema = prev.emaBps > 0 ? SPEED_EMA_ALPHA * raw + (1 - SPEED_EMA_ALPHA) * prev.emaBps : raw;
      }
    }
    const rounded = Math.round(ema);
    cache.set(job.id, { emaBps: ema, lastUpdatedAt: job.updated_at });
    result.set(job.id, rounded);
  }

  for (const key of cache.keys()) {
    if (!activeIds.has(key)) {
      cache.delete(key);
    }
  }

  return result;
}

export function estimateEtaSeconds(job: DownloadJob, effectiveSpeedBps: number): number | null {
  if (job.status !== "downloading" || !Number.isFinite(effectiveSpeedBps) || effectiveSpeedBps <= 0) {
    return null;
  }

  let remainingBytes: number | null = null;
  if (job.total_bytes && job.total_bytes > 0) {
    remainingBytes = Math.max(0, job.total_bytes - job.bytes_downloaded);
  } else if (
    job.segments_total &&
    job.segments_total > 0 &&
    job.segments_done > 0 &&
    job.bytes_downloaded > 0
  ) {
    const avgSegBytes = job.bytes_downloaded / job.segments_done;
    const remainingSegs = Math.max(0, job.segments_total - job.segments_done);
    remainingBytes = avgSegBytes * remainingSegs;
  }

  if (remainingBytes === null) {
    return null;
  }
  return Math.max(0, Math.ceil(remainingBytes / effectiveSpeedBps));
}

export function formatEta(seconds: number | null): string | null {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 0) {
    return null;
  }
  if (seconds < 60) {
    return `${Math.max(1, Math.round(seconds))}s`;
  }
  const mins = Math.floor(seconds / 60);
  const secs = Math.floor(seconds % 60);
  if (mins < 60) {
    return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
  }
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hours}h ${remMins}m` : `${hours}h`;
}
