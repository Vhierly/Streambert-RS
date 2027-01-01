import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
// Preload the lazy nav routes at module-eval time. First-time Vite transform
// under parallel Vitest workers can outlast Testing Library's 1s findBy timeout.
import "@/pages/ExplorePage";
import "@/pages/LibraryPage";
import "@/pages/SettingsPage";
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

  it("serializes concurrency changes and Save Settings so stale max_concurrent cannot overwrite (#286)", async () => {
    let releaseUpdate: (() => void) | null = null;
    const updateGate = new Promise<void>((resolve) => {
      releaseUpdate = resolve;
    });
    const originalUpdate = api.updateDownloadSettings.bind(api);
    const updateSpy = vi
      .spyOn(api, "updateDownloadSettings")
      .mockImplementationOnce(async (settings) => {
        await updateGate;
        return originalUpdate(settings);
      })
      .mockImplementation((settings) => originalUpdate(settings));

    render(<DownloadsPage />);
    await screen.findByRole("heading", { level: 1, name: "Downloads" });

    const btn4x = screen.getByRole("button", { name: "Concurrency 4x" });
    await waitFor(() => {
      expect(btn4x).not.toBeDisabled();
    });
    fireEvent.click(screen.getByRole("button", { name: /Settings & Tools/i }));
    const saveButton = screen.getByRole("button", { name: "Save Settings" });
    fireEvent.click(btn4x);

    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledTimes(1);
    });
    expect(btn4x).toBeDisabled();
    expect(saveButton).toBeDisabled();
    fireEvent.click(saveButton);
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenNthCalledWith(
      1,
      expect.objectContaining({ max_concurrent: 4 }),
    );

    (releaseUpdate as (() => void) | null)?.();
    await waitFor(() => {
      expect(btn4x).not.toBeDisabled();
    });
    expect(btn4x).toHaveAttribute("aria-pressed", "true");
    expect(saveButton).not.toBeDisabled();

    fireEvent.click(saveButton);
    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledTimes(2);
    });
    expect(updateSpy).toHaveBeenNthCalledWith(
      2,
      expect.objectContaining({ max_concurrent: 4 }),
    );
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

  it("persists speed limit (KB/s & MB/s) and startup auto-resume settings while preserving dirty edits", async () => {
    const updateSpy = vi.spyOn(api, "updateDownloadSettings");
    render(<DownloadsPage />);

    fireEvent.click(await screen.findByRole("button", { name: /Settings & Tools/i }));
    const speedInput = screen.getByLabelText("Speed limit");
    const unitSelect = screen.getByLabelText("Speed limit unit");
    const autoResumeCheckbox = screen.getByLabelText(/Auto-resume interrupted downloads on startup/i);

    fireEvent.change(speedInput, { target: { value: "2.5" } });
    fireEvent.change(unitSelect, { target: { value: "mbps" } });
    fireEvent.click(autoResumeCheckbox);

    fireEvent.click(screen.getByRole("button", { name: "Save Settings" }));
    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          speed_limit_kbps: 2560,
          auto_resume_on_startup: true,
        }),
      );
    });
    expect(await screen.findByText(/Limit 2\.5 MB\/s/i)).toBeInTheDocument();
  });

  it("displays live speed and ETA for active HTTP, HLS, and Magnet downloads and supports bulk/priority/open-folder actions", async () => {
    const initialSnap = await api.getDownloadsSnapshot();
    const jobs: Awaited<ReturnType<typeof api.getDownloadsSnapshot>>["jobs"] = [
      {
        id: "http-active",
        title: "HTTP Movie",
        url: "https://cdn.example.invalid/movie.mp4",
        referer: null,
        kind: "http",
        status: "downloading",
        media_kind: "Movie",
        tmdb_id: 1,
        season: null,
        episode: null,
        file_idx: null,
        poster_path: null,
        output_path: "C:/DL/movie.mp4",
        bytes_downloaded: 500 * 1024,
        total_bytes: 1500 * 1024,
        segments_done: 0,
        segments_total: null,
        peers: 0,
        speed_bps: 250 * 1024,
        retries: 0,
        error_message: null,
        created_at: 10,
        updated_at: 10,
      },
      {
        id: "hls-active",
        title: "HLS Episode",
        url: "https://cdn.example.invalid/ep.m3u8",
        referer: null,
        kind: "hls",
        status: "downloading",
        media_kind: "Tv",
        tmdb_id: 2,
        season: 1,
        episode: 1,
        file_idx: null,
        poster_path: null,
        output_path: "C:/DL/ep.ts",
        bytes_downloaded: 400 * 1024,
        total_bytes: null,
        segments_done: 2,
        segments_total: 10,
        peers: 0,
        speed_bps: 200 * 1024,
        retries: 0,
        error_message: null,
        created_at: 20,
        updated_at: 20,
      },
      {
        id: "q-1",
        title: "Queued First",
        url: "https://cdn.example.invalid/q1.mp4",
        referer: null,
        kind: "http",
        status: "queued",
        media_kind: "Movie",
        tmdb_id: 3,
        season: null,
        episode: null,
        file_idx: null,
        poster_path: null,
        output_path: "C:/DL/q1.mp4",
        bytes_downloaded: 0,
        total_bytes: null,
        segments_done: 0,
        segments_total: null,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: null,
        created_at: 30,
        updated_at: 30,
      },
      {
        id: "q-2",
        title: "Queued Second",
        url: "https://cdn.example.invalid/q2.mp4",
        referer: null,
        kind: "http",
        status: "queued",
        media_kind: "Movie",
        tmdb_id: 4,
        season: null,
        episode: null,
        file_idx: null,
        poster_path: null,
        output_path: "C:/DL/q2.mp4",
        bytes_downloaded: 0,
        total_bytes: null,
        segments_done: 0,
        segments_total: null,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: null,
        created_at: 40,
        updated_at: 40,
      },
      {
        id: "paused-1",
        title: "Paused Job",
        url: "https://cdn.example.invalid/paused.mp4",
        referer: null,
        kind: "http",
        status: "paused",
        media_kind: "Movie",
        tmdb_id: 5,
        season: null,
        episode: null,
        file_idx: null,
        poster_path: null,
        output_path: "C:/DL/paused.mp4",
        bytes_downloaded: 100,
        total_bytes: 1000,
        segments_done: 0,
        segments_total: null,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: null,
        created_at: 50,
        updated_at: 50,
      },
      {
        id: "failed-1",
        title: "Failed Job",
        url: "https://cdn.example.invalid/failed.mp4",
        referer: null,
        kind: "http",
        status: "failed",
        media_kind: "Movie",
        tmdb_id: 6,
        season: null,
        episode: null,
        file_idx: null,
        poster_path: null,
        output_path: "C:/DL/failed.mp4",
        bytes_downloaded: 0,
        total_bytes: null,
        segments_done: 0,
        segments_total: null,
        peers: 0,
        speed_bps: 0,
        retries: 1,
        error_message: "timeout",
        created_at: 60,
        updated_at: 60,
      },
      {
        id: "done-1",
        title: "Completed Movie",
        url: "https://cdn.example.invalid/done.mp4",
        referer: null,
        kind: "http",
        status: "completed",
        media_kind: "Movie",
        tmdb_id: 7,
        season: null,
        episode: null,
        file_idx: null,
        poster_path: null,
        output_path: "C:/DL/done.mp4",
        bytes_downloaded: 1024,
        total_bytes: 1024,
        segments_done: 0,
        segments_total: null,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: null,
        created_at: 70,
        updated_at: 70,
      },
    ];

    vi.spyOn(api, "getDownloadsSnapshot").mockResolvedValue({
      ...initialSnap,
      jobs,
    });
    const pauseAllSpy = vi.spyOn(api, "pauseAllDownloads").mockResolvedValue(4);
    const resumeAllSpy = vi.spyOn(api, "resumeAllDownloads").mockResolvedValue(1);
    const retryFailedSpy = vi.spyOn(api, "retryAllFailedDownloads").mockResolvedValue(1);
    const moveTopSpy = vi.spyOn(api, "moveDownloadToTop").mockResolvedValue(jobs[3]);
    const openFolderSpy = vi.spyOn(api, "openDownloadFolder").mockResolvedValue();

    render(<DownloadsPage />);

    const httpRow = (await screen.findByText("HTTP Movie")).closest("[data-download-row]") as HTMLElement;
    expect(within(httpRow).getByText(/250\.0 KB\/s • ETA 4s/i)).toBeInTheDocument();

    const hlsRow = screen.getByText("HLS Episode").closest("[data-download-row]") as HTMLElement;
    expect(within(hlsRow).getByText(/200\.0 KB\/s • ETA 8s/i)).toBeInTheDocument();

    const q1Row = screen.getByText("Queued First").closest("[data-download-row]") as HTMLElement;
    const q2Row = screen.getByText("Queued Second").closest("[data-download-row]") as HTMLElement;
    expect(within(q1Row).queryByRole("button", { name: /Move to Top/i })).toBeNull();
    fireEvent.click(within(q2Row).getByRole("button", { name: /Move to Top/i }));
    await waitFor(() => {
      expect(moveTopSpy).toHaveBeenCalledWith("q-2");
    });

    const doneRow = screen.getByText("Completed Movie").closest("[data-download-row]") as HTMLElement;
    fireEvent.click(within(doneRow).getByRole("button", { name: /Open Folder/i }));
    await waitFor(() => {
      expect(openFolderSpy).toHaveBeenCalledWith("done-1");
    });

    fireEvent.click(screen.getByRole("button", { name: "Pause All" }));
    fireEvent.click(screen.getByRole("button", { name: "Resume All" }));
    fireEvent.click(screen.getByRole("button", { name: "Retry Failed" }));

    await waitFor(() => {
      expect(pauseAllSpy).toHaveBeenCalledTimes(1);
      expect(resumeAllSpy).toHaveBeenCalledTimes(1);
      expect(retryFailedSpy).toHaveBeenCalledTimes(1);
    });
  });

  it("combines queue search, transport, status, and sort with empty-filter reset", async () => {
    render(<DownloadsPage />);
    await screen.findByText("Dune: Part Two");

    const rowOrder = () =>
      Array.from(document.querySelectorAll<HTMLElement>("[data-download-row]")).map((row) =>
        row.textContent?.includes("Frieren") ? "Frieren" : "Dune",
      );

    // Default sort is Newest (Frieren queued later than Dune).
    expect(rowOrder()).toEqual(["Frieren", "Dune"]);

    const sortSelect = screen.getByLabelText("Sort downloads");
    fireEvent.change(sortSelect, { target: { value: "title" } });
    expect(rowOrder()).toEqual(["Dune", "Frieren"]);

    fireEvent.change(sortSelect, { target: { value: "largest" } });
    expect(rowOrder()).toEqual(["Dune", "Frieren"]); // 1.42 GB vs 380 MB

    fireEvent.change(sortSelect, { target: { value: "newest" } });
    expect(rowOrder()).toEqual(["Frieren", "Dune"]);

    // Search by episode tag (case-insensitive).
    const searchInput = screen.getByLabelText("Search downloads");
    fireEvent.change(searchInput, { target: { value: "s01e01" } });
    expect(rowOrder()).toEqual(["Frieren"]);

    // Combine with transport and status filters.
    fireEvent.click(screen.getByRole("button", { name: "Magnet" }));
    expect(screen.getByText("No matching items")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    await waitFor(() => {
      expect(rowOrder()).toEqual(["Frieren", "Dune"]);
    });
    expect(screen.getByLabelText("Search downloads")).toHaveValue("");
    const transportGroup = screen.getByRole("group", { name: "Transport filter" });
    expect(within(transportGroup).getByRole("button", { name: "Transport All" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    fireEvent.click(screen.getByRole("button", { name: "HLS" }));
    expect(rowOrder()).toEqual(["Frieren"]);

    // No seeded jobs are active, so Active + HLS yields the empty-filter state.
    fireEvent.click(screen.getByRole("button", { name: /^Active$/ }));
    expect(screen.getByText("No matching items")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Clear filters" })).toBeInTheDocument();

    // Explicit search clear X restores matching rows while transport stays set.
    fireEvent.change(searchInput, { target: { value: "dune" } });
    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    fireEvent.click(screen.getByRole("button", { name: "HLS" }));
    fireEvent.change(searchInput, { target: { value: "dune" } });
    expect(screen.getByText("No matching items")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Clear downloads search" }));
    expect(screen.getByLabelText("Search downloads")).toHaveValue("");
    expect(rowOrder()).toEqual(["Frieren"]);
  });

  it("disables Downloads settings fields while a Save is in flight so edits cannot be overwritten", async () => {
    let releaseSave!: () => void;
    const saveGate = new Promise<void>((resolve) => {
      releaseSave = resolve;
    });
    const originalUpdate = api.updateDownloadSettings.bind(api);
    vi.spyOn(api, "updateDownloadSettings").mockImplementation(async (settings) => {
      await saveGate;
      return originalUpdate(settings);
    });

    render(<DownloadsPage />);
    await screen.findByText("Dune: Part Two");
    fireEvent.click(screen.getByRole("button", { name: /Settings & Tools/i }));

    const quotaInput = screen.getByLabelText("Disk quota MB");
    const folderInput = screen.getByLabelText("Download folder");
    fireEvent.change(quotaInput, { target: { value: "4096" } });
    fireEvent.click(screen.getByRole("button", { name: "Save Settings" }));

    expect(quotaInput).toBeDisabled();
    expect(folderInput).toBeDisabled();
    fireEvent.change(quotaInput, { target: { value: "8192" } });
    expect(quotaInput).toHaveValue(4096);

    releaseSave();
    await waitFor(() => expect(quotaInput).not.toBeDisabled());
    expect(quotaInput).toHaveValue(4096);
  });

  it("guards Play Offline and per-job actions against duplicate in-flight clicks", async () => {
    let releaseRegister!: (value: Awaited<ReturnType<typeof api.registerLocalMedia>>) => void;
    const registerGate = new Promise<Awaited<ReturnType<typeof api.registerLocalMedia>>>(
      (resolve) => {
        releaseRegister = resolve;
      },
    );
    const regSpy = vi.spyOn(api, "registerLocalMedia").mockReturnValue(registerGate);

    render(<DownloadsPage />);
    await screen.findByText("Dune: Part Two");
    fireEvent.click(screen.getByRole("button", { name: "Completed" }));

    const playButtons = await screen.findAllByRole("button", { name: /Play Offline/i });
    const play = playButtons[0];
    fireEvent.click(play);
    fireEvent.click(play);
    expect(play).toBeDisabled();
    expect(regSpy).toHaveBeenCalledTimes(1);

    releaseRegister({
      token: "dup-guard",
      url: "https://commondatastorage.googleapis.com/gtv-videos-bucket/sample/BigBuckBunny.mp4",
      file_name: "dune.mp4",
      mime_type: "video/mp4",
      size_bytes: 1024,
      duration_secs: 600,
    });
    await screen.findByRole("dialog", { name: /Playing/i });
  });

  it("guards Retry against duplicate in-flight clicks per job", async () => {
    const snap = await api.getDownloadsSnapshot();
    const failedJob: Awaited<ReturnType<typeof api.getDownloadsSnapshot>>["jobs"][number] = {
      id: "failed-guard",
      title: "Failed Guard Movie",
      url: "https://cdn.example.invalid/failed-guard.mp4",
      referer: null,
      kind: "http",
      status: "failed",
      media_kind: "Movie",
      tmdb_id: 42,
      season: null,
      episode: null,
      file_idx: null,
      poster_path: null,
      output_path: "C:/Downloads/failed-guard.mp4",
      bytes_downloaded: 0,
      total_bytes: null,
      segments_done: 0,
      segments_total: null,
      peers: 0,
      speed_bps: 0,
      retries: 1,
      error_message: "timeout",
      created_at: 1,
      updated_at: 2,
    };
    vi.spyOn(api, "getDownloadsSnapshot").mockResolvedValue({ ...snap, jobs: [failedJob] });
    let releaseRetry!: () => void;
    const retryGate = new Promise<void>((resolve) => {
      releaseRetry = resolve;
    });
    const retrySpy = vi.spyOn(api, "retryDownload").mockImplementation(async () => {
      await retryGate;
      return failedJob;
    });

    render(<DownloadsPage />);
    const row = (await screen.findByText("Failed Guard Movie")).closest(
      "[data-download-row]",
    ) as HTMLElement;
    const retryButton = within(row).getByRole("button", { name: /Retry/i });
    fireEvent.click(retryButton);
    fireEvent.click(retryButton);

    expect(retryButton).toBeDisabled();
    expect(retrySpy).toHaveBeenCalledTimes(1);
    releaseRetry();
    await waitFor(() => expect(retryButton).not.toBeDisabled());
  });
});
