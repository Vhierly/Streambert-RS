import { useCallback, useEffect, useMemo, useRef, useState, type MutableRefObject } from "react";
import { api } from "@/lib/ipc";
import {
  mergeCoverageRanges,
  needsEmbeddedSubRestart,
  type SubtitleCoverageRange,
} from "@/lib/skipSafety";
import { mergeVttTracks, parseVttCues, shiftVttClient } from "@/lib/subtitles";
import type { LoadedSubtitleTrack, OnlineSubtitleItem, PlaybackSession } from "@/types/player";

interface UseSubtitlesOptions {
  session: PlaybackSession;
  initialSubLangFilter: string;
  initialSubSizePx: number;
  currentTime: number;
  mountedRef: MutableRefObject<boolean>;
  effectiveDurationRef: MutableRefObject<number>;
  setOpenMenu: React.Dispatch<React.SetStateAction<"cc" | "settings" | null>>;
}

export function useSubtitles({
  session,
  initialSubLangFilter,
  initialSubSizePx,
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
  const subTracksRef = useRef<LoadedSubtitleTrack[]>([]);

  const [subTracks, setSubTracks] = useState<LoadedSubtitleTrack[]>([]);
  const [onlineSubs, setOnlineSubs] = useState<OnlineSubtitleItem[]>([]);
  const [loadingOnlineSubs, setLoadingOnlineSubs] = useState(false);
  const [subLangFilter, setSubLangFilter] = useState<string>(initialSubLangFilter);
  const [loadingSubId, setLoadingSubId] = useState<string | null>(null);
  const [embeddedStreaming, setEmbeddedStreaming] = useState<boolean>(false);
  const [subError, setSubError] = useState<string | null>(null);
  const [selectedSubId, setSelectedSubId] = useState<string>("off");
  const [subOffsetSecs, setSubOffsetSecs] = useState(0);
  const [subSizePx, setSubSizePx] = useState(initialSubSizePx);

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
    setEmbeddedStreaming(false);
    setLoadingSubId(null);
    setSubError(null);
    setSubTracks([]);
    setSelectedSubId("off");
    setSubOffsetSecs(0);
  }, [session.streamUrl, session.remuxToken, session.magnetToken]);

  const fetchOnlineSubtitles = useCallback(async () => {
    if (!session.imdbId) {
      if (mountedRef.current) {
        setOnlineSubs([]);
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
      if (mountedRef.current) {
        setOnlineSubs(subs);
      }
    } catch {
      // Preserve UI state when subtitle endpoints time out.
    } finally {
      if (mountedRef.current) {
        setLoadingOnlineSubs(false);
      }
    }
  }, [session.mediaKind, session.imdbId, session.season, session.episode, mountedRef]);

  useEffect(() => {
    let active = true;
    setOnlineSubs([]);
    setSubError(null);

    if (session.imdbId) {
      setLoadingOnlineSubs(true);
      api
        .searchOnlineSubtitles(session.mediaKind, session.imdbId, session.season, session.episode)
        .then((subs) => {
          if (active) {
            setOnlineSubs(subs);
          }
        })
        .catch(() => {})
        .finally(() => {
          if (active) {
            setLoadingOnlineSubs(false);
          }
        });
    } else {
      setLoadingOnlineSubs(false);
    }

    return () => {
      active = false;
    };
  }, [session.mediaKind, session.imdbId, session.season, session.episode]);

  const startEmbeddedSubStream = useCallback(
    async (subIdx: number, label: string, startSecs: number) => {
      const token = session.remuxToken ?? session.magnetToken;
      if (!token) {
        return;
      }
      const trackId = `emb-${subIdx}`;
      const startParam = Math.max(0, Math.floor(startSecs));
      onlineSubReqRef.current += 1;
      embeddedSubAbortRef.current?.abort();
      const controller = new AbortController();
      embeddedSubAbortRef.current = controller;
      activeEmbeddedRef.current = { subIdx, label, startSecs: startParam };

      setSubError(null);
      setLoadingSubId(trackId);
      setSelectedSubId(trackId);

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
            return;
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
        } catch (err) {
          if (!controller.signal.aborted) {
            setSubError(err instanceof Error ? err.message : String(err));
          }
        } finally {
          if (!controller.signal.aborted) {
            setLoadingSubId(null);
          }
        }
        return;
      }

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
          return;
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
      } catch (err) {
        if ((err as Error)?.name !== "AbortError") {
          setSubError(err instanceof Error ? err.message : String(err));
        }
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
    async (subIdx: number, label: string, targetTimeSecs: number) => {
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
        return;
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
        await startEmbeddedSubStream(subIdx, label, Math.max(0, targetTimeSecs - 5));
      }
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
      onlineSubReqRef.current += 1;
      embeddedSubAbortRef.current?.abort();
      activeEmbeddedRef.current = null;
      embeddedStreamingRef.current = false;
      setEmbeddedStreaming(false);
      setLoadingSubId(null);
      setSubError(null);
      try {
        const raw = await file.text();
        const vtt = await api.convertSubtitleText(raw);
        const id = `local-${Date.now()}`;
        setSubTracks((prev) => [...prev, { id, label: file.name, vtt }]);
        setSelectedSubId(id);
        setOpenMenu("cc");
      } catch (err) {
        setSubError(err instanceof Error ? err.message : String(err));
      } finally {
        event.target.value = "";
      }
    },
    [setOpenMenu],
  );

  const handleSelectOnlineSub = useCallback(
    async (sub: OnlineSubtitleItem) => {
      const reqId = ++onlineSubReqRef.current;
      embeddedSubAbortRef.current?.abort();
      activeEmbeddedRef.current = null;
      embeddedStreamingRef.current = false;
      setEmbeddedStreaming(false);
      const trackId = `online-${sub.id}`;
      const existing = subTracksRef.current.find((t) => t.id === trackId);
      if (existing) {
        setLoadingSubId(null);
        setSubError(null);
        setSelectedSubId(existing.id);
        return;
      }
      setLoadingSubId(sub.id);
      setSubError(null);
      try {
        const vtt = await api.fetchSubtitleVtt(sub.url);
        if (!mountedRef.current || reqId !== onlineSubReqRef.current) {
          return;
        }
        setSubTracks((prev) => [
          ...prev.filter((t) => t.id !== trackId),
          { id: trackId, label: `${sub.lang_label} (${sub.source})`, vtt },
        ]);
        setSelectedSubId(trackId);
      } catch (err) {
        if (!mountedRef.current || reqId !== onlineSubReqRef.current) {
          return;
        }
        setSubError(err instanceof Error ? err.message : String(err));
      } finally {
        if (mountedRef.current && reqId === onlineSubReqRef.current) {
          setLoadingSubId(null);
        }
      }
    },
    [mountedRef],
  );

  const handleSelectEmbeddedSub = useCallback(
    async (subIdx: number, label: string) => {
      await activateEmbeddedSub(subIdx, label, currentTime);
    },
    [activateEmbeddedSub, currentTime],
  );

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
    setSubLangFilter,
    loadingSubId,
    embeddedStreaming,
    subError,
    selectedSubId,
    subOffsetSecs,
    setSubOffsetSecs,
    subSizePx,
    setSubSizePx,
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
