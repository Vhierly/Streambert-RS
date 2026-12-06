import { MediaCard } from "@/components/MediaCard";
import { Button } from "@/components/ui/button";
import {
  resolveMediaImageUrl,
  type HomeTrendingResponse,
  type MediaItem,
} from "@/types/catalog";

interface HomePageProps {
  data: HomeTrendingResponse | null;
  loading: boolean;
  onOpenDetail: (item: MediaItem) => void;
  onOpenExplore: () => void;
}

function ShelfRow({
  title,
  items,
  onSelect,
}: {
  title: string;
  items: MediaItem[];
  onSelect: (item: MediaItem) => void;
}) {
  if (items.length === 0) {
    return null;
  }

  return (
    <section className="flex flex-col gap-5">
      <h2 className="font-display text-[20px] font-semibold text-ink">{title}</h2>
      <div className="cinema-rail grid auto-cols-[164px] grid-flow-col gap-5 overflow-x-auto pb-2 sm:auto-cols-[182px]">
        {items.map((item) => (
          <MediaCard
            key={`${item.media_type ?? "m"}-${item.id}`}
            item={item}
            onSelect={onSelect}
          />
        ))}
      </div>
    </section>
  );
}

export function HomePage({
  data,
  loading,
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

  const featureSpotlight =
    data?.trending_tv.find((item) => item.is_anime) ?? data?.trending_tv?.[0] ?? null;
  const spotlightBackdrop = featureSpotlight
    ? resolveMediaImageUrl(featureSpotlight.backdrop_path ?? featureSpotlight.poster_path, "w1280")
    : null;

  return (
    <div className="flex flex-col pb-20">
      {hero ? (
        <section className="relative flex min-h-[580px] h-[74vh] max-h-[680px] w-full items-end overflow-hidden bg-void">
          {heroBackdrop ? (
            <img
              src={heroBackdrop}
              alt={heroTitle}
              className="absolute inset-0 h-full w-full object-cover object-center"
            />
          ) : null}
          <div
            aria-hidden="true"
            className="absolute inset-0 bg-gradient-to-t from-void via-void/35 to-void/30"
          />
          <div
            aria-hidden="true"
            className="absolute inset-0 bg-gradient-to-r from-void/90 via-void/35 to-transparent"
          />

          <div className="relative z-10 mx-auto w-full max-w-7xl px-6 pb-12 sm:px-10">
            <div className="max-w-xl space-y-4">
              <h1
                className="font-display font-bold leading-[0.96] tracking-[-0.03em] text-ink"
                style={{ fontSize: "clamp(2.75rem, 5.2vw, 4.5rem)" }}
              >
                {heroTitle}
              </h1>
              {hero.overview ? (
                <p className="max-w-[56ch] text-[15px] leading-relaxed text-ink/85">
                  {hero.overview}
                </p>
              ) : null}
              <div className="pt-1">
                <Button variant="primary" size="lg" onClick={() => onOpenDetail(hero)}>
                  View details
                </Button>
              </div>
            </div>
          </div>
        </section>
      ) : null}

      <div className="mx-auto flex w-full max-w-7xl flex-col gap-14 px-6 pt-10 sm:px-10">
        <ShelfRow
          title="Trending today"
          items={data?.trending_all ?? []}
          onSelect={onOpenDetail}
        />

        {featureSpotlight ? (
          <section className="grid items-center gap-8 border-y border-white/[0.08] py-12 lg:grid-cols-[1.4fr_1fr]">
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

        <ShelfRow
          title="Popular films"
          items={data?.trending_movies ?? []}
          onSelect={onOpenDetail}
        />

        <ShelfRow
          title="Series and anime"
          items={data?.trending_tv ?? []}
          onSelect={onOpenDetail}
        />

        {!hero && (data?.trending_all?.length ?? 0) === 0 ? (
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
