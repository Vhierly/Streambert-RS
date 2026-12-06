import { useRef } from "react";
import { ChevronLeft, ChevronRight, Info, Play, X } from "lucide-react";
import { MediaCard } from "@/components/MediaCard";
import { Button } from "@/components/ui/button";
import {
  resolveMediaImageUrl,
  type HomeTrendingResponse,
  type MediaItem,
} from "@/types/catalog";
import type { WatchProgress } from "@/types/player";

interface HomePageProps {
  data: HomeTrendingResponse | null;
  loading: boolean;
  continueWatching?: WatchProgress[];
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

function ScrollableRailSection({
  title,
  children,
}: {
  title: string;
  children: React.ReactNode;
}) {
  const railRef = useRef<HTMLDivElement | null>(null);

  function scrollByOffset(dir: -1 | 1) {
    railRef.current?.scrollBy?.({ left: dir * 640, behavior: "smooth" });
  }

  return (
    <section className="group/rail flex flex-col gap-4">
      <div className="flex items-center justify-between gap-4">
        <h2 className="font-display text-[20px] font-semibold text-ink">{title}</h2>
        <div className="hidden items-center gap-1.5 opacity-0 transition-opacity duration-200 group-hover/rail:opacity-100 sm:flex">
          <button
            type="button"
            aria-label={`Scroll ${title} left`}
            onClick={() => scrollByOffset(-1)}
            className="grid h-8 w-8 place-items-center rounded-[4px] border border-white/10 bg-surface/90 text-ink-muted transition-colors hover:border-white/25 hover:text-ink"
          >
            <ChevronLeft size={16} aria-hidden="true" />
          </button>
          <button
            type="button"
            aria-label={`Scroll ${title} right`}
            onClick={() => scrollByOffset(1)}
            className="grid h-8 w-8 place-items-center rounded-[4px] border border-white/10 bg-surface/90 text-ink-muted transition-colors hover:border-white/25 hover:text-ink"
          >
            <ChevronRight size={16} aria-hidden="true" />
          </button>
        </div>
      </div>
      <div
        ref={railRef}
        className="cinema-rail grid auto-cols-max grid-flow-col gap-5 overflow-x-auto pb-2 scroll-smooth"
      >
        {children}
      </div>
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
  onRemoveContinueWatching,
  onOpenDetail,
  onOpenExplore,
}: HomePageProps) {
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

  const trendingAll = data?.trending_all ?? [];
  const trendingMovies = data?.trending_movies ?? [];
  const trendingTv = data?.trending_tv ?? [];
  const animeSpotlight = [...trendingTv, ...trendingAll].filter(
    (item, idx, arr) => item.is_anime && arr.findIndex((o) => o.id === item.id) === idx,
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
                  {hero.overview}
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
        {continueWatching.length > 0 ? (
          <ScrollableRailSection title="Continue watching">
            {continueWatching.map((entry) => {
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
                <article
                  key={entry.key}
                  className="group relative flex w-[264px] shrink-0 flex-col gap-2 sm:w-[292px]"
                >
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
                        className="absolute top-2.5 right-2.5 grid h-7 w-7 place-items-center rounded-full bg-void/80 text-ink-muted opacity-0 transition-opacity duration-150 hover:text-ink group-hover:opacity-100"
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
          </ScrollableRailSection>
        ) : null}

        {trendingAll.length > 0 ? (
          <ScrollableRailSection title="Trending today">
            {trendingAll.slice(0, 10).map((item, idx) => (
              <div
                key={`rank-${item.media_type ?? "t"}-${item.id}`}
                className="group/rank flex items-end gap-1.5"
              >
                <span
                  aria-hidden="true"
                  className="select-none font-display text-[84px] font-extrabold leading-[0.76] tracking-tighter text-white/15 transition-colors duration-200 group-hover/rank:text-brass/45"
                >
                  {idx + 1}
                </span>
                <div className="w-[152px] sm:w-[168px]">
                  <MediaCard item={item} onSelect={onOpenDetail} />
                </div>
              </div>
            ))}
          </ScrollableRailSection>
        ) : null}

        {trendingMovies.length > 0 ? (
          <ScrollableRailSection title="Popular films">
            {trendingMovies.map((item) => (
              <div
                key={`${item.media_type ?? "m"}-${item.id}`}
                className="w-[164px] sm:w-[182px]"
              >
                <MediaCard item={item} onSelect={onOpenDetail} />
              </div>
            ))}
          </ScrollableRailSection>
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
              <p className="max-w-[52ch] text-[15px] leading-relaxed text-ink-muted">
                {featureSpotlight.overview ??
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
          <ScrollableRailSection title="Series and anime">
            {trendingTv.map((item) => (
              <div
                key={`${item.media_type ?? "tv"}-${item.id}`}
                className="w-[164px] sm:w-[182px]"
              >
                <MediaCard item={item} onSelect={onOpenDetail} />
              </div>
            ))}
          </ScrollableRailSection>
        ) : null}

        {animeSpotlight.length > 0 ? (
          <ScrollableRailSection title="Anime spotlight">
            {animeSpotlight.map((item) => (
              <div
                key={`anime-${item.media_type ?? "a"}-${item.id}`}
                className="w-[164px] sm:w-[182px]"
              >
                <MediaCard item={item} onSelect={onOpenDetail} />
              </div>
            ))}
          </ScrollableRailSection>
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
