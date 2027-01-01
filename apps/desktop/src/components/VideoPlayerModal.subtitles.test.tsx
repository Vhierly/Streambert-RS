import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { api, resetDemoState } from "../lib/ipc";
import { resetPlayerPreferences, savePlayerPreferences } from "../lib/playerPrefs";
import type { OnlineSubtitleItem, PlaybackSession } from "../types/player";
import { VideoPlayerModal } from "./VideoPlayerModal";

function makeSession(overrides: Partial<PlaybackSession> = {}): PlaybackSession {
  return {
    title: "Subtitle Ergonomics Test",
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

function makeSubtitleFile(name: string, raw: string): File {
  const file = new File([raw], name, { type: "application/x-subrip" });
  if (typeof file.text !== "function") {
    Object.defineProperty(file, "text", { value: async () => raw });
  }
  return file;
}

describe("VideoPlayerModal subtitle ergonomics (#142)", () => {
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
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("auto-selects matching non-forced embedded subtitle on start and across episode switch", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "en",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });

    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    const fetchSubSpy = vi.spyOn(api, "fetchSubtitleVtt");

    const fetchMock = vi.fn().mockImplementation(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/extract-sub/ep1/2.vtt")) {
        return new Response("WEBVTT\n\n00:00:08.000 --> 00:00:15.000\nEp1 Embedded Full\n", {
          status: 200,
          headers: { "Content-Type": "text/vtt" },
        });
      }
      if (url.includes("/extract-sub/ep2/1.vtt")) {
        return new Response("WEBVTT\n\n00:00:08.000 --> 00:00:15.000\nEp2 Embedded Full\n", {
          status: 200,
          headers: { "Content-Type": "text/vtt" },
        });
      }
      return new Response("WEBVTT\n\n", { status: 200 });
    });
    vi.stubGlobal("fetch", fetchMock);

    const { rerender } = render(
      <VideoPlayerModal
        session={makeSession({
          remuxUrl: "http://127.0.0.1:4444/remux/ep1",
          remuxToken: "ep1",
          embeddedSubs: [
            { sub_idx: 0, lang: "jpn", codec: "ass", label: "Embedded • JPN" },
            { sub_idx: 1, lang: "eng", codec: "ass", label: "Embedded • ENG (Forced)" },
            { sub_idx: 2, lang: "eng", codec: "ass", label: "Embedded • ENG" },
          ],
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "http://127.0.0.1:4444/extract-sub/ep1/2.vtt?start=0",
        expect.any(Object),
      );
    });
    expect(await within(dialog).findByText("Ep1 Embedded Full")).toBeInTheDocument();
    expect(fetchSubSpy).not.toHaveBeenCalled();

    rerender(
      <VideoPlayerModal
        session={makeSession({
          streamUrl: "http://127.0.0.1:4444/local/ep2",
          remuxUrl: "http://127.0.0.1:4444/remux/ep2",
          remuxToken: "ep2",
          episode: 2,
          embeddedSubs: [
            { sub_idx: 0, lang: "jpn", codec: "ass", label: "Embedded • JPN" },
            { sub_idx: 1, lang: "eng", codec: "ass", label: "Embedded • ENG" },
          ],
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "http://127.0.0.1:4444/extract-sub/ep2/1.vtt?start=0",
        expect.any(Object),
      );
    });
    expect(await within(dialog).findByText("Ep2 Embedded Full")).toBeInTheDocument();
    expect(fetchSubSpy).not.toHaveBeenCalled();
  });

  it("falls back to matching online subtitle when embedded extraction fails (#300)", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "en",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });

    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    const fetchSubSpy = vi
      .spyOn(api, "fetchSubtitleVtt")
      .mockResolvedValue("WEBVTT\n\n00:00:05.000 --> 00:00:15.000\nOnline Fallback Cue\n");

    const fetchMock = vi.fn().mockImplementation(async () => {
      return new Response("extract failed", { status: 500 });
    });
    vi.stubGlobal("fetch", fetchMock);

    render(
      <VideoPlayerModal
        session={makeSession({
          remuxUrl: "http://127.0.0.1:4444/remux/ep1",
          remuxToken: "ep1",
          embeddedSubs: [
            { sub_idx: 2, lang: "eng", codec: "ass", label: "Embedded • ENG" },
          ],
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "http://127.0.0.1:4444/extract-sub/ep1/2.vtt?start=0",
        expect.any(Object),
      );
    });
    await waitFor(() => {
      expect(fetchSubSpy).toHaveBeenCalledWith("https://subs.example.invalid/en.vtt");
    });
    expect(await within(dialog).findByText("Online Fallback Cue")).toBeInTheDocument();
    expect(
      fetchMock.mock.calls.filter(([input]) => String(input).includes("/extract-sub/ep1/2.vtt")),
    ).toHaveLength(1);
  });

  it("auto-selects matching online subtitle and ignores previous episode results during transition", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "id",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });

    const ep1Online: OnlineSubtitleItem[] = [
      {
        id: "ep1-en",
        lang: "en",
        lang_label: "English",
        url: "https://subs.example.invalid/ep1-en.vtt",
        source: "OpenSubtitles",
      },
      {
        id: "ep1-id",
        lang: "id",
        lang_label: "Indonesian Ep1",
        url: "https://subs.example.invalid/ep1-id.vtt",
        source: "SubDL",
      },
    ];
    const ep2Online: OnlineSubtitleItem[] = [
      {
        id: "ep2-id",
        lang: "id",
        lang_label: "Indonesian Ep2",
        url: "https://subs.example.invalid/ep2-id.vtt",
        source: "SubDL",
      },
    ];

    vi.spyOn(api, "searchOnlineSubtitles").mockImplementation(async (_kind, _imdb, _s, episode) => {
      return episode === 2 ? ep2Online : ep1Online;
    });
    const fetchSubSpy = vi.spyOn(api, "fetchSubtitleVtt").mockImplementation(async (url) => {
      if (url.includes("ep1-id")) {
        return "WEBVTT\n\n00:00:05.000 --> 00:00:15.000\nHalo Ep1\n";
      }
      if (url.includes("ep2-id")) {
        return "WEBVTT\n\n00:00:05.000 --> 00:00:15.000\nHalo Ep2\n";
      }
      return "WEBVTT\n\n";
    });

    const { rerender } = render(
      <VideoPlayerModal session={makeSession({ episode: 1 })} externalPlayers={[]} onClose={vi.fn()} />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    await waitFor(() => {
      expect(fetchSubSpy).toHaveBeenCalledWith("https://subs.example.invalid/ep1-id.vtt");
    });
    expect(await within(dialog).findByText("Halo Ep1")).toBeInTheDocument();

    rerender(
      <VideoPlayerModal
        session={makeSession({
          streamUrl: "http://127.0.0.1:4444/local/ep2",
          episode: 2,
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(fetchSubSpy).toHaveBeenCalledWith("https://subs.example.invalid/ep2-id.vtt");
    });
    expect(await within(dialog).findByText("Halo Ep2")).toBeInTheDocument();
    expect(fetchSubSpy).toHaveBeenCalledTimes(2);
  });

  it("respects manual user override and disabled auto-select preference", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "en",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });

    let resolveSearch!: (subs: OnlineSubtitleItem[]) => void;
    vi.spyOn(api, "searchOnlineSubtitles").mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveSearch = resolve;
        }),
    );
    const fetchSubSpy = vi.spyOn(api, "fetchSubtitleVtt");

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });

    // User manually turns subtitles Off before online search settles.
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /^Off$/i }));

    await act(async () => {
      resolveSearch([
        {
          id: "sub-en",
          lang: "en",
          lang_label: "English",
          url: "https://subs.example.invalid/en.vtt",
          source: "OpenSubtitles",
        },
      ]);
    });

    expect(fetchSubSpy).not.toHaveBeenCalled();

    // Turning Auto-select off persists and prevents auto-load on next mount.
    const autoSwitch = within(dialog).getByRole("switch", { name: /Auto-select subtitles/i });
    expect(autoSwitch).toHaveAttribute("aria-checked", "true");
    fireEvent.click(autoSwitch);
    expect(autoSwitch).toHaveAttribute("aria-checked", "false");

    cleanup();
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "sub-en-2",
        lang: "en",
        lang_label: "English 2",
        url: "https://subs.example.invalid/en2.vtt",
        source: "OpenSubtitles",
      },
    ]);
    const fetchSubSpy2 = vi.spyOn(api, "fetchSubtitleVtt");

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    await waitFor(() => {
      expect(api.searchOnlineSubtitles).toHaveBeenCalled();
    });
    expect(fetchSubSpy2).not.toHaveBeenCalled();
  });

  it("customizes subtitle color, background opacity, and vertical position and persists across remounts", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "sub-en",
        lang: "en",
        lang_label: "English",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    vi.spyOn(api, "fetchSubtitleVtt").mockResolvedValue(
      "WEBVTT\n\n00:00:05.000 --> 00:00:15.000\nStyled Subtitle Line\n",
    );

    const firstRender = render(
      <VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />,
    );
    const dialog1 = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    const videoEl1 = dialog1.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl1, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl1);

    fireEvent.click(within(dialog1).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(dialog1).findByRole("button", { name: /English/i }));
    const cueEl1 = await within(dialog1).findByText("Styled Subtitle Line");

    fireEvent.click(within(dialog1).getByRole("button", { name: /Yellow/i }));
    fireEvent.click(within(dialog1).getByRole("button", { name: "0%" }));
    fireEvent.click(within(dialog1).getByRole("button", { name: /Raise subtitle position/i }));

    expect(cueEl1).toHaveStyle({
      color: "rgb(250, 204, 21)",
      backgroundColor: "rgba(0, 0, 0, 0)",
    });
    expect(cueEl1.style.textShadow).toContain("1px 1px 0");
    // HUD is visible (112px base) + 16px offset = 128px.
    expect(cueEl1.parentElement).toHaveStyle({ bottom: "128px" });
    expect(within(dialog1).getByText("16px")).toBeInTheDocument();

    firstRender.unmount();

    render(
      <VideoPlayerModal
        session={makeSession({ streamUrl: "http://127.0.0.1:4444/local/ep2", episode: 2 })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );
    const dialog2 = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    fireEvent.click(within(dialog2).getByRole("button", { name: /Subtitles/i }));
    expect(within(dialog2).getByRole("button", { name: /Yellow/i })).toHaveClass("bg-brass");
    expect(within(dialog2).getByRole("button", { name: "0%" })).toHaveClass("bg-brass");
    expect(within(dialog2).getByText("16px")).toBeInTheDocument();
  });

  it("adjusts and resets subtitle timing via G, H, Shift+G shortcuts and Reset button without colliding with Ctrl+G/inputs", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "sub-en",
        lang: "en",
        lang_label: "English",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    vi.spyOn(api, "fetchSubtitleVtt").mockResolvedValue(
      "WEBVTT\n\n00:00:10.000 --> 00:00:12.000\nSynced Cue\n",
    );

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 12.15, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(dialog).findByRole("button", { name: /English/i }));

    await waitFor(() => {
      expect(within(dialog).getByRole("button", { name: /English \(OpenSubtitles\)/i })).toBeInTheDocument();
    });
    // Cue ends at 12.0s; at t=12.15s it is not visible yet.
    expect(within(dialog).queryByText("Synced Cue")).not.toBeInTheDocument();

    // Close menu first to verify shortcuts work live while watching without CC menu open.
    fireEvent.keyDown(window, { key: "Escape" });
    expect(within(dialog).queryByRole("region", { name: /Subtitle controls/i })).not.toBeInTheDocument();

    // Press H (+0.25s): cue shifts to 10.25..12.25s and becomes visible at t=12.15s.
    fireEvent.keyDown(window, { key: "h" });
    expect(await within(dialog).findByText("Synced Cue")).toBeInTheDocument();
    expect(within(dialog).getByRole("status")).toHaveTextContent("Subtitle offset: +0.25s");

    // Ctrl+H must be ignored.
    fireEvent.keyDown(window, { key: "h", ctrlKey: true });
    expect(within(dialog).getByRole("status")).toHaveTextContent("Subtitle offset: +0.25s");

    // Press G (-0.25s) back to 0s, then G again to -0.25s.
    fireEvent.keyDown(window, { key: "g" });
    expect(within(dialog).getByRole("status")).toHaveTextContent("Subtitle offset: 0s");
    expect(within(dialog).queryByText("Synced Cue")).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: "g" });
    expect(within(dialog).getByRole("status")).toHaveTextContent("Subtitle offset: -0.25s");

    // Shift+G resets offset back to 0s.
    fireEvent.keyDown(window, { key: "G", shiftKey: true });
    expect(within(dialog).getByRole("status")).toHaveTextContent("Subtitle offset: 0s (Reset)");

    // Open CC menu, nudge with +0.5s, and reset via Reset button.
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    const resetBtn = within(dialog).getByRole("button", { name: /Reset subtitle timing/i });
    expect(resetBtn).toBeDisabled();

    fireEvent.click(within(dialog).getByRole("button", { name: "+0.5s" }));
    expect(within(dialog).getAllByText("+0.5s").length).toBeGreaterThanOrEqual(2);
    expect(resetBtn).not.toBeDisabled();

    fireEvent.click(resetBtn);
    expect(within(resetBtn.parentElement!).getByText("0s")).toBeInTheDocument();
    expect(resetBtn).toBeDisabled();

    // Verify feedback pill auto-dismisses after timeout.
    vi.useFakeTimers();
    try {
      act(() => {
        fireEvent.keyDown(window, { key: "h" });
      });
      expect(within(dialog).getByRole("status")).toBeInTheDocument();
      act(() => {
        vi.advanceTimersByTime(1700);
      });
      expect(within(dialog).queryByRole("status")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores a stale local subtitle import after the session changes (#199)", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    let resolveConvert!: (vtt: string) => void;
    const convertSpy = vi.spyOn(api, "convertSubtitleText").mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          resolveConvert = resolve;
        }),
    );

    const { rerender } = render(
      <VideoPlayerModal
        session={makeSession({ title: "Episode One" })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );
    const dialog = screen.getByRole("dialog", { name: /Playing Episode One/i });
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));

    const fileInput = dialog.querySelector('input[type="file"]') as HTMLInputElement;
    const file = makeSubtitleFile(
      "stale-local.srt",
      "1\n00:00:01,000 --> 00:00:02,000\nStale local line\n",
    );
    fireEvent.change(fileInput, { target: { files: [file] } });
    await waitFor(() => {
      expect(convertSpy).toHaveBeenCalledTimes(1);
    });

    rerender(
      <VideoPlayerModal
        session={makeSession({
          title: "Episode Two",
          streamUrl: "http://127.0.0.1:4444/local/ep2",
          episode: 2,
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );
    const nextDialog = screen.getByRole("dialog", { name: /Playing Episode Two/i });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(
      within(nextDialog).queryByRole("region", { name: /Subtitle controls/i }),
    ).not.toBeInTheDocument();

    await act(async () => {
      resolveConvert("WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nStale converted line\n");
    });

    expect(
      within(nextDialog).queryByRole("region", { name: /Subtitle controls/i }),
    ).not.toBeInTheDocument();
    fireEvent.click(within(nextDialog).getByRole("button", { name: /Subtitles/i }));
    expect(
      within(nextDialog).queryByRole("button", { name: /stale-local\.srt/i }),
    ).not.toBeInTheDocument();
    expect(within(nextDialog).getByRole("button", { name: /^Off$/i })).toHaveClass("bg-brass");
  });

  it("ignores a stale local subtitle import after subtitles are turned off (#199)", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    let rejectConvert!: (reason?: unknown) => void;
    const convertSpy = vi.spyOn(api, "convertSubtitleText").mockImplementation(
      () =>
        new Promise<string>((_, reject) => {
          rejectConvert = reject;
        }),
    );

    render(
      <VideoPlayerModal
        session={makeSession({ title: "Subtitle Off Race" })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );
    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Off Race/i });
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));

    const fileInput = dialog.querySelector('input[type="file"]') as HTMLInputElement;
    const file = makeSubtitleFile(
      "off-race.srt",
      "1\n00:00:01,000 --> 00:00:02,000\nStale off line\n",
    );
    fireEvent.change(fileInput, { target: { files: [file] } });
    await waitFor(() => {
      expect(convertSpy).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(within(dialog).getByRole("button", { name: /^Off$/i }));
    fireEvent.keyDown(window, { key: "Escape" });
    expect(
      within(dialog).queryByRole("region", { name: /Subtitle controls/i }),
    ).not.toBeInTheDocument();

    await act(async () => {
      rejectConvert(new Error("Corrupt subtitle"));
    });

    expect(
      within(dialog).queryByRole("region", { name: /Subtitle controls/i }),
    ).not.toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    expect(
      within(dialog).queryByRole("button", { name: /off-race\.srt/i }),
    ).not.toBeInTheDocument();
    expect(within(dialog).queryByText("Corrupt subtitle")).not.toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: /^Off$/i })).toHaveClass("bg-brass");
  });

  it("ignores a pending local subtitle import after the player unmounts (#199)", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    let rejectConvert!: (reason?: unknown) => void;
    const convertSpy = vi.spyOn(api, "convertSubtitleText").mockImplementation(
      () =>
        new Promise<string>((_, reject) => {
          rejectConvert = reject;
        }),
    );

    const { unmount } = render(
      <VideoPlayerModal
        session={makeSession({ title: "Unmounted Import Race" })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );
    const dialog = screen.getByRole("dialog", { name: /Playing Unmounted Import Race/i });
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));

    const fileInput = dialog.querySelector('input[type="file"]') as HTMLInputElement;
    const file = makeSubtitleFile(
      "unmounted-race.srt",
      "1\n00:00:01,000 --> 00:00:02,000\nUnmounted line\n",
    );
    fireEvent.change(fileInput, { target: { files: [file] } });
    await waitFor(() => {
      expect(convertSpy).toHaveBeenCalledTimes(1);
    });

    unmount();
    await act(async () => {
      rejectConvert(new Error("Player closed"));
    });
    expect(convertSpy).toHaveBeenCalledTimes(1);
  });

  it("keeps a streaming embedded subtitle alive when switching to an online subtitle whose fetch fails", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    vi.spyOn(api, "fetchSubtitleVtt").mockRejectedValue(new Error("Online fetch failed"));

    let embeddedSignal: AbortSignal | undefined;
    let resolvePendingRead: ((chunk: { done: boolean; value?: Uint8Array }) => void) | null = null;
    const encoder = new TextEncoder();
    const readMock = vi
      .fn()
      .mockResolvedValueOnce({
        done: false,
        value: encoder.encode("WEBVTT\n\n00:00:01.000 --> 00:00:05.000\nEmbedded live line\n"),
      })
      .mockImplementation(
        () =>
          new Promise<{ done: boolean; value?: Uint8Array }>((resolve) => {
            resolvePendingRead = resolve;
          }),
      );
    const fetchMock = vi.fn().mockImplementation(async (_input: RequestInfo | URL, init?: RequestInit) => {
      embeddedSignal = init?.signal ?? undefined;
      return {
        ok: true,
        status: 200,
        body: { getReader: () => ({ read: readMock }) },
        text: async () => "",
      };
    });
    vi.stubGlobal("fetch", fetchMock);

    render(
      <VideoPlayerModal
        session={makeSession({
          remuxUrl: "http://127.0.0.1:4444/remux/ep1",
          remuxToken: "ep1",
          embeddedSubs: [{ sub_idx: 2, lang: "eng", codec: "ass", label: "Embedded • ENG" }],
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(dialog).findByRole("button", { name: /Embedded • ENG/i }));
    const streamingBtn = await within(dialog).findByRole("button", {
      name: /Embedded • ENG • Streaming/i,
    });
    expect(streamingBtn).toHaveClass("bg-brass");

    fireEvent.click(await within(dialog).findByRole("button", { name: /English Online/i }));
    expect(await within(dialog).findByText("Online fetch failed")).toBeInTheDocument();

    expect(embeddedSignal?.aborted).toBe(false);
    expect(
      within(dialog).getByRole("button", { name: /Embedded • ENG • Streaming/i }),
    ).toHaveClass("bg-brass");
    expect(readMock.mock.calls.length).toBeGreaterThanOrEqual(2);

    await act(async () => {
      resolvePendingRead?.({ done: true });
      await Promise.resolve();
    });
  });

  it("keeps a streaming embedded subtitle alive when a local subtitle import fails to convert", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([]);
    vi.spyOn(api, "convertSubtitleText").mockRejectedValue(new Error("Corrupt subtitle"));

    let embeddedSignal: AbortSignal | undefined;
    let resolvePendingRead: ((chunk: { done: boolean; value?: Uint8Array }) => void) | null = null;
    const encoder = new TextEncoder();
    const readMock = vi
      .fn()
      .mockResolvedValueOnce({
        done: false,
        value: encoder.encode("WEBVTT\n\n00:00:01.000 --> 00:00:05.000\nEmbedded live line\n"),
      })
      .mockImplementation(
        () =>
          new Promise<{ done: boolean; value?: Uint8Array }>((resolve) => {
            resolvePendingRead = resolve;
          }),
      );
    const fetchMock = vi.fn().mockImplementation(async (_input: RequestInfo | URL, init?: RequestInit) => {
      embeddedSignal = init?.signal ?? undefined;
      return {
        ok: true,
        status: 200,
        body: { getReader: () => ({ read: readMock }) },
        text: async () => "",
      };
    });
    vi.stubGlobal("fetch", fetchMock);

    render(
      <VideoPlayerModal
        session={makeSession({
          remuxUrl: "http://127.0.0.1:4444/remux/ep1",
          remuxToken: "ep1",
          embeddedSubs: [{ sub_idx: 2, lang: "eng", codec: "ass", label: "Embedded • ENG" }],
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(dialog).findByRole("button", { name: /Embedded • ENG/i }));
    const streamingBtn = await within(dialog).findByRole("button", {
      name: /Embedded • ENG • Streaming/i,
    });
    expect(streamingBtn).toHaveClass("bg-brass");

    const fileInput = dialog.querySelector('input[type="file"]') as HTMLInputElement;
    const file = makeSubtitleFile(
      "broken.srt",
      "1\n00:00:01,000 --> 00:00:02,000\nBroken line\n",
    );
    fireEvent.change(fileInput, { target: { files: [file] } });
    expect(await within(dialog).findByText("Corrupt subtitle")).toBeInTheDocument();

    expect(embeddedSignal?.aborted).toBe(false);
    expect(
      within(dialog).getByRole("button", { name: /Embedded • ENG • Streaming/i }),
    ).toHaveClass("bg-brass");
    expect(readMock.mock.calls.length).toBeGreaterThanOrEqual(2);

    await act(async () => {
      resolvePendingRead?.({ done: true });
      await Promise.resolve();
    });
  });

  it("aborts the embedded subtitle stream and switches selection after a successful online switch", async () => {
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    vi.spyOn(api, "fetchSubtitleVtt").mockResolvedValue(
      "WEBVTT\n\n00:00:01.000 --> 00:00:05.000\nOnline success line\n",
    );

    let embeddedSignal: AbortSignal | undefined;
    let resolvePendingRead: ((chunk: { done: boolean; value?: Uint8Array }) => void) | null = null;
    const encoder = new TextEncoder();
    const readMock = vi
      .fn()
      .mockResolvedValueOnce({
        done: false,
        value: encoder.encode("WEBVTT\n\n00:00:01.000 --> 00:00:05.000\nEmbedded live line\n"),
      })
      .mockImplementation(
        () =>
          new Promise<{ done: boolean; value?: Uint8Array }>((resolve) => {
            resolvePendingRead = resolve;
          }),
      );
    const fetchMock = vi.fn().mockImplementation(async (_input: RequestInfo | URL, init?: RequestInit) => {
      embeddedSignal = init?.signal ?? undefined;
      return {
        ok: true,
        status: 200,
        body: { getReader: () => ({ read: readMock }) },
        text: async () => "",
      };
    });
    vi.stubGlobal("fetch", fetchMock);

    render(
      <VideoPlayerModal
        session={makeSession({
          remuxUrl: "http://127.0.0.1:4444/remux/ep1",
          remuxToken: "ep1",
          embeddedSubs: [{ sub_idx: 2, lang: "eng", codec: "ass", label: "Embedded • ENG" }],
        })}
        externalPlayers={[]}
        onClose={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(await within(dialog).findByRole("button", { name: /Embedded • ENG/i }));
    await within(dialog).findByRole("button", { name: /Embedded • ENG • Streaming/i });

    fireEvent.click(await within(dialog).findByRole("button", { name: /English Online/i }));
    await waitFor(() => {
      expect(
        within(dialog).getByRole("button", { name: /^English Online \(OpenSubtitles\)$/ }),
      ).toHaveClass("bg-brass");
    });

    expect(embeddedSignal?.aborted).toBe(true);

    await act(async () => {
      resolvePendingRead?.({ done: true });
      await Promise.resolve();
    });
  });

  it("retries failed online auto-selection and activates the subtitle once the fetch succeeds", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "en",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    const fetchSubSpy = vi
      .spyOn(api, "fetchSubtitleVtt")
      .mockRejectedValueOnce(new Error("Temporary online outage"))
      .mockResolvedValue("WEBVTT\n\n00:00:05.000 --> 00:00:15.000\nRetry Online Cue\n");

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    expect(await within(dialog).findByText("Retry Online Cue", undefined, { timeout: 3000 })).toBeInTheDocument();
    expect(fetchSubSpy).toHaveBeenCalledTimes(2);
    expect(fetchSubSpy).toHaveBeenCalledWith("https://subs.example.invalid/en.vtt");
  });

  it("bounds failed online auto-selection retries and surfaces the error", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "en",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    const fetchSubSpy = vi
      .spyOn(api, "fetchSubtitleVtt")
      .mockRejectedValue(new Error("Online permanently down"));

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });

    await waitFor(
      () => {
        expect(fetchSubSpy).toHaveBeenCalledTimes(3);
      },
      { timeout: 4000 },
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 900));
    });
    expect(fetchSubSpy).toHaveBeenCalledTimes(3);

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    expect(await within(dialog).findByText("Online permanently down")).toBeInTheDocument();
  });

  it("stops pending online auto-select retries after the user overrides subtitles", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "en",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
    ]);
    const fetchSubSpy = vi
      .spyOn(api, "fetchSubtitleVtt")
      .mockRejectedValue(new Error("Temporary online outage"));

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    await waitFor(() => {
      expect(fetchSubSpy).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /^Off$/i }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 900));
    });
    expect(fetchSubSpy).toHaveBeenCalledTimes(1);
    expect(within(dialog).getByRole("button", { name: /^Off$/i })).toHaveClass("bg-brass");
  });

  it("re-runs subtitle auto-selection when the language filter changes after an auto-selected session", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "en",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
      {
        id: "online-id",
        lang: "id",
        lang_label: "Indonesian Online",
        url: "https://subs.example.invalid/id.vtt",
        source: "SubDL",
      },
    ]);
    const fetchSubSpy = vi
      .spyOn(api, "fetchSubtitleVtt")
      .mockImplementation(async (url) =>
        url.endsWith("/en.vtt")
          ? "WEBVTT\n\n00:00:05.000 --> 00:00:15.000\nEnglish Auto Cue\n"
          : "WEBVTT\n\n00:00:05.000 --> 00:00:15.000\nIndonesian Auto Cue\n",
      );

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);

    expect(await within(dialog).findByText("English Auto Cue")).toBeInTheDocument();

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /^ID$/ }));
    expect(await within(dialog).findByText("Indonesian Auto Cue")).toBeInTheDocument();
    expect(within(dialog).queryByText("English Auto Cue")).not.toBeInTheDocument();
    expect(fetchSubSpy).toHaveBeenCalledWith("https://subs.example.invalid/id.vtt");
    expect(within(dialog).getByRole("button", { name: /^ID$/ })).toHaveClass("bg-brass");
  });

  it("does not stomp a manual subtitle override when the language filter changes", async () => {
    savePlayerPreferences({
      volume: 1,
      muted: false,
      playbackRate: 1,
      subLangFilter: "en",
      subSizePx: 21,
      autoSelectSubtitles: true,
      subColor: "white",
      subBgOpacity: 0.75,
      subBottomOffsetPx: 0,
      autoPlayNext: true,
      autoSkipIntro: false,
    });
    vi.spyOn(api, "searchOnlineSubtitles").mockResolvedValue([
      {
        id: "online-en",
        lang: "en",
        lang_label: "English Online",
        url: "https://subs.example.invalid/en.vtt",
        source: "OpenSubtitles",
      },
      {
        id: "online-id",
        lang: "id",
        lang_label: "Indonesian Online",
        url: "https://subs.example.invalid/id.vtt",
        source: "SubDL",
      },
    ]);
    const fetchSubSpy = vi.spyOn(api, "fetchSubtitleVtt").mockResolvedValue(
      "WEBVTT\n\n00:00:05.000 --> 00:00:15.000\nEnglish Auto Cue\n",
    );

    render(<VideoPlayerModal session={makeSession()} externalPlayers={[]} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog", { name: /Playing Subtitle Ergonomics Test/i });
    const videoEl = dialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { value: 10, writable: true, configurable: true });
    fireEvent.timeUpdate(videoEl);
    expect(await within(dialog).findByText("English Auto Cue")).toBeInTheDocument();

    fireEvent.click(within(dialog).getByRole("button", { name: /Subtitles/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /^Off$/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /^ID$/ }));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 400));
    });

    expect(fetchSubSpy).toHaveBeenCalledTimes(1);
    expect(within(dialog).queryByText("English Auto Cue")).not.toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: /^Off$/i })).toHaveClass("bg-brass");
  });
});
