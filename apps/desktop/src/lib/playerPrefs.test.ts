// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_PLAYER_PREFERENCES,
  PLAYER_PREFS_STORAGE_KEY,
  loadPlayerPreferences,
  resetPlayerPreferences,
  sanitizePlayerPreferences,
  savePlayerPreferences,
} from "./playerPrefs";

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.get(key) ?? null;
    },
    key(index: number) {
      return Array.from(map.keys())[index] ?? null;
    },
    removeItem(key: string) {
      map.delete(key);
    },
    setItem(key: string, value: string) {
      map.set(key, String(value));
    },
  };
}

describe("playerPrefs", () => {
  let mockStorage: Storage;
  let originalDescriptor: PropertyDescriptor | undefined;

  beforeEach(() => {
    originalDescriptor = Object.getOwnPropertyDescriptor(window, "localStorage");
    mockStorage = createMemoryStorage();
    Object.defineProperty(window, "localStorage", {
      value: mockStorage,
      configurable: true,
    });
    resetPlayerPreferences();
  });

  afterEach(() => {
    vi.restoreAllMocks();
    if (originalDescriptor) {
      Object.defineProperty(window, "localStorage", originalDescriptor);
    }
    resetPlayerPreferences();
  });

  it("returns defaults when storage is empty", () => {
    expect(loadPlayerPreferences()).toEqual(DEFAULT_PLAYER_PREFERENCES);
  });

  it("persists and reloads valid preferences via localStorage", () => {
    savePlayerPreferences({
      volume: 0.45,
      muted: true,
      playbackRate: 1.5,
      subLangFilter: "en",
      subSizePx: 26,
      autoSelectSubtitles: false,
      subColor: "yellow",
      subBgOpacity: 0.9,
      subBottomOffsetPx: 32,
      autoPlayNext: true,
      autoSkipIntro: false,
    });

    const raw = window.localStorage.getItem(PLAYER_PREFS_STORAGE_KEY);
    expect(raw).not.toBeNull();
    expect(loadPlayerPreferences()).toEqual({
      volume: 0.45,
      muted: true,
      playbackRate: 1.5,
      subLangFilter: "en",
      subSizePx: 26,
      autoSelectSubtitles: false,
      subColor: "yellow",
      subBgOpacity: 0.9,
      subBottomOffsetPx: 32,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
  });

  it("hydrates legacy v1 preferences with default subtitle ergonomics fields", () => {
    window.localStorage.setItem(
      PLAYER_PREFS_STORAGE_KEY,
      JSON.stringify({
        volume: 0.8,
        muted: false,
        playbackRate: 1.25,
        subLangFilter: "id",
        subSizePx: 21,
      }),
    );

    expect(loadPlayerPreferences()).toEqual({
      volume: 0.8,
      muted: false,
      playbackRate: 1.25,
      subLangFilter: "id",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
  });

  it("clamps out-of-range numbers and falls back cleanly on invalid or non-finite values", () => {
    expect(
      sanitizePlayerPreferences({
        volume: 5,
        muted: "yes",
        playbackRate: 0.1,
        subLangFilter: "   ",
        subSizePx: 99.6,
        autoSelectSubtitles: "nope",
        subColor: "neon-pink",
        subBgOpacity: 0.33,
        subBottomOffsetPx: 400.4,
      }),
    ).toEqual({
      volume: 1,
      muted: false,
      playbackRate: 0.5,
      subLangFilter: "all",
      subSizePx: 36,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 160,
      autoPlayNext: true,
      autoSkipIntro: false,
    });

    expect(
      sanitizePlayerPreferences({
        volume: Number.NaN,
        muted: true,
        playbackRate: Number.POSITIVE_INFINITY,
        subLangFilter: "x".repeat(32),
        subSizePx: 8.2,
        autoSelectSubtitles: false,
        subColor: "cream",
        subBgOpacity: 0,
        subBottomOffsetPx: -25,
      }),
    ).toEqual({
      volume: 1,
      muted: true,
      playbackRate: 1,
      subLangFilter: "all",
      subSizePx: 14,
      autoSelectSubtitles: false,
      subColor: "cream",
      subBgOpacity: 0,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
  });

  it("recovers from corrupt JSON in localStorage", () => {
    window.localStorage.setItem(PLAYER_PREFS_STORAGE_KEY, "{not-valid-json");
    expect(loadPlayerPreferences()).toEqual(DEFAULT_PLAYER_PREFERENCES);
  });

  it("falls back to in-memory preferences when localStorage throws", () => {
    vi.spyOn(mockStorage, "setItem").mockImplementation(() => {
      throw new Error("QuotaExceededError");
    });
    vi.spyOn(mockStorage, "getItem").mockImplementation(() => {
      throw new Error("SecurityError");
    });

    savePlayerPreferences({
      volume: 0.6,
      muted: false,
      playbackRate: 1.25,
      subLangFilter: "ja",
      subSizePx: 32,
      autoSelectSubtitles: false,
      subColor: "cream",
      subBgOpacity: 0.5,
      subBottomOffsetPx: 16,
      autoPlayNext: true,
      autoSkipIntro: false,
    });

    expect(loadPlayerPreferences()).toEqual({
      volume: 0.6,
      muted: false,
      playbackRate: 1.25,
      subLangFilter: "ja",
      subSizePx: 32,
      autoSelectSubtitles: false,
      subColor: "cream",
      subBgOpacity: 0.5,
      subBottomOffsetPx: 16,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
  });
});
