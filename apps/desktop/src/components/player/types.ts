import type { ExternalPlayerInfo, PlaybackSession } from "@/types/player";

export interface VideoPlayerModalProps {
  session: PlaybackSession;
  externalPlayers: ExternalPlayerInfo[];
  hasNextEpisode?: boolean;
  onNextEpisode?: () => void;
  onClose: () => void;
}

export interface QualityLevelOption {
  index: number;
  label: string;
}

export interface AudioTrackOption {
  index: number;
  label: string;
}

export const PLAYBACK_SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 2];

export const SUB_SIZES = [
  { id: "S", px: 16 },
  { id: "M", px: 21 },
  { id: "L", px: 26 },
  { id: "XL", px: 32 },
];

export const SUB_LANG_FILTERS = [
  { id: "all", label: "All" },
  { id: "id", label: "ID" },
  { id: "en", label: "EN" },
  { id: "ms", label: "MS" },
  { id: "ja", label: "JP" },
];

export function formatClock(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) {
    return "0:00";
  }
  const s = Math.floor(sec);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(r)}` : `${m}:${pad(r)}`;
}

const NON_TEXT_INPUT_TYPES = new Set([
  "range",
  "button",
  "checkbox",
  "radio",
  "submit",
  "reset",
  "file",
  "color",
]);

export function isTextInputElement(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  if (target.isContentEditable) {
    return true;
  }
  if (target.tagName === "TEXTAREA") {
    return true;
  }
  if (target.tagName === "INPUT") {
    const inputType = (target as HTMLInputElement).type?.toLowerCase() || "text";
    return !NON_TEXT_INPUT_TYPES.has(inputType);
  }
  return false;
}

export function isRangeInputElement(target: HTMLElement | null): boolean {
  return (
    target?.tagName === "INPUT" &&
    (target as HTMLInputElement).type?.toLowerCase() === "range"
  );
}
