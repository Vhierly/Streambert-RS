import type { RefObject } from "react";
import { ArrowLeft, ExternalLink } from "lucide-react";
import { Button } from "@/components/ui/button";
import type {
  AudioTrackInfo,
  ExternalPlayerInfo,
  MagnetStreamStatus,
} from "@/types/player";
import type { AudioTrackOption } from "./types";

interface PlayerTopHudProps {
  topHudRef: RefObject<HTMLDivElement>;
  hudVisible: boolean;
  title: string;
  subtitleLabel?: string;
  probedAudioTracks: AudioTrackInfo[];
  remuxAudioIdx: number;
  useRemux: boolean;
  nativeAudioTracks: AudioTrackOption[];
  currentNativeAudio: number;
  magnetStatus: MagnetStreamStatus | null;
  externalPlayers: ExternalPlayerInfo[];
  onClose: () => void;
  onOpenSettingsMenu: () => void;
  onLaunchExternalPlayer: (player: ExternalPlayerInfo) => void;
}

export function PlayerTopHud({
  topHudRef,
  hudVisible,
  title,
  subtitleLabel,
  probedAudioTracks,
  remuxAudioIdx,
  useRemux,
  nativeAudioTracks,
  currentNativeAudio,
  magnetStatus,
  externalPlayers,
  onClose,
  onOpenSettingsMenu,
  onLaunchExternalPlayer,
}: PlayerTopHudProps) {
  return (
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
        <Button variant="secondary" size="sm" onClick={onClose} className="shrink-0">
          <ArrowLeft size={16} aria-hidden="true" />
          <span>Exit Player</span>
        </Button>
        <div className="min-w-0 flex-1">
          <h2 className="truncate font-display text-[18px] font-semibold text-ink">
            {title}
          </h2>
          {subtitleLabel ? (
            <p className="truncate text-[13px] text-ink-muted">{subtitleLabel}</p>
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
            onClick={onOpenSettingsMenu}
            className="rounded-[4px] border border-white/15 bg-black/70 px-2.5 py-1 text-[11px] font-medium text-ink transition-colors hover:border-brass/60 hover:text-brass"
          >
            Audio: {probedAudioTracks[remuxAudioIdx]?.label ?? `Track ${remuxAudioIdx + 1}`}
          </button>
        ) : !useRemux && nativeAudioTracks.length > 1 ? (
          <button
            type="button"
            onClick={onOpenSettingsMenu}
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
            onClick={() => onLaunchExternalPlayer(player)}
          >
            <ExternalLink size={14} aria-hidden="true" />
            <span>Open in {player.name}</span>
          </Button>
        ))}
      </div>
    </div>
  );
}
