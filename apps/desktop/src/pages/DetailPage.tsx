import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Film, Sparkles, Tv, User, X } from "lucide-react";
import { MediaCard } from "../components/MediaCard";
import { api } from "../lib/ipc";
import {
  resolveMediaImageUrl,
  type AniListSeason,
  type MediaItem,
  type MediaKind,
  type TvSeasonDetail,
  type TvSeasonSummary,
} from "../types/catalog";

export interface DetailPageProps {
  item: MediaItem;
  onBack: () => void;
  onSelectMedia: (next: MediaItem) => void;
}

interface CastMember {
  id: number;
  name: string;
  character?: string;
  profile_path?: string | null;
  known_for_department?: string;
}

interface PersonCreditsShape {
  cast?: MediaItem[];
  crew?: MediaItem[];
}

function getMediaKind(item: MediaItem): MediaKind {
  if (item.media_type === "movie") {
    return "Movie";
  }
  if (item.media_type === "tv") {
    return "Tv";
  }
  return item.title && !item.name ? "Movie" : "Tv";
}

function getTvSeasons(detail: MediaItem): TvSeasonSummary[] {
  if (Array.isArray(detail.seasons) && detail.seasons.length > 0) {
    const filtered = detail.seasons
      .filter((season) => season.season_number > 0)
      .sort((a, b) => a.season_number - b.season_number);
    if (filtered.length > 0) {
      return filtered;
    }
  }

  const totalSeasons =
    typeof detail.number_of_seasons === "number" ? detail.number_of_seasons : 0;
  if (totalSeasons > 0) {
    return Array.from({ length: totalSeasons }, (_, idx) => ({
      id: idx + 1,
      name: `Season ${idx + 1}`,
      season_number: idx + 1,
    }));
  }

  return [];
}

function extractPersonFilmography(person: MediaItem): MediaItem[] {
  const combined = person.combined_credits as PersonCreditsShape | undefined;
  if (!combined) {
    return [];
  }

  const seen = new Set<string>();
  const credits: MediaItem[] = [];

  for (const entry of [...(combined.cast ?? []), ...(combined.crew ?? [])]) {
    if (!entry || typeof entry.id !== "number") {
      continue;
    }
    const normalizedType =
      entry.media_type ?? (entry.first_air_date || entry.name ? "tv" : "movie");
    const key = `${normalizedType}-${entry.id}`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    credits.push(
      entry.media_type ? entry : { ...entry, media_type: normalizedType },
    );
  }

  return credits;
}

function formatRuntimeSummary(
  detail: MediaItem,
  mediaKind: MediaKind,
  seasons: TvSeasonSummary[],
): string | null {
  if (mediaKind === "Movie") {
    return typeof detail.runtime === "number" && detail.runtime > 0
      ? `${detail.runtime} min`
      : null;
  }

  const seasonCount =
    seasons.length > 0
      ? seasons.length
      : typeof detail.number_of_seasons === "number"
        ? detail.number_of_seasons
        : 0;
  if (seasonCount > 0) {
    return seasonCount === 1 ? "1 Season" : `${seasonCount} Seasons`;
  }
  return null;
}

export function DetailPage({ item, onBack, onSelectMedia }: DetailPageProps) {
  const isPerson = item.media_type === "person";
  const mediaKind = getMediaKind(item);

  const [detail, setDetail] = useState<MediaItem | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [selectedSeason, setSelectedSeason] = useState<number | null>(null);
  const [seasonDetail, setSeasonDetail] = useState<TvSeasonDetail | null>(null);
  const [seasonLoading, setSeasonLoading] = useState(false);
  const [seasonError, setSeasonError] = useState<string | null>(null);

  const [modalPerson, setModalPerson] = useState<CastMember | null>(null);
  const [modalPersonDetail, setModalPersonDetail] = useState<MediaItem | null>(
    null,
  );
  const [modalPersonLoading, setModalPersonLoading] = useState(false);
  const [modalPersonError, setModalPersonError] = useState<string | null>(null);

  const detailRequestIdRef = useRef(0);
  const seasonRequestIdRef = useRef(0);
  const personRequestIdRef = useRef(0);

  useEffect(() => {
    let active = true;
    const requestId = ++detailRequestIdRef.current;

    setDetail(null);
    setLoading(true);
    setError(null);
    setSelectedSeason(null);
    setSeasonDetail(null);
    setSeasonError(null);
    setModalPerson(null);
    setModalPersonDetail(null);
    setModalPersonError(null);

    const fetchPromise = isPerson
      ? api.fetchPersonCredits(item.id)
      : api.fetchMediaDetail(mediaKind, item.id);

    fetchPromise
      .then((res) => {
        if (!active || requestId !== detailRequestIdRef.current) {
          return;
        }
        setDetail(res);
        if (!isPerson && mediaKind === "Tv") {
          const seasons = getTvSeasons(res);
          if (seasons.length > 0) {
            setSelectedSeason(seasons[0].season_number);
          }
        }
      })
      .catch((err) => {
        if (!active || requestId !== detailRequestIdRef.current) {
          return;
        }
        setError(
          err instanceof Error ? err.message : "Failed to load details.",
        );
      })
      .finally(() => {
        if (active && requestId === detailRequestIdRef.current) {
          setLoading(false);
        }
      });

    return () => {
      active = false;
    };
  }, [item.id, item.media_type, isPerson, mediaKind]);

  useEffect(() => {
    if (isPerson || mediaKind !== "Tv" || !detail || selectedSeason === null) {
      return;
    }

    let active = true;
    const requestId = ++seasonRequestIdRef.current;
    setSeasonLoading(true);
    setSeasonError(null);

    api
      .fetchTvSeason(detail.id, selectedSeason)
      .then((season) => {
        if (!active || requestId !== seasonRequestIdRef.current) {
          return;
        }
        setSeasonDetail(season);
      })
      .catch((err) => {
        if (!active || requestId !== seasonRequestIdRef.current) {
          return;
        }
        setSeasonDetail(null);
        setSeasonError(
          err instanceof Error ? err.message : "Failed to load season episodes.",
        );
      })
      .finally(() => {
        if (active && requestId === seasonRequestIdRef.current) {
          setSeasonLoading(false);
        }
      });

    return () => {
      active = false;
    };
  }, [detail, isPerson, mediaKind, selectedSeason]);

  useEffect(() => {
    if (!modalPerson) {
      return;
    }
    function onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setModalPerson(null);
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [modalPerson]);

  function handleOpenPersonModal(member: CastMember) {
    const requestId = ++personRequestIdRef.current;
    setModalPerson(member);
    setModalPersonDetail(null);
    setModalPersonLoading(true);
    setModalPersonError(null);

    api
      .fetchPersonCredits(member.id)
      .then((res) => {
        if (requestId !== personRequestIdRef.current) {
          return;
        }
        setModalPersonDetail(res);
      })
      .catch((err) => {
        if (requestId !== personRequestIdRef.current) {
          return;
        }
        setModalPersonError(
          err instanceof Error ? err.message : "Failed to load filmography.",
        );
      })
      .finally(() => {
        if (requestId === personRequestIdRef.current) {
          setModalPersonLoading(false);
        }
      });
  }

  const activeData = detail ?? item;
  const displayTitle = activeData.title ?? activeData.name ?? "Untitled";
  const topBar = (
    <div
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        gap: "12px",
      }}
    >
      <button type="button" className="btn" onClick={onBack}>
        <ArrowLeft size={16} aria-hidden="true" />
        <span>Back</span>
      </button>
    </div>
  );

  if (isPerson) {
    const profileUrl = resolveMediaImageUrl(
      activeData.profile_path ?? activeData.poster_path,
      "w500",
    );
    const bio =
      (typeof activeData.biography === "string" && activeData.biography) ||
      activeData.overview ||
      "";
    const filmography = extractPersonFilmography(activeData);

    return (
      <div style={{ display: "flex", flexDirection: "column", gap: "24px" }}>
        {topBar}

        {error ? (
          <div className="panel" role="alert">
            <span style={{ color: "#ff6b73" }}>{error}</span>
          </div>
        ) : null}

        <section className="detail-hero" aria-label="Person profile">
          {profileUrl ? (
            <img
              src={profileUrl}
              alt={displayTitle}
              style={{
                width: "200px",
                aspectRatio: "2 / 3",
                objectFit: "cover",
                borderRadius: "var(--radius-lg)",
                border: "1px solid var(--border-subtle)",
                position: "relative",
                zIndex: 1,
              }}
            />
          ) : (
            <div
              style={{
                width: "200px",
                aspectRatio: "2 / 3",
                borderRadius: "var(--radius-lg)",
                backgroundColor: "var(--bg-elevated)",
                display: "grid",
                placeItems: "center",
                color: "var(--text-muted)",
              }}
            >
              <User size={40} aria-hidden="true" />
            </div>
          )}

          <div
            style={{
              display: "flex",
              flexDirection: "column",
              gap: "12px",
              position: "relative",
              zIndex: 1,
            }}
          >
            <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
              <span className="badge badge-gold">
                {activeData.known_for_department || "Person"}
              </span>
            </div>
            <h1 style={{ margin: 0, fontSize: "clamp(1.6rem, 3vw, 2.3rem)" }}>
              {displayTitle}
            </h1>
            {bio ? (
              <p style={{ margin: 0, color: "var(--text-muted)" }}>{bio}</p>
            ) : null}
          </div>
        </section>

        <section className="shelf-section">
          <div className="shelf-header">
            <h2 className="shelf-title">Combined Filmography</h2>
          </div>
          {loading ? (
            <div className="panel">
              <span style={{ color: "var(--text-muted)" }}>
                Loading filmography...
              </span>
            </div>
          ) : filmography.length > 0 ? (
            <div className="catalog-grid">
              {filmography.map((credit) => (
                <MediaCard
                  key={`${credit.media_type ?? "m"}-${credit.id}`}
                  item={credit}
                  onSelect={onSelectMedia}
                />
              ))}
            </div>
          ) : (
            <div className="panel">
              <span style={{ color: "var(--text-muted)" }}>
                No filmography credits available.
              </span>
            </div>
          )}
        </section>
      </div>
    );
  }

  const posterUrl = resolveMediaImageUrl(
    activeData.poster_path ?? activeData.backdrop_path,
    "w500",
  );
  const backdropUrl = resolveMediaImageUrl(activeData.backdrop_path, "w1280");
  const releaseDate =
    activeData.release_date ?? activeData.first_air_date ?? "";
  const year = releaseDate ? releaseDate.slice(0, 4) : "";
  const seasons = mediaKind === "Tv" ? getTvSeasons(activeData) : [];
  const runtimeSummary = formatRuntimeSummary(activeData, mediaKind, seasons);
  const genres = Array.isArray(activeData.genres) ? activeData.genres : [];
  const anilistSeasons = Array.isArray(activeData.anilist_seasons)
    ? (activeData.anilist_seasons as AniListSeason[])
    : [];
  const cast = Array.isArray(
    (activeData.credits as { cast?: CastMember[] } | undefined)?.cast,
  )
    ? ((activeData.credits as { cast: CastMember[] }).cast ?? []).slice(0, 10)
    : [];
  const recommendations = Array.isArray(
    (activeData.recommendations as { results?: MediaItem[] } | undefined)
      ?.results,
  )
    ? ((activeData.recommendations as { results: MediaItem[] }).results ?? [])
    : [];

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "26px" }}>
      {topBar}

      {error ? (
        <div className="panel" role="alert">
          <span style={{ color: "#ff6b73" }}>{error}</span>
        </div>
      ) : null}

      <section className="detail-hero" aria-label="Media detail">
        {backdropUrl ? (
          <>
            <img
              src={backdropUrl}
              alt=""
              aria-hidden="true"
              style={{
                position: "absolute",
                inset: 0,
                width: "100%",
                height: "100%",
                objectFit: "cover",
                opacity: 0.28,
                pointerEvents: "none",
              }}
            />
            <div
              aria-hidden="true"
              style={{
                position: "absolute",
                inset: 0,
                background:
                  "linear-gradient(90deg, rgba(10,12,16,0.95) 0%, rgba(10,12,16,0.72) 60%, rgba(10,12,16,0.5) 100%)",
                pointerEvents: "none",
              }}
            />
          </>
        ) : null}

        {posterUrl ? (
          <img
            src={posterUrl}
            alt={displayTitle}
            style={{
              width: "200px",
              aspectRatio: "2 / 3",
              objectFit: "cover",
              borderRadius: "var(--radius-lg)",
              border: "1px solid var(--border-subtle)",
              boxShadow: "var(--shadow-card)",
              position: "relative",
              zIndex: 1,
            }}
          />
        ) : (
          <div
            style={{
              width: "200px",
              aspectRatio: "2 / 3",
              borderRadius: "var(--radius-lg)",
              backgroundColor: "var(--bg-elevated)",
              display: "grid",
              placeItems: "center",
              color: "var(--text-muted)",
              position: "relative",
              zIndex: 1,
            }}
          >
            {mediaKind === "Movie" ? (
              <Film size={36} aria-hidden="true" />
            ) : (
              <Tv size={36} aria-hidden="true" />
            )}
          </div>
        )}

        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: "12px",
            position: "relative",
            zIndex: 1,
          }}
        >
          <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
            <span className="badge">
              {mediaKind === "Movie" ? "Movie" : "TV Series"}
            </span>
            {year ? <span className="badge">{year}</span> : null}
            {runtimeSummary ? (
              <span className="badge">{runtimeSummary}</span>
            ) : null}
            {typeof activeData.vote_average === "number" &&
            activeData.vote_average > 0 ? (
              <span className="badge badge-gold">
                ★ {activeData.vote_average.toFixed(1)}
              </span>
            ) : null}
            {activeData.is_anime ? (
              <span className="badge badge-crimson">Anime</span>
            ) : null}
          </div>

          <h1 style={{ margin: 0, fontSize: "clamp(1.65rem, 3vw, 2.4rem)" }}>
            {displayTitle}
          </h1>

          {genres.length > 0 ? (
            <div style={{ display: "flex", gap: "6px", flexWrap: "wrap" }}>
              {genres.map((genre) => (
                <span key={genre.id} className="badge">
                  {genre.name}
                </span>
              ))}
            </div>
          ) : null}

          {activeData.overview ? (
            <p style={{ margin: 0, color: "var(--text-muted)", maxWidth: "68ch" }}>
              {activeData.overview}
            </p>
          ) : null}

          <div
            style={{
              display: "flex",
              flexWrap: "wrap",
              gap: "10px",
              marginTop: "6px",
            }}
          >
            <button
              type="button"
              className="btn btn-primary"
              disabled
              title="Available in Plan 3: Stremio Addons & Playback"
            >
              Stream &amp; Stremio Addons (Plan 3)
            </button>
            <button
              type="button"
              className="btn"
              disabled
              title="Available in Plan 5: Library & Watchlist"
            >
              Add to Library (Plan 5)
            </button>
          </div>
        </div>
      </section>

      {loading ? (
        <div className="panel">
          <span style={{ color: "var(--text-muted)" }}>
            Loading full metadata...
          </span>
        </div>
      ) : null}

      {anilistSeasons.length > 0 ? (
        <section className="panel" aria-label="AniList Season Guide">
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <Sparkles size={16} aria-hidden="true" />
            <h2 className="shelf-title">AniList Season Guide</h2>
          </div>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "10px" }}>
            {anilistSeasons.map((season) => (
              <div
                key={season.id}
                style={{
                  padding: "10px 14px",
                  borderRadius: "var(--radius-md)",
                  backgroundColor: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: "4px",
                  minWidth: "180px",
                }}
              >
                <div style={{ display: "flex", gap: "8px", alignItems: "center" }}>
                  <span className="badge badge-crimson">S{season.season_num}</span>
                  <span style={{ fontSize: "0.8rem", color: "var(--text-muted)" }}>
                    {season.year}
                    {season.episodes !== null ? ` · ${season.episodes} eps` : ""}
                  </span>
                </div>
                <strong style={{ fontSize: "0.88rem" }}>{season.title}</strong>
              </div>
            ))}
          </div>
        </section>
      ) : null}

      {mediaKind === "Tv" && seasons.length > 0 ? (
        <section className="shelf-section" aria-label="Episodes">
          <div className="shelf-header" style={{ flexWrap: "wrap" }}>
            <h2 className="shelf-title">Episodes</h2>
            <div className="tab-strip" role="tablist" aria-label="TV Seasons">
              {seasons.map((season) => {
                const isSelected = selectedSeason === season.season_number;
                return (
                  <button
                    key={season.season_number}
                    type="button"
                    role="tab"
                    aria-selected={isSelected}
                    className={`tab-pill ${isSelected ? "is-active" : ""}`}
                    onClick={() => setSelectedSeason(season.season_number)}
                  >
                    {season.name || `Season ${season.season_number}`}
                  </button>
                );
              })}
            </div>
          </div>

          {seasonError ? (
            <div className="panel" role="alert">
              <span style={{ color: "#ff6b73" }}>{seasonError}</span>
            </div>
          ) : null}

          {seasonLoading ? (
            <div className="panel">
              <span style={{ color: "var(--text-muted)" }}>
                Loading season {selectedSeason} episodes...
              </span>
            </div>
          ) : seasonDetail && seasonDetail.episodes.length > 0 ? (
            <div className="episode-grid">
              {seasonDetail.episodes.map((ep) => {
                const stillUrl = resolveMediaImageUrl(ep.still_path, "w500");
                const metaParts = [
                  ep.air_date || null,
                  typeof ep.runtime === "number" && ep.runtime > 0
                    ? `${ep.runtime} min`
                    : null,
                ].filter(Boolean);

                return (
                  <article key={ep.id} className="episode-card">
                    {stillUrl ? (
                      <img
                        src={stillUrl}
                        alt={ep.name}
                        className="episode-still"
                        loading="lazy"
                      />
                    ) : (
                      <div
                        className="episode-still"
                        style={{
                          display: "grid",
                          placeItems: "center",
                          color: "var(--text-muted)",
                          fontWeight: 700,
                        }}
                      >
                        E{ep.episode_number}
                      </div>
                    )}
                    <div className="episode-body">
                      <strong style={{ fontSize: "0.95rem" }}>
                        {ep.episode_number}. {ep.name}
                      </strong>
                      {metaParts.length > 0 ? (
                        <span
                          style={{
                            fontSize: "0.78rem",
                            color: "var(--text-muted)",
                          }}
                        >
                          {metaParts.join(" · ")}
                        </span>
                      ) : null}
                      {ep.overview ? (
                        <p
                          style={{
                            margin: 0,
                            fontSize: "0.84rem",
                            color: "var(--text-muted)",
                          }}
                        >
                          {ep.overview}
                        </p>
                      ) : null}
                    </div>
                  </article>
                );
              })}
            </div>
          ) : (
            <div className="panel">
              <span style={{ color: "var(--text-muted)" }}>
                No episode metadata available for this season.
              </span>
            </div>
          )}
        </section>
      ) : null}

      {cast.length > 0 ? (
        <section className="shelf-section" aria-label="Cast">
          <div className="shelf-header">
            <h2 className="shelf-title">Cast</h2>
          </div>
          <div className="shelf-row">
            {cast.map((member) => {
              const avatarUrl = resolveMediaImageUrl(
                member.profile_path,
                "w185",
              );
              return (
                <button
                  key={member.id}
                  type="button"
                  className="media-card"
                  onClick={() => handleOpenPersonModal(member)}
                >
                  <div className="media-card-poster-wrap">
                    {avatarUrl ? (
                      <img
                        src={avatarUrl}
                        alt={member.name}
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
                        }}
                      >
                        <User size={28} aria-hidden="true" />
                      </div>
                    )}
                  </div>
                  <div className="media-card-body">
                    <h3 className="media-card-title" title={member.name}>
                      {member.name}
                    </h3>
                    {member.character ? (
                      <span className="media-card-meta">{member.character}</span>
                    ) : null}
                  </div>
                </button>
              );
            })}
          </div>
        </section>
      ) : null}

      {recommendations.length > 0 ? (
        <section className="shelf-section" aria-label="Recommendations">
          <div className="shelf-header">
            <h2 className="shelf-title">Recommendations</h2>
          </div>
          <div className="shelf-row">
            {recommendations.map((rec) => (
              <MediaCard
                key={`${rec.media_type ?? "m"}-${rec.id}`}
                item={rec}
                onSelect={onSelectMedia}
              />
            ))}
          </div>
        </section>
      ) : null}

      {modalPerson ? (
        <div
          className="modal-backdrop"
          onClick={(e) => {
            if (e.target === e.currentTarget) {
              setModalPerson(null);
            }
          }}
        >
          <div
            className="modal-dialog"
            role="dialog"
            aria-modal="true"
            aria-label={`${modalPerson.name} Filmography`}
            style={{ width: "min(760px, 100%)", maxHeight: "84vh" }}
          >
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "12px",
              }}
            >
              <div>
                <h2 style={{ margin: 0, fontSize: "1.25rem" }}>
                  {modalPersonDetail?.name ?? modalPerson.name}
                </h2>
                <span style={{ fontSize: "0.82rem", color: "var(--text-muted)" }}>
                  {modalPersonDetail?.known_for_department ??
                    modalPerson.known_for_department ??
                    "Filmography"}
                </span>
              </div>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => setModalPerson(null)}
                aria-label="Close filmography"
              >
                <X size={18} aria-hidden="true" />
              </button>
            </div>

            {modalPersonError ? (
              <div role="alert" style={{ color: "#ff6b73" }}>
                {modalPersonError}
              </div>
            ) : null}

            {modalPersonLoading ? (
              <div style={{ color: "var(--text-muted)" }}>
                Loading filmography...
              </div>
            ) : modalPersonDetail ? (
              <div
                style={{
                  overflowY: "auto",
                  maxHeight: "60vh",
                  display: "flex",
                  flexDirection: "column",
                  gap: "14px",
                }}
              >
                {modalPersonDetail.overview ? (
                  <p style={{ margin: 0, color: "var(--text-muted)", fontSize: "0.9rem" }}>
                    {modalPersonDetail.overview}
                  </p>
                ) : null}
                <div className="catalog-grid">
                  {extractPersonFilmography(modalPersonDetail).map((credit) => (
                    <MediaCard
                      key={`modal-${credit.media_type ?? "m"}-${credit.id}`}
                      item={credit}
                      onSelect={(next) => {
                        setModalPerson(null);
                        onSelectMedia(next);
                      }}
                    />
                  ))}
                </div>
              </div>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}
