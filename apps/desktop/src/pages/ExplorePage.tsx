import { useEffect, useRef, useState } from "react";
import { MediaCard } from "../components/MediaCard";
import { api } from "../lib/ipc";
import type {
  DiscoverMode,
  DiscoverSort,
  ExploreFilters,
  MediaItem,
} from "../types/catalog";

export interface ExplorePageProps {
  onOpenDetail: (item: MediaItem) => void;
}

const MODE_OPTIONS: Array<{ value: DiscoverMode; label: string }> = [
  { value: "Movie", label: "Movies" },
  { value: "Tv", label: "TV Series" },
  { value: "AnimeTv", label: "Anime Series" },
  { value: "AnimeMovie", label: "Anime Movies" },
];

const GENRE_CHIPS: Array<{ id: number; label: string }> = [
  { id: 28, label: "Action" },
  { id: 12, label: "Adventure" },
  { id: 16, label: "Animation" },
  { id: 35, label: "Comedy" },
  { id: 18, label: "Drama" },
  { id: 14, label: "Fantasy" },
  { id: 878, label: "Sci-Fi" },
  { id: 53, label: "Thriller" },
];

const YEAR_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "", label: "All Years" },
  { value: "2026", label: "2026" },
  { value: "2025", label: "2025" },
  { value: "2024", label: "2024" },
  { value: "2020s", label: "2020s" },
  { value: "2010s", label: "2010s" },
  { value: "2000s", label: "2000s" },
  { value: "1990s", label: "1990s" },
  { value: "classic", label: "Classic (<=1989)" },
];

const RATING_OPTIONS: Array<{ value: number; label: string }> = [
  { value: 0, label: "Any Rating" },
  { value: 6, label: "6.0+" },
  { value: 7, label: "7.0+" },
  { value: 7.5, label: "7.5+" },
  { value: 8, label: "8.0+" },
  { value: 8.5, label: "8.5+" },
];

const PROVIDER_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "", label: "All Providers" },
  { value: "8", label: "Netflix" },
  { value: "9", label: "Prime Video" },
  { value: "337", label: "Disney+" },
  { value: "1899", label: "Max" },
  { value: "350", label: "Apple TV+" },
  { value: "283", label: "Crunchyroll" },
  { value: "15", label: "Hulu" },
  { value: "531", label: "Paramount+" },
];

const SORT_OPTIONS: Array<{ value: DiscoverSort; label: string }> = [
  { value: "PopularityDesc", label: "Most Popular" },
  { value: "VoteAverageDesc", label: "Highest Rated" },
  { value: "ReleaseDateDesc", label: "Newest Releases" },
  { value: "VoteCountDesc", label: "Most Voted" },
];

const DEFAULT_FILTERS: ExploreFilters = {
  mode: "Movie",
  genres: [],
  year_preset: "",
  min_rating: 0,
  provider_id: null,
  orig_lang: "",
  sort_by: "PopularityDesc",
};

export function ExplorePage({ onOpenDetail }: ExplorePageProps) {
  const [filters, setFilters] = useState<ExploreFilters>(DEFAULT_FILTERS);
  const [results, setResults] = useState<MediaItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const requestIdRef = useRef(0);

  useEffect(() => {
    let active = true;
    const requestId = ++requestIdRef.current;
    setLoading(true);
    setError(null);

    api
      .discoverCatalog(filters, 1, "US", null)
      .then((res) => {
        if (!active || requestId !== requestIdRef.current) {
          return;
        }
        setResults(res.results);
      })
      .catch((err) => {
        if (!active || requestId !== requestIdRef.current) {
          return;
        }
        setResults([]);
        setError(err instanceof Error ? err.message : "Failed to load catalog.");
      })
      .finally(() => {
        if (active && requestId === requestIdRef.current) {
          setLoading(false);
        }
      });

    return () => {
      active = false;
    };
  }, [filters]);

  function toggleGenre(genreId: number) {
    setFilters((prev) => {
      const exists = prev.genres.includes(genreId);
      return {
        ...prev,
        genres: exists
          ? prev.genres.filter((id) => id !== genreId)
          : [...prev.genres, genreId],
      };
    });
  }

  function handleSurpriseMe() {
    if (results.length === 0) {
      return;
    }
    const index = Math.floor(Math.random() * results.length);
    onOpenDetail(results[index]);
  }

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "20px" }}>
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px",
        }}
      >
        <div className="tab-strip" role="tablist" aria-label="Catalog mode">
          {MODE_OPTIONS.map((option) => (
            <button
              key={option.value}
              type="button"
              role="tab"
              aria-selected={filters.mode === option.value}
              className={`tab-pill ${filters.mode === option.value ? "is-active" : ""}`}
              onClick={() =>
                setFilters((prev) => ({ ...prev, mode: option.value }))
              }
            >
              {option.label}
            </button>
          ))}
        </div>

        <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
          <button
            type="button"
            className="btn"
            onClick={() => setFilters(DEFAULT_FILTERS)}
          >
            Reset Filters
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={handleSurpriseMe}
            disabled={results.length === 0}
          >
            Surprise Me
          </button>
        </div>
      </div>

      <div className="filter-bar">
        <select
          className="select"
          aria-label="Year"
          value={filters.year_preset}
          onChange={(e) =>
            setFilters((prev) => ({ ...prev, year_preset: e.target.value }))
          }
        >
          {YEAR_OPTIONS.map((option) => (
            <option key={option.value || "all"} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>

        <select
          className="select"
          aria-label="Minimum Rating"
          value={String(filters.min_rating)}
          onChange={(e) =>
            setFilters((prev) => ({
              ...prev,
              min_rating: Number(e.target.value),
            }))
          }
        >
          {RATING_OPTIONS.map((option) => (
            <option key={option.value} value={String(option.value)}>
              {option.label}
            </option>
          ))}
        </select>

        <select
          className="select"
          aria-label="Watch Provider"
          value={filters.provider_id === null ? "" : String(filters.provider_id)}
          onChange={(e) =>
            setFilters((prev) => ({
              ...prev,
              provider_id: e.target.value ? Number(e.target.value) : null,
            }))
          }
        >
          {PROVIDER_OPTIONS.map((option) => (
            <option key={option.value || "all"} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>

        <select
          className="select"
          aria-label="Sort By"
          value={filters.sort_by}
          onChange={(e) =>
            setFilters((prev) => ({
              ...prev,
              sort_by: e.target.value as DiscoverSort,
            }))
          }
        >
          {SORT_OPTIONS.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>

        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            gap: "6px",
            width: "100%",
          }}
          aria-label="Genre filters"
        >
          {GENRE_CHIPS.map((genre) => {
            const active = filters.genres.includes(genre.id);
            return (
              <button
                key={genre.id}
                type="button"
                aria-pressed={active}
                className={`badge ${active ? "badge-crimson" : ""}`}
                style={{ cursor: "pointer", padding: "5px 11px" }}
                onClick={() => toggleGenre(genre.id)}
              >
                {genre.label}
              </button>
            );
          })}
        </div>
      </div>

      {error ? (
        <div className="panel" role="alert">
          <span style={{ color: "#ff6b73" }}>{error}</span>
        </div>
      ) : null}

      {loading && results.length === 0 ? (
        <div className="panel">
          <span style={{ color: "var(--text-muted)" }}>
            Discovering titles...
          </span>
        </div>
      ) : null}

      {!loading && !error && results.length === 0 ? (
        <div className="panel">
          <span style={{ color: "var(--text-muted)" }}>
            No titles match the current filters. Try resetting filters.
          </span>
        </div>
      ) : null}

      {results.length > 0 ? (
        <div className="catalog-grid">
          {results.map((item) => (
            <MediaCard
              key={`${item.media_type ?? "m"}-${item.id}`}
              item={item}
              onSelect={onOpenDetail}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}
