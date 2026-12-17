import { useCallback, useEffect, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, isTauriRuntime } from "@/lib/ipc";
import {
  countActiveDownloads,
  detectDownloadTransitions,
  type DownloadTransition,
} from "@/lib/notifications";
import type { DownloadQueueSnapshot, DownloadStatus } from "@/types/downloads";

export interface UseDownloadsMonitorOptions {
  enabled?: boolean;
  onTransitions?: (transitions: DownloadTransition[]) => void;
}

export interface UseDownloadsMonitorResult {
  snapshot: DownloadQueueSnapshot | null;
  loading: boolean;
  error: string | null;
  activeDownloadCount: number;
  refresh: () => Promise<void>;
  applySnapshot: (next: DownloadQueueSnapshot) => void;
}

export function useDownloadsMonitor({
  enabled = true,
  onTransitions,
}: UseDownloadsMonitorOptions = {}): UseDownloadsMonitorResult {
  const [snapshot, setSnapshot] = useState<DownloadQueueSnapshot | null>(null);
  const [loading, setLoading] = useState<boolean>(enabled);
  const [error, setError] = useState<string | null>(null);

  const mountedRef = useRef(true);
  const reqIdRef = useRef(0);
  const prevStatusesRef = useRef<Map<string, DownloadStatus> | null>(null);
  const onTransitionsRef = useRef(onTransitions);
  onTransitionsRef.current = onTransitions;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const applySnapshot = useCallback((next: DownloadQueueSnapshot) => {
    setSnapshot(next);
    setError(null);
    setLoading(false);
    const { transitions, nextStatuses } = detectDownloadTransitions(
      prevStatusesRef.current,
      next.jobs,
    );
    prevStatusesRef.current = nextStatuses;
    if (transitions.length > 0) {
      onTransitionsRef.current?.(transitions);
    }
  }, []);

  const refresh = useCallback(async () => {
    const reqId = ++reqIdRef.current;
    try {
      const next = await api.getDownloadsSnapshot();
      if (!mountedRef.current || reqId !== reqIdRef.current) {
        return;
      }
      applySnapshot(next);
    } catch (err) {
      if (mountedRef.current && reqId === reqIdRef.current) {
        setError(err instanceof Error ? err.message : String(err));
        setLoading(false);
      }
    }
  }, [applySnapshot]);

  useEffect(() => {
    if (!enabled) {
      setLoading(false);
      return;
    }
    void refresh();
  }, [enabled, refresh]);

  useEffect(() => {
    if (!enabled || !isTauriRuntime()) {
      return;
    }
    let active = true;
    let unlisten: UnlistenFn | null = null;
    try {
      const maybePromise = listen<DownloadQueueSnapshot>("downloads://snapshot", (event) => {
        if (!active || !mountedRef.current || !event?.payload) {
          return;
        }
        reqIdRef.current += 1;
        applySnapshot(event.payload);
      });
      void Promise.resolve(maybePromise)
        .then((fn) => {
          if (typeof fn !== "function") {
            return;
          }
          if (!active) {
            fn();
          } else {
            unlisten = fn;
          }
        })
        .catch(() => {});
    } catch {
      // Ignore mocked Tauri runtimes where @tauri-apps/api/event is unavailable.
    }

    return () => {
      active = false;
      if (unlisten) {
        unlisten();
      }
    };
  }, [enabled, applySnapshot]);

  const activeDownloadCount = countActiveDownloads(snapshot?.jobs ?? []);
  const hasInFlight = activeDownloadCount > 0;

  useEffect(() => {
    if (!enabled || !hasInFlight) {
      return;
    }
    const pollMs = isTauriRuntime() ? 10_000 : 1200;
    const timer = window.setInterval(() => {
      void refresh();
    }, pollMs);
    return () => window.clearInterval(timer);
  }, [enabled, hasInFlight, refresh]);

  return {
    snapshot,
    loading,
    error,
    activeDownloadCount,
    refresh,
    applySnapshot,
  };
}
