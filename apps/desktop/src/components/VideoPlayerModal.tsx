import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { SkipForward, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { loadPlayerPreferences, savePlayerPreferences } from "@/lib/playerPrefs";
import { formatSkipButtonLabel } from "@/lib/skipSafety";
import { PlayerBottomHud } from "./player/PlayerBottomHud";
import { PlayerSettingsMenu } from "./player/PlayerSettingsMenu";
import { PlayerSubtitlesMenu } from "./player/PlayerSubtitlesMenu";
import { PlayerTopHud } from "./player/PlayerTopHud";
import type { VideoPlayerModalProps } from "./player/types";
import { usePlayerControls } from "./player/usePlayerControls";
import { useSkipSegments } from "./player/useSkipSegments";
import { useStreamLifecycle } from "./player/useStreamLifecycle";
import { useSubtitles } from "./player/useSubtitles";

export function VideoPlayerModal({
  session,
  externalPlayers,
  hasNextEpisode = false,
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
  const [openMenu, setOpenMenu] = useState<"cc" | "settings" | null>(null);

  const stream = useStreamLifecycle({
    session,
    mountedRef,
    volume,
    muted,
    playbackRate,
    onSeekEmbeddedSubRef,
    onHudActivityRef,
  });

  const subtitles = useSubtitles({
    session,
    initialSubLangFilter: initialPrefs.subLangFilter,
    initialSubSizePx: initialPrefs.subSizePx,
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
    abortEmbeddedSub: subtitles.abortEmbeddedSub,
    setError: stream.setError,
    onClose,
  });

  onHudActivityRef.current = controls.scheduleHideHud;

  useEffect(() => {
    savePlayerPreferences({
      volume,
      muted,
      playbackRate,
      subLangFilter: subtitles.subLangFilter,
      subSizePx: subtitles.subSizePx,
    });
  }, [volume, muted, playbackRate, subtitles.subLangFilter, subtitles.subSizePx]);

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
      className="fixed inset-0 z-[9999] h-screen w-screen overflow-hidden bg-black text-ink select-none focus:outline-none"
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
        onEnded={() => {
          stream.setPlaying(false);
          controls.setHudVisible(true);
          if (hasNextEpisode && onNextEpisode) {
            controls.cleanupOverlays();
            onNextEpisode();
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
        className="absolute inset-0 z-10 cursor-pointer"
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

      {/* Custom Subtitle Overlay */}
      {subtitles.activeCueText ? (
        <div
          className={`pointer-events-none absolute inset-x-0 z-30 [transform:translateZ(0)] flex justify-center px-6 transition-[bottom] duration-200 ${
            controls.hudVisible ? "bottom-28" : "bottom-10"
          }`}
        >
          <div
            className="max-w-3xl whitespace-pre-line rounded-[4px] bg-black/75 px-4 py-1.5 text-center font-sans font-medium text-white shadow-lg [text-shadow:0_2px_6px_rgba(0,0,0,0.95)]"
            style={{ fontSize: `${subtitles.subSizePx}px`, lineHeight: 1.35 }}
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
            loadingSubId={subtitles.loadingSubId}
            embeddedSubs={embeddedSubs}
            embeddedStreaming={subtitles.embeddedStreaming}
            subOffsetSecs={subtitles.subOffsetSecs}
            subSizePx={subtitles.subSizePx}
            onSubtitleFileChange={(e) => void subtitles.handleSubtitleFileChange(e)}
            onDisableSubtitles={subtitles.disableSubtitles}
            onSelectLoadedTrack={subtitles.selectLoadedTrack}
            onSetSubLangFilter={subtitles.setSubLangFilter}
            onRetryOnlineSubtitles={() => void subtitles.fetchOnlineSubtitles()}
            onSelectOnlineSub={(sub) => void subtitles.handleSelectOnlineSub(sub)}
            onSelectEmbeddedSub={(subIdx, label) =>
              void subtitles.handleSelectEmbeddedSub(subIdx, label)
            }
            onAdjustSubOffset={(delta) =>
              subtitles.setSubOffsetSecs((s) => Number((s + delta).toFixed(1)))
            }
            onSetSubSizePx={subtitles.setSubSizePx}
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
