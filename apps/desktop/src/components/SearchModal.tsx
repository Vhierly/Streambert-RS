import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Search, X } from "lucide-react";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { api } from "@/lib/ipc";
import { resolveMediaImageUrl, type MediaItem, type SearchTab } from "@/types/catalog";

interface SearchModalProps {
  open: boolean;
  onClose: () => void;
  onSelectItem: (item: MediaItem) => void;
}

const SEARCH_TABS: Array<{ id: SearchTab; label: string }> = [
  { id: "All", label: "All" },
  { id: "Movie", label: "Movies" },
  { id: "Tv", label: "TV" },
  { id: "Anime", label: "Anime" },
  { id: "Person", label: "People" },
];

function getItemLabel(item: MediaItem): string {
  return item.title ?? item.name ?? "Untitled";
}

function getItemKindAndYear(item: MediaItem): string {
  if (item.media_type === "person") {
    return item.known_for_department ?? "Person";
  }
  const year = (item.release_date ?? item.first_air_date ?? "").slice(0, 4);
  const kind = item.is_anime ? "Anime" : item.media_type === "tv" ? "Series" : "Film";
  return year ? `${kind}  ${year}` : kind;
}

export function SearchModal({ open, onClose, onSelectItem }: SearchModalProps) {
  const [query, setQuery] = useState("");
  const [tab, setTab] = useState<SearchTab>("All");
  const [results, setResults] = useState<MediaItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [activeIndex, setActiveIndex] = useState(0);

  const inputRef = useRef<HTMLInputElement | null>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const requestIdRef = useRef(0);
  const debounceTimerRef = useRef<number | null>(null);
  const openRef = useRef(open);
  openRef.current = open;
  const tabRef = useRef(tab);
  tabRef.current = tab;

  const optionId = (index: number) => `search-option-${index}`;
  const listboxId = "search-results-listbox";
  const activeOptionId =
    results.length > 0 && results[activeIndex] ? optionId(activeIndex) : undefined;

  useEffect(() => {
    if (!open || results.length === 0) {
      return;
    }
    optionRefs.current[activeIndex]?.scrollIntoView?.({ block: "nearest" });
  }, [activeIndex, results, open]);

  useEffect(() => {
    if (!open) {
      requestIdRef.current += 1;
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      setLoading(false);
      return;
    }
    const timer = window.setTimeout(() => {
      inputRef.current?.focus();
    }, 0);
    return () => window.clearTimeout(timer);
  }, [open]);

  async function executeSearch(searchQuery: string, searchTab: SearchTab) {
    const trimmed = searchQuery.trim();
    const requestId = ++requestIdRef.current;

    if (!trimmed) {
      setResults([]);
      setError(null);
      setLoading(false);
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
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (openRef.current && requestId === requestIdRef.current) {
        setLoading(false);
      }
    }
  }

  useEffect(() => {
    if (!open) {
      return;
    }
    const trimmed = query.trim();
    if (!trimmed) {
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      requestIdRef.current += 1;
      setResults([]);
      setError(null);
      setLoading(false);
      return;
    }
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
    }
    // Drop stale results immediately so Enter during the debounce window
    // cannot open an item from the previous query.
    setResults([]);
    setActiveIndex(0);
    debounceTimerRef.current = window.setTimeout(() => {
      debounceTimerRef.current = null;
      void executeSearch(trimmed, tabRef.current);
    }, 180);
    return () => {
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
    };
  }, [query, open]);

  function handleTabChange(nextTab: string) {
    const typed = nextTab as SearchTab;
    if (typed === tabRef.current) {
      return;
    }
    tabRef.current = typed;
    setTab(typed);
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    if (open && query.trim()) {
      void executeSearch(query, typed);
    }
  }

  function handleKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === "ArrowDown") {
      if (results.length > 0) {
        event.preventDefault();
        setActiveIndex((prev) => (prev + 1) % results.length);
      }
    } else if (event.key === "ArrowUp") {
      if (results.length > 0) {
        event.preventDefault();
        setActiveIndex((prev) => (prev - 1 + results.length) % results.length);
      }
    } else if (event.key === "Enter") {
      if (event.target === inputRef.current && !loading && results[activeIndex]) {
        event.preventDefault();
        onSelectItem(results[activeIndex]);
      }
    }
  }

  return (
    <Dialog open={open} onOpenChange={(nextOpen) => (!nextOpen ? onClose() : undefined)}>
      <DialogContent
        aria-label="Smart search"
        onKeyDown={handleKeyDown}
        className="max-w-2xl p-0 overflow-hidden"
      >
        <DialogTitle className="sr-only">Smart search</DialogTitle>

        <div className="flex items-center gap-3 border-b border-white/[0.08] px-5 py-3.5">
          <Search size={18} className="shrink-0 text-ink-muted" aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            role="combobox"
            aria-label="Search query"
            aria-autocomplete="list"
            aria-expanded={results.length > 0}
            aria-controls={listboxId}
            aria-activedescendant={activeOptionId}
            placeholder="Search movies, series, anime, people..."
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            className="w-full bg-transparent text-[15px] text-ink placeholder:text-ink-muted focus:outline-none"
          />
          <button
            type="button"
            aria-label="Close search"
            onClick={onClose}
            className="rounded-[4px] p-1 text-ink-muted transition-colors duration-150 hover:text-ink"
          >
            <X size={18} aria-hidden="true" />
          </button>
        </div>

        <div className="px-5 pt-3">
          <Tabs value={tab} onValueChange={handleTabChange}>
            <TabsList variant="underline" aria-label="Search categories">
              {SEARCH_TABS.map((t) => (
                <TabsTrigger key={t.id} value={t.id} variant="underline">
                  {t.label}
                </TabsTrigger>
              ))}
            </TabsList>
          </Tabs>
        </div>

        <div className="cinema-scroll max-h-[min(420px,55vh)] overflow-y-auto px-3 py-3">
          {error ? (
            <div
              role="alert"
              className="mx-2 rounded-[4px] border border-red-400/25 bg-red-500/10 px-3.5 py-2.5 text-[13px] text-red-300"
            >
              {error}
            </div>
          ) : null}

          {!query.trim() ? (
            <p className="px-3 py-8 text-center text-[13px] text-ink-muted">
              Type a title, anime, or person to search across the catalog.
            </p>
          ) : loading ? (
            <p className="px-3 py-8 text-center text-[13px] text-ink-muted">Searching...</p>
          ) : results.length === 0 ? (
            <p className="px-3 py-8 text-center text-[13px] text-ink-muted">
              No results matched your filter.
            </p>
          ) : (
            <div
              id={listboxId}
              role="listbox"
              aria-label="Search results"
              className="flex flex-col divide-y divide-white/[0.06]"
            >
              {results.map((item, idx) => {
                const title = getItemLabel(item);
                const thumb = resolveMediaImageUrl(
                  item.poster_path ?? item.profile_path ?? item.backdrop_path,
                  "w185",
                );
                const isSelected = idx === activeIndex;
                return (
                  <button
                    key={`${item.media_type ?? "item"}-${item.id}`}
                    ref={(node) => {
                      optionRefs.current[idx] = node;
                    }}
                    id={optionId(idx)}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    onClick={() => onSelectItem(item)}
                    className={`flex w-full items-center gap-4 rounded-[4px] px-3 py-2.5 text-left transition-colors duration-150 ${
                      isSelected ? "bg-elevated" : "hover:bg-white/[0.04]"
                    }`}
                  >
                    <div className="h-14 w-10 shrink-0 overflow-hidden rounded-[3px] bg-elevated">
                      {thumb ? (
                        <img
                          src={thumb}
                          alt={title}
                          className="h-full w-full object-cover"
                        />
                      ) : (
                        <div className="grid h-full w-full place-items-center font-display text-[13px] font-semibold text-ink-muted">
                          {title.slice(0, 2)}
                        </div>
                      )}
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[15px] font-medium text-ink">
                        {title}
                      </div>
                      <div className="text-[13px] text-ink-muted tabular-nums">
                        {getItemKindAndYear(item)}
                      </div>
                    </div>
                    {typeof item.vote_average === "number" && item.vote_average > 0 ? (
                      <span className="shrink-0 text-[13px] font-medium text-brass tabular-nums">
                        {item.vote_average.toFixed(1)}
                      </span>
                    ) : null}
                  </button>
                );
              })}
            </div>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}
