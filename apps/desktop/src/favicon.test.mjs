import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const desktopRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

describe("desktop favicon", () => {
  it("links a real favicon served from /favicon.ico", () => {
    const html = readFileSync(path.join(desktopRoot, "index.html"), "utf8");
    expect(html).toMatch(/<link[^>]+rel="icon"[^>]+href="\/favicon\.ico"/);

    const iconPath = path.join(desktopRoot, "public", "favicon.ico");
    expect(existsSync(iconPath)).toBe(true);
    const bytes = readFileSync(iconPath);
    expect(bytes.length).toBeGreaterThan(0);
    expect(bytes.subarray(0, 4)).toEqual(Buffer.from([0, 0, 1, 0]));
  });
});
