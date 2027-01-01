import { describe, expect, it } from "vitest";
import {
  formatPersonDate,
  normalizeProseText,
  splitReadableParagraphs,
} from "./textFormat";

describe("textFormat", () => {
  it("normalizes CRLF, simple inline HTML tags, and entities", () => {
    const raw =
      "First line.<br><i>Second</i> &amp; &quot;third&quot; &nbsp; &#39;fourth&#39;\r\n\r\nNext   block.";
    expect(normalizeProseText(raw)).toBe(
      "First line.\nSecond & \"third\" 'fourth'\n\nNext block.",
    );
    expect(normalizeProseText("   \r\n  ")).toBe("");
    expect(normalizeProseText(null)).toBe("");
  });

  it("strips unknown, nested, and unclosed HTML tags without reconstructing them", () => {
    expect(normalizeProseText("Hello <iframe src=x>world</iframe>")).toBe("Hello world");
    expect(normalizeProseText("safe <<script>script> text")).toBe("safe script> text");
    expect(normalizeProseText("unclosed <script")).toBe("unclosed");
    expect(normalizeProseText("2 < 3 and 5 > 4")).toBe("2 < 3 and 5 > 4");
  });

  it("decodes entities in a single pass without double-unescaping", () => {
    expect(normalizeProseText("&amp;lt;b&amp;gt; &amp;amp;")).toBe("&lt;b&gt; &amp;");
  });

  it("preserves explicit paragraphs and joins stray single newlines", () => {
    const raw = "Line one\nline two.\n\nSecond paragraph\ncontinues here.";
    expect(splitReadableParagraphs(raw)).toEqual([
      "Line one line two.",
      "Second paragraph continues here.",
    ]);
  });

  it("splits long single-block biographies into balanced paragraphs without breaking on Jr., Sr., or U.S.", () => {
    const rdjBio =
      "Robert John Downey Jr. (born April 4, 1965) is an American actor. " +
      "His films as a leading actor have grossed over $14.3 billion worldwide, making him one of the highest-grossing actors of all time. " +
      "Downey was the highest-paid actor in the world annually from 2013 to 2015. " +
      "Known for his versatility across roles, he is the recipient of various accolades, including an Academy Award, a Daytime Emmy Award, three Golden Globe Awards, and two British Academy Film Awards. " +
      "At the age of five, Downey made his acting debut in his father, Robert Downey Sr.'s, film Pound (1970). " +
      "He rose to prominence by working with the Brat Pack for the teen films Weird Science (1985) and Less than Zero (1987). " +
      "His portrayal of Charlie Chaplin in the biopic Chaplin (1992) earned him the BAFTA Award for Best Actor and an Academy Award nomination. " +
      "After spending less than a year at a treatment facility on drug charges, Downey joined the television series Ally McBeal in 2000, earning a Golden Globe for his performance. " +
      "He gained global recognition for starring as Iron Man in ten Marvel Cinematic Universe films, from Iron Man (2008) to Avengers: Endgame (2019). " +
      "His portrayal of bureaucrat Lewis Strauss in Christopher Nolan's Oppenheimer (2023) won him the Academy Award, Golden Globe, and BAFTA Award for Best Supporting Actor. " +
      "He has pursued music, releasing the jazz-pop album The Futurist (2004), which charted on the U.S. Billboard 200.";

    const paragraphs = splitReadableParagraphs(rdjBio);
    expect(paragraphs.length).toBeGreaterThanOrEqual(3);
    expect(paragraphs[0]).toContain("Robert John Downey Jr. (born April 4, 1965)");
    expect(paragraphs.some((p) => p.endsWith("Jr.") || p.endsWith("Sr.") || p.endsWith("U.S."))).toBe(
      false,
    );
    expect(paragraphs.join(" ")).toContain("U.S. Billboard 200.");
  });

  it("formats person birth and death dates deterministically", () => {
    expect(formatPersonDate("1965-04-04")).toBe("Apr 4, 1965");
    expect(formatPersonDate("2026-12-15")).toBe("Dec 15, 2026");
    expect(formatPersonDate("1970")).toBe("1970");
    expect(formatPersonDate("invalid-date")).toBeNull();
    expect(formatPersonDate(null)).toBeNull();
  });
});
