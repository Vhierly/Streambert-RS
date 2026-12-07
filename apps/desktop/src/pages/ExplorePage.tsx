import { useEffect, useRef, useState } from "react";
import { MediaCard } from "@/components/MediaCard";
import { Button } from "@/components/ui/button";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { api } from "@/lib/ipc";
import type {
  DiscoverMode,
  DiscoverSort,
  ExploreFilters,
  MediaItem,
} from "@/types/catalog";

interface ExplorePageProps {
  onOpenDetail: (item: MediaItem) => void;
}

const MODE_OPTIONS: Array<{ value: DiscoverMode; label: string }> = [
  { value: "Movie", label: "Movies" },
  { value: "Tv", label: "TV series" },
  { value: "AnimeTv", label: "Anime series" },
  { value: "AnimeMovie", label: "Anime movies" },
];

const GENRE_OPTIONS: Array<{ id: number; label: string }> = [
  { id: 0, label: "All genres" },
  { id: 28, label: "Action" },
  { id: 12, label: "Adventure" },
  { id: 16, label: "Animation" },
  { id: 35, label: "Comedy" },
  { id: 18, label: "Drama" },
  { id: 14, label: "Fantasy" },
  { id: 878, label: "Sci-Fi" },
  { id: 53, label: "Thriller" },
];

const YEAR_OPTIONS = [
  { value: "", label: "Any year" },
  { value: "2026", label: "2026" },
  { value: "2025", label: "2025" },
  { value: "2024", label: "2024" },
  { value: "2020s", label: "2020s" },
  { value: "2010s", label: "2010s" },
  { value: "2000s", label: "2000s" },
  { value: "1990s", label: "1990s" },
  { value: "classic", label: "Before 1990" },
];

const RATING_OPTIONS = [
  { value: 0, label: "Any rating" },
  { value: 6, label: "6.0 and above" },
  { value: 7, label: "7.0 and above" },
  { value: 7.5, label: "7.5 and above" },
  { value: 8, label: "8.0 and above" },
  { value: 8.5, label: "8.5 and above" },
];

const PROVIDER_OPTIONS: Array<{ id: number | null; label: string }> = [
  { id: null, label: "All services" },
  { id: 8, label: "Netflix" },
  { id: 9, label: "Prime Video" },
  { id: 337, label: "Disney+" },
  { id: 1899, label: "Max" },
  { id: 350, label: "Apple TV+" },
  { id: 283, label: "Crunchyroll" },
  { id: 15, label: "Hulu" },
  { id: 531, label: "Paramount+" },
];

const SORT_OPTIONS: Array<{ value: DiscoverSort; label: string }> = [
  { value: "PopularityDesc", label: "Most popular" },
  { value: "VoteAverageDesc", label: "Highest rated" },
  { value: "ReleaseDateDesc", label: "Newest releases" },
  { value: "VoteCountDesc", label: "Most voted" },
];

const LANG_OPTIONS = [
  { value: "", label: "All languages" },
  { value: "en", label: "English" },
  { value: "ja", label: "Japanese" },
  { value: "ko", label: "Korean" },
  { value: "id", label: "Indonesian" },
  { value: "fr", label: "French" },
  { value: "es", label: "Spanish" },
  { value: "de", label: "German" },
];

const REGION_OPTIONS = [
  { value: "US", label: "Region: US" },
  { value: "GB", label: "Region: UK" },
  { value: "ID", label: "Region: ID" },
  { value: "JP", label: "Region: JP" },
  { value: "CA", label: "Region: CA" },
  { value: "AU", label: "Region: AU" },
  { value: "DE", label: "Region: DE" },
  { value: "FR", label: "Region: FR" },
  { value: "KR", label: "Region: KR" },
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

const selectClass =
  "h-9 rounded-[4px] border border-white/10 bg-surface px-3 text-[13px] text-ink focus:border-brass focus:outline-none";

export function ExplorePage({ onOpenDetail }: ExplorePageProps) {
  const [filters, setFilters] = useState<ExploreFilters>(DEFAULT_FILTERS);
  const [watchRegion, setWatchRegion] = useState("US");
  const [page, setPage] = useState(1);
  const [totalPages, setTotalPages] = useState(1);
  const [results, setResults] = useState<MediaItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const requestIdRef = useRef(0);

  useEffect(() => {
    let active = true;
    const requestId = ++requestIdRef.current;
    setPage(1);

    async function runDiscover() {
      setLoading(true);
      setLoadingMore(false);
      setError(null);
      try {
        const res = await api.discoverCatalog(filters, 1, watchRegion);
        if (!active || requestId !== requestIdRef.current) {
          return;
        }
        setResults(res.results);
        setPage(res.page);
        setTotalPages(Math.max(1, res.total_pages));
      } catch (err) {
        if (!active || requestId !== requestIdRef.current) {
          return;
        }
        setResults([]);
        setTotalPages(1);
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        if (active && requestId === requestIdRef.current) {
          setLoading(false);
        }
      }
    }

    void runDiscover();
    return () => {
      active = false;
    };
  }, [filters, watchRegion]);

  async function handleLoadMore() {
    if (loading || loadingMore || page >= totalPages) {
      return;
    }
    const nextPage = page + 1;
    const requestId = ++requestIdRef.current;
    setLoadingMore(true);
    setError(null);
    try {
      const res = await api.discoverCatalog(filters, nextPage, watchRegion);
      if (requestId !== requestIdRef.current) {
        return;
      }
      setResults((prev) => {
        const seen = new Set(prev.map((m) => `${m.media_type ?? ""}:${m.id}`));
        const appended = res.results.filter(
          (m) => !seen.has(`${m.media_type ?? ""}:${m.id}`),
        );
        return [...prev, ...appended];
      });
      setPage(res.page);
      setTotalPages(Math.max(1, res.total_pages));
    } catch (err) {
      if (requestId === requestIdRef.current) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (requestId === requestIdRef.current) {
        setLoadingMore(false);
      }
    }
  }

  function handleSurpriseMe() {
    if (results.length === 0) {
      return;
    }
    const idx = Math.floor(Math.random() * results.length);
    const chosen = results[Math.min(results.length - 1, Math.max(0, idx))];
    if (chosen) {
      onOpenDetail(chosen);
    }
  }

  const selectedGenre = filters.genres[0] ?? 0;

  return (
    <div className="mx-auto flex w-full max-w-7xl flex-col gap-8 px-6 pt-24 pb-20 sm:px-10">
      <div className="flex flex-wrap items-end justify-between gap-4 border-b border-white/[0.08] pb-6">
        <h1 className="font-display text-[36px] font-bold leading-none text-ink">
          Explore
        </h1>

        <Tabs
          value={filters.mode}
          onValueChange={(nextMode) =>
            setFilters((prev) => ({ ...prev, mode: nextMode as DiscoverMode }))
          }
          className="w-full sm:w-auto"
        >
          <TabsList
            variant="segmented"
            aria-label="Catalog mode"
            className="grid w-full grid-cols-2 sm:inline-flex sm:w-auto"
          >
            {MODE_OPTIONS.map((option) => (
              <TabsTrigger key={option.value} value={option.value} variant="segmented">
                {option.label}
              </TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
      </div>

      <div className="flex flex-wrap items-center justify-between gap-4">
        <div className="flex flex-wrap items-center gap-3">
          <select
            aria-label="Genre filter"
            className={selectClass}
            value={selectedGenre}
            onChange={(e) => {
              const id = Number(e.target.value);
              setFilters((prev) => ({
                ...prev,
                genres: id > 0 ? [id] : [],
              }));
            }}
          >
            {GENRE_OPTIONS.map((g) => (
              <option key={g.id} value={g.id}>
                {g.label}
              </option>
            ))}
          </select>

          <select
            aria-label="Year filter"
            className={selectClass}
            value={filters.year_preset}
            onChange={(e) =>
              setFilters((prev) => ({ ...prev, year_preset: e.target.value }))
            }
          >
            {YEAR_OPTIONS.map((opt) => (
              <option key={opt.value || "any"} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>

          <select
            aria-label="Minimum rating filter"
            className={selectClass}
            value={filters.min_rating}
            onChange={(e) =>
              setFilters((prev) => ({
                ...prev,
                min_rating: Number(e.target.value),
              }))
            }
          >
            {RATING_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>

          <select
            aria-label="Watch provider filter"
            className={selectClass}
            value={filters.provider_id ?? ""}
            onChange={(e) =>
              setFilters((prev) => ({
                ...prev,
                provider_id: e.target.value ? Number(e.target.value) : null,
              }))
            }
          >
            {PROVIDER_OPTIONS.map((opt) => (
              <option key={opt.label} value={opt.id ?? ""}>
                {opt.label}
              </option>
            ))}
          </select>

          <select
            aria-label="Sort order"
            className={selectClass}
            value={filters.sort_by}
            onChange={(e) =>
              setFilters((prev) => ({
                ...prev,
                sort_by: e.target.value as DiscoverSort,
              }))
            }
          >
            {SORT_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>

          {filters.mode === "Movie" || filters.mode === "Tv" ? (
            <select
              aria-label="Original language filter"
              className={selectClass}
              value={filters.orig_lang}
              onChange={(e) =>
                setFilters((prev) => ({
                  ...prev,
                  orig_lang: e.target.value,
                }))
              }
            >
              {LANG_OPTIONS.map((opt) => (
                <option key={opt.value || "all"} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          ) : null}

          <select
            aria-label="Watch region"
            className={selectClass}
            value={watchRegion}
            onChange={(e) => setWatchRegion(e.target.value)}
          >
            {REGION_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>

          <button
            type="button"
            onClick={() => {
              setFilters(DEFAULT_FILTERS);
              setWatchRegion("US");
            }}
            className="px-2 text-[13px] text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            Reset
          </button>
        </div>

        <Button
          variant="primary"
          size="sm"
          onClick={handleSurpriseMe}
          disabled={loading || results.length === 0}
        >
          Surprise me
        </Button>
      </div>

      {error ? (
        <div
          role="alert"
          className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
        >
          {error}
        </div>
      ) : null}

      {loading ? (
        <p className="py-12 text-[15px] text-ink-muted">Loading catalog...</p>
      ) : results.length === 0 ? (
        <p className="py-12 text-[15px] text-ink-muted">
          No titles match these filters. Try clearing a filter or switching mode.
        </p>
      ) : (
        <>
          <div className="grid grid-cols-2 gap-x-5 gap-y-8 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
            {results.map((item) => (
              <MediaCard
                key={`${item.media_type ?? filters.mode}-${item.id}`}
                item={item}
                onSelect={onOpenDetail}
              />
            ))}
          </div>

          {totalPages > 1 ? (
            <div className="flex flex-wrap items-center justify-between gap-4 border-t border-white/[0.08] pt-6">
              <span className="text-[13px] text-ink-muted tabular-nums">
                Page {page} of {totalPages}
              </span>
              {page < totalPages ? (
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  disabled={loadingMore}
                  onClick={() => void handleLoadMore()}
                >
                  {loadingMore ? "Loading more..." : "Load more"}
                </Button>
              ) : null}
            </div>
          ) : null}
        </>
      )}
    </div>
  );
}
