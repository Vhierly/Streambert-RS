import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { SkipForward, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { loadPlayerPreferences, savePlayerPreferences } from "@/lib/playerPrefs";
import { formatSkipButtonLabel } from "@/lib/skipSafety";
import { formatSubOffset } from "@/lib/subtitles";
import { PlayerBottomHud } from "./player/PlayerBottomHud";
import { PlayerSettingsMenu } from "./player/PlayerSettingsMenu";
import { PlayerSubtitlesMenu } from "./player/PlayerSubtitlesMenu";
import { PlayerTopHud } from "./player/PlayerTopHud";
import { SUB_COLORS, type VideoPlayerModalProps } from "./player/types";
import { usePlayerControls } from "./player/usePlayerControls";
import { useSkipSegments } from "./player/useSkipSegments";
import { useStreamLifecycle } from "./player/useStreamLifecycle";
import { useSubtitles } from "./player/useSubtitles";

const UP_NEXT_SECONDS = 10;

export function VideoPlayerModal({
  session,
  externalPlayers,
  hasNextEpisode = false,
  nextEpisodeLabel,
  onNextEpisode,
  onClose,
}: VideoPlayerModalProps) {
  const [initialPrefs] = useState(() => loadPlayerPreferences());
  const mountedRef = useRef(true);
  const onSeekEmbeddedSubRef = useRef<(clampedSecs: number) => void>(() => {});
  const onHudActivityRef = useRef<() => void>(() => {});

  const [volume, setVolume] = useState(initialPrefs.volume);
  const [muted, setMuted] = useState(initialPrefs.muted);
  const [playbackRate, setPlaybackRate] = useState(initialPrefs.playbackRate);
  const [autoPlayNext, setAutoPlayNext] = useState(initialPrefs.autoPlayNext);
  const [autoSkipIntro, setAutoSkipIntro] = useState(initialPrefs.autoSkipIntro);
  const [openMenu, setOpenMenu] = useState<"cc" | "settings" | null>(null);
  const [subFeedback, setSubFeedback] = useState<string | null>(null);
  const subFeedbackTimerRef = useRef<number | null>(null);

  const showSubFeedback = useCallback((message: string) => {
    if (subFeedbackTimerRef.current !== null) {
      window.clearTimeout(subFeedbackTimerRef.current);
    }
    setSubFeedback(message);
    subFeedbackTimerRef.current = window.setTimeout(() => {
      subFeedbackTimerRef.current = null;
      setSubFeedback(null);
    }, 1600);
  }, []);

  useEffect(() => {
    return () => {
      if (subFeedbackTimerRef.current !== null) {
        window.clearTimeout(subFeedbackTimerRef.current);
      }
    };
  }, []);

  const [upNextRemaining, setUpNextRemaining] = useState<number | null>(null);
  const upNextDeadlineRef = useRef<number | null>(null);
  const upNextTimerRef = useRef<number | null>(null);
  const advanceUpNextRef = useRef<() => void>(() => {});

  const stopUpNextTimer = useCallback(() => {
    if (upNextTimerRef.current !== null) {
      window.clearInterval(upNextTimerRef.current);
      upNextTimerRef.current = null;
    }
  }, []);

  const clearUpNext = useCallback(() => {
    stopUpNextTimer();
    upNextDeadlineRef.current = null;
    setUpNextRemaining(null);
  }, [stopUpNextTimer]);

  const startUpNext = useCallback(() => {
    stopUpNextTimer();
    upNextDeadlineRef.current = Date.now() + UP_NEXT_SECONDS * 1000;
    setUpNextRemaining(UP_NEXT_SECONDS);
    upNextTimerRef.current = window.setInterval(() => {
      const deadline = upNextDeadlineRef.current;
      if (deadline === null) {
        return;
      }
      const remaining = Math.max(0, deadline - Date.now());
      setUpNextRemaining(Math.ceil(remaining / 1000));
      if (remaining <= 0) {
        stopUpNextTimer();
        advanceUpNextRef.current();
      }
    }, 250);
  }, [stopUpNextTimer]);

  useEffect(
    () => () => {
      stopUpNextTimer();
      upNextDeadlineRef.current = null;
    },
    [stopUpNextTimer],
  );

  const stream = useStreamLifecycle({
    session,
    mountedRef,
    volume,
    muted,
    playbackRate,
    onSeekEmbeddedSubRef,
    onHudActivityRef,
    onUserSeek: clearUpNext,
  });

  const subtitles = useSubtitles({
    session,
    initialSubLangFilter: initialPrefs.subLangFilter,
    initialSubSizePx: initialPrefs.subSizePx,
    initialAutoSelectSubtitles: initialPrefs.autoSelectSubtitles,
    initialSubColor: initialPrefs.subColor,
    initialSubBgOpacity: initialPrefs.subBgOpacity,
    initialSubBottomOffsetPx: initialPrefs.subBottomOffsetPx,
    currentTime: stream.currentTime,
    mountedRef,
    effectiveDurationRef: stream.effectiveDurationRef,
    setOpenMenu,
  });

  onSeekEmbeddedSubRef.current = subtitles.maybeRestartEmbeddedOnSeek;

  const skip = useSkipSegments({
    session,
    currentTime: stream.currentTime,
    effectiveDuration: stream.effectiveDuration,
    hasNextEpisode,
    onNextEpisode,
    seekTo: stream.seekTo,
    onUserInteraction: stream.markUserInteraction,
    autoSkipIntro,
  });

  const controls = usePlayerControls({
    session,
    volume,
    setVolume,
    muted,
    setMuted,
    setPlaybackRate,
    openMenu,
    setOpenMenu,
    videoRef: stream.videoRef,
    mountedRef,
    keepMagnetAliveRef: stream.keepMagnetAliveRef,
    useRemux: stream.useRemux,
    remuxOffsetSecs: stream.remuxOffsetSecs,
    effectiveDuration: stream.effectiveDuration,
    currentTime: stream.currentTime,
    selectedSubId: subtitles.selectedSubId,
    subTracks: subtitles.subTracks,
    persistProgress: stream.persistProgress,
    seekBy: stream.seekBy,
    toggleCaptionsShortcut: subtitles.toggleCaptionsShortcut,
    adjustSubtitleOffsetShortcut: (delta) => {
      const next = subtitles.adjustSubOffset(delta);
      showSubFeedback(`Subtitle offset: ${formatSubOffset(next)}`);
    },
    resetSubtitleOffsetShortcut: () => {
      subtitles.resetSubOffset();
      showSubFeedback("Subtitle offset: 0s (Reset)");
    },
    abortEmbeddedSub: subtitles.abortEmbeddedSub,
    setError: stream.setError,
    onClose,
    playbackRate,
    hasNextEpisode,
    onNextEpisode,
    onUserPlay: () => {
      clearUpNext();
      stream.markUserInteraction();
    },
  });

  advanceUpNextRef.current = controls.requestNextEpisode;

  const playUpNextNow = useCallback(() => {
    clearUpNext();
    advanceUpNextRef.current();
  }, [clearUpNext]);

  onHudActivityRef.current = controls.scheduleHideHud;

  useEffect(() => {
    savePlayerPreferences({
      volume,
      muted,
      playbackRate,
      autoPlayNext,
      autoSkipIntro,
      subLangFilter: subtitles.subLangFilter,
      subSizePx: subtitles.subSizePx,
      autoSelectSubtitles: subtitles.autoSelectSubtitles,
      subColor: subtitles.subColor,
      subBgOpacity: subtitles.subBgOpacity,
      subBottomOffsetPx: subtitles.subBottomOffsetPx,
    });
  }, [
    volume,
    muted,
    playbackRate,
    subtitles.subLangFilter,
    subtitles.subSizePx,
    subtitles.autoSelectSubtitles,
    subtitles.subColor,
    subtitles.subBgOpacity,
    subtitles.subBottomOffsetPx,
    autoPlayNext,
    autoSkipIntro,
  ]);

  const playedPct =
    stream.effectiveDuration > 0
      ? Math.min(100, (stream.currentTime / stream.effectiveDuration) * 100)
      : 0;
  const bufferedPct =
    stream.effectiveDuration > 0
      ? Math.min(100, (stream.bufferedEnd / stream.effectiveDuration) * 100)
      : 0;
  const probedAudioTracks = session.audioTracks ?? [];
  const embeddedSubs = session.embeddedSubs ?? [];
  const subBaseBottomPx = controls.hudVisible ? 112 : 40;
  const activeSubColor =
    SUB_COLORS.find((c) => c.id === subtitles.subColor)?.textColor ?? "#ffffff";
  const subTextShadow =
    subtitles.subBgOpacity === 0
      ? "0 2px 4px rgba(0, 0, 0, 0.98), 0 0 3px rgba(0, 0, 0, 0.98), 1px 1px 0 rgba(0, 0, 0, 0.95), -1px -1px 0 rgba(0, 0, 0, 0.95)"
      : "0 2px 6px rgba(0, 0, 0, 0.95)";

  const modalContent = (
    <div
      ref={controls.containerRef}
      tabIndex={-1}
      data-streambert-player="true"
      role="dialog"
      aria-modal="true"
      aria-label={`Playing ${session.title}`}
      onMouseMove={controls.scheduleHideHud}
      onPointerMove={controls.scheduleHideHud}
      className={`fixed inset-0 z-[9999] h-screen w-screen overflow-hidden bg-black text-ink select-none focus:outline-none ${
        controls.cursorHidden ? "cursor-none" : ""
      }`}
    >
      <video
        ref={stream.videoRef}
        playsInline
        controlsList="nofullscreen noplaybackrate"
        className="pointer-events-none absolute inset-0 z-0 h-full w-full max-h-screen max-w-screen object-contain"
        onLoadedMetadata={(e) => {
          const vid = e.currentTarget;
          if (!stream.useRemux && Number.isFinite(vid.duration) && vid.duration > 0) {
            stream.setDuration(vid.duration);
          }
          if (!stream.useRemux && stream.resumeTargetRef.current !== null) {
            vid.currentTime = stream.resumeTargetRef.current;
            stream.setCurrentTime(stream.resumeTargetRef.current);
            stream.resumeTargetRef.current = null;
          }
          stream.syncNativeAudioTracks(vid, stream.currentNativeAudio);
          vid.volume = volume;
          vid.muted = muted;
          vid.playbackRate = playbackRate;
          stream.setBuffering(false);
        }}
        onWaiting={() => stream.setBuffering(true)}
        onPlaying={(e) => {
          if (upNextDeadlineRef.current !== null) {
            clearUpNext();
          }
          stream.syncNativeAudioTracks(e.currentTarget, stream.currentNativeAudio);
          stream.setBuffering(false);
          stream.setPlaying(true);
        }}
        onPause={() => {
          stream.setPlaying(false);
          controls.setHudVisible(true);
          if (stream.videoRef.current) {
            const pos = stream.useRemux
              ? stream.remuxOffsetSecs + (stream.videoRef.current.currentTime || 0)
              : stream.videoRef.current.currentTime || 0;
            stream.persistProgress(
              pos,
              stream.effectiveDuration || stream.videoRef.current.duration || 0,
            );
          }
        }}
        onTimeUpdate={(e) => {
          const vid = e.currentTarget;
          const rawPos = vid.currentTime || 0;
          const effectivePos = stream.useRemux ? stream.remuxOffsetSecs + rawPos : rawPos;
          stream.setCurrentTime(effectivePos);
          if (!stream.useRemux && Number.isFinite(vid.duration) && vid.duration > 0) {
            stream.setDuration(vid.duration);
          }
          if (vid.buffered && vid.buffered.length > 0) {
            const end = vid.buffered.end(vid.buffered.length - 1);
            stream.setBufferedEnd(stream.useRemux ? stream.remuxOffsetSecs + end : end);
          }
          const nowMs = Date.now();
          if (nowMs - stream.lastSavedAtRef.current >= 10000) {
            stream.lastSavedAtRef.current = nowMs;
            stream.persistProgress(effectivePos, stream.effectiveDuration || vid.duration || 0);
          }
        }}
        onEnded={(e) => {
          stream.setPlaying(false);
          controls.setHudVisible(true);
          const vid = e.currentTarget;
          const finalDur =
            stream.effectiveDuration ||
            (Number.isFinite(vid.duration) && vid.duration > 0 ? vid.duration : 0);
          if (finalDur > 0) {
            stream.persistProgress(finalDur, finalDur);
          }
          if (hasNextEpisode && onNextEpisode && autoPlayNext) {
            controls.cleanupOverlays();
            startUpNext();
          } else {
            controls.cleanupOverlays();
          }
        }}
        onError={() => {
          stream.setBuffering(false);
          if (stream.useRemux) {
            stream.setError(
              "FFmpeg audio remux could not start. Check FFmpeg in Settings or use MPV/VLC.",
            );
          } else {
            stream.setError("Could not decode or stream this video URL.");
          }
        }}
      />

      {/* Interactive Surface above <video> so hardware video overlays never swallow events */}
      <div
        aria-hidden="true"
        onClick={controls.togglePlay}
        onDoubleClick={() => void controls.toggleFullscreen()}
        onMouseMove={controls.scheduleHideHud}
        onPointerMove={controls.scheduleHideHud}
        className={`absolute inset-0 z-10 ${
          controls.cursorHidden ? "cursor-none" : "cursor-pointer"
        }`}
      />

      <PlayerTopHud
        topHudRef={controls.topHudRef}
        hudVisible={controls.hudVisible}
        title={session.title}
        subtitleLabel={session.subtitleLabel}
        probedAudioTracks={probedAudioTracks}
        remuxAudioIdx={stream.remuxAudioIdx}
        useRemux={stream.useRemux}
        nativeAudioTracks={stream.nativeAudioTracks}
        currentNativeAudio={stream.currentNativeAudio}
        magnetStatus={stream.magnetStatus}
        externalPlayers={externalPlayers}
        onClose={controls.handleClose}
        onOpenSettingsMenu={() => setOpenMenu("settings")}
        onLaunchExternalPlayer={controls.launchExternalPlayer}
      />

      {/* Center Status / Error */}
      {stream.error ? (
        <div className="absolute inset-0 z-20 flex items-center justify-center bg-black/70 px-6">
          <div className="flex max-w-md flex-col gap-4 rounded-[4px] border border-white/10 bg-elevated p-6">
            <h3 className="font-display text-[18px] font-semibold text-ink">
              Playback unavailable
            </h3>
            <p className="text-[14px] text-ink-muted">{stream.error}</p>
            <div className="flex flex-wrap gap-2">
              {stream.isHlsStream ? (
                <Button variant="secondary" size="sm" onClick={stream.retryStream}>
                  Retry
                </Button>
              ) : null}
              {stream.useRemux ? (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => stream.switchRemuxMode(false)}
                >
                  Try direct stream
                </Button>
              ) : session.remuxUrl ? (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => stream.switchRemuxMode(true)}
                >
                  Try AAC remux
                </Button>
              ) : null}
              {externalPlayers.map((player) => (
                <Button
                  key={player.kind}
                  variant="secondary"
                  size="sm"
                  onClick={() => controls.launchExternalPlayer(player)}
                >
                  Open in {player.name}
                </Button>
              ))}
              <Button variant="primary" size="sm" onClick={controls.handleClose}>
                Back to sources
              </Button>
            </div>
          </div>
        </div>
      ) : stream.buffering ? (
        <div className="pointer-events-none absolute inset-0 z-10 flex items-center justify-center">
          <div className="rounded-full border border-white/15 bg-black/70 px-4 py-2 text-[13px] text-ink-muted tabular-nums">
            {stream.magnetStatus
              ? `Buffering P2P stream • ${stream.magnetStatus.peers} peers • ${(
                  stream.magnetStatus.download_speed_bps /
                  (1024 * 1024)
                ).toFixed(1)} MB/s`
              : "Buffering stream..."}
          </div>
        </div>
      ) : null}

      {/* Brief On-Screen Subtitle Timing Feedback */}
      {subFeedback ? (
        <div
          role="status"
          aria-live="polite"
          className="pointer-events-none absolute top-16 left-1/2 z-30 -translate-x-1/2 rounded-full border border-white/15 bg-black/80 px-4 py-1.5 text-[13px] font-medium text-ink shadow-lg tabular-nums"
        >
          {subFeedback}
        </div>
      ) : null}

      {controls.osd ? (
        <div
          role="status"
          aria-live="polite"
          className="pointer-events-none absolute bottom-24 left-1/2 z-30 -translate-x-1/2 rounded-full border border-white/15 bg-black/85 px-4 py-1.5 text-[13px] font-medium text-ink shadow-lg tabular-nums"
        >
          {controls.osd}
        </div>
      ) : null}

      {/* Auto-skipped intro undo */}
      {skip.pendingIntroSkip ? (
        <div className="pointer-events-auto absolute left-1/2 top-16 z-30 flex -translate-x-1/2 items-center gap-3 rounded-full border border-white/15 bg-black/85 px-4 py-2 text-[13px] text-ink shadow-lg">
          <span>Skipped intro</span>
          <button
            type="button"
            onClick={skip.undoIntroSkip}
            className="font-semibold text-brass hover:underline"
          >
            Undo
          </button>
        </div>
      ) : null}

      {/* Custom Subtitle Overlay */}
      {subtitles.activeCueText ? (
        <div
          className="pointer-events-none absolute inset-x-0 top-0 z-30 [transform:translateZ(0)] flex items-end justify-center px-6 transition-[bottom] duration-200"
          style={{ bottom: `${subBaseBottomPx + subtitles.subBottomOffsetPx}px` }}
        >
          <div
            className={`max-w-3xl whitespace-pre-line rounded-[4px] px-4 py-1.5 text-center font-sans font-medium ${
              subtitles.subBgOpacity > 0 ? "shadow-lg" : ""
            }`}
            style={{
              fontSize: `${subtitles.subSizePx}px`,
              lineHeight: 1.35,
              color: activeSubColor,
              backgroundColor:
                subtitles.subBgOpacity === 0 ? "transparent" : `rgba(0, 0, 0, ${subtitles.subBgOpacity})`,
              textShadow: subTextShadow,
            }}
          >
            {subtitles.activeCueText}
          </div>
        </div>
      ) : null}

      {/* Skip Intro / Outro CTA */}
      {skip.activeSkipSegment ? (
        <div className="absolute right-8 bottom-24 z-30 [transform:translateZ(0)] flex items-center gap-1.5">
          <Button variant="primary" size="sm" onClick={skip.handleSkipActiveSegment}>
            <SkipForward size={14} aria-hidden="true" />
            <span>{formatSkipButtonLabel(skip.activeSkipSegment.kind)}</span>
          </Button>
          <button
            type="button"
            aria-label="Dismiss skip button"
            onClick={skip.dismissActiveSkip}
            className="grid h-8 w-8 place-items-center rounded-[4px] border border-white/15 bg-black/75 text-ink-muted transition-colors hover:text-ink"
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      ) : null}

      {upNextRemaining !== null ? (
        <div
          role="region"
          aria-label="Up next"
          className="absolute inset-0 z-40 flex items-center justify-center bg-black/60 px-6"
        >
          <div className="w-full max-w-sm rounded-[4px] border border-white/10 bg-elevated p-5 shadow-2xl">
            <div className="text-[11px] font-semibold uppercase tracking-wider text-brass">
              Up next
            </div>
            <h3 className="mt-1 line-clamp-2 font-display text-[18px] font-semibold text-ink">
              {nextEpisodeLabel ?? "Next episode"}
            </h3>
            <div
              role="progressbar"
              aria-label="Up next countdown"
              aria-valuenow={upNextRemaining}
              aria-valuemin={0}
              aria-valuemax={UP_NEXT_SECONDS}
              className="mt-4 h-1 overflow-hidden rounded-full bg-white/15"
            >
              <div
                className="h-full bg-brass transition-[width] duration-200 ease-linear"
                style={{
                  width: `${Math.max(0, Math.min(100, (upNextRemaining / UP_NEXT_SECONDS) * 100))}%`,
                }}
              />
            </div>
            <div className="mt-2 text-right text-[12px] text-ink-muted tabular-nums">
              {upNextRemaining}s
            </div>
            <div className="mt-4 flex gap-2">
              <Button variant="primary" size="sm" onClick={playUpNextNow}>
                Play Now
              </Button>
              <Button variant="secondary" size="sm" onClick={clearUpNext}>
                Cancel
              </Button>
            </div>
          </div>
        </div>
      ) : null}

      <PlayerBottomHud
        bottomHudRef={controls.bottomHudRef}
        scrubRef={stream.scrubRef}
        hudVisible={controls.hudVisible}
        playing={stream.playing}
        muted={muted}
        volume={volume}
        currentTime={stream.currentTime}
        effectiveDuration={stream.effectiveDuration}
        hoverTime={stream.hoverTime}
        hoverPct={stream.hoverPct}
        bufferedPct={bufferedPct}
        playedPct={playedPct}
        safeSkipSegments={skip.safeSkipSegments}
        hasNextEpisode={hasNextEpisode}
        selectedSubId={subtitles.selectedSubId}
        openMenu={openMenu}
        isPip={controls.isPip}
        isFullscreen={controls.isFullscreen}
        onScrubClick={stream.handleScrubClick}
        onScrubMove={stream.handleScrubMove}
        onScrubLeave={() => stream.setHoverTime(null)}
        onTogglePlay={controls.togglePlay}
        onSeekBy={stream.seekBy}
        onToggleMute={controls.toggleMute}
        onVolumeChange={controls.handleVolumeChange}
        onNextEpisode={
          hasNextEpisode && onNextEpisode
            ? () => {
                controls.cleanupOverlays();
                onNextEpisode();
              }
            : undefined
        }
        onToggleMenu={(menu) => setOpenMenu((prev) => (prev === menu ? null : menu))}
        onTogglePip={() => void controls.togglePip()}
        onToggleFullscreen={() => void controls.toggleFullscreen()}
      >
        {openMenu === "cc" ? (
          <PlayerSubtitlesMenu
            subInputRef={subtitles.subInputRef}
            subError={subtitles.subError}
            selectedSubId={subtitles.selectedSubId}
            subTracks={subtitles.subTracks}
            imdbId={session.imdbId}
            onlineSubs={subtitles.onlineSubs}
            filteredOnlineSubs={subtitles.filteredOnlineSubs}
            loadingOnlineSubs={subtitles.loadingOnlineSubs}
            subLangFilter={subtitles.subLangFilter}
            autoSelectSubtitles={subtitles.autoSelectSubtitles}
            loadingSubId={subtitles.loadingSubId}
            embeddedSubs={embeddedSubs}
            embeddedStreaming={subtitles.embeddedStreaming}
            subOffsetSecs={subtitles.subOffsetSecs}
            subSizePx={subtitles.subSizePx}
            subColor={subtitles.subColor}
            subBgOpacity={subtitles.subBgOpacity}
            subBottomOffsetPx={subtitles.subBottomOffsetPx}
            onSubtitleFileChange={(e) => void subtitles.handleSubtitleFileChange(e)}
            onDisableSubtitles={subtitles.disableSubtitles}
            onSelectLoadedTrack={subtitles.selectLoadedTrack}
            onSetSubLangFilter={subtitles.setSubLangFilter}
            onToggleAutoSelect={() => subtitles.setAutoSelectSubtitles((prev) => !prev)}
            onRetryOnlineSubtitles={() => void subtitles.fetchOnlineSubtitles()}
            onSelectOnlineSub={(sub) => void subtitles.handleSelectOnlineSub(sub)}
            onSelectEmbeddedSub={(subIdx, label) =>
              void subtitles.handleSelectEmbeddedSub(subIdx, label)
            }
            onAdjustSubOffset={(delta) => {
              subtitles.adjustSubOffset(delta);
            }}
            onResetSubOffset={() => {
              subtitles.resetSubOffset();
            }}
            onSetSubSizePx={subtitles.setSubSizePx}
            onSetSubColor={subtitles.setSubColor}
            onSetSubBgOpacity={subtitles.setSubBgOpacity}
            onSetSubBottomOffsetPx={subtitles.setSubBottomOffsetPx}
          />
        ) : null}

        {openMenu === "settings" ? (
          <PlayerSettingsMenu
            playbackRate={playbackRate}
            hasRemuxUrl={Boolean(session.remuxUrl)}
            remuxEnabled={stream.remuxEnabled}
            forceVideoTranscode={stream.forceVideoTranscode}
            useRemux={stream.useRemux}
            probedAudioTracks={probedAudioTracks}
            remuxAudioIdx={stream.remuxAudioIdx}
            levels={stream.levels}
            currentLevel={stream.currentLevel}
            hlsAudioTracks={stream.hlsAudioTracks}
            currentHlsAudio={stream.currentHlsAudio}
            nativeAudioTracks={stream.nativeAudioTracks}
            currentNativeAudio={stream.currentNativeAudio}
            autoPlayNext={autoPlayNext}
            autoSkipIntro={autoSkipIntro}
            onToggleAutoPlayNext={() => setAutoPlayNext((prev) => !prev)}
            onToggleAutoSkipIntro={() => setAutoSkipIntro((prev) => !prev)}
            onRateChange={controls.handleRateChange}
            onSwitchRemuxMode={stream.switchRemuxMode}
            onToggleVideoTranscode={stream.toggleVideoTranscode}
            onSelectRemuxAudioTrack={stream.selectRemuxAudioTrack}
            onLevelSelect={stream.handleLevelSelect}
            onHlsAudioSelect={stream.handleHlsAudioSelect}
            onNativeAudioSelect={stream.handleNativeAudioSelect}
          />
        ) : null}
      </PlayerBottomHud>
    </div>
  );

  return typeof document !== "undefined" ? createPortal(modalContent, document.body) : modalContent;
}
