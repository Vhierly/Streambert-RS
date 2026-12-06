import { useCallback, useEffect, useState } from "react";
import { Compass, Film, Home, Search, Settings, Shield } from "lucide-react";
import { SearchModal } from "./components/SearchModal";
import { TokenSetupModal } from "./components/TokenSetupModal";
import { api, isDemoMode } from "./lib/ipc";
import { ExplorePage } from "./pages/ExplorePage";
import { HomePage } from "./pages/HomePage";
import type {
  BootstrapStatus,
  HomeTrendingResponse,
  MediaItem,
} from "./types/catalog";

type AppRoute =
  | { page: "home" }
  | { page: "explore" }
  | { page: "settings" }
  | { page: "detail"; item: MediaItem };

export function App() {
  const [route, setRoute] = useState<AppRoute>({ page: "home" });
  const [bootstrap, setBootstrap] = useState<BootstrapStatus | null>(null);
  const [homeData, setHomeData] = useState<HomeTrendingResponse | null>(null);
  const [homeLoading, setHomeLoading] = useState(true);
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
      const [boot, trending] = await Promise.all([
        api.bootstrap(),
        api.fetchHomeTrending().catch(() => null),
      ]);
      if (!active) {
        return;
      }
      setBootstrap(boot);
      if (trending) {
        setHomeData(trending);
      }
      setHomeLoading(false);
      if (!boot.has_tmdb_token) {
        setShowTokenModal(true);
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
    setShowTokenModal(false);
    await loadHome();
  }

  function handleEnableDemoPreview() {
    setDemoPreviewActive(true);
    setShowTokenModal(false);
    if (!homeData) {
      void loadHome();
    }
  }

  function handleOpenDetail(item: MediaItem) {
    setSearchOpen(false);
    setRoute({ page: "detail", item });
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
            <section className="panel" aria-label="Media detail">
              <div
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  gap: "12px",
                }}
              >
                <h1 style={{ margin: 0, fontSize: "1.5rem" }}>
                  {route.item.title ?? route.item.name ?? "Untitled"}
                </h1>
                <button
                  type="button"
                  className="btn"
                  onClick={() => setRoute({ page: "home" })}
                >
                  Back
                </button>
              </div>
              <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
                <span className="badge">
                  {route.item.media_type ?? "media"}
                </span>
                {route.item.is_anime ? (
                  <span className="badge badge-crimson">Anime</span>
                ) : null}
                {typeof route.item.vote_average === "number" &&
                route.item.vote_average > 0 ? (
                  <span className="badge badge-gold">
                    ★ {route.item.vote_average.toFixed(1)}
                  </span>
                ) : null}
              </div>
              {route.item.overview ? (
                <p style={{ margin: 0, color: "var(--text-muted)" }}>
                  {route.item.overview}
                </p>
              ) : null}
            </section>
          ) : null}

          {route.page === "settings" ? (
            <section className="panel" aria-label="Settings">
              <h1 style={{ margin: 0, fontSize: "1.4rem" }}>Settings</h1>
              <p style={{ margin: 0, color: "var(--text-muted)" }}>
                TMDB Token:{" "}
                {bootstrap?.has_tmdb_token ? "Configured" : "Not configured"} ·
                Language: {bootstrap?.tmdb_language ?? "en-US"} · DoH:{" "}
                {dohEnabled ? `Enabled (${bootstrap?.doh.provider})` : "Off"}
              </p>
              <div>
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => setShowTokenModal(true)}
                >
                  Configure TMDB Token
                </button>
              </div>
            </section>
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
