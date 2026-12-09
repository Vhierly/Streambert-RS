import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type HlsType from "hls.js";
import {
  ArrowLeft,
  Captions,
  ExternalLink,
  Maximize,
  Minimize,
  Pause,
  PictureInPicture2,
  Play,
  RotateCcw,
  RotateCw,
  Settings,
  SkipForward,
  Upload,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { buildPlaybackDiscordActivity } from "@/lib/discord";
import { api, isTauriRuntime } from "@/lib/ipc";
import { loadPlayerPreferences, savePlayerPreferences } from "@/lib/playerPrefs";
import {
  clampSeekTarget,
  computeSafeSkipAction,
  formatSkipButtonLabel,
  mergeCoverageRanges,
  needsEmbeddedSubRestart,
  sanitizeSkipSegments,
  type SubtitleCoverageRange,
} from "@/lib/skipSafety";
import { mergeVttTracks, parseVttCues, shiftVttClient } from "@/lib/subtitles";
import type {
  ExternalPlayerInfo,
  LoadedSubtitleTrack,
  MagnetStreamStatus,
  OnlineSubtitleItem,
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
const SUB_LANG_FILTERS = [
  { id: "all", label: "All" },
  { id: "id", label: "ID" },
  { id: "en", label: "EN" },
  { id: "ms", label: "MS" },
  { id: "ja", label: "JP" },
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

const NON_TEXT_INPUT_TYPES = new Set([
  "range",
  "button",
  "checkbox",
  "radio",
  "submit",
  "reset",
  "file",
  "color",
]);

function isTextInputElement(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  if (target.isContentEditable) {
    return true;
  }
  if (target.tagName === "TEXTAREA") {
    return true;
  }
  if (target.tagName === "INPUT") {
    const inputType = (target as HTMLInputElement).type?.toLowerCase() || "text";
    return !NON_TEXT_INPUT_TYPES.has(inputType);
  }
  return false;
}

function isRangeInputElement(target: HTMLElement | null): boolean {
  return (
    target?.tagName === "INPUT" &&
    (target as HTMLInputElement).type?.toLowerCase() === "range"
  );
}

export function VideoPlayerModal({
  session,
  externalPlayers,
  hasNextEpisode = false,
  onNextEpisode,
  onClose,
}: VideoPlayerModalProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const topHudRef = useRef<HTMLDivElement | null>(null);
  const bottomHudRef = useRef<HTMLDivElement | null>(null);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const hlsRef = useRef<HlsType | null>(null);
  const scrubRef = useRef<HTMLDivElement | null>(null);
  const subInputRef = useRef<HTMLInputElement | null>(null);
  const hudTimerRef = useRef<number | null>(null);
  const lastSavedAtRef = useRef<number>(0);
  const resumeTargetRef = useRef<number | null>(null);
  const keepMagnetAliveRef = useRef<boolean>(false);
  const embeddedSubAbortRef = useRef<AbortController | null>(null);
  const activeEmbeddedRef = useRef<{ subIdx: number; label: string; startSecs: number } | null>(
    null,
  );
  const embeddedStreamingRef = useRef<boolean>(false);
  const embeddedMetaRef = useRef<
    Map<
      string,
      {
        subIdx: number;
        label: string;
        completed: boolean;
        ranges: SubtitleCoverageRange[];
      }
    >
  >(new Map());
  const lastSelectedSubIdRef = useRef<string | null>(null);
  const onlineSubReqRef = useRef(0);
  const subTracksRef = useRef<LoadedSubtitleTrack[]>([]);
  const effectiveDurationRef = useRef<number>(session.durationHintSecs ?? 0);
  const mountedRef = useRef(true);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const isFullscreenRef = useRef(false);
  const isPipRef = useRef(false);
  const handedOffToExternalRef = useRef(false);
  const discordClearedRef = useRef(false);
  const resumeHydratedRef = useRef<boolean>(session.tmdbId <= 0);
  const pendingHydratedRemuxOffsetRef = useRef<number | null>(null);
  const useRemuxRef = useRef<boolean>(false);
  const remuxOffsetSecsRef = useRef<number>(0);

  const [remuxEnabled, setRemuxEnabled] = useState<boolean>(
    Boolean(session.remuxUrl && (session.needsAudioRemux || (session.audioTracks?.length ?? 0) > 1)),
  );
  const [remuxOffsetSecs, setRemuxOffsetSecs] = useState<number>(0);
  const [remuxAudioIdx, setRemuxAudioIdx] = useState<number>(0);
  const [forceVideoTranscode, setForceVideoTranscode] = useState<boolean>(
    Boolean(session.needsVideoTranscode),
  );

  const [initialPrefs] = useState(() => loadPlayerPreferences());
  const [playing, setPlaying] = useState(false);
  const [buffering, setBuffering] = useState(true);
  const [currentTime, setCurrentTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [bufferedEnd, setBufferedEnd] = useState(0);
  const [volume, setVolume] = useState(initialPrefs.volume);
  const [muted, setMuted] = useState(initialPrefs.muted);
  const [playbackRate, setPlaybackRate] = useState(initialPrefs.playbackRate);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [isPip, setIsPip] = useState(false);
  const [hudVisible, setHudVisible] = useState(true);
  const [hoverTime, setHoverTime] = useState<number | null>(null);
  const [hoverPct, setHoverPct] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [openMenu, setOpenMenu] = useState<"cc" | "settings" | null>(null);

  const [levels, setLevels] = useState<QualityLevelOption[]>([]);
  const [currentLevel, setCurrentLevel] = useState(-1);
  const [hlsAudioTracks, setHlsAudioTracks] = useState<AudioTrackOption[]>([]);
  const [currentHlsAudio, setCurrentHlsAudio] = useState(-1);
  const [nativeAudioTracks, setNativeAudioTracks] = useState<AudioTrackOption[]>([]);
  const [currentNativeAudio, setCurrentNativeAudio] = useState(0);

  const [skipSegments, setSkipSegments] = useState<SkipSegment[]>([]);
  const [dismissedSkipKey, setDismissedSkipKey] = useState<string | null>(null);
  const [magnetStatus, setMagnetStatus] = useState<MagnetStreamStatus | null>(null);

  const [subTracks, setSubTracks] = useState<LoadedSubtitleTrack[]>([]);
  const [onlineSubs, setOnlineSubs] = useState<OnlineSubtitleItem[]>([]);
  const [loadingOnlineSubs, setLoadingOnlineSubs] = useState(false);
  const [subLangFilter, setSubLangFilter] = useState<string>(initialPrefs.subLangFilter);
  const [loadingSubId, setLoadingSubId] = useState<string | null>(null);
  const [embeddedStreaming, setEmbeddedStreaming] = useState<boolean>(false);
  const [subError, setSubError] = useState<string | null>(null);
  const [selectedSubId, setSelectedSubId] = useState<string>("off");
  const [subOffsetSecs, setSubOffsetSecs] = useState(0);
  const [subSizePx, setSubSizePx] = useState(initialPrefs.subSizePx);

  const useRemux = Boolean(session.remuxUrl && remuxEnabled);
  useRemuxRef.current = useRemux;
  remuxOffsetSecsRef.current = remuxOffsetSecs;
  const activeStreamUrl = useMemo(() => {
    if (!useRemux || !session.remuxUrl) {
      return session.streamUrl;
    }
    const startParam = Math.max(0, Math.floor(remuxOffsetSecs));
    return `${session.remuxUrl}?start=${startParam}&audio=${remuxAudioIdx}&vtranscode=${
      forceVideoTranscode ? 1 : 0
    }`;
  }, [useRemux, session.remuxUrl, session.streamUrl, remuxOffsetSecs, remuxAudioIdx, forceVideoTranscode]);

  useEffect(() => {
    savePlayerPreferences({
      volume,
      muted,
      playbackRate,
      subLangFilter,
      subSizePx,
    });
  }, [volume, muted, playbackRate, subLangFilter, subSizePx]);

  useEffect(() => {
    const vid = videoRef.current;
    if (!vid) {
      return;
    }
    vid.volume = volume;
    vid.muted = muted;
    vid.playbackRate = playbackRate;
  }, [volume, muted, playbackRate, activeStreamUrl]);

  const effectiveDuration =
    Number.isFinite(duration) && duration > 0 ? duration : (session.durationHintSecs ?? 0);
  effectiveDurationRef.current = effectiveDuration;

  const persistProgress = useCallback(
    (pos: number, dur: number) => {
      if (
        !resumeHydratedRef.current ||
        !session.tmdbId ||
        session.tmdbId <= 0 ||
        !Number.isFinite(pos) ||
        pos < 1
      ) {
        return;
      }
      const safeDur = Number.isFinite(dur) && dur > 0 ? dur : (session.durationHintSecs ?? 0);
      void api
        .saveWatchProgress(
          session.mediaKind,
          session.tmdbId,
          session.season,
          session.episode,
          pos,
          safeDur,
          {
            title: session.title,
            posterPath: session.posterPath ?? null,
            backdropPath: session.backdropPath ?? null,
            episodeName: session.episodeName ?? null,
          },
        )
        .catch(() => {});
    },
    [
      session.mediaKind,
      session.tmdbId,
      session.season,
      session.episode,
      session.durationHintSecs,
      session.title,
      session.posterPath,
      session.backdropPath,
      session.episodeName,
    ],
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
    for (const el of [topHudRef.current, bottomHudRef.current]) {
      if (!el) {
        continue;
      }
      if (hudVisible) {
        el.removeAttribute("inert");
      } else {
        el.setAttribute("inert", "");
      }
    }
  }, [hudVisible]);

  useEffect(() => {
    scheduleHideHud();
    return () => {
      if (hudTimerRef.current !== null) {
        window.clearTimeout(hudTimerRef.current);
      }
    };
  }, [scheduleHideHud]);

  useEffect(() => {
    subTracksRef.current = subTracks;
  }, [subTracks]);

  useEffect(() => {
    if (selectedSubId !== "off") {
      lastSelectedSubIdRef.current = selectedSubId;
    }
  }, [selectedSubId]);

  useEffect(() => {
    onlineSubReqRef.current += 1;
    embeddedSubAbortRef.current?.abort();
    embeddedSubAbortRef.current = null;
    activeEmbeddedRef.current = null;
    embeddedStreamingRef.current = false;
    embeddedMetaRef.current.clear();
    lastSelectedSubIdRef.current = null;
    setEmbeddedStreaming(false);
    setLoadingSubId(null);
    setSubError(null);
    setSubTracks([]);
    setSelectedSubId("off");
    setSubOffsetSecs(0);
    setDuration(0);
  }, [session.streamUrl, session.remuxToken, session.magnetToken]);

  useEffect(() => {
    mountedRef.current = true;
    const prevFocused =
      typeof document !== "undefined" ? (document.activeElement as HTMLElement | null) : null;
    previousFocusRef.current = prevFocused;
    const prevHtmlOverflow = document.documentElement.style.overflow;
    const prevBodyOverflow = document.body.style.overflow;
    document.documentElement.style.overflow = "hidden";
    document.body.style.overflow = "hidden";
    containerRef.current?.focus?.();
    return () => {
      mountedRef.current = false;
      document.documentElement.style.overflow = prevHtmlOverflow;
      document.body.style.overflow = prevBodyOverflow;
      embeddedSubAbortRef.current?.abort();
      if (session.streamUrl.startsWith("blob:") && typeof URL.revokeObjectURL === "function") {
        URL.revokeObjectURL(session.streamUrl);
      }
      if (document.pictureInPictureElement) {
        void document.exitPictureInPicture?.()?.catch?.(() => {});
      }
      if (isTauriRuntime()) {
        if (isPipRef.current) {
          void getCurrentWindow().setAlwaysOnTop(false).catch(() => {});
        }
        if (isFullscreenRef.current) {
          void getCurrentWindow().setFullscreen(false).catch(() => {});
        }
      } else if (document.fullscreenElement) {
        void document.exitFullscreen?.()?.catch?.(() => {});
      }
      prevFocused?.focus?.();
    };
  }, [session.streamUrl]);

  useEffect(() => {
    const onWinMouseMove = () => scheduleHideHud();
    const onWinResize = () => scheduleHideHud();
    window.addEventListener("mousemove", onWinMouseMove);
    window.addEventListener("resize", onWinResize);
    return () => {
      window.removeEventListener("mousemove", onWinMouseMove);
      window.removeEventListener("resize", onWinResize);
    };
  }, [scheduleHideHud]);

  const fetchOnlineSubtitles = useCallback(async () => {
    if (!session.imdbId) {
      if (mountedRef.current) {
        setOnlineSubs([]);
      }
      return;
    }
    setLoadingOnlineSubs(true);
    try {
      const subs = await api.searchOnlineSubtitles(
        session.mediaKind,
        session.imdbId,
        session.season,
        session.episode,
      );
      if (mountedRef.current) {
        setOnlineSubs(subs);
      }
    } catch {
      // Preserve UI state when subtitle endpoints time out.
    } finally {
      if (mountedRef.current) {
        setLoadingOnlineSubs(false);
      }
    }
  }, [session.mediaKind, session.imdbId, session.season, session.episode]);

  useEffect(() => {
    let active = true;
    resumeTargetRef.current = null;
    pendingHydratedRemuxOffsetRef.current = null;
    setOnlineSubs([]);
    setSubError(null);

    if (session.tmdbId > 0) {
      resumeHydratedRef.current = false;
      api
        .getWatchProgress(session.mediaKind, session.tmdbId, session.season, session.episode)
        .then((saved) => {
          if (!active) {
            return;
          }
          let awaitingRemuxRestart = false;
          if (saved) {
            const safeCeiling = saved.duration_secs > 30 ? saved.duration_secs - 15 : saved.duration_secs;
            if (saved.position_secs > 5 && saved.position_secs < safeCeiling) {
              if (useRemuxRef.current) {
                const targetOffset = Math.floor(saved.position_secs);
                if (targetOffset > 0 && targetOffset !== remuxOffsetSecsRef.current) {
                  pendingHydratedRemuxOffsetRef.current = targetOffset;
                  awaitingRemuxRestart = true;
                }
                setRemuxOffsetSecs(targetOffset);
                setCurrentTime(saved.position_secs);
              } else {
                resumeTargetRef.current = saved.position_secs;
                const video = videoRef.current;
                if (video && video.readyState >= 1) {
                  video.currentTime = saved.position_secs;
                  setCurrentTime(saved.position_secs);
                  resumeTargetRef.current = null;
                }
              }
            }
          }
          if (!awaitingRemuxRestart) {
            resumeHydratedRef.current = true;
          }
        })
        .catch(() => {
          if (active) {
            resumeHydratedRef.current = true;
          }
        });
    } else {
      resumeHydratedRef.current = true;
    }

    if (session.imdbId) {
      setLoadingOnlineSubs(true);
      api
        .searchOnlineSubtitles(session.mediaKind, session.imdbId, session.season, session.episode)
        .then((subs) => {
          if (active) {
            setOnlineSubs(subs);
          }
        })
        .catch(() => {})
        .finally(() => {
          if (active) {
            setLoadingOnlineSubs(false);
          }
        });
    } else {
      setLoadingOnlineSubs(false);
    }

    if (session.mediaKind === "Tv") {
      const lenHint = session.durationHintSecs ? Math.round(session.durationHintSecs) : null;
      api
        .fetchSkipSegments(
          session.tmdbId,
          session.season ?? 1,
          session.episode ?? 1,
          session.malId ?? null,
          lenHint,
          session.imdbId ?? null,
          Boolean(session.isAnime),
        )
        .then((segments) => {
          if (active) {
            setSkipSegments(segments);
            setDismissedSkipKey(null);
          }
        })
        .catch(() => {});
    } else {
      setSkipSegments([]);
      setDismissedSkipKey(null);
    }

    return () => {
      active = false;
    };
  }, [
    session.mediaKind,
    session.tmdbId,
    session.season,
    session.episode,
    session.imdbId,
    session.malId,
    session.isAnime,
    session.durationHintSecs,
    session.remuxUrl,
    session.needsAudioRemux,
  ]);

  useEffect(() => {
    const token = session.magnetToken;
    if (!token) {
      setMagnetStatus(null);
      return;
    }
    let active = true;
    let statusSeq = 0;
    keepMagnetAliveRef.current = false;

    const poll = () => {
      const seq = ++statusSeq;
      api
        .getMagnetStreamStatus(token)
        .then((status) => {
          if (active && seq === statusSeq) {
            setMagnetStatus(status);
          }
        })
        .catch(() => {});
    };

    poll();
    const pollMs = isTauriRuntime() ? 10_000 : 2000;
    const timer = window.setInterval(poll, pollMs);

    let unlisten: UnlistenFn | null = null;
    if (isTauriRuntime()) {
      void listen<MagnetStreamStatus>("magnet://status", (event) => {
        if (!active || !mountedRef.current) {
          return;
        }
        if (event.payload.token !== token) {
          return;
        }
        statusSeq += 1;
        setMagnetStatus(event.payload.state === "stopped" ? null : event.payload);
      })
        .then((fn) => {
          if (!active) {
            fn();
          } else {
            unlisten = fn;
          }
        })
        .catch(() => {});
    }

    return () => {
      active = false;
      window.clearInterval(timer);
      if (unlisten) {
        unlisten();
      }
      if (!keepMagnetAliveRef.current) {
        void api.stopMagnetStream(token).catch(() => {});
      }
    };
  }, [session.magnetToken]);

  useEffect(() => {
    const video = videoRef.current;
    if (!video || !activeStreamUrl) {
      return;
    }

    if (
      pendingHydratedRemuxOffsetRef.current !== null &&
      (!useRemux || remuxOffsetSecs === pendingHydratedRemuxOffsetRef.current)
    ) {
      pendingHydratedRemuxOffsetRef.current = null;
      resumeHydratedRef.current = true;
    }

    setError(null);
    setBuffering(true);
    setPlaying(false);
    setLevels([]);
    setHlsAudioTracks([]);
    setNativeAudioTracks([]);
    setCurrentLevel(-1);
    setCurrentHlsAudio(-1);
    setCurrentNativeAudio(0);

    const wantsHls =
      !useRemux && (session.isHls || activeStreamUrl.toLowerCase().includes(".m3u8"));
    let cancelled = false;
    let hls: HlsType | null = null;

    if (wantsHls) {
      void import("hls.js")
        .then(({ default: Hls }) => {
          if (cancelled) {
            return;
          }
          if (Hls.isSupported()) {
            hls = new Hls({
              enableWorker: true,
              lowLatencyMode: false,
            });
            hlsRef.current = hls;
            hls.loadSource(activeStreamUrl);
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
              setHlsAudioTracks(tracks);
              setCurrentHlsAudio(hls?.audioTrack ?? -1);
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
            video.src = activeStreamUrl;
            const playPromise = video.play?.();
            if (playPromise && typeof playPromise.catch === "function") {
              playPromise.catch(() => {});
            }
          }
        })
        .catch(() => {
          if (!cancelled) {
            setBuffering(false);
            setError("Failed to load HLS playback engine.");
          }
        });
    } else {
      video.src = activeStreamUrl;
      const playPromise = video.play?.();
      if (playPromise && typeof playPromise.catch === "function") {
        playPromise.catch(() => {});
      }
    }

    return () => {
      cancelled = true;
      const pos = useRemux
        ? remuxOffsetSecs + (video.currentTime || 0)
        : video.currentTime || 0;
      const measuredDur =
        !useRemux && Number.isFinite(video.duration) && video.duration > 0
          ? video.duration
          : effectiveDurationRef.current;
      const totalDur =
        Number.isFinite(measuredDur) && measuredDur > 0
          ? measuredDur
          : (session.durationHintSecs ?? 0);
      persistProgress(pos, totalDur);
      if (hls) {
        hls.destroy();
      }
      hlsRef.current = null;
      if (!hls) {
        video.pause?.();
        video.removeAttribute("src");
        video.load?.();
      }
    };
  }, [activeStreamUrl, useRemux, session.isHls, session.durationHintSecs, remuxOffsetSecs, persistProgress]);

  const switchRemuxMode = useCallback(
    (nextEnabled: boolean) => {
      const vid = videoRef.current;
      const livePos = vid
        ? useRemux
          ? remuxOffsetSecs + (vid.currentTime || 0)
          : vid.currentTime || 0
        : currentTime;
      const resumePos = livePos > 0 ? livePos : currentTime;
      if (nextEnabled) {
        resumeTargetRef.current = null;
        setRemuxOffsetSecs(Math.floor(resumePos));
      } else {
        resumeTargetRef.current = resumePos > 0 ? resumePos : null;
      }
      setError(null);
      setRemuxEnabled(nextEnabled);
    },
    [useRemux, remuxOffsetSecs, currentTime],
  );

  const startEmbeddedSubStream = useCallback(
    async (subIdx: number, label: string, startSecs: number) => {
      const token = session.remuxToken ?? session.magnetToken;
      if (!token) {
        return;
      }
      const trackId = `emb-${subIdx}`;
      const startParam = Math.max(0, Math.floor(startSecs));
      onlineSubReqRef.current += 1;
      embeddedSubAbortRef.current?.abort();
      const controller = new AbortController();
      embeddedSubAbortRef.current = controller;
      activeEmbeddedRef.current = { subIdx, label, startSecs: startParam };

      setSubError(null);
      setLoadingSubId(trackId);
      setSelectedSubId(trackId);

      const priorTrack = subTracksRef.current.find((t) => t.id === trackId);
      const baseVtt =
        priorTrack && priorTrack.vtt.trim().length > 10 ? priorTrack.vtt : "";
      const priorMeta = embeddedMetaRef.current.get(trackId);
      const baseRanges = priorMeta?.ranges ?? [];
      embeddedMetaRef.current.set(trackId, {
        subIdx,
        label,
        completed: priorMeta?.completed ?? false,
        ranges: mergeCoverageRanges([
          ...baseRanges,
          { startSecs: startParam, endSecs: startParam },
        ]),
      });

      if (!session.remuxUrl) {
        try {
          const vtt = await api.extractEmbeddedSubtitle(token, subIdx);
          if (controller.signal.aborted) {
            return;
          }
          setSubTracks((prev) => {
            const others = prev.filter((t) => t.id !== trackId);
            return [...others, { id: trackId, label, vtt }];
          });
          embeddedMetaRef.current.set(trackId, {
            subIdx,
            label,
            completed: true,
            ranges: [
              {
                startSecs: 0,
                endSecs: Math.max(effectiveDurationRef.current, Number.MAX_SAFE_INTEGER),
              },
            ],
          });
        } catch (err) {
          if (!controller.signal.aborted) {
            setSubError(err instanceof Error ? err.message : String(err));
          }
        } finally {
          if (!controller.signal.aborted) {
            setLoadingSubId(null);
          }
        }
        return;
      }

      setSubTracks((prev) => {
        if (prev.some((t) => t.id === trackId)) {
          return prev;
        }
        return [...prev, { id: trackId, label, vtt: "WEBVTT\n\n" }];
      });

      try {
        const streamOrigin = new URL(session.remuxUrl).origin;
        const extractUrl = `${streamOrigin}/extract-sub/${token}/${subIdx}.vtt?start=${startParam}`;
        const res = await fetch(extractUrl, { signal: controller.signal });
        if (!res.ok) {
          const msg = await res.text().catch(() => "");
          throw new Error(msg || `Embedded subtitle failed (${res.status})`);
        }
        setLoadingSubId(null);
        embeddedStreamingRef.current = true;
        setEmbeddedStreaming(true);

        const updateCoverageFromVtt = (incomingRaw: string, finished: boolean) => {
          const cues = parseVttCues(incomingRaw);
          let maxEnd = startParam;
          for (const cue of cues) {
            if (cue.endSecs > maxEnd) {
              maxEnd = cue.endSecs;
            }
          }
          if (finished && effectiveDurationRef.current > maxEnd) {
            maxEnd = effectiveDurationRef.current;
          }
          const completed =
            Boolean(embeddedMetaRef.current.get(trackId)?.completed) ||
            (finished && startParam <= 0.5);
          embeddedMetaRef.current.set(trackId, {
            subIdx,
            label,
            completed,
            ranges: mergeCoverageRanges([
              ...baseRanges,
              { startSecs: startParam, endSecs: maxEnd },
            ]),
          });
        };

        const reader = res.body?.getReader();
        if (!reader) {
          const fullText = await res.text();
          if (!controller.signal.aborted && fullText.trim()) {
            const merged = mergeVttTracks(baseVtt, fullText);
            updateCoverageFromVtt(fullText, true);
            setSubTracks((prev) => {
              const others = prev.filter((t) => t.id !== trackId);
              return [...others, { id: trackId, label, vtt: merged }];
            });
          }
          return;
        }

        const decoder = new TextDecoder();
        let accumulated = "";
        while (true) {
          const { done, value } = await reader.read();
          if (controller.signal.aborted) {
            break;
          }
          if (value && value.length > 0) {
            accumulated += decoder.decode(value, { stream: true });
          } else if (done) {
            accumulated += decoder.decode();
          }
          if ((value && value.length > 0) || done) {
            const nextVtt = mergeVttTracks(baseVtt, accumulated);
            updateCoverageFromVtt(accumulated, done);
            if (nextVtt.trim().length > 0) {
              setSubTracks((prev) => {
                const idx = prev.findIndex((t) => t.id === trackId);
                if (idx === -1) {
                  return [...prev, { id: trackId, label, vtt: nextVtt }];
                }
                const next = [...prev];
                next[idx] = { id: trackId, label, vtt: nextVtt };
                return next;
              });
            }
          }
          if (done) {
            break;
          }
        }
      } catch (err) {
        if ((err as Error)?.name !== "AbortError") {
          setSubError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        if (embeddedSubAbortRef.current === controller) {
          setLoadingSubId(null);
          embeddedStreamingRef.current = false;
          setEmbeddedStreaming(false);
        }
      }
    },
    [session.remuxToken, session.magnetToken, session.remuxUrl],
  );

  const activateEmbeddedSub = useCallback(
    async (subIdx: number, label: string, targetTimeSecs: number) => {
      onlineSubReqRef.current += 1;
      const trackId = `emb-${subIdx}`;
      const meta = embeddedMetaRef.current.get(trackId);
      const track = subTracksRef.current.find((t) => t.id === trackId);
      const parsedCues = track
        ? parseVttCues(shiftVttClient(track.vtt, subOffsetSecs))
        : [];
      const isActivelyStreamingThis =
        activeEmbeddedRef.current?.subIdx === subIdx && embeddedStreamingRef.current;

      if (activeEmbeddedRef.current && activeEmbeddedRef.current.subIdx !== subIdx) {
        embeddedSubAbortRef.current?.abort();
        activeEmbeddedRef.current = null;
        embeddedStreamingRef.current = false;
        setEmbeddedStreaming(false);
      }

      setLoadingSubId(null);
      setSelectedSubId(trackId);

      if (meta?.completed) {
        return;
      }

      const activeStart = activeEmbeddedRef.current?.startSecs ?? 0;
      const needsRestart =
        !isActivelyStreamingThis ||
        needsEmbeddedSubRestart(
          targetTimeSecs,
          activeStart,
          parsedCues,
          meta?.ranges,
          meta?.completed,
        );
      if (needsRestart) {
        await startEmbeddedSubStream(subIdx, label, Math.max(0, targetTimeSecs - 5));
      }
    },
    [startEmbeddedSubStream, subOffsetSecs],
  );

  const seekTo = useCallback(
    (targetSecs: number) => {
      const clamped = clampSeekTarget(targetSecs, effectiveDuration);
      setCurrentTime(clamped);
      if (useRemux) {
        const nextOffset = Math.floor(clamped);
        if (nextOffset === remuxOffsetSecs && videoRef.current) {
          videoRef.current.currentTime = Math.max(0, clamped - remuxOffsetSecs);
        } else {
          setRemuxOffsetSecs(nextOffset);
        }
      } else if (videoRef.current) {
        try {
          if (videoRef.current.readyState === 0 && navigator.userAgent.includes("jsdom") === false) {
            resumeTargetRef.current = clamped;
          } else {
            videoRef.current.currentTime = clamped;
          }
        } catch {
          resumeTargetRef.current = clamped;
        }
      }
      const emb = activeEmbeddedRef.current;
      if (
        emb &&
        session.remuxUrl &&
        selectedSubId === `emb-${emb.subIdx}`
      ) {
        const trackId = `emb-${emb.subIdx}`;
        const track = subTracksRef.current.find((t) => t.id === trackId);
        const parsedCues = track
          ? parseVttCues(shiftVttClient(track.vtt, subOffsetSecs))
          : [];
        const meta = embeddedMetaRef.current.get(trackId);
        if (
          needsEmbeddedSubRestart(
            clamped,
            emb.startSecs,
            parsedCues,
            meta?.ranges,
            meta?.completed,
          )
        ) {
          void startEmbeddedSubStream(emb.subIdx, emb.label, Math.max(0, clamped - 5));
        }
      }
      scheduleHideHud();
    },
    [
      effectiveDuration,
      useRemux,
      remuxOffsetSecs,
      scheduleHideHud,
      session.remuxUrl,
      selectedSubId,
      subOffsetSecs,
      startEmbeddedSubStream,
    ],
  );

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
      seekTo(currentTime + deltaSecs);
    },
    [currentTime, seekTo],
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

  const toggleFullscreen = useCallback(async () => {
    if (isTauriRuntime()) {
      try {
        const win = getCurrentWindow();
        const current = await win.isFullscreen();
        const next = !current;
        await win.setFullscreen(next);
        isFullscreenRef.current = next;
        setIsFullscreen(next);
        scheduleHideHud();
      } catch {
        // Ignore fullscreen denial in non-interactive WebView environments.
      }
      return;
    }

    const host = containerRef.current;
    if (!host) {
      return;
    }
    try {
      if (!document.fullscreenElement) {
        await host.requestFullscreen?.();
      } else {
        await document.exitFullscreen?.();
      }
    } catch {
      // Ignore fullscreen denial in non-interactive WebView environments.
    }
  }, [scheduleHideHud]);

  const togglePip = useCallback(async () => {
    const video = videoRef.current as
      | (HTMLVideoElement & { requestPictureInPicture?: () => Promise<unknown> })
      | null;
    try {
      if (isTauriRuntime()) {
        const nextPin = !isPip;
        await getCurrentWindow().setAlwaysOnTop(nextPin);
        isPipRef.current = nextPin;
        setIsPip(nextPin);
        scheduleHideHud();
        return;
      }
      if (document.pictureInPictureElement) {
        await document.exitPictureInPicture?.();
        isPipRef.current = false;
        setIsPip(false);
        scheduleHideHud();
        return;
      }
      if (video && typeof video.requestPictureInPicture === "function") {
        await video.requestPictureInPicture();
        isPipRef.current = true;
        setIsPip(true);
        scheduleHideHud();
      }
    } catch {
      // Ignore PiP denial when WebView2 or browser disallows pop-out.
    }
  }, [isPip, scheduleHideHud]);

  const cleanupOverlays = useCallback(() => {
    if (document.pictureInPictureElement) {
      void document.exitPictureInPicture?.()?.catch?.(() => {});
    }
    isPipRef.current = false;
    isFullscreenRef.current = false;
    if (isTauriRuntime()) {
      void getCurrentWindow().setAlwaysOnTop(false).catch(() => {});
      void getCurrentWindow().setFullscreen(false).catch(() => {});
    } else if (document.fullscreenElement) {
      void document.exitFullscreen?.()?.catch?.(() => {});
    }
    if (!handedOffToExternalRef.current && !discordClearedRef.current) {
      discordClearedRef.current = true;
      void api.clearDiscordActivity().catch(() => {});
    }
  }, []);

  const handleClose = useCallback(() => {
    if (videoRef.current) {
      const pos = useRemux
        ? remuxOffsetSecs + (videoRef.current.currentTime || 0)
        : videoRef.current.currentTime || 0;
      persistProgress(pos, effectiveDuration || videoRef.current.duration || 0);
    }
    cleanupOverlays();
    onClose();
  }, [useRemux, remuxOffsetSecs, persistProgress, effectiveDuration, cleanupOverlays, onClose]);

  useEffect(() => {
    discordClearedRef.current = false;
    void api
      .updateDiscordActivity(
        buildPlaybackDiscordActivity({
          title: session.title,
          subtitleLabel: session.subtitleLabel,
          mediaKind: session.mediaKind,
          season: session.season,
          episode: session.episode,
          episodeName: session.episodeName,
          posterPath: session.posterPath,
        }),
      )
      .catch(() => {});
  }, [
    session.title,
    session.subtitleLabel,
    session.mediaKind,
    session.posterPath,
    session.season,
    session.episode,
    session.episodeName,
  ]);

  useEffect(() => {
    return () => {
      if (!handedOffToExternalRef.current && !discordClearedRef.current) {
        discordClearedRef.current = true;
        void api.clearDiscordActivity().catch(() => {});
      }
    };
  }, []);

  useEffect(() => {
    const vid = videoRef.current;
    if (!vid) {
      return;
    }
    function onEnterPip() {
      setIsPip(true);
    }
    function onLeavePip() {
      setIsPip(false);
    }
    vid.addEventListener("enterpictureinpicture", onEnterPip);
    vid.addEventListener("leavepictureinpicture", onLeavePip);
    return () => {
      vid.removeEventListener("enterpictureinpicture", onEnterPip);
      vid.removeEventListener("leavepictureinpicture", onLeavePip);
    };
  }, []);

  useEffect(() => {
    if (isTauriRuntime()) {
      let mounted = true;
      void getCurrentWindow()
        .isFullscreen()
        .then((fs) => {
          if (mounted) {
            isFullscreenRef.current = fs;
            setIsFullscreen(fs);
          }
        })
        .catch(() => {});
      return () => {
        mounted = false;
      };
    }

    function onFullscreenChange() {
      const activeFs = Boolean(document.fullscreenElement);
      isFullscreenRef.current = activeFs;
      setIsFullscreen(activeFs);
    }
    document.addEventListener("fullscreenchange", onFullscreenChange);
    return () => document.removeEventListener("fullscreenchange", onFullscreenChange);
  }, []);

  const keyStateRef = useRef({
    openMenu,
    isFullscreen,
    handleClose,
    togglePlay,
    seekBy,
    volume,
    toggleMute,
    toggleFullscreen,
    togglePip,
    selectedSubId,
    subTracks,
    currentTime,
    activateEmbeddedSub,
  });
  keyStateRef.current = {
    openMenu,
    isFullscreen,
    handleClose,
    togglePlay,
    seekBy,
    volume,
    toggleMute,
    toggleFullscreen,
    togglePip,
    selectedSubId,
    subTracks,
    currentTime,
    activateEmbeddedSub,
  };

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      const st = keyStateRef.current;
      const target = event.target as HTMLElement | null;

      if (event.key === "Tab") {
        const root = containerRef.current;
        if (root) {
          const focusables = Array.from(
            root.querySelectorAll<HTMLElement>(
              'button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])',
            ),
          ).filter(
            (el) =>
              !el.closest("[inert]") &&
              (el.offsetParent !== null || el.getBoundingClientRect().width > 0),
          );
          if (focusables.length > 0) {
            const idx = focusables.indexOf(document.activeElement as HTMLElement);
            if (idx === -1) {
              event.preventDefault();
              focusables[0].focus();
            } else if (event.shiftKey && idx === 0) {
              event.preventDefault();
              focusables[focusables.length - 1].focus();
            } else if (!event.shiftKey && idx === focusables.length - 1) {
              event.preventDefault();
              focusables[0].focus();
            }
          }
        }
        return;
      }

      if (event.key === "Escape") {
        event.preventDefault();
        if (st.openMenu) {
          setOpenMenu(null);
        } else if (st.isFullscreen) {
          void st.toggleFullscreen();
        } else {
          st.handleClose();
        }
        return;
      }

      if (isTextInputElement(target)) {
        return;
      }
      if (
        isRangeInputElement(target) &&
        (event.key === "ArrowLeft" ||
          event.key === "ArrowRight" ||
          event.key === "ArrowUp" ||
          event.key === "ArrowDown")
      ) {
        return;
      }
      if (event.key === " " || event.key.toLowerCase() === "k") {
        event.preventDefault();
        st.togglePlay();
        return;
      }
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        st.seekBy(-10);
        return;
      }
      if (event.key === "ArrowRight") {
        event.preventDefault();
        st.seekBy(10);
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        const nextVol = Math.min(1, Number((st.volume + 0.1).toFixed(2)));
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
        const nextVol = Math.max(0, Number((st.volume - 0.1).toFixed(2)));
        setVolume(nextVol);
        if (videoRef.current) {
          videoRef.current.volume = nextVol;
        }
        return;
      }
      if (event.key.toLowerCase() === "m") {
        event.preventDefault();
        st.toggleMute();
        return;
      }
      if (event.key.toLowerCase() === "f") {
        event.preventDefault();
        void st.toggleFullscreen();
        return;
      }
      if (event.key.toLowerCase() === "p") {
        event.preventDefault();
        void st.togglePip();
        return;
      }
      if (event.key.toLowerCase() === "c") {
        event.preventDefault();
        if (st.selectedSubId !== "off") {
          onlineSubReqRef.current += 1;
          embeddedSubAbortRef.current?.abort();
          activeEmbeddedRef.current = null;
          embeddedStreamingRef.current = false;
          setEmbeddedStreaming(false);
          setLoadingSubId(null);
          setSelectedSubId("off");
        } else if (st.subTracks.length > 0) {
          const preferredId =
            lastSelectedSubIdRef.current &&
            st.subTracks.some((t) => t.id === lastSelectedSubIdRef.current)
              ? lastSelectedSubIdRef.current
              : st.subTracks[0].id;
          const targetTrack =
            st.subTracks.find((t) => t.id === preferredId) ?? st.subTracks[0];
          if (targetTrack.id.startsWith("emb-")) {
            const subIdx = Number.parseInt(targetTrack.id.slice(4), 10);
            if (Number.isFinite(subIdx)) {
              void st.activateEmbeddedSub(subIdx, targetTrack.label, st.currentTime);
              return;
            }
          }
          onlineSubReqRef.current += 1;
          setLoadingSubId(null);
          setSelectedSubId(targetTrack.id);
        } else {
          setOpenMenu("cc");
        }
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const safeSkipSegments = useMemo(
    () => sanitizeSkipSegments(skipSegments, effectiveDuration),
    [skipSegments, effectiveDuration],
  );

  const activeSkipSegment = useMemo(() => {
    return safeSkipSegments.find((seg) => {
      const segKey = `${seg.kind}:${seg.start_secs}:${seg.end_secs}`;
      return (
        segKey !== dismissedSkipKey &&
        currentTime >= seg.start_secs &&
        currentTime < seg.end_secs - 0.5
      );
    });
  }, [safeSkipSegments, currentTime, dismissedSkipKey]);

  const handleSkipActiveSegment = useCallback(() => {
    if (!activeSkipSegment) {
      return;
    }
    const action = computeSafeSkipAction(
      activeSkipSegment,
      effectiveDuration,
      Boolean(hasNextEpisode && onNextEpisode),
    );
    if (action.action === "next_episode" && onNextEpisode) {
      onNextEpisode();
      return;
    }
    if (action.action === "seek") {
      seekTo(action.targetSecs);
    }
  }, [activeSkipSegment, effectiveDuration, hasNextEpisode, onNextEpisode, seekTo]);

  useEffect(() => {
    function onSkipHotkey(event: KeyboardEvent) {
      const target = event.target as HTMLElement | null;
      if (isTextInputElement(target)) {
        return;
      }
      if (event.key.toLowerCase() === "s" && activeSkipSegment) {
        event.preventDefault();
        handleSkipActiveSegment();
      }
    }
    window.addEventListener("keydown", onSkipHotkey);
    return () => window.removeEventListener("keydown", onSkipHotkey);
  }, [activeSkipSegment, handleSkipActiveSegment]);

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
    return activeCues
      .filter((cue) => currentTime >= cue.startSecs && currentTime <= cue.endSecs)
      .map((cue) => cue.text)
      .join("\n");
  }, [activeCues, currentTime]);

  const filteredOnlineSubs = useMemo(() => {
    const list =
      subLangFilter === "all"
        ? onlineSubs
        : onlineSubs.filter((s) => s.lang === subLangFilter);
    return list.slice(0, 24);
  }, [onlineSubs, subLangFilter]);

  async function handleSubtitleFileChange(event: React.ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) {
      return;
    }
    onlineSubReqRef.current += 1;
    embeddedSubAbortRef.current?.abort();
    activeEmbeddedRef.current = null;
    embeddedStreamingRef.current = false;
    setEmbeddedStreaming(false);
    setLoadingSubId(null);
    setSubError(null);
    try {
      const raw = await file.text();
      const vtt = await api.convertSubtitleText(raw);
      const id = `local-${Date.now()}`;
      setSubTracks((prev) => [...prev, { id, label: file.name, vtt }]);
      setSelectedSubId(id);
      setOpenMenu("cc");
    } catch (err) {
      setSubError(err instanceof Error ? err.message : String(err));
    } finally {
      event.target.value = "";
    }
  }

  async function handleSelectOnlineSub(sub: OnlineSubtitleItem) {
    const reqId = ++onlineSubReqRef.current;
    embeddedSubAbortRef.current?.abort();
    activeEmbeddedRef.current = null;
    embeddedStreamingRef.current = false;
    setEmbeddedStreaming(false);
    const trackId = `online-${sub.id}`;
    const existing = subTracksRef.current.find((t) => t.id === trackId);
    if (existing) {
      setLoadingSubId(null);
      setSubError(null);
      setSelectedSubId(existing.id);
      return;
    }
    setLoadingSubId(sub.id);
    setSubError(null);
    try {
      const vtt = await api.fetchSubtitleVtt(sub.url);
      if (!mountedRef.current || reqId !== onlineSubReqRef.current) {
        return;
      }
      setSubTracks((prev) => [
        ...prev.filter((t) => t.id !== trackId),
        { id: trackId, label: `${sub.lang_label} (${sub.source})`, vtt },
      ]);
      setSelectedSubId(trackId);
    } catch (err) {
      if (!mountedRef.current || reqId !== onlineSubReqRef.current) {
        return;
      }
      setSubError(err instanceof Error ? err.message : String(err));
    } finally {
      if (mountedRef.current && reqId === onlineSubReqRef.current) {
        setLoadingSubId(null);
      }
    }
  }

  async function handleSelectEmbeddedSub(subIdx: number, label: string) {
    await activateEmbeddedSub(subIdx, label, currentTime);
  }

  function handleScrubClick(event: React.MouseEvent<HTMLDivElement>) {
    const bar = scrubRef.current;
    if (!bar || !effectiveDuration) {
      return;
    }
    const rect = bar.getBoundingClientRect();
    const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / Math.max(1, rect.width)));
    seekTo(ratio * effectiveDuration);
  }

  function handleScrubMove(event: React.MouseEvent<HTMLDivElement>) {
    const bar = scrubRef.current;
    if (!bar || !effectiveDuration) {
      return;
    }
    const rect = bar.getBoundingClientRect();
    const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / Math.max(1, rect.width)));
    setHoverPct(ratio * 100);
    setHoverTime(ratio * effectiveDuration);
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

  function handleHlsAudioSelect(trackIdx: number) {
    setCurrentHlsAudio(trackIdx);
    if (hlsRef.current) {
      hlsRef.current.audioTrack = trackIdx;
    }
  }

  const syncNativeAudioTracks = useCallback(
    (vid: HTMLVideoElement, preferredIdx: number) => {
      type NativeAudioTrackLike = {
        enabled: boolean;
        label?: string;
        language?: string;
      };
      const nativeList = (vid as unknown as { audioTracks?: ArrayLike<NativeAudioTrackLike> })
        .audioTracks;
      if (!nativeList || nativeList.length <= 1) {
        setNativeAudioTracks([]);
        return;
      }
      const targetIdx = preferredIdx < nativeList.length ? preferredIdx : 0;
      const options: AudioTrackOption[] = [];
      for (let i = 0; i < nativeList.length; i += 1) {
        const track = nativeList[i];
        track.enabled = i === targetIdx;
        const lang = track.language?.trim();
        const label = track.label?.trim();
        options.push({
          index: i,
          label:
            label && lang
              ? `${lang.toUpperCase()} • ${label}`
              : label || (lang ? lang.toUpperCase() : `Track ${i + 1}`),
        });
      }
      setNativeAudioTracks(options);
      setCurrentNativeAudio(targetIdx);
    },
    [],
  );

  function handleNativeAudioSelect(trackIdx: number) {
    setCurrentNativeAudio(trackIdx);
    if (videoRef.current) {
      syncNativeAudioTracks(videoRef.current, trackIdx);
    }
  }

  const playedPct = effectiveDuration > 0 ? Math.min(100, (currentTime / effectiveDuration) * 100) : 0;
  const bufferedPct =
    effectiveDuration > 0 ? Math.min(100, (bufferedEnd / effectiveDuration) * 100) : 0;
  const probedAudioTracks = session.audioTracks ?? [];
  const embeddedSubs = session.embeddedSubs ?? [];

  const modalContent = (
    <div
      ref={containerRef}
      tabIndex={-1}
      data-streambert-player="true"
      role="dialog"
      aria-modal="true"
      aria-label={`Playing ${session.title}`}
      onMouseMove={scheduleHideHud}
      onPointerMove={scheduleHideHud}
      className="fixed inset-0 z-[9999] h-screen w-screen overflow-hidden bg-black text-ink select-none focus:outline-none"
    >
      <video
        ref={videoRef}
        playsInline
        controlsList="nofullscreen noplaybackrate"
        className="pointer-events-none absolute inset-0 z-0 h-full w-full max-h-screen max-w-screen object-contain"
        onLoadedMetadata={(e) => {
          const vid = e.currentTarget;
          if (!useRemux && Number.isFinite(vid.duration) && vid.duration > 0) {
            setDuration(vid.duration);
          }
          if (!useRemux && resumeTargetRef.current !== null) {
            vid.currentTime = resumeTargetRef.current;
            setCurrentTime(resumeTargetRef.current);
            resumeTargetRef.current = null;
          }
          syncNativeAudioTracks(vid, currentNativeAudio);
          vid.volume = volume;
          vid.muted = muted;
          vid.playbackRate = playbackRate;
          setBuffering(false);
        }}
        onWaiting={() => setBuffering(true)}
        onPlaying={(e) => {
          syncNativeAudioTracks(e.currentTarget, currentNativeAudio);
          setBuffering(false);
          setPlaying(true);
        }}
        onPause={() => {
          setPlaying(false);
          setHudVisible(true);
          if (videoRef.current) {
            const pos = useRemux
              ? remuxOffsetSecs + (videoRef.current.currentTime || 0)
              : videoRef.current.currentTime || 0;
            persistProgress(pos, effectiveDuration || videoRef.current.duration || 0);
          }
        }}
        onTimeUpdate={(e) => {
          const vid = e.currentTarget;
          const rawPos = vid.currentTime || 0;
          const effectivePos = useRemux ? remuxOffsetSecs + rawPos : rawPos;
          setCurrentTime(effectivePos);
          if (!useRemux && Number.isFinite(vid.duration) && vid.duration > 0) {
            setDuration(vid.duration);
          }
          if (vid.buffered && vid.buffered.length > 0) {
            const end = vid.buffered.end(vid.buffered.length - 1);
            setBufferedEnd(useRemux ? remuxOffsetSecs + end : end);
          }
          const nowMs = Date.now();
          if (nowMs - lastSavedAtRef.current >= 10000) {
            lastSavedAtRef.current = nowMs;
            persistProgress(effectivePos, effectiveDuration || vid.duration || 0);
          }
        }}
        onEnded={() => {
          setPlaying(false);
          setHudVisible(true);
          if (hasNextEpisode && onNextEpisode) {
            cleanupOverlays();
            onNextEpisode();
          }
        }}
        onError={() => {
          setBuffering(false);
          if (useRemux) {
            setError("FFmpeg audio remux could not start. Check FFmpeg in Settings or use MPV/VLC.");
          } else {
            setError("Could not decode or stream this video URL.");
          }
        }}
      />

      {/* Interactive Surface above <video> so hardware video overlays never swallow events */}
      <div
        aria-hidden="true"
        onClick={togglePlay}
        onDoubleClick={() => void toggleFullscreen()}
        onMouseMove={scheduleHideHud}
        onPointerMove={scheduleHideHud}
        className="absolute inset-0 z-10 cursor-pointer"
      />

      {/* Top HUD */}
      <div
        ref={topHudRef}
        className={`pointer-events-none absolute inset-x-0 top-0 z-20 [transform:translateZ(0)] flex items-center justify-between gap-4 bg-gradient-to-b from-black/85 via-black/40 to-transparent px-6 py-5 transition-opacity duration-200 ${
          hudVisible ? "opacity-100" : "opacity-0"
        }`}
      >
        <div
          className={`flex min-w-0 flex-1 items-center gap-4 ${
            hudVisible ? "pointer-events-auto" : "pointer-events-none"
          }`}
        >
          <Button variant="secondary" size="sm" onClick={handleClose} className="shrink-0">
            <ArrowLeft size={16} aria-hidden="true" />
            <span>Exit Player</span>
          </Button>
          <div className="min-w-0 flex-1">
            <h2 className="truncate font-display text-[18px] font-semibold text-ink">
              {session.title}
            </h2>
            {session.subtitleLabel ? (
              <p className="truncate text-[13px] text-ink-muted">{session.subtitleLabel}</p>
            ) : null}
          </div>
        </div>

        <div
          className={`flex shrink-0 items-center gap-2 ${
            hudVisible ? "pointer-events-auto" : "pointer-events-none"
          }`}
        >
          {probedAudioTracks.length > 1 ? (
            <button
              type="button"
              onClick={() => setOpenMenu("settings")}
              className="rounded-[4px] border border-white/15 bg-black/70 px-2.5 py-1 text-[11px] font-medium text-ink transition-colors hover:border-brass/60 hover:text-brass"
            >
              Audio: {probedAudioTracks[remuxAudioIdx]?.label ?? `Track ${remuxAudioIdx + 1}`}
            </button>
          ) : !useRemux && nativeAudioTracks.length > 1 ? (
            <button
              type="button"
              onClick={() => setOpenMenu("settings")}
              className="rounded-[4px] border border-white/15 bg-black/70 px-2.5 py-1 text-[11px] font-medium text-ink transition-colors hover:border-brass/60 hover:text-brass"
            >
              Audio: {nativeAudioTracks[currentNativeAudio]?.label ?? `Track ${currentNativeAudio + 1}`}
            </button>
          ) : null}
          {useRemux ? (
            <span className="rounded-[4px] border border-brass/35 bg-brass/15 px-2.5 py-1 text-[11px] font-medium text-brass">
              AAC Audio Remux
            </span>
          ) : null}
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
                void api
                  .launchExternalPlayer(
                    player.kind,
                    session.streamUrl,
                    currentTime,
                    session.title,
                    session.referer ?? null,
                  )
                  .then(() => {
                    handedOffToExternalRef.current = true;
                    void api
                      .updateDiscordActivity(
                        buildPlaybackDiscordActivity({
                          title: session.title,
                          subtitleLabel: session.subtitleLabel,
                          mediaKind: session.mediaKind,
                          season: session.season,
                          episode: session.episode,
                          episodeName: session.episodeName,
                          posterPath: session.posterPath,
                          externalPlayerName: player.name,
                        }),
                      )
                      .catch(() => {});
                  })
                  .catch((err) => setError(err instanceof Error ? err.message : String(err)));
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
              {useRemux ? (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => switchRemuxMode(false)}
                >
                  Try direct stream
                </Button>
              ) : session.remuxUrl ? (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => switchRemuxMode(true)}
                >
                  Try AAC remux
                </Button>
              ) : null}
              {externalPlayers.map((player) => (
                <Button
                  key={player.kind}
                  variant="secondary"
                  size="sm"
                  onClick={() => {
                    keepMagnetAliveRef.current = true;
                    void api
                      .launchExternalPlayer(
                        player.kind,
                        session.streamUrl,
                        currentTime,
                        session.title,
                        session.referer ?? null,
                      )
                      .then(() => {
                        handedOffToExternalRef.current = true;
                        void api
                          .updateDiscordActivity(
                            buildPlaybackDiscordActivity({
                              title: session.title,
                              subtitleLabel: session.subtitleLabel,
                              mediaKind: session.mediaKind,
                              season: session.season,
                              episode: session.episode,
                              episodeName: session.episodeName,
                              posterPath: session.posterPath,
                              externalPlayerName: player.name,
                            }),
                          )
                          .catch(() => {});
                      })
                      .catch((err) => setError(err instanceof Error ? err.message : String(err)));
                  }}
                >
                  Open in {player.name}
                </Button>
              ))}
              <Button variant="primary" size="sm" onClick={handleClose}>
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
        <div
          className={`pointer-events-none absolute inset-x-0 z-30 [transform:translateZ(0)] flex justify-center px-6 transition-[bottom] duration-200 ${
            hudVisible ? "bottom-28" : "bottom-10"
          }`}
        >
          <div
            className="max-w-3xl whitespace-pre-line rounded-[4px] bg-black/75 px-4 py-1.5 text-center font-sans font-medium text-white shadow-lg [text-shadow:0_2px_6px_rgba(0,0,0,0.95)]"
            style={{ fontSize: `${subSizePx}px`, lineHeight: 1.35 }}
          >
            {activeCueText}
          </div>
        </div>
      ) : null}

      {/* Skip Intro / Outro CTA */}
      {activeSkipSegment ? (
        <div className="absolute right-8 bottom-24 z-30 [transform:translateZ(0)] flex items-center gap-1.5">
          <Button variant="primary" size="sm" onClick={handleSkipActiveSegment}>
            <SkipForward size={14} aria-hidden="true" />
            <span>{formatSkipButtonLabel(activeSkipSegment.kind)}</span>
          </Button>
          <button
            type="button"
            aria-label="Dismiss skip button"
            onClick={() =>
              setDismissedSkipKey(
                `${activeSkipSegment.kind}:${activeSkipSegment.start_secs}:${activeSkipSegment.end_secs}`,
              )
            }
            className="grid h-8 w-8 place-items-center rounded-[4px] border border-white/15 bg-black/75 text-ink-muted transition-colors hover:text-ink"
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      ) : null}

      {/* Bottom HUD */}
      <div
        ref={bottomHudRef}
        className={`absolute inset-x-0 bottom-0 z-20 [transform:translateZ(0)] flex flex-col gap-3 bg-gradient-to-t from-black/90 via-black/60 to-transparent px-6 pt-10 pb-5 transition-opacity duration-200 ${
          hudVisible ? "opacity-100" : "pointer-events-none opacity-0"
        }`}
      >
        <div
          ref={scrubRef}
          role="slider"
          aria-label="Seek timeline"
          aria-valuemin={0}
          aria-valuemax={Math.round(effectiveDuration)}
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
            {effectiveDuration > 0
              ? safeSkipSegments.map((seg, idx) => {
                  const left = Math.max(0, Math.min(100, (seg.start_secs / effectiveDuration) * 100));
                  const width = Math.max(
                    0.5,
                    Math.min(
                      100 - left,
                      ((seg.end_secs - seg.start_secs) / effectiveDuration) * 100,
                    ),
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
              className="hidden w-20 accent-[#e1b866] sm:block"
            />

            <span className="ml-1 text-[13px] text-ink-muted tabular-nums">
              {formatClock(currentTime)} / {formatClock(effectiveDuration)}
            </span>
          </div>

          <div className="flex items-center gap-2">
            {hasNextEpisode && onNextEpisode ? (
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  cleanupOverlays();
                  onNextEpisode();
                }}
              >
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
              variant={isPip ? "secondary" : "ghost"}
              size="sm"
              aria-label={isPip ? "Exit Picture-in-Picture" : "Picture-in-Picture"}
              onClick={() => void togglePip()}
            >
              <PictureInPicture2 size={16} />
            </Button>

            <Button
              variant="ghost"
              size="sm"
              aria-label={isFullscreen ? "Exit fullscreen" : "Fullscreen"}
              onClick={() => void toggleFullscreen()}
            >
              {isFullscreen ? <Minimize size={16} /> : <Maximize size={16} />}
            </Button>
          </div>

          {/* Captions popover */}
          {openMenu === "cc" ? (
            <div
              role="region"
              aria-label="Subtitle controls"
              className="absolute right-12 bottom-12 z-40 [transform:translateZ(0)] max-h-[70vh] w-80 space-y-3 overflow-y-auto rounded-[4px] border border-white/10 bg-elevated p-4 text-[13px] shadow-2xl"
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

              {subError ? (
                <div className="rounded-[4px] bg-red-500/15 px-2.5 py-1.5 text-[12px] text-red-300">
                  {subError}
                </div>
              ) : null}

              <div className="space-y-1">
                <button
                  type="button"
                  onClick={() => {
                    onlineSubReqRef.current += 1;
                    embeddedSubAbortRef.current?.abort();
                    activeEmbeddedRef.current = null;
                    embeddedStreamingRef.current = false;
                    setEmbeddedStreaming(false);
                    setLoadingSubId(null);
                    setSelectedSubId("off");
                  }}
                  className={`block w-full rounded-[4px] px-2.5 py-1.5 text-left ${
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
                    onClick={() => {
                      if (track.id.startsWith("emb-")) {
                        const subIdx = Number.parseInt(track.id.slice(4), 10);
                        if (Number.isFinite(subIdx)) {
                          void activateEmbeddedSub(subIdx, track.label, currentTime);
                          return;
                        }
                      }
                      onlineSubReqRef.current += 1;
                      embeddedSubAbortRef.current?.abort();
                      activeEmbeddedRef.current = null;
                      embeddedStreamingRef.current = false;
                      setEmbeddedStreaming(false);
                      setLoadingSubId(null);
                      setSelectedSubId(track.id);
                    }}
                    className={`block w-full truncate rounded-[4px] px-2.5 py-1.5 text-left ${
                      selectedSubId === track.id
                        ? "bg-brass text-void font-medium"
                        : "text-ink-muted hover:bg-surface hover:text-ink"
                    }`}
                  >
                    {track.label}
                  </button>
                ))}
              </div>

              <div className="flex flex-col gap-2 border-t border-white/[0.08] pt-2">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[11px] font-semibold uppercase tracking-wide text-ink-muted">
                    Online Subtitles
                  </span>
                  {onlineSubs.length > 0 ? (
                    <div className="flex gap-1">
                      {SUB_LANG_FILTERS.map((lf) => (
                        <button
                          key={lf.id}
                          type="button"
                          onClick={() => setSubLangFilter(lf.id)}
                          className={`rounded-[3px] px-1.5 py-0.5 text-[11px] ${
                            subLangFilter === lf.id
                              ? "bg-brass text-void font-medium"
                              : "bg-surface text-ink-muted hover:text-ink"
                          }`}
                        >
                          {lf.label}
                        </button>
                      ))}
                    </div>
                  ) : session.imdbId && !loadingOnlineSubs ? (
                    <button
                      type="button"
                      onClick={() => void fetchOnlineSubtitles()}
                      className="rounded-[3px] bg-surface px-2 py-0.5 text-[11px] text-ink-muted hover:text-ink"
                    >
                      Retry
                    </button>
                  ) : null}
                </div>

                {loadingOnlineSubs ? (
                  <p className="text-[12px] text-ink-muted">Searching OpenSubtitles...</p>
                ) : !session.imdbId ? (
                  <p className="text-[12px] text-ink-muted">
                    No IMDb ID for this stream — load a local subtitle file instead.
                  </p>
                ) : onlineSubs.length === 0 ? (
                  <p className="text-[12px] text-ink-muted">
                    No OpenSubtitles found for this title.
                  </p>
                ) : filteredOnlineSubs.length === 0 ? (
                  <p className="text-[12px] text-ink-muted">
                    No online subtitles match this language filter.
                  </p>
                ) : (
                  <div className="cinema-rail max-h-40 space-y-1 overflow-y-auto pr-1">
                    {filteredOnlineSubs.map((sub) => {
                      const tid = `online-${sub.id}`;
                      return (
                        <button
                          key={sub.id}
                          type="button"
                          disabled={loadingSubId === sub.id}
                          onClick={() => void handleSelectOnlineSub(sub)}
                          className={`flex w-full items-center justify-between gap-2 rounded-[4px] px-2.5 py-1.5 text-left ${
                            selectedSubId === tid
                              ? "bg-brass text-void font-medium"
                              : "bg-surface text-ink-muted hover:text-ink"
                          }`}
                        >
                          <span className="truncate">{sub.lang_label}</span>
                          <span className="shrink-0 text-[11px] opacity-75">
                            {loadingSubId === sub.id ? "Loading..." : sub.source}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>

              {embeddedSubs.length > 0 ? (
                <div className="flex flex-col gap-1.5 border-t border-white/[0.08] pt-2">
                  <span className="text-[11px] font-semibold uppercase tracking-wide text-ink-muted">
                    Embedded Tracks ({embeddedSubs.length})
                  </span>
                  <div className="cinema-rail max-h-40 space-y-1 overflow-y-auto pr-1">
                    {embeddedSubs.map((sub) => {
                      const tid = `emb-${sub.sub_idx}`;
                      return (
                        <button
                          key={sub.sub_idx}
                          type="button"
                          disabled={loadingSubId === tid}
                          onClick={() => void handleSelectEmbeddedSub(sub.sub_idx, sub.label)}
                          className={`block w-full truncate rounded-[4px] px-2.5 py-1.5 text-left leading-snug ${
                            selectedSubId === tid
                              ? "bg-brass text-void font-medium"
                              : "bg-surface text-ink-muted hover:text-ink"
                          }`}
                        >
                          {loadingSubId === tid
                            ? "Connecting..."
                            : embeddedStreaming && selectedSubId === tid
                              ? `${sub.label} • Streaming`
                              : sub.label}
                        </button>
                      );
                    })}
                  </div>
                </div>
              ) : null}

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
              className="cinema-rail absolute right-0 bottom-12 z-40 [transform:translateZ(0)] max-h-[70vh] w-72 space-y-3 overflow-y-auto rounded-[4px] border border-white/10 bg-elevated p-4 text-[13px] shadow-2xl"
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

              {session.remuxUrl ? (
                <div className="flex flex-col gap-2 border-t border-white/[0.08] pt-2">
                  <div className="font-display text-[13px] font-semibold text-ink">
                    Audio & Codec Engine
                  </div>
                  <button
                    type="button"
                    onClick={() => switchRemuxMode(!remuxEnabled)}
                    className={`rounded-[4px] px-2.5 py-1.5 text-left ${
                      remuxEnabled
                        ? "bg-brass text-void font-medium"
                        : "bg-surface text-ink-muted hover:text-ink"
                    }`}
                  >
                    AAC Audio Remux: {remuxEnabled ? "On (Fixed AC3/DTS)" : "Off (Direct)"}
                  </button>
                  {remuxEnabled ? (
                    <button
                      type="button"
                      onClick={() => {
                        setRemuxOffsetSecs(Math.floor(currentTime));
                        setForceVideoTranscode((prev) => !prev);
                      }}
                      className={`rounded-[4px] px-2.5 py-1.5 text-left ${
                        forceVideoTranscode
                          ? "bg-brass text-void font-medium"
                          : "bg-surface text-ink-muted hover:text-ink"
                      }`}
                    >
                      H.264 Video Fallback: {forceVideoTranscode ? "On" : "Copy"}
                    </button>
                  ) : null}
                </div>
              ) : null}

              {probedAudioTracks.length > 1 || (probedAudioTracks.length > 0 && useRemux) ? (
                <div className="border-t border-white/[0.08] pt-2">
                  <div className="mb-1.5 font-display text-[13px] font-semibold text-ink">
                    Audio track
                  </div>
                  <div className="flex flex-col gap-1">
                    {probedAudioTracks.map((tr) => (
                      <button
                        key={tr.audio_idx}
                        type="button"
                        onClick={() => {
                          resumeTargetRef.current = null;
                          setRemuxEnabled(true);
                          setRemuxOffsetSecs(Math.floor(currentTime));
                          setRemuxAudioIdx(tr.audio_idx);
                        }}
                        className={`rounded-[4px] px-2 py-1 text-left ${
                          remuxAudioIdx === tr.audio_idx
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

              {hlsAudioTracks.length > 1 ? (
                <div className="border-t border-white/[0.08] pt-2">
                  <div className="mb-1.5 font-display text-[13px] font-semibold text-ink">
                    Audio track
                  </div>
                  <div className="flex flex-col gap-1">
                    {hlsAudioTracks.map((tr) => (
                      <button
                        key={tr.index}
                        type="button"
                        onClick={() => handleHlsAudioSelect(tr.index)}
                        className={`rounded-[4px] px-2 py-1 text-left ${
                          currentHlsAudio === tr.index
                            ? "bg-brass text-void font-medium"
                            : "bg-surface text-ink-muted hover:text-ink"
                        }`}
                      >
                        {tr.label}
                      </button>
                    ))}
                  </div>
                </div>
              ) : !useRemux && nativeAudioTracks.length > 1 ? (
                <div className="border-t border-white/[0.08] pt-2">
                  <div className="mb-1.5 font-display text-[13px] font-semibold text-ink">
                    Audio track
                  </div>
                  <div className="flex flex-col gap-1">
                    {nativeAudioTracks.map((tr) => (
                      <button
                        key={tr.index}
                        type="button"
                        onClick={() => handleNativeAudioSelect(tr.index)}
                        className={`rounded-[4px] px-2 py-1 text-left ${
                          currentNativeAudio === tr.index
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

  return typeof document !== "undefined" ? createPortal(modalContent, document.body) : modalContent;
}
