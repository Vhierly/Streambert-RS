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

  statusRef.current = state.status;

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

  const checkNow = useCallback(
    async (checkOptions?: { silent?: boolean }) => {
      const silent = checkOptions?.silent ?? false;
      if (
        statusRef.current === "checking" ||
        statusRef.current === "downloading" ||
        statusRef.current === "installing"
      ) {
        return;
      }

      if (!isTauriRuntime()) {
        if (!silent) {
          setState((prev) => ({
            ...prev,
            status: "unsupported",
            error: "In-app updates are only available in the installed desktop app.",
            progress: null,
          }));
        }
        return;
      }

      if (!silent) {
        setState((prev) => ({
          ...prev,
          status: "checking",
          error: null,
          progress: null,
        }));
      }

      try {
        const result = await checkForAppUpdate();
        if (!mountedRef.current) {
          if (result.update) {
            void result.update.close().catch(() => {});
          }
          return;
        }

        const checkedAt = new Date().toISOString();
        if (!result.supported) {
          if (!silent) {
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
        setState({
          status: "up-to-date",
          info: null,
          progress: null,
          error: null,
          lastCheckedAt: checkedAt,
        });
      } catch (err) {
        if (!mountedRef.current) {
          return;
        }
        if (silent) {
          return;
        }
        setState((prev) => ({
          ...prev,
          status: "error",
          error: formatUpdaterError(err),
          progress: null,
        }));
      }
    },
    [replacePendingUpdate],
  );

  const installUpdate = useCallback(async () => {
    const update = pendingUpdateRef.current;
    if (
      !update ||
      statusRef.current === "downloading" ||
      statusRef.current === "installing"
    ) {
      return;
    }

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
      setState((prev) => ({
        ...prev,
        status: "error",
        error: formatUpdaterError(err),
      }));
    }
  }, [replacePendingUpdate]);

  const restartNow = useCallback(async () => {
    try {
      await relaunchApplication();
    } catch (err) {
      if (!mountedRef.current) {
        return;
      }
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
