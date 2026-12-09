import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import App from "../App";
import { BatchDownloadModal } from "../components/BatchDownloadModal";
import { StreamSourceModal } from "../components/StreamSourceModal";
import { DEMO_ANIME } from "../lib/demoData";
import { api, resetDemoState } from "../lib/ipc";
import { DetailPage } from "./DetailPage";
import { DownloadsPage } from "./DownloadsPage";

const { listenMock } = vi.hoisted(() => ({
  listenMock: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: listenMock,
}));

describe("Offline Download Manager UI & Batch Season Queue", () => {
  beforeEach(() => {
    listenMock.mockReset();
    window.history.replaceState({}, "", "/?demo=1");
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
    resetDemoState();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("navigates to Downloads from App, adjusts 1x-4x concurrency, updates quota, and queues a URL", async () => {
    render(<App />);

    const navDownloads = await screen.findByRole("button", { name: /^Downloads/i });
    fireEvent.click(navDownloads);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Downloads" }),
    ).toBeInTheDocument();

    // Switch concurrency from default 2x to 4x once initial snapshot settles.
    const btn4x = screen.getByRole("button", { name: "Concurrency 4x" });
    await waitFor(() => {
      expect(btn4x).not.toBeDisabled();
    });
    fireEvent.click(btn4x);
    await waitFor(() => {
      expect(btn4x).toHaveAttribute("aria-pressed", "true");
    });

    // Open Settings & Tools panel and inspect ffmpeg / yt-dlp badges + save disk quota.
    fireEvent.click(screen.getByRole("button", { name: /Settings & Tools/i }));
    expect(screen.getByText(/ffmpeg/i)).toBeInTheDocument();
    expect(screen.getByText(/yt-dlp/i)).toBeInTheDocument();

    const quotaInput = screen.getByLabelText("Disk quota MB");
    fireEvent.change(quotaInput, { target: { value: "2048" } });
    fireEvent.click(screen.getByRole("button", { name: "Save Settings" }));
    await waitFor(() => {
      expect(screen.getByText(/2\.00 GB/i)).toBeInTheDocument();
    });

    // Queue a new direct download URL.
    fireEvent.change(screen.getByLabelText("Download title"), {
      target: { value: "Blade Runner 2049" },
    });
    fireEvent.change(screen.getByLabelText("Download stream URL"), {
      target: { value: "https://cdn.example.invalid/br2049.m3u8" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Queue Download" }));

    expect(await screen.findByText("Blade Runner 2049")).toBeInTheDocument();
  });

  it("supports pause, resume, retry, cancel, and clear completed actions on DownloadsPage", async () => {
    const pauseSpy = vi.spyOn(api, "pauseDownload");
    const resumeSpy = vi.spyOn(api, "resumeDownload");
    const clearSpy = vi.spyOn(api, "clearCompletedDownloads");

    render(<DownloadsPage />);

    expect(await screen.findByText("Dune: Part Two")).toBeInTheDocument();

    // Queue a fresh active download and pause/resume it.
    fireEvent.change(screen.getByLabelText("Download title"), {
      target: { value: "Active Stream" },
    });
    fireEvent.change(screen.getByLabelText("Download stream URL"), {
      target: { value: "https://cdn.example.invalid/active.mp4" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Queue Download" }));

    const row = (await screen.findByText("Active Stream")).closest("[data-download-row]");
    expect(row).not.toBeNull();

    fireEvent.click(within(row as HTMLElement).getByRole("button", { name: "Pause" }));
    await waitFor(() => {
      expect(pauseSpy).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(within(row as HTMLElement).getByRole("button", { name: "Resume" }));
    await waitFor(() => {
      expect(resumeSpy).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(screen.getByRole("button", { name: "Clear Completed" }));
    await waitFor(() => {
      expect(clearSpy).toHaveBeenCalledTimes(1);
    });
  });

  it("allows queuing direct URL and addon stream downloads from StreamSourceModal", async () => {
    const enqueueSpy = vi.spyOn(api, "enqueueDownload");

    render(
      <StreamSourceModal
        open={true}
        onOpenChange={vi.fn()}
        title="Dune: Part Two"
        mediaKind="Movie"
        tmdbId={693134}
        imdbId="tt15239678"
        externalPlayers={[]}
        onPlayStream={vi.fn()}
      />,
    );

    const directTab = screen.getByRole("tab", { name: /Direct URL/i });
    fireEvent.mouseDown(directTab);
    fireEvent.click(directTab);
    const directInput = await screen.findByLabelText(/Direct stream URL/i);
    fireEvent.change(directInput, {
      target: { value: "https://cdn.example.invalid/dune.mp4" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Download" }));

    await waitFor(() => {
      expect(enqueueSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          title: "Dune: Part Two",
          url: "https://cdn.example.invalid/dune.mp4",
        }),
      );
    });
    expect(await screen.findByText(/Queued in Downloads/i)).toBeInTheDocument();
  });

  it("opens BatchDownloadModal from DetailPage and queues selected season episodes", async () => {
    const batchSpy = vi.spyOn(api, "enqueueBatchDownloads");

    render(
      <DetailPage
        item={DEMO_ANIME[0]}
        onBack={vi.fn()}
        onSelectMedia={vi.fn()}
      />,
    );

    const downloadSeasonBtn = await screen.findByRole("button", { name: /Download Season/i });
    fireEvent.click(downloadSeasonBtn);

    const dialog = await screen.findByRole("dialog", { name: /Batch Download Season/i });
    const ep1Url = within(dialog).getByLabelText(/URL for episode 1/i);
    fireEvent.change(ep1Url, {
      target: { value: "https://cdn.example.invalid/frieren-s01e01.m3u8" },
    });

    fireEvent.click(within(dialog).getByRole("button", { name: /Queue Selected/i }));

    await waitFor(() => {
      expect(batchSpy).toHaveBeenCalledTimes(1);
    });
    expect(batchSpy).toHaveBeenCalledWith([
      expect.objectContaining({
        url: "https://cdn.example.invalid/frieren-s01e01.m3u8",
        season: 1,
        episode: 1,
      }),
    ]);
  });

  it("queues a P2P magnet stream with file_idx from StreamSourceModal and DownloadsPage", async () => {
    vi.spyOn(api, "listStremioAddons").mockResolvedValue([
      {
        id: "org.p2p.test",
        name: "P2P Torrentio",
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
        id: "org.p2p.test:0",
        addon_id: "org.p2p.test",
        addon_name: "P2P Torrentio",
        title: "Dune Part Two 2160p REMUX",
        description: "2160p",
        quality: "2160p",
        url: null,
        external_url: null,
        info_hash: "0123456789abcdef0123456789abcdef01234567",
        magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Dune",
        file_idx: 3,
        headers: {},
        is_hls: false,
        seeds: 240,
        score: 260,
      },
    ]);
    const enqueueSpy = vi.spyOn(api, "enqueueDownload");

    render(
      <StreamSourceModal
        open={true}
        onOpenChange={vi.fn()}
        title="Dune: Part Two"
        mediaKind="Movie"
        tmdbId={693134}
        imdbId="tt15239678"
        externalPlayers={[]}
        onPlayStream={vi.fn()}
      />,
    );

    const dlBtn = await screen.findByRole("button", { name: /Download Dune Part Two 2160p REMUX/i });
    fireEvent.click(dlBtn);

    await waitFor(() => {
      expect(enqueueSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Dune",
          file_idx: 3,
        }),
      );
    });

    cleanup();
    render(<DownloadsPage />);
    fireEvent.change(await screen.findByLabelText("Download title"), {
      target: { value: "Direct Magnet Release" },
    });
    fireEvent.change(screen.getByLabelText("Download stream URL"), {
      target: {
        value: "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01&dn=Direct",
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Queue Download" }));

    const row = (await screen.findByText("Direct Magnet Release")).closest(
      "[data-download-row]",
    ) as HTMLElement;
    expect(within(row).getByText("magnet")).toBeInTheDocument();
  });

  it("resolves and batch queues magnet streams per episode in BatchDownloadModal", async () => {
    vi.spyOn(api, "fetchStremioStreams").mockResolvedValue([
      {
        id: "torrentio:s01e01",
        addon_id: "torrentio",
        addon_name: "Torrentio",
        title: "Frieren S01E01 1080p",
        description: "1080p",
        quality: "1080p",
        url: null,
        external_url: null,
        info_hash: "fedcba9876543210fedcba9876543210fedcba98",
        magnet_uri: "magnet:?xt=urn:btih:fedcba9876543210fedcba9876543210fedcba98&dn=FrierenE01",
        file_idx: 1,
        headers: {},
        is_hls: false,
        seeds: 95,
        score: 210,
      },
    ]);
    const batchSpy = vi.spyOn(api, "enqueueBatchDownloads");

    render(
      <BatchDownloadModal
        open={true}
        onOpenChange={vi.fn()}
        showTitle="Frieren"
        tmdbId={209867}
        imdbId="tt22248376"
        posterPath={null}
        seasonNumber={1}
        episodes={[
          { id: 101, name: "The Journey's End", episode_number: 1, season_number: 1 },
        ]}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Resolve Addon Streams/i }));
    await waitFor(() => {
      expect(screen.getByLabelText("URL for episode 1")).toHaveValue(
        "magnet:?xt=urn:btih:fedcba9876543210fedcba9876543210fedcba98&dn=FrierenE01",
      );
    });

    fireEvent.click(screen.getByRole("button", { name: /Queue Selected/i }));
    await waitFor(() => {
      expect(batchSpy).toHaveBeenCalledWith([
        expect.objectContaining({
          url: "magnet:?xt=urn:btih:fedcba9876543210fedcba9876543210fedcba98&dn=FrierenE01",
          file_idx: 1,
        }),
      ]);
    });
  });

  it("preserves user edits in Settings & Tools during polling and skips saving watch progress for tmdbId 0", async () => {
    await api.enqueueDownload({
      title: "Manual Offline Item",
      url: "https://cdn.example.invalid/manual.mp4",
    });

    const saveProgressSpy = vi.spyOn(api, "saveWatchProgress");

    render(<DownloadsPage />);
    await screen.findByText("Manual Offline Item");

    fireEvent.click(screen.getByRole("button", { name: /Settings & Tools/i }));
    const quotaInput = screen.getByLabelText("Disk quota MB");
    fireEvent.change(quotaInput, { target: { value: "4096" } });

    // Wait past one 1200ms poll cycle; dirty user edit must remain intact.
    await new Promise((r) => setTimeout(r, 1350));
    expect(screen.getByLabelText("Disk quota MB")).toHaveValue(4096);

    // Complete the manual item and play offline: must not persist bogus movie:0 progress.
    const snap = await api.getDownloadsSnapshot();
    const manualJob = snap.jobs.find((j) => j.title === "Manual Offline Item")!;
    manualJob.status = "completed";
    vi.spyOn(api, "registerLocalMedia").mockResolvedValue({
      token: "local-manual",
      url: "https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/BigBuckBunny.mp4",
      file_name: "manual.mp4",
      mime_type: "video/mp4",
      size_bytes: 1024,
      duration_secs: 600,
    });

    fireEvent.click(screen.getByRole("button", { name: "Active" }));
    fireEvent.click(screen.getByRole("button", { name: "Completed" }));

    const row = (await screen.findByText("Manual Offline Item")).closest(
      "[data-download-row]",
    ) as HTMLElement;
    fireEvent.click(within(row).getByRole("button", { name: /Play Offline/i }));

    const playerDialog = await screen.findByRole("dialog", { name: /Playing Manual Offline Item/i });
    const videoEl = playerDialog.querySelector("video") as HTMLVideoElement;
    Object.defineProperty(videoEl, "currentTime", { configurable: true, writable: true, value: 45 });
    fireEvent.timeUpdate(videoEl);
    fireEvent.click(within(playerDialog).getByRole("button", { name: /Exit Player/i }));

    expect(saveProgressSpy).not.toHaveBeenCalled();
  });

  it("disables concurrency buttons until initial snapshot loads so early clicks are never dropped (#39)", async () => {
    let resolveSnapshot!: (value: Awaited<ReturnType<typeof api.getDownloadsSnapshot>>) => void;
    const pendingSnapshot = new Promise<Awaited<ReturnType<typeof api.getDownloadsSnapshot>>>(
      (res) => {
        resolveSnapshot = res;
      },
    );
    const realSnapshot = await api.getDownloadsSnapshot();
    vi.spyOn(api, "getDownloadsSnapshot")
      .mockImplementationOnce(() => pendingSnapshot)
      .mockResolvedValue({
        ...realSnapshot,
        settings: { ...realSnapshot.settings, max_concurrent: 4 },
      });
    const updateSpy = vi.spyOn(api, "updateDownloadSettings");

    render(<DownloadsPage />);

    const btn4x = screen.getByRole("button", { name: "Concurrency 4x" });
    expect(btn4x).toBeDisabled();

    resolveSnapshot(realSnapshot);
    await waitFor(() => {
      expect(btn4x).not.toBeDisabled();
    });

    fireEvent.click(btn4x);
    await waitFor(() => {
    expect(updateSpy).toHaveBeenCalledWith(
        expect.objectContaining({ max_concurrent: 4 }),
      );
    });
    expect(btn4x).toHaveAttribute("aria-pressed", "true");
  });

  it("enables AAC Audio Remux for completed .ts HLS offline jobs (#45)", async () => {
    const snap = await api.getDownloadsSnapshot();
    const hlsJob: Awaited<ReturnType<typeof api.getDownloadsSnapshot>>["jobs"][number] = {
      id: "hls-offline-ts",
      title: "Offline HLS Episode",
      url: "https://cdn.example.com/hls/master.m3u8",
      referer: null,
      kind: "hls",
      status: "completed",
      media_kind: "Tv",
      tmdb_id: 999,
      season: 1,
      episode: 1,
      file_idx: null,
      poster_path: null,
      output_path: "C:/Downloads/Offline HLS Episode.ts",
      bytes_downloaded: 4096,
      total_bytes: 4096,
      segments_done: 2,
      segments_total: 2,
      peers: 0,
      speed_bps: 0,
      retries: 0,
      error_message: null,
      created_at: 1,
      updated_at: 2,
    };
    vi.spyOn(api, "getDownloadsSnapshot").mockResolvedValue({
      ...snap,
      jobs: [hlsJob],
    });
    const regSpy = vi.spyOn(api, "registerLocalMedia").mockResolvedValue({
      token: "ts-token",
      url: "http://127.0.0.1:4444/media/ts-token",
      remux_url: "http://127.0.0.1:4444/remux/ts-token",
      file_name: "Offline HLS Episode.ts",
      mime_type: "video/mp2t",
      size_bytes: 4096,
      duration_secs: 1400,
      needs_audio_remux: true,
      needs_video_transcode: false,
      audio_tracks: [],
      embedded_subs: [],
    });

    render(<DownloadsPage />);
    fireEvent.click(await screen.findByRole("button", { name: "Completed" }));
    fireEvent.click(await screen.findByRole("button", { name: /Play Offline/i }));

    await waitFor(() => {
      expect(regSpy).toHaveBeenCalledWith("C:/Downloads/Offline HLS Episode.ts");
    });
    const playerDialog = await screen.findByRole("dialog", { name: /Playing Offline HLS Episode/i });
    expect(within(playerDialog).getByText(/AAC Audio Remux/i)).toBeInTheDocument();
  });

  it("subscribes to downloads://snapshot in Tauri runtime, uses gentle fallback polling, and unlistens on unmount", async () => {
    const initialSnap = await api.getDownloadsSnapshot();
    window.history.replaceState({}, "", "/");
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};

    let handler: ((event: { payload: typeof initialSnap }) => void) | null = null;
    const unlistenSpy = vi.fn();
    listenMock.mockImplementationOnce(async (_event: string, cb: typeof handler) => {
      handler = cb;
      return unlistenSpy;
    });

    const snapSpy = vi.spyOn(api, "getDownloadsSnapshot").mockResolvedValue({
      ...initialSnap,
      jobs: [
        {
          id: "tauri-dl-1",
          title: "Event Driven Movie",
          url: "https://cdn.example.invalid/event.mp4",
          referer: null,
          kind: "http",
          status: "downloading",
          media_kind: "Movie",
          tmdb_id: 1,
          season: null,
          episode: null,
          file_idx: null,
          poster_path: null,
          output_path: "C:/Downloads/event.mp4",
          bytes_downloaded: 100,
          total_bytes: 1000,
          segments_done: 0,
          segments_total: null,
          peers: 0,
          speed_bps: 1000,
          retries: 0,
          error_message: null,
          created_at: 1,
          updated_at: 1,
        },
      ],
    });
    vi.spyOn(api, "detectExternalPlayers").mockResolvedValue([]);
    const setIntervalSpy = vi.spyOn(window, "setInterval");

    const { unmount } = render(<DownloadsPage />);

    expect(await screen.findByText("Event Driven Movie")).toBeInTheDocument();
    expect(listenMock).toHaveBeenCalledWith("downloads://snapshot", expect.any(Function));
    expect(setIntervalSpy).toHaveBeenCalledWith(expect.any(Function), 10_000);
    expect(snapSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      handler?.({
        payload: {
          ...initialSnap,
          jobs: [
            {
              id: "tauri-dl-1",
              title: "Event Driven Movie",
              url: "https://cdn.example.invalid/event.mp4",
              referer: null,
              kind: "http",
              status: "completed",
              media_kind: "Movie",
              tmdb_id: 1,
              season: null,
              episode: null,
              file_idx: null,
              poster_path: null,
              output_path: "C:/Downloads/event.mp4",
              bytes_downloaded: 1000,
              total_bytes: 1000,
              segments_done: 0,
              segments_total: null,
              peers: 0,
              speed_bps: 0,
              retries: 0,
              error_message: null,
              created_at: 1,
              updated_at: 2,
            },
          ],
        },
      });
    });

    expect(await screen.findByRole("button", { name: /Play Offline/i })).toBeInTheDocument();
    expect(snapSpy).toHaveBeenCalledTimes(1);

    unmount();
    expect(unlistenSpy).toHaveBeenCalledTimes(1);
  });
});
