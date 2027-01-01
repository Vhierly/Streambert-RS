import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Clock,
  Download,
  Film,
  Play,
  Search,
} from "lucide-react";
import { BatchDownloadModal } from "@/components/BatchDownloadModal";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { ExpandableText } from "@/components/ExpandableText";
import { MediaCard } from "@/components/MediaCard";
import {
  PersonFilmographyModal,
  type PersonSummary,
} from "@/components/PersonFilmographyModal";
import { StreamSourceModal } from "@/components/StreamSourceModal";
import { TrailerModal } from "@/components/TrailerModal";
import { Button } from "@/components/ui/button";

const VideoPlayerModal = lazy(() =>
  import("@/components/VideoPlayerModal").then((m) => ({ default: m.VideoPlayerModal })),
);
import { api } from "@/lib/ipc";
import { formatPersonDate, normalizeProseText } from "@/lib/textFormat";
import {
  getEpisodeReleaseCountdown,
  getReleaseCountdown,
} from "@/lib/releaseCountdown";
import {
  resolveMediaImageUrl,
  type MediaItem,
  type MediaKind,
  type TvEpisode,
  type TvSeasonDetail,
} from "@/types/catalog";
import type {
  ExternalPlayerInfo,
  PlaybackSession,
  WatchProgress,
} from "@/types/player";
import type { LibraryEntry, LibraryStatus } from "@/types/library";

interface DetailPageProps {
  item: MediaItem;
  onBack: () => void;
  onSelectMedia: (next: MediaItem) => void;
  onDownloadQueued?: () => void;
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

const MAX_FILTERED_EPISODES_DISPLAY = 50;

function getEpisodePageSize(totalEpisodes: number): number {
  if (totalEpisodes > 250) {
    return 50;
  }
  if (totalEpisodes > 60) {
    return 25;
  }
  return 12;
}

export function DetailPage({ item, onBack, onSelectMedia, onDownloadQueued }: DetailPageProps) {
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

  const [modalPerson, setModalPerson] = useState<PersonSummary | null>(null);
  const [modalPersonDetail, setModalPersonDetail] = useState<MediaItem | null>(null);
  const [modalPersonLoading, setModalPersonLoading] = useState(false);
  const [modalPersonError, setModalPersonError] = useState<string | null>(null);

  const [externalPlayers, setExternalPlayers] = useState<ExternalPlayerInfo[]>([]);
  const [movieProgress, setMovieProgress] = useState<WatchProgress | null>(null);
  const [tvProgressMap, setTvProgressMap] = useState<Record<string, WatchProgress>>({});
  const [latestTvProgress, setLatestTvProgress] = useState<WatchProgress | null>(null);
  const [episodeFilter, setEpisodeFilter] = useState("");
  const [episodePageIdx, setEpisodePageIdx] = useState<number | "all">(0);
  const [episodeJump, setEpisodeJump] = useState("");
  const [sourcePickerTarget, setSourcePickerTarget] = useState<{
    season?: number;
    episode?: number;
    subtitleLabel?: string;
    episodeName?: string;
    durationHintSecs?: number | null;
  } | null>(null);
  const [playbackSession, setPlaybackSession] = useState<PlaybackSession | null>(null);
  const [trailerOpen, setTrailerOpen] = useState(false);
  const [batchDownloadOpen, setBatchDownloadOpen] = useState(false);
  const [libraryEntry, setLibraryEntry] = useState<LibraryEntry | null>(null);
  const [libraryStatus, setLibraryStatus] = useState<LibraryStatus | "">("");
  const [nowTick, setNowTick] = useState<number>(() => Date.now());

  const detailReqRef = useRef(0);
  const libraryStatusReqRef = useRef(0);
  const seasonReqRef = useRef(0);
  const personReqRef = useRef(0);
  const episodesSectionRef = useRef<HTMLElement | null>(null);

  const refreshWatchProgress = useCallback(() => {
    if (isPerson) {
      return;
    }
    const reqId = detailReqRef.current;
    if (mediaKind === "Movie") {
      api
        .getWatchProgress("Movie", item.id)
        .then((saved) => {
          if (reqId === detailReqRef.current) {
            setMovieProgress(saved);
          }
        })
        .catch(() => {});
      return;
    }
    api
      .listWatchProgress()
      .then((all) => {
        if (reqId !== detailReqRef.current) {
          return;
        }
        const matching = all.filter(
          (entry) => entry.media_kind === "Tv" && entry.tmdb_id === item.id,
        );
        const map: Record<string, WatchProgress> = {};
        for (const entry of matching) {
          map[`${entry.season ?? 1}:${entry.episode ?? 1}`] = entry;
        }
        setTvProgressMap(map);
        setLatestTvProgress(matching[0] ?? null);
      })
      .catch(() => {});
  }, [isPerson, mediaKind, item.id]);

  function selectSeason(seasonNum: number) {
    setSelectedSeason(seasonNum);
    setEpisodeFilter("");
    setEpisodePageIdx(0);
    setEpisodeJump("");
  }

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
    setSourcePickerTarget(null);
    setPlaybackSession(null);
    setTrailerOpen(false);
    setBatchDownloadOpen(false);
    setLibraryEntry(null);
    setLibraryStatus("");
    setMovieProgress(null);
    setTvProgressMap({});
    setLatestTvProgress(null);
    setEpisodeFilter("");
    setEpisodePageIdx(0);
    setEpisodeJump("");

    api
      .detectExternalPlayers()
      .then((players) => {
        if (active && reqId === detailReqRef.current) {
          setExternalPlayers(players);
        }
      })
      .catch(() => {});

    if (!isPerson) {
      refreshWatchProgress();
      const canonicalId = `tmdb:${mediaKind === "Tv" ? "tv" : "movie"}:${item.id}`;
      const statusSeq = libraryStatusReqRef.current;
      api
        .getLibraryEntry(canonicalId)
        .then((saved) => {
          if (
            active &&
            reqId === detailReqRef.current &&
            statusSeq === libraryStatusReqRef.current
          ) {
            setLibraryEntry(saved);
            setLibraryStatus(saved?.status ?? "");
          }
        })
        .catch(() => {});
    }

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
  }, [item.id, isPerson, mediaKind, refreshWatchProgress]);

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
    setModalPerson({
      id: member.id,
      name: member.name,
      character: member.character,
      profile_path: member.profile_path,
    });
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

  const active = detail ?? item;
  const title = active.title ?? active.name ?? "Untitled";
  const backdropUrl = resolveMediaImageUrl(active.backdrop_path ?? active.poster_path, "w1280");
  const dateStr = active.release_date ?? active.first_air_date ?? "";
  const year = dateStr.slice(0, 4);
  const nowDate = useMemo(() => new Date(nowTick), [nowTick]);
  const titleCountdown = useMemo(
    () =>
      isPerson
        ? null
        : getReleaseCountdown(dateStr, {
            now: nowDate,
            kind: mediaKind === "Tv" ? "tv" : "movie",
            status: typeof active.status === "string" ? active.status : null,
          }),
    [isPerson, dateStr, nowDate, mediaKind, active.status],
  );
  const seasons = extractSeasons(detail);
  const anilistSeasons = useMemo(
    () => (Array.isArray(active.anilist_seasons) ? active.anilist_seasons : []),
    [active.anilist_seasons],
  );
  const activeAniListSeason = useMemo(
    () =>
      anilistSeasons.find((s) => s.season_num === selectedSeason) ??
      (selectedSeason === 1 ? anilistSeasons[0] ?? null : null),
    [anilistSeasons, selectedSeason],
  );
  const lastEpisodeToAir = active.last_episode_to_air ?? null;

  const allSeasonEpisodes = useMemo(
    () => seasonDetail?.episodes ?? [],
    [seasonDetail?.episodes],
  );
  const hasAnyUnreleased = useMemo(
    () =>
      !isPerson &&
      (Boolean(titleCountdown?.isUnreleased) ||
        allSeasonEpisodes.some((ep) => {
          const epProgress = tvProgressMap[`${ep.season_number}:${ep.episode_number}`];
          const hasProgress = Boolean(epProgress && epProgress.duration_secs > 0);
          return Boolean(
            getEpisodeReleaseCountdown({
              episodeNumber: ep.episode_number,
              seasonNumber: ep.season_number,
              airDate: ep.air_date,
              hasProgress,
              now: nowDate,
              anilistSeason: activeAniListSeason,
              lastEpisodeToAir,
            })?.isUnreleased,
          );
        })),
    [
      isPerson,
      titleCountdown,
      allSeasonEpisodes,
      tvProgressMap,
      nowDate,
      activeAniListSeason,
      lastEpisodeToAir,
    ],
  );

  useEffect(() => {
    if (isPerson || !hasAnyUnreleased) {
      return;
    }
    const timer = window.setInterval(() => setNowTick(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, [isPerson, hasAnyUnreleased]);

  const episodePageSize = getEpisodePageSize(allSeasonEpisodes.length);
  const allowShowAll = allSeasonEpisodes.length <= 60;
  const episodeChunks = useMemo(() => {
    const chunks: Array<{ index: number; label: string; start: number; end: number }> = [];
    for (let i = 0; i < allSeasonEpisodes.length; i += episodePageSize) {
      const end = Math.min(allSeasonEpisodes.length, i + episodePageSize);
      const firstNum = allSeasonEpisodes[i]?.episode_number ?? i + 1;
      const lastNum = allSeasonEpisodes[end - 1]?.episode_number ?? end;
      chunks.push({
        index: chunks.length,
        label: `${firstNum}-${lastNum}`,
        start: i,
        end,
      });
    }
    return chunks;
  }, [allSeasonEpisodes, episodePageSize]);
  const effectivePageIdx: number | "all" = useMemo(() => {
    if (episodePageIdx === "all") {
      return allowShowAll ? "all" : 0;
    }
    return Math.min(episodePageIdx, Math.max(0, episodeChunks.length - 1));
  }, [episodePageIdx, allowShowAll, episodeChunks.length]);
  const { visibleEpisodes, filteredTotalCount } = useMemo(() => {
    const q = episodeFilter.trim().toLowerCase();
    if (q) {
      const matches = allSeasonEpisodes.filter(
        (ep) =>
          String(ep.episode_number).includes(q) ||
          ep.name.toLowerCase().includes(q) ||
          (ep.overview ?? "").toLowerCase().includes(q),
      );
      return {
        visibleEpisodes: matches.slice(0, MAX_FILTERED_EPISODES_DISPLAY),
        filteredTotalCount: matches.length,
      };
    }
    if (effectivePageIdx !== "all" && episodeChunks[effectivePageIdx]) {
      const ch = episodeChunks[effectivePageIdx];
      return {
        visibleEpisodes: allSeasonEpisodes.slice(ch.start, ch.end),
        filteredTotalCount: 0,
      };
    }
    return {
      visibleEpisodes: allSeasonEpisodes,
      filteredTotalCount: 0,
    };
  }, [allSeasonEpisodes, episodeFilter, effectivePageIdx, episodeChunks]);

  if (isPerson) {
    const p = personProfile ?? item;
    const portraitUrl = resolveMediaImageUrl(p.profile_path ?? p.poster_path, "w500");
    const creditsObj = (p.combined_credits ?? {}) as { cast?: MediaItem[]; crew?: MediaItem[] };
    const credits = [...(creditsObj.cast ?? []), ...(creditsObj.crew ?? [])];
    const uniqueCredits = credits.filter(
      (entry, index, arr) =>
        arr.findIndex(
          (other) => other.id === entry.id && other.media_type === entry.media_type,
        ) === index,
    );
    const bio = (p.biography as string | undefined) || p.overview;
    const personBirthday = formatPersonDate(
      typeof p.birthday === "string" ? p.birthday : null,
    );
    const personDeathday = formatPersonDate(
      typeof p.deathday === "string" ? p.deathday : null,
    );
    const personBirthplace =
      typeof p.place_of_birth === "string" && p.place_of_birth.trim()
        ? p.place_of_birth.trim()
        : null;
    const personBirthLabel = personBirthday
      ? personDeathday
        ? `Born ${personBirthday} – ${personDeathday}`
        : `Born ${personBirthday}`
      : null;

    return (
      <div className="mx-auto flex w-full max-w-7xl flex-col gap-10 px-6 pt-24 pb-20 sm:px-10">
        <div>
          <Button variant="ghost" size="sm" onClick={onBack} className="-ml-3">
            <ArrowLeft size={16} aria-hidden="true" />
            <span>Back</span>
          </Button>
        </div>

        <div className="grid gap-8 md:grid-cols-[200px_1fr] md:items-start">
          <div className="aspect-[2/3] w-full max-w-[200px] overflow-hidden rounded-[4px] bg-surface">
            {portraitUrl ? (
              <img src={portraitUrl} alt={p.name ?? "Person"} className="h-full w-full object-cover" />
            ) : null}
          </div>
          <div className="min-w-0 space-y-3">
            <h1 className="font-display text-[40px] font-bold leading-none text-ink">
              {p.name ?? p.title ?? "Person"}
            </h1>
            {p.known_for_department || personBirthLabel || personBirthplace ? (
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px] text-ink-muted">
                {p.known_for_department ? (
                  <span className="rounded-[3px] border border-white/10 bg-surface px-2 py-0.5 text-[12px] font-medium text-ink/85">
                    {p.known_for_department}
                  </span>
                ) : null}
                {personBirthLabel ? <span className="tabular-nums">{personBirthLabel}</span> : null}
                {personBirthplace ? <span>{personBirthplace}</span> : null}
              </div>
            ) : null}
            {bio ? (
              <ExpandableText
                text={bio}
                collapsedLines={5}
                collapseThreshold={320}
                expandLabel="Read full biography"
                collapseLabel="Show less"
                resetKey={p.id}
                className="max-w-[65ch] pt-1"
                textClassName="text-[15px] leading-[1.7] text-ink/85"
              />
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
            <div className="flex items-baseline justify-between gap-4">
              <h2 className="font-display text-[20px] font-semibold text-ink">Filmography</h2>
              <span className="text-[12px] text-ink-muted tabular-nums">
                {uniqueCredits.length} {uniqueCredits.length === 1 ? "title" : "titles"}
              </span>
            </div>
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

  const creditsObj = (active.credits ?? {}) as { cast?: CastMember[] };
  const cast = Array.isArray(creditsObj.cast) ? creditsObj.cast.slice(0, 10) : [];

  const recsObj = (active.recommendations ?? {}) as { results?: MediaItem[] };
  const recommendations = Array.isArray(recsObj.results) ? recsObj.results.slice(0, 10) : [];

  const externalIds = (active.external_ids ?? {}) as { imdb_id?: string | null };
  const imdbId = externalIds.imdb_id ?? (active as { imdb_id?: string | null }).imdb_id ?? null;
  const pickerSeasonNum = sourcePickerTarget?.season ?? selectedSeason;
  const pickerAniListSeason =
    anilistSeasons.find((s) => s.season_num === pickerSeasonNum) ??
    (pickerSeasonNum === 1 ? anilistSeasons[0] ?? null : null);
  const activeMalId = pickerAniListSeason?.mal_id ?? null;
  const activeAnilistId = pickerAniListSeason?.id ?? null;
  const rawTotalEpisodes = (active as { number_of_episodes?: unknown }).number_of_episodes;
  const totalEpisodes =
    mediaKind === "Movie"
      ? 1
      : typeof rawTotalEpisodes === "number" && Number.isFinite(rawTotalEpisodes) && rawTotalEpisodes > 0
        ? rawTotalEpisodes
        : pickerAniListSeason?.episodes ?? null;

  const videosObj = (active.videos ?? {}) as {
    results?: Array<{ key?: string; site?: string; type?: string; official?: boolean }>;
  };
  const youtubeVideos = Array.isArray(videosObj.results)
    ? videosObj.results.filter((v) => v.site === "YouTube" && Boolean(v.key))
    : [];
  const bestTrailer =
    youtubeVideos.find((v) => v.type === "Trailer" && v.official) ??
    youtubeVideos.find((v) => v.type === "Trailer") ??
    youtubeVideos.find((v) => v.type === "Teaser") ??
    youtubeVideos[0];
  const trailerKey = bestTrailer?.key ?? null;

  const firstEpisode: TvEpisode | undefined = seasonDetail?.episodes?.[0];
  const resumeTvEntry =
    mediaKind === "Tv" && latestTvProgress && latestTvProgress.position_secs > 10
      ? latestTvProgress
      : null;

  function handleJumpToEpisode(e: React.FormEvent) {
    e.preventDefault();
    const targetNum = Number.parseInt(episodeJump.trim(), 10);
    if (!Number.isFinite(targetNum) || targetNum < 1 || allSeasonEpisodes.length === 0) {
      return;
    }
    let idx = allSeasonEpisodes.findIndex((ep) => ep.episode_number === targetNum);
    if (idx < 0) {
      idx = Math.min(allSeasonEpisodes.length - 1, Math.max(0, targetNum - 1));
    }
    const chunkIdx = Math.floor(idx / episodePageSize);
    setEpisodeFilter("");
    setEpisodePageIdx(chunkIdx);
    setEpisodeJump("");
  }
  const activePlaybackSeason = playbackSession?.season ?? selectedSeason;
  const nextEpisodeAfterActive: TvEpisode | undefined =
    mediaKind === "Tv" &&
    playbackSession?.episode &&
    seasonDetail?.episodes &&
    seasonDetail.season_number === activePlaybackSeason
      ? seasonDetail.episodes.find(
          (ep) =>
            (ep.season_number ?? seasonDetail.season_number) === activePlaybackSeason &&
            ep.episode_number === playbackSession.episode! + 1,
        )
      : undefined;

  function openWatchPicker(ep?: TvEpisode) {
    if (mediaKind === "Movie") {
      setSourcePickerTarget({
        durationHintSecs:
          typeof active.runtime === "number" && active.runtime > 0 ? active.runtime * 60 : null,
      });
      return;
    }
    const targetEp = ep ?? firstEpisode;
    const epSeason = targetEp?.season_number ?? selectedSeason;
    const epNum = targetEp?.episode_number ?? 1;
    setSourcePickerTarget({
      season: epSeason,
      episode: epNum,
      subtitleLabel: targetEp ? `S${epSeason} E${epNum} — ${targetEp.name}` : `S${epSeason} E${epNum}`,
      episodeName: targetEp?.name,
      durationHintSecs: targetEp?.runtime ? targetEp.runtime * 60 : null,
    });
  }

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

            {titleCountdown?.isUnreleased ? (
              <div className="inline-flex flex-wrap items-center gap-2 rounded-[4px] border border-brass/50 bg-void/80 px-3 py-1.5 text-[12.5px] font-semibold text-brass backdrop-blur-sm tabular-nums">
                <Clock size={14} aria-hidden="true" />
                <span>Unreleased</span>
                <span aria-hidden="true" className="text-brass/50">•</span>
                <span>{titleCountdown.countdownText}</span>
                {titleCountdown.formattedDate ? (
                  <>
                    <span aria-hidden="true" className="text-brass/50">•</span>
                    <span className="text-ink/85">{titleCountdown.formattedDate}</span>
                  </>
                ) : null}
              </div>
            ) : null}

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
              <ExpandableText
                text={active.overview}
                collapsedLines={4}
                collapseThreshold={280}
                expandLabel="Read more"
                collapseLabel="Show less"
                resetKey={active.id}
                className="max-w-[62ch]"
                textClassName="text-[15px] leading-[1.68] text-ink/85"
              />
            ) : null}

            <div className="flex flex-wrap items-center gap-3 pt-1">
              <Button
                variant="primary"
                onClick={() => {
                  if (resumeTvEntry) {
                    const resumeSeason = resumeTvEntry.season ?? selectedSeason;
                    if (resumeTvEntry.season != null && resumeTvEntry.season !== selectedSeason) {
                      selectSeason(resumeTvEntry.season);
                    }
                    openWatchPicker({
                      id: 0,
                      season_number: resumeSeason,
                      episode_number: resumeTvEntry.episode ?? 1,
                      name: resumeTvEntry.episode_name ?? `Episode ${resumeTvEntry.episode ?? 1}`,
                      runtime: resumeTvEntry.duration_secs
                        ? Math.round(resumeTvEntry.duration_secs / 60)
                        : null,
                    });
                    return;
                  }
                  openWatchPicker();
                }}
              >
                <Play size={15} aria-hidden="true" />
                <span>
                  {mediaKind === "Movie"
                    ? movieProgress && movieProgress.position_secs > 10
                      ? "Resume Movie"
                      : "Watch Movie"
                    : resumeTvEntry
                      ? `Resume S${resumeTvEntry.season ?? 1} E${resumeTvEntry.episode ?? 1}`
                      : `Watch S${selectedSeason} E${firstEpisode?.episode_number ?? 1}`}
                </span>
              </Button>
              {titleCountdown?.isUnreleased ? (
                <span className="text-[12px] font-medium text-ink-muted">
                  Not released yet
                </span>
              ) : null}

              {mediaKind === "Tv" && seasons.length > 0 ? (
                <Button
                  variant="secondary"
                  onClick={() =>
                    episodesSectionRef.current?.scrollIntoView?.({ behavior: "smooth" })
                  }
                >
                  Browse episodes
                </Button>
              ) : null}

              {trailerKey ? (
                <Button variant="ghost" onClick={() => setTrailerOpen(true)}>
                  <Film size={15} aria-hidden="true" />
                  <span>Trailer</span>
                </Button>
              ) : null}

              <select
                aria-label="Library status"
                value={libraryStatus}
                onChange={(e) => {
                  const prevEntry = libraryEntry;
                  const prevStatus = libraryStatus;
                  const next = e.target.value as LibraryStatus | "";
                  const statusReq = ++libraryStatusReqRef.current;
                  setLibraryStatus(next);
                  const canonicalId = `tmdb:${mediaKind === "Tv" ? "tv" : "movie"}:${active.id}`;
                  if (!next) {
                    void api
                      .deleteLibraryEntry(canonicalId)
                      .then(() => {
                        if (statusReq === libraryStatusReqRef.current) {
                          setLibraryEntry(null);
                        }
                      })
                      .catch((err) => {
                        if (statusReq !== libraryStatusReqRef.current) {
                          return;
                        }
                        setLibraryEntry(prevEntry);
                        setLibraryStatus(prevStatus);
                        setError(err instanceof Error ? err.message : String(err));
                      });
                    return;
                  }
                  const totalEpisodes =
                    typeof active.number_of_episodes === "number" && active.number_of_episodes > 0
                      ? active.number_of_episodes
                      : prevEntry?.total_episodes ?? null;
                  const nextEpisodeObj = active.next_episode_to_air as
                    | { air_date?: string | null }
                    | null
                    | undefined;
                  const nextAirDate = nextEpisodeObj?.air_date ?? prevEntry?.next_air_date ?? null;
                  const activeGenres = Array.isArray(active.genres)
                    ? active.genres.map((g) => g.name)
                    : [];
                  void api
                    .upsertLibraryEntry({
                      id: canonicalId,
                      media_kind: mediaKind,
                      tmdb_id: active.id,
                      external_id: prevEntry?.external_id ?? null,
                      title,
                      poster_path: active.poster_path ?? prevEntry?.poster_path ?? null,
                      backdrop_path: active.backdrop_path ?? prevEntry?.backdrop_path ?? null,
                      status: next,
                      rating: prevEntry?.rating ?? null,
                      episodes_watched: prevEntry?.episodes_watched ?? 0,
                      total_episodes: totalEpisodes,
                      runtime_mins:
                        typeof active.runtime === "number"
                          ? active.runtime
                          : prevEntry?.runtime_mins ?? null,
                      genres: activeGenres.length > 0 ? activeGenres : prevEntry?.genres ?? [],
                      next_air_date: nextAirDate,
                      notes: prevEntry?.notes ?? null,
                      source: prevEntry?.source ?? "manual",
                    })
                    .then((saved) => {
                      if (statusReq === libraryStatusReqRef.current) {
                        setLibraryEntry(saved);
                      }
                    })
                    .catch((err) => {
                      if (statusReq !== libraryStatusReqRef.current) {
                        return;
                      }
                      setLibraryEntry(prevEntry);
                      setLibraryStatus(prevStatus);
                      setError(err instanceof Error ? err.message : String(err));
                    });
                }}
                className="h-9 rounded-[4px] border border-white/20 bg-surface/90 px-3 text-[13px] font-medium text-ink focus:border-brass focus:outline-none"
              >
                <option value="">+ Add to Library</option>
                <option value="watching">Watching</option>
                <option value="plan_to_watch">Plan to Watch</option>
                <option value="completed">Completed</option>
                <option value="on_hold">On Hold</option>
                <option value="dropped">Dropped</option>
              </select>
            </div>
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

        {mediaKind === "Tv" && seasons.length > 0 ? (
          <section
            ref={episodesSectionRef}
            aria-label="Episodes"
            className="flex flex-col gap-5 border-t border-white/[0.08] pt-8"
          >
            <div className="flex flex-wrap items-center justify-between gap-4">
              <div>
                <h2 className="font-display text-[22px] font-bold text-ink">Episodes</h2>
                <p className="text-[13px] text-ink-muted tabular-nums">
                  {seasons.find((s) => s.number === selectedSeason)?.label ??
                    `Season ${selectedSeason}`}
                  {allSeasonEpisodes.length > 0
                    ? ` • ${allSeasonEpisodes.length} ${
                        allSeasonEpisodes.length === 1 ? "episode" : "episodes"
                      }`
                    : ""}
                </p>
              </div>

              <div className="flex flex-wrap items-center gap-3">
                {allSeasonEpisodes.length > 0 ? (
                  <Button
                    type="button"
                    variant="secondary"
                    size="sm"
                    onClick={() => setBatchDownloadOpen(true)}
                  >
                    <Download size={14} aria-hidden="true" />
                    <span>Download Season</span>
                  </Button>
                ) : null}

                <div className="relative">
                  <select
                    aria-label="Select season"
                    value={selectedSeason}
                    onChange={(e) => selectSeason(Number(e.target.value))}
                    className="h-10 appearance-none rounded-[4px] border border-white/20 bg-surface pr-10 pl-4 text-[14px] font-semibold text-ink transition-colors hover:border-white/35 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass"
                  >
                    {seasons.map((season) => (
                      <option key={season.number} value={season.number}>
                        {season.label}
                      </option>
                    ))}
                  </select>
                  <ChevronDown
                    size={16}
                    aria-hidden="true"
                    className="pointer-events-none absolute top-1/2 right-3 -translate-y-1/2 text-ink-muted"
                  />
                </div>
              </div>
            </div>

            {allSeasonEpisodes.length > 12 ? (
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="relative w-full sm:max-w-xs">
                  <Search
                    size={14}
                    aria-hidden="true"
                    className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-ink-muted"
                  />
                  <input
                    type="search"
                    aria-label="Filter episodes"
                    value={episodeFilter}
                    onChange={(e) => setEpisodeFilter(e.target.value)}
                    placeholder="Filter episodes by number or title..."
                    className="h-9 w-full rounded-[4px] border border-white/10 bg-surface pr-3 pl-8 text-[13px] text-ink placeholder:text-ink-muted focus:border-brass focus:outline-none"
                  />
                </div>

                {episodeChunks.length > 1 && !episodeFilter.trim() ? (
                  episodeChunks.length <= 5 ? (
                    <div className="flex flex-wrap items-center gap-1.5">
                      {allowShowAll ? (
                        <button
                          type="button"
                          onClick={() => setEpisodePageIdx("all")}
                          className={`rounded-[4px] px-2.5 py-1 text-[12px] font-medium ${
                            effectivePageIdx === "all"
                              ? "bg-brass text-void"
                              : "border border-white/10 bg-surface text-ink-muted hover:text-ink"
                          }`}
                        >
                          All
                        </button>
                      ) : null}
                      {episodeChunks.map((ch) => (
                        <button
                          key={ch.index}
                          type="button"
                          onClick={() => setEpisodePageIdx(ch.index)}
                          className={`rounded-[4px] px-2.5 py-1 text-[12px] font-medium tabular-nums ${
                            effectivePageIdx === ch.index
                              ? "bg-brass text-void"
                              : "border border-white/10 bg-surface text-ink-muted hover:text-ink"
                          }`}
                        >
                          {ch.label}
                        </button>
                      ))}
                    </div>
                  ) : (
                    <div className="flex flex-wrap items-center gap-2">
                      <button
                        type="button"
                        aria-label="Previous episode range"
                        disabled={typeof effectivePageIdx !== "number" || effectivePageIdx <= 0}
                        onClick={() =>
                          setEpisodePageIdx((prev) =>
                            Math.max(0, (typeof prev === "number" ? prev : 0) - 1),
                          )
                        }
                        className="inline-flex h-9 w-9 items-center justify-center rounded-[4px] border border-white/10 bg-surface text-ink transition-colors hover:border-white/25 disabled:cursor-not-allowed disabled:opacity-40"
                      >
                        <ChevronLeft size={16} aria-hidden="true" />
                      </button>

                      <div className="relative">
                        <select
                          aria-label="Select episode range"
                          value={typeof effectivePageIdx === "number" ? effectivePageIdx : 0}
                          onChange={(e) => setEpisodePageIdx(Number(e.target.value))}
                          className="h-9 appearance-none rounded-[4px] border border-white/10 bg-surface pr-8 pl-3 text-[13px] font-medium text-ink tabular-nums focus:border-brass focus:outline-none"
                        >
                          {episodeChunks.map((ch) => (
                            <option key={ch.index} value={ch.index}>
                              Ep {ch.label}
                            </option>
                          ))}
                        </select>
                        <ChevronDown
                          size={15}
                          aria-hidden="true"
                          className="pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-ink-muted"
                        />
                      </div>

                      <button
                        type="button"
                        aria-label="Next episode range"
                        disabled={
                          typeof effectivePageIdx !== "number" ||
                          effectivePageIdx >= episodeChunks.length - 1
                        }
                        onClick={() =>
                          setEpisodePageIdx((prev) =>
                            Math.min(
                              episodeChunks.length - 1,
                              (typeof prev === "number" ? prev : 0) + 1,
                            ),
                          )
                        }
                        className="inline-flex h-9 w-9 items-center justify-center rounded-[4px] border border-white/10 bg-surface text-ink transition-colors hover:border-white/25 disabled:cursor-not-allowed disabled:opacity-40"
                      >
                        <ChevronRight size={16} aria-hidden="true" />
                      </button>

                      <form onSubmit={handleJumpToEpisode} className="flex items-center gap-1.5">
                        <input
                          type="number"
                          min={1}
                          max={
                            allSeasonEpisodes[allSeasonEpisodes.length - 1]?.episode_number ??
                            allSeasonEpisodes.length
                          }
                          value={episodeJump}
                          onChange={(e) => setEpisodeJump(e.target.value)}
                          placeholder="Ep #"
                          aria-label="Jump to episode number"
                          className="h-9 w-20 rounded-[4px] border border-white/10 bg-surface px-2.5 text-[13px] text-ink tabular-nums placeholder:text-ink-muted focus:border-brass focus:outline-none"
                        />
                        <button
                          type="submit"
                          className="h-9 rounded-[4px] border border-white/10 bg-surface px-2.5 text-[12px] font-medium text-ink transition-colors hover:border-brass/60 hover:text-brass"
                        >
                          Go
                        </button>
                      </form>
                    </div>
                  )
                ) : null}
              </div>
            ) : null}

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
            ) : !seasonError && (!seasonDetail || allSeasonEpisodes.length === 0) ? (
              <p className="text-[15px] text-ink-muted">
                No episode metadata available for this season.
              </p>
            ) : visibleEpisodes.length === 0 ? (
              <p className="text-[14px] text-ink-muted">No episodes match your filter.</p>
            ) : (
              <>
                {episodeFilter.trim() && filteredTotalCount > MAX_FILTERED_EPISODES_DISPLAY ? (
                  <p className="text-[12.5px] text-ink-muted">
                    Showing first {MAX_FILTERED_EPISODES_DISPLAY} of {filteredTotalCount} matching
                    episodes. Refine your filter to narrow results.
                  </p>
                ) : null}
                <div className="divide-y divide-white/[0.08] border-y border-white/[0.08]">
                {visibleEpisodes.map((ep) => {
                  const stillUrl = resolveMediaImageUrl(ep.still_path, "w500");
                  const epProgress = tvProgressMap[`${ep.season_number}:${ep.episode_number}`];
                  const pct =
                    epProgress && epProgress.duration_secs > 0
                      ? Math.min(
                          100,
                          Math.max(
                            4,
                            Math.round((epProgress.position_secs / epProgress.duration_secs) * 100),
                          ),
                        )
                      : 0;
                  const epCode = String(ep.episode_number).padStart(2, "0");
                  const epCountdown = getEpisodeReleaseCountdown({
                    episodeNumber: ep.episode_number,
                    seasonNumber: ep.season_number,
                    airDate: ep.air_date,
                    hasProgress: pct > 0,
                    now: nowDate,
                    anilistSeason: activeAniListSeason,
                    lastEpisodeToAir,
                  });

                  return (
                    <button
                      key={ep.id}
                      type="button"
                      aria-label={`Play episode ${ep.episode_number}: ${ep.name}`}
                      onClick={() => openWatchPicker(ep)}
                      className="group grid w-full grid-cols-[28px_136px_1fr] items-center gap-4 px-2 py-5 text-left transition-colors hover:bg-white/[0.04] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass sm:grid-cols-[44px_196px_1fr] sm:gap-5 sm:px-4"
                    >
                      <span className="text-center font-display text-[20px] font-semibold text-ink-muted tabular-nums transition-colors group-hover:text-ink sm:text-[24px]">
                        {ep.episode_number}
                      </span>

                      <div
                        className={`relative aspect-video w-full overflow-hidden rounded-[4px] bg-surface ${
                          epCountdown?.isUnreleased ? "opacity-75" : ""
                        }`}
                      >
                        {stillUrl ? (
                          <img
                            src={stillUrl}
                            alt={ep.name}
                            className="h-full w-full object-cover transition-transform duration-200 ease-out group-hover:scale-[1.04]"
                          />
                        ) : (
                          <div className="flex h-full w-full items-center justify-center bg-gradient-to-br from-elevated to-void font-display text-[15px] font-semibold tracking-wider text-ink-muted">
                            EP {epCode}
                          </div>
                        )}
                        <div className="absolute inset-0 flex items-center justify-center bg-black/35 opacity-0 transition-opacity duration-150 group-hover:opacity-100">
                          <span className="grid h-10 w-10 place-items-center rounded-full border border-white/85 bg-black/60 text-white shadow-lg">
                            <Play size={16} aria-hidden="true" />
                          </span>
                        </div>
                        {pct > 0 ? (
                          <div className="pointer-events-none absolute inset-x-0 bottom-0 h-1 bg-white/25">
                            <div className="h-full bg-brass" style={{ width: `${pct}%` }} />
                          </div>
                        ) : null}
                      </div>

                      <div className="min-w-0 space-y-1.5">
                        <div className="flex flex-wrap items-baseline justify-between gap-2">
                          <h3 className="truncate font-display text-[15px] font-semibold text-ink sm:text-[16px]">
                            {ep.name}
                          </h3>
                          <div className="flex shrink-0 items-center gap-3 text-[13px] text-ink-muted tabular-nums">
                            {epCountdown?.isUnreleased ? (
                              <span
                                title={
                                  epCountdown.formattedDate
                                    ? `${epCountdown.countdownText} (${epCountdown.formattedDate})`
                                    : epCountdown.countdownText
                                }
                                className="inline-flex items-center gap-1 rounded-[4px] border border-brass/40 bg-brass/10 px-2 py-0.5 text-[11px] font-semibold text-brass"
                              >
                                <Clock size={11} aria-hidden="true" />
                                <span>Unreleased • {epCountdown.shortBadge}</span>
                              </span>
                            ) : null}
                            {pct > 0 ? (
                              <span className="font-medium text-brass">
                                {epProgress.position_secs > 10 ? `Resume • ${pct}%` : `${pct}%`}
                              </span>
                            ) : null}
                            {ep.runtime ? <span>{ep.runtime}m</span> : null}
                            {epCountdown?.isUnreleased && epCountdown.formattedDate ? (
                              <span>{epCountdown.formattedDate}</span>
                            ) : !ep.runtime && ep.air_date ? (
                              <span>{ep.air_date}</span>
                            ) : null}
                          </div>
                        </div>
                        {ep.overview ? (
                          <p
                            title={normalizeProseText(ep.overview)}
                            className="line-clamp-2 max-w-[70ch] text-[13.5px] leading-relaxed text-ink-muted"
                          >
                            {normalizeProseText(ep.overview)}
                          </p>
                        ) : null}
                      </div>
                    </button>
                  );
                })}
                </div>
                {episodeChunks.length > 5 &&
                !episodeFilter.trim() &&
                typeof effectivePageIdx === "number" &&
                episodeChunks[effectivePageIdx] ? (
                  <div className="mt-2 flex items-center justify-between gap-3 pt-2 text-[13px] text-ink-muted">
                    <button
                      type="button"
                      disabled={effectivePageIdx <= 0}
                      onClick={() => {
                        setEpisodePageIdx((prev) =>
                          Math.max(0, (typeof prev === "number" ? prev : 0) - 1),
                        );
                        episodesSectionRef.current?.scrollIntoView?.({ behavior: "smooth" });
                      }}
                      className="inline-flex h-8 items-center gap-1 rounded-[4px] border border-white/10 bg-surface px-3 text-[12px] font-medium text-ink transition-colors hover:border-white/25 disabled:cursor-not-allowed disabled:opacity-40"
                    >
                      <ChevronLeft size={14} aria-hidden="true" />
                      <span>Previous</span>
                    </button>

                    <span className="tabular-nums">
                      Episodes {episodeChunks[effectivePageIdx].label} of {allSeasonEpisodes.length}
                    </span>

                    <button
                      type="button"
                      disabled={effectivePageIdx >= episodeChunks.length - 1}
                      onClick={() => {
                        setEpisodePageIdx((prev) =>
                          Math.min(
                            episodeChunks.length - 1,
                            (typeof prev === "number" ? prev : 0) + 1,
                          ),
                        );
                        episodesSectionRef.current?.scrollIntoView?.({ behavior: "smooth" });
                      }}
                      className="inline-flex h-8 items-center gap-1 rounded-[4px] border border-white/10 bg-surface px-3 text-[12px] font-medium text-ink transition-colors hover:border-white/25 disabled:cursor-not-allowed disabled:opacity-40"
                    >
                      <span>Next</span>
                      <ChevronRight size={14} aria-hidden="true" />
                    </button>
                  </div>
                ) : null}
              </>
            )}
          </section>
        ) : null}

        {anilistSeasons.length > 0 ? (
          <section
            aria-label="AniList season guide"
            className="flex flex-col gap-4 border-t border-white/[0.08] pt-8"
          >
            <div className="flex items-center justify-between gap-4">
              <h2 className="font-display text-[20px] font-semibold text-ink">
                AniList Season Guide
              </h2>
              <span className="text-[12px] text-ink-muted tabular-nums">
                {anilistSeasons.length} {anilistSeasons.length === 1 ? "arc" : "arcs"}
              </span>
            </div>
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
              {anilistSeasons.map((season) => {
                const matchedTmdb = seasons.find((s) => s.number === season.season_num);
                const isActive = matchedTmdb?.number === selectedSeason;
                return (
                  <button
                    key={season.id}
                    type="button"
                    disabled={!matchedTmdb}
                    onClick={() => {
                      if (matchedTmdb) {
                        selectSeason(matchedTmdb.number);
                        episodesSectionRef.current?.scrollIntoView?.({ behavior: "smooth" });
                      }
                    }}
                    className={`flex flex-col justify-between gap-2 rounded-[6px] border p-3.5 text-left transition-colors ${
                      isActive
                        ? "border-brass/60 bg-brass/10"
                        : "border-white/[0.08] bg-surface/50 hover:border-white/20 hover:bg-surface"
                    } disabled:cursor-default disabled:opacity-80`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="rounded-[4px] bg-white/[0.07] px-2 py-0.5 text-[11px] font-semibold text-brass tabular-nums">
                        S{season.season_num}
                      </span>
                      <span className="text-[12px] text-ink-muted tabular-nums">
                        {season.year < 9999 ? season.year : ""}
                      </span>
                    </div>
                    <div className="line-clamp-2 text-[14px] font-medium text-ink">
                      {season.title}
                    </div>
                    <div className="text-[12px] text-ink-muted tabular-nums">
                      {season.episodes ? `${season.episodes} episodes` : "Series entry"}
                    </div>
                  </button>
                );
              })}
            </div>
          </section>
        ) : null}

        {cast.length > 0 ? (
          <section
            aria-label="Cast"
            className="flex flex-col gap-5 border-t border-white/[0.08] pt-8"
          >
            <h2 className="font-display text-[20px] font-semibold text-ink">Cast</h2>
            <div className="grid grid-cols-2 gap-5 sm:grid-cols-3 md:grid-cols-5">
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
            <div className="grid grid-cols-2 gap-x-5 gap-y-7 sm:grid-cols-3 md:grid-cols-5">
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

      <PersonFilmographyModal
        person={modalPerson}
        detail={modalPersonDetail}
        loading={modalPersonLoading}
        error={modalPersonError}
        onClose={closeCastModal}
        onSelectMedia={onSelectMedia}
      />

      <BatchDownloadModal
        open={batchDownloadOpen}
        onOpenChange={setBatchDownloadOpen}
        showTitle={title}
        tmdbId={active.id}
        imdbId={imdbId}
        posterPath={active.poster_path ?? null}
        seasonNumber={selectedSeason}
        episodes={allSeasonEpisodes}
        onQueued={() => onDownloadQueued?.()}
      />

      <StreamSourceModal
        open={sourcePickerTarget !== null}
        onOpenChange={(next) => {
          if (!next) {
            setSourcePickerTarget(null);
          }
        }}
        title={title}
        subtitleLabel={sourcePickerTarget?.subtitleLabel}
        mediaKind={mediaKind}
        tmdbId={active.id}
        season={sourcePickerTarget?.season}
        episode={sourcePickerTarget?.episode}
        isAnime={Boolean(active.is_anime)}
        imdbId={imdbId}
        malId={activeMalId}
        anilistId={activeAnilistId}
        totalEpisodes={totalEpisodes}
        posterPath={active.poster_path ?? null}
        backdropPath={active.backdrop_path ?? null}
        episodeName={sourcePickerTarget?.episodeName ?? null}
        durationHintSecs={sourcePickerTarget?.durationHintSecs}
        externalPlayers={externalPlayers}
        onPlayStream={(session) => setPlaybackSession(session)}
        onDownloadQueued={onDownloadQueued}
      />

      <TrailerModal
        open={trailerOpen}
        onOpenChange={setTrailerOpen}
        title={title}
        youtubeKey={trailerKey}
      />

      {playbackSession ? (
        <ErrorBoundary
          variant="modal"
          title="Video player encountered an error"
          description="Playback stopped unexpectedly. Close the player to return to the title page, retry playback, or export diagnostic logs."
          resetLabel="Close Player"
          retryLabel="Try Again"
          resetKeys={[
            playbackSession.streamUrl,
            playbackSession.season ?? "",
            playbackSession.episode ?? "",
          ]}
          onReset={() => {
            setPlaybackSession(null);
            refreshWatchProgress();
          }}
        >
          <Suspense
            fallback={
              <div className="fixed inset-0 z-[9999] grid place-items-center bg-black text-[14px] text-ink-muted">
                Loading cinema player...
              </div>
            }
          >
            <VideoPlayerModal
              key={`${playbackSession.streamUrl}:${playbackSession.season ?? ""}:${playbackSession.episode ?? ""}`}
              session={playbackSession}
              externalPlayers={externalPlayers}
              hasNextEpisode={Boolean(nextEpisodeAfterActive)}
              nextEpisodeLabel={nextEpisodeAfterActive?.name}
              onNextEpisode={
                nextEpisodeAfterActive
                  ? () => {
                      setPlaybackSession(null);
                      refreshWatchProgress();
                      openWatchPicker(nextEpisodeAfterActive);
                    }
                  : undefined
              }
              onClose={() => {
                setPlaybackSession(null);
                refreshWatchProgress();
              }}
            />
          </Suspense>
        </ErrorBoundary>
      ) : null}
    </div>
  );
}
