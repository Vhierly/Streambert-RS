import type { RefObject } from "react";
import { Upload } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  SUB_BOTTOM_OFFSET_MAX,
  SUB_BOTTOM_OFFSET_MIN,
  type SubtitleBgOpacity,
  type SubtitleColor,
} from "@/lib/playerPrefs";
import { formatSubOffset } from "@/lib/subtitles";
import type {
  EmbeddedSubtitleInfo,
  LoadedSubtitleTrack,
  OnlineSubtitleItem,
} from "@/types/player";
import {
  SUB_BG_OPACITIES,
  SUB_BOTTOM_OFFSET_STEP,
  SUB_COLORS,
  SUB_LANG_FILTERS,
  SUB_OFFSET_STEP_MENU,
  SUB_SIZES,
} from "./types";

interface PlayerSubtitlesMenuProps {
  subInputRef: RefObject<HTMLInputElement>;
  subError: string | null;
  selectedSubId: string;
  subTracks: LoadedSubtitleTrack[];
  imdbId?: string | null;
  onlineSubs: OnlineSubtitleItem[];
  filteredOnlineSubs: OnlineSubtitleItem[];
  loadingOnlineSubs: boolean;
  subLangFilter: string;
  autoSelectSubtitles: boolean;
  loadingSubId: string | null;
  embeddedSubs: EmbeddedSubtitleInfo[];
  embeddedStreaming: boolean;
  subOffsetSecs: number;
  subSizePx: number;
  subColor: SubtitleColor;
  subBgOpacity: SubtitleBgOpacity;
  subBottomOffsetPx: number;
  onSubtitleFileChange: (event: React.ChangeEvent<HTMLInputElement>) => void;
  onDisableSubtitles: () => void;
  onSelectLoadedTrack: (track: LoadedSubtitleTrack) => void;
  onSetSubLangFilter: (filterId: string) => void;
  onToggleAutoSelect: () => void;
  onRetryOnlineSubtitles: () => void;
  onSelectOnlineSub: (sub: OnlineSubtitleItem) => void;
  onSelectEmbeddedSub: (subIdx: number, label: string) => void;
  onAdjustSubOffset: (delta: number) => void;
  onResetSubOffset: () => void;
  onSetSubSizePx: (px: number) => void;
  onSetSubColor: (color: SubtitleColor) => void;
  onSetSubBgOpacity: (opacity: SubtitleBgOpacity) => void;
  onSetSubBottomOffsetPx: (px: number) => void;
}

export function PlayerSubtitlesMenu({
  subInputRef,
  subError,
  selectedSubId,
  subTracks,
  imdbId,
  onlineSubs,
  filteredOnlineSubs,
  loadingOnlineSubs,
  subLangFilter,
  autoSelectSubtitles,
  loadingSubId,
  embeddedSubs,
  embeddedStreaming,
  subOffsetSecs,
  subSizePx,
  subColor,
  subBgOpacity,
  subBottomOffsetPx,
  onSubtitleFileChange,
  onDisableSubtitles,
  onSelectLoadedTrack,
  onSetSubLangFilter,
  onToggleAutoSelect,
  onRetryOnlineSubtitles,
  onSelectOnlineSub,
  onSelectEmbeddedSub,
  onAdjustSubOffset,
  onResetSubOffset,
  onSetSubSizePx,
  onSetSubColor,
  onSetSubBgOpacity,
  onSetSubBottomOffsetPx,
}: PlayerSubtitlesMenuProps) {
  const preferredLangLabel =
    SUB_LANG_FILTERS.find((lf) => lf.id === subLangFilter)?.label ?? subLangFilter.toUpperCase();
  return (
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
          onChange={onSubtitleFileChange}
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
          onClick={onDisableSubtitles}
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
            onClick={() => onSelectLoadedTrack(track)}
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

      <div className="flex items-center justify-between gap-2 rounded-[4px] bg-surface/60 px-2.5 py-1.5">
        <div className="flex flex-col">
          <span className="text-[12px] font-medium text-ink">Auto-select</span>
          <span className="text-[11px] text-ink-muted">
            {subLangFilter === "all" ? "Select language below" : `Prefer ${preferredLangLabel}`}
          </span>
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={autoSelectSubtitles}
          aria-label="Auto-select subtitles"
          onClick={onToggleAutoSelect}
          className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors ${
            autoSelectSubtitles ? "bg-brass" : "bg-white/20"
          }`}
        >
          <span
            className={`inline-block h-3.5 w-3.5 rounded-full bg-void transition-transform ${
              autoSelectSubtitles ? "translate-x-[18px]" : "translate-x-[3px]"
            }`}
          />
        </button>
      </div>

      {/* Keep Online Subtitles rendered above the bounded scrollable Embedded Tracks list */}
      <div className="flex flex-col gap-2 border-t border-white/[0.08] pt-2">
        <div className="flex items-center justify-between gap-2">
          <span className="text-[11px] font-semibold uppercase tracking-wide text-ink-muted">
            Online Subtitles
          </span>
          <div className="flex items-center gap-1">
            {SUB_LANG_FILTERS.map((lf) => (
              <button
                key={lf.id}
                type="button"
                onClick={() => onSetSubLangFilter(lf.id)}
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
        </div>
        {onlineSubs.length === 0 && imdbId && !loadingOnlineSubs ? (
          <div className="flex justify-end">
            <button
              type="button"
              onClick={onRetryOnlineSubtitles}
              className="rounded-[3px] bg-surface px-2 py-0.5 text-[11px] text-ink-muted hover:text-ink"
            >
              Retry
            </button>
          </div>
        ) : null}

        {loadingOnlineSubs ? (
          <p className="text-[12px] text-ink-muted">Searching OpenSubtitles...</p>
        ) : !imdbId ? (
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
                  onClick={() => onSelectOnlineSub(sub)}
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
                  onClick={() => onSelectEmbeddedSub(sub.sub_idx, sub.label)}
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

      <div className="flex flex-col gap-2 border-t border-white/[0.08] pt-2">
        <div className="flex items-center justify-between gap-2">
          <span className="text-ink-muted">Timing offset</span>
          <div className="flex items-center gap-1 tabular-nums">
            <button
              type="button"
              onClick={() => onAdjustSubOffset(-SUB_OFFSET_STEP_MENU)}
              className="rounded-[4px] bg-surface px-2 py-1 text-ink hover:bg-white/10"
            >
              -0.5s
            </button>
            <span className="w-14 text-center text-ink">{formatSubOffset(subOffsetSecs)}</span>
            <button
              type="button"
              onClick={() => onAdjustSubOffset(SUB_OFFSET_STEP_MENU)}
              className="rounded-[4px] bg-surface px-2 py-1 text-ink hover:bg-white/10"
            >
              +0.5s
            </button>
            <button
              type="button"
              aria-label="Reset subtitle timing"
              title="Reset to 0s (Shift+G)"
              disabled={subOffsetSecs === 0}
              onClick={onResetSubOffset}
              className="rounded-[4px] bg-surface px-1.5 py-1 text-[11px] text-ink-muted hover:bg-white/10 hover:text-ink disabled:opacity-40"
            >
              Reset
            </button>
          </div>
        </div>
        <span className="text-[11px] text-ink-muted">Keys: G -0.25s · H +0.25s · Shift+G reset</span>
      </div>

      <div className="flex items-center justify-between">
        <span className="text-ink-muted">Text size</span>
        <div className="flex items-center gap-1">
          {SUB_SIZES.map((sz) => (
            <button
              key={sz.id}
              type="button"
              onClick={() => onSetSubSizePx(sz.px)}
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

      <div className="flex items-center justify-between">
        <span className="text-ink-muted">Text color</span>
        <div className="flex items-center gap-1">
          {SUB_COLORS.map((color) => (
            <button
              key={color.id}
              type="button"
              onClick={() => onSetSubColor(color.id)}
              className={`flex items-center gap-1.5 rounded-[4px] px-2 py-1 text-[12px] ${
                subColor === color.id
                  ? "bg-brass text-void font-medium"
                  : "bg-surface text-ink-muted hover:text-ink"
              }`}
            >
              <span
                aria-hidden="true"
                className="inline-block h-2.5 w-2.5 rounded-full border border-black/30"
                style={{ backgroundColor: color.textColor }}
              />
              <span>{color.label}</span>
            </button>
          ))}
        </div>
      </div>

      <div className="flex items-center justify-between">
        <span className="text-ink-muted">Background</span>
        <div className="flex items-center gap-1">
          {SUB_BG_OPACITIES.map((opt) => (
            <button
              key={opt.label}
              type="button"
              onClick={() => onSetSubBgOpacity(opt.value)}
              className={`rounded-[4px] px-1.5 py-1 text-[12px] tabular-nums ${
                subBgOpacity === opt.value
                  ? "bg-brass text-void font-medium"
                  : "bg-surface text-ink-muted hover:text-ink"
              }`}
            >
              {opt.label}
            </button>
          ))}
        </div>
      </div>

      <div className="flex items-center justify-between">
        <span className="text-ink-muted">Position</span>
        <div className="flex items-center gap-1.5 tabular-nums">
          <button
            type="button"
            aria-label="Lower subtitle position"
            disabled={subBottomOffsetPx <= SUB_BOTTOM_OFFSET_MIN}
            onClick={() =>
              onSetSubBottomOffsetPx(
                Math.max(SUB_BOTTOM_OFFSET_MIN, subBottomOffsetPx - SUB_BOTTOM_OFFSET_STEP),
              )
            }
            className="rounded-[4px] bg-surface px-2.5 py-1 text-ink hover:bg-white/10 disabled:opacity-40"
          >
            -
          </button>
          <span className="w-12 text-center text-ink">{subBottomOffsetPx}px</span>
          <button
            type="button"
            aria-label="Raise subtitle position"
            disabled={subBottomOffsetPx >= SUB_BOTTOM_OFFSET_MAX}
            onClick={() =>
              onSetSubBottomOffsetPx(
                Math.min(SUB_BOTTOM_OFFSET_MAX, subBottomOffsetPx + SUB_BOTTOM_OFFSET_STEP),
              )
            }
            className="rounded-[4px] bg-surface px-2.5 py-1 text-ink hover:bg-white/10 disabled:opacity-40"
          >
            +
          </button>
        </div>
      </div>
    </div>
  );
}
