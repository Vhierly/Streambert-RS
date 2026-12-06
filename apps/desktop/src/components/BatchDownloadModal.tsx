import { useEffect, useState } from "react";
import { Download, Loader2 } from "lucide-react";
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
  const [resolving, setResolving] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    const nextSelected: Record<number, boolean> = {};
    for (const ep of episodes) {
      nextSelected[ep.episode_number] = true;
    }
    setSelectedMap(nextSelected);
    setUrlMap({});
    setFileIdxMap({});
    setFeedback(null);
    setError(null);
  }, [open, episodes]);

  function selectAll(checked: boolean) {
    const next: Record<number, boolean> = {};
    for (const ep of episodes) {
      next[ep.episode_number] = checked;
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

    setResolving(true);
    setError(null);
    setFeedback(null);
    let resolvedCount = 0;

    try {
      const nextUrls: Record<number, string> = { ...urlMap };
      const nextFileIdx: Record<number, number | null> = { ...fileIdxMap };
      for (const ep of targets) {
        const streams = await api.fetchStremioStreams(
          "Tv",
          imdbId,
          seasonNumber,
          ep.episode_number,
        );
        const picked = streams.find((s) => Boolean(s.url) || Boolean(s.magnet_uri));
        const source = picked?.url ?? picked?.magnet_uri;
        if (source) {
          nextUrls[ep.episode_number] = source;
          nextFileIdx[ep.episode_number] = picked?.file_idx ?? null;
          resolvedCount += 1;
        }
      }
      setUrlMap(nextUrls);
      setFileIdxMap(nextFileIdx);
      setFeedback(
        resolvedCount > 0
          ? `Resolved ${resolvedCount} of ${targets.length} episode stream URLs.`
          : "No HTTP, HLS, or magnet addon sources returned for selected episodes.",
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setResolving(false);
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
      <DialogContent aria-label="Batch Download Season" className="max-w-3xl">
        <div className="space-y-1">
          <DialogTitle>
            Batch Download Season {seasonNumber} — {showTitle}
          </DialogTitle>
          <DialogDescription>
            Select episodes and resolve addon streams or paste direct HTTP/HLS URLs to queue offline.
          </DialogDescription>
        </div>

        <div className="mt-4 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Button type="button" variant="secondary" size="sm" onClick={() => selectAll(true)}>
              Select All
            </Button>
            <Button type="button" variant="ghost" size="sm" onClick={() => selectAll(false)}>
              Clear
            </Button>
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

        <div className="mt-4 max-h-80 divide-y divide-white/[0.08] overflow-y-auto border-y border-white/[0.08]">
          {episodes.map((ep) => {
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
