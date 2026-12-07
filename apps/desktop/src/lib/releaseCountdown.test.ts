import { describe, expect, it } from "vitest";
import type { AniListSeason } from "@/types/catalog";
import { getEpisodeReleaseCountdown, getReleaseCountdown } from "./releaseCountdown";

describe("getReleaseCountdown", () => {
  const fixedNow = new Date(2026, 11, 7, 14, 0, 0, 0); // Dec 7, 2026 14:00 local

  it("returns null for past or today release dates and invalid strings", () => {
    expect(getReleaseCountdown("2026-12-06", { now: fixedNow })).toBeNull();
    expect(getReleaseCountdown("2026-12-07", { now: fixedNow })).toBeNull();
    expect(getReleaseCountdown("not-a-date", { now: fixedNow })).toBeNull();
    expect(getReleaseCountdown("", { now: fixedNow })).toBeNull();
  });

  it("formats tomorrow with remaining hours under 24h", () => {
    const info = getReleaseCountdown("2026-12-08", { now: fixedNow, kind: "movie" });
    expect(info).toEqual({
      isUnreleased: true,
      daysUntil: 1,
      hoursRemaining: 10,
      shortBadge: "Tomorrow",
      countdownText: "Releases in 10h",
      formattedDate: "2026-12-08",
    });
  });

  it("formats multi-day movie and episode countdowns accurately", () => {
    const ep = getReleaseCountdown("2026-12-12", { now: fixedNow, kind: "episode" });
    expect(ep).toEqual({
      isUnreleased: true,
      daysUntil: 5,
      hoursRemaining: 10,
      shortBadge: "In 5d",
      countdownText: "Airs in 4d 10h",
      formattedDate: "2026-12-12",
    });

    const farFuture = getReleaseCountdown("2027-06-15", { now: fixedNow, kind: "tv" });
    expect(farFuture?.isUnreleased).toBe(true);
    expect(farFuture?.shortBadge).toBe("Unreleased");
    expect(farFuture?.countdownText).toBe("Airs in 190 days");
  });

  it("handles unreleased TBA production statuses when date is empty", () => {
    const tba = getReleaseCountdown(null, {
      now: fixedNow,
      kind: "movie",
      status: "In Production",
    });
    expect(tba).toEqual({
      isUnreleased: true,
      daysUntil: null,
      hoursRemaining: null,
      shortBadge: "Unreleased",
      countdownText: "Release date TBA",
      formattedDate: null,
    });
  });
});

describe("getEpisodeReleaseCountdown", () => {
  const fixedNow = new Date(2026, 11, 7, 14, 0, 0, 0); // Dec 7, 2026 14:00 local

  it("treats anime episodes before AniList next_airing_episode as released even when TMDB broadcast air_date lags", () => {
    const anilistSeason: AniListSeason = {
      season_num: 1,
      id: 212888,
      mal_id: 64340,
      status: "RELEASING",
      next_airing_episode: 12,
      next_airing_at: Math.floor(new Date(2026, 11, 13, 21, 30, 0, 0).getTime() / 1000),
      title: "Overgeared",
      episodes: 12,
      year: 2026,
      month: 10,
    };

    const ep11 = getEpisodeReleaseCountdown({
      episodeNumber: 11,
      seasonNumber: 1,
      airDate: "2026-12-11",
      now: fixedNow,
      anilistSeason,
    });
    expect(ep11).toBeNull();

    const ep12 = getEpisodeReleaseCountdown({
      episodeNumber: 12,
      seasonNumber: 1,
      airDate: "2026-12-18",
      now: fixedNow,
      anilistSeason,
    });
    expect(ep12).toEqual({
      isUnreleased: true,
      daysUntil: 6,
      hoursRemaining: 7,
      shortBadge: "In 6d",
      countdownText: "Airs in 6d 7h",
      formattedDate: "2026-12-13",
    });
  });

  it("treats next_airing_episode as released once next_airing_at is in the past", () => {
    const ep12Past = getEpisodeReleaseCountdown({
      episodeNumber: 12,
      seasonNumber: 1,
      airDate: "2026-12-18",
      now: fixedNow,
      anilistSeason: {
        season_num: 1,
        id: 212888,
        status: "RELEASING",
        next_airing_episode: 12,
        next_airing_at: Math.floor((fixedNow.getTime() - 60_000) / 1000),
        title: "Overgeared",
        episodes: 12,
        year: 2026,
        month: 10,
      },
    });
    expect(ep12Past).toBeNull();
  });

  it("uses FINISHED status only within AniList episode count so merged multi-cour seasons stay accurate", () => {
    const finishedFirstCour: AniListSeason = {
      season_num: 1,
      id: 100,
      status: "FINISHED",
      next_airing_episode: null,
      next_airing_at: null,
      title: "Split Cour Anime",
      episodes: 12,
      year: 2026,
      month: 4,
    };

    expect(
      getEpisodeReleaseCountdown({
        episodeNumber: 12,
        seasonNumber: 1,
        airDate: "2026-12-12",
        now: fixedNow,
        anilistSeason: finishedFirstCour,
      }),
    ).toBeNull();

    const secondCourEp13 = getEpisodeReleaseCountdown({
      episodeNumber: 13,
      seasonNumber: 1,
      airDate: "2026-12-12",
      now: fixedNow,
      anilistSeason: finishedFirstCour,
    });
    expect(secondCourEp13?.isUnreleased).toBe(true);
    expect(secondCourEp13?.shortBadge).toBe("In 5d");
  });

  it("suppresses unreleased badge when watch progress exists or TMDB last_episode_to_air reached it", () => {
    expect(
      getEpisodeReleaseCountdown({
        episodeNumber: 5,
        seasonNumber: 1,
        airDate: "2026-12-12",
        hasProgress: true,
        now: fixedNow,
      }),
    ).toBeNull();

    expect(
      getEpisodeReleaseCountdown({
        episodeNumber: 5,
        seasonNumber: 1,
        airDate: "2026-12-12",
        now: fixedNow,
        lastEpisodeToAir: {
          season_number: 1,
          episode_number: 5,
          air_date: "2026-12-06",
        },
      }),
    ).toBeNull();
  });
});
