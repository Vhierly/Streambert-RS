import { useEffect, useRef, useState } from "react";
import { ArrowLeft, X } from "lucide-react";
import { MediaCard } from "@/components/MediaCard";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { api } from "@/lib/ipc";
import {
  resolveMediaImageUrl,
  type MediaItem,
  type MediaKind,
  type TvSeasonDetail,
} from "@/types/catalog";

interface DetailPageProps {
  item: MediaItem;
  onBack: () => void;
  onSelectMedia: (next: MediaItem) => void;
}

interface CastMember {
  id: number;
  name?: string;
  character?: string;
  profile_path?: string | null;
}

function getMediaKind(item: MediaItem): MediaKind {
  if (item.media_type === "movie") {
    return "Movie";
  }
  if (item.media_type === "tv") {
    return "Tv";
  }
  return item.title ? "Movie" : "Tv";
}

function extractSeasons(detail: MediaItem | null): Array<{ number: number; label: string }> {
  if (!detail) {
    return [];
  }
  const seasons = Array.isArray(detail.seasons)
    ? detail.seasons.filter((s) => s.season_number > 0)
    : [];
  if (seasons.length > 0) {
    return seasons.map((s) => ({
      number: s.season_number,
      label: s.name || `Season ${s.season_number}`,
    }));
  }
  const total =
    typeof detail.number_of_seasons === "number" && detail.number_of_seasons > 0
      ? detail.number_of_seasons
      : 0;
  return Array.from({ length: total }, (_, idx) => ({
    number: idx + 1,
    label: `Season ${idx + 1}`,
  }));
}

export function DetailPage({ item, onBack, onSelectMedia }: DetailPageProps) {
  const isPerson = item.media_type === "person";
  const mediaKind = getMediaKind(item);

  const [detail, setDetail] = useState<MediaItem | null>(isPerson ? null : item);
  const [personProfile, setPersonProfile] = useState<MediaItem | null>(isPerson ? item : null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [selectedSeason, setSelectedSeason] = useState<number>(1);
  const [seasonDetail, setSeasonDetail] = useState<TvSeasonDetail | null>(null);
  const [seasonLoading, setSeasonLoading] = useState(false);
  const [seasonError, setSeasonError] = useState<string | null>(null);

  const [modalPerson, setModalPerson] = useState<CastMember | null>(null);
  const [modalPersonDetail, setModalPersonDetail] = useState<MediaItem | null>(null);
  const [modalPersonLoading, setModalPersonLoading] = useState(false);
  const [modalPersonError, setModalPersonError] = useState<string | null>(null);

  const detailReqRef = useRef(0);
  const seasonReqRef = useRef(0);
  const personReqRef = useRef(0);
  const episodesSectionRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    let active = true;
    const reqId = ++detailReqRef.current;
    personReqRef.current += 1;

    setLoading(true);
    setError(null);
    setSeasonDetail(null);
    setSeasonError(null);
    setModalPerson(null);
    setModalPersonDetail(null);

    async function load() {
      try {
        if (isPerson) {
          const person = await api.fetchPersonCredits(item.id);
          if (!active || reqId !== detailReqRef.current) {
            return;
          }
          setPersonProfile(person);
          setDetail(null);
        } else {
          const full = await api.fetchMediaDetail(mediaKind, item.id);
          if (!active || reqId !== detailReqRef.current) {
            return;
          }
          setDetail(full);
          setPersonProfile(null);
          const seasons = extractSeasons(full);
          if (seasons.length > 0) {
            setSelectedSeason(seasons[0].number);
          } else {
            setSelectedSeason(1);
          }
        }
      } catch (err) {
        if (!active || reqId !== detailReqRef.current) {
          return;
        }
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        if (active && reqId === detailReqRef.current) {
          setLoading(false);
        }
      }
    }

    void load();
    return () => {
      active = false;
    };
  }, [item.id, isPerson, mediaKind]);

  useEffect(() => {
    if (isPerson || mediaKind !== "Tv" || !detail) {
      return;
    }
    const seasons = extractSeasons(detail);
    if (seasons.length === 0) {
      return;
    }

    let active = true;
    const reqId = ++seasonReqRef.current;
    setSeasonLoading(true);
    setSeasonError(null);

    async function loadSeason() {
      try {
        const res = await api.fetchTvSeason(detail!.id, selectedSeason);
        if (!active || reqId !== seasonReqRef.current) {
          return;
        }
        setSeasonDetail(res);
      } catch (err) {
        if (!active || reqId !== seasonReqRef.current) {
          return;
        }
        setSeasonDetail(null);
        setSeasonError(err instanceof Error ? err.message : String(err));
      } finally {
        if (active && reqId === seasonReqRef.current) {
          setSeasonLoading(false);
        }
      }
    }

    void loadSeason();
    return () => {
      active = false;
    };
  }, [detail, isPerson, mediaKind, selectedSeason]);

  async function handleOpenCastMember(member: CastMember) {
    const reqId = ++personReqRef.current;
    setModalPerson(member);
    setModalPersonDetail(null);
    setModalPersonError(null);
    setModalPersonLoading(true);
    try {
      const full = await api.fetchPersonCredits(member.id);
      if (reqId !== personReqRef.current) {
        return;
      }
      setModalPersonDetail(full);
    } catch (err) {
      if (reqId !== personReqRef.current) {
        return;
      }
      setModalPersonError(err instanceof Error ? err.message : String(err));
    } finally {
      if (reqId === personReqRef.current) {
        setModalPersonLoading(false);
      }
    }
  }

  function closeCastModal() {
    personReqRef.current += 1;
    setModalPerson(null);
    setModalPersonDetail(null);
    setModalPersonError(null);
  }

  if (isPerson) {
    const p = personProfile ?? item;
    const portraitUrl = resolveMediaImageUrl(p.profile_path ?? p.poster_path, "w500");
    const creditsObj = (p.combined_credits ?? {}) as { cast?: MediaItem[]; crew?: MediaItem[] };
    const credits = [...(creditsObj.cast ?? []), ...(creditsObj.crew ?? [])];
    const uniqueCredits = credits.filter(
      (entry, index, arr) => arr.findIndex((other) => other.id === entry.id) === index,
    );
    const bio = (p.biography as string | undefined) || p.overview;

    return (
      <div className="mx-auto flex w-full max-w-7xl flex-col gap-10 px-6 pt-24 pb-20 sm:px-10">
        <div>
          <Button variant="ghost" size="sm" onClick={onBack} className="-ml-3">
            <ArrowLeft size={16} aria-hidden="true" />
            <span>Back</span>
          </Button>
        </div>

        <div className="grid gap-8 md:grid-cols-[200px_1fr] md:items-end">
          <div className="aspect-[2/3] w-full max-w-[200px] overflow-hidden rounded-[4px] bg-surface">
            {portraitUrl ? (
              <img src={portraitUrl} alt={p.name ?? "Person"} className="h-full w-full object-cover" />
            ) : null}
          </div>
          <div className="space-y-3">
            <h1 className="font-display text-[40px] font-bold leading-none text-ink">
              {p.name ?? p.title ?? "Person"}
            </h1>
            {p.known_for_department ? (
              <p className="text-[13px] text-ink-muted">{p.known_for_department}</p>
            ) : null}
            {bio ? (
              <p className="max-w-[62ch] text-[15px] leading-relaxed text-ink/85">{bio}</p>
            ) : null}
          </div>
        </div>

        {loading ? <p className="text-[15px] text-ink-muted">Loading filmography...</p> : null}
        {error ? (
          <div
            role="alert"
            className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
          >
            {error}
          </div>
        ) : null}

        {uniqueCredits.length > 0 ? (
          <section className="flex flex-col gap-6 border-t border-white/[0.08] pt-8">
            <h2 className="font-display text-[20px] font-semibold text-ink">Filmography</h2>
            <div className="grid grid-cols-2 gap-x-5 gap-y-8 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5">
              {uniqueCredits.map((credit) => (
                <MediaCard
                  key={`${credit.media_type ?? "c"}-${credit.id}`}
                  item={credit}
                  onSelect={onSelectMedia}
                />
              ))}
            </div>
          </section>
        ) : null}
      </div>
    );
  }

  const active = detail ?? item;
  const title = active.title ?? active.name ?? "Untitled";
  const backdropUrl = resolveMediaImageUrl(active.backdrop_path ?? active.poster_path, "w1280");
  const dateStr = active.release_date ?? active.first_air_date ?? "";
  const year = dateStr.slice(0, 4);
  const seasons = extractSeasons(detail);
  const anilistSeasons = Array.isArray(active.anilist_seasons) ? active.anilist_seasons : [];

  const creditsObj = (active.credits ?? {}) as { cast?: CastMember[] };
  const cast = Array.isArray(creditsObj.cast) ? creditsObj.cast.slice(0, 10) : [];

  const recsObj = (active.recommendations ?? {}) as { results?: MediaItem[] };
  const recommendations = Array.isArray(recsObj.results) ? recsObj.results.slice(0, 10) : [];

  const modalCreditsObj = (modalPersonDetail?.combined_credits ?? {}) as {
    cast?: MediaItem[];
    crew?: MediaItem[];
  };
  const modalCredits = [
    ...(modalCreditsObj.cast ?? []),
    ...(modalCreditsObj.crew ?? []),
  ].filter((entry, idx, arr) => arr.findIndex((o) => o.id === entry.id) === idx);
  const modalBio =
    (modalPersonDetail?.biography as string | undefined) || modalPersonDetail?.overview;

  const metaFacts: string[] = [];
  if (year) {
    metaFacts.push(year);
  }
  if (typeof active.runtime === "number" && active.runtime > 0) {
    metaFacts.push(`${active.runtime} min`);
  }
  if (seasons.length > 0) {
    metaFacts.push(`${seasons.length} ${seasons.length === 1 ? "season" : "seasons"}`);
  }
  if (Array.isArray(active.genres) && active.genres.length > 0) {
    metaFacts.push(
      active.genres
        .slice(0, 2)
        .map((g) => g.name)
        .join(", "),
    );
  }

  return (
    <div className="flex flex-col pb-20">
      <section className="relative flex min-h-[480px] w-full flex-col justify-between overflow-hidden bg-void pt-24 pb-10">
        {backdropUrl ? (
          <img
            src={backdropUrl}
            alt={title}
            className="absolute inset-0 h-full w-full object-cover object-center"
          />
        ) : null}
        <div
          aria-hidden="true"
          className="absolute inset-0 bg-gradient-to-t from-void via-void/45 to-void/30"
        />
        <div
          aria-hidden="true"
          className="absolute inset-0 bg-gradient-to-r from-void/90 via-void/35 to-transparent"
        />

        <div className="relative z-10 mx-auto w-full max-w-7xl px-6 sm:px-10">
          <Button
            variant="ghost"
            size="sm"
            onClick={onBack}
            className="-ml-3 text-ink/85 hover:text-ink"
          >
            <ArrowLeft size={16} aria-hidden="true" />
            <span>Back</span>
          </Button>
        </div>

        <div className="relative z-10 mx-auto w-full max-w-7xl px-6 pt-12 sm:px-10">
          <div className="max-w-2xl space-y-4">
            <h1
              className="font-display font-bold leading-[0.98] tracking-[-0.03em] text-ink"
              style={{ fontSize: "clamp(2.25rem, 4.5vw, 3.75rem)" }}
            >
              {title}
            </h1>

            <div className="flex flex-wrap items-center gap-x-6 gap-y-1 text-[13px] text-ink-muted tabular-nums">
              {metaFacts.map((fact) => (
                <span key={fact}>{fact}</span>
              ))}
              {typeof active.vote_average === "number" && active.vote_average > 0 ? (
                <span className="font-medium text-brass">
                  {active.vote_average.toFixed(1)} rating
                </span>
              ) : null}
            </div>

            {active.overview ? (
              <p className="max-w-[60ch] text-[15px] leading-relaxed text-ink/85">
                {active.overview}
              </p>
            ) : null}

            {mediaKind === "Tv" && seasons.length > 0 ? (
              <div className="pt-1">
                <Button
                  variant="primary"
                  onClick={() =>
                    episodesSectionRef.current?.scrollIntoView?.({ behavior: "smooth" })
                  }
                >
                  Browse episodes
                </Button>
              </div>
            ) : null}
          </div>
        </div>
      </section>

      <div className="mx-auto flex w-full max-w-7xl flex-col gap-12 px-6 pt-10 sm:px-10">
        {loading ? <p className="text-[15px] text-ink-muted">Loading details...</p> : null}
        {error ? (
          <div
            role="alert"
            className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
          >
            {error}
          </div>
        ) : null}

        {anilistSeasons.length > 0 ? (
          <section
            aria-label="AniList season guide"
            className="flex flex-col gap-4 border-t border-white/[0.08] pt-8"
          >
            <h2 className="font-display text-[20px] font-semibold text-ink">
              AniList Season Guide
            </h2>
            <div className="divide-y divide-white/[0.06] border-y border-white/[0.06]">
              {anilistSeasons.map((season) => (
                <div
                  key={season.id}
                  className="flex flex-wrap items-center justify-between gap-4 py-3 text-[15px]"
                >
                  <div className="flex items-baseline gap-4">
                    <span className="w-8 text-[13px] font-semibold text-brass tabular-nums">
                      S{season.season_num}
                    </span>
                    <span className="text-ink">{season.title}</span>
                  </div>
                  <div className="flex items-center gap-6 text-[13px] text-ink-muted tabular-nums">
                    {season.episodes ? <span>{season.episodes} episodes</span> : null}
                    {season.year < 9999 ? <span>{season.year}</span> : null}
                  </div>
                </div>
              ))}
            </div>
          </section>
        ) : null}

        {mediaKind === "Tv" && seasons.length > 0 ? (
          <section
            ref={episodesSectionRef}
            aria-label="Episodes"
            className="flex flex-col gap-6 border-t border-white/[0.08] pt-8"
          >
            <div className="flex flex-wrap items-center justify-between gap-4">
              <h2 className="font-display text-[20px] font-semibold text-ink">Episodes</h2>
              <Tabs
                value={String(selectedSeason)}
                onValueChange={(val) => setSelectedSeason(Number(val))}
              >
                <TabsList variant="underline" aria-label="TV seasons">
                  {seasons.map((season) => (
                    <TabsTrigger
                      key={season.number}
                      value={String(season.number)}
                      variant="underline"
                    >
                      {season.label}
                    </TabsTrigger>
                  ))}
                </TabsList>
              </Tabs>
            </div>

            {seasonError ? (
              <div
                role="alert"
                className="rounded-[4px] border border-red-400/25 bg-red-500/10 px-4 py-3 text-[13px] text-red-300"
              >
                {seasonError}
              </div>
            ) : null}

            {seasonLoading ? (
              <p className="text-[15px] text-ink-muted">Loading episodes...</p>
            ) : !seasonError && (!seasonDetail || seasonDetail.episodes.length === 0) ? (
              <p className="text-[15px] text-ink-muted">
                No episode metadata available for this season.
              </p>
            ) : seasonDetail ? (
              <div className="grid gap-8 md:grid-cols-2">
                {seasonDetail.episodes.map((ep) => {
                  const stillUrl = resolveMediaImageUrl(ep.still_path, "w500");
                  return (
                    <article key={ep.id} className="flex flex-col gap-3">
                      <div className="aspect-video w-full overflow-hidden rounded-[4px] bg-surface">
                        {stillUrl ? (
                          <img
                            src={stillUrl}
                            alt={ep.name}
                            className="h-full w-full object-cover"
                          />
                        ) : null}
                      </div>
                      <div className="flex items-baseline justify-between gap-3">
                        <h3 className="font-display text-[15px] font-semibold text-ink">
                          <span className="mr-2 text-brass tabular-nums">
                            {ep.episode_number}.
                          </span>
                          {ep.name}
                        </h3>
                        <span className="shrink-0 text-[13px] text-ink-muted tabular-nums">
                          {ep.runtime ? `${ep.runtime} min` : ep.air_date ?? ""}
                        </span>
                      </div>
                      {ep.overview ? (
                        <p className="max-w-[58ch] text-[13px] leading-relaxed text-ink-muted">
                          {ep.overview}
                        </p>
                      ) : null}
                    </article>
                  );
                })}
              </div>
            ) : null}
          </section>
        ) : null}

        {cast.length > 0 ? (
          <section
            aria-label="Cast"
            className="flex flex-col gap-5 border-t border-white/[0.08] pt-8"
          >
            <h2 className="font-display text-[20px] font-semibold text-ink">Cast</h2>
            <div className="cinema-rail grid auto-cols-[150px] grid-flow-col gap-5 overflow-x-auto pb-2">
              {cast.map((member) => {
                const profileUrl = resolveMediaImageUrl(member.profile_path, "w185");
                return (
                  <button
                    key={member.id}
                    type="button"
                    onClick={() => void handleOpenCastMember(member)}
                    className="group flex flex-col gap-2 bg-transparent p-0 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass rounded-[4px]"
                  >
                    <div className="aspect-[2/3] w-full overflow-hidden rounded-[4px] bg-surface">
                      {profileUrl ? (
                        <img
                          src={profileUrl}
                          alt={member.name ?? "Cast"}
                          className="h-full w-full object-cover transition-transform duration-200 ease-out group-hover:scale-[1.03]"
                        />
                      ) : (
                        <div className="grid h-full w-full place-items-center bg-elevated font-display text-[20px] font-semibold text-ink-muted">
                          {(member.name ?? "?").slice(0, 2)}
                        </div>
                      )}
                    </div>
                    <div>
                      <div className="truncate text-[15px] font-medium text-ink transition-colors duration-150 group-hover:text-brass">
                        {member.name ?? "Unknown"}
                      </div>
                      {member.character ? (
                        <div className="truncate text-[13px] text-ink-muted">
                          {member.character}
                        </div>
                      ) : null}
                    </div>
                  </button>
                );
              })}
            </div>
          </section>
        ) : null}

        {recommendations.length > 0 ? (
          <section
            aria-label="Recommendations"
            className="flex flex-col gap-5 border-t border-white/[0.08] pt-8"
          >
            <h2 className="font-display text-[20px] font-semibold text-ink">More like this</h2>
            <div className="cinema-rail grid auto-cols-[164px] grid-flow-col gap-5 overflow-x-auto pb-2 sm:auto-cols-[182px]">
              {recommendations.map((rec) => (
                <MediaCard
                  key={`${rec.media_type ?? "rec"}-${rec.id}`}
                  item={rec}
                  onSelect={onSelectMedia}
                />
              ))}
            </div>
          </section>
        ) : null}
      </div>

      <Dialog open={!!modalPerson} onOpenChange={(nextOpen) => (!nextOpen ? closeCastModal() : undefined)}>
        <DialogContent aria-label="Actor filmography" className="max-w-xl max-h-[82vh] overflow-y-auto">
          <div className="flex items-start justify-between gap-4">
            <DialogTitle>{modalPerson?.name ?? "Filmography"}</DialogTitle>
            <button
              type="button"
              aria-label="Close filmography"
              onClick={closeCastModal}
              className="rounded-[4px] p-1 text-ink-muted transition-colors duration-150 hover:text-ink"
            >
              <X size={18} aria-hidden="true" />
            </button>
          </div>

          {modalPersonLoading ? (
            <p className="mt-4 text-[15px] text-ink-muted">Loading filmography...</p>
          ) : modalPersonError ? (
            <div
              role="alert"
              className="mt-4 rounded-[4px] border border-red-400/25 bg-red-500/10 px-3.5 py-2.5 text-[13px] text-red-300"
            >
              {modalPersonError}
            </div>
          ) : (
            <div className="mt-4 flex flex-col gap-5">
              {modalBio ? (
                <p className="text-[15px] leading-relaxed text-ink-muted">{modalBio}</p>
              ) : null}

              {modalCredits.length === 0 ? (
                <p className="text-[13px] text-ink-muted">No credits found.</p>
              ) : (
                <div className="flex flex-col divide-y divide-white/[0.06] border-y border-white/[0.06]">
                  {modalCredits.map((credit) => {
                    const creditTitle = credit.title ?? credit.name ?? "Untitled";
                    const creditYear = (
                      credit.release_date ??
                      credit.first_air_date ??
                      ""
                    ).slice(0, 4);
                    return (
                      <button
                        key={`${credit.media_type ?? "mc"}-${credit.id}`}
                        type="button"
                        onClick={() => {
                          closeCastModal();
                          onSelectMedia(credit);
                        }}
                        className="flex w-full items-center justify-between gap-4 py-3 text-left transition-colors duration-150 hover:text-brass"
                      >
                        <span className="text-[15px] font-medium">{creditTitle}</span>
                        <span className="text-[13px] text-ink-muted tabular-nums">
                          {creditYear}
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}
