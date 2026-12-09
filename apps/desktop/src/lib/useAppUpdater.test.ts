import { act, renderHook } from "@testing-library/react";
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

function createDeferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeFakeUpdate(
  version: string,
  downloadAndInstallImpl?: (onEvent?: (ev: DownloadEvent) => void) => Promise<void>,
) {
  return {
    available: true,
    currentVersion: "0.5.3",
    version,
    date: "2026-12-08T12:00:00Z",
    body: `Release ${version}`,
    rawJson: {},
    download: vi.fn(),
    install: vi.fn(),
    downloadAndInstall: vi.fn(downloadAndInstallImpl ?? (async () => {})),
    close: vi.fn().mockResolvedValue(undefined),
  } as unknown as Update;
}

describe("useAppUpdater concurrency and handle lifecycle", () => {
  beforeEach(() => {
    checkMock.mockReset();
    relaunchMock.mockReset();
    relaunchMock.mockResolvedValue(undefined);
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    delete (window as unknown as Record<string, unknown>).__TAURI__;
  });

  it("serializes silent and manual checkNow calls without concurrent overlap", async () => {
    const firstCheck = createDeferred<Update | null>();
    const secondUpdate = makeFakeUpdate("0.6.0");
    checkMock
      .mockReturnValueOnce(firstCheck.promise)
      .mockResolvedValueOnce(secondUpdate);

    const { useAppUpdater } = await import("./useAppUpdater");
    const { result } = renderHook(() => useAppUpdater({ autoCheck: false }));

    await act(async () => {
      void result.current.checkNow({ silent: true });
      void result.current.checkNow();
    });

    expect(checkMock).toHaveBeenCalledTimes(1);
    expect(result.current.state.status).toBe("idle");

    await act(async () => {
      firstCheck.resolve(null);
      await firstCheck.promise;
    });

    expect(result.current.state.status).toBe("up-to-date");

    await act(async () => {
      await result.current.checkNow();
    });

    expect(checkMock).toHaveBeenCalledTimes(2);
    expect(result.current.state.status).toBe("available");
    expect(result.current.state.info?.version).toBe("0.6.0");
  });

  it("does not close active installing handle or overwrite downloading state when stale checkNow resolves", async () => {
    const installDeferred = createDeferred<void>();
    const activeUpdate = makeFakeUpdate("0.6.0", async (onEvent) => {
      onEvent?.({ event: "Started", data: { contentLength: 100 } });
      onEvent?.({ event: "Progress", data: { chunkLength: 50 } });
      await installDeferred.promise;
    });
    const staleCheck = createDeferred<Update | null>();
    const staleUpdate = makeFakeUpdate("0.7.0");

    checkMock
      .mockResolvedValueOnce(activeUpdate)
      .mockReturnValueOnce(staleCheck.promise);

    const { useAppUpdater } = await import("./useAppUpdater");
    const { result } = renderHook(() => useAppUpdater({ autoCheck: false }));

    await act(async () => {
      await result.current.checkNow();
    });
    expect(result.current.state.status).toBe("available");

    await act(async () => {
      void result.current.checkNow({ silent: true });
      void result.current.installUpdate();
    });

    expect(result.current.state.status).toBe("downloading");

    await act(async () => {
      staleCheck.resolve(staleUpdate);
      await staleCheck.promise;
    });

    expect(staleUpdate.close).toHaveBeenCalledTimes(1);
    expect(activeUpdate.close).not.toHaveBeenCalled();
    expect(result.current.state.status).toBe("downloading");
    expect(result.current.state.info?.version).toBe("0.6.0");

    await act(async () => {
      installDeferred.resolve();
      await installDeferred.promise;
    });

    expect(activeUpdate.close).toHaveBeenCalledTimes(1);
    expect(result.current.state.status).toBe("ready-to-restart");
  });

  it("does not overwrite installing state when stale checkNow resolves", async () => {
    const installDeferred = createDeferred<void>();
    const activeUpdate = makeFakeUpdate("0.6.0", async (onEvent) => {
      onEvent?.({ event: "Started", data: { contentLength: 100 } });
      onEvent?.({ event: "Finished" });
      await installDeferred.promise;
    });
    const staleCheck = createDeferred<Update | null>();
    const staleUpdate = makeFakeUpdate("0.7.0");

    checkMock
      .mockResolvedValueOnce(activeUpdate)
      .mockReturnValueOnce(staleCheck.promise);

    const { useAppUpdater } = await import("./useAppUpdater");
    const { result } = renderHook(() => useAppUpdater({ autoCheck: false }));

    await act(async () => {
      await result.current.checkNow();
    });

    await act(async () => {
      void result.current.checkNow({ silent: true });
      void result.current.installUpdate();
    });

    expect(result.current.state.status).toBe("installing");

    await act(async () => {
      staleCheck.resolve(staleUpdate);
      await staleCheck.promise;
    });

    expect(staleUpdate.close).toHaveBeenCalledTimes(1);
    expect(activeUpdate.close).not.toHaveBeenCalled();
    expect(result.current.state.status).toBe("installing");

    await act(async () => {
      installDeferred.resolve();
      await installDeferred.promise;
    });

    expect(result.current.state.status).toBe("ready-to-restart");
  });

  it("does not overwrite ready-to-restart state when stale checkNow resolves", async () => {
    const activeUpdate = makeFakeUpdate("0.6.0");
    const staleCheck = createDeferred<Update | null>();
    const staleUpdate = makeFakeUpdate("0.7.0");

    checkMock
      .mockResolvedValueOnce(activeUpdate)
      .mockReturnValueOnce(staleCheck.promise);
    relaunchMock.mockRejectedValueOnce(new Error("restart deferred"));

    const { useAppUpdater } = await import("./useAppUpdater");
    const { result } = renderHook(() => useAppUpdater({ autoCheck: false }));

    await act(async () => {
      await result.current.checkNow();
    });

    await act(async () => {
      void result.current.checkNow({ silent: true });
      await result.current.installUpdate();
    });

    expect(result.current.state.status).toBe("ready-to-restart");

    await act(async () => {
      staleCheck.resolve(staleUpdate);
      await staleCheck.promise;
    });

    expect(staleUpdate.close).toHaveBeenCalledTimes(1);
    expect(result.current.state.status).toBe("ready-to-restart");
    expect(result.current.state.info?.version).toBe("0.6.0");
  });

  it("calls downloadAndInstall once on rapid double installUpdate()", async () => {
    const installDeferred = createDeferred<void>();
    const fakeUpdate = makeFakeUpdate("0.6.0", async () => {
      await installDeferred.promise;
    });
    checkMock.mockResolvedValueOnce(fakeUpdate);

    const { useAppUpdater } = await import("./useAppUpdater");
    const { result } = renderHook(() => useAppUpdater({ autoCheck: false }));

    await act(async () => {
      await result.current.checkNow();
    });

    await act(async () => {
      void result.current.installUpdate();
      void result.current.installUpdate();
    });

    expect(fakeUpdate.downloadAndInstall).toHaveBeenCalledTimes(1);

    await act(async () => {
      installDeferred.resolve();
      await installDeferred.promise;
    });

    expect(result.current.state.status).toBe("ready-to-restart");
  });

  it("ignores checkNow while in ready-to-restart state", async () => {
    const fakeUpdate = makeFakeUpdate("0.6.0");
    checkMock.mockResolvedValueOnce(fakeUpdate);
    relaunchMock.mockRejectedValueOnce(new Error("restart deferred"));

    const { useAppUpdater } = await import("./useAppUpdater");
    const { result } = renderHook(() => useAppUpdater({ autoCheck: false }));

    await act(async () => {
      await result.current.checkNow();
    });
    await act(async () => {
      await result.current.installUpdate();
    });

    expect(result.current.state.status).toBe("ready-to-restart");
    checkMock.mockClear();

    await act(async () => {
      await result.current.checkNow();
      await result.current.checkNow({ silent: true });
    });

    expect(checkMock).not.toHaveBeenCalled();
    expect(result.current.state.status).toBe("ready-to-restart");
  });
});
