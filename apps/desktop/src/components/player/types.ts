import type { SubtitleBgOpacity, SubtitleColor } from "@/lib/playerPrefs";
import type { ExternalPlayerInfo, PlaybackSession } from "@/types/player";

export interface VideoPlayerModalProps {
  session: PlaybackSession;
  externalPlayers: ExternalPlayerInfo[];
  hasNextEpisode?: boolean;
  nextEpisodeLabel?: string;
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

export const SUB_COLORS: { id: SubtitleColor; label: string; textColor: string }[] = [
  { id: "white", label: "White", textColor: "#ffffff" },
  { id: "yellow", label: "Yellow", textColor: "#facc15" },
  { id: "cream", label: "Cream", textColor: "#f5ebd1" },
];

export const SUB_BG_OPACITIES: { value: SubtitleBgOpacity; label: string }[] = [
  { value: 0, label: "0%" },
  { value: 0.5, label: "50%" },
  { value: 0.75, label: "75%" },
  { value: 0.9, label: "90%" },
];

export const SUB_BOTTOM_OFFSET_STEP = 16;
export const SUB_OFFSET_MIN = -60;
export const SUB_OFFSET_MAX = 60;
export const SUB_OFFSET_STEP_KEYBOARD = 0.25;
export const SUB_OFFSET_STEP_MENU = 0.5;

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

// Shift is used by player shortcuts such as Shift+Arrow and Shift+G.
export function hasCommandModifier(event: KeyboardEvent): boolean {
  return event.ctrlKey || event.metaKey || event.altKey;
}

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

const INTERACTIVE_CONTROL_SELECTOR = [
  "button",
  "a[href]",
  "select",
  "summary",
  "input",
  "textarea",
  '[contenteditable="true"]',
  '[contenteditable=""]',
  '[role="button"]',
  '[role="checkbox"]',
  '[role="menuitem"]',
  '[role="menuitemcheckbox"]',
  '[role="menuitemradio"]',
  '[role="option"]',
  '[role="radio"]',
  '[role="switch"]',
  '[role="slider"]',
  '[role="spinbutton"]',
  '[role="tab"]',
  '[role="textbox"]',
  '[role="combobox"]',
  '[role="listbox"]',
].join(", ");

export function isInteractiveControlElement(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  if (target.isContentEditable) {
    return true;
  }
  return Boolean(target.closest?.(INTERACTIVE_CONTROL_SELECTOR));
}
