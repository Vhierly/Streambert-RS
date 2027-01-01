import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "@/lib/ipc";
import { computeSafeSkipAction, sanitizeSkipSegments } from "@/lib/skipSafety";
import type { PlaybackSession, SkipSegment } from "@/types/player";
import { hasCommandModifier, isInteractiveControlElement } from "./types";

interface UseSkipSegmentsOptions {
  session: PlaybackSession;
  currentTime: number;
  effectiveDuration: number;
  hasNextEpisode: boolean;
  onNextEpisode?: () => void;
  seekTo: (targetSecs: number) => void;
  onUserInteraction?: () => void;
  autoSkipIntro: boolean;
}

const AUTO_SKIP_UNDO_MS = 4000;

export function useSkipSegments({
  session,
  currentTime,
  effectiveDuration,
  hasNextEpisode,
  onNextEpisode,
  seekTo,
  onUserInteraction,
  autoSkipIntro,
}: UseSkipSegmentsOptions) {
  const [skipSegments, setSkipSegments] = useState<SkipSegment[]>([]);
  const [dismissedSkipKey, setDismissedSkipKey] = useState<string | null>(null);
  const [pendingIntroSkip, setPendingIntroSkip] = useState<SkipSegment | null>(null);
  const lastAutoSkipKeyRef = useRef<string | null>(null);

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

  useEffect(() => {
    if (!autoSkipIntro) {
      lastAutoSkipKeyRef.current = null;
      return;
    }
    const segment = activeSkipSegment;
    if (!segment || segment.kind !== "intro") {
      return;
    }
    const key = `${segment.start_secs}:${segment.end_secs}`;
    if (lastAutoSkipKeyRef.current === key) {
      return;
    }
    lastAutoSkipKeyRef.current = key;
    seekTo(segment.end_secs);
    setPendingIntroSkip(segment);
  }, [autoSkipIntro, activeSkipSegment, seekTo]);

  useEffect(() => {
    if (!pendingIntroSkip) {
      return;
    }
    const timer = window.setTimeout(() => {
      setPendingIntroSkip(null);
    }, AUTO_SKIP_UNDO_MS);
    return () => window.clearTimeout(timer);
  }, [pendingIntroSkip]);

  const undoIntroSkip = useCallback(() => {
    if (!pendingIntroSkip) {
      return;
    }
    lastAutoSkipKeyRef.current = `${pendingIntroSkip.start_secs}:${pendingIntroSkip.end_secs}`;
    onUserInteraction?.();
    seekTo(pendingIntroSkip.start_secs);
    setPendingIntroSkip(null);
  }, [pendingIntroSkip, seekTo, onUserInteraction]);

  const handleSkipActiveSegment = useCallback(() => {
    if (!activeSkipSegment) {
      return;
    }
    const action = computeSafeSkipAction(
      activeSkipSegment,
      effectiveDuration,
      Boolean(hasNextEpisode && onNextEpisode),
    );
    onUserInteraction?.();
    if (action.action === "next_episode" && onNextEpisode) {
      onNextEpisode();
      return;
    }
    if (action.action === "seek") {
      seekTo(action.targetSecs);
    }
  }, [activeSkipSegment, effectiveDuration, hasNextEpisode, onNextEpisode, seekTo, onUserInteraction]);

  useEffect(() => {
    function onSkipHotkey(event: KeyboardEvent) {
      const target = event.target as HTMLElement | null;
      if (hasCommandModifier(event) || isInteractiveControlElement(target)) {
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
    pendingIntroSkip,
    undoIntroSkip,
  };
}
