import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "@/lib/ipc";
import { computeSafeSkipAction, sanitizeSkipSegments } from "@/lib/skipSafety";
import type { PlaybackSession, SkipSegment } from "@/types/player";
import { isTextInputElement } from "./types";

interface UseSkipSegmentsOptions {
  session: PlaybackSession;
  currentTime: number;
  effectiveDuration: number;
  hasNextEpisode: boolean;
  onNextEpisode?: () => void;
  seekTo: (targetSecs: number) => void;
}

export function useSkipSegments({
  session,
  currentTime,
  effectiveDuration,
  hasNextEpisode,
  onNextEpisode,
  seekTo,
}: UseSkipSegmentsOptions) {
  const [skipSegments, setSkipSegments] = useState<SkipSegment[]>([]);
  const [dismissedSkipKey, setDismissedSkipKey] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    if (session.mediaKind === "Tv") {
      const lenHint = session.durationHintSecs ? Math.round(session.durationHintSecs) : null;
      api
        .fetchSkipSegments(
          session.tmdbId,
          session.season ?? 1,
          session.episode ?? 1,
          session.malId ?? null,
          lenHint,
          session.imdbId ?? null,
          Boolean(session.isAnime),
        )
        .then((segments) => {
          if (active) {
            setSkipSegments(segments);
            setDismissedSkipKey(null);
          }
        })
        .catch(() => {});
    } else {
      setSkipSegments([]);
      setDismissedSkipKey(null);
    }

    return () => {
      active = false;
    };
  }, [
    session.mediaKind,
    session.tmdbId,
    session.season,
    session.episode,
    session.malId,
    session.durationHintSecs,
    session.imdbId,
    session.isAnime,
  ]);

  const safeSkipSegments = useMemo(
    () => sanitizeSkipSegments(skipSegments, effectiveDuration),
    [skipSegments, effectiveDuration],
  );

  const activeSkipSegment = useMemo(() => {
    return safeSkipSegments.find((seg) => {
      const segKey = `${seg.kind}:${seg.start_secs}:${seg.end_secs}`;
      return (
        segKey !== dismissedSkipKey &&
        currentTime >= seg.start_secs &&
        currentTime < seg.end_secs - 0.5
      );
    });
  }, [safeSkipSegments, currentTime, dismissedSkipKey]);

  const handleSkipActiveSegment = useCallback(() => {
    if (!activeSkipSegment) {
      return;
    }
    const action = computeSafeSkipAction(
      activeSkipSegment,
      effectiveDuration,
      Boolean(hasNextEpisode && onNextEpisode),
    );
    if (action.action === "next_episode" && onNextEpisode) {
      onNextEpisode();
      return;
    }
    if (action.action === "seek") {
      seekTo(action.targetSecs);
    }
  }, [activeSkipSegment, effectiveDuration, hasNextEpisode, onNextEpisode, seekTo]);

  useEffect(() => {
    function onSkipHotkey(event: KeyboardEvent) {
      const target = event.target as HTMLElement | null;
      if (isTextInputElement(target)) {
        return;
      }
      if (event.key.toLowerCase() === "s" && activeSkipSegment) {
        event.preventDefault();
        handleSkipActiveSegment();
      }
    }
    window.addEventListener("keydown", onSkipHotkey);
    return () => window.removeEventListener("keydown", onSkipHotkey);
  }, [activeSkipSegment, handleSkipActiveSegment]);

  const dismissActiveSkip = useCallback(() => {
    if (!activeSkipSegment) {
      return;
    }
    setDismissedSkipKey(
      `${activeSkipSegment.kind}:${activeSkipSegment.start_secs}:${activeSkipSegment.end_secs}`,
    );
  }, [activeSkipSegment]);

  return {
    safeSkipSegments,
    activeSkipSegment,
    handleSkipActiveSegment,
    dismissActiveSkip,
  };
}
