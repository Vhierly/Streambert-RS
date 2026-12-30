import { useMemo, useState } from "react";
import { Clock, Info, Play, RefreshCw, Search, Sparkles, X } from "lucide-react";
import { MediaCard } from "@/components/MediaCard";
import { Button } from "@/components/ui/button";
import { filterWatchHistory, type HistoryMediaFilter } from "@/lib/listFilters";
import { getReleaseCountdown } from "@/lib/releaseCountdown";
import { normalizeProseText } from "@/lib/textFormat";
import {
  resolveMediaImageUrl,
  type HomeTrendingResponse,
  type MediaItem,
  type NewEpisodeAlert,
} from "@/types/catalog";
import type { WatchProgress } from "@/types/player";

interface HomePageProps {
  data: HomeTrendingResponse | null;
  loading: boolean;
  continueWatching?: WatchProgress[];
  checkingNewEpisodes?: boolean;
  newEpisodes?: NewEpisodeAlert[];
  onRefreshNewEpisodes?: () => void;
  onDismissNewEpisode?: (tmdbId: number) => void;
  onRemoveContinueWatching?: (key: string) => void;
  onOpenDetail: (item: MediaItem) => void;
  onOpenExplore: () => void;
}

function formatRemaining(posSecs: number, durSecs: number): string {
  const rem = Math.max(0, Math.round(durSecs - posSecs));
  if (rem < 60) {
    return `${rem}s left`;
  }
  const mins = Math.round(rem / 60);
  if (mins < 60) {
    return `${mins}m left`;
  }
  const h = Math.floor(mins / 60);
  const m = mins % 60;
  return `${h}h ${m}m left`;
}

function HomeGridSection({
  title,
  action,
  children,
}: {
  title: string;
  action?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section className="flex flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-4 border-b border-white/[0.08] pb-3">
        <h2 className="font-display text-[20px] font-semibold text-ink">{title}</h2>
        {action ? <div className="flex items-center gap-3">{action}</div> : null}
      </div>
      {children}
    </section>
  );
}

function progressToMediaItem(entry: WatchProgress): MediaItem {
  const isTv = entry.media_kind === "Tv";
  return {
    id: entry.tmdb_id,
    media_type: isTv ? "tv" : "movie",
    title: isTv ? undefined : entry.title || `Title #${entry.tmdb_id}`,
    name: isTv ? entry.title || `Series #${entry.tmdb_id}` : undefined,
    poster_path: entry.poster_path ?? null,
    backdrop_path: entry.backdrop_path ?? null,
  };
}

export function HomePage({
  data,
  loading,
  continueWatching = [],
  checkingNewEpisodes = false,
  newEpisodes = [],
  onRefreshNewEpisodes,
  onDismissNewEpisode,
  onRemoveContinueWatching,
  onOpenDetail,
  onOpenExplore,
}: HomePageProps) {
  const [showAllContinue, setShowAllContinue] = useState(false);
  const [historyQuery, setHistoryQuery] = useState("");
  const [historyMediaType, setHistoryMediaType] = useState<HistoryMediaFilter>("all");
  const [showAllMovies, setShowAllMovies] = useState(false);
  const [showAllSeries, setShowAllSeries] = useState(false);
  const [showAllAnime, setShowAllAnime] = useState(false);

  const filteredContinueWatching = useMemo(
    () =>
      filterWatchHistory(continueWatching, {
        query: historyQuery,
        mediaType: historyMediaType,
      }),
    [continueWatching, historyQuery, historyMediaType],
  );
  function clearHistoryFilters() {
    setHistoryQuery("");
    setHistoryMediaType("all");
  }

  if (loading) {
    return (
      <div className="mx-auto max-w-7xl px-6 pt-28 pb-16 text-[15px] text-ink-muted">
        Loading cinema catalog...
      </div>
    );
  }

  const hero = data?.hero ?? data?.trending_all?.[0] ?? null;
  const heroTitle = hero ? (hero.title ?? hero.name ?? "Featured title") : "Streambert";
  const heroBackdrop = hero
    ? resolveMediaImageUrl(hero.backdrop_path ?? hero.poster_path, "w1280")
    : null;
  const heroYear = (hero?.release_date ?? hero?.first_air_date ?? "").slice(0, 4);
  const heroKindLabel = hero?.is_anime
    ? "Anime"
    : hero?.media_type === "tv"
      ? "Series"
      : "Film";
  const heroCountdown = hero
    ? getReleaseCountdown(hero.release_date ?? hero.first_air_date, {
        kind: hero.media_type === "tv" ? "tv" : "movie",
        status: typeof hero.status === "string" ? hero.status : null,
      })
    : null;

  const trendingAll = data?.trending_all ?? [];
  const trendingMovies = data?.trending_movies ?? [];
  const trendingTv = data?.trending_tv ?? [];
  const animeSpotlight = [...trendingTv, ...trendingAll].filter(
    (item, idx, arr) =>
      item.is_anime &&
      arr.findIndex((o) => o.id === item.id && o.media_type === item.media_type) === idx,
  );

  const featureSpotlight =
    trendingTv.find((item) => item.is_anime && item.id !== hero?.id) ??
    trendingTv.find((item) => item.id !== hero?.id) ??
    trendingTv[0] ??
    null;
  const spotlightBackdrop = featureSpotlight
    ? resolveMediaImageUrl(featureSpotlight.backdrop_path ?? featureSpotlight.poster_path, "w1280")
    : null;

  return (
    <div className="flex flex-col pb-20">
      {hero ? (
        <section className="relative flex min-h-[560px] h-[76vh] max-h-[700px] w-full items-end overflow-hidden bg-void">
          {heroBackdrop ? (
            <img
              src={heroBackdrop}
              alt={heroTitle}
              className="absolute inset-0 h-full w-full object-cover object-center"
            />
          ) : null}
          <div
            aria-hidden="true"
            className="absolute inset-0 bg-gradient-to-t from-void via-void/40 to-void/30"
          />
          <div
            aria-hidden="true"
            className="absolute inset-0 bg-gradient-to-r from-void/95 via-void/45 to-transparent"
          />

          <div className="relative z-10 mx-auto w-full max-w-7xl px-6 pb-12 sm:px-10">
            <div className="max-w-2xl space-y-4">
              <div className="flex flex-wrap items-center gap-3 text-[12px] font-semibold uppercase tracking-wider text-ink-muted tabular-nums">
                <span className="rounded-[4px] border border-brass/40 bg-brass/15 px-2 py-0.5 text-brass">
                  {heroKindLabel}
                </span>
                {heroYear ? <span>{heroYear}</span> : null}
                {heroCountdown?.isUnreleased ? (
                  <span className="inline-flex items-center gap-1 rounded-[4px] border border-brass/50 bg-void/80 px-2 py-0.5 text-[11px] font-semibold normal-case tracking-normal text-brass">
                    <Clock size={11} aria-hidden="true" />
                    <span>Unreleased • {heroCountdown.countdownText}</span>
                  </span>
                ) : null}
                {typeof hero.vote_average === "number" && hero.vote_average > 0 ? (
                  <span className="text-ink">{hero.vote_average.toFixed(1)} rating</span>
                ) : null}
              </div>

              <h1
                className="font-display font-bold leading-[0.95] tracking-[-0.03em] text-ink"
                style={{ fontSize: "clamp(2.5rem, 5vw, 4.4rem)" }}
              >
                {heroTitle}
              </h1>

              {hero.overview ? (
                <p className="line-clamp-3 max-w-[58ch] text-[15px] leading-relaxed text-ink/85">
                  {normalizeProseText(hero.overview)}
                </p>
              ) : null}

              <div className="flex flex-wrap items-center gap-3 pt-1">
                <Button variant="primary" size="lg" onClick={() => onOpenDetail(hero)}>
                  <Play size={16} aria-hidden="true" />
                  <span>Watch Now</span>
                </Button>
                <Button variant="secondary" size="lg" onClick={() => onOpenDetail(hero)}>
                  <Info size={16} aria-hidden="true" />
                  <span>View details</span>
                </Button>
              </div>
            </div>
          </div>
        </section>
      ) : null}

      <div className="mx-auto flex w-full max-w-7xl flex-col gap-12 px-6 pt-8 sm:px-10">
        {checkingNewEpisodes ? (
          <div
            role="status"
            aria-live="polite"
            className="flex items-center gap-2.5 rounded-[4px] border border-brass/30 bg-surface/80 px-4 py-2.5 text-[13px] text-ink"
          >
            <RefreshCw size={14} aria-hidden="true" className="animate-spin text-brass" />
            <span>Checking for new episodes…</span>
          </div>
        ) : null}

        {!checkingNewEpisodes && newEpisodes.length > 0 ? (
          <HomeGridSection
            title="New episodes"
            action={
              onRefreshNewEpisodes ? (
                <button
                  type="button"
                  onClick={onRefreshNewEpisodes}
                  className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
                >
                  Check again
                </button>
              ) : null
            }
          >
            <div className="grid grid-cols-1 gap-5 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
              {newEpisodes.map((alert) => {
                const artUrl = resolveMediaImageUrl(
                  alert.backdrop_path ?? alert.poster_path,
                  "w500",
                );
                const epTag = `S${alert.season_number} E${alert.episode_number}`;
                const alertItem: MediaItem = {
                  id: alert.tmdb_id,
                  media_type: "tv",
                  name: alert.title,
                  poster_path: alert.poster_path ?? null,
                  backdrop_path: alert.backdrop_path ?? null,
                };
                return (
                  <article key={`new-ep-${alert.tmdb_id}`} className="group relative flex flex-col gap-2">
                    <div className="relative aspect-video w-full overflow-hidden rounded-[4px] border border-brass/30 bg-surface">
                      <button
                        type="button"
                        aria-label={`Open ${alert.title} ${epTag}`}
                        onClick={() => onOpenDetail(alertItem)}
                        className="block h-full w-full text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass"
                      >
                        {artUrl ? (
                          <img
                            src={artUrl}
                            alt={alert.title}
                            className="h-full w-full object-cover transition-transform duration-200 ease-out group-hover:scale-[1.04]"
                          />
                        ) : (
                          <div className="grid h-full w-full place-items-center bg-elevated font-display text-[22px] font-semibold text-ink-muted">
                            {alert.title.slice(0, 2)}
                          </div>
                        )}
                      </button>

                      <span className="pointer-events-none absolute top-2.5 left-2.5 inline-flex items-center gap-1 rounded-[4px] bg-brass px-2 py-0.5 text-[11px] font-bold text-void tabular-nums">
                        <Sparkles size={11} aria-hidden="true" />
                        <span>New • {epTag}</span>
                      </span>

                      {onDismissNewEpisode ? (
                        <button
                          type="button"
                          aria-label={`Dismiss new episode alert for ${alert.title}`}
                          onClick={() => onDismissNewEpisode(alert.tmdb_id)}
                          className="absolute top-2.5 right-2.5 grid h-7 w-7 place-items-center rounded-full bg-void/80 text-ink-muted opacity-100 transition-opacity duration-150 hover:text-ink sm:opacity-0 sm:group-hover:opacity-100 sm:group-focus-within:opacity-100 focus-visible:opacity-100"
                        >
                          <X size={14} aria-hidden="true" />
                        </button>
                      ) : null}
                    </div>

                    <div>
                      <div className="truncate text-[14px] font-medium text-ink">{alert.title}</div>
                      <div className="truncate text-[12px] text-ink-muted tabular-nums">
                        {alert.episode_name} • {alert.air_date}
                      </div>
                    </div>
                  </article>
                );
              })}
            </div>
          </HomeGridSection>
        ) : null}

        {continueWatching.length > 0 ? (
          <HomeGridSection
            title="Continue watching"
            action={
              filteredContinueWatching.length > 4 ? (
                <button
                  type="button"
                  onClick={() => setShowAllContinue((prev) => !prev)}
                  className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
                >
                  {showAllContinue
                    ? "Show less"
                    : `Show all (${filteredContinueWatching.length})`}
                </button>
              ) : null
            }
          >
            <div
              role="group"
              aria-label="Watch history search and media type filter"
              className="flex flex-wrap items-center gap-2"
            >
              <div className="relative min-w-[200px] flex-1 sm:max-w-xs">
                <Search
                  size={14}
                  aria-hidden="true"
                  className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-ink-muted"
                />
                <input
                  type="text"
                  aria-label="Search watch history"
                  placeholder="Search watch history by title..."
                  value={historyQuery}
                  onChange={(e) => setHistoryQuery(e.target.value)}
                  className="h-8 w-full rounded-[4px] border border-white/15 bg-void pr-8 pl-8 text-[12px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
                />
                {historyQuery ? (
                  <button
                    type="button"
                    aria-label="Clear watch history search"
                    onClick={() => setHistoryQuery("")}
                    className="absolute top-1/2 right-2 -translate-y-1/2 text-ink-muted hover:text-ink"
                  >
                    <X size={13} aria-hidden="true" />
                  </button>
                ) : null}
              </div>

              <div
                role="group"
                aria-label="Watch history media type"
                className="inline-flex rounded-[4px] border border-white/15 bg-surface p-0.5"
              >
                {(
                  [
                    { value: "all", label: "All" },
                    { value: "Movie", label: "Movies" },
                    { value: "Tv", label: "Series" },
                  ] as const
                ).map((opt) => {
                  const selected = historyMediaType === opt.value;
                  return (
                    <button
                      key={opt.value}
                      type="button"
                      aria-pressed={selected}
                      onClick={() => setHistoryMediaType(opt.value)}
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
            </div>

            {filteredContinueWatching.length === 0 ? (
              <div
                role="status"
                className="rounded-[4px] border border-white/[0.08] bg-surface/40 px-6 py-12 text-center"
              >
                <p className="font-display text-[16px] font-semibold text-ink">
                  No matching items
                </p>
                <p className="mt-1 text-[13px] text-ink-muted">
                  Try a different title search or media type.
                </p>
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  className="mt-3"
                  onClick={clearHistoryFilters}
                >
                  Clear filters
                </Button>
              </div>
            ) : (
              <div className="grid grid-cols-1 gap-5 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
                {(showAllContinue
                  ? filteredContinueWatching
                  : filteredContinueWatching.slice(0, 4)
                ).map((entry) => {
                const cardTitle = entry.title || `Title #${entry.tmdb_id}`;
                const artUrl = resolveMediaImageUrl(
                  entry.backdrop_path ?? entry.poster_path,
                  "w500",
                );
                const pct =
                  entry.duration_secs > 0
                    ? Math.min(100, Math.max(4, Math.round((entry.position_secs / entry.duration_secs) * 100)))
                    : 15;
                const epTag =
                  entry.media_kind === "Tv"
                    ? `S${entry.season ?? 1} E${entry.episode ?? 1}`
                    : null;
                const subtitle = [
                  epTag,
                  entry.episode_name,
                  entry.duration_secs > 0
                    ? formatRemaining(entry.position_secs, entry.duration_secs)
                    : null,
                ]
                  .filter(Boolean)
                  .join(" • ");

                return (
                  <article key={entry.key} className="group relative flex flex-col gap-2">
                    <div className="relative aspect-video w-full overflow-hidden rounded-[4px] border border-white/10 bg-surface">
                      <button
                        type="button"
                        aria-label={`Continue ${cardTitle}`}
                        onClick={() => onOpenDetail(progressToMediaItem(entry))}
                        className="block h-full w-full text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass"
                      >
                        {artUrl ? (
                          <img
                            src={artUrl}
                            alt={cardTitle}
                            className="h-full w-full object-cover transition-transform duration-200 ease-out group-hover:scale-[1.04]"
                          />
                        ) : (
                          <div className="grid h-full w-full place-items-center bg-elevated font-display text-[22px] font-semibold text-ink-muted">
                            {cardTitle.slice(0, 2)}
                          </div>
                        )}
                        <div className="absolute inset-0 flex items-center justify-center bg-void/35 opacity-0 transition-opacity duration-200 group-hover:opacity-100">
                          <span className="grid h-11 w-11 place-items-center rounded-full bg-brass text-void shadow-lg">
                            <Play size={18} aria-hidden="true" />
                          </span>
                        </div>
                      </button>

                      {epTag ? (
                        <span className="pointer-events-none absolute top-2.5 left-2.5 rounded-[4px] bg-void/80 px-2 py-0.5 text-[11px] font-semibold text-ink tabular-nums">
                          {epTag}
                        </span>
                      ) : null}

                      {onRemoveContinueWatching ? (
                        <button
                          type="button"
                          aria-label={`Remove ${cardTitle} from Continue watching`}
                          onClick={() => onRemoveContinueWatching(entry.key)}
                          className="absolute top-2.5 right-2.5 grid h-7 w-7 place-items-center rounded-full bg-void/80 text-ink-muted opacity-100 transition-opacity duration-150 hover:text-ink sm:opacity-0 sm:group-hover:opacity-100 sm:group-focus-within:opacity-100 focus-visible:opacity-100"
                        >
                          <X size={14} aria-hidden="true" />
                        </button>
                      ) : null}

                      <div className="pointer-events-none absolute inset-x-0 bottom-0 h-1 bg-white/20">
                        <div className="h-full bg-brass" style={{ width: `${pct}%` }} />
                      </div>
                    </div>

                    <div>
                      <div className="truncate text-[14px] font-medium text-ink">{cardTitle}</div>
                      {subtitle ? (
                        <div className="truncate text-[12px] text-ink-muted tabular-nums">
                          {subtitle}
                        </div>
                      ) : null}
                    </div>
                  </article>
                );
                })}
              </div>
            )}
          </HomeGridSection>
        ) : null}

        {trendingAll.length > 0 ? (
          <HomeGridSection
            title="Trending today"
            action={
              <button
                type="button"
                onClick={onOpenExplore}
                className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
              >
                Explore all
              </button>
            }
          >
            <div className="grid grid-cols-2 gap-x-5 gap-y-7 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
              {trendingAll.slice(0, 10).map((item, idx) => (
                <div key={`rank-${item.media_type ?? "t"}-${item.id}`} className="relative">
                  <span
                    aria-hidden="true"
                    className="pointer-events-none absolute top-2 left-2 z-10 rounded-[4px] border border-white/15 bg-void/90 px-2 py-0.5 font-display text-[12px] font-bold text-brass tabular-nums"
                  >
                    #{idx + 1}
                  </span>
                  <MediaCard item={item} onSelect={onOpenDetail} />
                </div>
              ))}
            </div>
          </HomeGridSection>
        ) : null}

        {trendingMovies.length > 0 ? (
          <HomeGridSection
            title="Popular films"
            action={
              <>
                {trendingMovies.length > 5 ? (
                  <button
                    type="button"
                    onClick={() => setShowAllMovies((prev) => !prev)}
                    className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
                  >
                    {showAllMovies ? "Show less" : "Show more"}
                  </button>
                ) : null}
                <button
                  type="button"
                  onClick={onOpenExplore}
                  className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
                >
                  Explore all
                </button>
              </>
            }
          >
            <div className="grid grid-cols-2 gap-x-5 gap-y-7 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
              {(showAllMovies ? trendingMovies.slice(0, 10) : trendingMovies.slice(0, 5)).map(
                (item) => (
                  <MediaCard
                    key={`${item.media_type ?? "m"}-${item.id}`}
                    item={item}
                    onSelect={onOpenDetail}
                  />
                ),
              )}
            </div>
          </HomeGridSection>
        ) : null}

        {featureSpotlight ? (
          <section className="grid items-center gap-8 border-y border-white/[0.08] py-10 lg:grid-cols-[1.45fr_1fr]">
            <div className="aspect-video w-full overflow-hidden rounded-[6px] bg-surface">
              {spotlightBackdrop ? (
                <img
                  src={spotlightBackdrop}
                  alt={featureSpotlight.name ?? featureSpotlight.title ?? "Spotlight"}
                  className="h-full w-full object-cover"
                />
              ) : null}
            </div>
            <div className="flex flex-col items-start gap-4">
              <span className="text-[11px] font-semibold uppercase tracking-widest text-brass">
                Featured Spotlight
              </span>
              <h2 className="font-display text-[28px] font-semibold leading-tight text-ink">
                {featureSpotlight.name ?? featureSpotlight.title}
              </h2>
              <p className="line-clamp-4 max-w-[52ch] text-[15px] leading-relaxed text-ink-muted">
                {normalizeProseText(featureSpotlight.overview) ||
                  "Curated series and Japanese animation tracked across seasons."}
              </p>
              <div className="flex items-center gap-5 text-[13px] text-ink-muted tabular-nums">
                {(featureSpotlight.first_air_date ?? featureSpotlight.release_date) ? (
                  <span>
                    {(featureSpotlight.first_air_date ?? featureSpotlight.release_date ?? "").slice(
                      0,
                      4,
                    )}
                  </span>
                ) : null}
                {typeof featureSpotlight.vote_average === "number" &&
                featureSpotlight.vote_average > 0 ? (
                  <span className="text-brass">
                    {featureSpotlight.vote_average.toFixed(1)} rating
                  </span>
                ) : null}
              </div>
              <Button variant="secondary" onClick={() => onOpenDetail(featureSpotlight)}>
                Explore series
              </Button>
            </div>
          </section>
        ) : null}

        {trendingTv.length > 0 ? (
          <HomeGridSection
            title="Series and anime"
            action={
              <>
                {trendingTv.length > 5 ? (
                  <button
                    type="button"
                    onClick={() => setShowAllSeries((prev) => !prev)}
                    className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
                  >
                    {showAllSeries ? "Show less" : "Show more"}
                  </button>
                ) : null}
                <button
                  type="button"
                  onClick={onOpenExplore}
                  className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
                >
                  Explore all
                </button>
              </>
            }
          >
            <div className="grid grid-cols-2 gap-x-5 gap-y-7 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
              {(showAllSeries ? trendingTv.slice(0, 10) : trendingTv.slice(0, 5)).map((item) => (
                <MediaCard
                  key={`${item.media_type ?? "tv"}-${item.id}`}
                  item={item}
                  onSelect={onOpenDetail}
                />
              ))}
            </div>
          </HomeGridSection>
        ) : null}

        {animeSpotlight.length > 0 ? (
          <HomeGridSection
            title="Anime spotlight"
            action={
              <>
                {animeSpotlight.length > 5 ? (
                  <button
                    type="button"
                    onClick={() => setShowAllAnime((prev) => !prev)}
                    className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
                  >
                    {showAllAnime ? "Show less" : "Show more"}
                  </button>
                ) : null}
                <button
                  type="button"
                  onClick={onOpenExplore}
                  className="text-[13px] font-medium text-ink-muted transition-colors hover:text-brass"
                >
                  Explore all
                </button>
              </>
            }
          >
            <div className="grid grid-cols-2 gap-x-5 gap-y-7 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
              {(showAllAnime ? animeSpotlight.slice(0, 10) : animeSpotlight.slice(0, 5)).map(
                (item) => (
                  <MediaCard
                    key={`anime-${item.media_type ?? "a"}-${item.id}`}
                    item={item}
                    onSelect={onOpenDetail}
                  />
                ),
              )}
            </div>
          </HomeGridSection>
        ) : null}

        {!hero && trendingAll.length === 0 ? (
          <div className="flex flex-col items-start gap-4 border-t border-white/[0.08] pt-10">
            <h2 className="font-display text-[20px] font-semibold text-ink">
              Ready to browse
            </h2>
            <p className="max-w-[56ch] text-[15px] text-ink-muted">
              Connect a TMDB read access token in Settings or open Explore to browse by genre,
              year, and format.
            </p>
            <Button variant="primary" onClick={onOpenExplore}>
              Open Explore
            </Button>
          </div>
        ) : null}
      </div>
    </div>
  );
}
