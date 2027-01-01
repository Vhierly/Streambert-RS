import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { resetDemoState } from "../lib/ipc";
import { resetPlayerPreferences } from "../lib/playerPrefs";
import type { PlaybackSession } from "../types/player";
import { VideoPlayerModal } from "./VideoPlayerModal";

const hlsMock = vi.hoisted(() => {
  const instances: MockHlsInstance[] = [];
  interface MockHlsInstance {
    handlers: Map<string, Array<(event: string, data: Record<string, unknown>) => void>>;
    audioTracks: unknown[];
    audioTrack: number;
    autoLevelEnabled: boolean;
    loadSource: ReturnType<typeof vi.fn>;
    attachMedia: ReturnType<typeof vi.fn>;
    startLoad: ReturnType<typeof vi.fn>;
    recoverMediaError: ReturnType<typeof vi.fn>;
    destroy: ReturnType<typeof vi.fn>;
    on: ReturnType<typeof vi.fn>;
    emit: (event: string, data?: Record<string, unknown>) => void;
  }
  class MockHls implements MockHlsInstance {
    static Events = {
      MANIFEST_PARSED: "hlsManifestParsed",
      LEVEL_SWITCHED: "hlsLevelSwitched",
      ERROR: "hlsError",
    };
    static ErrorTypes = {
      NETWORK_ERROR: "networkError",
      MEDIA_ERROR: "mediaError",
      OTHER_ERROR: "otherError",
    };
    static isSupported = vi.fn(() => true);
    handlers = new Map<string, Array<(event: string, data: Record<string, unknown>) => void>>();
    audioTracks: unknown[] = [];
    audioTrack = -1;
    autoLevelEnabled = true;
    loadSource = vi.fn();
    attachMedia = vi.fn();
    startLoad = vi.fn();
    recoverMediaError = vi.fn();
    destroy = vi.fn();
    on = vi.fn((event: string, cb: (event: string, data: Record<string, unknown>) => void) => {
      const list = this.handlers.get(event) ?? [];
      list.push(cb);
      this.handlers.set(event, list);
    });
    constructor() {
      instances.push(this);
    }
    emit(event: string, data: Record<string, unknown> = {}) {
      for (const cb of this.handlers.get(event) ?? []) {
        cb(event, data);
      }
    }
  }
  return { instances, MockHls };
});

vi.mock("hls.js", () => ({ default: hlsMock.MockHls }));

function makeHlsSession(overrides: Partial<PlaybackSession> = {}): PlaybackSession {
  return {
    title: "HLS Recovery Test",
    streamUrl: "https://cdn.example.invalid/live.m3u8",
    isHls: true,
    mediaKind: "Movie",
    tmdbId: 0,
    durationHintSecs: 3600,
    ...overrides,
  };
}

describe("VideoPlayerModal HLS error recovery", () => {
  beforeEach(() => {
    resetDemoState();
    resetPlayerPreferences();
    hlsMock.instances.length = 0;
    hlsMock.MockHls.isSupported.mockReturnValue(true);
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("recovers from bounded fatal network errors, then destroys and offers Retry to recreate HLS", async () => {
    render(
      <VideoPlayerModal session={makeHlsSession()} externalPlayers={[]} onClose={vi.fn()} />,
    );
    const dialog = screen.getByRole("dialog", { name: /Playing HLS Recovery Test/i });

    await waitFor(() => {
      expect(hlsMock.instances).toHaveLength(1);
    });
    const first = hlsMock.instances[0];
    expect(first.loadSource).toHaveBeenCalledWith("https://cdn.example.invalid/live.m3u8");
    expect(first.attachMedia).toHaveBeenCalledTimes(1);

    act(() => {
      first.emit("hlsError", {
        fatal: true,
        type: "networkError",
        details: "manifestLoadError",
      });
    });
    expect(first.startLoad).toHaveBeenCalledTimes(1);
    expect(first.destroy).not.toHaveBeenCalled();
    expect(screen.queryByText("Playback unavailable")).not.toBeInTheDocument();

    act(() => {
      first.emit("hlsError", {
        fatal: true,
        type: "networkError",
        details: "manifestLoadError",
      });
    });
    expect(first.startLoad).toHaveBeenCalledTimes(2);
    expect(first.destroy).not.toHaveBeenCalled();

    act(() => {
      first.emit("hlsError", {
        fatal: true,
        type: "networkError",
        details: "manifestLoadError",
      });
    });
    expect(first.destroy).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Playback unavailable")).toBeInTheDocument();
    expect(screen.getByText(/manifestLoadError/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^Retry$/i }));
    await waitFor(() => {
      expect(hlsMock.instances).toHaveLength(2);
    });
    const second = hlsMock.instances[1];
    expect(second.loadSource).toHaveBeenCalledWith("https://cdn.example.invalid/live.m3u8");
    expect(screen.queryByText("Playback unavailable")).not.toBeInTheDocument();
    expect(dialog.querySelector("video")).toBeTruthy();
  });

  it("recovers a fatal media error once and surfaces the error when recovery also fails", async () => {
    render(
      <VideoPlayerModal session={makeHlsSession()} externalPlayers={[]} onClose={vi.fn()} />,
    );

    await waitFor(() => {
      expect(hlsMock.instances).toHaveLength(1);
    });
    const first = hlsMock.instances[0];

    act(() => {
      first.emit("hlsError", {
        fatal: true,
        type: "mediaError",
        details: "bufferStalledError",
      });
    });
    expect(first.recoverMediaError).toHaveBeenCalledTimes(1);
    expect(first.destroy).not.toHaveBeenCalled();
    expect(screen.queryByText("Playback unavailable")).not.toBeInTheDocument();

    act(() => {
      first.emit("hlsError", {
        fatal: true,
        type: "mediaError",
        details: "bufferStalledError",
      });
    });
    expect(first.recoverMediaError).toHaveBeenCalledTimes(1);
    expect(first.destroy).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Playback unavailable")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Retry$/i })).toBeInTheDocument();
  });
});
