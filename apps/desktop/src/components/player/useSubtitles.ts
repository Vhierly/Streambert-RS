import { useCallback, useEffect, useMemo, useRef, useState, type MutableRefObject } from "react";
import { api } from "@/lib/ipc";
import type { SubtitleBgOpacity, SubtitleColor } from "@/lib/playerPrefs";
import {
  mergeCoverageRanges,
  needsEmbeddedSubRestart,
  type SubtitleCoverageRange,
} from "@/lib/skipSafety";
import {
  findBestEmbeddedSubtitle,
  findBestOnlineSubtitle,
  mergeVttTracks,
  parseVttCues,
  shiftVttClient,
} from "@/lib/subtitles";
import type { LoadedSubtitleTrack, OnlineSubtitleItem, PlaybackSession } from "@/types/player";
import { SUB_OFFSET_MAX, SUB_OFFSET_MIN } from "./types";

const MAX_ONLINE_AUTO_RETRIES = 2;
const ONLINE_AUTO_RETRY_DELAY_MS = 400;

interface UseSubtitlesOptions {
  session: PlaybackSession;
  initialSubLangFilter: string;
  initialSubSizePx: number;
  initialAutoSelectSubtitles: boolean;
  initialSubColor: SubtitleColor;
  initialSubBgOpacity: SubtitleBgOpacity;
  initialSubBottomOffsetPx: number;
  currentTime: number;
  mountedRef: MutableRefObject<boolean>;
  effectiveDurationRef: MutableRefObject<number>;
  setOpenMenu: React.Dispatch<React.SetStateAction<"cc" | "settings" | null>>;
}

export function useSubtitles({
  session,
  initialSubLangFilter,
  initialSubSizePx,
  initialAutoSelectSubtitles,
  initialSubColor,
  initialSubBgOpacity,
  initialSubBottomOffsetPx,
  currentTime,
  mountedRef,
  effectiveDurationRef,
  setOpenMenu,
}: UseSubtitlesOptions) {
  const subInputRef = useRef<HTMLInputElement | null>(null);
  const embeddedSubAbortRef = useRef<AbortController | null>(null);
  const activeEmbeddedRef = useRef<{ subIdx: number; label: string; startSecs: number } | null>(
    null,
  );
  const embeddedStreamingRef = useRef<boolean>(false);
  const embeddedMetaRef = useRef<
    Map<
      string,
      {
        subIdx: number;
        label: string;
        completed: boolean;
        ranges: SubtitleCoverageRange[];
      }
    >
  >(new Map());
  const lastSelectedSubIdRef = useRef<string | null>(null);
  const onlineSubReqRef = useRef(0);
  const onlineSearchReqRef = useRef(0);
  const subTracksRef = useRef<LoadedSubtitleTrack[]>([]);
  const subOffsetSecsRef = useRef(0);
  const currentTimeRef = useRef(currentTime);
  currentTimeRef.current = currentTime;
  const sessionStartPendingRef = useRef(false);
  const userOverrodeSubRef = useRef(false);
  const autoSelectedSessionRef = useRef<string | null>(null);
  const autoEmbeddedPendingSessionRef = useRef<string | null>(null);
  const embeddedAutoFailedSessionRef = useRef<string | null>(null);
  const onlineAutoAttemptsRef = useRef(0);
  const onlineExhaustedSessionRef = useRef<string | null>(null);
  const onlineRetryTimerRef = useRef<number | null>(null);
  const autoSelectGenRef = useRef(0);

  const sessionKey = `${session.streamUrl}|${session.remuxToken ?? ""}|${session.magnetToken ?? ""}`;
  const sessionKeyRef = useRef(sessionKey);
  sessionKeyRef.current = sessionKey;
  const onlineSearchKey = `${session.mediaKind}|${session.imdbId ?? ""}|${session.season ?? ""}|${session.episode ?? ""}`;

  const [subTracks, setSubTracks] = useState<LoadedSubtitleTrack[]>([]);
  const [onlineSubsState, setOnlineSubsState] = useState<{
    key: string;
    items: OnlineSubtitleItem[];
  }>({ key: "", items: [] });
  const [loadingOnlineSubs, setLoadingOnlineSubs] = useState(false);
  const [subLangFilter, setSubLangFilterState] = useState<string>(initialSubLangFilter);
  const [autoSelectSubtitles, setAutoSelectSubtitles] = useState<boolean>(
    initialAutoSelectSubtitles,
  );
  const [loadingSubId, setLoadingSubId] = useState<string | null>(null);
  const [embeddedStreaming, setEmbeddedStreaming] = useState<boolean>(false);
  const [subError, setSubError] = useState<string | null>(null);
  const [selectedSubId, setSelectedSubId] = useState<string>("off");
  const selectedSubIdRef = useRef(selectedSubId);
  selectedSubIdRef.current = selectedSubId;
  const [autoSelectRetryTick, setAutoSelectRetryTick] = useState(0);
  const [subOffsetSecs, setSubOffsetSecs] = useState(0);
  const [subSizePx, setSubSizePx] = useState(initialSubSizePx);
  const [subColor, setSubColor] = useState<SubtitleColor>(initialSubColor);
  const [subBgOpacity, setSubBgOpacity] = useState<SubtitleBgOpacity>(initialSubBgOpacity);
  const [subBottomOffsetPx, setSubBottomOffsetPx] = useState<number>(initialSubBottomOffsetPx);

  const onlineSubs = useMemo(
    () => (onlineSubsState.key === onlineSearchKey ? onlineSubsState.items : []),
    [onlineSubsState, onlineSearchKey],
  );

  useEffect(() => {
    subTracksRef.current = subTracks;
  }, [subTracks]);

  useEffect(() => {
    if (selectedSubId !== "off") {
      lastSelectedSubIdRef.current = selectedSubId;
    }
  }, [selectedSubId]);

  useEffect(() => {
    onlineSubReqRef.current += 1;
    embeddedSubAbortRef.current?.abort();
    embeddedSubAbortRef.current = null;
    activeEmbeddedRef.current = null;
    embeddedStreamingRef.current = false;
    embeddedMetaRef.current.clear();
    lastSelectedSubIdRef.current = null;
    subOffsetSecsRef.current = 0;
    sessionStartPendingRef.current = true;
    userOverrodeSubRef.current = false;
    autoSelectedSessionRef.current = null;
    autoEmbeddedPendingSessionRef.current = null;
    embeddedAutoFailedSessionRef.current = null;
    onlineAutoAttemptsRef.current = 0;
    onlineExhaustedSessionRef.current = null;
    autoSelectGenRef.current += 1;
    if (onlineRetryTimerRef.current !== null) {
      window.clearTimeout(onlineRetryTimerRef.current);
      onlineRetryTimerRef.current = null;
    }
    setEmbeddedStreaming(false);
    setLoadingSubId(null);
    setSubError(null);
    setSubTracks([]);
    setSelectedSubId("off");
    setSubOffsetSecs(0);
    return () => {
      if (onlineRetryTimerRef.current !== null) {
        window.clearTimeout(onlineRetryTimerRef.current);
        onlineRetryTimerRef.current = null;
      }
    };
  }, [sessionKey]);

  const fetchOnlineSubtitles = useCallback(async () => {
    const searchReqId = ++onlineSearchReqRef.current;
    if (!session.imdbId) {
      if (mountedRef.current) {
        setOnlineSubsState({ key: onlineSearchKey, items: [] });
      }
      return;
    }
    setLoadingOnlineSubs(true);
    try {
      const subs = await api.searchOnlineSubtitles(
        session.mediaKind,
        session.imdbId,
        session.season,
        session.episode,
      );
      if (mountedRef.current && searchReqId === onlineSearchReqRef.current) {
        setOnlineSubsState({ key: onlineSearchKey, items: subs });
      }
    } catch {
      // Preserve UI state when subtitle endpoints time out.
    } finally {
      if (mountedRef.current && searchReqId === onlineSearchReqRef.current) {
        setLoadingOnlineSubs(false);
      }
    }
  }, [
    session.mediaKind,
    session.imdbId,
    session.season,
    session.episode,
    onlineSearchKey,
    mountedRef,
  ]);

  useEffect(() => {
    let active = true;
    const searchReqId = ++onlineSearchReqRef.current;
    setOnlineSubsState({ key: onlineSearchKey, items: [] });
    setSubError(null);

    if (session.imdbId) {
      setLoadingOnlineSubs(true);
      api
        .searchOnlineSubtitles(session.mediaKind, session.imdbId, session.season, session.episode)
        .then((subs) => {
          if (active && searchReqId === onlineSearchReqRef.current) {
            setOnlineSubsState({ key: onlineSearchKey, items: subs });
          }
        })
        .catch(() => {})
        .finally(() => {
          if (active && searchReqId === onlineSearchReqRef.current) {
            setLoadingOnlineSubs(false);
          }
        });
    } else {
      setLoadingOnlineSubs(false);
    }

    return () => {
      active = false;
    };
  }, [session.mediaKind, session.imdbId, session.season, session.episode, onlineSearchKey]);

  const startEmbeddedSubStream = useCallback(
    async (subIdx: number, label: string, startSecs: number): Promise<boolean> => {
      const token = session.remuxToken ?? session.magnetToken;
      if (!token) {
        return false;
      }
      const trackId = `emb-${subIdx}`;
      const startParam = Math.max(0, Math.floor(startSecs));
      const priorSelectedId = selectedSubIdRef.current;
      onlineSubReqRef.current += 1;
      embeddedSubAbortRef.current?.abort();
      const controller = new AbortController();
      embeddedSubAbortRef.current = controller;
      activeEmbeddedRef.current = { subIdx, label, startSecs: startParam };

      setSubError(null);
      setLoadingSubId(trackId);
      setSelectedSubId(trackId);

      const revertFailedSelection = () => {
        setSelectedSubId((prev) =>
          prev === trackId ? (priorSelectedId !== trackId ? priorSelectedId : "off") : prev,
        );
        if (embeddedSubAbortRef.current === controller) {
          activeEmbeddedRef.current = null;
        }
      };

      const priorTrack = subTracksRef.current.find((t) => t.id === trackId);
      const baseVtt =
        priorTrack && priorTrack.vtt.trim().length > 10 ? priorTrack.vtt : "";
      const priorMeta = embeddedMetaRef.current.get(trackId);
      const baseRanges = priorMeta?.ranges ?? [];
      embeddedMetaRef.current.set(trackId, {
        subIdx,
        label,
        completed: priorMeta?.completed ?? false,
        ranges: mergeCoverageRanges([
          ...baseRanges,
          { startSecs: startParam, endSecs: startParam },
        ]),
      });

      if (!session.remuxUrl) {
        try {
          const vtt = await api.extractEmbeddedSubtitle(token, subIdx);
          if (controller.signal.aborted) {
            return false;
          }
          setSubTracks((prev) => {
            const others = prev.filter((t) => t.id !== trackId);
            return [...others, { id: trackId, label, vtt }];
          });
          embeddedMetaRef.current.set(trackId, {
            subIdx,
            label,
            completed: true,
            ranges: [
              {
                startSecs: 0,
                endSecs: Math.max(effectiveDurationRef.current, Number.MAX_SAFE_INTEGER),
              },
            ],
          });
          return true;
        } catch (err) {
          if (!controller.signal.aborted) {
            setSubError(err instanceof Error ? err.message : String(err));
            revertFailedSelection();
          }
          return false;
        } finally {
          if (!controller.signal.aborted) {
            setLoadingSubId(null);
          }
        }
      }

      const placeholderInserted = !subTracksRef.current.some((t) => t.id === trackId);
      setSubTracks((prev) => {
        if (prev.some((t) => t.id === trackId)) {
          return prev;
        }
        return [...prev, { id: trackId, label, vtt: "WEBVTT\n\n" }];
      });

      try {
        const streamOrigin = new URL(session.remuxUrl).origin;
        const extractUrl = `${streamOrigin}/extract-sub/${token}/${subIdx}.vtt?start=${startParam}`;
        const res = await fetch(extractUrl, { signal: controller.signal });
        if (!res.ok) {
          const msg = await res.text().catch(() => "");
          throw new Error(msg || `Embedded subtitle failed (${res.status})`);
        }
        setLoadingSubId(null);
        embeddedStreamingRef.current = true;
        setEmbeddedStreaming(true);

        const updateCoverageFromVtt = (incomingRaw: string, finished: boolean) => {
          const cues = parseVttCues(incomingRaw);
          let maxEnd = startParam;
          for (const cue of cues) {
            if (cue.endSecs > maxEnd) {
              maxEnd = cue.endSecs;
            }
          }
          if (finished && effectiveDurationRef.current > maxEnd) {
            maxEnd = effectiveDurationRef.current;
          }
          const completed =
            Boolean(embeddedMetaRef.current.get(trackId)?.completed) ||
            (finished && startParam <= 0.5);
          embeddedMetaRef.current.set(trackId, {
            subIdx,
            label,
            completed,
            ranges: mergeCoverageRanges([
              ...baseRanges,
              { startSecs: startParam, endSecs: maxEnd },
            ]),
          });
        };

        const reader = res.body?.getReader();
        if (!reader) {
          const fullText = await res.text();
          if (!controller.signal.aborted && fullText.trim()) {
            const merged = mergeVttTracks(baseVtt, fullText);
            updateCoverageFromVtt(fullText, true);
            setSubTracks((prev) => {
              const others = prev.filter((t) => t.id !== trackId);
              return [...others, { id: trackId, label, vtt: merged }];
            });
          }
          return !controller.signal.aborted;
        }

        const decoder = new TextDecoder();
        let accumulated = "";
        while (true) {
          const { done, value } = await reader.read();
          if (controller.signal.aborted) {
            break;
          }
          if (value && value.length > 0) {
            accumulated += decoder.decode(value, { stream: true });
          } else if (done) {
            accumulated += decoder.decode();
          }
          if ((value && value.length > 0) || done) {
            const nextVtt = mergeVttTracks(baseVtt, accumulated);
            updateCoverageFromVtt(accumulated, done);
            if (nextVtt.trim().length > 0) {
              setSubTracks((prev) => {
                const idx = prev.findIndex((t) => t.id === trackId);
                if (idx === -1) {
                  return [...prev, { id: trackId, label, vtt: nextVtt }];
                }
                const next = [...prev];
                next[idx] = { id: trackId, label, vtt: nextVtt };
                return next;
              });
            }
          }
          if (done) {
            break;
          }
        }
        return !controller.signal.aborted;
      } catch (err) {
        if (!controller.signal.aborted) {
          setSubError(err instanceof Error ? err.message : String(err));
          revertFailedSelection();
          if (placeholderInserted) {
            setSubTracks((prev) => prev.filter((t) => t.id !== trackId));
          }
        }
        return false;
      } finally {
        if (embeddedSubAbortRef.current === controller) {
          setLoadingSubId(null);
          embeddedStreamingRef.current = false;
          setEmbeddedStreaming(false);
        }
      }
    },
    [session.remuxToken, session.magnetToken, session.remuxUrl, effectiveDurationRef],
  );

  const activateEmbeddedSub = useCallback(
    async (subIdx: number, label: string, targetTimeSecs: number): Promise<boolean> => {
      onlineSubReqRef.current += 1;
      const trackId = `emb-${subIdx}`;
      const meta = embeddedMetaRef.current.get(trackId);
      const track = subTracksRef.current.find((t) => t.id === trackId);
      const parsedCues = track
        ? parseVttCues(shiftVttClient(track.vtt, subOffsetSecs))
        : [];
      const isActivelyStreamingThis =
        activeEmbeddedRef.current?.subIdx === subIdx && embeddedStreamingRef.current;

      if (activeEmbeddedRef.current && activeEmbeddedRef.current.subIdx !== subIdx) {
        embeddedSubAbortRef.current?.abort();
        activeEmbeddedRef.current = null;
        embeddedStreamingRef.current = false;
        setEmbeddedStreaming(false);
      }

      setLoadingSubId(null);
      setSelectedSubId(trackId);

      if (meta?.completed) {
        return true;
      }

      const activeStart = activeEmbeddedRef.current?.startSecs ?? 0;
      const needsRestart =
        !isActivelyStreamingThis ||
        needsEmbeddedSubRestart(
          targetTimeSecs,
          activeStart,
          parsedCues,
          meta?.ranges,
          meta?.completed,
        );
      if (needsRestart) {
        return await startEmbeddedSubStream(subIdx, label, Math.max(0, targetTimeSecs - 5));
      }
      return true;
    },
    [startEmbeddedSubStream, subOffsetSecs],
  );

  const maybeRestartEmbeddedOnSeek = useCallback(
    (clampedSecs: number) => {
      const emb = activeEmbeddedRef.current;
      if (emb && session.remuxUrl && selectedSubId === `emb-${emb.subIdx}`) {
        const trackId = `emb-${emb.subIdx}`;
        const track = subTracksRef.current.find((t) => t.id === trackId);
        const parsedCues = track
          ? parseVttCues(shiftVttClient(track.vtt, subOffsetSecs))
          : [];
        const meta = embeddedMetaRef.current.get(trackId);
        if (
          needsEmbeddedSubRestart(
            clampedSecs,
            emb.startSecs,
            parsedCues,
            meta?.ranges,
            meta?.completed,
          )
        ) {
          void startEmbeddedSubStream(emb.subIdx, emb.label, Math.max(0, clampedSecs - 5));
        }
      }
    },
    [session.remuxUrl, selectedSubId, subOffsetSecs, startEmbeddedSubStream],
  );

  const disableSubtitles = useCallback(() => {
    userOverrodeSubRef.current = true;
    onlineSubReqRef.current += 1;
    embeddedSubAbortRef.current?.abort();
    activeEmbeddedRef.current = null;
    embeddedStreamingRef.current = false;
    setEmbeddedStreaming(false);
    setLoadingSubId(null);
    setSelectedSubId("off");
  }, []);

  const selectLoadedTrack = useCallback(
    (track: LoadedSubtitleTrack) => {
      userOverrodeSubRef.current = true;
      if (track.id.startsWith("emb-")) {
        const subIdx = Number.parseInt(track.id.slice(4), 10);
        if (Number.isFinite(subIdx)) {
          void activateEmbeddedSub(subIdx, track.label, currentTime);
          return;
        }
      }
      onlineSubReqRef.current += 1;
      embeddedSubAbortRef.current?.abort();
      activeEmbeddedRef.current = null;
      embeddedStreamingRef.current = false;
      setEmbeddedStreaming(false);
      setLoadingSubId(null);
      setSelectedSubId(track.id);
    },
    [activateEmbeddedSub, currentTime],
  );

  const toggleCaptionsShortcut = useCallback(
    (curSelectedSubId: string, curTracks: LoadedSubtitleTrack[], curTime: number) => {
      userOverrodeSubRef.current = true;
      if (curSelectedSubId !== "off") {
        disableSubtitles();
      } else if (curTracks.length > 0) {
        const preferredId =
          lastSelectedSubIdRef.current &&
          curTracks.some((t) => t.id === lastSelectedSubIdRef.current)
            ? lastSelectedSubIdRef.current
            : curTracks[0].id;
        const targetTrack = curTracks.find((t) => t.id === preferredId) ?? curTracks[0];
        if (targetTrack.id.startsWith("emb-")) {
          const subIdx = Number.parseInt(targetTrack.id.slice(4), 10);
          if (Number.isFinite(subIdx)) {
            void activateEmbeddedSub(subIdx, targetTrack.label, curTime);
            return;
          }
        }
        onlineSubReqRef.current += 1;
        setLoadingSubId(null);
        setSelectedSubId(targetTrack.id);
      } else {
        setOpenMenu("cc");
      }
    },
    [disableSubtitles, activateEmbeddedSub, setOpenMenu],
  );

  const handleSubtitleFileChange = useCallback(
    async (event: React.ChangeEvent<HTMLInputElement>) => {
      const file = event.target.files?.[0];
      if (!file) {
        return;
      }
      const importReqId = ++onlineSubReqRef.current;
      const importSessionKey = sessionKey;
      const isCurrentImport = () =>
        mountedRef.current &&
        importReqId === onlineSubReqRef.current &&
        importSessionKey === sessionKeyRef.current;
      userOverrodeSubRef.current = true;
      setLoadingSubId(null);
      setSubError(null);
      try {
        const raw = await file.text();
        if (!isCurrentImport()) {
          return;
        }
        const vtt = await api.convertSubtitleText(raw);
        if (!isCurrentImport()) {
          return;
        }
        embeddedSubAbortRef.current?.abort();
        embeddedSubAbortRef.current = null;
        activeEmbeddedRef.current = null;
        embeddedStreamingRef.current = false;
        setEmbeddedStreaming(false);
        const id = `local-${Date.now()}`;
        setSubTracks((prev) => [...prev, { id, label: file.name, vtt }]);
        setSelectedSubId(id);
        setOpenMenu("cc");
      } catch (err) {
        if (!isCurrentImport()) {
          return;
        }
        setSubError(err instanceof Error ? err.message : String(err));
      } finally {
        event.target.value = "";
      }
    },
    [mountedRef, sessionKey, setOpenMenu],
  );

  const selectOnlineSubInternal = useCallback(
    async (sub: OnlineSubtitleItem): Promise<boolean> => {
      const abortEmbedded = () => {
        embeddedSubAbortRef.current?.abort();
        embeddedSubAbortRef.current = null;
        activeEmbeddedRef.current = null;
        embeddedStreamingRef.current = false;
        setEmbeddedStreaming(false);
      };
      const reqId = ++onlineSubReqRef.current;
      const trackId = `online-${sub.id}`;
      const existing = subTracksRef.current.find((t) => t.id === trackId);
      if (existing) {
        abortEmbedded();
        setLoadingSubId(null);
        setSubError(null);
        setSelectedSubId(existing.id);
        return true;
      }
      setLoadingSubId(sub.id);
      setSubError(null);
      try {
        const vtt = await api.fetchSubtitleVtt(sub.url);
        if (!mountedRef.current || reqId !== onlineSubReqRef.current) {
          return false;
        }
        abortEmbedded();
        setSubTracks((prev) => [
          ...prev.filter((t) => t.id !== trackId),
          { id: trackId, label: `${sub.lang_label} (${sub.source})`, vtt },
        ]);
        setSelectedSubId(trackId);
        return true;
      } catch (err) {
        if (!mountedRef.current || reqId !== onlineSubReqRef.current) {
          return false;
        }
        setSubError(err instanceof Error ? err.message : String(err));
        return false;
      } finally {
        if (mountedRef.current && reqId === onlineSubReqRef.current) {
          setLoadingSubId(null);
        }
      }
    },
    [mountedRef],
  );

  const handleSelectOnlineSub = useCallback(
    async (sub: OnlineSubtitleItem) => {
      userOverrodeSubRef.current = true;
      await selectOnlineSubInternal(sub);
    },
    [selectOnlineSubInternal],
  );

  const handleSelectEmbeddedSub = useCallback(
    async (subIdx: number, label: string) => {
      userOverrodeSubRef.current = true;
      await activateEmbeddedSub(subIdx, label, currentTime);
    },
    [activateEmbeddedSub, currentTime],
  );

  useEffect(() => {
    if (
      !autoSelectSubtitles ||
      subLangFilter === "all" ||
      userOverrodeSubRef.current ||
      autoSelectedSessionRef.current === sessionKey ||
      autoEmbeddedPendingSessionRef.current === sessionKey
    ) {
      return;
    }

    const targetSession = sessionKey;
    const gen = autoSelectGenRef.current;
    if (
      (session.remuxToken ?? session.magnetToken) &&
      embeddedAutoFailedSessionRef.current !== sessionKey
    ) {
      const bestEmbedded = findBestEmbeddedSubtitle(session.embeddedSubs ?? [], subLangFilter);
      if (bestEmbedded) {
        const startSecs = sessionStartPendingRef.current ? 0 : currentTimeRef.current;
        sessionStartPendingRef.current = false;
        autoEmbeddedPendingSessionRef.current = sessionKey;
        void activateEmbeddedSub(bestEmbedded.sub_idx, bestEmbedded.label, startSecs).then(
          (ok) => {
            if (gen !== autoSelectGenRef.current) {
              return;
            }
            if (autoEmbeddedPendingSessionRef.current === targetSession) {
              autoEmbeddedPendingSessionRef.current = null;
            }
            if (
              !mountedRef.current ||
              sessionKeyRef.current !== targetSession ||
              userOverrodeSubRef.current
            ) {
              return;
            }
            if (ok) {
              autoSelectedSessionRef.current = targetSession;
            } else {
              embeddedAutoFailedSessionRef.current = targetSession;
              setAutoSelectRetryTick((tick) => tick + 1);
            }
          },
        );
        return;
      }
    }

    if (onlineExhaustedSessionRef.current === targetSession) {
      return;
    }
    const bestOnline = findBestOnlineSubtitle(onlineSubs, subLangFilter);
    if (bestOnline) {
      sessionStartPendingRef.current = false;
      void selectOnlineSubInternal(bestOnline).then((ok) => {
        if (
          !mountedRef.current ||
          sessionKeyRef.current !== targetSession ||
          gen !== autoSelectGenRef.current ||
          userOverrodeSubRef.current
        ) {
          return;
        }
        if (ok) {
          onlineAutoAttemptsRef.current = 0;
          autoSelectedSessionRef.current = targetSession;
          return;
        }
        const attempts = onlineAutoAttemptsRef.current + 1;
        onlineAutoAttemptsRef.current = attempts;
        if (attempts > MAX_ONLINE_AUTO_RETRIES) {
          onlineExhaustedSessionRef.current = targetSession;
          return;
        }
        if (onlineRetryTimerRef.current !== null) {
          window.clearTimeout(onlineRetryTimerRef.current);
        }
        onlineRetryTimerRef.current = window.setTimeout(() => {
          onlineRetryTimerRef.current = null;
          if (
            mountedRef.current &&
            sessionKeyRef.current === targetSession &&
            gen === autoSelectGenRef.current &&
            !userOverrodeSubRef.current
          ) {
            setAutoSelectRetryTick((tick) => tick + 1);
          }
        }, ONLINE_AUTO_RETRY_DELAY_MS);
      });
    }
  }, [
    autoSelectSubtitles,
    subLangFilter,
    sessionKey,
    session.remuxToken,
    session.magnetToken,
    session.embeddedSubs,
    onlineSubs,
    autoSelectRetryTick,
    mountedRef,
    activateEmbeddedSub,
    selectOnlineSubInternal,
  ]);

  const handleSetSubLangFilter = useCallback(
    (filterId: string) => {
      setSubLangFilterState(filterId);
      if (!autoSelectSubtitles) {
        return;
      }
      autoSelectGenRef.current += 1;
      autoSelectedSessionRef.current = null;
      embeddedAutoFailedSessionRef.current = null;
      autoEmbeddedPendingSessionRef.current = null;
      onlineExhaustedSessionRef.current = null;
      onlineAutoAttemptsRef.current = 0;
      if (onlineRetryTimerRef.current !== null) {
        window.clearTimeout(onlineRetryTimerRef.current);
        onlineRetryTimerRef.current = null;
      }
      setAutoSelectRetryTick((tick) => tick + 1);
    },
    [autoSelectSubtitles],
  );

  const adjustSubOffset = useCallback((deltaSecs: number): number => {
    const raw = subOffsetSecsRef.current + deltaSecs;
    const clamped = Math.min(SUB_OFFSET_MAX, Math.max(SUB_OFFSET_MIN, raw));
    const rounded = Number(clamped.toFixed(2));
    const next = Object.is(rounded, -0) || Math.abs(rounded) < 0.001 ? 0 : rounded;
    subOffsetSecsRef.current = next;
    setSubOffsetSecs(next);
    return next;
  }, []);

  const resetSubOffset = useCallback((): number => {
    subOffsetSecsRef.current = 0;
    setSubOffsetSecs(0);
    return 0;
  }, []);

  const activeCues = useMemo(() => {
    if (selectedSubId === "off") {
      return [];
    }
    const track = subTracks.find((t) => t.id === selectedSubId);
    if (!track) {
      return [];
    }
    const shifted = shiftVttClient(track.vtt, subOffsetSecs);
    return parseVttCues(shifted);
  }, [selectedSubId, subTracks, subOffsetSecs]);

  const activeCueText = useMemo(() => {
    if (activeCues.length === 0) {
      return "";
    }
    return activeCues
      .filter((cue) => currentTime >= cue.startSecs && currentTime <= cue.endSecs)
      .map((cue) => cue.text)
      .join("\n");
  }, [activeCues, currentTime]);

  const filteredOnlineSubs = useMemo(() => {
    const list =
      subLangFilter === "all"
        ? onlineSubs
        : onlineSubs.filter((s) => s.lang === subLangFilter);
    return list.slice(0, 24);
  }, [onlineSubs, subLangFilter]);

  const abortEmbeddedSub = useCallback(() => {
    embeddedSubAbortRef.current?.abort();
  }, []);

  return {
    subInputRef,
    subTracks,
    onlineSubs,
    loadingOnlineSubs,
    subLangFilter,
    setSubLangFilter: handleSetSubLangFilter,
    autoSelectSubtitles,
    setAutoSelectSubtitles,
    loadingSubId,
    embeddedStreaming,
    subError,
    selectedSubId,
    subOffsetSecs,
    setSubOffsetSecs,
    adjustSubOffset,
    resetSubOffset,
    subSizePx,
    setSubSizePx,
    subColor,
    setSubColor,
    subBgOpacity,
    setSubBgOpacity,
    subBottomOffsetPx,
    setSubBottomOffsetPx,
    activeCueText,
    filteredOnlineSubs,
    fetchOnlineSubtitles,
    activateEmbeddedSub,
    maybeRestartEmbeddedOnSeek,
    disableSubtitles,
    selectLoadedTrack,
    toggleCaptionsShortcut,
    handleSubtitleFileChange,
    handleSelectOnlineSub,
    handleSelectEmbeddedSub,
    abortEmbeddedSub,
  };
}
