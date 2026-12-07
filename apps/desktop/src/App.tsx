import { useCallback, useEffect, useState } from "react";
import { Search, X } from "lucide-react";
import { SearchModal } from "@/components/SearchModal";
import { TokenSetupModal } from "@/components/TokenSetupModal";
import { api } from "@/lib/ipc";
import {
  GAMEPAD_EVENT_NAME,
  isGamepadEnabled,
  useGamepadNavigation,
} from "@/lib/gamepad";
import { DetailPage } from "@/pages/DetailPage";
import { DownloadsPage } from "@/pages/DownloadsPage";
import { ExplorePage } from "@/pages/ExplorePage";
import { HomePage } from "@/pages/HomePage";
import { LibraryPage } from "@/pages/LibraryPage";
import { SettingsPage } from "@/pages/SettingsPage";
import type {
  BootstrapStatus,
  DohSettings,
  HomeTrendingResponse,
  MediaItem,
  NewEpisodeAlert,
} from "@/types/catalog";
import type { WatchProgress } from "@/types/player";

type BasePage = "home" | "explore" | "library" | "downloads" | "settings";

type AppRoute =
  | { page: BasePage }
  | { page: "detail"; item: MediaItem; returnPage: BasePage };

export function App() {
  const [route, setRoute] = useState<AppRoute>({ page: "home" });
  const [bootstrap, setBootstrap] = useState<BootstrapStatus | null>(null);
  const [homeData, setHomeData] = useState<HomeTrendingResponse | null>(null);
  const [continueWatching, setContinueWatching] = useState<WatchProgress[]>([]);
  const [homeLoading, setHomeLoading] = useState(true);
  const [appError, setAppError] = useState<string | null>(null);
  const [showTokenModal, setShowTokenModal] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  const [activeDownloadCount, setActiveDownloadCount] = useState(0);
  const [gamepadEnabled, setGamepadEnabled] = useState<boolean>(() => isGamepadEnabled());
  const [checkingNewEpisodes, setCheckingNewEpisodes] = useState(false);
  const [newEpisodes, setNewEpisodes] = useState<NewEpisodeAlert[]>([]);
  const [dismissedNewEpisodeIds, setDismissedNewEpisodeIds] = useState<number[]>([]);

  const runCheckNewEpisodes = useCallback(async (force = false) => {
    setCheckingNewEpisodes(true);
    try {
      const alerts = await api.checkNewEpisodes(force);
      setNewEpisodes(alerts);
      if (force) {
        setDismissedNewEpisodeIds([]);
      }
    } catch {
      // Keep episode checks non-blocking on transient network issues.
    } finally {
      setCheckingNewEpisodes(false);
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
    let active = true;
    async function init() {
      try {
        const [boot, trending, history, dlSnap] = await Promise.all([
          api.bootstrap(),
          api.fetchHomeTrending().catch(() => null),
          api.listWatchProgress().catch(() => []),
          api.getDownloadsSnapshot().catch(() => null),
        ]);
        if (!active) {
          return;
        }
        setBootstrap(boot);
        if (trending) {
          setHomeData(trending);
        }
        setContinueWatching(history);
        if (dlSnap) {
          setActiveDownloadCount(
            dlSnap.jobs.filter((j) => j.status === "queued" || j.status === "downloading").length,
          );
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

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") {
        event.preventDefault();
        setSearchOpen(true);
        return;
      }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "e") {
        event.preventDefault();
        setSearchOpen(false);
        setRoute({ page: "explore" });
        return;
      }
      if (event.key === "Escape") {
        if (searchOpen) {
          setSearchOpen(false);
        } else if (showTokenModal) {
          setShowTokenModal(false);
        }
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [searchOpen, showTokenModal]);

  async function handleSaveToken(token: string) {
    const updated = await api.setTmdbToken(token);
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
    setShowTokenModal(false);
    if (!homeData) {
      void loadHome().catch((err) => {
        setAppError(err instanceof Error ? err.message : String(err));
      });
    }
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
    void api
      .listWatchProgress()
      .then((list) => setContinueWatching(list))
      .catch(() => {});
  }, []);

  function handleRemoveContinueWatching(key: string) {
    void api
      .removeWatchProgress(key)
      .then((list) => setContinueWatching(list))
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
    const order: BasePage[] = ["home", "explore", "library", "downloads", "settings"];
    setSearchOpen(false);
    setRoute((prev) => {
      const current = prev.page === "detail" ? prev.returnPage : prev.page;
      const idx = order.indexOf(current);
      const nextIdx = (idx + delta + order.length) % order.length;
      return { page: order[nextIdx] };
    });
  }, []);

  const handleGamepadBack = useCallback(() => {
    if (searchOpen) {
      setSearchOpen(false);
      return;
    }
    if (showTokenModal) {
      setShowTokenModal(false);
      return;
    }
    setRoute((prev) =>
      prev.page === "detail" ? { page: prev.returnPage } : prev,
    );
  }, [searchOpen, showTokenModal]);

  const handleGamepadSearch = useCallback(() => {
    setSearchOpen(true);
  }, []);

  useGamepadNavigation({
    enabled: gamepadEnabled,
    onCycleTab: handleCycleTab,
    onBack: handleGamepadBack,
    onOpenSearch: handleGamepadSearch,
  });

  const dohEnabled = bootstrap?.doh.enabled ?? false;
  const isHeroRoute = route.page === "home" || (route.page === "detail" && route.item.media_type !== "person");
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
              onClick={() => setRoute({ page: "home" })}
              className="shrink-0 font-display text-[20px] font-bold tracking-tight text-ink transition-colors duration-150 hover:text-brass focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass rounded-[4px]"
            >
              Streambert
            </button>

            <nav aria-label="Main navigation" className="flex items-center gap-3.5 sm:gap-6">
              <button
                type="button"
                aria-current={route.page === "home" ? "page" : undefined}
                onClick={() => setRoute({ page: "home" })}
                className={`text-[13px] font-medium transition-colors duration-150 ${
                  route.page === "home" ? "text-ink" : "text-ink-muted hover:text-ink"
                }`}
              >
                Home
              </button>
              <button
                type="button"
                aria-current={route.page === "explore" ? "page" : undefined}
                onClick={() => setRoute({ page: "explore" })}
                className={`text-[13px] font-medium transition-colors duration-150 ${
                  route.page === "explore" ? "text-ink" : "text-ink-muted hover:text-ink"
                }`}
              >
                Explore
              </button>
              <button
                type="button"
                aria-current={route.page === "library" ? "page" : undefined}
                onClick={() => setRoute({ page: "library" })}
                className={`text-[13px] font-medium transition-colors duration-150 ${
                  route.page === "library" ? "text-ink" : "text-ink-muted hover:text-ink"
                }`}
              >
                Library
              </button>
              <button
                type="button"
                aria-current={route.page === "downloads" ? "page" : undefined}
                onClick={() => setRoute({ page: "downloads" })}
                className={`inline-flex items-center gap-1.5 text-[13px] font-medium transition-colors duration-150 ${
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
                onClick={() => setRoute({ page: "settings" })}
                className={`inline-flex items-center gap-1.5 text-[13px] font-medium transition-colors duration-150 ${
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

        {route.page === "explore" ? <ExplorePage onOpenDetail={handleOpenDetail} /> : null}

        {route.page === "library" ? (
          <LibraryPage
            checkingNewEpisodes={checkingNewEpisodes}
            newEpisodes={visibleNewEpisodes}
            onRefreshNewEpisodes={() => void runCheckNewEpisodes(true)}
          />
        ) : null}

        {route.page === "downloads" ? (
          <DownloadsPage onQueueChanged={setActiveDownloadCount} />
        ) : null}

        {route.page === "detail" ? (
          <DetailPage
            item={route.item}
            onBack={() => {
              refreshContinueWatching();
              setRoute({ page: route.returnPage });
            }}
            onSelectMedia={handleOpenDetail}
          />
        ) : null}

        {route.page === "settings" ? (
          <SettingsPage
            bootstrap={bootstrap}
            onBootstrapUpdated={(next) => setBootstrap(next)}
            onDohUpdated={handleDohUpdated}
            onOpenTokenModal={() => setShowTokenModal(true)}
            watchHistoryCount={continueWatching.length}
            onWatchHistoryCleared={() => setContinueWatching([])}
          />
        ) : null}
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
    </div>
  );
}

export default App;
