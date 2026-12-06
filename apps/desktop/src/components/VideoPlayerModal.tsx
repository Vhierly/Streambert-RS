import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import Hls from "hls.js";
import {
  ArrowLeft,
  Captions,
  ExternalLink,
  Maximize,
  Minimize,
  Pause,
  Play,
  RotateCcw,
  RotateCw,
  Settings,
  SkipForward,
  Upload,
  Volume2,
  VolumeX,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/ipc";
import { parseVttCues, shiftVttClient } from "@/lib/subtitles";
import type {
  ExternalPlayerInfo,
  LoadedSubtitleTrack,
  MagnetStreamStatus,
  PlaybackSession,
  SkipSegment,
} from "@/types/player";

interface VideoPlayerModalProps {
  session: PlaybackSession;
  externalPlayers: ExternalPlayerInfo[];
  hasNextEpisode?: boolean;
  onNextEpisode?: () => void;
  onClose: () => void;
}

interface QualityLevelOption {
  index: number;
  label: string;
}

interface AudioTrackOption {
  index: number;
  label: string;
}

const PLAYBACK_SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 2];
const SUB_SIZES = [
  { id: "S", px: 16 },
  { id: "M", px: 21 },
  { id: "L", px: 26 },
  { id: "XL", px: 32 },
];

function formatClock(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) {
    return "0:00";
  }
  const s = Math.floor(sec);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(r)}` : `${m}:${pad(r)}`;
}

export function VideoPlayerModal({
  session,
  externalPlayers,
  hasNextEpisode = false,
  onNextEpisode,
  onClose,
}: VideoPlayerModalProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const hlsRef = useRef<Hls | null>(null);
  const scrubRef = useRef<HTMLDivElement | null>(null);
  const subInputRef = useRef<HTMLInputElement | null>(null);
  const hudTimerRef = useRef<number | null>(null);
  const lastSavedAtRef = useRef<number>(0);
  const resumeTargetRef = useRef<number | null>(null);
  const keepMagnetAliveRef = useRef<boolean>(false);

  const [playing, setPlaying] = useState(false);
  const [buffering, setBuffering] = useState(true);
  const [currentTime, setCurrentTime] = useState(0);
  const [duration, setDuration] = useState(session.durationHintSecs ?? 0);
  const [bufferedEnd, setBufferedEnd] = useState(0);
  const [volume, setVolume] = useState(1);
  const [muted, setMuted] = useState(false);
  const [playbackRate, setPlaybackRate] = useState(1);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [hudVisible, setHudVisible] = useState(true);
  const [hoverTime, setHoverTime] = useState<number | null>(null);
  const [hoverPct, setHoverPct] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [openMenu, setOpenMenu] = useState<"cc" | "settings" | null>(null);

  const [levels, setLevels] = useState<QualityLevelOption[]>([]);
  const [currentLevel, setCurrentLevel] = useState(-1);
  const [audioTracks, setAudioTracks] = useState<AudioTrackOption[]>([]);
  const [currentAudio, setCurrentAudio] = useState(-1);

  const [skipSegments, setSkipSegments] = useState<SkipSegment[]>([]);
  const [magnetStatus, setMagnetStatus] = useState<MagnetStreamStatus | null>(null);

  const [subTracks, setSubTracks] = useState<LoadedSubtitleTrack[]>([]);
  const [selectedSubId, setSelectedSubId] = useState<string>("off");
  const [subOffsetSecs, setSubOffsetSecs] = useState(0);
  const [subSizePx, setSubSizePx] = useState(21);

  const persistProgress = useCallback(
    (pos: number, dur: number) => {
      if (!Number.isFinite(pos) || pos < 1) {
        return;
      }
      void api
        .saveWatchProgress(
          session.mediaKind,
          session.tmdbId,
          session.season,
          session.episode,
          pos,
          dur,
        )
        .catch(() => {});
    },
    [session.mediaKind, session.tmdbId, session.season, session.episode],
  );

  const scheduleHideHud = useCallback(() => {
    if (hudTimerRef.current !== null) {
      window.clearTimeout(hudTimerRef.current);
    }
    setHudVisible(true);
    hudTimerRef.current = window.setTimeout(() => {
      const video = videoRef.current;
      if (video && !video.paused && !openMenu) {
        setHudVisible(false);
      }
    }, 2800);
  }, [openMenu]);

  useEffect(() => {
    scheduleHideHud();
    return () => {
      if (hudTimerRef.current !== null) {
        window.clearTimeout(hudTimerRef.current);
      }
    };
  }, [scheduleHideHud]);

  useEffect(() => {
    let active = true;
    resumeTargetRef.current = null;
    api
      .getWatchProgress(session.mediaKind, session.tmdbId, session.season, session.episode)
      .then((saved) => {
        if (!active || !saved) {
          return;
        }
        const safeCeiling = saved.duration_secs > 30 ? saved.duration_secs - 15 : saved.duration_secs;
        if (saved.position_secs > 5 && saved.position_secs < safeCeiling) {
          resumeTargetRef.current = saved.position_secs;
          const video = videoRef.current;
          if (video && video.readyState >= 1) {
            video.currentTime = saved.position_secs;
            resumeTargetRef.current = null;
          }
        }
      })
      .catch(() => {});

    if (session.mediaKind === "Tv") {
      const lenHint = session.durationHintSecs ? Math.round(session.durationHintSecs) : null;
      api
        .fetchSkipSegments(
          session.tmdbId,
          session.season ?? 1,
          session.episode ?? 1,
          session.malId ?? null,
          lenHint,
        )
        .then((segments) => {
          if (active) {
            setSkipSegments(segments);
          }
        })
        .catch(() => {});
    } else {
      setSkipSegments([]);
    }

    return () => {
      active = false;
    };
  }, [
    session.mediaKind,
    session.tmdbId,
    session.season,
    session.episode,
    session.malId,
    session.durationHintSecs,
  ]);

  useEffect(() => {
    const token = session.magnetToken;
    if (!token) {
      setMagnetStatus(null);
      return;
    }
    let active = true;
    keepMagnetAliveRef.current = false;

    const poll = () => {
      api
        .getMagnetStreamStatus(token)
        .then((status) => {
          if (active) {
            setMagnetStatus(status);
          }
        })
        .catch(() => {});
    };

    poll();
    const timer = window.setInterval(poll, 2000);
    return () => {
      active = false;
      window.clearInterval(timer);
      if (!keepMagnetAliveRef.current) {
        void api.stopMagnetStream(token).catch(() => {});
      }
    };
  }, [session.magnetToken]);

  useEffect(() => {
    const video = videoRef.current;
    if (!video || !session.streamUrl) {
      return;
    }

    setError(null);
    setBuffering(true);
    setPlaying(false);
    setCurrentTime(0);
    setBufferedEnd(0);
    setLevels([]);
    setAudioTracks([]);
    setCurrentLevel(-1);
    setCurrentAudio(-1);

    const wantsHls = session.isHls || session.streamUrl.toLowerCase().includes(".m3u8");
    let hls: Hls | null = null;

    if (wantsHls && Hls.isSupported()) {
      hls = new Hls({
        enableWorker: true,
        lowLatencyMode: false,
      });
      hlsRef.current = hls;
      hls.loadSource(session.streamUrl);
      hls.attachMedia(video);

      hls.on(Hls.Events.MANIFEST_PARSED, (_event, data) => {
        const parsedLevels: QualityLevelOption[] = (data.levels ?? []).map((lvl, idx) => ({
          index: idx,
          label: lvl.height ? `${lvl.height}p` : `Track ${idx + 1}`,
        }));
        setLevels(parsedLevels);
        const tracks: AudioTrackOption[] = (hls?.audioTracks ?? []).map((tr, idx) => ({
          index: idx,
          label: tr.name || tr.lang || `Audio ${idx + 1}`,
        }));
        setAudioTracks(tracks);
        setCurrentAudio(hls?.audioTrack ?? -1);
        const playPromise = video.play?.();
        if (playPromise && typeof playPromise.catch === "function") {
          playPromise.catch(() => {});
        }
      });

      hls.on(Hls.Events.LEVEL_SWITCHED, (_event, data) => {
        setCurrentLevel(hls?.autoLevelEnabled ? -1 : data.level);
      });

      hls.on(Hls.Events.ERROR, (_event, data) => {
        if (data.fatal) {
          setBuffering(false);
          setError(`Stream playback error (${data.details || data.type}).`);
        }
      });
    } else {
      video.src = session.streamUrl;
      const playPromise = video.play?.();
      if (playPromise && typeof playPromise.catch === "function") {
        playPromise.catch(() => {});
      }
    }

    return () => {
      const currentPos = video.currentTime || 0;
      const totalDur = video.duration || 0;
      persistProgress(currentPos, totalDur);
      if (hls) {
        hls.destroy();
      }
      hlsRef.current = null;
    };
  }, [session.streamUrl, session.isHls, persistProgress]);

  const togglePlay = useCallback(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    if (video.paused) {
      const p = video.play?.();
      if (p && typeof p.catch === "function") {
        p.catch(() => {});
      }
    } else {
      video.pause?.();
    }
    scheduleHideHud();
  }, [scheduleHideHud]);

  const seekBy = useCallback(
    (deltaSecs: number) => {
      const video = videoRef.current;
      if (!video) {
        return;
      }
      const maxDur = Number.isFinite(video.duration) && video.duration > 0 ? video.duration : duration;
      const next = Math.max(0, Math.min(maxDur || Infinity, (video.currentTime || 0) + deltaSecs));
      video.currentTime = next;
      setCurrentTime(next);
      scheduleHideHud();
    },
    [duration, scheduleHideHud],
  );

  const toggleMute = useCallback(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    const nextMuted = !muted;
    video.muted = nextMuted;
    setMuted(nextMuted);
    scheduleHideHud();
  }, [muted, scheduleHideHud]);

  const toggleFullscreen = useCallback(() => {
    const host = containerRef.current;
    if (!host) {
      return;
    }
    try {
      if (!document.fullscreenElement) {
        void host.requestFullscreen?.()?.catch?.(() => {});
      } else {
        void document.exitFullscreen?.()?.catch?.(() => {});
      }
    } catch {
      // Ignore fullscreen denial in non-interactive WebView environments.
    }
  }, []);

  useEffect(() => {
    function onFullscreenChange() {
      setIsFullscreen(Boolean(document.fullscreenElement));
    }
    document.addEventListener("fullscreenchange", onFullscreenChange);
    return () => document.removeEventListener("fullscreenchange", onFullscreenChange);
  }, []);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      const target = event.target as HTMLElement | null;
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA")) {
        return;
      }

      if (event.key === "Escape") {
        event.preventDefault();
        if (openMenu) {
          setOpenMenu(null);
        } else {
          onClose();
        }
        return;
      }
      if (event.key === " " || event.key.toLowerCase() === "k") {
        event.preventDefault();
        togglePlay();
        return;
      }
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        seekBy(-10);
        return;
      }
      if (event.key === "ArrowRight") {
        event.preventDefault();
        seekBy(10);
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        const nextVol = Math.min(1, Number((volume + 0.1).toFixed(2)));
        setVolume(nextVol);
        if (videoRef.current) {
          videoRef.current.volume = nextVol;
          videoRef.current.muted = false;
        }
        setMuted(false);
        return;
      }
      if (event.key === "ArrowDown") {
        event.preventDefault();
        const nextVol = Math.max(0, Number((volume - 0.1).toFixed(2)));
        setVolume(nextVol);
        if (videoRef.current) {
          videoRef.current.volume = nextVol;
        }
        return;
      }
      if (event.key.toLowerCase() === "m") {
        event.preventDefault();
        toggleMute();
        return;
      }
      if (event.key.toLowerCase() === "f") {
        event.preventDefault();
        toggleFullscreen();
        return;
      }
      if (event.key.toLowerCase() === "c") {
        event.preventDefault();
        if (selectedSubId !== "off") {
          setSelectedSubId("off");
        } else if (subTracks.length > 0) {
          setSelectedSubId(subTracks[0].id);
        } else {
          setOpenMenu("cc");
        }
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    openMenu,
    onClose,
    togglePlay,
    seekBy,
    volume,
    toggleMute,
    toggleFullscreen,
    selectedSubId,
    subTracks,
  ]);

  const activeSkipSegment = useMemo(() => {
    return skipSegments.find(
      (seg) => currentTime >= seg.start_secs && currentTime < seg.end_secs - 0.5,
    );
  }, [skipSegments, currentTime]);

  const activeCues = useMemo(() => {
    if (selectedSubId === "off") {
      return [];
    }
    const track = subTracks.find((t) => t.id === selectedSubId);
    if (!track) {
      return [];
    }
    const shifted = shiftVttClient(track.vtt, subOffsetSecs);
    return parseVttCues(shifted);
  }, [selectedSubId, subTracks, subOffsetSecs]);

  const activeCueText = useMemo(() => {
    if (activeCues.length === 0) {
      return "";
    }
    const hit = activeCues.find(
      (cue) => currentTime >= cue.startSecs && currentTime <= cue.endSecs,
    );
    return hit?.text ?? "";
  }, [activeCues, currentTime]);

  async function handleSubtitleFileChange(event: React.ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) {
      return;
    }
    try {
      const raw = await file.text();
      const vtt = await api.convertSubtitleText(raw);
      const id = `local-${Date.now()}`;
      setSubTracks((prev) => [...prev, { id, label: file.name, vtt }]);
      setSelectedSubId(id);
      setOpenMenu("cc");
    } finally {
      event.target.value = "";
    }
  }

  function handleScrubClick(event: React.MouseEvent<HTMLDivElement>) {
    const bar = scrubRef.current;
    const video = videoRef.current;
    if (!bar || !video || !duration) {
      return;
    }
    const rect = bar.getBoundingClientRect();
    const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / Math.max(1, rect.width)));
    const target = ratio * duration;
    video.currentTime = target;
    setCurrentTime(target);
  }

  function handleScrubMove(event: React.MouseEvent<HTMLDivElement>) {
    const bar = scrubRef.current;
    if (!bar || !duration) {
      return;
    }
    const rect = bar.getBoundingClientRect();
    const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / Math.max(1, rect.width)));
    setHoverPct(ratio * 100);
    setHoverTime(ratio * duration);
  }

  function handleRateChange(rate: number) {
    setPlaybackRate(rate);
    if (videoRef.current) {
      videoRef.current.playbackRate = rate;
    }
  }

  function handleLevelSelect(levelIdx: number) {
    setCurrentLevel(levelIdx);
    if (hlsRef.current) {
      hlsRef.current.currentLevel = levelIdx;
    }
  }

  function handleAudioSelect(trackIdx: number) {
    setCurrentAudio(trackIdx);
    if (hlsRef.current) {
      hlsRef.current.audioTrack = trackIdx;
    }
  }

  const playedPct = duration > 0 ? Math.min(100, (currentTime / duration) * 100) : 0;
  const bufferedPct = duration > 0 ? Math.min(100, (bufferedEnd / duration) * 100) : 0;

  return (
    <div
      ref={containerRef}
      role="dialog"
      aria-modal="true"
      aria-label={`Playing ${session.title}`}
      onMouseMove={scheduleHideHud}
      className="fixed inset-0 z-50 flex flex-col justify-between bg-black text-ink select-none"
    >
      <video
        ref={videoRef}
        playsInline
        className="h-full w-full object-contain"
        onClick={togglePlay}
        onLoadedMetadata={(e) => {
          const vid = e.currentTarget;
          if (Number.isFinite(vid.duration) && vid.duration > 0) {
            setDuration(vid.duration);
          }
          if (resumeTargetRef.current !== null) {
            vid.currentTime = resumeTargetRef.current;
            resumeTargetRef.current = null;
          }
          setBuffering(false);
        }}
        onWaiting={() => setBuffering(true)}
        onPlaying={() => {
          setBuffering(false);
          setPlaying(true);
        }}
        onPause={() => {
          setPlaying(false);
          setHudVisible(true);
          if (videoRef.current) {
            persistProgress(videoRef.current.currentTime, videoRef.current.duration);
          }
        }}
        onTimeUpdate={(e) => {
          const vid = e.currentTarget;
          const nowPos = vid.currentTime || 0;
          setCurrentTime(nowPos);
          if (Number.isFinite(vid.duration) && vid.duration > 0) {
            setDuration(vid.duration);
          }
          if (vid.buffered && vid.buffered.length > 0) {
            setBufferedEnd(vid.buffered.end(vid.buffered.length - 1));
          }
          const nowMs = Date.now();
          if (nowMs - lastSavedAtRef.current >= 10000) {
            lastSavedAtRef.current = nowMs;
            persistProgress(nowPos, vid.duration || duration);
          }
        }}
        onEnded={() => {
          setPlaying(false);
          setHudVisible(true);
          if (hasNextEpisode && onNextEpisode) {
            onNextEpisode();
          }
        }}
        onError={() => {
          setBuffering(false);
          setError("Could not decode or stream this video URL.");
        }}
      />

      {/* Top HUD */}
      <div
        className={`pointer-events-none absolute inset-x-0 top-0 z-20 flex items-center justify-between gap-4 bg-gradient-to-b from-black/85 via-black/40 to-transparent px-6 py-5 transition-opacity duration-200 ${
          hudVisible ? "opacity-100" : "opacity-0"
        }`}
      >
        <div className="pointer-events-auto flex items-center gap-4">
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              if (videoRef.current) {
                persistProgress(videoRef.current.currentTime, videoRef.current.duration);
              }
              onClose();
            }}
          >
            <ArrowLeft size={16} aria-hidden="true" />
            <span>Exit Player</span>
          </Button>
          <div className="min-w-0">
            <h2 className="truncate font-display text-[18px] font-semibold text-ink">
              {session.title}
            </h2>
            {session.subtitleLabel ? (
              <p className="truncate text-[13px] text-ink-muted">{session.subtitleLabel}</p>
            ) : null}
          </div>
        </div>

        <div className="pointer-events-auto flex items-center gap-2">
          {magnetStatus ? (
            <span className="rounded-[4px] border border-white/10 bg-black/60 px-2.5 py-1 text-[12px] text-ink-muted tabular-nums">
              {magnetStatus.peers} peers • {(magnetStatus.download_speed_bps / (1024 * 1024)).toFixed(1)} MB/s
            </span>
          ) : null}
          {externalPlayers.map((player) => (
            <Button
              key={player.kind}
              variant="ghost"
              size="sm"
              onClick={() => {
                keepMagnetAliveRef.current = true;
                void api.launchExternalPlayer(
                  player.kind,
                  session.streamUrl,
                  currentTime,
                  session.title,
                  session.referer ?? null,
                );
              }}
            >
              <ExternalLink size={14} aria-hidden="true" />
              <span>Open in {player.name}</span>
            </Button>
          ))}
        </div>
      </div>

      {/* Center Status / Error */}
      {error ? (
        <div className="absolute inset-0 z-20 flex items-center justify-center bg-black/70 px-6">
          <div className="flex max-w-md flex-col gap-4 rounded-[4px] border border-white/10 bg-elevated p-6">
            <h3 className="font-display text-[18px] font-semibold text-ink">
              Playback unavailable
            </h3>
            <p className="text-[14px] text-ink-muted">{error}</p>
            <div className="flex flex-wrap gap-2">
              {externalPlayers.map((player) => (
                <Button
                  key={player.kind}
                  variant="secondary"
                  size="sm"
                  onClick={() =>
                    void api.launchExternalPlayer(
                      player.kind,
                      session.streamUrl,
                      currentTime,
                      session.title,
                      session.referer ?? null,
                    )
                  }
                >
                  Open in {player.name}
                </Button>
              ))}
              <Button variant="primary" size="sm" onClick={onClose}>
                Back to sources
              </Button>
            </div>
          </div>
        </div>
      ) : buffering ? (
        <div className="pointer-events-none absolute inset-0 z-10 flex items-center justify-center">
          <div className="rounded-full border border-white/15 bg-black/70 px-4 py-2 text-[13px] text-ink-muted tabular-nums">
            {magnetStatus
              ? `Buffering P2P stream • ${magnetStatus.peers} peers • ${(
                  magnetStatus.download_speed_bps /
                  (1024 * 1024)
                ).toFixed(1)} MB/s`
              : "Buffering stream..."}
          </div>
        </div>
      ) : null}

      {/* Custom Subtitle Overlay */}
      {activeCueText ? (
        <div className="pointer-events-none absolute inset-x-0 bottom-24 z-20 flex justify-center px-6">
          <div
            className="max-w-3xl whitespace-pre-line rounded-[4px] bg-black/75 px-4 py-1.5 text-center font-sans font-medium text-white shadow-lg"
            style={{ fontSize: `${subSizePx}px`, lineHeight: 1.35 }}
          >
            {activeCueText}
          </div>
        </div>
      ) : null}

      {/* Skip Intro / Outro CTA */}
      {activeSkipSegment ? (
        <div className="absolute right-8 bottom-24 z-30">
          <Button
            variant="primary"
            size="sm"
            onClick={() => {
              if (videoRef.current) {
                videoRef.current.currentTime = activeSkipSegment.end_secs;
                setCurrentTime(activeSkipSegment.end_secs);
              }
            }}
          >
            Skip {activeSkipSegment.kind === "outro" ? "Outro" : activeSkipSegment.kind === "recap" ? "Recap" : "Intro"}
          </Button>
        </div>
      ) : null}

      {/* Bottom HUD */}
      <div
        className={`absolute inset-x-0 bottom-0 z-20 flex flex-col gap-3 bg-gradient-to-t from-black/90 via-black/60 to-transparent px-6 pt-10 pb-5 transition-opacity duration-200 ${
          hudVisible ? "opacity-100" : "pointer-events-none opacity-0"
        }`}
      >
        {/* Scrub bar */}
        <div
          ref={scrubRef}
          role="slider"
          aria-label="Seek timeline"
          aria-valuemin={0}
          aria-valuemax={Math.round(duration)}
          aria-valuenow={Math.round(currentTime)}
          tabIndex={0}
          onClick={handleScrubClick}
          onMouseMove={handleScrubMove}
          onMouseLeave={() => setHoverTime(null)}
          className="group relative flex h-5 cursor-pointer items-center"
        >
          {hoverTime !== null ? (
            <div
              className="pointer-events-none absolute -top-7 -translate-x-1/2 rounded-[4px] bg-elevated px-2 py-0.5 text-[12px] text-ink tabular-nums"
              style={{ left: `${hoverPct}%` }}
            >
              {formatClock(hoverTime)}
            </div>
          ) : null}
          <div className="relative h-1.5 w-full overflow-hidden rounded-full bg-white/20 transition-all group-hover:h-2">
            <div
              className="absolute inset-y-0 left-0 bg-white/30"
              style={{ width: `${bufferedPct}%` }}
            />
            {duration > 0
              ? skipSegments.map((seg, idx) => {
                  const left = Math.max(0, Math.min(100, (seg.start_secs / duration) * 100));
                  const width = Math.max(
                    0.5,
                    Math.min(100 - left, ((seg.end_secs - seg.start_secs) / duration) * 100),
                  );
                  return (
                    <div
                      key={`${seg.kind}-${idx}`}
                      className="absolute inset-y-0 bg-amber-300/70"
                      style={{ left: `${left}%`, width: `${width}%` }}
                    />
                  );
                })
              : null}
            <div
              className="absolute inset-y-0 left-0 bg-brass"
              style={{ width: `${playedPct}%` }}
            />
          </div>
        </div>

        {/* Control row */}
        <div className="relative flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-center gap-2 sm:gap-3">
            <Button
              variant="ghost"
              size="sm"
              aria-label={playing ? "Pause" : "Play"}
              onClick={togglePlay}
            >
              {playing ? <Pause size={18} /> : <Play size={18} />}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              aria-label="Seek back 10 seconds"
              onClick={() => seekBy(-10)}
            >
              <RotateCcw size={16} />
            </Button>
            <Button
              variant="ghost"
              size="sm"
              aria-label="Seek forward 10 seconds"
              onClick={() => seekBy(10)}
            >
              <RotateCw size={16} />
            </Button>

            <Button
              variant="ghost"
              size="sm"
              aria-label={muted ? "Unmute" : "Mute"}
              onClick={toggleMute}
            >
              {muted || volume === 0 ? <VolumeX size={16} /> : <Volume2 size={16} />}
            </Button>
            <input
              type="range"
              aria-label="Volume"
              min={0}
              max={1}
              step={0.05}
              value={muted ? 0 : volume}
              onChange={(e) => {
                const next = Number(e.target.value);
                setVolume(next);
                setMuted(next === 0);
                if (videoRef.current) {
                  videoRef.current.volume = next;
                  videoRef.current.muted = next === 0;
                }
              }}
              className="hidden w-20 accent-[#E5A93B] sm:block"
            />

            <span className="ml-1 text-[13px] text-ink-muted tabular-nums">
              {formatClock(currentTime)} / {formatClock(duration)}
            </span>
          </div>

          <div className="flex items-center gap-2">
            {hasNextEpisode && onNextEpisode ? (
              <Button variant="secondary" size="sm" onClick={onNextEpisode}>
                <SkipForward size={15} aria-hidden="true" />
                <span>Next Episode</span>
              </Button>
            ) : null}

            <Button
              variant={selectedSubId !== "off" ? "secondary" : "ghost"}
              size="sm"
              aria-label="Subtitles"
              onClick={() => setOpenMenu((prev) => (prev === "cc" ? null : "cc"))}
            >
              <Captions size={16} />
            </Button>

            <Button
              variant={openMenu === "settings" ? "secondary" : "ghost"}
              size="sm"
              aria-label="Playback settings"
              onClick={() => setOpenMenu((prev) => (prev === "settings" ? null : "settings"))}
            >
              <Settings size={16} />
            </Button>

            <Button
              variant="ghost"
              size="sm"
              aria-label={isFullscreen ? "Exit fullscreen" : "Fullscreen"}
              onClick={toggleFullscreen}
            >
              {isFullscreen ? <Minimize size={16} /> : <Maximize size={16} />}
            </Button>
          </div>

          {/* Captions popover */}
          {openMenu === "cc" ? (
            <div
              role="region"
              aria-label="Subtitle controls"
              className="absolute right-12 bottom-12 z-30 flex w-72 flex-col gap-3 rounded-[4px] border border-white/10 bg-elevated p-4 text-[13px] shadow-2xl"
            >
              <div className="flex items-center justify-between">
                <span className="font-display text-[14px] font-semibold text-ink">Subtitles</span>
                <input
                  ref={subInputRef}
                  type="file"
                  accept=".srt,.vtt,.ass,.ssa"
                  className="hidden"
                  onChange={(e) => void handleSubtitleFileChange(e)}
                />
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => subInputRef.current?.click()}
                >
                  <Upload size={14} aria-hidden="true" />
                  <span>Load file</span>
                </Button>
              </div>

              <div className="flex flex-col gap-1">
                <button
                  type="button"
                  onClick={() => setSelectedSubId("off")}
                  className={`rounded-[4px] px-2.5 py-1.5 text-left ${
                    selectedSubId === "off"
                      ? "bg-brass text-void font-medium"
                      : "text-ink-muted hover:bg-surface hover:text-ink"
                  }`}
                >
                  Off
                </button>
                {subTracks.map((track) => (
                  <button
                    key={track.id}
                    type="button"
                    onClick={() => setSelectedSubId(track.id)}
                    className={`truncate rounded-[4px] px-2.5 py-1.5 text-left ${
                      selectedSubId === track.id
                        ? "bg-brass text-void font-medium"
                        : "text-ink-muted hover:bg-surface hover:text-ink"
                    }`}
                  >
                    {track.label}
                  </button>
                ))}
              </div>

              <div className="flex items-center justify-between border-t border-white/[0.08] pt-2">
                <span className="text-ink-muted">Timing offset</span>
                <div className="flex items-center gap-1.5 tabular-nums">
                  <button
                    type="button"
                    onClick={() => setSubOffsetSecs((s) => Number((s - 0.5).toFixed(1)))}
                    className="rounded-[4px] bg-surface px-2 py-1 text-ink hover:bg-white/10"
                  >
                    -0.5s
                  </button>
                  <span className="w-10 text-center text-ink">{subOffsetSecs}s</span>
                  <button
                    type="button"
                    onClick={() => setSubOffsetSecs((s) => Number((s + 0.5).toFixed(1)))}
                    className="rounded-[4px] bg-surface px-2 py-1 text-ink hover:bg-white/10"
                  >
                    +0.5s
                  </button>
                </div>
              </div>

              <div className="flex items-center justify-between">
                <span className="text-ink-muted">Text size</span>
                <div className="flex items-center gap-1">
                  {SUB_SIZES.map((sz) => (
                    <button
                      key={sz.id}
                      type="button"
                      onClick={() => setSubSizePx(sz.px)}
                      className={`rounded-[4px] px-2 py-1 ${
                        subSizePx === sz.px
                          ? "bg-brass text-void font-medium"
                          : "bg-surface text-ink-muted hover:text-ink"
                      }`}
                    >
                      {sz.id}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          ) : null}

          {/* Settings popover */}
          {openMenu === "settings" ? (
            <div
              role="region"
              aria-label="Playback settings panel"
              className="absolute right-0 bottom-12 z-30 flex w-64 flex-col gap-3 rounded-[4px] border border-white/10 bg-elevated p-4 text-[13px] shadow-2xl"
            >
              <div>
                <div className="mb-1.5 font-display text-[13px] font-semibold text-ink">
                  Playback speed
                </div>
                <div className="flex flex-wrap gap-1">
                  {PLAYBACK_SPEEDS.map((rate) => (
                    <button
                      key={rate}
                      type="button"
                      onClick={() => handleRateChange(rate)}
                      className={`rounded-[4px] px-2 py-1 tabular-nums ${
                        playbackRate === rate
                          ? "bg-brass text-void font-medium"
                          : "bg-surface text-ink-muted hover:text-ink"
                      }`}
                    >
                      {rate}x
                    </button>
                  ))}
                </div>
              </div>

              {levels.length > 0 ? (
                <div className="border-t border-white/[0.08] pt-2">
                  <div className="mb-1.5 font-display text-[13px] font-semibold text-ink">
                    Quality
                  </div>
                  <div className="flex flex-wrap gap-1">
                    <button
                      type="button"
                      onClick={() => handleLevelSelect(-1)}
                      className={`rounded-[4px] px-2 py-1 ${
                        currentLevel === -1
                          ? "bg-brass text-void font-medium"
                          : "bg-surface text-ink-muted hover:text-ink"
                      }`}
                    >
                      Auto
                    </button>
                    {levels.map((lvl) => (
                      <button
                        key={lvl.index}
                        type="button"
                        onClick={() => handleLevelSelect(lvl.index)}
                        className={`rounded-[4px] px-2 py-1 ${
                          currentLevel === lvl.index
                            ? "bg-brass text-void font-medium"
                            : "bg-surface text-ink-muted hover:text-ink"
                        }`}
                      >
                        {lvl.label}
                      </button>
                    ))}
                  </div>
                </div>
              ) : null}

              {audioTracks.length > 1 ? (
                <div className="border-t border-white/[0.08] pt-2">
                  <div className="mb-1.5 font-display text-[13px] font-semibold text-ink">
                    Audio track
                  </div>
                  <div className="flex flex-col gap-1">
                    {audioTracks.map((tr) => (
                      <button
                        key={tr.index}
                        type="button"
                        onClick={() => handleAudioSelect(tr.index)}
                        className={`rounded-[4px] px-2 py-1 text-left ${
                          currentAudio === tr.index
                            ? "bg-brass text-void font-medium"
                            : "bg-surface text-ink-muted hover:text-ink"
                        }`}
                      >
                        {tr.label}
                      </button>
                    ))}
                  </div>
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );
}
