import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { api, resetDemoState } from "../lib/ipc";
import {
  DEFAULT_PLAYER_PREFERENCES,
  resetPlayerPreferences,
  savePlayerPreferences,
} from "../lib/playerPrefs";
import type { PlaybackSession } from "../types/player";
import { VideoPlayerModal } from "./VideoPlayerModal";

function makeSession(overrides: Partial<PlaybackSession> = {}): PlaybackSession {
  return {
    title: "Up Next Test",
    streamUrl: "http://127.0.0.1:4444/local/ep1",
    isHls: false,
    mediaKind: "Tv",
    tmdbId: 142,
    season: 1,
    episode: 1,
    imdbId: "tt0000142",
    durationHintSecs: 1400,
    ...overrides,
  };
}

function setupMocks() {
  window.history.replaceState({}, "", "/");
  delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  delete (window as unknown as Record<string, unknown>).__TAURI__;
  resetDemoState();
  resetPlayerPreferences();
  vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
  vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
  vi.spyOn(api, "updateDiscordActivity");
  vi.spyOn(api, "clearDiscordActivity");
}

function getVideo(): HTMLVideoElement {
  const dialog = screen.getByRole("dialog", { name: /Playing Up Next Test/i });
  return dialog.querySelector("video") as HTMLVideoElement;
}

function endVideo() {
  fireEvent.ended(getVideo());
}

describe("VideoPlayerModal up-next and OSD (#143)", () => {
  beforeEach(() => {
    setupMocks();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("shows a cancellable Up Next countdown instead of jumping episodes", () => {
    const onNextEpisode = vi.fn();
    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        hasNextEpisode
        onNextEpisode={onNextEpisode}
        onClose={vi.fn()}
      />,
    );

    endVideo();

    expect(screen.getByText("Up next")).toBeInTheDocument();
    expect(screen.getByText("Next episode")).toBeInTheDocument();
    expect(screen.getByText("10s")).toBeInTheDocument();
    expect(onNextEpisode).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    expect(screen.queryByText("Up next")).not.toBeInTheDocument();
    expect(onNextEpisode).not.toHaveBeenCalled();
  });

  it("plays the next episode immediately when Play Now is pressed", () => {
    const onNextEpisode = vi.fn();
    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        hasNextEpisode
        onNextEpisode={onNextEpisode}
        onClose={vi.fn()}
      />,
    );

    endVideo();
    fireEvent.click(screen.getByRole("button", { name: "Play Now" }));

    expect(onNextEpisode).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("Up next")).not.toBeInTheDocument();
  });

  it("auto advances when the 10 second countdown expires", async () => {
    vi.useFakeTimers();
    const onNextEpisode = vi.fn();
    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        hasNextEpisode
        onNextEpisode={onNextEpisode}
        onClose={vi.fn()}
      />,
    );

    endVideo();
    expect(screen.getByText("10s")).toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(10_000);
    });

    expect(onNextEpisode).toHaveBeenCalledTimes(1);
  });

  it("cancels the Up Next countdown when the user replays with Space (#299)", async () => {
    vi.useFakeTimers();
    const onNextEpisode = vi.fn();
    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        hasNextEpisode
        onNextEpisode={onNextEpisode}
        onClose={vi.fn()}
      />,
    );

    endVideo();
    expect(screen.getByText("Up next")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: " " });

    expect(screen.queryByText("Up next")).not.toBeInTheDocument();
    await act(async () => {
      vi.advanceTimersByTime(10_000);
    });
    expect(onNextEpisode).not.toHaveBeenCalled();
  });

  it("cancels the Up Next countdown when the user seeks (#299)", async () => {
    vi.useFakeTimers();
    const onNextEpisode = vi.fn();
    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        hasNextEpisode
        onNextEpisode={onNextEpisode}
        onClose={vi.fn()}
      />,
    );

    endVideo();
    expect(screen.getByText("Up next")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "ArrowLeft" });

    expect(screen.queryByText("Up next")).not.toBeInTheDocument();
    await act(async () => {
      vi.advanceTimersByTime(10_000);
    });
    expect(onNextEpisode).not.toHaveBeenCalled();
  });

  it("stays on the finished screen when auto-play next is disabled", () => {
    savePlayerPreferences({ ...DEFAULT_PLAYER_PREFERENCES, autoPlayNext: false });
    const onNextEpisode = vi.fn();
    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        hasNextEpisode
        onNextEpisode={onNextEpisode}
        onClose={vi.fn()}
      />,
    );

    endVideo();

    expect(screen.queryByText("Up next")).not.toBeInTheDocument();
    expect(onNextEpisode).not.toHaveBeenCalled();
  });

  it("shows OSD for volume, seek, speed and percentage jumps, and mutes at zero volume", () => {
    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );
    const video = getVideo();

    fireEvent.keyDown(window, { key: "ArrowUp" });
    expect(screen.getByText("Volume 100%")).toBeInTheDocument();

    for (let i = 0; i < 10; i += 1) {
      fireEvent.keyDown(window, { key: "ArrowDown" });
    }
    expect(screen.getByText("Muted")).toBeInTheDocument();
    expect(video.muted).toBe(true);

    fireEvent.keyDown(window, { key: "ArrowRight" });
    expect(screen.getByText("+10s")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "3" });
    expect(screen.getByText("30%")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "j" });
    expect(screen.getByText("-15s")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "l" });
    expect(screen.getByText("+15s")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: ">" });
    expect(screen.getByText("1.25x")).toBeInTheDocument();
  });

  it("skips the intro automatically when enabled and offers undo", async () => {
    savePlayerPreferences({ ...DEFAULT_PLAYER_PREFERENCES, autoSkipIntro: true });
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([
      { kind: "intro", start_secs: 0, end_secs: 90 },
    ]);

    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const video = getVideo();
    Object.defineProperty(video, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(video);

    await waitFor(() => expect(screen.getByText(/Skipped intro/)).toBeInTheDocument());

    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(screen.queryByText(/Skipped intro/)).not.toBeInTheDocument());
  });

  it("does not auto-skip the intro when the preference is off", async () => {
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([
      { kind: "intro", start_secs: 0, end_secs: 90 },
    ]);

    render(
      <VideoPlayerModal
        session={makeSession()}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const video = getVideo();
    Object.defineProperty(video, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(video);

    await waitFor(() => expect(screen.getByRole("button", { name: /Skip intro/i })).toBeInTheDocument());
    expect(screen.queryByText(/Skipped intro/)).not.toBeInTheDocument();
  });
});