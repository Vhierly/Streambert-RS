import { useCallback, useEffect, useState } from "react";
import { Compass, Film, Home, Search, Settings, Shield } from "lucide-react";
import { SearchModal } from "./components/SearchModal";
import { TokenSetupModal } from "./components/TokenSetupModal";
import { api, isDemoMode } from "./lib/ipc";
import { DetailPage } from "./pages/DetailPage";
import { ExplorePage } from "./pages/ExplorePage";
import { HomePage } from "./pages/HomePage";
import { SettingsPage } from "./pages/SettingsPage";
import type {
  BootstrapStatus,
  HomeTrendingResponse,
  MediaItem,
} from "./types/catalog";

type AppRoute =
  | { page: "home" }
  | { page: "explore" }
  | { page: "settings" }
  | { page: "detail"; item: MediaItem; returnPage: "home" | "explore" };

export function App() {
  const [route, setRoute] = useState<AppRoute>({ page: "home" });
  const [bootstrap, setBootstrap] = useState<BootstrapStatus | null>(null);
  const [homeData, setHomeData] = useState<HomeTrendingResponse | null>(null);
  const [homeLoading, setHomeLoading] = useState(true);
  const [appError, setAppError] = useState<string | null>(null);
  const [showTokenModal, setShowTokenModal] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [demoPreviewActive, setDemoPreviewActive] = useState(false);

  const loadHome = useCallback(async () => {
    setHomeLoading(true);
    try {
      const trending = await api.fetchHomeTrending();
      setHomeData(trending);
    } finally {
      setHomeLoading(false);
    }
  }, []);

  useEffect(() => {
    let active = true;
    async function init() {
      try {
        const [boot, trending] = await Promise.all([
          api.bootstrap(),
          api.fetchHomeTrending().catch(() => null),
        ]);
        if (!active) {
          return;
        }
        setAppError(null);
        setBootstrap(boot);
        if (trending) {
          setHomeData(trending);
        }
        if (!boot.has_tmdb_token) {
          setShowTokenModal(true);
        }
      } catch (err) {
        if (!active) {
          return;
        }
        setAppError(
          err instanceof Error
            ? err.message
            : "Failed to initialize Streambert-RS.",
        );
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
  }, []);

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
    setDemoPreviewActive(false);
    setAppError(null);
    setShowTokenModal(false);
    void loadHome().catch((err) => {
      setAppError(
        err instanceof Error ? err.message : "Failed to load catalog.",
      );
    });
  }

  function handleEnableDemoPreview() {
    setDemoPreviewActive(true);
    setShowTokenModal(false);
    if (!homeData) {
      void loadHome().catch((err) => {
        setAppError(
          err instanceof Error ? err.message : "Failed to load demo catalog.",
        );
      });
    }
  }

  function handleOpenDetail(item: MediaItem) {
    setSearchOpen(false);
    setRoute((prev) => ({
      page: "detail",
      item,
      returnPage:
        prev.page === "explore"
          ? "explore"
          : prev.page === "detail"
            ? prev.returnPage
            : "home",
    }));
  }

  const dohEnabled = bootstrap?.doh.enabled ?? false;
  const pageTitle =
    route.page === "home"
      ? "Home"
      : route.page === "explore"
        ? "Explore"
        : route.page === "settings"
          ? "Settings"
          : (route.item.title ?? route.item.name ?? "Detail");

  return (
    <div className="app-shell">
      <aside className="app-sidebar">
        <div className="app-brand">
          <span className="app-brand-mark" aria-hidden="true">
            <Film size={16} />
          </span>
          <span>Streambert-RS</span>
        </div>

        <nav className="app-nav-list" aria-label="Main navigation">
          <button
            type="button"
            className={`app-nav-item ${route.page === "home" ? "is-active" : ""}`}
            onClick={() => setRoute({ page: "home" })}
          >
            <Home size={18} aria-hidden="true" />
            <span>Home</span>
          </button>

          <button
            type="button"
            className={`app-nav-item ${route.page === "explore" ? "is-active" : ""}`}
            onClick={() => setRoute({ page: "explore" })}
          >
            <Compass size={18} aria-hidden="true" />
            <span style={{ flex: 1 }}>Explore</span>
            <span className="badge" style={{ fontSize: "0.7rem" }}>
              Ctrl+E
            </span>
          </button>

          <button
            type="button"
            className={`app-nav-item ${route.page === "settings" ? "is-active" : ""}`}
            onClick={() => setRoute({ page: "settings" })}
          >
            <Settings size={18} aria-hidden="true" />
            <span>Settings</span>
          </button>
        </nav>
      </aside>

      <div className="app-main">
        <header className="app-topbar">
          <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
            <strong style={{ fontSize: "1rem" }}>{pageTitle}</strong>
            {isDemoMode() || demoPreviewActive ? (
              <span className="badge badge-gold">Demo Mode</span>
            ) : null}
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
            <span
              className={`badge ${dohEnabled ? "badge-emerald" : ""}`}
              title={
                dohEnabled
                  ? `DNS-over-HTTPS active (${bootstrap?.doh.provider})`
                  : "DNS-over-HTTPS disabled"
              }
            >
              <Shield size={13} aria-hidden="true" />
              {dohEnabled ? "DoH Active" : "DoH Off"}
            </span>

            {!bootstrap?.has_tmdb_token ? (
              <button
                type="button"
                className="btn"
                onClick={() => setShowTokenModal(true)}
              >
                Set TMDB Token
              </button>
            ) : null}

            <button
              type="button"
              className="btn"
              onClick={() => setSearchOpen(true)}
            >
              <Search size={15} aria-hidden="true" />
              <span>Search</span>
              <span className="badge" style={{ fontSize: "0.7rem" }}>
                Ctrl+F
              </span>
            </button>
          </div>
        </header>

        <main className="app-content">
          {appError ? (
            <div
              className="panel"
              role="alert"
              style={{
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "space-between",
                borderColor: "rgba(229, 9, 20, 0.45)",
              }}
            >
              <span style={{ color: "#ff6b73" }}>{appError}</span>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => setAppError(null)}
              >
                Dismiss
              </button>
            </div>
          ) : null}

          {route.page === "home" ? (
            <HomePage
              data={homeData}
              loading={homeLoading}
              onOpenDetail={handleOpenDetail}
              onOpenExplore={() => setRoute({ page: "explore" })}
            />
          ) : null}

          {route.page === "explore" ? (
            <ExplorePage onOpenDetail={handleOpenDetail} />
          ) : null}

          {route.page === "detail" ? (
            <DetailPage
              item={route.item}
              onBack={() => setRoute({ page: route.returnPage })}
              onSelectMedia={handleOpenDetail}
            />
          ) : null}

          {route.page === "settings" ? (
            <SettingsPage
              bootstrap={bootstrap}
              onBootstrapUpdated={(next) => setBootstrap(next)}
              onDohUpdated={(nextDoh) =>
                setBootstrap((prev) =>
                  prev
                    ? { ...prev, doh: nextDoh }
                    : {
                        has_tmdb_token: false,
                        tmdb_language: "en-US",
                        doh: nextDoh,
                        app_version: "0.1.0",
                      },
                )
              }
              onOpenTokenModal={() => setShowTokenModal(true)}
            />
          ) : null}
        </main>
      </div>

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
