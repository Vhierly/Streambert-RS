import { beforeEach, describe, expect, it } from "vitest";
import { DEMO_ANIME } from "../demoData";
import { demoApi, resetDemoRuntimeState } from "./runtime";

async function shortSha256(text: string): Promise<string> {
  const digest = await globalThis.crypto.subtle.digest(
    "SHA-256",
    new TextEncoder().encode(text),
  );
  return Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("")
    .slice(0, 16);
}

describe("demo library canonical IDs (#262 parity)", () => {
  beforeEach(() => {
    resetDemoRuntimeState(1);
  });

  it("separates movie and TV entries sharing an external_id", async () => {
    const movie = await demoApi.upsertLibraryEntry({
      media_kind: "Movie",
      external_id: "Shared-ID",
      title: "Shared",
      status: "watching",
    });
    const tv = await demoApi.upsertLibraryEntry({
      media_kind: "Tv",
      external_id: "shared-id",
      title: "Shared",
      status: "watching",
    });

    expect(movie.id).toBe("ext:movie:shared-id");
    expect(tv.id).toBe("ext:tv:shared-id");
    const entries = await demoApi.listLibraryEntries();
    expect(entries.map((e) => e.id).sort()).toEqual([
      "ext:movie:shared-id",
      "ext:tv:shared-id",
    ]);
  });

  it("separates movie and TV entries sharing a title slug", async () => {
    const movie = await demoApi.upsertLibraryEntry({
      media_kind: "Movie",
      title: "Fargo",
      status: "plan_to_watch",
    });
    const tv = await demoApi.upsertLibraryEntry({
      media_kind: "Tv",
      title: "Fargo",
      status: "plan_to_watch",
    });

    expect(movie.id).toBe("custom:movie:fargo");
    expect(tv.id).toBe("custom:tv:fargo");
    const entries = await demoApi.listLibraryEntries();
    expect(entries).toHaveLength(2);
  });

  it("uses the kind-scoped hash variant for non-ASCII titles", async () => {
    const title = "Amélie";
    const entry = await demoApi.upsertLibraryEntry({
      media_kind: "Movie",
      title,
      status: "plan_to_watch",
    });

    const hash = await shortSha256(`movie:${title.toLowerCase()}`);
    expect(entry.id).toBe(`custom:movie:am-lie-${hash}`);
  });
});

describe("demo Frieren episode counts", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/?demo=1");
    resetDemoRuntimeState(1);
  });

  it("matches across detail metadata, season episode lists, AniList guide, and library shelf", async () => {
    const frieren = DEMO_ANIME.find((item) => item.id === 209867);
    expect(frieren).toBeTruthy();

    const seasons = frieren?.seasons ?? [];
    const tmdbTotal = seasons.reduce((sum, season) => sum + (season.episode_count ?? 0), 0);
    const anilistTotal = (frieren?.anilist_seasons ?? []).reduce(
      (sum, season) => sum + (season.episodes ?? 0),
      0,
    );
    expect(frieren?.number_of_episodes).toBe(tmdbTotal);
    expect(frieren?.number_of_episodes).toBe(anilistTotal);

    for (const season of seasons) {
      const detail = await demoApi.fetchTvSeason(209867, season.season_number);
      expect(detail.episodes).toHaveLength(season.episode_count ?? 0);
    }

    const entries = await demoApi.listLibraryEntries();
    const frierenEntry = entries.find((entry) => entry.id === "tmdb:tv:209867");
    expect(frierenEntry?.total_episodes).toBe(frieren?.number_of_episodes);
  });
});
