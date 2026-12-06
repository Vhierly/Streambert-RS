import { resolveMediaImageUrl, type MediaItem } from "../types/catalog";

export interface MediaCardProps {
  item: MediaItem;
  onSelect: (item: MediaItem) => void;
}

function formatMeta(item: MediaItem): string {
  if (item.media_type === "person") {
    return item.known_for_department || "Person";
  }
  const dateStr = item.release_date ?? item.first_air_date ?? "";
  const year = dateStr.slice(0, 4);
  const kindLabel = item.is_anime
    ? "Anime"
    : item.media_type === "tv"
      ? "Series"
      : "Movie";

  return [year, kindLabel].filter(Boolean).join(" · ");
}

export function MediaCard({ item, onSelect }: MediaCardProps) {
  const title = item.title ?? item.name ?? "Untitled";
  const imageUrl = resolveMediaImageUrl(
    item.poster_path ?? item.profile_path ?? item.backdrop_path,
    "w500",
  );
  const meta = formatMeta(item);
  const hasRating = typeof item.vote_average === "number" && item.vote_average > 0;

  return (
    <button type="button" className="media-card" onClick={() => onSelect(item)}>
      <div className="media-card-poster-wrap">
        {imageUrl ? (
          <img
            src={imageUrl}
            alt={title}
            className="media-card-poster"
            loading="lazy"
          />
        ) : (
          <div
            className="media-card-poster"
            style={{
              display: "grid",
              placeItems: "center",
              color: "var(--text-muted)",
              fontSize: "1.5rem",
              fontWeight: 700,
            }}
          >
            {title.slice(0, 1).toUpperCase()}
          </div>
        )}
        {hasRating ? (
          <span className="media-card-rating">
            ★ {item.vote_average!.toFixed(1)}
          </span>
        ) : null}
      </div>
      <div className="media-card-body">
        <h3 className="media-card-title" title={title}>
          {title}
        </h3>
        {meta ? <span className="media-card-meta">{meta}</span> : null}
      </div>
    </button>
  );
}
