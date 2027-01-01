import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { resetDemoState } from "../lib/ipc";
import { resetPlayerPreferences } from "../lib/playerPrefs";
import type { PlaybackSession } from "../types/player";
import { VideoPlayerModal } from "./VideoPlayerModal";

const {
  invokeMock,
  isFullscreenMock,
  setFullscreenMock,
  onResizedMock,
  unlistenMock,
} = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  isFullscreenMock: vi.fn(),
  setFullscreenMock: vi.fn(),
  onResizedMock: vi.fn(),
  unlistenMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isFullscreen: isFullscreenMock,
    setFullscreen: setFullscreenMock,
    onResized: onResizedMock,
    setAlwaysOnTop: vi.fn().mockResolvedValue(undefined),
  }),
}));

function makeSession(overrides: Partial<PlaybackSession> = {}): PlaybackSession {
  return {
    title: "Tauri Fullscreen Test",
    streamUrl: "http://127.0.0.1:4444/local/ep1",
    isHls: false,
    mediaKind: "Movie",
    tmdbId: 142,
    imdbId: "tt0000142",
    ...overrides,
  };
}

describe("VideoPlayerModal Tauri fullscreen sync (#301)", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    resetDemoState();
    resetPlayerPreferences();
    invokeMock.mockReset();
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "get_watch_progress") {
        return null;
      }
      if (command === "fetch_skip_segments" || command === "search_online_subtitles") {
        return [];
      }
      return undefined;
    });
    isFullscreenMock.mockReset();
    setFullscreenMock.mockReset().mockResolvedValue(undefined);
    onResizedMock.mockReset();
    unlistenMock.mockReset();
  });

  afterEach(() => {
    cleanup();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    vi.restoreAllMocks();
  });

  it("syncs OS-initiated fullscreen exit and closes on Escape without re-entering fullscreen", async () => {
    let resizeHandler: (() => void) | null = null;
    onResizedMock.mockImplementation(async (handler: () => void) => {
      resizeHandler = handler;
      return unlistenMock;
    });
    let fullscreen = true;
    isFullscreenMock.mockImplementation(async () => fullscreen);
    const onClose = vi.fn();

    const { unmount } = render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        onClose={onClose}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Tauri Fullscreen Test/i });
    await waitFor(() => {
      expect(within(dialog).getByRole("button", { name: /Exit fullscreen/i })).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(resizeHandler).not.toBeNull();
    });

    fullscreen = false;
    await act(async () => {
      resizeHandler?.();
    });
    await waitFor(() => {
      expect(within(dialog).getByRole("button", { name: /^Fullscreen$/i })).toBeInTheDocument();
    });

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(setFullscreenMock).not.toHaveBeenCalledWith(true);
    expect(setFullscreenMock).toHaveBeenCalledWith(false);

    unmount();
    expect(unlistenMock).toHaveBeenCalledTimes(1);
  });
});
