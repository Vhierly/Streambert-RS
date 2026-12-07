import { Clock } from "lucide-react";
import { getReleaseCountdown } from "@/lib/releaseCountdown";
import { resolveMediaImageUrl, type MediaItem } from "@/types/catalog";

interface MediaCardProps {
  item: MediaItem;
  onSelect: (item: MediaItem) => void;
}

function getDisplayTitle(item: MediaItem): string {
  return item.title ?? item.name ?? "Untitled";
}

function getSubtitleParts(item: MediaItem): { year: string; rating: string | null } {
  if (item.media_type === "person") {
    return {
      year: item.known_for_department ?? "Person",
      rating: null,
    };
  }
  const date = item.release_date ?? item.first_air_date ?? "";
  const year = date.slice(0, 4);
  const inferredKind =
    item.media_type === "tv" || (!item.media_type && !item.title && (!!item.name || !!item.first_air_date))
      ? "Series"
      : "Film";
  const label = item.is_anime ? "Anime" : inferredKind;
  const rating =
    typeof item.vote_average === "number" && item.vote_average > 0
      ? item.vote_average.toFixed(1)
      : null;

  return {
    year: year ? `${year}  ${label}` : label,
    rating,
  };
}

export function MediaCard({ item, onSelect }: MediaCardProps) {
  const title = getDisplayTitle(item);
  const imageUrl = resolveMediaImageUrl(
    item.poster_path ?? item.profile_path ?? item.backdrop_path,
    "w500",
  );
  const { year, rating } = getSubtitleParts(item);
  const countdown =
    item.media_type === "person"
      ? null
      : getReleaseCountdown(item.release_date ?? item.first_air_date, {
          kind:
            item.media_type === "tv" || (!item.media_type && !item.title && Boolean(item.name || item.first_air_date))
              ? "tv"
              : "movie",
          status: typeof item.status === "string" ? item.status : null,
        });

  return (
    <button
      type="button"
      onClick={() => onSelect(item)}
      aria-label={title}
      className="group flex w-full flex-col gap-2.5 bg-transparent p-0 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass rounded-[4px]"
    >
      <div className="relative aspect-[2/3] w-full overflow-hidden rounded-[4px] bg-surface">
        {countdown?.isUnreleased ? (
          <span className="pointer-events-none absolute top-2 left-2 z-10 inline-flex items-center gap-1 rounded-[4px] border border-brass/50 bg-void/85 px-2 py-0.5 text-[11px] font-semibold text-brass backdrop-blur-sm tabular-nums">
            <Clock size={11} aria-hidden="true" />
            <span>{countdown.shortBadge}</span>
          </span>
        ) : null}
        {imageUrl ? (
          <img
            src={imageUrl}
            alt={title}
            loading="lazy"
            className="h-full w-full object-cover transition-transform duration-200 ease-out group-hover:scale-[1.03]"
          />
        ) : (
          <div className="grid h-full w-full place-items-center bg-elevated font-display text-[20px] font-semibold text-ink-muted">
            {title.slice(0, 2)}
          </div>
        )}
      </div>

      <div className="flex flex-col gap-0.5 px-0.5">
        <div className="truncate text-[15px] font-medium leading-snug text-ink transition-colors duration-150 group-hover:text-brass">
          {title}
        </div>
        <div className="flex items-center justify-between gap-2 text-[13px] text-ink-muted tabular-nums">
          <span className="truncate">{year}</span>
          {rating ? <span className="shrink-0 text-brass">{rating}</span> : null}
        </div>
      </div>
    </button>
  );
}
