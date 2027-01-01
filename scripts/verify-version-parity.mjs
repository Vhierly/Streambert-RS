#!/usr/bin/env node

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function parseArgs(argv) {
  const options = { rootDir: REPO_ROOT };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--root") {
      const value = argv[index + 1];
      if (!value) {
        console.error("::error::--root requires a path");
        process.exit(1);
      }
      options.rootDir = path.resolve(value);
      index += 1;
    } else {
      console.error(`::error::Unknown argument: ${arg}`);
      process.exit(1);
    }
  }
  return options;
}

export function verifyVersionParity(
  rootDir,
  { ref = process.env.GITHUB_REF ?? "", refName = process.env.GITHUB_REF_NAME ?? "" } = {},
) {
  const failures = [];
  const formatActual = (value) => (value === undefined ? "<missing>" : JSON.stringify(value));
  const check = (file, field, expected, actual) => {
    if (actual !== expected) {
      failures.push(
        `${file}${field ? ` (${field})` : ""}: expected version ${expected}, got ${formatActual(actual)}`,
      );
    }
  };
  const readJson = (file) => {
    try {
      return JSON.parse(fs.readFileSync(path.join(rootDir, file), "utf8"));
    } catch (err) {
      failures.push(`${file}: failed to read/parse JSON (${err.message})`);
      return null;
    }
  };
  const readCargoPackageVersion = (file) => {
    let source;
    try {
      source = fs.readFileSync(path.join(rootDir, file), "utf8");
    } catch (err) {
      failures.push(`${file}: failed to read file (${err.message})`);
      return undefined;
    }
    const section = source.split(/\r?\n(?=\[)/).find((s) => s.startsWith("[package]")) || "";
    const match = section.match(/^\s*version\s*=\s*"([^"]+)"/m);
    return match ? match[1] : undefined;
  };

  const pkg = readJson("apps/desktop/package.json");
  const expected = pkg && pkg.version;
  if (typeof expected !== "string" || expected.length === 0) {
    failures.push(
      `apps/desktop/package.json (version): expected non-empty string, got ${formatActual(expected)}`,
    );
    return { version: undefined, failures };
  }

  const tauriConf = readJson("apps/desktop/src-tauri/tauri.conf.json");
  if (tauriConf) {
    check("apps/desktop/src-tauri/tauri.conf.json", "version", expected, tauriConf.version);
  }

  check(
    "apps/desktop/src-tauri/Cargo.toml",
    "[package].version",
    expected,
    readCargoPackageVersion("apps/desktop/src-tauri/Cargo.toml"),
  );

  const pkgLock = readJson("apps/desktop/package-lock.json");
  if (pkgLock) {
    check("apps/desktop/package-lock.json", "root version", expected, pkgLock.version);
    const rootPackage = pkgLock.packages && pkgLock.packages[""];
    check(
      "apps/desktop/package-lock.json",
      'packages[""].version',
      expected,
      rootPackage && rootPackage.version,
    );
  }

  const workspaceCrates = [
    { file: "crates/streambert-core/Cargo.toml", name: "streambert-core" },
    { file: "crates/streambert-media/Cargo.toml", name: "streambert-media" },
    { file: "crates/streambert-downloads/Cargo.toml", name: "streambert-downloads" },
    { file: "crates/streambert-library/Cargo.toml", name: "streambert-library" },
  ];
  for (const crate of workspaceCrates) {
    check(crate.file, "[package].version", expected, readCargoPackageVersion(crate.file));
  }

  let cargoLock = "";
  try {
    cargoLock = fs.readFileSync(path.join(rootDir, "Cargo.lock"), "utf8");
  } catch (err) {
    failures.push(`Cargo.lock: failed to read file (${err.message})`);
  }

  const lockedPackages = [];
  let currentPackage = null;
  const flushPackage = () => {
    if (currentPackage) {
      lockedPackages.push(currentPackage);
    }
    currentPackage = null;
  };
  for (const line of cargoLock.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed === "[[package]]") {
      flushPackage();
      currentPackage = { name: undefined, version: undefined };
      continue;
    }
    if (!currentPackage) {
      continue;
    }
    if (trimmed.startsWith("[")) {
      flushPackage();
      continue;
    }
    const match = trimmed.match(/^(name|version)\s*=\s*"([^"]*)"/);
    if (match) {
      currentPackage[match[1]] = match[2];
    }
  }
  flushPackage();

  // Release parity covers the streambert-* workspace packages. Non-streambert
  // entries in Cargo.lock are external dependencies (or any future
  // non-streambert workspace member) and are intentionally skipped by this gate.
  const lockedStreambert = lockedPackages.filter(
    (entry) => typeof entry.name === "string" && entry.name.startsWith("streambert-"),
  );
  if (lockedPackages.length === 0) {
    failures.push("Cargo.lock: no [[package]] entries found");
  } else if (lockedStreambert.length === 0) {
    failures.push("Cargo.lock: no streambert-* package entries found");
  }
  for (const entry of lockedStreambert) {
    check("Cargo.lock", `package ${entry.name}`, expected, entry.version);
  }
  const expectedWorkspaceNames = ["streambert-desktop", ...workspaceCrates.map((crate) => crate.name)];
  for (const name of expectedWorkspaceNames) {
    if (!lockedStreambert.some((entry) => entry.name === name)) {
      failures.push(`Cargo.lock: missing expected workspace package entry ${name}`);
    }
  }

  let readme = "";
  try {
    readme = fs.readFileSync(path.join(rootDir, "README.md"), "utf8");
  } catch (err) {
    failures.push(`README.md: failed to read file (${err.message})`);
  }
  if (readme) {
    const badgeMatch = readme.match(
      /!\[Version\]\(https:\/\/img\.shields\.io\/badge\/Version-([^)]+)-c8a96e\)/,
    );
    const badgeVersion = badgeMatch ? badgeMatch[1].replace(/--/g, "-") : undefined;
    check("README.md", "version badge", expected, badgeVersion);

    const whatsNewMatch = readme.match(/^### What's New in v(.+)$/m);
    const whatsNewVersion = whatsNewMatch ? whatsNewMatch[1].trim() : undefined;
    if (whatsNewVersion !== expected) {
      failures.push(
        `README.md (What's New heading): expected "### What's New in v${expected}", got ${formatActual(
          whatsNewMatch ? whatsNewMatch[0] : undefined,
        )}`,
      );
    }
  }

  if (ref.startsWith("refs/tags/v") && refName !== `v${expected}`) {
    failures.push(`Git tag '${refName}' does not match manifest version 'v${expected}'`);
  }

  return { version: expected, failures };
}

function isMainModule() {
  return Boolean(process.argv[1]) && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
}

if (isMainModule()) {
  const options = parseArgs(process.argv.slice(2));
  const { version, failures } = verifyVersionParity(options.rootDir);
  if (failures.length > 0) {
    console.error("Version parity check failed:");
    for (const failure of failures) {
      console.error(`- ${failure}`);
    }
    process.exit(1);
  }
  const refName = process.env.GITHUB_REF_NAME || "";
  console.log(`Verified version parity: ${version} (ref: ${refName || "dispatch"})`);
}
