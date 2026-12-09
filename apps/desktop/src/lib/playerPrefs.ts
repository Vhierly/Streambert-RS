export const PLAYER_PREFS_STORAGE_KEY = "streambert_player_prefs_v1";

export interface PlayerPreferences {
  volume: number;
  muted: boolean;
  playbackRate: number;
  subLangFilter: string;
  subSizePx: number;
}

export const DEFAULT_PLAYER_PREFERENCES: PlayerPreferences = {
  volume: 1,
  muted: false,
  playbackRate: 1,
  subLangFilter: "all",
  subSizePx: 21,
};

let memoryPlayerPreferences: PlayerPreferences = { ...DEFAULT_PLAYER_PREFERENCES };

function clampNumber(value: unknown, min: number, max: number, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return fallback;
  }
  return Math.min(max, Math.max(min, value));
}

export function sanitizePlayerPreferences(raw: unknown): PlayerPreferences {
  if (!raw || typeof raw !== "object") {
    return { ...DEFAULT_PLAYER_PREFERENCES };
  }
  const obj = raw as Record<string, unknown>;
  const volume = Number(clampNumber(obj.volume, 0, 1, DEFAULT_PLAYER_PREFERENCES.volume).toFixed(2));
  const muted = typeof obj.muted === "boolean" ? obj.muted : DEFAULT_PLAYER_PREFERENCES.muted;
  const playbackRate = Number(
    clampNumber(obj.playbackRate, 0.5, 2, DEFAULT_PLAYER_PREFERENCES.playbackRate).toFixed(2),
  );
  const rawLang = typeof obj.subLangFilter === "string" ? obj.subLangFilter.trim() : "";
  const subLangFilter =
    rawLang.length > 0 && rawLang.length <= 16 ? rawLang : DEFAULT_PLAYER_PREFERENCES.subLangFilter;
  const subSizePx = Math.round(
    clampNumber(obj.subSizePx, 14, 36, DEFAULT_PLAYER_PREFERENCES.subSizePx),
  );

  return {
    volume,
    muted,
    playbackRate,
    subLangFilter,
    subSizePx,
  };
}

export function loadPlayerPreferences(): PlayerPreferences {
  try {
    const ls = typeof window !== "undefined" ? window.localStorage : undefined;
    const raw = ls?.getItem(PLAYER_PREFS_STORAGE_KEY);
    if (raw === undefined || raw === null) {
      return { ...memoryPlayerPreferences };
    }
    const parsed: unknown = JSON.parse(raw);
    const clean = sanitizePlayerPreferences(parsed);
    memoryPlayerPreferences = clean;
    return { ...clean };
  } catch {
    return { ...memoryPlayerPreferences };
  }
}

export function savePlayerPreferences(prefs: PlayerPreferences): PlayerPreferences {
  const clean = sanitizePlayerPreferences(prefs);
  memoryPlayerPreferences = clean;
  try {
    const ls = typeof window !== "undefined" ? window.localStorage : undefined;
    ls?.setItem(PLAYER_PREFS_STORAGE_KEY, JSON.stringify(clean));
  } catch {
    // Ignore storage errors in restricted environments.
  }
  return { ...clean };
}

export function resetPlayerPreferences(): void {
  memoryPlayerPreferences = { ...DEFAULT_PLAYER_PREFERENCES };
  try {
    const ls = typeof window !== "undefined" ? window.localStorage : undefined;
    ls?.removeItem(PLAYER_PREFS_STORAGE_KEY);
  } catch {
    // Ignore storage errors in restricted environments.
  }
}
