#!/usr/bin/env node

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import fsp from "node:fs/promises";
import http from "node:http";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, "..");
const DESKTOP_DIR = path.join(REPO_ROOT, "apps", "desktop");
const DIST_DIR = path.join(DESKTOP_DIR, "dist");

const MIME_TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".ico": "image/x-icon",
  ".json": "application/json; charset=utf-8",
  ".woff2": "font/woff2",
};

function printHelp() {
  console.log(`Streambert-RS Automated Screenshot Generator (7 desktop views)

Usage:
  node scripts/capture-screenshots.mjs [options]
  npm --prefix apps/desktop run screenshots -- [options]

Options:
  --out <dir>      Output directory (default: docs/screenshots)
  --width <px>     Viewport width in pixels (default: 1280)
  --height <px>    Viewport height in pixels (default: 800)
  --scale <n>      Device scale factor (default: 2)
  --build          Force running "npm run build" in apps/desktop before capture
  --demo           Force offline Demo Mode even when TMDB_READ_TOKEN is set
  --qa             Also capture desktop scrolled & 390x844 mobile QA views into .superpowers/qa-shots
  --help           Show this help message and exit

Environment:
  CHROME_PATH      Explicit path to a Chrome, Chromium, or Edge executable
  TMDB_READ_TOKEN  Optional TMDB API Read Access Token for server-side proxy screenshots
`);
}

function parsePositiveInt(value, flagName) {
  const num = Number(value);
  if (!Number.isInteger(num) || num <= 0) {
    throw new Error(`Invalid ${flagName} value "${value}": expected a positive integer.`);
  }
  return num;
}

function parseCliOptions() {
  const { values } = parseArgs({
    options: {
      out: { type: "string" },
      width: { type: "string" },
      height: { type: "string" },
      scale: { type: "string" },
      build: { type: "boolean", default: false },
      demo: { type: "boolean", default: false },
      qa: { type: "boolean", default: false },
      help: { type: "boolean", default: false },
    },
    strict: true,
    allowPositionals: false,
  });

  if (values.help) {
    printHelp();
    process.exit(0);
  }

  return {
    outDir: values.out
      ? path.resolve(process.cwd(), values.out)
      : path.join(REPO_ROOT, "docs", "screenshots"),
    width: values.width ? parsePositiveInt(values.width, "--width") : 1280,
    height: values.height ? parsePositiveInt(values.height, "--height") : 800,
    scale: values.scale ? parsePositiveInt(values.scale, "--scale") : 2,
    forceBuild: Boolean(values.build),
    forceDemo: Boolean(values.demo),
    qa: Boolean(values.qa),
  };
}

function detectBrowserExecutable() {
  const envChrome = process.env.CHROME_PATH?.trim();
  if (envChrome) {
    if (fs.existsSync(envChrome)) {
      return envChrome;
    }
    throw new Error(
      `CHROME_PATH is set to "${envChrome}", but that executable does not exist.`,
    );
  }

  const candidates = [];

  if (process.platform === "win32") {
    candidates.push(
      "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
      "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
      "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
      "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
    );
  } else if (process.platform === "darwin") {
    candidates.push(
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    );
  } else {
    const names = [
      "google-chrome",
      "chromium",
      "chromium-browser",
      "microsoft-edge",
    ];
    const pathEntries = (process.env.PATH ?? "")
      .split(path.delimiter)
      .filter(Boolean);
    const searchDirs = [
      ...new Set([...pathEntries, "/usr/bin", "/usr/local/bin", "/snap/bin"]),
    ];
    for (const dir of searchDirs) {
      for (const name of names) {
        candidates.push(path.join(dir, name));
      }
    }
  }

  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  throw new Error(
    "Could not find a local Chrome, Chromium, or Edge executable. Install Google Chrome or Microsoft Edge, or set CHROME_PATH to the browser binary.",
  );
}

function ensureDesktopBuild(forceBuild) {
  const indexHtmlPath = path.join(DIST_DIR, "index.html");
  if (!forceBuild && fs.existsSync(indexHtmlPath)) {
    return;
  }

  console.log("Building apps/desktop frontend...");
  const npmCmd = process.platform === "win32" ? "npm.cmd" : "npm";
  const result = spawnSync(npmCmd, ["run", "build"], {
    cwd: DESKTOP_DIR,
    stdio: "inherit",
    shell: process.platform === "win32",
  });

  if (result.error) {
    throw result.error;
  }
  if (result.status !== 0) {
    throw new Error(`npm run build exited with status ${result.status ?? "unknown"}`);
  }
  if (!fs.existsSync(indexHtmlPath)) {
    throw new Error(`Build finished, but ${indexHtmlPath} was not created.`);
  }
}

function resolveSafeDistPath(requestUrl) {
  const parsedUrl = new URL(requestUrl, "http://127.0.0.1");
  let decodedPath;
  try {
    decodedPath = decodeURIComponent(parsedUrl.pathname);
  } catch {
    return null;
  }

  const rawSegments = decodedPath.split("/");
  if (rawSegments.some((segment) => segment === "..")) {
    return null;
  }

  const relativePath = decodedPath === "/" ? "index.html" : decodedPath.replace(/^\/+/, "");
  const distRoot = path.resolve(DIST_DIR);
  const candidate = path.resolve(distRoot, relativePath);

  if (candidate !== distRoot && !candidate.startsWith(distRoot + path.sep)) {
    return null;
  }

  return { candidate, distRoot, hasExtension: path.extname(candidate) !== "" };
}

const ALLOWED_TMDB_PREFIXES = [
  "/trending/",
  "/discover/",
  "/search/",
  "/movie/",
  "/tv/",
  "/person/",
];

async function readRequestBody(req, maxBytes = 32768) {
  const chunks = [];
  let total = 0;
  for await (const chunk of req) {
    total += chunk.length;
    if (total > maxBytes) {
      throw new Error("Request body too large");
    }
    chunks.push(chunk);
  }
  return Buffer.concat(chunks).toString("utf8");
}

function sendJson(res, statusCode, payload, extraHeaders = {}) {
  res.writeHead(statusCode, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    ...extraHeaders,
  });
  res.end(typeof payload === "string" ? payload : JSON.stringify(payload));
}

function sendText(res, statusCode, text) {
  res.writeHead(statusCode, {
    "Content-Type": "text/plain; charset=utf-8",
    "Cache-Control": "no-store",
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
  });
  res.end(text);
}

async function handleTmdbProxy(reqUrl, tmdbToken, res) {
  const parsed = new URL(reqUrl, "http://127.0.0.1");
  let decodedPathname;
  try {
    decodedPathname = decodeURIComponent(parsed.pathname);
  } catch {
    sendJson(res, 400, { error: "Malformed URL encoding in TMDB proxy path" });
    return;
  }

  const rawSubpath = decodedPathname.slice("/__tmdb_proxy".length);
  if (
    !rawSubpath ||
    rawSubpath.includes("\\") ||
    rawSubpath.includes("\0") ||
    rawSubpath.startsWith("//") ||
    rawSubpath.split("/").some((seg) => seg === ".." || seg === ".") ||
    /[\r\n]/.test(parsed.search)
  ) {
    sendJson(res, 403, { error: "Disallowed TMDB proxy path" });
    return;
  }

  const normalizedPath = path.posix.normalize(rawSubpath);
  if (
    normalizedPath !== rawSubpath ||
    !ALLOWED_TMDB_PREFIXES.some((prefix) => normalizedPath.startsWith(prefix))
  ) {
    sendJson(res, 403, { error: "Disallowed TMDB proxy path" });
    return;
  }

  const upstreamPath = `${normalizedPath}${parsed.search}`;
  const upstreamRes = await fetch(`https://api.themoviedb.org/3${upstreamPath}`, {
    headers: {
      Authorization: `Bearer ${tmdbToken}`,
      Accept: "application/json",
    },
    signal: AbortSignal.timeout(15000),
  });
  const body = await upstreamRes.text();
  sendJson(res, upstreamRes.status, body);
}

function stripGraphQLCommentsAndStrings(query) {
  let sanitized = "";
  let index = 0;
  while (index < query.length) {
    const char = query[index];
    if (char === "#") {
      while (
        index < query.length &&
        query[index] !== "\n" &&
        query[index] !== "\r"
      ) {
        index += 1;
      }
      sanitized += " ";
      continue;
    }
    if (char === '"') {
      if (query.startsWith('"""', index)) {
        index += 3;
        while (index < query.length && !query.startsWith('"""', index)) {
          if (query.startsWith('\\"""', index)) {
            index += 4;
          } else {
            index += 1;
          }
        }
        index += 3;
      } else {
        index += 1;
        while (index < query.length) {
          if (query[index] === "\\") {
            index += 2;
            continue;
          }
          if (query[index] === '"') {
            index += 1;
            break;
          }
          index += 1;
        }
      }
      sanitized += " ";
      continue;
    }
    sanitized += char;
    index += 1;
  }
  return sanitized;
}

export function isReadOnlyGraphQLQuery(query) {
  const sanitized = stripGraphQLCommentsAndStrings(query);
  let braceDepth = 0;
  let parenDepth = 0;
  let atDefinitionStart = true;
  for (const match of sanitized.matchAll(/[{}()]|[A-Za-z_][A-Za-z0-9_]*/g)) {
    const token = match[0];
    if (token === "{") {
      braceDepth += 1;
      atDefinitionStart = false;
      continue;
    }
    if (token === "}") {
      braceDepth = Math.max(0, braceDepth - 1);
      if (braceDepth === 0) {
        atDefinitionStart = true;
      }
      continue;
    }
    if (token === "(") {
      parenDepth += 1;
      continue;
    }
    if (token === ")") {
      parenDepth = Math.max(0, parenDepth - 1);
      continue;
    }
    if (braceDepth > 0 || parenDepth > 0 || !atDefinitionStart) {
      continue;
    }
    const keyword = token.toLowerCase();
    if (keyword === "mutation" || keyword === "subscription") {
      return false;
    }
    if (keyword === "query" || keyword === "fragment") {
      atDefinitionStart = false;
    }
  }
  return true;
}

async function handleAnilistProxy(req, res) {
  const contentType = req.headers["content-type"] ?? "";
  if (contentType && !contentType.toLowerCase().includes("application/json")) {
    sendJson(res, 415, { error: "Content-Type must be application/json" });
    return;
  }

  let parsedBody;
  try {
    const bodyText = await readRequestBody(req, 16384);
    parsedBody = JSON.parse(bodyText);
  } catch {
    sendJson(res, 400, { error: "Invalid GraphQL JSON request body" });
    return;
  }

  if (
    !parsedBody ||
    typeof parsedBody !== "object" ||
    Array.isArray(parsedBody) ||
    typeof parsedBody.query !== "string" ||
    !parsedBody.query.trim() ||
    !isReadOnlyGraphQLQuery(parsedBody.query)
  ) {
    sendJson(res, 400, { error: "Only read-only GraphQL queries are permitted" });
    return;
  }

  const safePayload = {
    query: parsedBody.query,
    ...(parsedBody.variables &&
    typeof parsedBody.variables === "object" &&
    !Array.isArray(parsedBody.variables)
      ? { variables: parsedBody.variables }
      : {}),
  };

  try {
    const upstreamRes = await fetch("https://graphql.anilist.co", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify(safePayload),
      signal: AbortSignal.timeout(10000),
    });
    const text = await upstreamRes.text();
    sendJson(res, upstreamRes.status, text);
  } catch {
    sendJson(res, 200, { data: { Media: null } });
  }
}

async function startStaticServer(tmdbToken) {
  const server = http.createServer(async (req, res) => {
    if (!req.url) {
      sendText(res, 400, "Bad Request");
      return;
    }

    let reqPath;
    try {
      reqPath = new URL(req.url, "http://127.0.0.1").pathname;
    } catch {
      sendText(res, 400, "Bad Request");
      return;
    }

    if (tmdbToken && reqPath.startsWith("/__tmdb_proxy/") && req.method === "GET") {
      try {
        await handleTmdbProxy(req.url, tmdbToken, res);
      } catch (err) {
        sendJson(res, 502, {
          error: err instanceof Error ? err.message : "TMDB proxy failed",
        });
      }
      return;
    }

    if (tmdbToken && reqPath === "/__anilist_proxy" && req.method === "POST") {
      await handleAnilistProxy(req, res);
      return;
    }

    if (req.method !== "GET" && req.method !== "HEAD") {
      sendText(res, 405, "Method Not Allowed");
      return;
    }

    const resolved = resolveSafeDistPath(req.url);
    if (!resolved) {
      sendText(res, 403, "Forbidden");
      return;
    }

    let targetPath = resolved.candidate;
    try {
      const stat = await fsp.stat(targetPath);
      if (stat.isDirectory()) {
        targetPath = path.join(targetPath, "index.html");
      }
    } catch {
      if (resolved.hasExtension) {
        sendText(res, 404, "Not Found");
        return;
      }
      targetPath = path.join(resolved.distRoot, "index.html");
    }

    try {
      const data = await fsp.readFile(targetPath);
      const ext = path.extname(targetPath).toLowerCase();
      const mimeType = MIME_TYPES[ext] ?? "application/octet-stream";
      res.writeHead(200, {
        "Content-Type": mimeType,
        "Content-Length": data.byteLength,
        "Cache-Control": "no-store",
        "X-Content-Type-Options": "nosniff",
        "Referrer-Policy": "no-referrer",
      });
      if (req.method === "HEAD") {
        res.end();
      } else {
        res.end(data);
      }
    } catch {
      sendText(res, 404, "Not Found");
    }
  });

  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      server.off("error", reject);
      resolve();
    });
  });

  const address = server.address();
  if (!address || typeof address === "string") {
    throw new Error("Failed to bind local static server.");
  }

  return {
    server,
    port: address.port,
  };
}

async function waitForVisibleImages(page) {
  await page.waitForLoadState("networkidle").catch(() => {});
  await page.evaluate(async () => {
    if (document.fonts && document.fonts.ready) {
      await document.fonts.ready;
    }
    const imgs = Array.from(document.querySelectorAll("img"));
    await Promise.all(
      imgs.map(async (img) => {
        if (img.loading === "lazy") {
          img.loading = "eager";
        }
        if (!img.complete) {
          await new Promise((resolve) => {
            const timer = window.setTimeout(resolve, 10000);
            img.addEventListener(
              "load",
              () => {
                window.clearTimeout(timer);
                resolve();
              },
              { once: true },
            );
            img.addEventListener(
              "error",
              () => {
                window.clearTimeout(timer);
                resolve();
              },
              { once: true },
            );
          });
        }
        if (typeof img.decode === "function") {
          await img.decode().catch(() => {});
        }
      }),
    );
    for (const img of imgs) {
      if (img.getAttribute("src") && img.complete && img.naturalWidth === 0) {
        throw new Error(`Broken image failed to load: ${img.getAttribute("src")}`);
      }
    }
  });
}

async function saveScreenshot(page, outDir, filename) {
  await waitForVisibleImages(page);
  const filePath = path.join(outDir, filename);
  await page.screenshot({ path: filePath, fullPage: false });
  const stat = await fsp.stat(filePath);
  const kb = (stat.size / 1024).toFixed(1);
  console.log(`Captured ${filePath} (${kb} KB / ${stat.size} bytes)`);
}

async function main() {
  const options = parseCliOptions();
  const executablePath = detectBrowserExecutable();
  ensureDesktopBuild(options.forceBuild);

  const requireFromDesktop = createRequire(
    path.join(DESKTOP_DIR, "package.json"),
  );
  const { chromium } = requireFromDesktop("playwright-core");

  await fsp.mkdir(options.outDir, { recursive: true });

  const envToken = options.forceDemo ? "" : (process.env.TMDB_READ_TOKEN ?? "").trim();
  const useLiveProxy = envToken.length > 0;
  const queryMode = useLiveProxy ? "liveProxy=1" : "demo=1";

  const { server, port } = await startStaticServer(envToken);
  let browser;
  const pageErrors = [];

  try {
    console.log(`Using browser: ${executablePath}`);
    console.log(
      useLiveProxy
        ? "Mode: Live TMDB metadata (via TMDB_READ_TOKEN)"
        : "Mode: Offline Demo catalog",
    );
    console.log(`Serving ${DIST_DIR} on http://127.0.0.1:${port}/?${queryMode}`);

    browser = await chromium.launch({
      executablePath,
      headless: true,
    });

    const context = await browser.newContext({
      viewport: { width: options.width, height: options.height },
      deviceScaleFactor: options.scale,
      colorScheme: "dark",
    });

    const page = await context.newPage();
    page.on("pageerror", (err) => {
      pageErrors.push(err);
    });

    await page.goto(`http://127.0.0.1:${port}/?${queryMode}`, {
      waitUntil: "networkidle",
    });

    // 1. Home & Daily Trending
    await page.locator("main section h1").first().waitFor({ state: "visible" });
    await page.locator("main img").nth(4).waitFor({ state: "visible" });
    await page.waitForTimeout(300);
    await saveScreenshot(page, options.outDir, "home.png");

    let qaDir = null;
    if (options.qa) {
      qaDir = path.join(REPO_ROOT, ".superpowers", "qa-shots");
      await fsp.mkdir(qaDir, { recursive: true });
      await page.evaluate(() => window.scrollTo(0, 760));
      await page.waitForTimeout(300);
      await saveScreenshot(page, qaDir, "home-scrolled.png");
      await page.evaluate(() => window.scrollTo(0, 0));
    }

    // 2. Explore & Anime Discovery
    await page
      .getByRole("navigation", { name: "Main navigation" })
      .getByRole("button", { name: "Explore" })
      .click();
    await page.locator("main .grid button").first().waitFor({ state: "visible" });
    const animeTab = page.getByRole("tab", { name: "Anime series" });
    await animeTab.waitFor({ state: "visible" });
    await animeTab.click();
    await page.waitForTimeout(350);
    await page.locator("main .grid button").nth(4).waitFor({ state: "visible" });
    await saveScreenshot(page, options.outDir, "explore.png");

    // 3. Smart Search (Ctrl+F)
    await page.keyboard.press("Control+f");
    const searchInput = page.getByPlaceholder(
      "Search movies, series, anime, people...",
    );
    await searchInput.waitFor({ state: "visible" });
    await searchInput.fill("Frieren");
    const frierenResult = page
      .locator('[role="dialog"]')
      .getByRole("option", { name: /Frieren/i })
      .first();
    await frierenResult.waitFor({ state: "visible" });
    await page.waitForTimeout(250);
    await saveScreenshot(page, options.outDir, "search.png");

    // 4. Media Detail, AniList Seasons & Episodes
    await frierenResult.click();
    await page
      .locator("main h1")
      .filter({ hasText: /Frieren/i })
      .waitFor({ state: "visible" });
    await page
      .locator('section[aria-label="Episodes"] button[aria-label^="Play episode"]')
      .first()
      .waitFor({ state: "visible" });
    await page.evaluate(() => window.scrollTo(0, 0));
    await page.waitForTimeout(300);
    await saveScreenshot(page, options.outDir, "detail.png");

    if (qaDir) {
      const castSection = page.locator('section[aria-label="Cast"]');
      if ((await castSection.count()) > 0) {
        await castSection.scrollIntoViewIfNeeded();
      } else {
        await page.evaluate(() => window.scrollTo(0, 720));
      }
      await page.waitForTimeout(300);
      await saveScreenshot(page, qaDir, "detail-scrolled.png");
      await page.evaluate(() => window.scrollTo(0, 0));
    }

    // 5. Library 2.0 (Shelf, Collections, Calendar, Stats & Sync)
    await page
      .getByRole("navigation", { name: "Main navigation" })
      .getByRole("button", { name: "Library" })
      .click();
    await page
      .locator("main h1")
      .filter({ hasText: /Library 2\.0/i })
      .waitFor({ state: "visible" });
    await page
      .locator('section[aria-label="Library shelf"]')
      .waitFor({ state: "visible" });
    await page.evaluate(() => window.scrollTo(0, 0));
    await page.waitForTimeout(300);
    await saveScreenshot(page, options.outDir, "library.png");

    // 6. Offline Download Manager (Queue + Storage & Tools)
    await page
      .getByRole("navigation", { name: "Main navigation" })
      .getByRole("button", { name: "Downloads" })
      .click();
    await page
      .locator("main h1")
      .filter({ hasText: /^Downloads$/i })
      .waitFor({ state: "visible" });
    const concurrencyBtn = page.getByRole("button", { name: "Concurrency 2x" });
    await concurrencyBtn.waitFor({ state: "visible" });
    await page.waitForFunction(
      () => {
        const btn = document.querySelector('button[aria-label="Concurrency 2x"]');
        return btn instanceof HTMLButtonElement && !btn.disabled;
      },
      { timeout: 10000 },
    );
    await page.getByRole("button", { name: /Settings & Tools/i }).click();
    await page
      .locator('section[aria-label="Queue Settings and Tools"]')
      .waitFor({ state: "visible" });
    await page.evaluate(() => window.scrollTo(0, 0));
    await page.waitForTimeout(250);
    await saveScreenshot(page, options.outDir, "downloads.png");

    // 7. Settings & Live Anti-ISP DoH Probe
    await page
      .getByRole("navigation", { name: "Main navigation" })
      .getByRole("button", { name: "Settings" })
      .click();
    const dohToggle = page.getByRole("switch", {
      name: "Enable Anti-ISP Encrypted DNS (DoH)",
    });
    await dohToggle.waitFor({ state: "visible" });
    if ((await dohToggle.getAttribute("aria-checked")) !== "true") {
      await dohToggle.click();
    }
    await page.getByText(/Active: https:\/\//i).waitFor({
      state: "visible",
    });
    await page.getByRole("button", { name: /Test latency/i }).click();
    const latencyBadge = page.getByText(/Connected\s+\d+ ms/i);
    await latencyBadge.waitFor({ state: "visible" });
    await latencyBadge.scrollIntoViewIfNeeded();
    await saveScreenshot(page, options.outDir, "settings-doh.png");

    if (qaDir) {
      const mobileContext = await browser.newContext({
        viewport: { width: 390, height: 844 },
        deviceScaleFactor: 2,
        colorScheme: "dark",
      });
      try {
        const mobilePage = await mobileContext.newPage();
        mobilePage.on("pageerror", (err) => {
          pageErrors.push(err);
        });
        await mobilePage.goto(`http://127.0.0.1:${port}/?${queryMode}`, {
          waitUntil: "networkidle",
        });
        await mobilePage.locator("main section h1").first().waitFor({ state: "visible" });
        await mobilePage.waitForTimeout(300);
        await saveScreenshot(mobilePage, qaDir, "home-mobile-390x844.png");

        await mobilePage
          .getByRole("navigation", { name: "Main navigation" })
          .getByRole("button", { name: "Explore" })
          .click();
        await mobilePage
          .getByRole("tab", { name: "Anime series" })
          .click();
        await mobilePage.locator("main .grid button").nth(2).waitFor({ state: "visible" });
        await mobilePage.waitForTimeout(300);
        await saveScreenshot(mobilePage, qaDir, "explore-mobile-390x844.png");
      } finally {
        await mobileContext.close();
      }
    }

    if (pageErrors.length > 0) {
      const messages = pageErrors.map((err) => err.message || String(err));
      throw new Error(`Unexpected pageerror(s) during capture:\n${messages.join("\n")}`);
    }
  } finally {
    if (browser) {
      try {
        await browser.close();
      } catch (closeErr) {
        console.error("Failed to close browser cleanly:", closeErr);
      }
    }
    server.closeAllConnections?.();
    await new Promise((resolve) => server.close(resolve));
  }
}

const isMainModule =
  Boolean(process.argv[1]) && path.resolve(process.argv[1]) === __filename;
if (isMainModule) {
  main().catch((err) => {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(1);
  });
}
