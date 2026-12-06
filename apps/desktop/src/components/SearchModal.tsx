import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from "react";
import { api } from "../lib/ipc";
import {
  resolveMediaImageUrl,
  type MediaItem,
  type SearchTab,
} from "../types/catalog";

export interface SearchModalProps {
  open: boolean;
  onClose: () => void;
  onSelectItem: (item: MediaItem) => void;
}

const SEARCH_TABS: SearchTab[] = ["All", "Movie", "Tv", "Anime", "Person"];
const DEBOUNCE_MS = 180;

export function SearchModal({ open, onClose, onSelectItem }: SearchModalProps) {
  const [query, setQuery] = useState("");
  const [tab, setTab] = useState<SearchTab>("All");
  const [results, setResults] = useState<MediaItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [activeIndex, setActiveIndex] = useState(0);

  const inputRef = useRef<HTMLInputElement | null>(null);
  const requestIdRef = useRef(0);
  const timerRef = useRef<number | null>(null);
  const openRef = useRef(open);
  openRef.current = open;

  const clearPendingTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const executeSearch = useCallback(
    async (searchQuery: string, searchTab: SearchTab) => {
      clearPendingTimer();
      const requestId = ++requestIdRef.current;
      const trimmed = searchQuery.trim();

      if (!trimmed) {
        setResults([]);
        setLoading(false);
        setError(null);
        setActiveIndex(0);
        return;
      }

      setLoading(true);
      setError(null);
      try {
        const response = await api.smartSearch(trimmed, 1, searchTab);
        if (!openRef.current || requestId !== requestIdRef.current) {
          return;
        }
        setResults(response.results);
        setActiveIndex(0);
      } catch (err) {
        if (!openRef.current || requestId !== requestIdRef.current) {
          return;
        }
        setResults([]);
        setError(err instanceof Error ? err.message : "Search failed.");
      } finally {
        if (openRef.current && requestId === requestIdRef.current) {
          setLoading(false);
        }
      }
    },
    [clearPendingTimer],
  );

  useEffect(() => {
    if (open) {
      inputRef.current?.focus();
    } else {
      clearPendingTimer();
      requestIdRef.current += 1;
      setQuery("");
      setTab("All");
      setResults([]);
      setLoading(false);
      setError(null);
      setActiveIndex(0);
    }
    return () => {
      clearPendingTimer();
    };
  }, [open, clearPendingTimer]);

  if (!open) {
    return null;
  }

  function handleQueryChange(nextQuery: string) {
    setQuery(nextQuery);
    clearPendingTimer();
    if (!nextQuery.trim()) {
      void executeSearch("", tab);
      return;
    }
    timerRef.current = window.setTimeout(() => {
      void executeSearch(nextQuery, tab);
    }, DEBOUNCE_MS);
  }

  function handleTabChange(nextTab: SearchTab) {
    setTab(nextTab);
    void executeSearch(query, nextTab);
  }

  function handleSelect(item: MediaItem) {
    onSelectItem(item);
    onClose();
  }

  function handleKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      onClose();
      return;
    }
    if (event.key === "ArrowDown") {
      if (results.length > 0) {
        event.preventDefault();
        setActiveIndex((prev) => (prev + 1) % results.length);
      }
      return;
    }
    if (event.key === "ArrowUp") {
      if (results.length > 0) {
        event.preventDefault();
        setActiveIndex((prev) => (prev - 1 + results.length) % results.length);
      }
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      if (results.length > 0 && results[activeIndex]) {
        handleSelect(results[activeIndex]);
      } else if (query.trim()) {
        void executeSearch(query, tab);
      }
    }
  }

  return (
    <div
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        className="modal-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="Smart Search"
        onKeyDown={handleKeyDown}
        style={{ width: "min(680px, 100%)", maxHeight: "82vh" }}
      >
        <div style={{ display: "flex", gap: "10px", alignItems: "center" }}>
          <input
            ref={inputRef}
            type="search"
            className="input"
            placeholder="Search movies, series, anime, people..."
            aria-label="Search catalog"
            value={query}
            onChange={(e) => handleQueryChange(e.target.value)}
            style={{ flex: 1 }}
          />
          <button
            type="button"
            className="btn btn-ghost"
            onClick={onClose}
            aria-label="Close search"
          >
            Esc
          </button>
        </div>

        <div className="tab-strip" role="tablist" aria-label="Search categories">
          {SEARCH_TABS.map((itemTab) => (
            <button
              key={itemTab}
              type="button"
              role="tab"
              aria-selected={tab === itemTab}
              className={`tab-pill ${tab === itemTab ? "is-active" : ""}`}
              onClick={() => handleTabChange(itemTab)}
            >
              {itemTab}
            </button>
          ))}
        </div>

        <div
          style={{
            overflowY: "auto",
            maxHeight: "52vh",
            display: "flex",
            flexDirection: "column",
            gap: "8px",
          }}
        >
          {loading ? (
            <div style={{ color: "var(--text-muted)", padding: "12px 4px" }}>
              Searching...
            </div>
          ) : null}

          {error ? (
            <div role="alert" style={{ color: "#ff6b73", padding: "8px 4px" }}>
              {error}
            </div>
          ) : null}

          {!loading && !error && query.trim() && results.length === 0 ? (
            <div style={{ color: "var(--text-muted)", padding: "12px 4px" }}>
              No matches found for &ldquo;{query.trim()}&rdquo;.
            </div>
          ) : null}

          {!query.trim() ? (
            <div style={{ color: "var(--text-muted)", padding: "12px 4px", fontSize: "0.9rem" }}>
              Type a title or person name. Use ↑ / ↓ and Enter to open, or switch
              tabs to filter.
            </div>
          ) : null}

          {results.length > 0 ? (
            <div
              role="listbox"
              aria-label="Search results"
              style={{ display: "flex", flexDirection: "column", gap: "6px" }}
            >
              {results.map((item, idx) => {
                const title = item.title ?? item.name ?? "Untitled";
                const thumb = resolveMediaImageUrl(
                  item.poster_path ?? item.profile_path ?? item.backdrop_path,
                  "w185",
                );
                const year = (item.release_date ?? item.first_air_date ?? "").slice(0, 4);
                const kind = item.is_anime
                  ? "Anime"
                  : item.media_type === "person"
                    ? item.known_for_department || "Person"
                    : item.media_type === "tv"
                      ? "Series"
                      : "Movie";
                const isSelected = idx === activeIndex;

                return (
                  <button
                    key={`${item.media_type ?? "media"}-${item.id}`}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    onClick={() => handleSelect(item)}
                    onMouseEnter={() => setActiveIndex(idx)}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: "12px",
                      padding: "8px 10px",
                      borderRadius: "var(--radius-md)",
                      border: `1px solid ${isSelected ? "var(--accent-gold)" : "var(--border-subtle)"}`,
                      backgroundColor: isSelected
                        ? "var(--bg-elevated)"
                        : "transparent",
                      textAlign: "left",
                      width: "100%",
                    }}
                  >
                    {thumb ? (
                      <img
                        src={thumb}
                        alt=""
                        style={{
                          width: "40px",
                          height: "56px",
                          objectFit: "cover",
                          borderRadius: "var(--radius-sm)",
                          flexShrink: 0,
                        }}
                      />
                    ) : (
                      <div
                        style={{
                          width: "40px",
                          height: "56px",
                          borderRadius: "var(--radius-sm)",
                          backgroundColor: "var(--bg-elevated)",
                          display: "grid",
                          placeItems: "center",
                          color: "var(--text-muted)",
                          fontWeight: 700,
                          flexShrink: 0,
                        }}
                      >
                        {title.slice(0, 1).toUpperCase()}
                      </div>
                    )}
                    <div style={{ flex: 1, minWidth: 0 }}>
                      <div
                        style={{
                          fontWeight: 600,
                          color: "var(--text-primary)",
                          whiteSpace: "nowrap",
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                        }}
                      >
                        {title}
                      </div>
                      <div style={{ fontSize: "0.8rem", color: "var(--text-muted)" }}>
                        {[kind, year].filter(Boolean).join(" · ")}
                      </div>
                    </div>
                    {typeof item.vote_average === "number" && item.vote_average > 0 ? (
                      <span className="badge badge-gold">
                        ★ {item.vote_average.toFixed(1)}
                      </span>
                    ) : null}
                  </button>
                );
              })}
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );
}
