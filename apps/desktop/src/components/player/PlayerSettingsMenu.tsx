import type { AudioTrackInfo } from "@/types/player";
import { PLAYBACK_SPEEDS, type AudioTrackOption, type QualityLevelOption } from "./types";

interface PlayerSettingsMenuProps {
  playbackRate: number;
  hasRemuxUrl: boolean;
  remuxEnabled: boolean;
  forceVideoTranscode: boolean;
  useRemux: boolean;
  probedAudioTracks: AudioTrackInfo[];
  remuxAudioIdx: number;
  levels: QualityLevelOption[];
  currentLevel: number;
  hlsAudioTracks: AudioTrackOption[];
  currentHlsAudio: number;
  nativeAudioTracks: AudioTrackOption[];
  currentNativeAudio: number;
  onRateChange: (rate: number) => void;
  onSwitchRemuxMode: (enabled: boolean) => void;
  onToggleVideoTranscode: () => void;
  onSelectRemuxAudioTrack: (audioIdx: number) => void;
  onLevelSelect: (levelIdx: number) => void;
  onHlsAudioSelect: (trackIdx: number) => void;
  onNativeAudioSelect: (trackIdx: number) => void;
  autoPlayNext: boolean;
  autoSkipIntro: boolean;
  onToggleAutoPlayNext: () => void;
  onToggleAutoSkipIntro: () => void;
}

export function PlayerSettingsMenu({
  playbackRate,
  hasRemuxUrl,
  remuxEnabled,
  forceVideoTranscode,
  useRemux,
  probedAudioTracks,
  remuxAudioIdx,
  levels,
  currentLevel,
  hlsAudioTracks,
  currentHlsAudio,
  nativeAudioTracks,
  currentNativeAudio,
  autoPlayNext,
  autoSkipIntro,
  onToggleAutoPlayNext,
  onToggleAutoSkipIntro,
  onRateChange,
  onSwitchRemuxMode,
  onToggleVideoTranscode,
  onSelectRemuxAudioTrack,
  onLevelSelect,
  onHlsAudioSelect,
  onNativeAudioSelect,
}: PlayerSettingsMenuProps) {
  return (
    <div
      role="region"
      aria-label="Playback settings panel"
      className="cinema-rail absolute right-0 bottom-12 z-40 [transform:translateZ(0)] max-h-[70vh] w-72 space-y-3 overflow-y-auto rounded-[4px] border border-white/10 bg-elevated p-4 text-[13px] shadow-2xl"
    >
      <div>
        <div className="mb-1.5 font-display text-[13px] font-semibold text-ink">Playback</div>
        <button
          type="button"
          onClick={onToggleAutoPlayNext}
          className={`rounded-[4px] px-2.5 py-1.5 text-left ${autoPlayNext ? "bg-brass text-void font-medium" : "bg-surface text-ink-muted hover:text-ink"}`}
        >
          Auto-play next episode: {autoPlayNext ? "On" : "Off"}
        </button>
        <button
          type="button"
          onClick={onToggleAutoSkipIntro}
          className={`mt-1 rounded-[4px] px-2.5 py-1.5 text-left ${autoSkipIntro ? "bg-brass text-void font-medium" : "bg-surface text-ink-muted hover:text-ink"}`}
        >
          Auto-skip intro: {autoSkipIntro ? "On" : "Off"}
        </button>
      </div>

      <div>
        <div className="mb-1.5 font-display text-[13px] font-semibold text-ink">
          Playback speed
        </div>
        <div className="flex flex-wrap gap-1">
          {PLAYBACK_SPEEDS.map((rate) => (
            <button
              key={rate}
              type="button"
              onClick={() => onRateChange(rate)}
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

      {hasRemuxUrl ? (
        <div className="flex flex-col gap-2 border-t border-white/[0.08] pt-2">
          <div className="font-display text-[13px] font-semibold text-ink">
            Audio & Codec Engine
          </div>
          <button
            type="button"
            onClick={() => onSwitchRemuxMode(!remuxEnabled)}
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
              onClick={onToggleVideoTranscode}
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
                onClick={() => onSelectRemuxAudioTrack(tr.audio_idx)}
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
              onClick={() => onLevelSelect(-1)}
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
                onClick={() => onLevelSelect(lvl.index)}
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
                onClick={() => onHlsAudioSelect(tr.index)}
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
                onClick={() => onNativeAudioSelect(tr.index)}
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
  );
}
