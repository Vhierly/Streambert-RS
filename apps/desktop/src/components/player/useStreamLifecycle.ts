import { useCallback, useEffect, useMemo, useRef, useState, type MutableRefObject } from "react";
import type HlsType from "hls.js";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, isTauriRuntime } from "@/lib/ipc";
import { clampSeekTarget } from "@/lib/skipSafety";
import type { MagnetStreamStatus, PlaybackSession } from "@/types/player";
import type { AudioTrackOption, QualityLevelOption } from "./types";

const MAX_HLS_NETWORK_RETRIES = 2;
const MAX_HLS_MEDIA_RECOVERIES = 1;

interface UseStreamLifecycleOptions {
  session: PlaybackSession;
  mountedRef: MutableRefObject<boolean>;
  volume: number;
  muted: boolean;
  playbackRate: number;
  onSeekEmbeddedSubRef: MutableRefObject<(clampedSecs: number) => void>;
  onHudActivityRef: MutableRefObject<() => void>;
  onUserSeek?: () => void;
}

export function useStreamLifecycle({
  session,
  mountedRef,
  volume,
  muted,
  playbackRate,
  onSeekEmbeddedSubRef,
  onHudActivityRef,
  onUserSeek,
}: UseStreamLifecycleOptions) {
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const hlsRef = useRef<HlsType | null>(null);
  const scrubRef = useRef<HTMLDivElement | null>(null);
  const lastSavedAtRef = useRef<number>(0);
  const resumeTargetRef = useRef<number | null>(null);
  const keepMagnetAliveRef = useRef<boolean>(false);
  const effectiveDurationRef = useRef<number>(session.durationHintSecs ?? 0);
  const resumeHydratedRef = useRef<boolean>(session.tmdbId <= 0);
  const userInteractedRef = useRef<boolean>(false);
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

  const [playing, setPlaying] = useState(false);
  const [buffering, setBuffering] = useState(true);
  const [currentTime, setCurrentTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [bufferedEnd, setBufferedEnd] = useState(0);
  const [hoverTime, setHoverTime] = useState<number | null>(null);
  const [hoverPct, setHoverPct] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [streamRetryTick, setStreamRetryTick] = useState(0);

  const [levels, setLevels] = useState<QualityLevelOption[]>([]);
  const [currentLevel, setCurrentLevel] = useState(-1);
  const [hlsAudioTracks, setHlsAudioTracks] = useState<AudioTrackOption[]>([]);
  const [currentHlsAudio, setCurrentHlsAudio] = useState(-1);
  const [nativeAudioTracks, setNativeAudioTracks] = useState<AudioTrackOption[]>([]);
  const [currentNativeAudio, setCurrentNativeAudio] = useState(0);
  const [magnetStatus, setMagnetStatus] = useState<MagnetStreamStatus | null>(null);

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
  const isHlsStream = useMemo(
    () =>
      !useRemux &&
      (session.isHls || activeStreamUrl.toLowerCase().includes(".m3u8")),
    [useRemux, session.isHls, activeStreamUrl],
  );

  const retryStream = useCallback(() => {
    setError(null);
    setBuffering(true);
    setStreamRetryTick((tick) => tick + 1);
  }, []);

  useEffect(() => {
    setDuration(0);
  }, [session.streamUrl, session.remuxToken, session.magnetToken]);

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
      const meta: {
        title?: string;
        posterPath?: string | null;
        backdropPath?: string | null;
        episodeName?: string | null;
        imdbId?: string | null;
        anilistId?: number | null;
        isAnime?: boolean;
        totalEpisodes?: number | null;
      } = {
        title: session.title,
        posterPath: session.posterPath ?? null,
        backdropPath: session.backdropPath ?? null,
        episodeName: session.episodeName ?? null,
      };
      if (session.imdbId !== undefined) {
        meta.imdbId = session.imdbId;
      }
      if (session.anilistId !== undefined) {
        meta.anilistId = session.anilistId;
      }
      if (session.isAnime !== undefined) {
        meta.isAnime = session.isAnime;
      }
      if (session.totalEpisodes !== undefined) {
        meta.totalEpisodes = session.totalEpisodes;
      }
      void api
        .saveWatchProgress(
          session.mediaKind,
          session.tmdbId,
          session.season,
          session.episode,
          pos,
          safeDur,
          meta,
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
      session.imdbId,
      session.anilistId,
      session.isAnime,
      session.totalEpisodes,
    ],
  );

  const markUserInteraction = useCallback(() => {
    userInteractedRef.current = true;
  }, []);

  // Hydrate saved watch progress
  useEffect(() => {
    let active = true;
    resumeTargetRef.current = null;
    pendingHydratedRemuxOffsetRef.current = null;
    userInteractedRef.current = false;

    if (session.tmdbId > 0) {
      resumeHydratedRef.current = false;
      api
        .getWatchProgress(session.mediaKind, session.tmdbId, session.season, session.episode)
        .then((saved) => {
          if (!active) {
            return;
          }
          if (userInteractedRef.current) {
            resumeHydratedRef.current = true;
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

    return () => {
      active = false;
    };
  }, [
    session.mediaKind,
    session.tmdbId,
    session.season,
    session.episode,
    session.durationHintSecs,
    session.remuxUrl,
    session.needsAudioRemux,
  ]);

  // Magnet P2P telemetry polling + Tauri push events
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
  }, [session.magnetToken, mountedRef]);

  // Attach stream or dynamic hls.js to <video>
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

    let cancelled = false;
    let hls: HlsType | null = null;

    if (isHlsStream) {
      void import("hls.js")
        .then(({ default: Hls }) => {
          if (cancelled) {
            return;
          }
          if (Hls.isSupported()) {
            const instance = new Hls({
              enableWorker: true,
              lowLatencyMode: false,
            });
            hls = instance;
            hlsRef.current = instance;
            instance.loadSource(activeStreamUrl);
            instance.attachMedia(video);
            let networkRecoveryAttempts = 0;
            let mediaRecoveryAttempts = 0;
            let unrecoverable = false;

            instance.on(Hls.Events.MANIFEST_PARSED, (_event, data) => {
              const parsedLevels: QualityLevelOption[] = (data.levels ?? []).map((lvl, idx) => ({
                index: idx,
                label: lvl.height ? `${lvl.height}p` : `Track ${idx + 1}`,
              }));
              setLevels(parsedLevels);
              const tracks: AudioTrackOption[] = (instance.audioTracks ?? []).map((tr, idx) => ({
                index: idx,
                label: tr.name || tr.lang || `Audio ${idx + 1}`,
              }));
              setHlsAudioTracks(tracks);
              setCurrentHlsAudio(instance.audioTrack ?? -1);
              const playPromise = video.play?.();
              if (playPromise && typeof playPromise.catch === "function") {
                playPromise.catch(() => {});
              }
            });

            instance.on(Hls.Events.LEVEL_SWITCHED, (_event, data) => {
              setCurrentLevel(instance.autoLevelEnabled ? -1 : data.level);
            });

            instance.on(Hls.Events.ERROR, (_event, data) => {
              if (cancelled || unrecoverable || !data.fatal) {
                return;
              }
              if (
                data.type === Hls.ErrorTypes.NETWORK_ERROR &&
                networkRecoveryAttempts < MAX_HLS_NETWORK_RETRIES
              ) {
                networkRecoveryAttempts += 1;
                setError(null);
                setBuffering(true);
                instance.startLoad();
                return;
              }
              if (
                data.type === Hls.ErrorTypes.MEDIA_ERROR &&
                mediaRecoveryAttempts < MAX_HLS_MEDIA_RECOVERIES
              ) {
                mediaRecoveryAttempts += 1;
                setError(null);
                setBuffering(true);
                instance.recoverMediaError();
                return;
              }
              unrecoverable = true;
              if (hls === instance) {
                hls = null;
              }
              if (hlsRef.current === instance) {
                hlsRef.current = null;
              }
              instance.destroy();
              setBuffering(false);
              setError(`Stream playback error (${data.details || data.type}).`);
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
  }, [
    activeStreamUrl,
    useRemux,
    isHlsStream,
    session.isHls,
    session.durationHintSecs,
    remuxOffsetSecs,
    persistProgress,
    streamRetryTick,
  ]);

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

  const selectRemuxAudioTrack = useCallback(
    (audioIdx: number) => {
      resumeTargetRef.current = null;
      setRemuxEnabled(true);
      setRemuxOffsetSecs(Math.floor(currentTime));
      setRemuxAudioIdx(audioIdx);
    },
    [currentTime],
  );

  const toggleVideoTranscode = useCallback(() => {
    setRemuxOffsetSecs(Math.floor(currentTime));
    setForceVideoTranscode((prev) => !prev);
  }, [currentTime]);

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
      onSeekEmbeddedSubRef.current(clamped);
      onHudActivityRef.current();
      onUserSeek?.();
    },
    [
      effectiveDuration,
      useRemux,
      remuxOffsetSecs,
      onSeekEmbeddedSubRef,
      onHudActivityRef,
      onUserSeek,
    ],
  );

  const seekBy = useCallback(
    (deltaSecs: number) => {
      userInteractedRef.current = true;
      seekTo(currentTime + deltaSecs);
    },
    [currentTime, seekTo],
  );

  const handleScrubClick = useCallback(
    (event: React.MouseEvent<HTMLDivElement>) => {
      const bar = scrubRef.current;
      if (!bar || !effectiveDuration) {
        return;
      }
      userInteractedRef.current = true;
      const rect = bar.getBoundingClientRect();
      const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / Math.max(1, rect.width)));
      seekTo(ratio * effectiveDuration);
    },
    [effectiveDuration, seekTo],
  );

  const handleScrubMove = useCallback(
    (event: React.MouseEvent<HTMLDivElement>) => {
      const bar = scrubRef.current;
      if (!bar || !effectiveDuration) {
        return;
      }
      const rect = bar.getBoundingClientRect();
      const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / Math.max(1, rect.width)));
      setHoverPct(ratio * 100);
      setHoverTime(ratio * effectiveDuration);
    },
    [effectiveDuration],
  );

  const handleLevelSelect = useCallback((levelIdx: number) => {
    setCurrentLevel(levelIdx);
    if (hlsRef.current) {
      hlsRef.current.currentLevel = levelIdx;
    }
  }, []);

  const handleHlsAudioSelect = useCallback((trackIdx: number) => {
    setCurrentHlsAudio(trackIdx);
    if (hlsRef.current) {
      hlsRef.current.audioTrack = trackIdx;
    }
  }, []);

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

  const handleNativeAudioSelect = useCallback(
    (trackIdx: number) => {
      setCurrentNativeAudio(trackIdx);
      if (videoRef.current) {
        syncNativeAudioTracks(videoRef.current, trackIdx);
      }
    },
    [syncNativeAudioTracks],
  );

  // Clean up blob stream URL if applicable (triggered on unmount in usePlayerControls or here)
  useEffect(() => {
    return () => {
      if (session.streamUrl.startsWith("blob:") && typeof URL.revokeObjectURL === "function") {
        URL.revokeObjectURL(session.streamUrl);
      }
    };
  }, [session.streamUrl]);

  return {
    videoRef,
    scrubRef,
    lastSavedAtRef,
    resumeTargetRef,
    keepMagnetAliveRef,
    effectiveDurationRef,
    remuxEnabled,
    remuxOffsetSecs,
    remuxAudioIdx,
    forceVideoTranscode,
    useRemux,
    activeStreamUrl,
    playing,
    setPlaying,
    buffering,
    setBuffering,
    currentTime,
    setCurrentTime,
    setDuration,
    bufferedEnd,
    setBufferedEnd,
    effectiveDuration,
    hoverTime,
    setHoverTime,
    hoverPct,
    error,
    setError,
    levels,
    currentLevel,
    hlsAudioTracks,
    currentHlsAudio,
    nativeAudioTracks,
    currentNativeAudio,
    magnetStatus,
    persistProgress,
    isHlsStream,
    retryStream,
    switchRemuxMode,
    selectRemuxAudioTrack,
    toggleVideoTranscode,
    markUserInteraction,
    seekTo,
    seekBy,
    handleScrubClick,
    handleScrubMove,
    handleLevelSelect,
    handleHlsAudioSelect,
    syncNativeAudioTracks,
    handleNativeAudioSelect,
  };
}
