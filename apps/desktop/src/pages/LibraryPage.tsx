import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  BarChart3,
  Calendar,
  Cloud,
  FolderPlus,
  Library,
  Plus,
  RefreshCw,
  Search,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { api, isTauriRuntime } from "@/lib/ipc";
import {
  filterAndSortLibraryEntries,
  type LibraryMediaFilter,
  type LibrarySortOption,
} from "@/lib/listFilters";
import type { MediaItem, NewEpisodeAlert } from "@/types/catalog";
import type {
  AiringCalendarItem,
  CustomCollection,
  ImportFormat,
  ImportSummary,
  LibraryEntry,
  LibraryStats,
  LibraryStatus,
  ScrobbleSettings,
  SyncProvider,
  SyncProviderStatus,
} from "@/types/library";

type LibraryTab = "shelf" | "collections" | "calendar" | "stats" | "sync";

interface OAuthCompletedEvent {
  provider: SyncProvider;
  ok: boolean;
  error: string | null;
}

const STATUS_OPTIONS: Array<{ value: LibraryStatus; label: string }> = [
  { value: "watching", label: "Watching" },
  { value: "plan_to_watch", label: "Plan to Watch" },
  { value: "completed", label: "Completed" },
  { value: "on_hold", label: "On Hold" },
  { value: "dropped", label: "Dropped" },
];

interface LibraryPageProps {
  checkingNewEpisodes?: boolean;
  newEpisodes?: NewEpisodeAlert[];
  onRefreshNewEpisodes?: () => void;
  onOpenDetail?: (item: MediaItem) => void;
}

export function LibraryPage({
  checkingNewEpisodes = false,
  newEpisodes = [],
  onRefreshNewEpisodes,
  onOpenDetail,
}: LibraryPageProps = {}) {
  const [tab, setTab] = useState<LibraryTab>("shelf");
  const [statusFilter, setStatusFilter] = useState<LibraryStatus | "all">("all");
  const [searchQuery, setSearchQuery] = useState("");
  const [mediaTypeFilter, setMediaTypeFilter] = useState<LibraryMediaFilter>("all");
  const [sortBy, setSortBy] = useState<LibrarySortOption>("updated");
  const [entries, setEntries] = useState<LibraryEntry[]>([]);
  const [collections, setCollections] = useState<CustomCollection[]>([]);
  const [calendar, setCalendar] = useState<AiringCalendarItem[]>([]);
  const [stats, setStats] = useState<LibraryStats | null>(null);
  const [syncStatuses, setSyncStatuses] = useState<SyncProviderStatus[]>([]);
  const [scrobbleSettings, setScrobbleSettings] = useState<ScrobbleSettings>({
    completion_threshold_pct: 85,
    auto_update_library: true,
    auto_scrobble_anilist: false,
    auto_scrobble_trakt: false,
  });
  const [scrobbleBusy, setScrobbleBusy] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [newColName, setNewColName] = useState("");
  const [newColDesc, setNewColDesc] = useState("");

  const [importFormat, setImportFormat] = useState<ImportFormat>("imdb_csv");
  const [importPayload, setImportPayload] = useState("");
  const [importing, setImporting] = useState(false);
  const [importSummary, setImportSummary] = useState<ImportSummary | null>(null);

  const [clientIds, setClientIds] = useState<Record<SyncProvider, string>>({
    anilist: "",
    trakt: "",
  });
  const [clientSecrets, setClientSecrets] = useState<Record<SyncProvider, string>>({
    anilist: "",
    trakt: "",
  });
  const [authUrlNotice, setAuthUrlNotice] = useState<string | null>(null);
  const [syncNotice, setSyncNotice] = useState<string | null>(null);
  const [busyProvider, setBusyProvider] = useState<SyncProvider | null>(null);
  const [pendingOAuthProvider, setPendingOAuthProvider] = useState<SyncProvider | null>(null);
  const [oauthCodes, setOauthCodes] = useState<Record<SyncProvider, string>>({
    anilist: "",
    trakt: "",
  });
  const loadSeqRef = useRef(0);
  const mountedRef = useRef(true);
  const entriesRef = useRef<LibraryEntry[]>([]);
  const confirmedEntriesRef = useRef<LibraryEntry[]>([]);
  const entryChainsRef = useRef<Map<string, Promise<void>>>(new Map());
  const [busyEntryIds, setBusyEntryIds] = useState<Set<string>>(() => new Set());

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadAll = useCallback(async (preserveError = false) => {
    const seq = ++loadSeqRef.current;
    try {
      const [allEntries, allCols, calItems, libStats, statuses, loadedScrobble] = await Promise.all([
        api.listLibraryEntries(null),
        api.listCustomCollections(),
        api.getAiringCalendar(),
        api.getLibraryStats(),
        api.getSyncStatuses(),
        api.getScrobbleSettings().catch(() => null),
      ]);
      if (!mountedRef.current || seq !== loadSeqRef.current) {
        return;
      }
      entriesRef.current = allEntries;
      confirmedEntriesRef.current = allEntries;
      setEntries(allEntries);
      setCollections(allCols);
      setCalendar(calItems);
      setStats(libStats);
      setSyncStatuses(statuses);
      if (loadedScrobble) {
        setScrobbleSettings(loadedScrobble);
      }
      setClientIds((prev) => {
        let changed = false;
        const next = { ...prev };
        for (const st of statuses) {
          const stored = st.client_id?.trim();
          if (stored && !prev[st.provider].trim()) {
            next[st.provider] = stored;
            changed = true;
          }
        }
        return changed ? next : prev;
      });
      if (!preserveError) {
        setError(null);
      }
      setPendingOAuthProvider((prev) =>
        prev && statuses.find((s) => s.provider === prev)?.connected ? null : prev,
      );
    } catch (err) {
      if (mountedRef.current && seq === loadSeqRef.current) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (mountedRef.current && seq === loadSeqRef.current) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }
    let active = true;
    let unlisten: UnlistenFn | null = null;
    let unlistenScrobble: UnlistenFn | null = null;
    void listen<OAuthCompletedEvent>("oauth://completed", (event) => {
      if (!active || !mountedRef.current) {
        return;
      }
      const payload = event.payload;
      setPendingOAuthProvider((prev) => (prev === payload.provider ? null : prev));
      if (payload.ok) {
        setAuthUrlNotice(null);
        setSyncNotice(`Connected ${payload.provider}. Ready to sync.`);
        void loadAll();
      } else if (payload.error) {
        setError(payload.error);
      }
    })
      .then((fn) => {
        if (!active) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});

    void Promise.resolve(
      listen("library://scrobble-updated", () => {
        if (!active || !mountedRef.current) {
          return;
        }
        void loadAll();
      }),
    )
      .then((fn) => {
        if (typeof fn !== "function") {
          return;
        }
        if (!active) {
          fn();
        } else {
          unlistenScrobble = fn;
        }
      })
      .catch(() => {});

    return () => {
      active = false;
      if (unlisten) {
        unlisten();
      }
      if (unlistenScrobble) {
        unlistenScrobble();
      }
    };
  }, [loadAll]);

  useEffect(() => {
    if (!pendingOAuthProvider) {
      return;
    }
    let active = true;
    const pollMs = isTauriRuntime() ? 10_000 : 2000;
    const timer = window.setInterval(() => {
      void api
        .getSyncStatuses()
        .then((statuses) => {
          if (!active || !mountedRef.current) {
            return;
          }
          setSyncStatuses(statuses);
          const connectedNow = statuses.find(
            (s) => s.provider === pendingOAuthProvider,
          )?.connected;
          if (connectedNow) {
            setPendingOAuthProvider(null);
            setAuthUrlNotice(null);
            setSyncNotice(`Connected ${pendingOAuthProvider}. Ready to sync.`);
            void loadAll();
          }
        })
        .catch(() => {});
    }, pollMs);
    const timeout = window.setTimeout(() => {
      setPendingOAuthProvider(null);
    }, 180_000);
    return () => {
      active = false;
      window.clearInterval(timer);
      window.clearTimeout(timeout);
    };
  }, [pendingOAuthProvider, loadAll]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const filteredEntries = useMemo(
    () =>
      filterAndSortLibraryEntries(entries, {
        status: statusFilter,
        query: searchQuery,
        mediaType: mediaTypeFilter,
        sort: sortBy,
      }),
    [entries, statusFilter, searchQuery, mediaTypeFilter, sortBy],
  );

  const hasShelfSearchFilters =
    searchQuery.trim().length > 0 || mediaTypeFilter !== "all" || statusFilter !== "all";

  function clearShelfFilters() {
    setSearchQuery("");
    setMediaTypeFilter("all");
    setStatusFilter("all");
  }

  function patchLocalEntry(id: string, patch: Partial<LibraryEntry>) {
    const next = entriesRef.current.map((item) =>
      item.id === id ? { ...item, ...patch } : item,
    );
    entriesRef.current = next;
    setEntries(next);
  }

  function updateBusyEntry(id: string, busy: boolean) {
    setBusyEntryIds((prev) => {
      const next = new Set(prev);
      if (busy) {
        next.add(id);
      } else {
        next.delete(id);
      }
      return next;
    });
  }

  function enqueueEntryUpdate(
    entry: LibraryEntry,
    patch: { status?: LibraryStatus; episodes_watched?: number; rating?: number | null },
    optimisticPatch: Partial<LibraryEntry>,
  ) {
    const id = entry.id;
    setError(null);
    setBusyEntryIds((prev) => new Set(prev).add(id));
    patchLocalEntry(id, optimisticPatch);

    const previous = entryChainsRef.current.get(id) ?? Promise.resolve();
    const queued = previous.then(async () => {
      const base = confirmedEntriesRef.current.find((item) => item.id === id) ?? entry;
      const saved = await api.upsertLibraryEntry({
        id: base.id,
        media_kind: base.media_kind,
        tmdb_id: base.tmdb_id,
        external_id: base.external_id,
        title: base.title,
        poster_path: base.poster_path,
        backdrop_path: base.backdrop_path,
        status: patch.status ?? base.status,
        rating: patch.rating !== undefined ? patch.rating : base.rating,
        episodes_watched: patch.episodes_watched ?? base.episodes_watched,
        total_episodes: base.total_episodes,
        runtime_mins: base.runtime_mins,
        genres: base.genres,
        next_air_date: base.next_air_date,
        notes: base.notes,
        source: base.source,
      });
      const confirmed = confirmedEntriesRef.current;
      confirmedEntriesRef.current = confirmed.some((item) => item.id === id)
        ? confirmed.map((item) => (item.id === id ? saved : item))
        : [...confirmed, saved];
    });

    const guarded = queued.catch((err) => {
      if (mountedRef.current) {
        setError(err instanceof Error ? err.message : String(err));
      }
    });
    entryChainsRef.current.set(id, guarded);
    void guarded.finally(() => {
      if (entryChainsRef.current.get(id) !== guarded) {
        return;
      }
      entryChainsRef.current.delete(id);
      if (!mountedRef.current) {
        return;
      }
      updateBusyEntry(id, false);
      void loadAll(true);
    });
    return guarded;
  }

  function handleUpdateEntry(
    entry: LibraryEntry,
    patch: { status?: LibraryStatus; episodes_watched?: number; rating?: number | null },
  ) {
    return enqueueEntryUpdate(entry, patch, {
      ...(patch.status !== undefined ? { status: patch.status } : {}),
      ...(patch.episodes_watched !== undefined
        ? { episodes_watched: patch.episodes_watched }
        : {}),
      ...(patch.rating !== undefined ? { rating: patch.rating } : {}),
    });
  }

  function handleIncrementEpisode(entry: LibraryEntry) {
    const current = entriesRef.current.find((item) => item.id === entry.id) ?? entry;
    const nextEp =
      current.total_episodes !== null && current.total_episodes > 0
        ? Math.min(current.total_episodes, current.episodes_watched + 1)
        : current.episodes_watched + 1;
    return enqueueEntryUpdate(entry, { episodes_watched: nextEp }, {
      episodes_watched: nextEp,
    });
  }

  async function handleDeleteEntry(id: string) {
    setError(null);
    updateBusyEntry(id, true);
    try {
      await api.deleteLibraryEntry(id);
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (mountedRef.current) {
        updateBusyEntry(id, false);
      }
    }
  }

  async function handleCreateCollection(event: React.FormEvent) {
    event.preventDefault();
    const name = newColName.trim();
    if (!name) {
      setError("Collection name cannot be empty.");
      return;
    }
    setError(null);
    try {
      await api.createCustomCollection(name, newColDesc.trim() || null);
      setNewColName("");
      setNewColDesc("");
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleImport(event: React.FormEvent) {
    event.preventDefault();
    if (!importPayload.trim()) {
      setError("Upload or paste CSV/XML export content first.");
      return;
    }
    setImporting(true);
    setError(null);
    try {
      const summary = await api.importLibraryFile(importFormat, importPayload);
      setImportSummary(summary);
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setImporting(false);
    }
  }

  async function handleImportFilePick(event: React.ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) {
      return;
    }
    try {
      const text = await file.text();
      setImportPayload(text);
      const lower = file.name.toLowerCase();
      if (lower.endsWith(".xml")) {
        setImportFormat("mal_xml");
      } else if (lower.endsWith(".csv") && importFormat === "mal_xml") {
        setImportFormat("imdb_csv");
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      event.target.value = "";
    }
  }

  async function handleStartOAuth(provider: SyncProvider) {
    const storedClientId =
      syncStatuses.find((s) => s.provider === provider)?.client_id?.trim() ?? "";
    const clientId = clientIds[provider].trim() || storedClientId;
    if (!clientId) {
      setError(`Enter your ${provider === "anilist" ? "AniList" : "Trakt"} OAuth Client ID first.`);
      return;
    }
    const clientSecret = clientSecrets[provider].trim();
    setBusyProvider(provider);
    setError(null);
    setAuthUrlNotice(null);
    try {
      const res = clientSecret
        ? await api.startOAuthPkce(provider, clientId, clientSecret)
        : await api.startOAuthPkce(provider, clientId);
      setClientSecrets((prev) => ({ ...prev, [provider]: "" }));
      setAuthUrlNotice(
        `OAuth PKCE ready for ${provider}. Redirect URL: ${res.redirect_uri}. Authorize URL: ${res.authorize_url}`,
      );
      if (typeof window !== "undefined" && res.authorize_url.startsWith("https://")) {
        window.open?.(res.authorize_url, "_blank", "noopener,noreferrer");
      }
      setPendingOAuthProvider(provider);
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyProvider(null);
    }
  }

  async function handleCompleteOAuthCode(provider: SyncProvider) {
    const code = oauthCodes[provider].trim();
    if (!code) {
      setError(`Paste the authorization code returned by ${provider === "anilist" ? "AniList" : "Trakt"}.`);
      return;
    }
    setBusyProvider(provider);
    setError(null);
    try {
      await api.completeOAuthCode(provider, code);
      setOauthCodes((prev) => ({ ...prev, [provider]: "" }));
      setPendingOAuthProvider(null);
      setAuthUrlNotice(null);
      setSyncNotice(`Connected ${provider}. Ready to sync.`);
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyProvider(null);
    }
  }

  async function handleSyncProvider(provider: SyncProvider) {
    const storedClientId =
      syncStatuses.find((s) => s.provider === provider)?.client_id?.trim() ?? "";
    const clientId = clientIds[provider].trim() || storedClientId;
    if (!clientId) {
      setError(
        `Enter your ${provider === "anilist" ? "AniList" : "Trakt"} OAuth Client ID first.`,
      );
      return;
    }
    setBusyProvider(provider);
    setError(null);
    setSyncNotice(null);
    try {
      const res = await api.syncCloudProvider(provider, clientId);
      const pushedSuffix =
        (res.pushed ?? 0) > 0 || (res.push_failed ?? 0) > 0
          ? `, ${res.pushed ?? 0} pushed${(res.push_failed ?? 0) > 0 ? `, ${res.push_failed} still queued` : ""}`
          : "";
      setSyncNotice(
        `Synced ${provider}: ${res.imported} imported, ${res.updated} updated${pushedSuffix}.`,
      );
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyProvider(null);
    }
  }

  async function handleUpdateScrobble(patch: Partial<ScrobbleSettings>, noticeText?: string) {
    setScrobbleBusy(true);
    setError(null);
    try {
      const next = await api.updateScrobbleSettings({
        ...scrobbleSettings,
        ...patch,
      });
      setScrobbleSettings(next);
      if (noticeText) {
        setSyncNotice(noticeText);
      }
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setScrobbleBusy(false);
    }
  }

  async function handleFlushQueued(provider: SyncProvider) {
    setBusyProvider(provider);
    setError(null);
    setSyncNotice(null);
    try {
      const res = await api.flushScrobbleQueue(provider);
      setSyncNotice(
        `Flushed ${provider} queue: ${res.pushed} pushed, ${res.remaining} remaining.`,
      );
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyProvider(null);
    }
  }

  async function handleDisconnect(provider: SyncProvider) {
    setBusyProvider(provider);
    setError(null);
    try {
      await api.disconnectCloudProvider(provider);
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyProvider(null);
    }
  }

  function formatExpiry(expiresAt: number | null | undefined): string | null {
    if (!expiresAt) return null;
    const diffSecs = expiresAt - Math.floor(Date.now() / 1000);
    if (diffSecs <= 0) return "Token expired";
    if (diffSecs >= 86400) {
      const days = Math.ceil(diffSecs / 86400);
      return `Expires in ${days} ${days === 1 ? "day" : "days"}`;
    }
    const hours = Math.max(1, Math.ceil(diffSecs / 3600));
    return `Expires in ${hours} ${hours === 1 ? "hour" : "hours"}`;
  }

  const inputClass =
    "h-9 w-full rounded-[4px] border border-white/15 bg-void px-3 text-[13px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none";

  return (
    <div className="mx-auto max-w-6xl px-6 pt-24 pb-20 sm:px-10">
      <div className="flex flex-wrap items-end justify-between gap-6 border-b border-white/[0.08] pb-6">
        <div>
          <h1 className="font-display text-[32px] font-bold tracking-tight text-ink">
            Library 2.0
          </h1>
          <p className="mt-1 text-[14px] text-ink-muted tabular-nums">
            {entries.length} titles • {collections.length} collections
            {stats ? ` • ${stats.estimated_watch_hours.toFixed(1)}h watched` : ""}
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {checkingNewEpisodes ? (
            <span
              role="status"
              className="inline-flex items-center gap-1.5 rounded-[4px] border border-brass/30 bg-surface px-2.5 py-1.5 text-[12px] font-medium text-ink"
            >
              <RefreshCw size={12} aria-hidden="true" className="animate-spin text-brass" />
              <span>Checking for new episodes…</span>
            </span>
          ) : onRefreshNewEpisodes ? (
            <button
              type="button"
              onClick={onRefreshNewEpisodes}
              className="inline-flex items-center gap-1.5 rounded-[4px] border border-white/10 bg-surface px-2.5 py-1.5 text-[12px] font-medium text-ink-muted transition-colors hover:border-white/25 hover:text-ink"
            >
              <RefreshCw size={12} aria-hidden="true" />
              <span>Check new episodes</span>
            </button>
          ) : null}
          {(
            [
              { id: "shelf", label: "Shelf", icon: Library },
              { id: "collections", label: "Collections", icon: FolderPlus },
              { id: "calendar", label: "Calendar", icon: Calendar },
              { id: "stats", label: "Stats", icon: BarChart3 },
              { id: "sync", label: "Import & Sync", icon: Cloud },
            ] as const
          ).map((item) => {
            const Icon = item.icon;
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => setTab(item.id)}
                className={`inline-flex items-center gap-1.5 rounded-[4px] px-3 py-1.5 text-[13px] font-medium transition-colors ${
                  active
                    ? "bg-brass text-void"
                    : "border border-white/10 bg-surface text-ink-muted hover:text-ink"
                }`}
              >
                <Icon size={14} aria-hidden="true" />
                <span>{item.label}</span>
              </button>
            );
          })}
        </div>
      </div>

      {error ? (
        <div
          role="alert"
          className="mt-4 rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-2.5 text-[13px] text-red-300"
        >
          {error}
        </div>
      ) : null}

      {loading ? (
        <p className="mt-8 text-[14px] text-ink-muted">Loading library...</p>
      ) : null}

      {!loading && tab === "shelf" ? (
        <section aria-label="Library shelf" className="mt-6 space-y-5">
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={() => setStatusFilter("all")}
              className={`rounded-[4px] px-3 py-1 text-[12px] font-medium ${
                statusFilter === "all"
                  ? "bg-brass text-void"
                  : "border border-white/10 bg-surface text-ink-muted hover:text-ink"
              }`}
            >
              All ({entries.length})
            </button>
            {STATUS_OPTIONS.map((opt) => {
              const count = entries.filter((e) => e.status === opt.value).length;
              return (
                <button
                  key={opt.value}
                  type="button"
                  onClick={() => setStatusFilter(opt.value)}
                  className={`rounded-[4px] px-3 py-1 text-[12px] font-medium tabular-nums ${
                    statusFilter === opt.value
                      ? "bg-brass text-void"
                      : "border border-white/10 bg-surface text-ink-muted hover:text-ink"
                  }`}
                >
                  {opt.label} ({count})
                </button>
              );
            })}
          </div>

          <div
            role="group"
            aria-label="Library search, media type, and sort"
            className="flex flex-wrap items-center gap-2"
          >
            <div className="relative min-w-[220px] flex-1 sm:max-w-xs">
              <Search
                size={14}
                aria-hidden="true"
                className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-ink-muted"
              />
              <input
                type="text"
                aria-label="Search library"
                placeholder="Search title or genre..."
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                className="h-8 w-full rounded-[4px] border border-white/15 bg-void pr-8 pl-8 text-[12px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
              />
              {searchQuery ? (
                <button
                  type="button"
                  aria-label="Clear library search"
                  onClick={() => setSearchQuery("")}
                  className="absolute top-1/2 right-2 -translate-y-1/2 text-ink-muted hover:text-ink"
                >
                  <X size={13} aria-hidden="true" />
                </button>
              ) : null}
            </div>

            <div
              role="group"
              aria-label="Media type filter"
              className="inline-flex rounded-[4px] border border-white/15 bg-surface p-0.5"
            >
              {(
                [
                  { value: "all", label: "All" },
                  { value: "Movie", label: "Movies" },
                  { value: "Tv", label: "Series" },
                ] as const
              ).map((opt) => {
                const selected = mediaTypeFilter === opt.value;
                return (
                  <button
                  key={opt.value}
                  type="button"
                  aria-label={opt.value === "all" ? "Media type All" : undefined}
                  aria-pressed={selected}
                  onClick={() => setMediaTypeFilter(opt.value)}
                    className={`rounded-[3px] px-2.5 py-1 text-[12px] font-medium transition-colors ${
                      selected
                        ? "bg-brass text-void"
                        : "text-ink-muted hover:text-ink"
                    }`}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>

            <select
              aria-label="Sort library"
              value={sortBy}
              onChange={(e) => setSortBy(e.target.value as LibrarySortOption)}
              className="h-8 rounded-[4px] border border-white/15 bg-surface px-2.5 text-[12px] text-ink focus:border-brass focus:outline-none"
            >
              <option value="updated">Recently Updated</option>
              <option value="title">Title A–Z</option>
              <option value="rating">Highest Rated</option>
              <option value="progress">Episodes Watched</option>
            </select>
          </div>

          {filteredEntries.length === 0 ? (
            entries.length > 0 && hasShelfSearchFilters ? (
              <div
                role="status"
                className="rounded-[4px] border border-white/[0.08] bg-surface/40 px-6 py-12 text-center"
              >
                <p className="font-display text-[16px] font-semibold text-ink">
                  No matching items
                </p>
                <p className="mt-1 text-[13px] text-ink-muted">
                  Try a different title or genre search, media type, or status filter.
                </p>
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  className="mt-3"
                  onClick={clearShelfFilters}
                >
                  Clear filters
                </Button>
              </div>
            ) : (
              <div className="rounded-[4px] border border-white/[0.08] bg-surface/40 px-6 py-12 text-center">
                <p className="font-display text-[16px] font-semibold text-ink">
                  No titles in this status yet
                </p>
                <p className="mt-1 text-[13px] text-ink-muted">
                  Add movies or series from any Detail page or import an export file.
                </p>
              </div>
            )
          ) : (
            <div className="divide-y divide-white/[0.08] border-y border-white/[0.08]">
              {filteredEntries.map((entry) => {
                const newAlert = entry.tmdb_id
                  ? newEpisodes.find((alert) => alert.tmdb_id === entry.tmdb_id)
                  : undefined;
                return (
                <div
                  key={entry.id}
                  data-library-row={entry.id}
                  className="flex flex-col gap-3 py-3.5 sm:flex-row sm:items-center sm:justify-between"
                >
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      {onOpenDetail && entry.tmdb_id ? (
                        <button
                          type="button"
                          onClick={() =>
                            onOpenDetail({
                              id: entry.tmdb_id!,
                              media_type: entry.media_kind === "Tv" ? "tv" : "movie",
                              title: entry.media_kind === "Movie" ? entry.title : undefined,
                              name: entry.media_kind === "Tv" ? entry.title : undefined,
                              poster_path: entry.poster_path,
                              backdrop_path: entry.backdrop_path,
                            })
                          }
                          className="truncate text-left font-display text-[15px] font-semibold text-ink transition-colors hover:text-brass focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass rounded-[2px]"
                        >
                          {entry.title}
                        </button>
                      ) : (
                        <span className="truncate font-display text-[15px] font-semibold text-ink">
                          {entry.title}
                        </span>
                      )}
                      {newAlert ? (
                        <span className="rounded-[4px] bg-brass px-1.5 py-0.5 text-[11px] font-bold text-void tabular-nums">
                          New S{newAlert.season_number} E{newAlert.episode_number}
                        </span>
                      ) : null}
                      <span className="rounded-[4px] border border-white/10 bg-surface px-1.5 py-0.5 text-[11px] uppercase text-ink-muted">
                        {entry.media_kind}
                      </span>
                      {entry.source !== "manual" ? (
                        <span className="rounded-[4px] border border-brass/30 bg-brass/10 px-1.5 py-0.5 text-[11px] text-brass">
                          {entry.source}
                        </span>
                      ) : null}
                    </div>
                    <div className="flex flex-wrap items-center gap-3 text-[12px] text-ink-muted tabular-nums">
                      <span>
                        {entry.media_kind === "Tv"
                          ? `Episodes: ${entry.episodes_watched}${
                              entry.total_episodes ? ` / ${entry.total_episodes}` : ""
                            }`
                          : entry.runtime_mins
                            ? `${entry.runtime_mins}m`
                            : "Movie"}
                      </span>
                      {entry.rating ? <span className="text-brass">Score: {entry.rating}/10</span> : null}
                      {entry.genres.length > 0 ? (
                        <span>{entry.genres.slice(0, 3).join(", ")}</span>
                      ) : null}
                    </div>
                  </div>

                  <div className="flex shrink-0 flex-wrap items-center gap-2">
                    <select
                      aria-label={`Status for ${entry.title}`}
                      value={entry.status}
                      disabled={busyEntryIds.has(entry.id)}
                      onChange={(e) =>
                        void handleUpdateEntry(entry, {
                          status: e.target.value as LibraryStatus,
                        })
                      }
                      className="h-8 rounded-[4px] border border-white/15 bg-surface px-2.5 text-[12px] text-ink focus:border-brass focus:outline-none"
                    >
                      {STATUS_OPTIONS.map((opt) => (
                        <option key={opt.value} value={opt.value}>
                          {opt.label}
                        </option>
                      ))}
                    </select>

                    <select
                      aria-label={`Rating for ${entry.title}`}
                      value={entry.rating ?? ""}
                      disabled={busyEntryIds.has(entry.id)}
                      onChange={(e) =>
                        void handleUpdateEntry(entry, {
                          rating: e.target.value ? Number(e.target.value) : null,
                        })
                      }
                      className="h-8 rounded-[4px] border border-white/15 bg-surface px-2 text-[12px] text-ink tabular-nums focus:border-brass focus:outline-none"
                    >
                      <option value="">No rating</option>
                      {[10, 9, 8, 7, 6, 5, 4, 3, 2, 1].map((n) => (
                        <option key={n} value={n}>
                          {n}/10
                        </option>
                      ))}
                    </select>

                    {entry.media_kind === "Tv" ? (
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        disabled={
                          entry.total_episodes !== null &&
                          entry.total_episodes > 0 &&
                          entry.episodes_watched >= entry.total_episodes
                        }
                        onClick={() => {
                          void handleIncrementEpisode(entry);
                        }}
                      >
                        <Plus size={12} aria-hidden="true" />
                        <span>+1 Ep</span>
                      </Button>
                    ) : null}

                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      aria-label={`Remove ${entry.title}`}
                      disabled={busyEntryIds.has(entry.id)}
                      onClick={() => void handleDeleteEntry(entry.id)}
                    >
                      <Trash2 size={13} aria-hidden="true" />
                    </Button>
                  </div>
                </div>
                );
              })}
            </div>
          )}
        </section>
      ) : null}

      {!loading && tab === "collections" ? (
        <section aria-label="Custom collections" className="mt-6 space-y-6">
          <form
            onSubmit={(e) => void handleCreateCollection(e)}
            className="grid gap-3 rounded-[4px] border border-white/10 bg-surface/60 p-4 sm:grid-cols-[220px_1fr_auto]"
          >
            <input
              type="text"
              aria-label="Collection name"
              placeholder="Collection name"
              value={newColName}
              onChange={(e) => setNewColName(e.target.value)}
              className={inputClass}
            />
            <input
              type="text"
              aria-label="Collection description"
              placeholder="Optional note or theme"
              value={newColDesc}
              onChange={(e) => setNewColDesc(e.target.value)}
              className={inputClass}
            />
            <Button type="submit" variant="primary" size="sm">
              <FolderPlus size={14} aria-hidden="true" />
              <span>Create Collection</span>
            </Button>
          </form>

          {collections.length === 0 ? (
            <p className="text-[14px] text-ink-muted">No custom collections created yet.</p>
          ) : (
            <div className="grid gap-4 md:grid-cols-2">
              {collections.map((col) => (
                <div
                  key={col.id}
                  data-collection-card={col.id}
                  className="flex flex-col justify-between gap-4 rounded-[4px] border border-white/10 bg-surface p-4"
                >
                  <div className="space-y-2">
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0 flex-1">
                        <h2 className="break-words font-display text-[17px] font-semibold text-ink">
                          {col.name}
                        </h2>
                        {col.description ? (
                          <p
                            title={col.description}
                            className="mt-1 line-clamp-3 break-words text-[12.5px] leading-relaxed text-ink-muted"
                          >
                            {col.description}
                          </p>
                        ) : null}
                      </div>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        aria-label="Delete Collection"
                        onClick={() =>
                          void api
                            .deleteCustomCollection(col.id)
                            .then(() => loadAll())
                            .catch((err) =>
                              setError(err instanceof Error ? err.message : String(err)),
                            )
                        }
                      >
                        <Trash2 size={14} aria-hidden="true" />
                      </Button>
                    </div>

                    <div className="flex flex-wrap gap-1.5 pt-1">
                      {col.entry_ids.length === 0 ? (
                        <span className="text-[12px] text-ink-muted">Empty collection</span>
                      ) : (
                        col.entry_ids.map((eid) => {
                          const found = entries.find((e) => e.id === eid);
                          return (
                            <span
                              key={eid}
                              className="inline-flex items-center gap-1.5 rounded-[4px] border border-white/15 bg-elevated px-2 py-0.5 text-[12px] text-ink"
                            >
                              <span>{found?.title ?? eid}</span>
                              <button
                                type="button"
                                aria-label={`Remove ${found?.title ?? eid} from ${col.name}`}
                                onClick={() =>
                                  void api
                                    .removeEntryFromCollection(col.id, eid)
                                    .then(() => loadAll())
                                    .catch((err) =>
                                      setError(err instanceof Error ? err.message : String(err)),
                                    )
                                }
                                className="text-ink-muted hover:text-ink"
                              >
                                ×
                              </button>
                            </span>
                          );
                        })
                      )}
                    </div>
                  </div>

                  <select
                    aria-label="Add entry to collection"
                    defaultValue=""
                    onChange={(e) => {
                      const entryId = e.target.value;
                      if (!entryId) {
                        return;
                      }
                      void api
                        .addEntryToCollection(col.id, entryId)
                        .then(() => loadAll())
                        .catch((err) =>
                          setError(err instanceof Error ? err.message : String(err)),
                        );
                      e.target.value = "";
                    }}
                    className="h-8 w-full rounded-[4px] border border-white/15 bg-void px-2.5 text-[12px] text-ink focus:border-brass focus:outline-none"
                  >
                    <option value="">+ Add library title...</option>
                    {entries
                      .filter((e) => !col.entry_ids.includes(e.id))
                      .map((e) => (
                        <option key={e.id} value={e.id}>
                          {e.title}
                        </option>
                      ))}
                  </select>
                </div>
              ))}
            </div>
          )}
        </section>
      ) : null}

      {!loading && tab === "calendar" ? (
        <section aria-label="Airing calendar" className="mt-6 space-y-4">
          <h2 className="font-display text-[20px] font-semibold text-ink">Upcoming Airings</h2>
          {calendar.length === 0 ? (
            <p className="text-[14px] text-ink-muted">
              No scheduled air dates found in your library entries.
            </p>
          ) : (
            <div className="divide-y divide-white/[0.08] border-y border-white/[0.08]">
              {calendar.map((item) => (
                <div
                  key={`${item.entry_id}-${item.air_date}`}
                  className="flex flex-wrap items-center justify-between gap-4 py-3.5"
                >
                  <div className="flex items-center gap-4">
                    <span className="rounded-[4px] border border-brass/40 bg-brass/10 px-2.5 py-1 text-[12px] font-semibold text-brass tabular-nums">
                      {item.air_date}
                    </span>
                    <div>
                      <p className="font-display text-[15px] font-semibold text-ink">
                        {item.title}
                      </p>
                      <p className="text-[12px] text-ink-muted tabular-nums">
                        Episodes {item.episodes_watched}
                        {item.total_episodes ? ` / ${item.total_episodes}` : ""}
                      </p>
                    </div>
                  </div>
                  <span className="rounded-[4px] border border-white/15 bg-surface px-2 py-0.5 text-[11px] capitalize text-ink-muted">
                    {item.status.replace(/_/g, " ")}
                  </span>
                </div>
              ))}
            </div>
          )}
        </section>
      ) : null}

      {!loading && tab === "stats" && stats ? (
        <section aria-label="Watch statistics" className="mt-6 space-y-6">
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
            <div className="rounded-[4px] border border-white/10 bg-surface p-4">
              <p className="text-[12px] text-ink-muted">Estimated Watch Hours</p>
              <p className="mt-1 font-display text-[28px] font-bold text-brass tabular-nums">
                {stats.estimated_watch_hours.toFixed(1)}h
              </p>
            </div>
            <div className="rounded-[4px] border border-white/10 bg-surface p-4">
              <p className="text-[12px] text-ink-muted">Episodes Watched</p>
              <p className="mt-1 font-display text-[28px] font-bold text-ink tabular-nums">
                {stats.total_episodes_watched}
              </p>
            </div>
            <div className="rounded-[4px] border border-white/10 bg-surface p-4">
              <p className="text-[12px] text-ink-muted">Movies / Series</p>
              <p className="mt-1 font-display text-[28px] font-bold text-ink tabular-nums">
                {stats.movies_count} / {stats.tv_count}
              </p>
            </div>
            <div className="rounded-[4px] border border-white/10 bg-surface p-4">
              <p className="text-[12px] text-ink-muted">Average Score</p>
              <p className="mt-1 font-display text-[28px] font-bold text-ink tabular-nums">
                {stats.average_rating !== null ? `${stats.average_rating}/10` : "N/A"}
              </p>
            </div>
          </div>

          <div className="grid gap-6 md:grid-cols-2">
            <div className="rounded-[4px] border border-white/10 bg-surface p-5 space-y-3">
              <h2 className="font-display text-[16px] font-semibold text-ink">
                Status Breakdown
              </h2>
              {STATUS_OPTIONS.map((opt) => {
                const count = stats.status_counts[opt.value];
                const pct =
                  stats.total_entries > 0
                    ? Math.round((count / stats.total_entries) * 100)
                    : 0;
                return (
                  <div key={opt.value} className="space-y-1">
                    <div className="flex justify-between text-[12px] tabular-nums">
                      <span className="text-ink">{opt.label}</span>
                      <span className="text-ink-muted">
                        {count} ({pct}%)
                      </span>
                    </div>
                    <div className="h-1.5 w-full rounded-full bg-white/10">
                      <div className="h-full rounded-full bg-brass" style={{ width: `${pct}%` }} />
                    </div>
                  </div>
                );
              })}
            </div>

            <div className="rounded-[4px] border border-white/10 bg-surface p-5 space-y-3">
              <h2 className="font-display text-[16px] font-semibold text-ink">Top Genres</h2>
              {stats.top_genres.length === 0 ? (
                <p className="text-[13px] text-ink-muted">No genres tagged yet.</p>
              ) : (
                <div className="flex flex-wrap gap-2">
                  {stats.top_genres.map((g) => (
                    <span
                      key={g.genre}
                      className="rounded-[4px] border border-white/15 bg-elevated px-2.5 py-1 text-[12px] text-ink tabular-nums"
                    >
                      {g.genre} • {g.count}
                    </span>
                  ))}
                </div>
              )}
            </div>
          </div>
        </section>
      ) : null}

      {!loading && tab === "sync" ? (
        <section aria-label="Import and Cloud Sync" className="mt-6 space-y-8">
          <form
            onSubmit={(e) => void handleImport(e)}
            className="rounded-[4px] border border-white/10 bg-surface p-5 space-y-4"
          >
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <h2 className="font-display text-[18px] font-semibold text-ink">
                  Import External Library
                </h2>
                <p className="text-[13px] text-ink-muted">
                  Import IMDb CSV, Letterboxd CSV, or MyAnimeList XML exports cleanly without duplicates.
                </p>
              </div>
              <select
                aria-label="Import format"
                value={importFormat}
                onChange={(e) => setImportFormat(e.target.value as ImportFormat)}
                className="h-9 rounded-[4px] border border-white/15 bg-void px-3 text-[13px] text-ink focus:border-brass focus:outline-none"
              >
                <option value="imdb_csv">IMDb CSV</option>
                <option value="letterboxd_csv">Letterboxd CSV</option>
                <option value="mal_xml">MyAnimeList XML</option>
              </select>
            </div>

            <input
              type="file"
              aria-label="Pick export file"
              accept=".csv,.xml,.txt"
              onChange={(e) => void handleImportFilePick(e)}
              className="text-[12px] text-ink-muted file:mr-3 file:rounded-[4px] file:border file:border-white/15 file:bg-void file:px-3 file:py-1.5 file:text-[12px] file:text-ink"
            />

            <textarea
              aria-label="Import payload"
              rows={5}
              placeholder="Paste CSV or XML export contents here..."
              value={importPayload}
              onChange={(e) => setImportPayload(e.target.value)}
              className="w-full rounded-[4px] border border-white/15 bg-void p-3 font-mono text-[12px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
            />

            <div className="flex flex-wrap items-center justify-between gap-3">
              <Button type="submit" variant="primary" size="sm" disabled={importing}>
                <Upload size={14} aria-hidden="true" />
                <span>{importing ? "Importing..." : "Import Library"}</span>
              </Button>
              {importSummary ? (
                <p className="text-[13px] text-emerald-300 tabular-nums">
                  Imported {importSummary.imported}, updated {importSummary.updated}, skipped{" "}
                  {importSummary.skipped}
                </p>
              ) : null}
            </div>
          </form>

          <div className="space-y-4">
            <h2 className="font-display text-[18px] font-semibold text-ink">
              OAuth 2.0 PKCE Cloud Sync
            </h2>
            <div className="rounded-[4px] border border-white/10 bg-surface p-4 space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-4">
                <div>
                  <h3 className="text-[14px] font-medium text-ink">
                    Watch Progress & Auto-Scrobble
                  </h3>
                  <p className="text-[12px] text-ink-muted">
                    Automatically mark episodes/movies watched in Library 2.0 and push updates once
                    playback reaches the completion threshold.
                  </p>
                </div>
                <div className="flex items-center gap-3">
                  <label
                    htmlFor="library-completion-threshold"
                    className="text-[12px] text-ink-muted tabular-nums"
                  >
                    Completion threshold: {scrobbleSettings.completion_threshold_pct}%
                  </label>
                  <input
                    id="library-completion-threshold"
                    type="range"
                    min={50}
                    max={99}
                    step={1}
                    aria-label="Watch completion threshold"
                    disabled={scrobbleBusy}
                    value={scrobbleSettings.completion_threshold_pct}
                    onChange={(e) =>
                      void handleUpdateScrobble(
                        { completion_threshold_pct: Number(e.target.value) },
                        `Completion threshold set to ${e.target.value}%.`,
                      )
                    }
                    className="w-28 accent-brass"
                  />
                </div>
              </div>
              <div className="flex items-center justify-between border-t border-white/[0.06] pt-3">
                <span className="text-[13px] text-ink">
                  Auto-update Library 2.0 on playback completion
                </span>
                <Switch
                  aria-label="Auto-update Library 2.0 on playback completion"
                  disabled={scrobbleBusy}
                  checked={scrobbleSettings.auto_update_library}
                  onCheckedChange={(checked) =>
                    void handleUpdateScrobble(
                      { auto_update_library: checked },
                      checked
                        ? "Library 2.0 auto-update enabled."
                        : "Library 2.0 auto-update disabled.",
                    )
                  }
                />
              </div>
            </div>
            {authUrlNotice ? (
              <p className="rounded-[4px] border border-brass/35 bg-brass/10 px-3.5 py-2 text-[12px] text-brass break-all">
                {authUrlNotice}
              </p>
            ) : null}
            {syncNotice ? (
              <p className="rounded-[4px] border border-emerald-400/30 bg-emerald-500/10 px-3.5 py-2 text-[12px] text-emerald-300">
                {syncNotice}
              </p>
            ) : null}

            <div className="grid gap-4 md:grid-cols-2">
              {(["anilist", "trakt"] as const).map((provider) => {
                const st = syncStatuses.find((s) => s.provider === provider) ?? {
                  provider,
                  connected: false,
                  last_synced_at: null,
                  last_summary: null,
                  client_id: null,
                };
                const label = provider === "anilist" ? "AniList" : "Trakt.tv";
                const expired =
                  typeof st.expires_at === "number" &&
                  st.expires_at <= Math.floor(Date.now() / 1000);
                const needsReconnect =
                  Boolean(st.needs_reauth) || (expired && !st.has_refresh_token);
                const hasSession =
                  st.connected ||
                  needsReconnect ||
                  Boolean(st.account_name) ||
                  Boolean(st.expires_at) ||
                  Boolean(st.has_refresh_token);
                const healthLabel = needsReconnect
                  ? "Expired — Reconnect"
                  : st.has_refresh_token
                    ? "Auto-refresh ready"
                    : "Active";
                const expiryText = formatExpiry(st.expires_at);
                return (
                  <div
                    key={provider}
                    data-testid={`sync-card-${provider}`}
                    className="rounded-[4px] border border-white/10 bg-surface p-4 space-y-3"
                  >
                    <div className="flex items-center justify-between">
                      <h3 className="font-display text-[16px] font-semibold text-ink">
                        {label}
                      </h3>
                      <span
                        className={`rounded-[4px] border px-2 py-0.5 text-[11px] font-medium ${
                          needsReconnect
                            ? "border-red-400/35 bg-red-500/10 text-red-300"
                            : hasSession
                              ? "border-emerald-400/35 bg-emerald-500/10 text-emerald-300"
                              : "border-white/15 bg-elevated text-ink-muted"
                        }`}
                      >
                        {hasSession ? healthLabel : "Disconnected"}
                      </span>
                    </div>

                    {hasSession ? (
                      <div className="space-y-1 rounded-[4px] border border-white/[0.08] bg-void/60 p-3 text-[12px] text-ink-muted">
                        <div className="text-[13px] text-ink">
                          Account: {st.account_name ?? "Unknown"}
                        </div>
                        {expiryText ? <div>{expiryText}</div> : null}
                        {st.last_synced_at ? (
                          <div>
                            Last synced:{" "}
                            {new Date(st.last_synced_at * 1000).toLocaleString()}
                          </div>
                        ) : (
                          <div>Last synced: Never</div>
                        )}
                      </div>
                    ) : null}

                    {needsReconnect && !st.connected ? (
                      <div
                        role="alert"
                        className="flex flex-wrap items-center justify-between gap-3 rounded-[4px] border border-red-400/30 bg-red-500/10 px-3 py-2 text-[12px] text-red-200"
                      >
                        <span>Session expired — Reconnect your {label} account to resume sync.</span>
                        <Button
                          type="button"
                          variant="primary"
                          size="sm"
                          disabled={busyProvider !== null}
                          onClick={() => void handleStartOAuth(provider)}
                        >
                          Reconnect
                        </Button>
                      </div>
                    ) : null}

                    <input
                      type="text"
                      aria-label="Client ID"
                      placeholder={`${label} OAuth Client ID`}
                      value={clientIds[provider]}
                      onChange={(e) =>
                        setClientIds((prev) => ({ ...prev, [provider]: e.target.value }))
                      }
                      className={inputClass}
                    />
                    <input
                      type="password"
                      aria-label="Client Secret"
                      autoComplete="off"
                      placeholder={`${label} OAuth Client Secret (optional)`}
                      value={clientSecrets[provider]}
                      onChange={(e) =>
                        setClientSecrets((prev) => ({ ...prev, [provider]: e.target.value }))
                      }
                      className={inputClass}
                    />
                    {provider === "anilist" ? (
                      <p className="text-[11px] text-ink-muted">
                        AniList token exchange requires the Client Secret and the registered
                        Redirect URL http://127.0.0.1:53682/callback. The secret is used only for
                        this connection and is not saved to disk.
                      </p>
                    ) : null}

                    {st.last_summary ? (
                      <p className="text-[12px] text-ink-muted">Last sync: {st.last_summary}</p>
                    ) : null}

                    {st.connected ? (
                      <div className="space-y-2 rounded-[4px] border border-white/[0.08] bg-void/60 p-3">
                        <div className="flex items-center justify-between gap-3">
                          <span className="text-[13px] text-ink">
                            Auto-scrobble watched episodes
                          </span>
                          <Switch
                            aria-label={`Auto-scrobble watched episodes for ${label}`}
                            disabled={scrobbleBusy || busyProvider !== null}
                            checked={
                              provider === "anilist"
                                ? scrobbleSettings.auto_scrobble_anilist
                                : scrobbleSettings.auto_scrobble_trakt
                            }
                            onCheckedChange={(checked) =>
                              void handleUpdateScrobble(
                                provider === "anilist"
                                  ? { auto_scrobble_anilist: checked }
                                  : { auto_scrobble_trakt: checked },
                                `${label} auto-scrobble ${checked ? "enabled" : "disabled"}.`,
                              )
                            }
                          />
                        </div>
                        <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-ink-muted tabular-nums">
                          <span>
                            {(st.pending_scrobbles ?? 0) > 0
                              ? `${st.pending_scrobbles} pending in offline queue`
                              : st.last_scrobble_at
                                ? `Last scrobble: ${new Date(st.last_scrobble_at * 1000).toLocaleString()}`
                                : provider === "anilist"
                                  ? scrobbleSettings.auto_scrobble_anilist
                                    ? "Auto-scrobble active"
                                    : "Auto-scrobble off"
                                  : scrobbleSettings.auto_scrobble_trakt
                                    ? "Auto-scrobble active"
                                    : "Auto-scrobble off"}
                          </span>
                          {(st.pending_scrobbles ?? 0) > 0 ? (
                            <Button
                              type="button"
                              variant="secondary"
                              size="sm"
                              disabled={busyProvider !== null}
                              onClick={() => void handleFlushQueued(provider)}
                            >
                              Retry Queued
                            </Button>
                          ) : null}
                        </div>
                        {st.last_scrobble_error ? (
                          <p className="text-[11px] text-amber-300 break-words">
                            Last scrobble issue: {st.last_scrobble_error}
                          </p>
                        ) : null}
                      </div>
                    ) : null}

                    <div className="flex flex-wrap gap-2">
                      {!st.connected ? (
                        <div className="flex w-full flex-col gap-2">
                          <div className="flex flex-wrap gap-2">
                            {!needsReconnect ? (
                              <Button
                                type="button"
                                variant="primary"
                                size="sm"
                                disabled={busyProvider !== null}
                                onClick={() => void handleStartOAuth(provider)}
                              >
                                <Cloud size={14} aria-hidden="true" />
                                <span>
                                  {pendingOAuthProvider === provider
                                    ? "Waiting for Auth..."
                                    : "Connect PKCE"}
                                </span>
                              </Button>
                            ) : null}
                            {pendingOAuthProvider === provider ? (
                              <Button
                                type="button"
                                variant="ghost"
                                size="sm"
                                onClick={() => void loadAll()}
                              >
                                <RefreshCw size={14} aria-hidden="true" />
                                <span>Check Status</span>
                              </Button>
                            ) : null}
                          </div>
                          {pendingOAuthProvider === provider ? (
                            <div className="flex gap-2">
                              <input
                                type="text"
                                aria-label={`${label} manual OAuth code`}
                                placeholder="Paste manual OAuth code (if browser didn't redirect)"
                                value={oauthCodes[provider]}
                                onChange={(e) =>
                                  setOauthCodes((prev) => ({
                                    ...prev,
                                    [provider]: e.target.value,
                                  }))
                                }
                                className={inputClass}
                              />
                              <Button
                                type="button"
                                variant="secondary"
                                size="sm"
                                disabled={busyProvider !== null}
                                onClick={() => void handleCompleteOAuthCode(provider)}
                              >
                                Complete
                              </Button>
                            </div>
                          ) : null}
                        </div>
                      ) : (
                        <>
                          <Button
                            type="button"
                            variant="primary"
                            size="sm"
                            disabled={busyProvider !== null}
                            onClick={() => void handleSyncProvider(provider)}
                          >
                            <RefreshCw size={14} aria-hidden="true" />
                            <span>Sync Now</span>
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            disabled={busyProvider !== null}
                            onClick={() => void handleDisconnect(provider)}
                          >
                            <span>Disconnect</span>
                          </Button>
                        </>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        </section>
      ) : null}
    </div>
  );
}
