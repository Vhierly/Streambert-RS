import { useEffect, useRef, useState } from "react";
import { Check, Copy, Download, ExternalLink, FileVideo, Link2, Play, Plus, Puzzle, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { buildPlaybackDiscordActivity } from "@/lib/discord";
import { api } from "@/lib/ipc";
import type { MediaKind } from "@/types/catalog";
import type {
  ExternalPlayerInfo,
  PlaybackSession,
  ResolvedStream,
  StremioAddon,
} from "@/types/player";

const STREAM_PAGE_SIZE = 25;

interface StreamSourceModalProps {
  open: boolean;
  onOpenChange: (next: boolean) => void;
  title: string;
  subtitleLabel?: string;
  mediaKind: MediaKind;
  tmdbId: number;
  season?: number;
  episode?: number;
  isAnime?: boolean;
  imdbId?: string | null;
  malId?: number | null;
  anilistId?: number | null;
  totalEpisodes?: number | null;
  posterPath?: string | null;
  backdropPath?: string | null;
  episodeName?: string | null;
  durationHintSecs?: number | null;
  externalPlayers: ExternalPlayerInfo[];
  onPlayStream: (session: PlaybackSession) => void;
  onDownloadQueued?: () => void;
}

export function StreamSourceModal({
  open,
  onOpenChange,
  title,
  subtitleLabel,
  mediaKind,
  tmdbId,
  season,
  episode,
  isAnime,
  imdbId,
  malId,
  anilistId,
  totalEpisodes,
  posterPath,
  backdropPath,
  episodeName,
  durationHintSecs,
  externalPlayers,
  onPlayStream,
  onDownloadQueued,
}: StreamSourceModalProps) {
  const [tab, setTab] = useState("stremio");
  const [addons, setAddons] = useState<StremioAddon[]>([]);
  const [streams, setStreams] = useState<ResolvedStream[]>([]);
  const [visibleStreamCount, setVisibleStreamCount] = useState(STREAM_PAGE_SIZE);
  const [loadingStreams, setLoadingStreams] = useState(false);
  const [addonUrlInput, setAddonUrlInput] = useState("");
  const [addonError, setAddonError] = useState<string | null>(null);
  const [addingAddon, setAddingAddon] = useState(false);

  const [directUrl, setDirectUrl] = useState("");
  const [directReferer, setDirectReferer] = useState("");
  const [localFilePath, setLocalFilePath] = useState("");
  const [sourceError, setSourceError] = useState<string | null>(null);
  const [busyLocal, setBusyLocal] = useState(false);
  const [enqueuing, setEnqueuing] = useState(false);
  const [resolvingMagnetId, setResolvingMagnetId] = useState<string | null>(null);
  const [copiedMagnetId, setCopiedMagnetId] = useState<string | null>(null);
  const [queuedNotice, setQueuedNotice] = useState<string | null>(null);
  const openRef = useRef(open);
  openRef.current = open;
  const reqIdRef = useRef(0);
  const enqueueRef = useRef(false);
  const enqueueTokenRef = useRef(0);
  const copiedTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      openRef.current = false;
      reqIdRef.current += 1;
      if (copiedTimerRef.current !== null) {
        window.clearTimeout(copiedTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (!open) {
      reqIdRef.current += 1;
      enqueueTokenRef.current += 1;
      enqueueRef.current = false;
      setEnqueuing(false);
      setLoadingStreams(false);
      setResolvingMagnetId(null);
      setBusyLocal(false);
      setAddingAddon(false);
      setVisibleStreamCount(STREAM_PAGE_SIZE);
      return;
    }
    let active = true;
    const reqId = ++reqIdRef.current;
    setAddonError(null);
    setSourceError(null);
    setQueuedNotice(null);
    setLoadingStreams(false);
    setStreams([]);
    setVisibleStreamCount(STREAM_PAGE_SIZE);

    async function load() {
      const list = await api.listStremioAddons().catch(() => []);
      if (!active || reqId !== reqIdRef.current) {
        return;
      }
      setAddons(list);
      if (!imdbId || list.filter((a) => a.enabled).length === 0) {
        setStreams([]);
        return;
      }
      setLoadingStreams(true);
      try {
        const resolved = await api.fetchStremioStreams(mediaKind, imdbId, season, episode);
        if (active && reqId === reqIdRef.current) {
          setStreams(resolved);
          setVisibleStreamCount(STREAM_PAGE_SIZE);
        }
      } catch (err) {
        if (active && reqId === reqIdRef.current) {
          setAddonError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        if (active && reqId === reqIdRef.current) {
          setLoadingStreams(false);
        }
      }
    }

    void load();
    return () => {
      active = false;
    };
  }, [open, mediaKind, imdbId, season, episode]);

  async function handleQuickAddAddon(event: React.FormEvent) {
    event.preventDefault();
    if (!addonUrlInput.trim()) {
      return;
    }
    const reqId = ++reqIdRef.current;
    setAddingAddon(true);
    setAddonError(null);
    try {
      const next = await api.addStremioAddon(addonUrlInput.trim());
      if (!openRef.current || reqId !== reqIdRef.current) {
        return;
      }
      setAddons(next);
      setAddonUrlInput("");
      if (imdbId) {
        setLoadingStreams(true);
        const resolved = await api.fetchStremioStreams(mediaKind, imdbId, season, episode);
        if (openRef.current && reqId === reqIdRef.current) {
          setStreams(resolved);
          setVisibleStreamCount(STREAM_PAGE_SIZE);
        }
      }
    } catch (err) {
      if (openRef.current && reqId === reqIdRef.current) {
        setAddonError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (openRef.current && reqId === reqIdRef.current) {
        setAddingAddon(false);
        setLoadingStreams(false);
      }
    }
  }

  function notifyExternalPlaybackDiscord(playerName: string) {
    void api
      .updateDiscordActivity(
        buildPlaybackDiscordActivity({
          title,
          subtitleLabel,
          mediaKind,
          season,
          episode,
          episodeName,
          posterPath,
          externalPlayerName: playerName,
        }),
      )
      .catch(() => {});
  }

  function handlePlayResolved(stream: ResolvedStream) {
    if (!stream.url) {
      return;
    }
    onOpenChange(false);
    onPlayStream({
      title,
      subtitleLabel: subtitleLabel ?? `${stream.addon_name} • ${stream.quality}`,
      streamUrl: stream.url,
      isHls: stream.is_hls || stream.url.toLowerCase().includes(".m3u8"),
      mediaKind,
      tmdbId,
      season,
      episode,
      isAnime,
      imdbId,
      malId,
      anilistId,
      totalEpisodes,
      posterPath,
      backdropPath,
      episodeName,
      durationHintSecs,
      referer: stream.headers?.Referer ?? stream.headers?.referer ?? null,
    });
  }

  async function handlePlayMagnet(stream: ResolvedStream) {
    if (!stream.magnet_uri) {
      return;
    }
    const reqId = ++reqIdRef.current;
    setAddonError(null);
    setResolvingMagnetId(stream.id);
    try {
      const info = await api.startMagnetStream(stream.magnet_uri, stream.file_idx ?? null);
      if (!openRef.current || reqId !== reqIdRef.current) {
        void api.stopMagnetStream(info.token).catch(() => {});
        return;
      }
      onOpenChange(false);
      onPlayStream({
        title,
        subtitleLabel: `${stream.addon_name} • ${stream.quality} • ${info.file_name}`,
        streamUrl: info.stream_url,
        isHls: false,
        mediaKind,
        tmdbId,
        season,
        episode,
        isAnime,
        imdbId,
        malId,
        anilistId,
        totalEpisodes,
        posterPath,
        backdropPath,
        episodeName,
        durationHintSecs: info.duration_secs || durationHintSecs,
        magnetToken: info.token,
        remuxUrl: info.remux_url ?? null,
        remuxToken: info.token,
        needsAudioRemux: info.needs_audio_remux ?? false,
        needsVideoTranscode: info.needs_video_transcode ?? false,
        audioTracks: info.audio_tracks ?? [],
        embeddedSubs: info.embedded_subs ?? [],
      });
    } catch (err) {
      if (openRef.current && reqId === reqIdRef.current) {
        setAddonError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (openRef.current && reqId === reqIdRef.current) {
        setResolvingMagnetId(null);
      }
    }
  }

  async function handleExternalMagnet(stream: ResolvedStream, player: ExternalPlayerInfo) {
    if (!stream.magnet_uri) {
      return;
    }
    const reqId = ++reqIdRef.current;
    setAddonError(null);
    setResolvingMagnetId(stream.id);
    try {
      const info = await api.startMagnetStream(stream.magnet_uri, stream.file_idx ?? null);
      if (!openRef.current || reqId !== reqIdRef.current) {
        void api.stopMagnetStream(info.token).catch(() => {});
        return;
      }
      try {
        await api.launchExternalPlayer(player.kind, info.stream_url, 0, title, null);
      } catch (err) {
        void api.stopMagnetStream(info.token).catch(() => {});
        throw err;
      }
      notifyExternalPlaybackDiscord(player.name);
    } catch (err) {
      if (openRef.current && reqId === reqIdRef.current) {
        setAddonError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (openRef.current && reqId === reqIdRef.current) {
        setResolvingMagnetId(null);
      }
    }
  }

  async function handleCopyMagnet(stream: ResolvedStream) {
    if (!stream.magnet_uri) {
      return;
    }
    try {
      await navigator.clipboard?.writeText?.(stream.magnet_uri);
      setCopiedMagnetId(stream.id);
      if (copiedTimerRef.current !== null) {
        window.clearTimeout(copiedTimerRef.current);
      }
      copiedTimerRef.current = window.setTimeout(() => {
        copiedTimerRef.current = null;
        setCopiedMagnetId(null);
      }, 2000);
    } catch {
      // Ignore clipboard unavailability in headless tests.
    }
  }

  async function handleEnqueueStream(
    streamTitle: string,
    streamUrl: string,
    referer: string | null,
    isAddon: boolean,
    fileIdx?: number | null,
  ) {
    if (enqueueRef.current) {
      return;
    }
    enqueueRef.current = true;
    setEnqueuing(true);
    const token = ++enqueueTokenRef.current;
    if (isAddon) {
      setAddonError(null);
    } else {
      setSourceError(null);
    }
    setQueuedNotice(null);
    try {
      await api.enqueueDownload({
        title: streamTitle,
        url: streamUrl,
        referer,
        media_kind: mediaKind,
        tmdb_id: tmdbId,
        season,
        episode,
        file_idx: fileIdx ?? null,
        poster_path: posterPath,
      });
      if (token === enqueueTokenRef.current) {
        setQueuedNotice(`Queued in Downloads: ${streamTitle}`);
      }
      onDownloadQueued?.();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (token === enqueueTokenRef.current) {
        if (isAddon) {
          setAddonError(msg);
        } else {
          setSourceError(msg);
        }
      }
    } finally {
      if (token === enqueueTokenRef.current) {
        enqueueRef.current = false;
        setEnqueuing(false);
      }
    }
  }

  async function handleDownloadDirectUrl() {
    const trimmed = directUrl.trim();
    if (!trimmed) {
      setSourceError("Enter an HLS (.m3u8) or direct video (.mp4 / .webm) URL.");
      return;
    }
    if (!trimmed.startsWith("https://") && !trimmed.startsWith("http://")) {
      setSourceError("Stream URL must start with https:// or http://.");
      return;
    }
    await handleEnqueueStream(
      subtitleLabel ? `${title} - ${subtitleLabel}` : title,
      trimmed,
      directReferer.trim() || null,
      false,
    );
  }

  function handlePlayDirectUrl(event: React.FormEvent) {
    event.preventDefault();
    const trimmed = directUrl.trim();
    if (!trimmed) {
      setSourceError("Enter an HLS (.m3u8) or direct video (.mp4 / .webm) URL.");
      return;
    }
    if (!trimmed.startsWith("https://") && !trimmed.startsWith("http://")) {
      setSourceError("Stream URL must start with https:// or http://.");
      return;
    }
    setSourceError(null);
    onOpenChange(false);
    onPlayStream({
      title,
      subtitleLabel,
      streamUrl: trimmed,
      isHls: trimmed.toLowerCase().includes(".m3u8"),
      mediaKind,
      tmdbId,
      season,
      episode,
      isAnime,
      imdbId,
      malId,
      anilistId,
      totalEpisodes,
      posterPath,
      backdropPath,
      episodeName,
      durationHintSecs,
      referer: directReferer.trim() || null,
    });
  }

  async function handlePlayLocalPath(event: React.FormEvent) {
    event.preventDefault();
    const trimmed = localFilePath.trim();
    if (!trimmed) {
      setSourceError("Select a file or paste a local media file path.");
      return;
    }
    const reqId = ++reqIdRef.current;
    setBusyLocal(true);
    setSourceError(null);
    try {
      const registered = await api.registerLocalMedia(trimmed);
      if (!openRef.current || reqId !== reqIdRef.current) {
        return;
      }
      onOpenChange(false);
      onPlayStream({
        title,
        subtitleLabel: subtitleLabel ?? registered.file_name,
        streamUrl: registered.url,
        isHls: registered.file_name.toLowerCase().endsWith(".m3u8"),
        mediaKind,
        tmdbId,
        season,
        episode,
        isAnime,
        imdbId,
        malId,
        anilistId,
        totalEpisodes,
        posterPath,
        backdropPath,
        episodeName,
        durationHintSecs: registered.duration_secs || durationHintSecs,
        remuxUrl: registered.remux_url ?? null,
        remuxToken: registered.token,
        needsAudioRemux: registered.needs_audio_remux ?? false,
        needsVideoTranscode: registered.needs_video_transcode ?? false,
        audioTracks: registered.audio_tracks ?? [],
        embeddedSubs: registered.embedded_subs ?? [],
      });
    } catch (err) {
      if (openRef.current && reqId === reqIdRef.current) {
        setSourceError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (openRef.current && reqId === reqIdRef.current) {
        setBusyLocal(false);
      }
    }
  }

  function handleLocalFilePick(event: React.ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) {
      return;
    }
    const blobUrl = URL.createObjectURL(file);
    onOpenChange(false);
    onPlayStream({
      title,
      subtitleLabel: subtitleLabel ?? file.name,
      streamUrl: blobUrl,
      isHls: file.name.toLowerCase().endsWith(".m3u8"),
      mediaKind,
      tmdbId,
      season,
      episode,
      isAnime,
      imdbId,
      malId,
      anilistId,
      totalEpisodes,
      posterPath,
      backdropPath,
      episodeName,
      durationHintSecs,
    });
    event.target.value = "";
  }

  const inputClass =
    "h-10 w-full rounded-[4px] border border-white/10 bg-surface px-3 text-[14px] text-ink placeholder:text-ink-dim focus:border-brass focus:outline-none";

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent aria-label="Choose stream source" className="cinema-scroll max-h-[88vh] max-w-2xl overflow-y-auto">
        <div className="flex items-start justify-between gap-4">
          <div>
            <DialogTitle>{title}</DialogTitle>
            <p className="mt-1 text-[13px] text-ink-muted">
              {subtitleLabel ? `${subtitleLabel} — ` : ""}
              Select a configured Stremio addon stream, direct video URL, or local file.
            </p>
          </div>
          <button
            type="button"
            aria-label="Close source picker"
            onClick={() => onOpenChange(false)}
            className="rounded-[4px] p-1 text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            <X size={18} aria-hidden="true" />
          </button>
        </div>

        <Tabs value={tab} onValueChange={setTab} className="mt-5">
          <TabsList variant="underline" aria-label="Playback source modes">
            <TabsTrigger value="stremio" variant="underline">
              <Puzzle size={14} className="mr-1.5" aria-hidden="true" />
              Stremio Addons
            </TabsTrigger>
            <TabsTrigger value="direct" variant="underline">
              <Link2 size={14} className="mr-1.5" aria-hidden="true" />
              Direct URL
            </TabsTrigger>
            <TabsTrigger value="local" variant="underline">
              <FileVideo size={14} className="mr-1.5" aria-hidden="true" />
              Local File
            </TabsTrigger>
          </TabsList>

          <TabsContent value="stremio" className="mt-5 flex flex-col gap-4">
            <form onSubmit={(e) => void handleQuickAddAddon(e)} className="flex gap-2">
              <input
                type="text"
                aria-label="Stremio addon manifest URL"
                placeholder="Install addon manifest URL (https://.../manifest.json)"
                value={addonUrlInput}
                onChange={(e) => setAddonUrlInput(e.target.value)}
                className={inputClass}
              />
              <Button type="submit" variant="secondary" size="sm" disabled={addingAddon}>
                <Plus size={14} aria-hidden="true" />
                <span>{addingAddon ? "Adding..." : "Add"}</span>
              </Button>
            </form>

            {addonError ? (
              <div
                role="alert"
                className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-3.5 py-2.5 text-[13px] text-red-300"
              >
                {addonError}
              </div>
            ) : null}

            {queuedNotice ? (
              <div className="rounded-[4px] border border-emerald-400/30 bg-emerald-500/10 px-3.5 py-2.5 text-[13px] text-emerald-300">
                {queuedNotice}
              </div>
            ) : null}

            {resolvingMagnetId ? (
              <div className="rounded-[4px] border border-brass/35 bg-brass/10 px-3.5 py-2.5 text-[13px] text-brass">
                Connecting to P2P swarm, probing audio codecs, and preparing stream...
              </div>
            ) : null}

            {!imdbId ? (
              <p className="text-[14px] text-ink-muted">
                This title has no TMDB IMDb ID attached yet. Use Direct URL or Local File.
              </p>
            ) : addons.filter((a) => a.enabled).length === 0 ? (
              <p className="text-[14px] text-ink-muted">
                No enabled Stremio addons yet. Paste a manifest URL above or manage addons in Settings.
              </p>
            ) : loadingStreams ? (
              <p className="text-[14px] text-ink-muted">Querying enabled Stremio addons...</p>
            ) : streams.length === 0 ? (
              <p className="text-[14px] text-ink-muted">
                No streams returned for {imdbId}. Try another addon or paste a Direct URL.
              </p>
            ) : (
              <div className="cinema-scroll flex max-h-72 flex-col divide-y divide-white/[0.06] overflow-y-auto border-y border-white/[0.06]">
                {streams.slice(0, visibleStreamCount).map((stream) => (
                  <div
                    key={stream.id}
                    className="flex flex-wrap items-center justify-between gap-3 py-3"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="rounded-[4px] border border-brass/40 bg-brass/15 px-1.5 py-0.5 text-[11px] font-semibold text-brass">
                          {stream.quality}
                        </span>
                        <span title={stream.title} className="truncate text-[14px] font-medium text-ink">
                          {stream.title}
                        </span>
                      </div>
                      <p className="mt-0.5 truncate text-[12px] text-ink-muted">
                        {stream.addon_name}
                        {stream.seeds > 0 ? ` • ${stream.seeds} seeds` : ""}
                        {stream.is_hls ? " • HLS" : ""}
                      </p>
                    </div>

                    <div className="flex items-center gap-2">
                      {stream.url ? (
                        <>
                          <Button
                            variant="primary"
                            size="sm"
                            onClick={() => handlePlayResolved(stream)}
                          >
                            <Play size={14} aria-hidden="true" />
                            <span>Play</span>
                          </Button>
                          <Button
                            type="button"
                            variant="secondary"
                            size="sm"
                            aria-label={`Download ${stream.title}`}
                            disabled={enqueuing}
                            onClick={() =>
                              void handleEnqueueStream(
                                subtitleLabel ? `${title} - ${subtitleLabel}` : title,
                                stream.url!,
                                stream.headers?.Referer ?? stream.headers?.referer ?? null,
                                true,
                              )
                            }
                          >
                            <Download size={14} aria-hidden="true" />
                            <span>Download</span>
                          </Button>
                        </>
                      ) : stream.external_url ? (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => {
                            if (/^https?:\/\//i.test(stream.external_url!)) {
                              window.open(stream.external_url!, "_blank", "noopener,noreferrer");
                            }
                          }}
                        >
                          <ExternalLink size={14} aria-hidden="true" />
                          <span>Open link</span>
                        </Button>
                      ) : stream.magnet_uri ? (
                        <>
                          <Button
                            variant="primary"
                            size="sm"
                            disabled={resolvingMagnetId !== null}
                            onClick={() => void handlePlayMagnet(stream)}
                          >
                            <Play size={14} aria-hidden="true" />
                            <span>
                              {resolvingMagnetId === stream.id ? "Connecting..." : "Play P2P"}
                            </span>
                          </Button>
                          <Button
                            type="button"
                            variant="secondary"
                            size="sm"
                            aria-label={`Download ${stream.title}`}
                            disabled={enqueuing}
                            onClick={() =>
                              void handleEnqueueStream(
                                subtitleLabel ? `${title} - ${subtitleLabel}` : title,
                                stream.magnet_uri!,
                                null,
                                true,
                                stream.file_idx ?? null,
                              )
                            }
                          >
                            <Download size={14} aria-hidden="true" />
                            <span>Download</span>
                          </Button>
                          {externalPlayers.map((player) => (
                            <Button
                              key={player.kind}
                              variant="secondary"
                              size="sm"
                              disabled={resolvingMagnetId !== null}
                              onClick={() => void handleExternalMagnet(stream, player)}
                            >
                              <ExternalLink size={13} aria-hidden="true" />
                              <span>{player.name}</span>
                            </Button>
                          ))}
                          <Button
                            variant="ghost"
                            size="sm"
                            aria-label={`Copy magnet for ${stream.title}`}
                            onClick={() => void handleCopyMagnet(stream)}
                          >
                            {copiedMagnetId === stream.id ? (
                              <Check size={14} aria-hidden="true" />
                            ) : (
                              <Copy size={14} aria-hidden="true" />
                            )}
                          </Button>
                        </>
                      ) : null}

                      {stream.url &&
                        externalPlayers.map((player) => (
                          <Button
                            key={player.kind}
                            variant="ghost"
                            size="sm"
                            onClick={() =>
                              void api
                                .launchExternalPlayer(
                                  player.kind,
                                  stream.url!,
                                  0,
                                  title,
                                  stream.headers?.Referer ?? null,
                                )
                                .then(() => notifyExternalPlaybackDiscord(player.name))
                                .catch((err) =>
                                  setAddonError(err instanceof Error ? err.message : String(err)),
                                )
                            }
                          >
                            {player.name}
                          </Button>
                        ))}
                    </div>
                  </div>
                ))}
                {streams.length > visibleStreamCount ? (
                  <div className="sticky bottom-0 flex justify-center bg-surface/95 py-2 backdrop-blur-sm">
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() =>
                        setVisibleStreamCount((count) => count + STREAM_PAGE_SIZE)
                      }
                    >
                      Show more streams ({streams.length - visibleStreamCount} remaining)
                    </Button>
                  </div>
                ) : null}
              </div>
            )}
          </TabsContent>

          <TabsContent value="direct" className="mt-5">
            <form onSubmit={handlePlayDirectUrl} className="flex flex-col gap-4">
              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium text-ink">Stream URL</span>
                <input
                  type="url"
                  aria-label="Direct stream URL"
                  placeholder="https://example.com/master.m3u8 or video.mp4"
                  value={directUrl}
                  onChange={(e) => setDirectUrl(e.target.value)}
                  className={inputClass}
                />
              </label>
              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium text-ink-muted">
                  Optional Referer header (used by MPV/VLC)
                </span>
                <input
                  type="url"
                  aria-label="Optional referer header"
                  placeholder="https://origin.example.com/"
                  value={directReferer}
                  onChange={(e) => setDirectReferer(e.target.value)}
                  className={inputClass}
                />
              </label>

              {sourceError ? (
                <div
                  role="alert"
                  className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-3.5 py-2.5 text-[13px] text-red-300"
                >
                  {sourceError}
                </div>
              ) : null}

              {queuedNotice ? (
                <div className="rounded-[4px] border border-emerald-400/30 bg-emerald-500/10 px-3.5 py-2.5 text-[13px] text-emerald-300">
                  {queuedNotice}
                </div>
              ) : null}

              <div className="flex flex-wrap items-center gap-2">
                <Button type="submit" variant="primary" size="default">
                  <Play size={15} aria-hidden="true" />
                  <span>Play in Cinema Player</span>
                </Button>
                <Button
                  type="button"
                  variant="secondary"
                  size="default"
                  disabled={enqueuing}
                  onClick={() => void handleDownloadDirectUrl()}
                >
                  <Download size={15} aria-hidden="true" />
                  <span>Download</span>
                </Button>
                {externalPlayers.map((player) => (
                  <Button
                    key={player.kind}
                    type="button"
                    variant="secondary"
                    size="default"
                    onClick={() => {
                      const trimmed = directUrl.trim();
                      if (!trimmed) {
                        setSourceError("Enter an HLS (.m3u8) or direct video (.mp4 / .webm) URL.");
                        return;
                      }
                      if (!trimmed.startsWith("https://") && !trimmed.startsWith("http://")) {
                        setSourceError("Stream URL must start with https:// or http://.");
                        return;
                      }
                      setSourceError(null);
                      void api
                        .launchExternalPlayer(
                          player.kind,
                          trimmed,
                          0,
                          title,
                          directReferer.trim() || null,
                        )
                        .then(() => notifyExternalPlaybackDiscord(player.name))
                        .catch((err) =>
                          setSourceError(err instanceof Error ? err.message : String(err)),
                        );
                    }}
                  >
                    <ExternalLink size={14} aria-hidden="true" />
                    <span>Open in {player.name}</span>
                  </Button>
                ))}
              </div>
            </form>
          </TabsContent>

          <TabsContent value="local" className="mt-5 flex flex-col gap-5">
            <div className="flex flex-col gap-2">
              <span className="text-[13px] font-medium text-ink">Browse video file</span>
              <input
                type="file"
                aria-label="Pick local video file"
                accept="video/*,.mkv,.avi,.m4v,.m3u8"
                onChange={handleLocalFilePick}
                className="text-[13px] text-ink-muted file:mr-3 file:rounded-[4px] file:border file:border-white/10 file:bg-surface file:px-3 file:py-1.5 file:text-[13px] file:font-medium file:text-ink hover:file:border-white/25"
              />
            </div>

            <form
              onSubmit={(e) => void handlePlayLocalPath(e)}
              className="flex flex-col gap-3 border-t border-white/[0.08] pt-4"
            >
              <label className="flex flex-col gap-1.5">
                <span className="text-[13px] font-medium text-ink">
                  Or stream desktop file path via local HTTP Range server
                </span>
                <input
                  type="text"
                  aria-label="Local file path"
                  placeholder="D:\Videos\movie.mkv"
                  value={localFilePath}
                  onChange={(e) => setLocalFilePath(e.target.value)}
                  className={inputClass}
                />
              </label>

              {sourceError ? (
                <div
                  role="alert"
                  className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-3.5 py-2.5 text-[13px] text-red-300"
                >
                  {sourceError}
                </div>
              ) : null}

              <div className="flex flex-wrap gap-2">
                <Button type="submit" variant="primary" size="default" disabled={busyLocal}>
                  <Play size={15} aria-hidden="true" />
                  <span>{busyLocal ? "Starting server..." : "Stream Local Path"}</span>
                </Button>
                {externalPlayers.map((player) => (
                  <Button
                    key={player.kind}
                    type="button"
                    variant="secondary"
                    size="default"
                    onClick={() => {
                      if (!localFilePath.trim()) {
                        return;
                      }
                      void api
                        .launchExternalPlayer(player.kind, localFilePath.trim(), 0, title, null)
                        .then(() => notifyExternalPlaybackDiscord(player.name))
                        .catch((err) =>
                          setSourceError(err instanceof Error ? err.message : String(err)),
                        );
                    }}
                  >
                    <ExternalLink size={14} aria-hidden="true" />
                    <span>Open in {player.name}</span>
                  </Button>
                ))}
              </div>
            </form>
          </TabsContent>
        </Tabs>
      </DialogContent>
    </Dialog>
  );
}
