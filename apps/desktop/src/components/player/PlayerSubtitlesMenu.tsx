import type { RefObject } from "react";
import { Upload } from "lucide-react";
import { Button } from "@/components/ui/button";
import type {
  EmbeddedSubtitleInfo,
  LoadedSubtitleTrack,
  OnlineSubtitleItem,
} from "@/types/player";
import { SUB_LANG_FILTERS, SUB_SIZES } from "./types";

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
  loadingSubId: string | null;
  embeddedSubs: EmbeddedSubtitleInfo[];
  embeddedStreaming: boolean;
  subOffsetSecs: number;
  subSizePx: number;
  onSubtitleFileChange: (event: React.ChangeEvent<HTMLInputElement>) => void;
  onDisableSubtitles: () => void;
  onSelectLoadedTrack: (track: LoadedSubtitleTrack) => void;
  onSetSubLangFilter: (filterId: string) => void;
  onRetryOnlineSubtitles: () => void;
  onSelectOnlineSub: (sub: OnlineSubtitleItem) => void;
  onSelectEmbeddedSub: (subIdx: number, label: string) => void;
  onAdjustSubOffset: (delta: number) => void;
  onSetSubSizePx: (px: number) => void;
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
  loadingSubId,
  embeddedSubs,
  embeddedStreaming,
  subOffsetSecs,
  subSizePx,
  onSubtitleFileChange,
  onDisableSubtitles,
  onSelectLoadedTrack,
  onSetSubLangFilter,
  onRetryOnlineSubtitles,
  onSelectOnlineSub,
  onSelectEmbeddedSub,
  onAdjustSubOffset,
  onSetSubSizePx,
}: PlayerSubtitlesMenuProps) {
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

      {/* Keep Online Subtitles rendered above the bounded scrollable Embedded Tracks list */}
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
          ) : imdbId && !loadingOnlineSubs ? (
            <button
              type="button"
              onClick={onRetryOnlineSubtitles}
              className="rounded-[3px] bg-surface px-2 py-0.5 text-[11px] text-ink-muted hover:text-ink"
            >
              Retry
            </button>
          ) : null}
        </div>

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

      <div className="flex items-center justify-between border-t border-white/[0.08] pt-2">
        <span className="text-ink-muted">Timing offset</span>
        <div className="flex items-center gap-1.5 tabular-nums">
          <button
            type="button"
            onClick={() => onAdjustSubOffset(-0.5)}
            className="rounded-[4px] bg-surface px-2 py-1 text-ink hover:bg-white/10"
          >
            -0.5s
          </button>
          <span className="w-10 text-center text-ink">{subOffsetSecs}s</span>
          <button
            type="button"
            onClick={() => onAdjustSubOffset(0.5)}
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
    </div>
  );
}
