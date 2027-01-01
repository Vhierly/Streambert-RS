import { stripHtmlTags } from "@/lib/textFormat";
import type { EmbeddedSubtitleInfo, OnlineSubtitleItem, SubtitleCue } from "@/types/player";

const SUBTITLE_LANG_ALIASES: Record<string, string> = {
  ind: "id",
  id: "id",
  indonesian: "id",
  eng: "en",
  en: "en",
  english: "en",
  may: "ms",
  msa: "ms",
  ms: "ms",
  malay: "ms",
  jpn: "ja",
  ja: "ja",
  jp: "ja",
  japanese: "ja",
  kor: "ko",
  ko: "ko",
  chi: "zh",
  zho: "zh",
  zh: "zh",
  spa: "es",
  es: "es",
  ara: "ar",
  ar: "ar",
  fre: "fr",
  fra: "fr",
  fr: "fr",
  ger: "de",
  deu: "de",
  de: "de",
  por: "pt",
  pob: "pt",
  pt: "pt",
  vie: "vi",
  vi: "vi",
  tha: "th",
  th: "th",
  ita: "it",
  it: "it",
  rus: "ru",
  ru: "ru",
  tur: "tr",
  tr: "tr",
  dut: "nl",
  nld: "nl",
  nl: "nl",
};

export function normalizeSubtitleLangCode(raw: string): string {
  const lower = raw.trim().toLowerCase();
  if (!lower) {
    return "";
  }
  const direct = SUBTITLE_LANG_ALIASES[lower];
  if (direct) {
    return direct;
  }
  const base = lower.split(/[-_]/)[0] ?? lower;
  return SUBTITLE_LANG_ALIASES[base] ?? base;
}

export function findBestEmbeddedSubtitle(
  embeddedSubs: EmbeddedSubtitleInfo[],
  langFilter: string,
): EmbeddedSubtitleInfo | null {
  if (langFilter === "all" || embeddedSubs.length === 0) {
    return null;
  }
  const targetLang = normalizeSubtitleLangCode(langFilter);
  if (!targetLang) {
    return null;
  }
  const matches = embeddedSubs.filter((sub) => normalizeSubtitleLangCode(sub.lang) === targetLang);
  if (matches.length === 0) {
    return null;
  }
  return matches.find((sub) => !sub.label.toLowerCase().includes("(forced)")) ?? matches[0];
}

export function findBestOnlineSubtitle(
  onlineSubs: OnlineSubtitleItem[],
  langFilter: string,
): OnlineSubtitleItem | null {
  if (langFilter === "all" || onlineSubs.length === 0) {
    return null;
  }
  const targetLang = normalizeSubtitleLangCode(langFilter);
  if (!targetLang) {
    return null;
  }
  return onlineSubs.find((sub) => normalizeSubtitleLangCode(sub.lang) === targetLang) ?? null;
}

export function formatSubOffset(secs: number): string {
  const rounded = Number(secs.toFixed(2));
  const normalized = Object.is(rounded, -0) || Math.abs(rounded) < 0.001 ? 0 : rounded;
  if (normalized === 0) {
    return "0s";
  }
  return `${normalized > 0 ? "+" : ""}${normalized}s`;
}

function parseTimestamp(raw: string): number | null {
  const clean = raw.trim().replace(",", ".");
  const parts = clean.split(":");
  if (parts.length === 2) {
    const mins = Number(parts[0]);
    const secs = Number(parts[1]);
    return Number.isFinite(mins) && Number.isFinite(secs) ? mins * 60 + secs : null;
  }
  if (parts.length === 3) {
    const hrs = Number(parts[0]);
    const mins = Number(parts[1]);
    const secs = Number(parts[2]);
    return Number.isFinite(hrs) && Number.isFinite(mins) && Number.isFinite(secs)
      ? hrs * 3600 + mins * 60 + secs
      : null;
  }
  return null;
}

function formatVttTimestamp(totalSecs: number): string {
  const clamped = Math.max(0, totalSecs);
  const totalMs = Math.round(clamped * 1000);
  const ms = totalMs % 1000;
  const totalS = Math.floor(totalMs / 1000);
  const s = totalS % 60;
  const m = Math.floor(totalS / 60) % 60;
  const h = Math.floor(totalS / 3600);
  const pad = (n: number, len = 2) => String(n).padStart(len, "0");
  return `${pad(h)}:${pad(m)}:${pad(s)}.${pad(ms, 3)}`;
}

function stripTags(text: string): string {
  return stripHtmlTags(text).trim();
}

export function srtToVttClient(raw: string): string {
  const cleaned = raw.replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n").trim();
  if (!cleaned) {
    return "WEBVTT\n\n";
  }
  if (cleaned.startsWith("WEBVTT")) {
    return `${cleaned}\n`;
  }

  const out: string[] = ["WEBVTT", ""];
  for (const block of cleaned.split(/\n{2,}/)) {
    const lines = block.split("\n").map((l) => l.trimEnd());
    const timingIdx = lines[0]?.includes("-->")
      ? 0
      : lines[1]?.includes("-->")
        ? 1
        : -1;
    if (timingIdx < 0) {
      continue;
    }
    const [leftRaw, rightRaw = ""] = lines[timingIdx].split("-->");
    const [endRaw, ...rest] = rightRaw.trim().split(/\s+/);
    const startNorm = (leftRaw ?? "").trim().replace(",", ".");
    const endNorm = (endRaw ?? "").trim().replace(",", ".");
    out.push(rest.length ? `${startNorm} --> ${endNorm} ${rest.join(" ")}` : `${startNorm} --> ${endNorm}`);
    const body = lines
      .slice(timingIdx + 1)
      .map((l) => stripTags(l))
      .filter(Boolean)
      .join("\n");
    if (body) {
      out.push(body);
    }
    out.push("");
  }
  return out.join("\n");
}

export function parseVttCues(vtt: string): SubtitleCue[] {
  const cleaned = vtt.replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n");
  const cues: SubtitleCue[] = [];

  for (const block of cleaned.split(/\n{2,}/)) {
    const trimmedBlock = block.trim();
    if (!trimmedBlock) {
      continue;
    }
    const lines = trimmedBlock.split("\n");
    const first = lines[0]?.trim() ?? "";
    if (!first || first.startsWith("WEBVTT") || first.startsWith("NOTE") || first.startsWith("STYLE")) {
      continue;
    }
    const timingIdx = lines.findIndex((l) => l.includes("-->"));
    if (timingIdx < 0) {
      continue;
    }
    const [leftRaw, rightRaw = ""] = lines[timingIdx].split("-->");
    const startSecs = parseTimestamp(leftRaw ?? "");
    const endToken = rightRaw.trim().split(/\s+/)[0] ?? "";
    const endSecs = parseTimestamp(endToken);
    if (startSecs === null || endSecs === null || endSecs < startSecs) {
      continue;
    }
    const text = lines
      .slice(timingIdx + 1)
      .map((l) => stripTags(l))
      .filter(Boolean)
      .join("\n");
    if (!text) {
      continue;
    }
    cues.push({ startSecs, endSecs, text });
  }

  cues.sort(
    (a, b) => a.startSecs - b.startSecs || a.endSecs - b.endSecs || a.text.localeCompare(b.text),
  );
  const deduped: SubtitleCue[] = [];
  for (const cue of cues) {
    let isDuplicate = false;
    for (let i = deduped.length - 1; i >= 0; i--) {
      const prev = deduped[i];
      if (cue.startSecs - prev.startSecs >= 0.05) {
        break;
      }
      if (Math.abs(cue.endSecs - prev.endSecs) < 0.05 && prev.text === cue.text) {
        isDuplicate = true;
        break;
      }
    }
    if (!isDuplicate) {
      deduped.push(cue);
    }
  }
  return deduped;
}

export function mergeVttTracks(existingVtt: string, incomingVtt: string): string {
  const cleanedIncoming = incomingVtt.replace(/^WEBVTT[^\n]*\r?\n(?:\r?\n)*/i, "");
  const combined = existingVtt.trim()
    ? `${existingVtt.trimEnd()}\n\n${cleanedIncoming}`
    : incomingVtt;
  const cues = parseVttCues(combined);
  if (cues.length === 0) {
    return "WEBVTT\n\n";
  }
  const lines: string[] = ["WEBVTT", ""];
  for (const cue of cues) {
    lines.push(`${formatVttTimestamp(cue.startSecs)} --> ${formatVttTimestamp(cue.endSecs)}`);
    lines.push(cue.text);
    lines.push("");
  }
  return lines.join("\n");
}

export function shiftVttClient(vtt: string, offsetSecs: number): string {
  if (Math.abs(offsetSecs) < 0.001) {
    return vtt;
  }
  return vtt
    .split("\n")
    .map((line) => {
      if (!line.includes("-->")) {
        return line;
      }
      const [leftRaw, rightRaw = ""] = line.split("-->");
      const start = parseTimestamp(leftRaw ?? "");
      const [endToken, ...rest] = rightRaw.trim().split(/\s+/);
      const end = parseTimestamp(endToken ?? "");
      if (start === null || end === null) {
        return line;
      }
      const nextStart = Math.max(0, start + offsetSecs);
      const nextEnd = Math.max(nextStart, end + offsetSecs);
      const base = `${formatVttTimestamp(nextStart)} --> ${formatVttTimestamp(nextEnd)}`;
      return rest.length ? `${base} ${rest.join(" ")}` : base;
    })
    .join("\n");
}
