import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, ChevronLeft, ChevronRight, Download, Loader2, Search, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { api } from "@/lib/ipc";
import type { TvEpisode } from "@/types/catalog";
import type { EnqueueDownloadRequest } from "@/types/downloads";

interface BatchDownloadModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  showTitle: string;
  tmdbId: number;
  imdbId: string | null;
  posterPath: string | null;
  seasonNumber: number;
  episodes: TvEpisode[];
  onQueued?: (count: number) => void;
}

const BATCH_PAGE_SIZE = 50;
const MAX_BATCH_FILTER_RESULTS = 100;

export function BatchDownloadModal({
  open,
  onOpenChange,
  showTitle,
  tmdbId,
  imdbId,
  posterPath,
  seasonNumber,
  episodes,
  onQueued,
}: BatchDownloadModalProps) {
  const [selectedMap, setSelectedMap] = useState<Record<number, boolean>>({});
  const [urlMap, setUrlMap] = useState<Record<number, string>>({});
  const [fileIdxMap, setFileIdxMap] = useState<Record<number, number | null>>({});
  const [filterQuery, setFilterQuery] = useState("");
  const [pageIdx, setPageIdx] = useState(0);
  const [resolving, setResolving] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const openRef = useRef(open);
  openRef.current = open;
  const resolveSessionRef = useRef(0);

  const chunks = useMemo(() => {
    const out: Array<{ index: number; label: string; start: number; end: number }> = [];
    for (let i = 0; i < episodes.length; i += BATCH_PAGE_SIZE) {
      const end = Math.min(episodes.length, i + BATCH_PAGE_SIZE);
      const firstNum = episodes[i]?.episode_number ?? i + 1;
      const lastNum = episodes[end - 1]?.episode_number ?? end;
      out.push({ index: out.length, label: `${firstNum}-${lastNum}`, start: i, end });
    }
    return out;
  }, [episodes]);

  const safePageIdx = Math.min(pageIdx, Math.max(0, chunks.length - 1));

  const visibleEpisodes = useMemo(() => {
    const q = filterQuery.trim().toLowerCase();
    if (q) {
      return episodes
        .filter(
          (ep) =>
            String(ep.episode_number).includes(q) || ep.name.toLowerCase().includes(q),
        )
        .slice(0, MAX_BATCH_FILTER_RESULTS);
    }
    if (episodes.length > BATCH_PAGE_SIZE && chunks[safePageIdx]) {
      const ch = chunks[safePageIdx];
      return episodes.slice(ch.start, ch.end);
    }
    return episodes;
  }, [episodes, filterQuery, chunks, safePageIdx]);

  const selectedCount = useMemo(
    () => Object.values(selectedMap).filter(Boolean).length,
    [selectedMap],
  );

  useEffect(() => {
    if (!open) {
      resolveSessionRef.current += 1;
      setResolving(false);
      return;
    }
    const initialTargets =
      episodes.length > BATCH_PAGE_SIZE ? episodes.slice(0, BATCH_PAGE_SIZE) : episodes;
    const nextSelected: Record<number, boolean> = {};
    for (const ep of initialTargets) {
      nextSelected[ep.episode_number] = true;
    }
    setSelectedMap(nextSelected);
    setUrlMap({});
    setFileIdxMap({});
    setFilterQuery("");
    setPageIdx(0);
    setFeedback(null);
    setError(null);
  }, [open, episodes]);

  function selectAll(checked: boolean) {
    if (!checked) {
      setSelectedMap({});
      return;
    }
    if (episodes.length > BATCH_PAGE_SIZE) {
      setSelectedMap((prev) => {
        const next = { ...prev };
        for (const ep of visibleEpisodes) {
          next[ep.episode_number] = true;
        }
        return next;
      });
      return;
    }
    const next: Record<number, boolean> = {};
    for (const ep of episodes) {
      next[ep.episode_number] = true;
    }
    setSelectedMap(next);
  }

  async function handleResolveAddonStreams() {
    if (!imdbId) {
      setError("No IMDb ID is attached to this title. Paste direct HTTP/HLS URLs below.");
      return;
    }
    const targets = episodes.filter((ep) => selectedMap[ep.episode_number]);
    if (targets.length === 0) {
      setError("Select at least one episode first.");
      return;
    }

    const sessionToken = ++resolveSessionRef.current;
    setResolving(true);
    setError(null);
    setFeedback(null);
    let resolvedCount = 0;

    try {
      const nextUrls: Record<number, string> = { ...urlMap };
      const nextFileIdx: Record<number, number | null> = { ...fileIdxMap };
      for (const ep of targets) {
        if (!openRef.current || resolveSessionRef.current !== sessionToken) {
          return;
        }
        const streams = await api.fetchStremioStreams(
          "Tv",
          imdbId,
          seasonNumber,
          ep.episode_number,
        );
        if (!openRef.current || resolveSessionRef.current !== sessionToken) {
          return;
        }
        const picked = streams.find((s) => Boolean(s.url) || Boolean(s.magnet_uri));
        const source = picked?.url ?? picked?.magnet_uri;
        if (source) {
          nextUrls[ep.episode_number] = source;
          nextFileIdx[ep.episode_number] = picked?.file_idx ?? null;
          resolvedCount += 1;
        }
      }
      if (!openRef.current || resolveSessionRef.current !== sessionToken) {
        return;
      }
      setUrlMap(nextUrls);
      setFileIdxMap(nextFileIdx);
      setFeedback(
        resolvedCount > 0
          ? `Resolved ${resolvedCount} of ${targets.length} episode stream URLs.`
          : "No HTTP, HLS, or magnet addon sources returned for selected episodes.",
      );
    } catch (err) {
      if (openRef.current && resolveSessionRef.current === sessionToken) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (openRef.current && resolveSessionRef.current === sessionToken) {
        setResolving(false);
      }
    }
  }

  async function handleQueueSelected() {
    const reqs: EnqueueDownloadRequest[] = [];
    for (const ep of episodes) {
      if (!selectedMap[ep.episode_number]) {
        continue;
      }
      const url = (urlMap[ep.episode_number] ?? "").trim();
      if (!url) {
        continue;
      }
      const sTag = String(seasonNumber).padStart(2, "0");
      const eTag = String(ep.episode_number).padStart(2, "0");
      reqs.push({
        title: `${showTitle} S${sTag}E${eTag} - ${ep.name}`,
        url,
        media_kind: "Tv",
        tmdb_id: tmdbId,
        season: seasonNumber,
        episode: ep.episode_number,
        file_idx: fileIdxMap[ep.episode_number] ?? null,
        poster_path: posterPath,
      });
    }

    if (reqs.length === 0) {
      setError("Provide at least one direct HTTP or HLS (.m3u8) URL for a checked episode.");
      return;
    }

    setSubmitting(true);
    setError(null);
    try {
      const created = await api.enqueueBatchDownloads(reqs);
      onQueued?.(created.length);
      onOpenChange(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        aria-label="Batch Download Season"
        className="flex max-h-[86vh] max-w-3xl flex-col overflow-hidden"
      >
        <div className="flex items-start justify-between gap-4">
          <div className="min-w-0 space-y-1">
            <DialogTitle>
              Batch Download Season {seasonNumber} — {showTitle}
            </DialogTitle>
            <DialogDescription>
              Select episodes and resolve addon streams or paste direct HTTP/HLS URLs to queue offline.
            </DialogDescription>
          </div>
          <button
            type="button"
            aria-label="Close batch download"
            onClick={() => onOpenChange(false)}
            className="shrink-0 rounded-[4px] p-1 text-ink-muted transition-colors duration-150 hover:bg-white/[0.06] hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass"
          >
            <X size={18} aria-hidden="true" />
          </button>
        </div>

        <div className="mt-4 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Button type="button" variant="secondary" size="sm" onClick={() => selectAll(true)}>
              {episodes.length > BATCH_PAGE_SIZE ? "Select Range" : "Select All"}
            </Button>
            <Button type="button" variant="ghost" size="sm" onClick={() => selectAll(false)}>
              Clear
            </Button>
            {episodes.length > BATCH_PAGE_SIZE ? (
              <span className="text-[12px] text-ink-muted tabular-nums">
                {selectedCount} selected
              </span>
            ) : null}
          </div>

          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={resolving || !imdbId}
            onClick={() => void handleResolveAddonStreams()}
          >
            {resolving ? (
              <Loader2 size={14} className="animate-spin" aria-hidden="true" />
            ) : (
              <Download size={14} aria-hidden="true" />
            )}
            <span>{resolving ? "Resolving streams..." : "Resolve Addon Streams"}</span>
          </Button>
        </div>

        {feedback ? (
          <p className="mt-3 text-[13px] text-brass">{feedback}</p>
        ) : null}
        {error ? (
          <div
            role="alert"
            className="mt-3 rounded-[4px] border border-red-400/25 bg-red-500/10 px-3 py-2 text-[13px] text-red-300"
          >
            {error}
          </div>
        ) : null}

        {episodes.length > BATCH_PAGE_SIZE ? (
          <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
            <div className="relative w-full sm:max-w-[220px]">
              <Search
                size={13}
                aria-hidden="true"
                className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-ink-muted"
              />
              <input
                type="search"
                aria-label="Filter batch episodes"
                value={filterQuery}
                onChange={(e) => setFilterQuery(e.target.value)}
                placeholder="Filter episode # or title..."
                className="h-8 w-full rounded-[4px] border border-white/15 bg-void pr-2.5 pl-8 text-[12px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
              />
            </div>

            {chunks.length > 1 && !filterQuery.trim() ? (
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  aria-label="Previous batch episode range"
                  disabled={safePageIdx <= 0}
                  onClick={() => setPageIdx((prev) => Math.max(0, prev - 1))}
                  className="inline-flex h-8 w-8 items-center justify-center rounded-[4px] border border-white/15 bg-void text-ink hover:border-white/30 disabled:cursor-not-allowed disabled:opacity-40"
                >
                  <ChevronLeft size={14} aria-hidden="true" />
                </button>
                <div className="relative">
                  <select
                    aria-label="Batch episode range"
                    value={safePageIdx}
                    onChange={(e) => setPageIdx(Number(e.target.value))}
                    className="h-8 appearance-none rounded-[4px] border border-white/15 bg-void pr-7 pl-2.5 text-[12px] font-medium text-ink tabular-nums focus:border-brass focus:outline-none"
                  >
                    {chunks.map((ch) => (
                      <option key={ch.index} value={ch.index}>
                        Ep {ch.label}
                      </option>
                    ))}
                  </select>
                  <ChevronDown
                    size={13}
                    aria-hidden="true"
                    className="pointer-events-none absolute top-1/2 right-2 -translate-y-1/2 text-ink-muted"
                  />
                </div>
                <button
                  type="button"
                  aria-label="Next batch episode range"
                  disabled={safePageIdx >= chunks.length - 1}
                  onClick={() =>
                    setPageIdx((prev) => Math.min(chunks.length - 1, prev + 1))
                  }
                  className="inline-flex h-8 w-8 items-center justify-center rounded-[4px] border border-white/15 bg-void text-ink hover:border-white/30 disabled:cursor-not-allowed disabled:opacity-40"
                >
                  <ChevronRight size={14} aria-hidden="true" />
                </button>
              </div>
            ) : null}
          </div>
        ) : null}

        <div className="cinema-scroll mt-4 min-h-0 flex-1 divide-y divide-white/[0.08] overflow-y-auto border-y border-white/[0.08]">
          {visibleEpisodes.map((ep) => {
            const checked = Boolean(selectedMap[ep.episode_number]);
            return (
              <div
                key={ep.id}
                className="grid items-center gap-3 py-2.5 sm:grid-cols-[auto_180px_1fr]"
              >
                <input
                  type="checkbox"
                  aria-label={`Select episode ${ep.episode_number}`}
                  checked={checked}
                  onChange={(e) =>
                    setSelectedMap((prev) => ({
                      ...prev,
                      [ep.episode_number]: e.target.checked,
                    }))
                  }
                  className="h-4 w-4 accent-[#e1b866]"
                />
                <span className="truncate text-[13px] font-medium text-ink">
                  E{String(ep.episode_number).padStart(2, "0")} • {ep.name}
                </span>
                <input
                  type="text"
                  aria-label={`URL for episode ${ep.episode_number}`}
                  placeholder="https://... or magnet:?xt=urn:btih:..."
                  value={urlMap[ep.episode_number] ?? ""}
                  onChange={(e) =>
                    setUrlMap((prev) => ({
                      ...prev,
                      [ep.episode_number]: e.target.value,
                    }))
                  }
                  className="h-8 w-full rounded-[4px] border border-white/15 bg-void px-2.5 text-[12px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
                />
              </div>
            );
          })}
        </div>

        <div className="mt-4 flex justify-end gap-2">
          <Button type="button" variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            type="button"
            variant="primary"
            size="sm"
            disabled={submitting}
            onClick={() => void handleQueueSelected()}
          >
            <Download size={14} aria-hidden="true" />
            <span>{submitting ? "Queuing..." : "Queue Selected"}</span>
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
