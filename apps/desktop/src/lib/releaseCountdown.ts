import type { AniListSeason, TvEpisodeSummary } from "@/types/catalog";

export interface ReleaseCountdownInfo {
  isUnreleased: boolean;
  daysUntil: number | null;
  hoursRemaining: number | null;
  shortBadge: string;
  countdownText: string;
  formattedDate: string | null;
}

export interface ReleaseCountdownOptions {
  now?: Date;
  kind?: "movie" | "tv" | "episode";
  status?: string | null;
}

export interface EpisodeCountdownInput {
  episodeNumber: number;
  seasonNumber: number;
  airDate?: string | null;
  hasProgress?: boolean;
  now?: Date;
  anilistSeason?: AniListSeason | null;
  lastEpisodeToAir?: TvEpisodeSummary | null;
}

const UNRELEASED_STATUS_PATTERN = /^(in production|planned|post production|rumored)$/i;
const MS_PER_HOUR = 3_600_000;
const MS_PER_DAY = 86_400_000;

function parseYmdLocalMidnight(dateStr: string): Date | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(dateStr.trim());
  if (!match) {
    return null;
  }
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  if (month < 1 || month > 12 || day < 1 || day > 31) {
    return null;
  }
  const parsed = new Date(year, month - 1, day, 0, 0, 0, 0);
  if (
    parsed.getFullYear() !== year ||
    parsed.getMonth() !== month - 1 ||
    parsed.getDate() !== day
  ) {
    return null;
  }
  return parsed;
}

export function getReleaseCountdown(
  dateStr?: string | null,
  opts: ReleaseCountdownOptions = {},
): ReleaseCountdownInfo | null {
  const now = opts.now ?? new Date();
  const kind = opts.kind ?? "movie";
  const verb = kind === "movie" ? "Releases" : "Airs";
  const trimmed = dateStr?.trim() ?? "";

  if (!trimmed) {
    if (opts.status && UNRELEASED_STATUS_PATTERN.test(opts.status.trim())) {
      return {
        isUnreleased: true,
        daysUntil: null,
        hoursRemaining: null,
        shortBadge: "Unreleased",
        countdownText: "Release date TBA",
        formattedDate: null,
      };
    }
    return null;
  }

  const targetMidnight = parseYmdLocalMidnight(trimmed);
  if (!targetMidnight) {
    return null;
  }

  const todayMidnight = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
    0,
    0,
    0,
    0,
  );
  const calendarDays = Math.round(
    (targetMidnight.getTime() - todayMidnight.getTime()) / MS_PER_DAY,
  );

  if (calendarDays <= 0) {
    return null;
  }

  const diffMs = Math.max(0, targetMidnight.getTime() - now.getTime());
  const wholeDays = Math.floor(diffMs / MS_PER_DAY);
  const hoursRemaining = Math.floor((diffMs % MS_PER_DAY) / MS_PER_HOUR);

  let shortBadge: string;
  if (calendarDays === 1) {
    shortBadge = "Tomorrow";
  } else if (calendarDays <= 90) {
    shortBadge = `In ${calendarDays}d`;
  } else {
    shortBadge = "Unreleased";
  }

  let countdownText: string;
  if (calendarDays === 1) {
    countdownText =
      diffMs < MS_PER_DAY && hoursRemaining > 0
        ? `${verb} in ${hoursRemaining}h`
        : `${verb} tomorrow`;
  } else if (calendarDays <= 30) {
    countdownText = `${verb} in ${wholeDays}d ${hoursRemaining}h`;
  } else {
    countdownText = `${verb} in ${calendarDays} days`;
  }

  return {
    isUnreleased: true,
    daysUntil: calendarDays,
    hoursRemaining,
    shortBadge,
    countdownText,
    formattedDate: trimmed,
  };
}

function formatLocalYmd(date: Date): string {
  const year = String(date.getFullYear());
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

function getTimestampCountdown(
  targetUnixSecs: number,
  now: Date,
): ReleaseCountdownInfo | null {
  const targetMs = targetUnixSecs * 1000;
  const diffMs = targetMs - now.getTime();
  if (!Number.isFinite(diffMs) || diffMs <= 0) {
    return null;
  }

  const targetDate = new Date(targetMs);
  const todayMidnight = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
    0,
    0,
    0,
    0,
  );
  const targetMidnight = new Date(
    targetDate.getFullYear(),
    targetDate.getMonth(),
    targetDate.getDate(),
    0,
    0,
    0,
    0,
  );
  const calendarDays = Math.max(
    0,
    Math.round((targetMidnight.getTime() - todayMidnight.getTime()) / MS_PER_DAY),
  );
  const wholeDays = Math.floor(diffMs / MS_PER_DAY);
  const hoursRemaining = Math.floor((diffMs % MS_PER_DAY) / MS_PER_HOUR);

  let shortBadge: string;
  if (diffMs < MS_PER_DAY) {
    shortBadge = hoursRemaining > 0 ? `In ${hoursRemaining}h` : "< 1h";
  } else if (calendarDays === 1) {
    shortBadge = "Tomorrow";
  } else if (calendarDays <= 90) {
    shortBadge = `In ${calendarDays}d`;
  } else {
    shortBadge = "Unreleased";
  }

  let countdownText: string;
  if (diffMs < MS_PER_DAY) {
    countdownText = hoursRemaining > 0 ? `Airs in ${hoursRemaining}h` : "Airs in < 1h";
  } else if (calendarDays <= 30) {
    countdownText =
      hoursRemaining > 0
        ? `Airs in ${wholeDays}d ${hoursRemaining}h`
        : wholeDays === 1
          ? "Airs tomorrow"
          : `Airs in ${wholeDays}d`;
  } else {
    countdownText = `Airs in ${calendarDays} days`;
  }

  return {
    isUnreleased: true,
    daysUntil: calendarDays,
    hoursRemaining,
    shortBadge,
    countdownText,
    formattedDate: formatLocalYmd(targetDate),
  };
}

export function getEpisodeReleaseCountdown(
  input: EpisodeCountdownInput,
): ReleaseCountdownInfo | null {
  const now = input.now ?? new Date();

  if (input.hasProgress) {
    return null;
  }

  const last = input.lastEpisodeToAir;
  if (
    last &&
    typeof last.season_number === "number" &&
    typeof last.episode_number === "number" &&
    (input.seasonNumber < last.season_number ||
      (input.seasonNumber === last.season_number && input.episodeNumber <= last.episode_number))
  ) {
    return null;
  }

  const anilist = input.anilistSeason;
  if (anilist) {
    const withinSeasonRange =
      anilist.episodes == null || input.episodeNumber <= anilist.episodes;

    if (
      typeof anilist.next_airing_episode === "number" &&
      anilist.next_airing_episode > 0 &&
      withinSeasonRange
    ) {
      if (input.episodeNumber < anilist.next_airing_episode) {
        return null;
      }
      if (
        input.episodeNumber === anilist.next_airing_episode &&
        typeof anilist.next_airing_at === "number"
      ) {
        return getTimestampCountdown(anilist.next_airing_at, now);
      }
    } else if (
      anilist.status === "FINISHED" &&
      typeof anilist.episodes === "number" &&
      input.episodeNumber <= anilist.episodes
    ) {
      return null;
    }
  }

  return getReleaseCountdown(input.airDate, {
    now,
    kind: "episode",
  });
}
