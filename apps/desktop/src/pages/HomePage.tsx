import { MediaCard } from "../components/MediaCard";
import {
  resolveMediaImageUrl,
  type HomeTrendingResponse,
  type MediaItem,
} from "../types/catalog";

export interface HomePageProps {
  data: HomeTrendingResponse | null;
  loading: boolean;
  onOpenDetail: (item: MediaItem) => void;
  onOpenExplore: () => void;
}

interface ShelfSpec {
  title: string;
  items: MediaItem[];
  showExploreAction?: boolean;
}

export function HomePage({
  data,
  loading,
  onOpenDetail,
  onOpenExplore,
}: HomePageProps) {
  if (loading && !data) {
    return (
      <div className="panel">
        <p style={{ margin: 0, color: "var(--text-muted)" }}>
          Loading curated catalog...
        </p>
      </div>
    );
  }

  const hero = data?.hero ?? null;
  const heroTitle = hero ? (hero.title ?? hero.name ?? "Featured Title") : "";
  const heroImageUrl = hero
    ? resolveMediaImageUrl(hero.backdrop_path ?? hero.poster_path, "w1280")
    : null;

  const shelves: ShelfSpec[] = [
    {
      title: "Trending Today",
      items: data?.trending_all ?? [],
      showExploreAction: true,
    },
    {
      title: "Popular Movies",
      items: data?.trending_movies ?? [],
    },
    {
      title: "Popular TV & Anime",
      items: data?.trending_tv ?? [],
    },
  ];

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "28px" }}>
      {hero ? (
        <section className="hero-banner" aria-label="Featured">
          {heroImageUrl ? (
            <img
              src={heroImageUrl}
              alt={heroTitle}
              className="hero-backdrop"
            />
          ) : null}
          <div className="hero-scrim" />
          <div className="hero-content">
            <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
              {typeof hero.vote_average === "number" && hero.vote_average > 0 ? (
                <span className="badge badge-gold">
                  ★ {hero.vote_average.toFixed(1)}
                </span>
              ) : null}
              {hero.is_anime ? (
                <span className="badge badge-crimson">Anime</span>
              ) : null}
              <span className="badge">Featured Spotlight</span>
            </div>
            <h1 className="hero-title">{heroTitle}</h1>
            {hero.overview ? (
              <p className="hero-overview">{hero.overview}</p>
            ) : null}
            <div style={{ display: "flex", gap: "10px", flexWrap: "wrap", marginTop: "4px" }}>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => onOpenDetail(hero)}
              >
                View Details
              </button>
              <button
                type="button"
                className="btn"
                onClick={onOpenExplore}
              >
                Explore Catalog
              </button>
            </div>
          </div>
        </section>
      ) : null}

      {shelves.map((shelf) => (
        <section key={shelf.title} className="shelf-section">
          <div className="shelf-header">
            <h2 className="shelf-title">{shelf.title}</h2>
            {shelf.showExploreAction ? (
              <button
                type="button"
                className="btn btn-ghost"
                onClick={onOpenExplore}
              >
                Explore Catalog →
              </button>
            ) : null}
          </div>
          {shelf.items.length > 0 ? (
            <div className="shelf-row">
              {shelf.items.map((item) => (
                <MediaCard
                  key={`${shelf.title}-${item.media_type ?? "m"}-${item.id}`}
                  item={item}
                  onSelect={onOpenDetail}
                />
              ))}
            </div>
          ) : (
            <div className="panel">
              <span style={{ color: "var(--text-muted)", fontSize: "0.9rem" }}>
                No titles available in this shelf yet.
              </span>
            </div>
          )}
        </section>
      ))}
    </div>
  );
}
