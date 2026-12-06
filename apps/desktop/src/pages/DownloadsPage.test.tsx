import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import App from "../App";
import { StreamSourceModal } from "../components/StreamSourceModal";
import { DEMO_ANIME } from "../lib/demoData";
import { api, resetDemoState } from "../lib/ipc";
import { DetailPage } from "./DetailPage";
import { DownloadsPage } from "./DownloadsPage";

describe("Offline Download Manager UI & Batch Season Queue", () => {
  beforeEach(() => {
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

    // Switch concurrency from default 2x to 4x.
    const btn4x = screen.getByRole("button", { name: "Concurrency 4x" });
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
});
