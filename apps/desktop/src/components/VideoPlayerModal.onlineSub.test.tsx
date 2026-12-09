import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { api, resetDemoState } from "../lib/ipc";
import { resetPlayerPreferences } from "../lib/playerPrefs";
import type { OnlineSubtitleItem, PlaybackSession } from "../types/player";
import { VideoPlayerModal } from "./VideoPlayerModal";

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const ONLINE_SUB_A: OnlineSubtitleItem = {
  id: "sub-a",
  lang: "en",
  lang_label: "English A",
  source: "OpenSubtitles",
  url: "https://subs.example.invalid/a.vtt",
};

const ONLINE_SUB_B: OnlineSubtitleItem = {
  id: "sub-b",
  lang: "id",
  lang_label: "Indonesian B",
  source: "SubDL",
  url: "https://subs.example.invalid/b.vtt",
};

function makeSession(overrides: Partial<PlaybackSession> = {}): PlaybackSession {
  return {
    title: "Online Sub Race Test",
    streamUrl: "http://127.0.0.1:4444/local/race-test",
    isHls: false,
    mediaKind: "Movie",
    tmdbId: 0,
    imdbId: "tt9990078",
    durationHintSecs: 1200,
    ...overrides,
  };
}

describe("VideoPlayerModal online subtitle race guards (#78)", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();
    resetPlayerPreferences();
    vi.spyOn(api, "fetchSkipSegments").mockResolvedValue([]);
    vi.spyOn(api, "getWatchProgress").mockResolvedValue(null);
    vi.spyOn(api, "updateDiscordActivity");
    vi.spyOn(api, "clearDiscordActivity");
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([ONLINE_SUB_A, ONLINE_SUB_B]);
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("ignores stale slow online fetch when superseded by a newer online fetch", async () => {
    const deferredA = createDeferred<string>();
    const deferredB = createDeferred<string>();
    vi.spyOn(api, "fetchSubtitleVtt").mockImplementation((url) => {
      if (url === ONLINE_SUB_A.url) return deferredA.promise;
      if (url === ONLINE_SUB_B.url) return deferredB.promise;
      return Promise.reject(new Error(`Unexpected URL: ${url}`));
    });

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Online Sub Race Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    const btnA = await within(dialog).findByRole("button", { name: /English A/i });
    const btnB = await within(dialog).findByRole("button", { name: /Indonesian B/i });

    fireEvent.click(btnA);
    expect(within(btnA).getByText("Loading...")).toBeInTheDocument();

    fireEvent.click(btnB);
    expect(within(btnB).getByText("Loading...")).toBeInTheDocument();

    // Stale A rejects while B is still in flight: must not set error or clear B's loading state.
    await act(async () => {
      deferredA.reject(new Error("Stale A timeout"));
      await Promise.resolve();
    });
    expect(within(dialog).queryByText("Stale A timeout")).not.toBeInTheDocument();
    expect(within(btnB).getByText("Loading...")).toBeInTheDocument();

    // B resolves and becomes active.
    await act(async () => {
      deferredB.resolve("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nSubtitle B Cue\n");
    });

    expect(await within(dialog).findByText("Subtitle B Cue")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Indonesian B (SubDL)" })).toHaveClass("bg-brass");
    expect(within(dialog).queryByRole("button", { name: "English A (OpenSubtitles)" })).not.toBeInTheDocument();
  });

  it("ignores stale slow online fetch resolution after user selects a newer online sub", async () => {
    const deferredA = createDeferred<string>();
    const deferredB = createDeferred<string>();
    vi.spyOn(api, "fetchSubtitleVtt").mockImplementation((url) => {
      if (url === ONLINE_SUB_A.url) return deferredA.promise;
      return deferredB.promise;
    });

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Online Sub Race Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(dialog).findByRole("button", { name: /English A/i }));
    fireEvent.click(await within(dialog).findByRole("button", { name: /Indonesian B/i }));

    await act(async () => {
      deferredB.resolve("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nNewer B Cue\n");
    });
    expect(await within(dialog).findByText("Newer B Cue")).toBeInTheDocument();

    // Stale A resolves late: must not overwrite B or add A to tracks.
    await act(async () => {
      deferredA.resolve("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nStale A Cue\n");
    });

    expect(within(dialog).getByText("Newer B Cue")).toBeInTheDocument();
    expect(within(dialog).queryByText("Stale A Cue")).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: "English A (OpenSubtitles)" })).not.toBeInTheDocument();
  });

  it("ignores stale slow online fetch when user switches to Off", async () => {
    const deferredA = createDeferred<string>();
    vi.spyOn(api, "fetchSubtitleVtt").mockReturnValue(deferredA.promise);

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Online Sub Race Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    const btnA = await within(dialog).findByRole("button", { name: /English A/i });
    fireEvent.click(btnA);
    expect(within(btnA).getByText("Loading...")).toBeInTheDocument();

    const offBtn = within(dialog).getByRole("button", { name: /^Off$/i });
    fireEvent.click(offBtn);
    expect(offBtn).toHaveClass("bg-brass");
    expect(within(btnA).queryByText("Loading...")).not.toBeInTheDocument();

    await act(async () => {
      deferredA.resolve("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nShould Not Appear\n");
    });

    expect(offBtn).toHaveClass("bg-brass");
    expect(within(dialog).queryByText("Should Not Appear")).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: "English A (OpenSubtitles)" })).not.toBeInTheDocument();
  });

  it("ignores stale online fetch when switching to an embedded track without aborting or clearing its loading state", async () => {
    const deferredOnline = createDeferred<string>();
    vi.spyOn(api, "fetchSubtitleVtt").mockReturnValue(deferredOnline.promise);

    let capturedSignal: AbortSignal | null | undefined;
    const deferredEmbeddedRes = createDeferred<Response>();
    const fetchMock = vi.fn().mockImplementation((_url: RequestInfo | URL, init?: RequestInit) => {
      capturedSignal = init?.signal;
      return deferredEmbeddedRes.promise;
    });
    vi.stubGlobal("fetch", fetchMock);

    render(
      <VideoPlayerModal
        session={makeSession({
          remuxUrl: "http://127.0.0.1:4444/remux/race-test",
          remuxToken: "race-tok",
          embeddedSubs: [{ sub_idx: 0, lang: "en", codec: "ass", label: "English [ASS]" }],
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );
    const dialog = screen.getByRole("dialog", { name: /Playing Online Sub Race Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(dialog).findByRole("button", { name: /English A/i }));

    // Switch to embedded track while online fetch is still pending.
    fireEvent.click(within(dialog).getByRole("button", { name: /English \[ASS\]/i }));
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledTimes(1);
    });
    expect(within(dialog).getByRole("button", { name: "Connecting..." })).toBeInTheDocument();

    // Stale online fetch finishes while embedded stream is connecting:
    // must NOT abort embedded fetch and must NOT clear "Connecting..." loading state.
    await act(async () => {
      deferredOnline.resolve("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nStale Online Cue\n");
    });

    expect(capturedSignal?.aborted).toBe(false);
    expect(within(dialog).getByRole("button", { name: "Connecting..." })).toBeInTheDocument();
    expect(within(dialog).queryByText("Stale Online Cue")).not.toBeInTheDocument();

    // Resolve embedded fetch cleanly.
    await act(async () => {
      deferredEmbeddedRes.resolve(
        new Response("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nEmbedded ASS Cue\n", {
          status: 200,
          headers: { "Content-Type": "text/vtt" },
        }),
      );
    });

    expect(await within(dialog).findByText("Embedded ASS Cue")).toBeInTheDocument();
    expect(within(dialog).queryByText("Stale Online Cue")).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: "English A (OpenSubtitles)" })).not.toBeInTheDocument();
  });

  it("deduplicates loaded online subtitle tracks across re-selection", async () => {
    const fetchSubSpy = vi
      .spyOn(api, "fetchSubtitleVtt")
      .mockResolvedValue("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nCached Cue\n");

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Online Sub Race Test/i });

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    const btnA = await within(dialog).findByRole("button", { name: /English A/i });
    fireEvent.click(btnA);

    await waitFor(() => {
      expect(within(dialog).getAllByRole("button", { name: "English A (OpenSubtitles)" })).toHaveLength(1);
    });
    expect(fetchSubSpy).toHaveBeenCalledTimes(1);

    // Toggle Off and click the online subtitle again: selects cached track with no duplicate entry.
    fireEvent.click(within(dialog).getByRole("button", { name: /^Off$/i }));
    fireEvent.click(btnA);

    expect(within(dialog).getAllByRole("button", { name: "English A (OpenSubtitles)" })).toHaveLength(1);
    expect(within(dialog).getByRole("button", { name: "English A (OpenSubtitles)" })).toHaveClass("bg-brass");
    expect(fetchSubSpy).toHaveBeenCalledTimes(1);
  });

  it("does not update state after unmount when an in-flight online subtitle fetch settles", async () => {
    const deferredA = createDeferred<string>();
    vi.spyOn(api, "fetchSubtitleVtt").mockReturnValue(deferredA.promise);
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});

    const { unmount } = render(
      <VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />,
    );
    const dialog = screen.getByRole("dialog", { name: /Playing Online Sub Race Test/i });

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(dialog).findByRole("button", { name: /English A/i }));

    unmount();

    await act(async () => {
      deferredA.resolve("WEBVTT\n\n00:00:08.000 --> 00:00:14.000\nLate Cue\n");
    });

    expect(errorSpy).not.toHaveBeenCalled();
  });
});
