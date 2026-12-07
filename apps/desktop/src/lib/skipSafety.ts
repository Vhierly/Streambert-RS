import type { SkipSegment, SubtitleCue } from "@/types/player";

export type SafeSkipAction =
  | { action: "seek"; targetSecs: number }
  | { action: "next_episode" }
  | { action: "noop" };

const EOF_SAFETY_MARGIN_SECS = 1.5;

export function sanitizeSkipSegments(
  segments: SkipSegment[],
  durationSecs: number,
): SkipSegment[] {
  const hasDuration = Number.isFinite(durationSecs) && durationSecs > 0;
  const sanitized: SkipSegment[] = [];

  for (const seg of segments) {
    if (!Number.isFinite(seg.start_secs) || !Number.isFinite(seg.end_secs)) {
      continue;
    }
    const start = Math.max(0, seg.start_secs);
    const rawEnd = seg.end_secs;
    const end = hasDuration ? Math.min(durationSecs, rawEnd) : rawEnd;
    if (end - start < 0.5) {
      continue;
    }
    sanitized.push({
      kind: seg.kind,
      start_secs: start,
      end_secs: end,
    });
  }

  return sanitized.sort((a, b) => a.start_secs - b.start_secs);
}

export function clampSeekTarget(targetSecs: number, effectiveDuration: number): number {
  if (!Number.isFinite(targetSecs) || targetSecs <= 0) {
    return 0;
  }
  if (!Number.isFinite(effectiveDuration) || effectiveDuration <= 0) {
    return targetSecs;
  }
  const safeMax =
    effectiveDuration > 3
      ? Math.max(0, effectiveDuration - EOF_SAFETY_MARGIN_SECS)
      : effectiveDuration;
  return Math.max(0, Math.min(safeMax, targetSecs));
}

export function computeSafeSkipAction(
  segment: SkipSegment,
  effectiveDuration: number,
  hasNextEpisode: boolean,
): SafeSkipAction {
  if (!Number.isFinite(segment.end_secs) || segment.end_secs < 0) {
    return { action: "noop" };
  }
  if (
    segment.kind === "outro" &&
    Number.isFinite(effectiveDuration) &&
    effectiveDuration > 3 &&
    segment.end_secs >= effectiveDuration - 2.0
  ) {
    if (hasNextEpisode) {
      return { action: "next_episode" };
    }
    return {
      action: "seek",
      targetSecs: Math.max(0, effectiveDuration - EOF_SAFETY_MARGIN_SECS),
    };
  }
  return {
    action: "seek",
    targetSecs: clampSeekTarget(segment.end_secs, effectiveDuration),
  };
}

export function needsEmbeddedSubRestart(
  targetSecs: number,
  extractStartSecs: number,
  cues: SubtitleCue[],
): boolean {
  if (!Number.isFinite(targetSecs)) {
    return false;
  }
  if (targetSecs < extractStartSecs - 2) {
    return true;
  }
  if (cues.length === 0) {
    return Math.abs(targetSecs - extractStartSecs) > 15;
  }
  let maxCueEnd = 0;
  for (const cue of cues) {
    if (cue.endSecs > maxCueEnd) {
      maxCueEnd = cue.endSecs;
    }
  }
  return maxCueEnd < targetSecs - 1;
}

export function formatSkipButtonLabel(kind: SkipSegment["kind"]): string {
  switch (kind) {
    case "outro":
      return "Skip Outro";
    case "recap":
      return "Skip Recap";
    case "preview":
      return "Skip Preview";
    case "intro":
    default:
      return "Skip Intro";
  }
}
