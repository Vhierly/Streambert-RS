import { describe, expect, it } from "vitest";
import { getReleaseCountdown } from "./releaseCountdown";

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
