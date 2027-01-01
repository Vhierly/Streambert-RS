import { useCallback, useEffect, useRef, useState, type MutableRefObject } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { buildPlaybackDiscordActivity } from "@/lib/discord";
import { api, isTauriRuntime } from "@/lib/ipc";
import { clampSeekTarget } from "@/lib/skipSafety";
import type { ExternalPlayerInfo, LoadedSubtitleTrack, PlaybackSession } from "@/types/player";
import {
  hasCommandModifier,
  isInteractiveControlElement,
  isRangeInputElement,
  PLAYBACK_SPEEDS,
  SUB_OFFSET_STEP_KEYBOARD,
} from "./types";

interface UsePlayerControlsOptions {
  session: PlaybackSession;
  volume: number;
  setVolume: React.Dispatch<React.SetStateAction<number>>;
  muted: boolean;
  setMuted: React.Dispatch<React.SetStateAction<boolean>>;
  setPlaybackRate: React.Dispatch<React.SetStateAction<number>>;
  playbackRate: number;
  hasNextEpisode: boolean;
  onNextEpisode?: () => void;
  onUserPlay?: () => void;
  openMenu: "cc" | "settings" | null;
  setOpenMenu: React.Dispatch<React.SetStateAction<"cc" | "settings" | null>>;
  videoRef: MutableRefObject<HTMLVideoElement | null>;
  mountedRef: MutableRefObject<boolean>;
  keepMagnetAliveRef: MutableRefObject<boolean>;
  useRemux: boolean;
  remuxOffsetSecs: number;
  effectiveDuration: number;
  currentTime: number;
  selectedSubId: string;
  subTracks: LoadedSubtitleTrack[];
  persistProgress: (pos: number, dur: number) => void;
  seekBy: (deltaSecs: number) => void;
  toggleCaptionsShortcut: (
    selectedSubId: string,
    subTracks: LoadedSubtitleTrack[],
    currentTime: number,
  ) => void;
  adjustSubtitleOffsetShortcut: (deltaSecs: number) => void;
  resetSubtitleOffsetShortcut: () => void;
  abortEmbeddedSub: () => void;
  setError: (err: string | null) => void;
  onClose: () => void;
}

export function usePlayerControls({
  session,
  volume,
  setVolume,
  muted,
  setMuted,
  setPlaybackRate,
  playbackRate,
  hasNextEpisode,
  onNextEpisode,
  onUserPlay,
  openMenu,
  setOpenMenu,
  videoRef,
  mountedRef,
  keepMagnetAliveRef,
  useRemux,
  remuxOffsetSecs,
  effectiveDuration,
  currentTime,
  selectedSubId,
  subTracks,
  persistProgress,
  seekBy,
  toggleCaptionsShortcut,
  adjustSubtitleOffsetShortcut,
  resetSubtitleOffsetShortcut,
  abortEmbeddedSub,
  setError,
  onClose,
}: UsePlayerControlsOptions) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const topHudRef = useRef<HTMLDivElement | null>(null);
  const bottomHudRef = useRef<HTMLDivElement | null>(null);
  const hudTimerRef = useRef<number | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const isFullscreenRef = useRef(false);
  const isPipRef = useRef(false);
  const handedOffToExternalRef = useRef(false);
  const discordClearedRef = useRef(false);

  const [isFullscreen, setIsFullscreen] = useState(false);
  const [isPip, setIsPip] = useState(false);
  const [hudVisible, setHudVisible] = useState(true);
  const [osd, setOsd] = useState<string | null>(null);
  const osdTimerRef = useRef<number | null>(null);
  const cursorHidden = isFullscreen && !hudVisible;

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
  }, [openMenu, videoRef]);

  const showOsd = useCallback((message: string) => {
    if (osdTimerRef.current !== null) {
      window.clearTimeout(osdTimerRef.current);
    }
    setOsd(message);
    osdTimerRef.current = window.setTimeout(() => {
      osdTimerRef.current = null;
      setOsd(null);
    }, 1200);
  }, []);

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
    const onWinMouseMove = () => scheduleHideHud();
    const onWinResize = () => scheduleHideHud();
    window.addEventListener("mousemove", onWinMouseMove);
    window.addEventListener("resize", onWinResize);
    return () => {
      window.removeEventListener("mousemove", onWinMouseMove);
      window.removeEventListener("resize", onWinResize);
    };
  }, [scheduleHideHud]);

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
      if (osdTimerRef.current !== null) {
        window.clearTimeout(osdTimerRef.current);
      }
      abortEmbeddedSub();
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
  }, [session.streamUrl, mountedRef, abortEmbeddedSub]);

  // Discord RPC sync & cleanup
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
  }, [videoRef]);

  useEffect(() => {
    if (isTauriRuntime()) {
      const win = getCurrentWindow();
      let mounted = true;
      let unlisten: (() => void) | null = null;
      const syncFullscreen = () => {
        void win
          .isFullscreen()
          .then((fs) => {
            if (mounted) {
              isFullscreenRef.current = fs;
              setIsFullscreen(fs);
            }
          })
          .catch(() => {});
      };
      syncFullscreen();
      void win
        .onResized(() => syncFullscreen())
        .then((fn) => {
          if (mounted) {
            unlisten = fn;
          } else {
            fn?.();
          }
        })
        .catch(() => {});
      return () => {
        mounted = false;
        unlisten?.();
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

  const togglePlay = useCallback(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    onUserPlay?.();
    if (video.paused) {
      const p = video.play?.();
      if (p && typeof p.catch === "function") {
        p.catch(() => {});
      }
    } else {
      video.pause?.();
    }
    scheduleHideHud();
  }, [onUserPlay, scheduleHideHud, videoRef]);

  const toggleMute = useCallback(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    const nextMuted = !muted;
    video.muted = nextMuted;
    setMuted(nextMuted);
    scheduleHideHud();
  }, [muted, setMuted, scheduleHideHud, videoRef]);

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
      scheduleHideHud();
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
  }, [isPip, scheduleHideHud, videoRef]);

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
  }, [useRemux, remuxOffsetSecs, persistProgress, effectiveDuration, cleanupOverlays, onClose, videoRef]);

  const requestNextEpisode = useCallback(() => {
    cleanupOverlays();
    onNextEpisode?.();
  }, [cleanupOverlays, onNextEpisode]);

  const handleRateChange = useCallback(
    (rate: number) => {
      setPlaybackRate(rate);
      if (videoRef.current) {
        videoRef.current.playbackRate = rate;
      }
    },
    [setPlaybackRate, videoRef],
  );

  const handleVolumeChange = useCallback(
    (next: number) => {
      setVolume(next);
      setMuted(next === 0);
      if (videoRef.current) {
        videoRef.current.volume = next;
        videoRef.current.muted = next === 0;
      }
    },
    [setVolume, setMuted, videoRef],
  );

  const launchExternalPlayer = useCallback(
    (player: ExternalPlayerInfo) => {
      // Keep the stream alive while the launch is in flight so closing the
      // modal mid-launch does not tear down the stream a successful launch
      // is about to hand off.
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
          keepMagnetAliveRef.current = true;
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
        .catch((err) => {
          keepMagnetAliveRef.current = false;
          if (!mountedRef.current) {
            // Unmount cleanup saw keepMagnetAliveRef = true and skipped the
            // stop; release the stream now that the launch has failed.
            if (session.magnetToken) {
              void api.stopMagnetStream(session.magnetToken).catch(() => {});
            }
            return;
          }
          setError(err instanceof Error ? err.message : String(err));
        });
    },
    [
      keepMagnetAliveRef,
      mountedRef,
      session.streamUrl,
      session.title,
      session.referer,
      session.magnetToken,
      session.subtitleLabel,
      session.mediaKind,
      session.season,
      session.episode,
      session.episodeName,
      session.posterPath,
      currentTime,
      setError,
    ],
  );

  const keyStateRef = useRef({
    openMenu,
    isFullscreen,
    handleClose,
    togglePlay,
    seekBy,
    volume,
    handleVolumeChange,
    handleRateChange,
    playbackRate,
    effectiveDuration,
    hasNextEpisode,
    onNextEpisode,
    requestNextEpisode,
    scheduleHideHud,
    showOsd,
    toggleMute,
    toggleFullscreen,
    togglePip,
    selectedSubId,
    subTracks,
    currentTime,
    toggleCaptionsShortcut,
    adjustSubtitleOffsetShortcut,
    resetSubtitleOffsetShortcut,
  });
  keyStateRef.current = {
    openMenu,
    isFullscreen,
    handleClose,
    togglePlay,
    seekBy,
    volume,
    handleVolumeChange,
    handleRateChange,
    playbackRate,
    effectiveDuration,
    hasNextEpisode,
    onNextEpisode,
    requestNextEpisode,
    scheduleHideHud,
    showOsd,
    toggleMute,
    toggleFullscreen,
    togglePip,
    selectedSubId,
    subTracks,
    currentTime,
    toggleCaptionsShortcut,
    adjustSubtitleOffsetShortcut,
    resetSubtitleOffsetShortcut,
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

      if (hasCommandModifier(event)) {
        return;
      }
      if (isRangeInputElement(target)) {
        if (
          event.key === "ArrowLeft" ||
          event.key === "ArrowRight" ||
          event.key === "ArrowUp" ||
          event.key === "ArrowDown"
        ) {
          return;
        }
      } else if (isInteractiveControlElement(target)) {
        return;
      }
      if (event.key === " " || event.key.toLowerCase() === "k") {
        event.preventDefault();
        st.togglePlay();
        st.scheduleHideHud();
        return;
      }
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        const delta = event.shiftKey ? -30 : -10;
        st.seekBy(delta);
        st.scheduleHideHud();
        st.showOsd(`${delta > 0 ? "+" : ""}${delta}s`);
        return;
      }
      if (event.key === "ArrowRight") {
        event.preventDefault();
        const delta = event.shiftKey ? 30 : 10;
        st.seekBy(delta);
        st.scheduleHideHud();
        st.showOsd(`+${delta}s`);
        return;
      }
      if (event.key === "ArrowUp" || event.key === "ArrowDown") {
        event.preventDefault();
        const delta = event.key === "ArrowUp" ? 0.1 : -0.1;
        const nextVol = Math.min(1, Math.max(0, Number((st.volume + delta).toFixed(2))));
        st.handleVolumeChange(nextVol);
        st.scheduleHideHud();
        st.showOsd(nextVol === 0 ? "Muted" : `Volume ${Math.round(nextVol * 100)}%`);
        return;
      }
      if (/^[0-9]$/.test(event.key)) {
        event.preventDefault();
        const pct = Number(event.key) * 10;
        if (st.effectiveDuration > 0) {
          st.seekBy(clampSeekTarget((st.effectiveDuration * pct) / 100, st.effectiveDuration));
          st.scheduleHideHud();
          st.showOsd(`${pct}%`);
        }
        return;
      }
      if (event.key === "j" || event.key === "J") {
        event.preventDefault();
        const delta = event.shiftKey ? -30 : -15;
        st.seekBy(delta);
        st.scheduleHideHud();
        st.showOsd(`${delta > 0 ? "+" : ""}${delta}s`);
        return;
      }
      if (event.key === "l" || event.key === "L") {
        event.preventDefault();
        const delta = event.shiftKey ? 30 : 15;
        st.seekBy(delta);
        st.scheduleHideHud();
        st.showOsd(`+${delta}s`);
        return;
      }
      if (event.key === "<" || event.key === ">") {
        event.preventDefault();
        const speeds = PLAYBACK_SPEEDS;
        const idx = speeds.indexOf(st.playbackRate);
        const next =
          event.key === ">"
            ? speeds[Math.min(speeds.length - 1, idx + 1)]
            : speeds[Math.max(0, idx - 1)];
        if (next !== undefined && next !== st.playbackRate) {
          st.handleRateChange(next);
          st.showOsd(`${next}x`);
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
        st.toggleCaptionsShortcut(st.selectedSubId, st.subTracks, st.currentTime);
        return;
      }
      if (event.key.toLowerCase() === "n") {
        event.preventDefault();
        if (st.hasNextEpisode && st.onNextEpisode) {
          st.requestNextEpisode();
        }
        return;
      }
      const lowerKey = event.key.toLowerCase();
      if (lowerKey === "g") {
        event.preventDefault();
        if (event.shiftKey) {
          st.resetSubtitleOffsetShortcut();
        } else {
          st.adjustSubtitleOffsetShortcut(-SUB_OFFSET_STEP_KEYBOARD);
        }
        return;
      }
      if (lowerKey === "h" && !event.shiftKey) {
        event.preventDefault();
        st.adjustSubtitleOffsetShortcut(SUB_OFFSET_STEP_KEYBOARD);
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [videoRef, setOpenMenu, setVolume, setMuted]);

  return {
    containerRef,
    topHudRef,
    bottomHudRef,
    isFullscreen,
    isPip,
    hudVisible,
    setHudVisible,
    cursorHidden,
    scheduleHideHud,
    osd,
    showOsd,
    requestNextEpisode,
    togglePlay,
    toggleMute,
    toggleFullscreen,
    togglePip,
    cleanupOverlays,
    handleClose,
    handleRateChange,
    handleVolumeChange,
    launchExternalPlayer,
  };
}
