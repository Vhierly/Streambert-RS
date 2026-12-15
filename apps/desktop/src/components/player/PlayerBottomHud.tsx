import type { ReactNode, RefObject } from "react";
import {
  Captions,
  Maximize,
  Minimize,
  Pause,
  PictureInPicture2,
  Play,
  RotateCcw,
  RotateCw,
  Settings,
  SkipForward,
  Volume2,
  VolumeX,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import type { SkipSegment } from "@/types/player";
import { formatClock } from "./types";

interface PlayerBottomHudProps {
  bottomHudRef: RefObject<HTMLDivElement>;
  scrubRef: RefObject<HTMLDivElement>;
  hudVisible: boolean;
  playing: boolean;
  muted: boolean;
  volume: number;
  currentTime: number;
  effectiveDuration: number;
  hoverTime: number | null;
  hoverPct: number;
  bufferedPct: number;
  playedPct: number;
  safeSkipSegments: SkipSegment[];
  hasNextEpisode: boolean;
  selectedSubId: string;
  openMenu: "cc" | "settings" | null;
  isPip: boolean;
  isFullscreen: boolean;
  onScrubClick: (event: React.MouseEvent<HTMLDivElement>) => void;
  onScrubMove: (event: React.MouseEvent<HTMLDivElement>) => void;
  onScrubLeave: () => void;
  onTogglePlay: () => void;
  onSeekBy: (deltaSecs: number) => void;
  onToggleMute: () => void;
  onVolumeChange: (nextVolume: number) => void;
  onNextEpisode?: () => void;
  onToggleMenu: (menu: "cc" | "settings") => void;
  onTogglePip: () => void;
  onToggleFullscreen: () => void;
  children?: ReactNode;
}

export function PlayerBottomHud({
  bottomHudRef,
  scrubRef,
  hudVisible,
  playing,
  muted,
  volume,
  currentTime,
  effectiveDuration,
  hoverTime,
  hoverPct,
  bufferedPct,
  playedPct,
  safeSkipSegments,
  hasNextEpisode,
  selectedSubId,
  openMenu,
  isPip,
  isFullscreen,
  onScrubClick,
  onScrubMove,
  onScrubLeave,
  onTogglePlay,
  onSeekBy,
  onToggleMute,
  onVolumeChange,
  onNextEpisode,
  onToggleMenu,
  onTogglePip,
  onToggleFullscreen,
  children,
}: PlayerBottomHudProps) {
  return (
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
        onClick={onScrubClick}
        onMouseMove={onScrubMove}
        onMouseLeave={onScrubLeave}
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
            onClick={onTogglePlay}
          >
            {playing ? <Pause size={18} /> : <Play size={18} />}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            aria-label="Seek back 10 seconds"
            onClick={() => onSeekBy(-10)}
          >
            <RotateCcw size={16} />
          </Button>
          <Button
            variant="ghost"
            size="sm"
            aria-label="Seek forward 10 seconds"
            onClick={() => onSeekBy(10)}
          >
            <RotateCw size={16} />
          </Button>

          <Button
            variant="ghost"
            size="sm"
            aria-label={muted ? "Unmute" : "Mute"}
            onClick={onToggleMute}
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
            onChange={(e) => onVolumeChange(Number(e.target.value))}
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
              onClick={onNextEpisode}
            >
              <SkipForward size={15} aria-hidden="true" />
              <span>Next Episode</span>
            </Button>
          ) : null}

          <Button
            variant={selectedSubId !== "off" ? "secondary" : "ghost"}
            size="sm"
            aria-label="Subtitles"
            onClick={() => onToggleMenu("cc")}
          >
            <Captions size={16} />
          </Button>

          <Button
            variant={openMenu === "settings" ? "secondary" : "ghost"}
            size="sm"
            aria-label="Playback settings"
            onClick={() => onToggleMenu("settings")}
          >
            <Settings size={16} />
          </Button>

          <Button
            variant={isPip ? "secondary" : "ghost"}
            size="sm"
            aria-label={isPip ? "Exit Picture-in-Picture" : "Picture-in-Picture"}
            onClick={onTogglePip}
          >
            <PictureInPicture2 size={16} />
          </Button>

          <Button
            variant="ghost"
            size="sm"
            aria-label={isFullscreen ? "Exit fullscreen" : "Fullscreen"}
            onClick={onToggleFullscreen}
          >
            {isFullscreen ? <Minimize size={16} /> : <Maximize size={16} />}
          </Button>
        </div>

        {children}
      </div>
    </div>
  );
}
