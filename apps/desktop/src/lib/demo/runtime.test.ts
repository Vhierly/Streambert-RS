import { beforeEach, describe, expect, it } from "vitest";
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
