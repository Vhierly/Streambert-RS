import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DownloadEvent, Update } from "@tauri-apps/plugin-updater";

const checkMock = vi.fn();
const relaunchMock = vi.fn();

vi.mock("@tauri-apps/plugin-updater", () => ({
  check: checkMock,
}));

vi.mock("@tauri-apps/plugin-process", () => ({
  relaunch: relaunchMock,
}));

describe("GitHub Releases auto-updater adapter", () => {
  beforeEach(() => {
    checkMock.mockReset();
    relaunchMock.mockReset();
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
  });

  it("formats pubkey, missing manifest, and generic errors cleanly", async () => {
    const { formatUpdaterError } = await import("./updater");

    expect(formatUpdaterError(new Error("Invalid pubkey encoding"))).toContain(
      "Updater signing key is not configured",
    );
    expect(formatUpdaterError(new Error("HTTP 404 Not Found for latest.json"))).toContain(
      "latest.json",
    );
    expect(formatUpdaterError("")).toBe("Failed to check for updates from GitHub Releases.");

    const longMessage = "x".repeat(300);
    const formattedLong = formatUpdaterError(new Error(longMessage));
    expect(formattedLong.length).toBeLessThanOrEqual(240);
    expect(formattedLong.endsWith("...")).toBe(true);
  });

  it("returns unsupported in browser/non-Tauri runtime without invoking plugin check", async () => {
    const { checkForAppUpdate, relaunchApplication } = await import("./updater");

    const res = await checkForAppUpdate();
    expect(res).toEqual({
      supported: false,
      update: null,
      info: null,
    });
    expect(checkMock).not.toHaveBeenCalled();

    await relaunchApplication();
    expect(relaunchMock).not.toHaveBeenCalled();
  });

  it("checks, downloads with progress percentages, installs, and relaunches in Tauri runtime", async () => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};

    const downloadAndInstallMock = vi.fn(async (onEvent?: (ev: DownloadEvent) => void) => {
      onEvent?.({ event: "Started", data: { contentLength: 1000 } });
      onEvent?.({ event: "Progress", data: { chunkLength: 250 } });
      onEvent?.({ event: "Progress", data: { chunkLength: 750 } });
      onEvent?.({ event: "Finished" });
    });

    const fakeUpdate = {
      available: true,
      currentVersion: "0.5.4",
      version: "0.6.0",
      date: "2026-12-08T12:00:00Z",
      body: "Added automatic GitHub updates.",
      rawJson: {},
      download: vi.fn(),
      install: vi.fn(),
      downloadAndInstall: downloadAndInstallMock,
      close: vi.fn(),
    } as unknown as Update;

    checkMock.mockResolvedValueOnce(fakeUpdate);
    relaunchMock.mockResolvedValueOnce(undefined);

    const { checkForAppUpdate, downloadAndInstallUpdate, relaunchApplication } = await import(
      "./updater"
    );

    const checked = await checkForAppUpdate();
    expect(checked.supported).toBe(true);
    expect(checked.info).toEqual({
      version: "0.6.0",
      currentVersion: "0.5.4",
      date: "2026-12-08T12:00:00Z",
      body: "Added automatic GitHub updates.",
    });

    const events: Array<{ percent: number | null; phase: string }> = [];
    await downloadAndInstallUpdate(checked.update!, (progress, phase) => {
      events.push({ percent: progress.percent, phase });
    });

    expect(events).toEqual([
      { percent: 0, phase: "downloading" },
      { percent: 25, phase: "downloading" },
      { percent: 100, phase: "downloading" },
      { percent: 100, phase: "installing" },
    ]);

    await relaunchApplication();
    expect(relaunchMock).toHaveBeenCalledTimes(1);
  });
});
