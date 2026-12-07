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
