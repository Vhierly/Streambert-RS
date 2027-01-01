import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Download, RotateCcw, Search, X } from "lucide-react";
import { ActiveDownloadsCloseDialog } from "@/components/ActiveDownloadsCloseDialog";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { NotificationToasts, type DownloadToastItem } from "@/components/NotificationToasts";
import { SearchModal } from "@/components/SearchModal";
import { TokenSetupModal } from "@/components/TokenSetupModal";
import { ShortcutsModal } from "@/components/ShortcutsModal";
import {
  api,
  isDemoMode,
  isDemoPreviewEnabled,
  isTauriRuntime,
  setDemoPreview,
} from "@/lib/ipc";
import {
  formatDownloadNotification,
  formatNewEpisodesNotification,
  minimizeMainWindow,
  sendDesktopNotification,
  type DownloadTransition,
} from "@/lib/notifications";
import { useDownloadsMonitor } from "@/lib/useDownloadsMonitor";
import { useGlobalShortcuts, type AppPage } from "@/lib/useGlobalShortcuts";
import { useAppUpdater } from "@/lib/useAppUpdater";
import {
  GAMEPAD_EVENT_NAME,
  isGamepadEnabled,
  useGamepadNavigation,
} from "@/lib/gamepad";
import { HomePage } from "@/pages/HomePage";
import type {
  BootstrapStatus,
  DohSettings,
  HomeTrendingResponse,
  MediaItem,
  NewEpisodeAlert,
} from "@/types/catalog";
import type { DownloadJob } from "@/types/downloads";
import type { WatchProgress } from "@/types/player";

const ExplorePage = lazy(() =>
  import("@/pages/ExplorePage").then((m) => ({ default: m.ExplorePage })),
);
const LibraryPage = lazy(() =>
  import("@/pages/LibraryPage").then((m) => ({ default: m.LibraryPage })),
);
const DownloadsPage = lazy(() =>
  import("@/pages/DownloadsPage").then((m) => ({ default: m.DownloadsPage })),
);
const DetailPage = lazy(() =>
  import("@/pages/DetailPage").then((m) => ({ default: m.DetailPage })),
);
const SettingsPage = lazy(() =>
  import("@/pages/SettingsPage").then((m) => ({ default: m.SettingsPage })),
);

type BasePage = AppPage;

type AppRoute =
  | { page: BasePage }
  | { page: "detail"; item: MediaItem; returnPage: BasePage };

export function App() {
  const [route, setRoute] = useState<AppRoute>({ page: "home" });
  const [bootstrap, setBootstrap] = useState<BootstrapStatus | null>(null);
  const bootstrapRef = useRef<BootstrapStatus | null>(null);
  bootstrapRef.current = bootstrap;
  const [homeData, setHomeData] = useState<HomeTrendingResponse | null>(null);
  const [continueWatching, setContinueWatching] = useState<WatchProgress[]>([]);
  const [homeLoading, setHomeLoading] = useState(true);
  const [appError, setAppError] = useState<string | null>(null);
  const [showTokenModal, setShowTokenModal] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  const [toasts, setToasts] = useState<DownloadToastItem[]>([]);
  const toastTimersRef = useRef<Map<string, number>>(new Map());
  const [pendingOfflinePlayJob, setPendingOfflinePlayJob] = useState<DownloadJob | null>(null);
  const [closeConfirmOpen, setCloseConfirmOpen] = useState(false);
  const [closeConfirmFallbackCount, setCloseConfirmFallbackCount] = useState(0);
  const [closeConfirmBusy, setCloseConfirmBusy] = useState(false);
  const [closeConfirmError, setCloseConfirmError] = useState<string | null>(null);
  const [gamepadEnabled, setGamepadEnabled] = useState<boolean>(() => isGamepadEnabled());
  const [checkingNewEpisodes, setCheckingNewEpisodes] = useState(false);
  const [newEpisodes, setNewEpisodes] = useState<NewEpisodeAlert[]>([]);
  const [dismissedNewEpisodeIds, setDismissedNewEpisodeIds] = useState<number[]>([]);
  const notifiedEpisodeKeysRef = useRef<Set<string>>(new Set());
  const newEpisodesRequestSeqRef = useRef(0);
  const continueWatchingSeqRef = useRef(0);
  const updater = useAppUpdater({ autoCheck: true });

  const dismissToast = useCallback((id: string) => {
    const timer = toastTimersRef.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      toastTimersRef.current.delete(id);
    }
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  useEffect(() => {
    const timers = toastTimersRef.current;
    return () => {
      for (const timer of timers.values()) {
        window.clearTimeout(timer);
      }
      timers.clear();
    };
  }, []);

  const handleDownloadTransitions = useCallback(
    (transitions: DownloadTransition[]) => {
      for (const transition of transitions) {
        const formatted = formatDownloadNotification(transition);
        const toastId = `${transition.job.id}-${transition.kind}-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
        const item: DownloadToastItem = {
          id: toastId,
          job: transition.job,
          kind: transition.kind,
          title: formatted.title,
          body: formatted.body,
        };
        setToasts((prev) => {
          const next = [item, ...prev];
          if (next.length > 4) {
            const dropped = next.slice(4);
            for (const d of dropped) {
              const droppedTimer = toastTimersRef.current.get(d.id);
              if (droppedTimer !== undefined) {
                window.clearTimeout(droppedTimer);
                toastTimersRef.current.delete(d.id);
              }
            }
            return next.slice(0, 4);
          }
          return next;
        });
        const ttlMs = transition.kind === "completed" ? 8000 : 12000;
        const timer = window.setTimeout(() => {
          dismissToast(toastId);
        }, ttlMs);
        toastTimersRef.current.set(toastId, timer);

        void sendDesktopNotification({
          title: formatted.title,
          body: formatted.body,
          category: "downloads",
        });
      }
    },
    [dismissToast],
  );

  const downloadsMonitor = useDownloadsMonitor({
    enabled: true,
    onTransitions: handleDownloadTransitions,
  });
  const activeDownloadCount = downloadsMonitor.activeDownloadCount;

  const runCheckNewEpisodes = useCallback(async (force = false) => {
    const requestSeq = ++newEpisodesRequestSeqRef.current;
    setCheckingNewEpisodes(true);
    try {
      const alerts = await api.checkNewEpisodes(force);
      if (requestSeq !== newEpisodesRequestSeqRef.current) {
        return;
      }
      setNewEpisodes(alerts);
      if (force) {
        setDismissedNewEpisodeIds([]);
      }
      const unseen: NewEpisodeAlert[] = [];
      for (const alert of alerts) {
        const key = `${alert.tmdb_id}:s${alert.season_number}e${alert.episode_number}`;
        if (!notifiedEpisodeKeysRef.current.has(key)) {
          notifiedEpisodeKeysRef.current.add(key);
          unseen.push(alert);
        }
      }
      const formatted = formatNewEpisodesNotification(unseen);
      if (formatted) {
        void sendDesktopNotification({
          title: formatted.title,
          body: formatted.body,
          category: "newEpisodes",
        });
      }
    } catch {
      // Keep episode checks non-blocking on transient network issues.
    } finally {
      if (requestSeq === newEpisodesRequestSeqRef.current) {
        setCheckingNewEpisodes(false);
      }
    }
  }, []);

  const loadHome = useCallback(async () => {
    setHomeLoading(true);
    setAppError(null);
    try {
      const trending = await api.fetchHomeTrending();
      setHomeData(trending);
    } finally {
      setHomeLoading(false);
    }
  }, []);

  useEffect(() => {
    function onScroll() {
      setScrolled(window.scrollY > 24);
    }
    onScroll();
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => window.removeEventListener("scroll", onScroll);
  }, []);

  useEffect(() => {
    function handleOnline() {
      void api.flushScrobbleQueue(null).catch(() => {});
    }
    window.addEventListener("online", handleOnline);
    return () => window.removeEventListener("online", handleOnline);
  }, []);

  useEffect(() => {
    let active = true;
    async function init() {
      try {
        const boot = await api.bootstrap();
        if (!active) {
          return;
        }
        setBootstrap(boot);
        const shouldSurfaceTrendingError = boot.has_tmdb_token || isDemoMode();
        let trendingError: string | null = null;

        const historySeq = ++continueWatchingSeqRef.current;
        const [trending, history] = await Promise.all([
          api.fetchHomeTrending().catch((err) => {
            if (shouldSurfaceTrendingError) {
              trendingError = err instanceof Error ? err.message : String(err);
            }
            return null;
          }),
          api.listWatchProgress().catch(() => []),
        ]);
        if (!active) {
          return;
        }
        if (trending) {
          setHomeData(trending);
        } else if (trendingError) {
          setAppError(trendingError);
        }
        if (historySeq === continueWatchingSeqRef.current) {
          setContinueWatching(history);
        }
        if (!boot.has_tmdb_token) {
          setShowTokenModal(true);
        } else {
          void runCheckNewEpisodes(false);
        }
      } catch (err) {
        if (!active) {
          return;
        }
        setAppError(err instanceof Error ? err.message : String(err));
      } finally {
        if (active) {
          setHomeLoading(false);
        }
      }
    }
    void init();
    return () => {
      active = false;
    };
  }, [runCheckNewEpisodes]);

  async function handleSaveToken(token: string) {
    const wasDemoPreview = isDemoPreviewEnabled();
    let updated: BootstrapStatus;
    try {
      updated = await api.setTmdbToken(token);
    } catch (err) {
      if (wasDemoPreview) {
        setDemoPreview(true);
      }
      throw err;
    }
    setDemoPreview(false);
    bootstrapRef.current = updated;
    setBootstrap(updated);
    setShowTokenModal(false);
    void runCheckNewEpisodes(true);
    try {
      await loadHome();
    } catch (err) {
      setAppError(err instanceof Error ? err.message : String(err));
    }
  }

  function handleEnableDemoPreview() {
    setDemoPreview(true);
    setShowTokenModal(false);
    void loadHome().catch((err) => {
      setAppError(err instanceof Error ? err.message : String(err));
    });
  }

  function handleOpenDetail(item: MediaItem) {
    setSearchOpen(false);
    setRoute((prev) => ({
      page: "detail",
      item,
      returnPage: prev.page === "detail" ? prev.returnPage : prev.page,
    }));
    if (!navigator.userAgent.includes("jsdom")) {
      window.scrollTo?.({ top: 0 });
    }
  }

  const refreshContinueWatching = useCallback(() => {
    const requestSeq = ++continueWatchingSeqRef.current;
    void api
      .listWatchProgress()
      .then((list) => {
        if (requestSeq === continueWatchingSeqRef.current) {
          setContinueWatching(list);
        }
      })
      .catch(() => {});
  }, []);

  const refreshDownloadCount = useCallback(() => {
    void downloadsMonitor.refresh();
  }, [downloadsMonitor.refresh]);

  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }
    let active = true;
    let unlisten: UnlistenFn | null = null;
    try {
      const maybePromise = listen<{ active_count?: number }>(
        "app://close-confirm-requested",
        (event) => {
          if (!active) {
            return;
          }
          const payloadCount = event?.payload?.active_count;
          setCloseConfirmFallbackCount(
            typeof payloadCount === "number" && payloadCount >= 0 ? payloadCount : 1,
          );
          setCloseConfirmError(null);
          setCloseConfirmOpen(true);
          void downloadsMonitor.refresh();
        },
      );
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
  }, [downloadsMonitor.refresh]);

  const navigateTo = useCallback(
    (page: BasePage) => {
      setSearchOpen(false);
      setRoute({ page });
      if (page === "home") {
        refreshContinueWatching();
      }
      if (!navigator.userAgent.includes("jsdom")) {
        window.scrollTo?.({ top: 0 });
      }
    },
    [refreshContinueWatching],
  );

  const openSearch = useCallback(() => setSearchOpen(true), []);
  const closeSearch = useCallback(() => setSearchOpen(false), []);
  const openShortcuts = useCallback(() => setShortcutsOpen(true), []);
  const closeShortcuts = useCallback(() => setShortcutsOpen(false), []);
  const closeTokenModal = useCallback(() => setShowTokenModal(false), []);

  const handleBack = useCallback(() => {
    if (searchOpen) {
      closeSearch();
      return;
    }
    if (showTokenModal) {
      closeTokenModal();
      return;
    }
    setRoute((prev) => (prev.page === "detail" ? { page: prev.returnPage } : prev));
  }, [searchOpen, showTokenModal, closeSearch, closeTokenModal]);

  useGlobalShortcuts({
    onNavigate: navigateTo,
    onOpenSearch: openSearch,
    onOpenShortcuts: openShortcuts,
    onBack: handleBack,
    onCloseSearch: closeSearch,
    onCloseTokenModal: closeTokenModal,
    searchOpen,
    tokenModalOpen: showTokenModal,
  });

  function handleRemoveContinueWatching(key: string) {
    const requestSeq = ++continueWatchingSeqRef.current;
    void api
      .removeWatchProgress(key)
      .then((list) => {
        if (requestSeq === continueWatchingSeqRef.current) {
          setContinueWatching(list);
        }
      })
      .catch(() => {});
  }

  function handleDohUpdated(nextDoh: DohSettings) {
    setBootstrap((prev) => (prev ? { ...prev, doh: nextDoh } : prev));
  }

  useEffect(() => {
    function onGamepadSettingChanged() {
      setGamepadEnabled(isGamepadEnabled());
    }
    window.addEventListener(GAMEPAD_EVENT_NAME, onGamepadSettingChanged);
    window.addEventListener("storage", onGamepadSettingChanged);
    return () => {
      window.removeEventListener(GAMEPAD_EVENT_NAME, onGamepadSettingChanged);
      window.removeEventListener("storage", onGamepadSettingChanged);
    };
  }, []);

  const handleCycleTab = useCallback((delta: -1 | 1) => {
    if (
      searchOpen ||
      showTokenModal ||
      document.querySelector('[data-streambert-player="true"]') ||
      document.querySelector('[role="dialog"]')
    ) {
      return;
    }
    const order: BasePage[] = ["home", "explore", "library", "downloads", "settings"];
    setSearchOpen(false);
    setRoute((prev) => {
      const current = prev.page === "detail" ? prev.returnPage : prev.page;
      const idx = order.indexOf(current);
      const nextIdx = (idx + delta + order.length) % order.length;
      return { page: order[nextIdx] };
    });
  }, [searchOpen, showTokenModal]);

  const handleGamepadBack = useCallback(() => {
    if (document.querySelector('[data-streambert-player="true"]')) {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      return;
    }
    if (searchOpen) {
      setSearchOpen(false);
      return;
    }
    if (showTokenModal) {
      setShowTokenModal(false);
      return;
    }
    const activeDialog = document.querySelector('[role="dialog"]');
    if (activeDialog) {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      activeDialog.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      return;
    }
    setRoute((prev) =>
      prev.page === "detail" ? { page: prev.returnPage } : prev,
    );
  }, [searchOpen, showTokenModal]);

  const handleGamepadSearch = useCallback(() => {
    if (
      searchOpen ||
      showTokenModal ||
      document.querySelector('[data-streambert-player="true"]') ||
      document.querySelector('[role="dialog"]')
    ) {
      return;
    }
    setSearchOpen(true);
  }, [searchOpen, showTokenModal]);

  useGamepadNavigation({
    enabled: gamepadEnabled,
    onCycleTab: handleCycleTab,
    onBack: handleGamepadBack,
    onOpenSearch: handleGamepadSearch,
  });

  const dohEnabled = bootstrap?.doh.enabled ?? false;
  const updateReady =
    updater.state.status === "available" || updater.state.status === "ready-to-restart";
  const showUpdateBanner =
    route.page !== "settings" &&
    updater.state.info !== null &&
    updater.dismissedVersion !== updater.state.info.version &&
    (updater.state.status === "available" ||
      updater.state.status === "downloading" ||
      updater.state.status === "installing" ||
      updater.state.status === "ready-to-restart");
  const isHeroRoute =
    (route.page === "home" && Boolean(homeData?.hero)) ||
    (route.page === "detail" && route.item.media_type !== "person");
  const headerSolid = !isHeroRoute || scrolled;
  const visibleNewEpisodes = newEpisodes.filter(
    (alert) => !dismissedNewEpisodeIds.includes(alert.tmdb_id),
  );

  function handleDismissNewEpisode(tmdbId: number) {
    setDismissedNewEpisodeIds((prev) => (prev.includes(tmdbId) ? prev : [...prev, tmdbId]));
  }

  return (
    <div className="min-h-screen bg-void text-ink">
      <header
        className={`fixed inset-x-0 top-0 z-30 h-16 transition-colors duration-200 ${
          headerSolid
            ? "border-b border-white/[0.08] bg-void/90 backdrop-blur-md"
            : "bg-gradient-to-b from-void/80 to-transparent"
        }`}
      >
        <div className="mx-auto flex h-full max-w-7xl items-center justify-between gap-3 px-4 sm:gap-6 sm:px-10">
          <div className="flex min-w-0 items-center gap-4 sm:gap-8">
            <button
              type="button"
              onClick={() => navigateTo("home")}
              className="shrink-0 font-display text-[20px] font-bold tracking-tight text-ink transition-colors duration-150 hover:text-brass focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass rounded-[4px]"
            >
              Streambert
            </button>

            <nav aria-label="Main navigation" className="flex min-w-0 items-center gap-3 overflow-x-auto sm:gap-6">
              <button
                type="button"
                aria-current={route.page === "home" ? "page" : undefined}
                onClick={() => navigateTo("home")}
                className={`shrink-0 text-[13px] font-medium transition-colors duration-150 ${
                  route.page === "home" ? "text-ink" : "text-ink-muted hover:text-ink"
                }`}
              >
                Home
              </button>
              <button
                type="button"
                aria-current={route.page === "explore" ? "page" : undefined}
                onClick={() => navigateTo("explore")}
                className={`shrink-0 text-[13px] font-medium transition-colors duration-150 ${
                  route.page === "explore" ? "text-ink" : "text-ink-muted hover:text-ink"
                }`}
              >
                Explore
              </button>
              <button
                type="button"
                aria-current={route.page === "library" ? "page" : undefined}
                onClick={() => navigateTo("library")}
                className={`shrink-0 text-[13px] font-medium transition-colors duration-150 ${
                  route.page === "library" ? "text-ink" : "text-ink-muted hover:text-ink"
                }`}
              >
                Library
              </button>
              <button
                type="button"
                aria-current={route.page === "downloads" ? "page" : undefined}
                onClick={() => navigateTo("downloads")}
                className={`inline-flex shrink-0 items-center gap-1.5 text-[13px] font-medium transition-colors duration-150 ${
                  route.page === "downloads" ? "text-ink" : "text-ink-muted hover:text-ink"
                }`}
              >
                <span>Downloads</span>
                {activeDownloadCount > 0 ? (
                  <span className="rounded-full bg-brass px-1.5 py-0.5 text-[10px] font-bold text-void tabular-nums">
                    {activeDownloadCount}
                  </span>
                ) : null}
              </button>
              <button
                type="button"
                aria-current={route.page === "settings" ? "page" : undefined}
                onClick={() => navigateTo("settings")}
                className={`inline-flex shrink-0 items-center gap-1.5 text-[13px] font-medium transition-colors duration-150 ${
                  route.page === "settings" ? "text-ink" : "text-ink-muted hover:text-ink"
                }`}
              >
                <span>Settings</span>
                {dohEnabled ? (
                  <span
                    aria-label="Encrypted DNS active"
                    title="Encrypted DNS (DoH) active"
                    className="h-1.5 w-1.5 rounded-full bg-emerald-400"
                  />
                ) : null}
                {updateReady ? (
                  <span
                    aria-label="App update available"
                    title={`Update available: v${updater.state.info?.version ?? ""}`}
                    className="h-1.5 w-1.5 rounded-full bg-brass"
                  />
                ) : null}
              </button>
            </nav>
          </div>

          <button
            type="button"
            onClick={() => setSearchOpen(true)}
            aria-label="Search"
            className="inline-flex items-center gap-2 text-[13px] font-medium text-ink-muted transition-colors duration-150 hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass rounded-[4px] px-2 py-1"
          >
            <Search size={16} aria-hidden="true" />
            <span className="hidden sm:inline">Search</span>
          </button>
        </div>
      </header>

      <main>
        {appError ? (
          <div className="mx-auto max-w-7xl px-6 pt-20 sm:px-10">
            <div
              role="alert"
              className="flex items-center justify-between gap-4 rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
            >
              <span>{appError}</span>
              <button
                type="button"
                aria-label="Dismiss error"
                onClick={() => setAppError(null)}
                className="text-red-200 hover:text-white"
              >
                <X size={15} aria-hidden="true" />
              </button>
            </div>
          </div>
        ) : null}

        {showUpdateBanner && updater.state.info ? (
          <div className="mx-auto max-w-7xl px-6 pt-20 sm:px-10">
            <div
              role="status"
              className="flex flex-wrap items-center justify-between gap-3 rounded-[4px] border border-brass/30 bg-brass/10 px-4 py-2.5 text-[13px] text-ink"
            >
              <div className="flex min-w-0 items-center gap-2.5">
                {updater.state.status === "ready-to-restart" ? (
                  <RotateCcw size={15} className="shrink-0 text-brass" aria-hidden="true" />
                ) : (
                  <Download size={15} className="shrink-0 text-brass" aria-hidden="true" />
                )}
                <span className="truncate">
                  {updater.state.status === "ready-to-restart"
                    ? `Streambert-RS v${updater.state.info.version} is ready. Restart to finish updating.`
                    : updater.state.status === "downloading"
                      ? `Downloading Streambert-RS v${updater.state.info.version}${
                          updater.state.progress?.percent !== null &&
                          updater.state.progress?.percent !== undefined
                            ? ` (${updater.state.progress.percent}%)`
                            : "..."
                        }`
                      : updater.state.status === "installing"
                        ? `Installing Streambert-RS v${updater.state.info.version}...`
                        : `Update available: Streambert-RS v${updater.state.info.version}`}
                </span>
              </div>
              <div className="flex items-center gap-2">
                {updater.state.status === "available" ? (
                  <button
                    type="button"
                    onClick={() => void updater.installUpdate()}
                    className="rounded-[4px] bg-brass px-2.5 py-1 text-[12px] font-semibold text-void transition-opacity hover:opacity-90"
                  >
                    Update Now
                  </button>
                ) : null}
                {updater.state.status === "ready-to-restart" ? (
                  <button
                    type="button"
                    onClick={() => void updater.restartNow()}
                    className="rounded-[4px] bg-brass px-2.5 py-1 text-[12px] font-semibold text-void transition-opacity hover:opacity-90"
                  >
                    Restart Now
                  </button>
                ) : null}
                <button
                  type="button"
                  onClick={() => navigateTo("settings")}
                  className="rounded-[4px] border border-white/15 px-2.5 py-1 text-[12px] font-medium text-ink-muted transition-colors hover:text-ink"
                >
                  Details
                </button>
                <button
                  type="button"
                  aria-label="Dismiss update notification"
                  onClick={() => updater.dismissBanner()}
                  className="text-ink-muted hover:text-ink"
                >
                  <X size={15} aria-hidden="true" />
                </button>
              </div>
            </div>
          </div>
        ) : null}

        <ErrorBoundary
          variant="route"
          title="This view ran into a problem"
          description="An unexpected rendering error interrupted this page. You can return to Home, retry loading this view, or export diagnostic logs."
          resetLabel={route.page === "home" ? "Try Again" : "Back to Home"}
          retryLabel={route.page === "home" ? undefined : "Try Again"}
          resetKeys={[
            route.page,
            route.page === "detail"
              ? `${route.item.media_type ?? (route.item.title ? "movie" : "tv")}-${route.item.id}`
              : "",
          ]}
          onReset={route.page === "home" ? undefined : () => navigateTo("home")}
        >
          {route.page === "home" ? (
            <HomePage
              data={homeData}
              loading={homeLoading}
              continueWatching={continueWatching}
              checkingNewEpisodes={checkingNewEpisodes}
              newEpisodes={visibleNewEpisodes}
              onRefreshNewEpisodes={() => void runCheckNewEpisodes(true)}
              onDismissNewEpisode={handleDismissNewEpisode}
              onRemoveContinueWatching={handleRemoveContinueWatching}
              onOpenDetail={handleOpenDetail}
              onOpenExplore={() => setRoute({ page: "explore" })}
            />
          ) : null}

          <Suspense
            fallback={
              <div className="mx-auto max-w-7xl px-6 pt-28 pb-16 text-[14px] text-ink-muted">
                Loading view...
              </div>
            }
          >
            {route.page === "explore" ? <ExplorePage onOpenDetail={handleOpenDetail} /> : null}

            {route.page === "library" ? (
              <LibraryPage
                checkingNewEpisodes={checkingNewEpisodes}
                newEpisodes={visibleNewEpisodes}
                onRefreshNewEpisodes={() => void runCheckNewEpisodes(true)}
                onOpenDetail={handleOpenDetail}
              />
            ) : null}

            {route.page === "downloads" ? (
              <DownloadsPage
                managedSnapshot={downloadsMonitor.snapshot}
                managedLoading={downloadsMonitor.loading}
                managedError={downloadsMonitor.error}
                onRefreshSnapshot={downloadsMonitor.refresh}
                autoPlayJob={pendingOfflinePlayJob}
                onAutoPlayHandled={() => setPendingOfflinePlayJob(null)}
                onPlaybackClosed={refreshContinueWatching}
              />
            ) : null}

            {route.page === "detail" ? (
              <DetailPage
                key={`${route.item.media_type ?? (route.item.title ? "movie" : "tv")}-${route.item.id}`}
                item={route.item}
                onBack={() => {
                  refreshContinueWatching();
                  setRoute({ page: route.returnPage });
                }}
                onSelectMedia={handleOpenDetail}
                onDownloadQueued={refreshDownloadCount}
              />
            ) : null}

            {route.page === "settings" ? (
              <SettingsPage
                bootstrap={bootstrap}
                onBootstrapUpdated={(next) => {
                  const prev = bootstrapRef.current;
                  bootstrapRef.current = next;
                  setBootstrap(next);
                  if (!next.has_tmdb_token) {
                    setNewEpisodes([]);
                    setDismissedNewEpisodeIds([]);
                    notifiedEpisodeKeysRef.current.clear();
                  }
                  if (prev && next.tmdb_language !== prev.tmdb_language) {
                    void loadHome().catch(() => {});
                    if (next.has_tmdb_token) {
                      void runCheckNewEpisodes(false);
                    }
                  }
                }}
                onDohUpdated={handleDohUpdated}
                onOpenTokenModal={() => setShowTokenModal(true)}
                watchHistoryCount={continueWatching.length}
                onWatchHistoryCleared={() => setContinueWatching([])}
                onBackupRestored={() => {
                  refreshContinueWatching();
                  refreshDownloadCount();
                  if (bootstrapRef.current?.has_tmdb_token) {
                    void runCheckNewEpisodes(false);
                  }
                }}
                updater={updater}
                onOpenShortcuts={openShortcuts}
              />
            ) : null}
          </Suspense>
        </ErrorBoundary>
      </main>

      <TokenSetupModal
        open={showTokenModal}
        onSaveToken={handleSaveToken}
        onEnableDemoPreview={handleEnableDemoPreview}
        onClose={() => setShowTokenModal(false)}
      />

      <SearchModal
        open={searchOpen}
        onClose={() => setSearchOpen(false)}
        onSelectItem={handleOpenDetail}
      />

      <ShortcutsModal open={shortcutsOpen} onClose={closeShortcuts} />

      <NotificationToasts
        toasts={toasts}
        onDismiss={dismissToast}
        onPlayOffline={(job, toastId) => {
          dismissToast(toastId);
          setPendingOfflinePlayJob(job);
          navigateTo("downloads");
        }}
        onViewDownloads={(toastId) => {
          dismissToast(toastId);
          navigateTo("downloads");
        }}
      />

      <ActiveDownloadsCloseDialog
        open={closeConfirmOpen}
        activeCount={
          downloadsMonitor.snapshot ? activeDownloadCount : closeConfirmFallbackCount
        }
        busy={closeConfirmBusy}
        error={closeConfirmError}
        onKeepDownloading={() => {
          setCloseConfirmOpen(false);
          setCloseConfirmError(null);
        }}
        onMinimizeToBackground={() => {
          setCloseConfirmOpen(false);
          setCloseConfirmError(null);
          void minimizeMainWindow();
        }}
        onPauseAndQuit={() => {
          setCloseConfirmBusy(true);
          setCloseConfirmError(null);
          const effectiveCount = downloadsMonitor.snapshot
            ? activeDownloadCount
            : closeConfirmFallbackCount;
          void api
            .confirmAppExit(effectiveCount > 0)
            .catch((err) => {
              setCloseConfirmError(err instanceof Error ? err.message : String(err));
            })
            .finally(() => {
              setCloseConfirmBusy(false);
            });
        }}
      />
    </div>
  );
}

export default App;
