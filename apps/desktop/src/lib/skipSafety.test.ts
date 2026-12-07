import { describe, expect, it } from "vitest";
import {
  clampSeekTarget,
  computeSafeSkipAction,
  formatSkipButtonLabel,
  needsEmbeddedSubRestart,
  sanitizeSkipSegments,
} from "./skipSafety";

describe("skipSafety helpers", () => {
  it("sanitizes invalid, negative, or out-of-range skip segments", () => {
    const cleaned = sanitizeSkipSegments(
      [
        { kind: "outro", start_secs: 1320, end_secs: 1450 },
        { kind: "intro", start_secs: -5, end_secs: 85 },
        { kind: "recap", start_secs: 100, end_secs: 100.1 },
        { kind: "preview", start_secs: Number.NaN, end_secs: 20 },
      ],
      1400,
    );

    expect(cleaned).toEqual([
      { kind: "intro", start_secs: 0, end_secs: 85 },
      { kind: "outro", start_secs: 1320, end_secs: 1400 },
    ]);
  });

  it("clamps skip targets safely away from EOF so video and remux streams never stall", () => {
    expect(clampSeekTarget(1410, 1400)).toBe(1398.5);
    expect(clampSeekTarget(90, 1400)).toBe(90);
    expect(clampSeekTarget(-10, 1400)).toBe(0);

    expect(
      computeSafeSkipAction({ kind: "outro", start_secs: 1320, end_secs: 1400 }, 1400, true),
    ).toEqual({ action: "next_episode" });

    expect(
      computeSafeSkipAction({ kind: "outro", start_secs: 1320, end_secs: 1400 }, 1400, false),
    ).toEqual({ action: "seek", targetSecs: 1398.5 });
  });

  it("avoids aborting active embedded MKV subtitle extraction when cues already cover the skip destination", () => {
    const cues = [
      { startSecs: 10, endSecs: 14, text: "Opening line" },
      { startSecs: 95, endSecs: 102, text: "After intro" },
    ];
    expect(needsEmbeddedSubRestart(90, 0, cues)).toBe(false);
    expect(needsEmbeddedSubRestart(180, 0, cues)).toBe(true);
    expect(needsEmbeddedSubRestart(25, 30, cues)).toBe(true);
    expect(formatSkipButtonLabel("preview")).toBe("Skip Preview");
  });

  it("detects unextracted gaps in discontinuous coverage ranges while honoring completed tracks", () => {
    const discontinuous = [
      { startSecs: 0, endSecs: 120 },
      { startSecs: 895, endSecs: 1020 },
    ];
    expect(needsEmbeddedSubRestart(95, 895, [], discontinuous, false)).toBe(false);
    expect(needsEmbeddedSubRestart(950, 895, [], discontinuous, false)).toBe(false);
    expect(needsEmbeddedSubRestart(600, 895, [], discontinuous, false)).toBe(true);
    expect(needsEmbeddedSubRestart(600, 895, [], discontinuous, true)).toBe(false);
  });
});
