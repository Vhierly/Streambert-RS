import { useCallback, useEffect, useRef, useState, type MutableRefObject } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { buildPlaybackDiscordActivity } from "@/lib/discord";
import { api, isTauriRuntime } from "@/lib/ipc";
import type { ExternalPlayerInfo, LoadedSubtitleTrack, PlaybackSession } from "@/types/player";
import { isRangeInputElement, isTextInputElement, SUB_OFFSET_STEP_KEYBOARD } from "./types";

interface UsePlayerControlsOptions {
  session: PlaybackSession;
  volume: number;
  setVolume: React.Dispatch<React.SetStateAction<number>>;
  muted: boolean;
  setMuted: React.Dispatch<React.SetStateAction<boolean>>;
  setPlaybackRate: React.Dispatch<React.SetStateAction<number>>;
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
  }, [scheduleHideHud, videoRef]);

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
    },
    [
      keepMagnetAliveRef,
      session.streamUrl,
      session.title,
      session.referer,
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
        st.toggleCaptionsShortcut(st.selectedSubId, st.subTracks, st.currentTime);
        return;
      }
      if (!event.ctrlKey && !event.metaKey && !event.altKey) {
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
    scheduleHideHud,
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
