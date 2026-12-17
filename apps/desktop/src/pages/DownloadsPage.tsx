import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  ArrowUpToLine,
  CheckCircle2,
  Download,
  FolderOpen,
  Pause,
  Play,
  RotateCcw,
  Settings2,
  Trash2,
  X,
} from "lucide-react";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { Button } from "@/components/ui/button";
import {
  estimateEtaSeconds,
  formatBytes,
  formatEta,
  formatSpeedLimit,
  type SmoothedSpeedEntry,
  updateSmoothedSpeeds,
} from "@/lib/downloadMetrics";

const VideoPlayerModal = lazy(() =>
  import("@/components/VideoPlayerModal").then((m) => ({ default: m.VideoPlayerModal })),
);
import { api, isTauriRuntime } from "@/lib/ipc";
import type {
  DownloadJob,
  DownloadQueueSnapshot,
  DownloadStatus,
} from "@/types/downloads";
import type { ExternalPlayerInfo, PlaybackSession } from "@/types/player";

interface DownloadsPageProps {
  onQueueChanged?: (activeCount: number) => void;
  onPlaybackClosed?: () => void;
}

type QueueFilter = "all" | "active" | "completed" | "failed";
type SpeedUnit = "kbps" | "mbps";

function progressPercent(job: DownloadJob): number {
  if (job.status === "completed") {
    return 100;
  }
  if (job.segments_total && job.segments_total > 0) {
    return Math.min(100, Math.round((job.segments_done / job.segments_total) * 100));
  }
  if (job.total_bytes && job.total_bytes > 0) {
    return Math.min(100, Math.round((job.bytes_downloaded / job.total_bytes) * 100));
  }
  return job.bytes_downloaded > 0 ? 15 : 0;
}

function statusBadgeStyle(status: DownloadStatus): string {
  switch (status) {
    case "downloading":
      return "border-brass/50 bg-brass/15 text-brass";
    case "queued":
      return "border-white/20 bg-white/[0.06] text-ink";
    case "paused":
      return "border-amber-400/35 bg-amber-500/10 text-amber-200";
    case "completed":
      return "border-emerald-400/35 bg-emerald-500/10 text-emerald-300";
    case "failed":
      return "border-red-400/35 bg-red-500/10 text-red-300";
    case "cancelled":
      return "border-white/15 bg-white/[0.04] text-ink-muted";
  }
}

export function DownloadsPage({ onQueueChanged, onPlaybackClosed }: DownloadsPageProps) {
  const [snapshot, setSnapshot] = useState<DownloadQueueSnapshot | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<QueueFilter>("all");
  const [settingsOpen, setSettingsOpen] = useState(false);

  const [dirInput, setDirInput] = useState("");
  const [quotaInput, setQuotaInput] = useState("0");
  const [speedLimitInput, setSpeedLimitInput] = useState("0");
  const [speedUnit, setSpeedUnit] = useState<SpeedUnit>("kbps");
  const [autoResumeInput, setAutoResumeInput] = useState(false);
  const [savingSettings, setSavingSettings] = useState(false);

  const [titleInput, setTitleInput] = useState("");
  const [urlInput, setUrlInput] = useState("");
  const [enqueuing, setEnqueuing] = useState(false);

  const [offlineSession, setOfflineSession] = useState<PlaybackSession | null>(null);
  const [externalPlayers, setExternalPlayers] = useState<ExternalPlayerInfo[]>([]);
  const settingsDirtyRef = useRef(false);
  const smoothedSpeedRef = useRef<Map<string, SmoothedSpeedEntry>>(new Map());
  const reqIdRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const applySnapshot = useCallback(
    (next: DownloadQueueSnapshot) => {
      setSnapshot(next);
      if (!settingsDirtyRef.current) {
        setDirInput(next.settings.download_dir);
        setQuotaInput(String(next.settings.disk_quota_mb));
        const kbps = next.settings.speed_limit_kbps ?? 0;
        if (kbps >= 1024 && kbps % 1024 === 0) {
          setSpeedUnit("mbps");
          setSpeedLimitInput(String(kbps / 1024));
        } else {
          setSpeedUnit("kbps");
          setSpeedLimitInput(String(kbps));
        }
        setAutoResumeInput(Boolean(next.settings.auto_resume_on_startup));
      }
      const activeCount = next.jobs.filter(
        (j) => j.status === "queued" || j.status === "downloading",
      ).length;
      onQueueChanged?.(activeCount);
    },
    [onQueueChanged],
  );

  const loadSnapshot = useCallback(async () => {
    const reqId = ++reqIdRef.current;
    try {
      const next = await api.getDownloadsSnapshot();
      if (!mountedRef.current || reqId !== reqIdRef.current) {
        return;
      }
      applySnapshot(next);
      setError(null);
    } catch (err) {
      if (mountedRef.current && reqId === reqIdRef.current) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mountedRef.current && reqId === reqIdRef.current) {
        setLoading(false);
      }
    }
  }, [applySnapshot]);

  useEffect(() => {
    void loadSnapshot();
    void api
      .detectExternalPlayers()
      .then((list) => setExternalPlayers(list))
      .catch(() => {});
  }, [loadSnapshot]);

  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }
    let active = true;
    let unlisten: UnlistenFn | null = null;
    void listen<DownloadQueueSnapshot>("downloads://snapshot", (event) => {
      if (!active || !mountedRef.current) {
        return;
      }
      reqIdRef.current += 1;
      applySnapshot(event.payload);
      setError(null);
      setLoading(false);
    })
      .then((fn) => {
        if (!active) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});

    return () => {
      active = false;
      if (unlisten) {
        unlisten();
      }
    };
  }, [applySnapshot]);

  const hasInFlight = Boolean(
    snapshot?.jobs.some((j) => j.status === "queued" || j.status === "downloading"),
  );

  useEffect(() => {
    if (!hasInFlight) {
      return;
    }
    const pollMs = isTauriRuntime() ? 10_000 : 1200;
    const timer = window.setInterval(() => {
      void loadSnapshot();
    }, pollMs);
    return () => window.clearInterval(timer);
  }, [hasInFlight, loadSnapshot]);

  async function handleConcurrencyChange(cap: number) {
    if (!snapshot) {
      return;
    }
    setError(null);
    try {
      await api.updateDownloadSettings({
        ...snapshot.settings,
        max_concurrent: cap,
      });
      await loadSnapshot();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleSaveSettings(event: React.FormEvent) {
    event.preventDefault();
    if (!snapshot) {
      return;
    }
    const parsedQuota = Number(quotaInput);
    if (!Number.isFinite(parsedQuota) || parsedQuota < 0) {
      setError("Disk quota must be 0 (unlimited) or a positive number of MB.");
      return;
    }
    const parsedSpeed = Number(speedLimitInput);
    if (!Number.isFinite(parsedSpeed) || parsedSpeed < 0) {
      setError("Speed limit must be 0 (unlimited) or a positive number.");
      return;
    }
    const speedLimitKbps =
      speedUnit === "mbps" ? Math.round(parsedSpeed * 1024) : Math.floor(parsedSpeed);

    setSavingSettings(true);
    setError(null);
    try {
      await api.updateDownloadSettings({
        download_dir: dirInput.trim() || snapshot.settings.download_dir,
        max_concurrent: snapshot.settings.max_concurrent,
        disk_quota_mb: Math.floor(parsedQuota),
        speed_limit_kbps: speedLimitKbps,
        auto_resume_on_startup: autoResumeInput,
      });
      settingsDirtyRef.current = false;
      await loadSnapshot();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSavingSettings(false);
    }
  }

  async function handleEnqueue(event: React.FormEvent) {
    event.preventDefault();
    const title = titleInput.trim();
    const url = urlInput.trim();
    if (!title || !url) {
      setError("Enter both a title and an HTTP or HLS (.m3u8) URL.");
      return;
    }
    setEnqueuing(true);
    setError(null);
    try {
      await api.enqueueDownload({ title, url });
      setTitleInput("");
      setUrlInput("");
      await loadSnapshot();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setEnqueuing(false);
    }
  }

  async function runJobAction(action: () => Promise<unknown>) {
    setError(null);
    try {
      await action();
      await loadSnapshot();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handlePlayOffline(job: DownloadJob) {
    setError(null);
    try {
      const reg = await api.registerLocalMedia(job.output_path);
      setOfflineSession({
        title: job.title,
        subtitleLabel:
          job.season && job.episode
            ? `S${String(job.season).padStart(2, "0")}E${String(job.episode).padStart(2, "0")}`
            : undefined,
        streamUrl: reg.url,
        isHls: reg.file_name.toLowerCase().endsWith(".m3u8"),
        mediaKind: job.media_kind ?? "Movie",
        tmdbId: job.tmdb_id ?? 0,
        season: job.season ?? undefined,
        episode: job.episode ?? undefined,
        posterPath: job.poster_path,
        durationHintSecs: reg.duration_secs,
        remuxUrl: reg.remux_url ?? null,
        remuxToken: reg.token,
        needsAudioRemux: reg.needs_audio_remux ?? false,
        needsVideoTranscode: reg.needs_video_transcode ?? false,
        audioTracks: reg.audio_tracks ?? [],
        embeddedSubs: reg.embedded_subs ?? [],
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleOpenFolder(job: DownloadJob) {
    setError(null);
    try {
      await api.openDownloadFolder(job.id);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  const jobs = useMemo(() => snapshot?.jobs ?? [], [snapshot]);
  const smoothedSpeeds = useMemo(
    () => updateSmoothedSpeeds(jobs, smoothedSpeedRef.current),
    [jobs],
  );
  const queuedOrderMap = useMemo(() => {
    const map = new Map<string, number>();
    let idx = 0;
    for (const job of jobs) {
      if (job.status === "queued") {
        map.set(job.id, idx);
        idx += 1;
      }
    }
    return map;
  }, [jobs]);
  const visibleJobs = useMemo(() => {
    switch (filter) {
      case "active":
        return jobs.filter(
          (j) => j.status === "queued" || j.status === "downloading" || j.status === "paused",
        );
      case "completed":
        return jobs.filter((j) => j.status === "completed");
      case "failed":
        return jobs.filter((j) => j.status === "failed" || j.status === "cancelled");
      default:
        return jobs;
    }
  }, [filter, jobs]);

  const activeTotal = jobs.filter(
    (j) => j.status === "queued" || j.status === "downloading",
  ).length;
  const pausedTotal = jobs.filter((j) => j.status === "paused").length;
  const failedTotal = jobs.filter((j) => j.status === "failed").length;
  const completedTotal = jobs.filter((j) => j.status === "completed").length;
  const inputClass =
    "h-9 w-full rounded-[4px] border border-white/15 bg-void px-3 text-[13px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none";

  return (
    <div className="mx-auto max-w-6xl px-6 pt-24 pb-20 sm:px-10">
      <div className="flex flex-wrap items-end justify-between gap-6 border-b border-white/[0.08] pb-6">
        <div>
          <h1 className="font-display text-[32px] font-bold tracking-tight text-ink">
            Downloads
          </h1>
          <p className="mt-1 text-[14px] text-ink-muted tabular-nums">
            {activeTotal} active • {completedTotal} completed • Disk used{" "}
            {formatBytes(snapshot?.disk_used_bytes ?? 0)}
            {snapshot?.disk_quota_bytes
              ? ` / ${formatBytes(snapshot.disk_quota_bytes)}`
              : " • Unlimited"}
            {snapshot?.settings.speed_limit_kbps
              ? ` • Limit ${formatSpeedLimit(snapshot.settings.speed_limit_kbps)}`
              : ""}
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-3">
          <div
            role="group"
            aria-label="Concurrent downloads"
            className="inline-flex rounded-[4px] border border-white/15 bg-surface p-0.5"
          >
            {[1, 2, 3, 4].map((cap) => {
              const selected = (snapshot?.settings.max_concurrent ?? 2) === cap;
              return (
                <button
                  key={cap}
                  type="button"
                  disabled={!snapshot}
                  aria-label={`Concurrency ${cap}x`}
                  aria-pressed={selected}
                  onClick={() => void handleConcurrencyChange(cap)}
                  className={`rounded-[3px] px-2.5 py-1 text-[12px] font-semibold tabular-nums transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
                    selected
                      ? "bg-brass text-void"
                      : "text-ink-muted hover:text-ink"
                  }`}
                >
                  {cap}x
                </button>
              );
            })}
          </div>

          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={!snapshot || activeTotal === 0}
            onClick={() => void runJobAction(() => api.pauseAllDownloads())}
          >
            <Pause size={14} aria-hidden="true" />
            <span>Pause All</span>
          </Button>

          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={!snapshot || pausedTotal === 0}
            onClick={() => void runJobAction(() => api.resumeAllDownloads())}
          >
            <Play size={14} aria-hidden="true" />
            <span>Resume All</span>
          </Button>

          {failedTotal > 0 ? (
            <Button
              type="button"
              variant="secondary"
              size="sm"
              disabled={!snapshot}
              onClick={() => void runJobAction(() => api.retryAllFailedDownloads())}
            >
              <RotateCcw size={14} aria-hidden="true" />
              <span>Retry Failed</span>
            </Button>
          ) : null}

          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={!snapshot}
            aria-expanded={settingsOpen}
            onClick={() => setSettingsOpen((prev) => !prev)}
          >
            <Settings2 size={14} aria-hidden="true" />
            <span>Settings &amp; Tools</span>
          </Button>

          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => void runJobAction(() => api.clearCompletedDownloads())}
          >
            <Trash2 size={14} aria-hidden="true" />
            <span>Clear Completed</span>
          </Button>
        </div>
      </div>

      {settingsOpen && snapshot ? (
        <section
          aria-label="Queue Settings and Tools"
          className="mt-6 rounded-[4px] border border-white/10 bg-surface p-5"
        >
          <div className="flex flex-wrap items-center justify-between gap-4 border-b border-white/[0.08] pb-4">
            <h2 className="font-display text-[16px] font-semibold text-ink">
              Queue Storage &amp; External Tools
            </h2>
            <div className="flex flex-wrap items-center gap-3 text-[12px]">
              <span className="inline-flex items-center gap-1.5 rounded-[4px] border border-white/10 bg-elevated px-2.5 py-1">
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    snapshot.tools.ffmpeg_available ? "bg-emerald-400" : "bg-amber-400"
                  }`}
                />
                <span className="text-ink">ffmpeg</span>
                <span className="text-ink-muted">
                  {snapshot.tools.ffmpeg_available ? "Ready" : "Not detected"}
                </span>
              </span>
              <span className="inline-flex items-center gap-1.5 rounded-[4px] border border-white/10 bg-elevated px-2.5 py-1">
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    snapshot.tools.yt_dlp_available ? "bg-emerald-400" : "bg-ink-muted"
                  }`}
                />
                <span className="text-ink">yt-dlp</span>
                <span className="text-ink-muted">
                  {snapshot.tools.yt_dlp_available ? "Ready" : "Optional"}
                </span>
              </span>
            </div>
          </div>

          <form onSubmit={(e) => void handleSaveSettings(e)} className="mt-4 space-y-4">
            <div className="grid gap-4 sm:grid-cols-[1fr_180px_220px_auto] sm:items-end">
              <label className="flex flex-col gap-1.5">
                <span className="text-[12px] font-medium text-ink-muted">Download folder</span>
                <input
                  type="text"
                  aria-label="Download folder"
                  value={dirInput}
                  onChange={(e) => {
                    settingsDirtyRef.current = true;
                    setDirInput(e.target.value);
                  }}
                  className={inputClass}
                />
              </label>

              <label className="flex flex-col gap-1.5">
                <span className="text-[12px] font-medium text-ink-muted">
                  Disk quota MB (0 unlimited)
                </span>
                <input
                  type="number"
                  min={0}
                  aria-label="Disk quota MB"
                  value={quotaInput}
                  onChange={(e) => {
                    settingsDirtyRef.current = true;
                    setQuotaInput(e.target.value);
                  }}
                  className={`${inputClass} tabular-nums`}
                />
              </label>

              <div className="flex flex-col gap-1.5">
                <span className="text-[12px] font-medium text-ink-muted">
                  Speed limit (0 unlimited)
                </span>
                <div className="flex gap-2">
                  <input
                    type="number"
                    min={0}
                    step="any"
                    aria-label="Speed limit"
                    value={speedLimitInput}
                    onChange={(e) => {
                      settingsDirtyRef.current = true;
                      setSpeedLimitInput(e.target.value);
                    }}
                    className={`${inputClass} tabular-nums`}
                  />
                  <select
                    aria-label="Speed limit unit"
                    value={speedUnit}
                    onChange={(e) => {
                      settingsDirtyRef.current = true;
                      setSpeedUnit(e.target.value as SpeedUnit);
                    }}
                    className="h-9 rounded-[4px] border border-white/15 bg-void px-2 text-[12px] text-ink focus:border-brass focus:outline-none"
                  >
                    <option value="kbps">KB/s</option>
                    <option value="mbps">MB/s</option>
                  </select>
                </div>
              </div>

              <Button type="submit" variant="primary" size="sm" disabled={savingSettings}>
                {savingSettings ? "Saving..." : "Save Settings"}
              </Button>
            </div>

            <label className="inline-flex cursor-pointer items-center gap-2.5 text-[13px] text-ink">
              <input
                type="checkbox"
                checked={autoResumeInput}
                onChange={(e) => {
                  settingsDirtyRef.current = true;
                  setAutoResumeInput(e.target.checked);
                }}
                className="h-4 w-4 rounded-[3px] border border-white/25 bg-void accent-brass"
              />
              <span>Auto-resume interrupted downloads on startup</span>
            </label>
          </form>
        </section>
      ) : null}

      <form
        onSubmit={(e) => void handleEnqueue(e)}
        className="mt-6 grid gap-3 rounded-[4px] border border-white/10 bg-surface/60 p-4 sm:grid-cols-[220px_1fr_auto]"
      >
        <input
          type="text"
          aria-label="Download title"
          placeholder="Title (e.g. Movie or S01E01)"
          value={titleInput}
          onChange={(e) => setTitleInput(e.target.value)}
          className={inputClass}
        />
        <input
          type="text"
          aria-label="Download stream URL"
          placeholder="https://... (.mp4 / .m3u8) or magnet:?xt=urn:btih:..."
          value={urlInput}
          onChange={(e) => setUrlInput(e.target.value)}
          className={inputClass}
        />
        <Button type="submit" variant="primary" size="sm" disabled={enqueuing}>
          <Download size={14} aria-hidden="true" />
          <span>{enqueuing ? "Queuing..." : "Queue Download"}</span>
        </Button>
      </form>

      {error ? (
        <div
          role="alert"
          className="mt-4 flex items-center justify-between gap-3 rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-2.5 text-[13px] text-red-300"
        >
          <span>{error}</span>
          <button
            type="button"
            aria-label="Dismiss download error"
            onClick={() => setError(null)}
            className="text-red-200 hover:text-white"
          >
            <X size={14} aria-hidden="true" />
          </button>
        </div>
      ) : null}

      <div className="mt-6 flex flex-wrap items-center gap-2">
        {(
          [
            { id: "all", label: "All" },
            { id: "active", label: "Active" },
            { id: "completed", label: "Completed" },
            { id: "failed", label: "Failed" },
          ] as const
        ).map((tab) => (
          <button
            key={tab.id}
            type="button"
            onClick={() => setFilter(tab.id)}
            className={`rounded-[4px] px-3 py-1 text-[12px] font-medium transition-colors ${
              filter === tab.id
                ? "bg-brass text-void"
                : "border border-white/10 bg-surface text-ink-muted hover:text-ink"
            }`}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {loading ? (
        <p className="mt-8 text-[14px] text-ink-muted">Loading download queue...</p>
      ) : visibleJobs.length === 0 ? (
        <div className="mt-8 rounded-[4px] border border-white/[0.08] bg-surface/40 px-6 py-12 text-center">
          <p className="font-display text-[16px] font-semibold text-ink">No downloads here yet</p>
          <p className="mt-1 text-[13px] text-ink-muted">
            Paste a direct HTTP/HLS URL above, or pick Download from any title or season episode list.
          </p>
        </div>
      ) : (
        <div className="mt-4 divide-y divide-white/[0.08] border-y border-white/[0.08]">
          {visibleJobs.map((job) => {
            const pct = progressPercent(job);
            const displaySpeed =
              job.status === "downloading" ? smoothedSpeeds.get(job.id) ?? (job.speed_bps ?? 0) : 0;
            const etaLabel = formatEta(estimateEtaSeconds(job, displaySpeed));
            const queuedIndex = queuedOrderMap.get(job.id);
            const episodeTag =
              job.season && job.episode
                ? `S${String(job.season).padStart(2, "0")}E${String(job.episode).padStart(2, "0")}`
                : null;
            return (
              <div
                key={job.id}
                data-download-row={job.id}
                className="flex flex-col gap-3 py-4 sm:flex-row sm:items-center sm:justify-between"
              >
                <div className="min-w-0 flex-1 space-y-1.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="truncate font-display text-[15px] font-semibold text-ink">
                      {job.title}
                    </span>
                    {episodeTag ? (
                      <span className="rounded-[4px] border border-white/15 bg-elevated px-1.5 py-0.5 text-[11px] font-medium text-ink tabular-nums">
                        {episodeTag}
                      </span>
                    ) : null}
                    <span className="rounded-[4px] border border-white/10 bg-surface px-1.5 py-0.5 text-[11px] uppercase text-ink-muted">
                      {job.kind}
                    </span>
                    <span
                      className={`rounded-[4px] border px-2 py-0.5 text-[11px] font-medium capitalize ${statusBadgeStyle(
                        job.status,
                      )}`}
                    >
                      {job.status}
                    </span>
                  </div>

                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/10">
                    <div
                      className={`h-full transition-all duration-200 ${
                        job.status === "completed" ? "bg-emerald-400" : "bg-brass"
                      }`}
                      style={{ width: `${pct}%` }}
                    />
                  </div>

                  <div className="flex flex-wrap items-center gap-3 text-[12px] text-ink-muted tabular-nums">
                    <span>{pct}%</span>
                    <span>
                      {formatBytes(job.bytes_downloaded)}
                      {job.total_bytes ? ` / ${formatBytes(job.total_bytes)}` : ""}
                    </span>
                    {job.segments_total ? (
                      <span>
                        {job.segments_done}/{job.segments_total} segments
                      </span>
                    ) : null}
                    {job.kind === "magnet" && job.peers ? (
                      <span>{job.peers} peers</span>
                    ) : null}
                    {job.status === "downloading" && displaySpeed > 0 ? (
                      <span>
                        {formatBytes(displaySpeed)}/s{etaLabel ? ` • ETA ${etaLabel}` : ""}
                      </span>
                    ) : null}
                    {job.retries > 0 ? <span>{job.retries} retries</span> : null}
                  </div>

                  {job.error_message ? (
                    <p className="text-[12px] text-red-300">{job.error_message}</p>
                  ) : null}
                </div>

                <div className="flex shrink-0 flex-wrap items-center gap-2">
                  {job.status === "queued" && queuedIndex !== undefined && queuedIndex > 0 ? (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      onClick={() => void runJobAction(() => api.moveDownloadToTop(job.id))}
                    >
                      <ArrowUpToLine size={13} aria-hidden="true" />
                      <span>Move to Top</span>
                    </Button>
                  ) : null}
                  {job.status === "queued" || job.status === "downloading" ? (
                    <>
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        onClick={() => void runJobAction(() => api.pauseDownload(job.id))}
                      >
                        <Pause size={13} aria-hidden="true" />
                        <span>Pause</span>
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        onClick={() => void runJobAction(() => api.cancelDownload(job.id))}
                      >
                        <X size={13} aria-hidden="true" />
                        <span>Cancel</span>
                      </Button>
                    </>
                  ) : null}

                  {job.status === "paused" ? (
                    <>
                      <Button
                        type="button"
                        variant="primary"
                        size="sm"
                        onClick={() => void runJobAction(() => api.resumeDownload(job.id))}
                      >
                        <Play size={13} aria-hidden="true" />
                        <span>Resume</span>
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        onClick={() => void runJobAction(() => api.cancelDownload(job.id))}
                      >
                        <X size={13} aria-hidden="true" />
                        <span>Cancel</span>
                      </Button>
                    </>
                  ) : null}

                  {job.status === "failed" || job.status === "cancelled" ? (
                    <>
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        onClick={() => void runJobAction(() => api.retryDownload(job.id))}
                      >
                        <RotateCcw size={13} aria-hidden="true" />
                        <span>Retry</span>
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        onClick={() => void runJobAction(() => api.removeDownload(job.id, true))}
                      >
                        <Trash2 size={13} aria-hidden="true" />
                        <span>Remove</span>
                      </Button>
                    </>
                  ) : null}

                  {job.status === "completed" ? (
                    <>
                      <Button
                        type="button"
                        variant="primary"
                        size="sm"
                        onClick={() => void handlePlayOffline(job)}
                      >
                        <CheckCircle2 size={13} aria-hidden="true" />
                        <span>Play Offline</span>
                      </Button>
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        onClick={() => void handleOpenFolder(job)}
                      >
                        <FolderOpen size={13} aria-hidden="true" />
                        <span>Open Folder</span>
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        onClick={() => void runJobAction(() => api.removeDownload(job.id, true))}
                      >
                        <Trash2 size={13} aria-hidden="true" />
                        <span>Remove</span>
                      </Button>
                    </>
                  ) : null}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {offlineSession ? (
        <ErrorBoundary
          variant="modal"
          title="Video player encountered an error"
          description="Playback stopped unexpectedly. Close the player to return to Downloads, retry playback, or export diagnostic logs."
          resetLabel="Close Player"
          retryLabel="Try Again"
          resetKeys={[offlineSession.streamUrl]}
          onReset={() => {
            setOfflineSession(null);
            onPlaybackClosed?.();
          }}
        >
          <Suspense
            fallback={
              <div className="fixed inset-0 z-[9999] grid place-items-center bg-black text-[14px] text-ink-muted">
                Loading cinema player...
              </div>
            }
          >
            <VideoPlayerModal
              key={offlineSession.streamUrl}
              session={offlineSession}
              externalPlayers={externalPlayers}
              onClose={() => {
                setOfflineSession(null);
                onPlaybackClosed?.();
              }}
            />
          </Suspense>
        </ErrorBoundary>
      ) : null}
    </div>
  );
}
