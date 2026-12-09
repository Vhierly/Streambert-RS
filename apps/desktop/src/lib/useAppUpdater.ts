import { useCallback, useEffect, useRef, useState } from "react";
import type { Update } from "@tauri-apps/plugin-updater";
import { isTauriRuntime } from "./ipc";
import {
  checkForAppUpdate,
  downloadAndInstallUpdate,
  formatUpdaterError,
  relaunchApplication,
  type AppUpdateState,
} from "./updater";

export interface UseAppUpdaterOptions {
  autoCheck?: boolean;
}

export interface UseAppUpdaterResult {
  state: AppUpdateState;
  dismissedVersion: string | null;
  checkNow: (options?: { silent?: boolean }) => Promise<void>;
  installUpdate: () => Promise<void>;
  restartNow: () => Promise<void>;
  dismissBanner: () => void;
}

const INITIAL_STATE: AppUpdateState = {
  status: "idle",
  info: null,
  progress: null,
  error: null,
  lastCheckedAt: null,
};

export function useAppUpdater(options: UseAppUpdaterOptions = {}): UseAppUpdaterResult {
  const { autoCheck = false } = options;
  const [state, setState] = useState<AppUpdateState>(INITIAL_STATE);
  const [dismissedVersion, setDismissedVersion] = useState<string | null>(null);
  const pendingUpdateRef = useRef<Update | null>(null);
  const statusRef = useRef<AppUpdateState["status"]>(INITIAL_STATE.status);
  const mountedRef = useRef(true);
  const checkInFlightRef = useRef(false);
  const installInFlightRef = useRef(false);
  const checkSeqRef = useRef(0);

  const replacePendingUpdate = useCallback((next: Update | null) => {
    const prev = pendingUpdateRef.current;
    pendingUpdateRef.current = next;
    if (prev && prev !== next) {
      void prev.close().catch(() => {});
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      const prev = pendingUpdateRef.current;
      pendingUpdateRef.current = null;
      if (prev) {
        void prev.close().catch(() => {});
      }
    };
  }, []);

  const isCheckAborted = useCallback(
    (seq: number) =>
      !mountedRef.current ||
      installInFlightRef.current ||
      statusRef.current === "ready-to-restart" ||
      seq !== checkSeqRef.current,
    [],
  );

  const checkNow = useCallback(
    async (checkOptions?: { silent?: boolean }) => {
      const silent = checkOptions?.silent ?? false;
      if (
        checkInFlightRef.current ||
        installInFlightRef.current ||
        statusRef.current === "ready-to-restart"
      ) {
        return;
      }

      if (!isTauriRuntime()) {
        if (!silent) {
          statusRef.current = "unsupported";
          setState((prev) => ({
            ...prev,
            status: "unsupported",
            error: "In-app updates are only available in the installed desktop app.",
            progress: null,
          }));
        }
        return;
      }

      checkInFlightRef.current = true;
      const seq = ++checkSeqRef.current;

      if (!silent) {
        statusRef.current = "checking";
        setState((prev) => ({
          ...prev,
          status: "checking",
          error: null,
          progress: null,
        }));
      }

      try {
        const result = await checkForAppUpdate();
        if (isCheckAborted(seq)) {
          if (result.update) {
            void result.update.close().catch(() => {});
          }
          return;
        }

        const checkedAt = new Date().toISOString();
        if (!result.supported) {
          if (!silent) {
            statusRef.current = "unsupported";
            setState((prev) => ({
              ...prev,
              status: "unsupported",
              error: "In-app updates are only available in the installed desktop app.",
              progress: null,
            }));
          }
          return;
        }

        if (result.update && result.info) {
          replacePendingUpdate(result.update);
          if (!silent) {
            setDismissedVersion(null);
          }
          statusRef.current = "available";
          setState({
            status: "available",
            info: result.info,
            progress: null,
            error: null,
            lastCheckedAt: checkedAt,
          });
          return;
        }

        replacePendingUpdate(null);
        statusRef.current = "up-to-date";
        setState({
          status: "up-to-date",
          info: null,
          progress: null,
          error: null,
          lastCheckedAt: checkedAt,
        });
      } catch (err) {
        if (isCheckAborted(seq)) {
          return;
        }
        if (silent) {
          return;
        }
        statusRef.current = "error";
        setState((prev) => ({
          ...prev,
          status: "error",
          error: formatUpdaterError(err),
          progress: null,
        }));
      } finally {
        checkInFlightRef.current = false;
      }
    },
    [isCheckAborted, replacePendingUpdate],
  );

  const installUpdate = useCallback(async () => {
    const update = pendingUpdateRef.current;
    if (
      !update ||
      installInFlightRef.current ||
      statusRef.current === "downloading" ||
      statusRef.current === "installing" ||
      statusRef.current === "ready-to-restart"
    ) {
      return;
    }

    installInFlightRef.current = true;
    ++checkSeqRef.current;
    statusRef.current = "downloading";
    setState((prev) => ({
      ...prev,
      status: "downloading",
      progress: {
        downloadedBytes: 0,
        totalBytes: null,
        percent: 0,
      },
      error: null,
    }));

    try {
      await downloadAndInstallUpdate(update, (progress, phase) => {
        if (!mountedRef.current) {
          return;
        }
        statusRef.current = phase;
        setState((prev) => ({
          ...prev,
          status: phase,
          progress,
        }));
      });

      if (!mountedRef.current) {
        return;
      }

      replacePendingUpdate(null);
      statusRef.current = "ready-to-restart";
      setState((prev) => ({
        ...prev,
        status: "ready-to-restart",
        progress: {
          downloadedBytes: prev.progress?.downloadedBytes ?? 0,
          totalBytes: prev.progress?.totalBytes ?? null,
          percent: 100,
        },
        error: null,
      }));

      try {
        await relaunchApplication();
      } catch {
        // Keep ready-to-restart state so user can click Restart Now manually.
      }
    } catch (err) {
      if (!mountedRef.current) {
        return;
      }
      statusRef.current = "error";
      setState((prev) => ({
        ...prev,
        status: "error",
        error: formatUpdaterError(err),
      }));
    } finally {
      installInFlightRef.current = false;
    }
  }, [replacePendingUpdate]);

  const restartNow = useCallback(async () => {
    try {
      await relaunchApplication();
    } catch (err) {
      if (!mountedRef.current) {
        return;
      }
      statusRef.current = "error";
      setState((prev) => ({
        ...prev,
        status: "error",
        error: formatUpdaterError(err),
      }));
    }
  }, []);

  const dismissBanner = useCallback(() => {
    if (state.info?.version) {
      setDismissedVersion(state.info.version);
    }
  }, [state.info]);

  useEffect(() => {
    if (!autoCheck || !isTauriRuntime()) {
      return;
    }
    const timer = window.setTimeout(() => {
      void checkNow({ silent: true });
    }, 1500);
    return () => {
      window.clearTimeout(timer);
    };
  }, [autoCheck, checkNow]);

  return {
    state,
    dismissedVersion,
    checkNow,
    installUpdate,
    restartNow,
    dismissBanner,
  };
}
