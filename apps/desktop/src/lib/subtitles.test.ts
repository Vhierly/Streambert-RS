import { describe, expect, it } from "vitest";
import { mergeVttTracks, parseVttCues, shiftVttClient, srtToVttClient } from "./subtitles";

describe("Client Subtitle Utilities", () => {
  it("converts SRT blocks to WebVTT and strips inline HTML tags", () => {
    const srt = [
      "1",
      "00:00:01,250 --> 00:00:03,500",
      "<i>Hello</i> <b>world</b>",
      "",
      "2",
      "00:00:05,000 --> 00:00:07,000",
      "Second line",
    ].join("\n");

    const vtt = srtToVttClient(srt);
    expect(vtt.startsWith("WEBVTT")).toBe(true);
    expect(vtt).toContain("00:00:01.250 --> 00:00:03.500");
    expect(vtt).toContain("Hello world");
    expect(vtt).toContain("00:00:05.000 --> 00:00:07.000");
  });

  it("parses VTT cues even when blocks are preceded by whitespace lines", () => {
    const vtt = [
      "WEBVTT",
      "",
      "   ",
      "00:00:02.000 --> 00:00:04.500",
      "First cue",
      "",
      "NOTE ignore this note",
      "",
      "00:10.000 --> 00:12.500",
      "Second cue",
    ].join("\n");

    const cues = parseVttCues(vtt);
    expect(cues).toEqual([
      { startSecs: 2, endSecs: 4.5, text: "First cue" },
      { startSecs: 10, endSecs: 12.5, text: "Second cue" },
    ]);
  });

  it("shifts VTT cue timestamps forward and clamps negative shifts at 00:00:00.000", () => {
    const vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nLine A\n";
    const forward = shiftVttClient(vtt, 2.5);
    expect(forward).toContain("00:00:03.500 --> 00:00:05.500");

    const clamped = shiftVttClient(vtt, -5);
    expect(clamped).toContain("00:00:00.000 --> 00:00:00.000");
  });

  it("deduplicates overlapping cues in parseVttCues and mergeVttTracks", () => {
    const first = [
      "WEBVTT",
      "",
      "00:00:10.000 --> 00:00:12.500",
      "Repeated overlap line",
      "",
      "00:00:15.000 --> 00:00:17.000",
      "Original only",
    ].join("\n");
    const second = [
      "WEBVTT",
      "",
      "00:00:10.015 --> 00:00:12.510",
      "Repeated overlap line",
      "",
      "00:00:20.000 --> 00:00:22.000",
      "Later seek line",
    ].join("\n");

    const merged = mergeVttTracks(first, second);
    const cues = parseVttCues(merged);
    expect(cues).toHaveLength(3);
    expect(cues.filter((c) => c.text === "Repeated overlap line")).toHaveLength(1);
    expect(cues.map((c) => c.text)).toEqual([
      "Repeated overlap line",
      "Original only",
      "Later seek line",
    ]);
  });
});
