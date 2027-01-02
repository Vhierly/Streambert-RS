import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { api, resetDemoState } from "../lib/ipc";
import type { ResolvedStream } from "../types/player";
import { StreamSourceModal } from "./StreamSourceModal";

function makeMockStreams(count: number): ResolvedStream[] {
  return Array.from({ length: count }, (_, index) => {
    const label = String(index + 1).padStart(3, "0");
    return {
      id: `org.example.addon:${label}`,
      addon_id: "org.example.addon",
      addon_name: "Example Addon",
      title: `Mock Stream ${label}`,
      description: `1080p stream ${label}`,
      quality: "1080p",
      url: `https://cdn.example.invalid/stream-${label}.m3u8`,
      external_url: null,
      info_hash: null,
      magnet_uri: null,
      file_idx: null,
      headers: {},
      is_hls: true,
      seeds: 25,
      score: 100,
    };
  });
}

describe("StreamSourceModal regression guards (#72)", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("stops magnet stream when launchExternalPlayer fails in handleExternalMagnet", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([
      {
        id: "org.p2p.ext",
        name: "P2P Addon",
        version: "1.0.0",
        description: "Test magnet addon",
        logo: null,
        manifest_url: "https://addon.example.invalid/manifest.json",
        base_url: "https://addon.example.invalid",
        types: ["movie"],
        enabled: true,
      },
    ]);
    vi.spyOn(api, "fetchStremioStreams").mockResolvedValue([
      {
        id: "org.p2p.ext:0",
        addon_id: "org.p2p.ext",
        addon_name: "P2P Addon",
        title: "Test.Magnet.1080p.mkv",
        description: "1080p",
        quality: "1080p",
        url: null,
        external_url: null,
        info_hash: "0123456789abcdef0123456789abcdef01234567",
        magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        file_idx: 0,
        headers: {},
        is_hls: false,
        seeds: 10,
        score: 100,
      },
    ]);
    vi.spyOn(api, "startMagnetStream").mockResolvedValue({
      token: "ext-magnet-token",
      torrent_id: 7,
      stream_url: "http://127.0.0.1:4444/torrent/ext-magnet-token",
      remux_url: null,
      file_name: "Test.Magnet.1080p.mkv",
      mime_type: "video/x-matroska",
      size_bytes: 1_000_000,
      duration_secs: 120,
      needs_audio_remux: false,
      needs_video_transcode: false,
      audio_tracks: [],
      embedded_subs: [],
      peers: 3,
      download_speed_bps: 0,
      downloaded_bytes: 0,
      progress_pct: 0,
    });
    const stopSpy = vi.spyOn(api, "stopMagnetStream").mockResolvedValue(undefined);
    vi.spyOn(api, "launchExternalPlayer").mockRejectedValue(new Error("MPV executable missing"));

    render(
      <StreamSourceModal
        open={true}
        onOpenChange={vi.fn()}
        title="Test Movie"
        mediaKind="Movie"
        tmdbId={123}
        imdbId="tt15239678"
        externalPlayers={[{ kind: "mpv", name: "MPV", executable_path: "mpv" }]}
        onPlayStream={vi.fn()}
      />,
    );

    const mpvBtn = await screen.findByRole("button", { name: /^MPV$/i });
    fireEvent.click(mpvBtn);

    await waitFor(() => {
      expect(stopSpy).toHaveBeenCalledWith("ext-magnet-token");
    });
    expect(await screen.findByRole("alert")).toHaveTextContent("MPV executable missing");
    expect(mpvBtn).not.toBeDisabled();
  });

  it("ignores stale registerLocalMedia resolution when modal closes and resets busyLocal", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([]);
    let resolveLocal!: (value: Awaited<ReturnType<typeof api.registerLocalMedia>>) => void;
    vi.spyOn(api, "registerLocalMedia").mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveLocal = resolve;
        }),
    );
    const onPlayStream = vi.fn();
    const onOpenChange = vi.fn();
    const baseProps = {
      onOpenChange,
      title: "Local Movie",
      mediaKind: "Movie" as const,
      tmdbId: 456,
      externalPlayers: [],
      onPlayStream,
    };

    const { rerender } = render(<StreamSourceModal open={true} {...baseProps} />);
    const dialog = await screen.findByRole("dialog");
    const localTab = within(dialog).getByRole("tab", { name: /Local File/i });
    fireEvent.mouseDown(localTab);
    fireEvent.click(localTab);

    const pathInput = await within(dialog).findByLabelText(/Local file path/i);
    fireEvent.change(pathInput, { target: { value: "D:\\Videos\\movie.mkv" } });
    fireEvent.submit(pathInput.closest("form")!);

    expect(within(dialog).getByRole("button", { name: /Starting server\.\.\./i })).toBeDisabled();

    rerender(<StreamSourceModal open={false} {...baseProps} />);

    resolveLocal({
      token: "stale-local-token",
      url: "http://127.0.0.1:4444/local/stale-local-token",
      remux_url: null,
      file_name: "movie.mkv",
      mime_type: "video/x-matroska",
      size_bytes: 500_000,
      duration_secs: 90,
      needs_audio_remux: false,
      needs_video_transcode: false,
      audio_tracks: [],
      embedded_subs: [],
    });

    await waitFor(() => {
      expect(onPlayStream).not.toHaveBeenCalled();
    });
    expect(onOpenChange).not.toHaveBeenCalledWith(false);

    rerender(<StreamSourceModal open={true} {...baseProps} />);
    const reopenedDialog = await screen.findByRole("dialog");
    const reopenedLocalTab = within(reopenedDialog).getByRole("tab", { name: /Local File/i });
    fireEvent.mouseDown(reopenedLocalTab);
    fireEvent.click(reopenedLocalTab);

    const streamBtn = await within(reopenedDialog).findByRole("button", {
      name: /Stream Local Path/i,
    });
    expect(streamBtn).not.toBeDisabled();
  });

  it("resets addingAddon when modal closes while addStremioAddon is in flight", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([]);
    let resolveAddon!: (value: Awaited<ReturnType<typeof api.addStremioAddon>>) => void;
    vi.spyOn(api, "addStremioAddon").mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveAddon = resolve;
        }),
    );
    const baseProps = {
      onOpenChange: vi.fn(),
      title: "Addon Movie",
      mediaKind: "Movie" as const,
      tmdbId: 789,
      externalPlayers: [],
      onPlayStream: vi.fn(),
    };

    const { rerender } = render(<StreamSourceModal open={true} {...baseProps} />);
    const dialog = await screen.findByRole("dialog");
    const manifestInput = within(dialog).getByLabelText(/Stremio addon manifest URL/i);
    fireEvent.change(manifestInput, {
      target: { value: "https://addon.example.invalid/manifest.json" },
    });
    fireEvent.submit(manifestInput.closest("form")!);

    expect(within(dialog).getByRole("button", { name: /Adding\.\.\./i })).toBeDisabled();

    rerender(<StreamSourceModal open={false} {...baseProps} />);
    resolveAddon([
      {
        id: "org.example.pending",
        name: "Pending Addon",
        version: "1.0.0",
        description: "Resolved after close",
        logo: null,
        manifest_url: "https://addon.example.invalid/manifest.json",
        base_url: "https://addon.example.invalid",
        types: ["movie"],
        enabled: true,
      },
    ]);
    rerender(<StreamSourceModal open={true} {...baseProps} />);

    const reopenedDialog = await screen.findByRole("dialog");
    await waitFor(() => {
      expect(within(reopenedDialog).getByRole("button", { name: /^Add$/i })).not.toBeDisabled();
    });
  });

  it("guards the Direct URL Download button against duplicate enqueue clicks", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([]);
    const enqueueSpy = vi
      .spyOn(api, "enqueueDownload")
      .mockImplementation(
        () => new Promise<Awaited<ReturnType<typeof api.enqueueDownload>>>(() => {}),
      );

    render(
      <StreamSourceModal
        open={true}
        onOpenChange={vi.fn()}
        title="Direct Movie"
        mediaKind="Movie"
        tmdbId={789}
        externalPlayers={[]}
        onPlayStream={vi.fn()}
      />,
    );

    const dialog = await screen.findByRole("dialog");
    const directTab = within(dialog).getByRole("tab", { name: /Direct URL/i });
    fireEvent.mouseDown(directTab);
    fireEvent.click(directTab);

    const urlInput = await within(dialog).findByLabelText(/Direct stream URL/i);
    fireEvent.change(urlInput, { target: { value: "https://cdn.example.invalid/movie.mp4" } });

    const downloadBtn = within(dialog).getByRole("button", { name: /^Download$/i });
    fireEvent.click(downloadBtn);
    fireEvent.click(downloadBtn);

    expect(enqueueSpy).toHaveBeenCalledTimes(1);
    expect(downloadBtn).toBeDisabled();
  });

  it("ignores superseded registerLocalMedia rejection without clobbering newer request", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([]);
    let rejectFirst!: (reason?: unknown) => void;
    let resolveSecond!: (value: Awaited<ReturnType<typeof api.registerLocalMedia>>) => void;
    const registerSpy = vi
      .spyOn(api, "registerLocalMedia")
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            rejectFirst = reject;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSecond = resolve;
          }),
      );
    const onPlayStream = vi.fn();
    const onOpenChange = vi.fn();
    const baseProps = {
      onOpenChange,
      title: "Local Movie",
      mediaKind: "Movie" as const,
      tmdbId: 456,
      externalPlayers: [],
      onPlayStream,
    };

    const { rerender } = render(<StreamSourceModal open={true} {...baseProps} />);
    const dialog = await screen.findByRole("dialog");
    const localTab = within(dialog).getByRole("tab", { name: /Local File/i });
    fireEvent.mouseDown(localTab);
    fireEvent.click(localTab);

    const pathInput = await within(dialog).findByLabelText(/Local file path/i);
    fireEvent.change(pathInput, { target: { value: "D:\\Videos\\first.mkv" } });
    fireEvent.submit(pathInput.closest("form")!);

    rerender(<StreamSourceModal open={false} {...baseProps} />);
    rerender(<StreamSourceModal open={true} {...baseProps} />);

    const reopenedDialog = await screen.findByRole("dialog");
    const pathInput2 = await within(reopenedDialog).findByLabelText(/Local file path/i);
    fireEvent.change(pathInput2, { target: { value: "D:\\Videos\\second.mkv" } });
    fireEvent.submit(pathInput2.closest("form")!);

    expect(registerSpy).toHaveBeenCalledTimes(2);
    expect(
      within(reopenedDialog).getByRole("button", { name: /Starting server\.\.\./i }),
    ).toBeDisabled();

    rejectFirst(new Error("First request failed"));

    await waitFor(() => {
      expect(within(reopenedDialog).queryByRole("alert")).not.toBeInTheDocument();
    });
    expect(
      within(reopenedDialog).getByRole("button", { name: /Starting server\.\.\./i }),
    ).toBeDisabled();

    resolveSecond({
      token: "second-local-token",
      url: "http://127.0.0.1:4444/local/second-local-token",
      remux_url: null,
      file_name: "second.mkv",
      mime_type: "video/x-matroska",
      size_bytes: 500_000,
      duration_secs: 90,
      needs_audio_remux: false,
      needs_video_transcode: false,
      audio_tracks: [],
      embedded_subs: [],
    });

    await waitFor(() => {
      expect(onPlayStream).toHaveBeenCalledWith(
        expect.objectContaining({
          streamUrl: "http://127.0.0.1:4444/local/second-local-token",
          remuxToken: "second-local-token",
        }),
      );
    });
  });

  it("pages large stream lists in batches of 25 with a Show more control", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([
      {
        id: "org.example.addon",
        name: "Example Addon",
        version: "1.0.0",
        description: "Large catalog",
        logo: null,
        manifest_url: "https://addon.example.invalid/manifest.json",
        base_url: "https://addon.example.invalid",
        types: ["series"],
        enabled: true,
      },
    ]);
    vi.spyOn(api, "fetchStremioStreams").mockResolvedValue(makeMockStreams(120));

    render(
      <StreamSourceModal
        open={true}
        onOpenChange={vi.fn()}
        title="Frieren"
        subtitleLabel="S1 E1"
        mediaKind="Tv"
        tmdbId={209867}
        season={1}
        episode={1}
        imdbId="tt22248376"
        externalPlayers={[]}
        onPlayStream={vi.fn()}
      />,
    );

    const dialog = await screen.findByRole("dialog");
    const downloadButtons = await within(dialog).findAllByRole("button", {
      name: /^Download Mock Stream /,
    });
    expect(downloadButtons).toHaveLength(25);
    expect(within(dialog).queryByText("Mock Stream 026")).not.toBeInTheDocument();
    expect(within(dialog).getByText("Mock Stream 025")).toBeInTheDocument();

    const showMore = within(dialog).getByRole("button", { name: /Show more streams/i });
    fireEvent.click(showMore);
    expect(
      within(dialog).getAllByRole("button", { name: /^Download Mock Stream / }),
    ).toHaveLength(50);
    expect(within(dialog).queryByText("Mock Stream 051")).not.toBeInTheDocument();

    fireEvent.click(within(dialog).getByRole("button", { name: /Show more streams/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /Show more streams/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /Show more streams/i }));

    expect(
      within(dialog).getAllByRole("button", { name: /^Download Mock Stream / }),
    ).toHaveLength(120);
    expect(within(dialog).getByText("Mock Stream 120")).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("button", { name: /Show more streams/i }),
    ).not.toBeInTheDocument();
  });

  it("resets stream pagination when the stream picker closes and reopens", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([
      {
        id: "org.example.addon",
        name: "Example Addon",
        version: "1.0.0",
        description: "Large catalog",
        logo: null,
        manifest_url: "https://addon.example.invalid/manifest.json",
        base_url: "https://addon.example.invalid",
        types: ["series"],
        enabled: true,
      },
    ]);
    vi.spyOn(api, "fetchStremioStreams").mockResolvedValue(makeMockStreams(120));
    const baseProps = {
      onOpenChange: vi.fn(),
      title: "Frieren",
      subtitleLabel: "S1 E1",
      mediaKind: "Tv" as const,
      tmdbId: 209867,
      season: 1,
      episode: 1,
      imdbId: "tt22248376",
      externalPlayers: [],
      onPlayStream: vi.fn(),
    };

    const { rerender } = render(<StreamSourceModal open={true} {...baseProps} />);
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findAllByRole("button", { name: /^Download Mock Stream / });
    fireEvent.click(within(dialog).getByRole("button", { name: /Show more streams/i }));
    fireEvent.click(within(dialog).getByRole("button", { name: /Show more streams/i }));
    expect(
      within(dialog).getAllByRole("button", { name: /^Download Mock Stream / }),
    ).toHaveLength(75);

    rerender(<StreamSourceModal open={false} {...baseProps} />);
    rerender(<StreamSourceModal open={true} {...baseProps} />);
    const reopenedDialog = await screen.findByRole("dialog");
    await waitFor(() => {
      expect(
        within(reopenedDialog).getAllByRole("button", { name: /^Download Mock Stream / }),
      ).toHaveLength(25);
    });
    expect(within(reopenedDialog).queryByText("Mock Stream 026")).not.toBeInTheDocument();
    expect(
      within(reopenedDialog).getByRole("button", { name: /Show more streams/i }),
    ).toBeInTheDocument();
  });
});
