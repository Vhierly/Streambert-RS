const MONTH_NAMES = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;

const ABBREVIATIONS = new Set([
  "jr",
  "sr",
  "dr",
  "mr",
  "mrs",
  "ms",
  "st",
  "prof",
  "rev",
  "gen",
  "col",
  "lt",
  "sgt",
  "capt",
  "sen",
  "rep",
  "gov",
  "pres",
  "inc",
  "ltd",
  "corp",
  "co",
  "vol",
  "no",
  "vs",
  "etc",
  "approx",
  "jan",
  "feb",
  "mar",
  "apr",
  "jun",
  "jul",
  "aug",
  "sep",
  "sept",
  "oct",
  "nov",
  "dec",
]);

const ENTITY_VALUES: Record<string, string> = {
  nbsp: " ",
  amp: "&",
  quot: '"',
  apos: "'",
  lt: "<",
  gt: ">",
  "#39": "'",
  "#x27": "'",
};

function decodeEntities(text: string): string {
  return text.replace(/&(nbsp|amp|quot|apos|lt|gt|#39|#x27);/gi, (match, name: string) => {
    return ENTITY_VALUES[name.toLowerCase()] ?? match;
  });
}

/**
 * Removes HTML tags without regex replacement so malformed or nested delimiters
 * cannot reconstruct a tag in the output. Unclosed tag starts are dropped.
 */
export function stripHtmlTags(text: string): string {
  let out = "";
  let index = 0;
  while (index < text.length) {
    const open = text.indexOf("<", index);
    if (open === -1) {
      out += text.slice(index);
      break;
    }
    out += text.slice(index, open);
    const next = text[open + 1] ?? "";
    if (!/[A-Za-z/!?]/.test(next)) {
      // Preserve literal comparisons like "a < b", but drop a bare "<" before
      // another "<" so concatenation cannot rebuild a tag across removals.
      if (next !== "<") {
        out += "<";
      }
      index = open + 1;
      continue;
    }
    const close = text.indexOf(">", open + 1);
    if (close === -1) {
      break;
    }
    index = close + 1;
  }
  return out;
}

/** Normalize catalog prose by converting simple HTML line breaks/tags and collapsing extra spaces. */
export function normalizeProseText(raw: string | null | undefined): string {
  if (!raw) {
    return "";
  }
  const withBreaks = stripHtmlTags(
    raw
      .replace(/\r\n?/g, "\n")
      .replace(/<br\s*\/?>/gi, "\n")
      .replace(/<\/p>\s*<p[^>]*>/gi, "\n\n"),
  );

  const decoded = decodeEntities(withBreaks);

  const lines = decoded.split("\n").map((line) => line.replace(/[ \t]+/g, " ").trim());

  const collapsed: string[] = [];
  let blankRun = 0;
  for (const line of lines) {
    if (!line) {
      if (collapsed.length > 0 && blankRun === 0) {
        collapsed.push("");
      }
      blankRun += 1;
    } else {
      collapsed.push(line);
      blankRun = 0;
    }
  }

  return collapsed.join("\n").trim();
}

function isAbbreviationBeforeSpace(text: string, punctuationIndex: number): boolean {
  if (text[punctuationIndex] !== ".") {
    return false;
  }

  // Multi-dot acronyms like U.S. or U.K.
  if (
    punctuationIndex >= 2 &&
    text[punctuationIndex - 2] === "." &&
    /[A-Za-z]/.test(text[punctuationIndex - 1])
  ) {
    return true;
  }

  let start = punctuationIndex - 1;
  while (start >= 0 && /[A-Za-z.]/.test(text[start])) {
    start -= 1;
  }
  const token = text.slice(start + 1, punctuationIndex);
  if (!token) {
    return false;
  }
  if (token.includes(".")) {
    return true;
  }
  if (token.length === 1 && /[A-Z]/.test(token)) {
    return true;
  }
  return ABBREVIATIONS.has(token.toLowerCase());
}

function splitSentences(block: string): string[] {
  const sentences: string[] = [];
  let start = 0;

  for (let i = 0; i < block.length; i += 1) {
    const ch = block[i];
    if (ch !== "." && ch !== "!" && ch !== "?") {
      continue;
    }

    // Consume closing quotes/parens right after punctuation
    let end = i + 1;
    while (end < block.length && (block[end] === '"' || block[end] === "'" || block[end] === ")")) {
      end += 1;
    }

    if (end >= block.length) {
      continue;
    }
    if (!/\s/.test(block[end])) {
      continue;
    }

    if (isAbbreviationBeforeSpace(block, i)) {
      continue;
    }

    // Require next non-space token to start with an uppercase letter, digit, or opening quote
    let nextIdx = end;
    while (nextIdx < block.length && /\s/.test(block[nextIdx])) {
      nextIdx += 1;
    }
    if (nextIdx >= block.length) {
      continue;
    }
    const nextChar = block[nextIdx];
    if (!/[A-Z0-9"'(]/.test(nextChar)) {
      continue;
    }

    const piece = block.slice(start, end).trim();
    if (piece) {
      sentences.push(piece);
    }
    start = nextIdx;
    i = nextIdx - 1;
  }

  const tail = block.slice(start).trim();
  if (tail) {
    sentences.push(tail);
  }
  return sentences;
}

/**
 * Split long prose into balanced, scannable paragraphs while preserving explicit paragraph breaks
 * and joining stray single newlines inside a paragraph.
 */
export function splitReadableParagraphs(
  raw: string | null | undefined,
  options?: { maxParagraphChars?: number; sentencesPerParagraph?: number },
): string[] {
  const normalized = normalizeProseText(raw);
  if (!normalized) {
    return [];
  }

  const maxParagraphChars = options?.maxParagraphChars ?? 420;
  const sentencesPerParagraph = options?.sentencesPerParagraph ?? 3;
  const softCharLimit = Math.max(120, maxParagraphChars - 40);

  const rawBlocks = normalized
    .split(/\n{2,}/)
    .map((block) => block.replace(/\n+/g, " ").replace(/[ \t]+/g, " ").trim())
    .filter(Boolean);

  const paragraphs: string[] = [];

  for (const block of rawBlocks) {
    if (block.length <= maxParagraphChars) {
      paragraphs.push(block);
      continue;
    }

    const sentences = splitSentences(block);
    if (sentences.length <= 1) {
      paragraphs.push(block);
      continue;
    }

    const blockParagraphs: string[] = [];
    let current: string[] = [];
    let currentLen = 0;

    for (let i = 0; i < sentences.length; i += 1) {
      const sentence = sentences[i];
      const nextLen = currentLen + (current.length > 0 ? 1 : 0) + sentence.length;
      current.push(sentence);
      currentLen = nextLen;

      const isLast = i === sentences.length - 1;
      if (!isLast && (current.length >= sentencesPerParagraph || currentLen >= softCharLimit)) {
        blockParagraphs.push(current.join(" "));
        current = [];
        currentLen = 0;
      }
    }

    if (current.length > 0) {
      const trailing = current.join(" ");
      if (
        current.length === 1 &&
        trailing.length < 160 &&
        blockParagraphs.length > 0 &&
        blockParagraphs[blockParagraphs.length - 1].length + 1 + trailing.length <
          maxParagraphChars * 1.45
      ) {
        blockParagraphs[blockParagraphs.length - 1] = `${blockParagraphs[blockParagraphs.length - 1]} ${trailing}`;
      } else {
        blockParagraphs.push(trailing);
      }
    }

    paragraphs.push(...blockParagraphs);
  }

  return paragraphs;
}

/** Deterministically format a YYYY-MM-DD or YYYY date string for person metadata. */
export function formatPersonDate(raw: string | null | undefined): string | null {
  if (!raw) {
    return null;
  }
  const trimmed = raw.trim();
  if (/^\d{4}$/.test(trimmed)) {
    return trimmed;
  }
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(trimmed);
  if (!match) {
    return null;
  }
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  if (month < 1 || month > 12 || day < 1 || day > 31) {
    return null;
  }
  return `${MONTH_NAMES[month - 1]} ${day}, ${year}`;
}
