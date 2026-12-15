import { useMemo } from "react";
import { X } from "lucide-react";
import { ExpandableText } from "@/components/ExpandableText";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { formatPersonDate } from "@/lib/textFormat";
import { resolveMediaImageUrl, type MediaItem } from "@/types/catalog";

export interface PersonSummary {
  id: number;
  name?: string;
  character?: string;
  profile_path?: string | null;
}

interface PersonFilmographyModalProps {
  person: PersonSummary | null;
  detail: MediaItem | null;
  loading: boolean;
  error: string | null;
  onClose: () => void;
  onSelectMedia: (credit: MediaItem) => void;
}

function getCreditKindLabel(credit: MediaItem): string {
  if (credit.is_anime) {
    return "Anime";
  }
  if (credit.media_type === "tv" || (!credit.media_type && !credit.title && Boolean(credit.name))) {
    return "Series";
  }
  return "Film";
}

function getCreditSubtitle(credit: MediaItem): string | null {
  const character =
    typeof credit.character === "string" && credit.character.trim()
      ? credit.character.trim()
      : null;
  if (character) {
    return `as ${character}`;
  }
  const job = typeof credit.job === "string" && credit.job.trim() ? credit.job.trim() : null;
  return job;
}

export function PersonFilmographyModal({
  person,
  detail,
  loading,
  error,
  onClose,
  onSelectMedia,
}: PersonFilmographyModalProps) {
  const displayName = detail?.name ?? person?.name ?? "Filmography";
  const portraitUrl = resolveMediaImageUrl(
    detail?.profile_path ?? person?.profile_path,
    "w185",
  );
  const bio = (detail?.biography as string | undefined) || detail?.overview;

  const birthday = formatPersonDate(
    typeof detail?.birthday === "string" ? detail.birthday : null,
  );
  const deathday = formatPersonDate(
    typeof detail?.deathday === "string" ? detail.deathday : null,
  );
  const birthplace =
    typeof detail?.place_of_birth === "string" && detail.place_of_birth.trim()
      ? detail.place_of_birth.trim()
      : null;
  const department =
    typeof detail?.known_for_department === "string" && detail.known_for_department.trim()
      ? detail.known_for_department.trim()
      : null;

  const credits = useMemo(() => {
    const creditsObj = (detail?.combined_credits ?? {}) as {
      cast?: MediaItem[];
      crew?: MediaItem[];
    };
    const combined = [...(creditsObj.cast ?? []), ...(creditsObj.crew ?? [])];
    const deduped = combined.filter(
      (entry, idx, arr) =>
        arr.findIndex((o) => o.id === entry.id && o.media_type === entry.media_type) === idx,
    );
    return deduped
      .map((entry, idx) => ({ entry, idx }))
      .sort((a, b) => {
        const popA = typeof a.entry.popularity === "number" ? a.entry.popularity : 0;
        const popB = typeof b.entry.popularity === "number" ? b.entry.popularity : 0;
        if (popB !== popA) {
          return popB - popA;
        }
        const votesA = typeof a.entry.vote_count === "number" ? a.entry.vote_count : 0;
        const votesB = typeof b.entry.vote_count === "number" ? b.entry.vote_count : 0;
        if (votesB !== votesA) {
          return votesB - votesA;
        }
        return a.idx - b.idx;
      })
      .map((item) => item.entry);
  }, [detail]);

  const birthLabel = birthday
    ? deathday
      ? `Born ${birthday} – ${deathday}`
      : `Born ${birthday}`
    : null;

  return (
    <Dialog open={!!person} onOpenChange={(nextOpen) => (!nextOpen ? onClose() : undefined)}>
      <DialogContent
        aria-label="Actor filmography"
        className="flex max-h-[84vh] max-w-2xl flex-col overflow-hidden p-0"
      >
        <div className="flex items-start justify-between gap-4 border-b border-white/[0.08] bg-surface px-6 py-5">
          <div className="flex min-w-0 items-center gap-4">
            <div className="h-[76px] w-[54px] shrink-0 overflow-hidden rounded-[4px] border border-white/10 bg-elevated">
              {portraitUrl ? (
                <img
                  src={portraitUrl}
                  alt={displayName}
                  className="h-full w-full object-cover"
                />
              ) : (
                <div className="grid h-full w-full place-items-center font-display text-[17px] font-semibold text-ink-muted">
                  {displayName.slice(0, 2)}
                </div>
              )}
            </div>

            <div className="min-w-0 flex-1 space-y-1">
              <DialogTitle className="truncate text-[22px] font-bold leading-tight text-ink">
                {displayName}
              </DialogTitle>

              <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[12.5px] text-ink-muted">
                {department ? (
                  <span className="rounded-[3px] border border-white/10 bg-elevated px-1.5 py-0.5 text-[11px] font-medium text-ink/85">
                    {department}
                  </span>
                ) : null}
                {person?.character ? (
                  <span className="truncate text-brass/90">as {person.character}</span>
                ) : null}
                {birthLabel ? <span className="tabular-nums">{birthLabel}</span> : null}
                {birthplace ? (
                  <span className="max-w-[34ch] truncate" title={birthplace}>
                    {birthplace}
                  </span>
                ) : null}
              </div>
            </div>
          </div>

          <button
            type="button"
            aria-label="Close filmography"
            onClick={onClose}
            className="shrink-0 rounded-[4px] p-1.5 text-ink-muted transition-colors duration-150 hover:bg-white/[0.06] hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass"
          >
            <X size={18} aria-hidden="true" />
          </button>
        </div>

        <div className="cinema-scroll min-h-0 flex-1 overflow-y-auto px-6 py-5">
          {loading ? (
            <p className="py-6 text-[15px] text-ink-muted">Loading filmography...</p>
          ) : error ? (
            <div
              role="alert"
              className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-3.5 py-2.5 text-[13px] text-red-300"
            >
              {error}
            </div>
          ) : (
            <div className="flex flex-col gap-6">
              {bio ? (
                <section aria-label="Biography" className="space-y-2">
                  <h3 className="text-[11px] font-semibold uppercase tracking-[0.12em] text-brass/90">
                    Biography
                  </h3>
                  <ExpandableText
                    text={bio}
                    collapsedLines={4}
                    collapseThreshold={260}
                    expandLabel="Read full biography"
                    collapseLabel="Show less"
                    resetKey={person?.id}
                    textClassName="text-[14px] leading-[1.7] text-ink/80"
                  />
                </section>
              ) : null}

              <section aria-label="Filmography" className="space-y-2.5">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-[11px] font-semibold uppercase tracking-[0.12em] text-brass/90">
                    Filmography
                  </h3>
                  {credits.length > 0 ? (
                    <span className="text-[12px] text-ink-muted tabular-nums">
                      {credits.length} {credits.length === 1 ? "title" : "titles"}
                    </span>
                  ) : null}
                </div>

                {credits.length === 0 ? (
                  <p className="text-[13px] text-ink-muted">No credits found.</p>
                ) : (
                  <div className="flex flex-col divide-y divide-white/[0.06] border-y border-white/[0.06]">
                    {credits.map((credit) => {
                      const creditTitle = credit.title ?? credit.name ?? "Untitled";
                      const creditYear = (
                        credit.release_date ??
                        credit.first_air_date ??
                        ""
                      ).slice(0, 4);
                      const posterUrl = resolveMediaImageUrl(
                        credit.poster_path ?? credit.backdrop_path,
                        "w185",
                      );
                      const subtitle = getCreditSubtitle(credit);
                      const kindLabel = getCreditKindLabel(credit);
                      const rating =
                        typeof credit.vote_average === "number" && credit.vote_average > 0
                          ? credit.vote_average.toFixed(1)
                          : null;

                      return (
                        <button
                          key={`${credit.media_type ?? "mc"}-${credit.id}`}
                          type="button"
                          onClick={() => {
                            onClose();
                            onSelectMedia(credit);
                          }}
                          className="group flex w-full items-center justify-between gap-3 py-2.5 text-left transition-colors duration-150 hover:bg-white/[0.03] px-1.5 -mx-1.5 rounded-[4px] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass"
                        >
                          <div className="flex min-w-0 flex-1 items-center gap-3">
                            <div className="h-12 w-8 shrink-0 overflow-hidden rounded-[3px] bg-elevated">
                              {posterUrl ? (
                                <img
                                  src={posterUrl}
                                  alt=""
                                  loading="lazy"
                                  className="h-full w-full object-cover"
                                />
                              ) : (
                                <div className="grid h-full w-full place-items-center font-display text-[11px] font-semibold text-ink-muted">
                                  {creditTitle.slice(0, 2)}
                                </div>
                              )}
                            </div>

                            <div className="min-w-0 flex-1">
                              <div className="truncate text-[14.5px] font-medium text-ink transition-colors duration-150 group-hover:text-brass">
                                {creditTitle}
                              </div>
                              {subtitle ? (
                                <div className="truncate text-[12px] text-ink-muted">
                                  {subtitle}
                                </div>
                              ) : null}
                            </div>
                          </div>

                          <div className="flex shrink-0 items-center gap-2.5 text-[12px] text-ink-muted tabular-nums">
                            <span className="rounded-[3px] border border-white/10 bg-elevated px-1.5 py-0.5 text-[11px]">
                              {kindLabel}
                            </span>
                            {rating ? <span className="text-brass">{rating}</span> : null}
                            {creditYear ? <span className="w-9 text-right">{creditYear}</span> : null}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                )}
              </section>
            </div>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}
