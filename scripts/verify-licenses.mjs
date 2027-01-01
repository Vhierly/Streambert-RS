#!/usr/bin/env node

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

// GPL-3.0-only-compatible licenses currently present in Cargo.lock and
// apps/desktop/package-lock.json. New licenses must be reviewed before being
// added here; do not widen the list to silence a finding.
const ALLOWED_LICENSES = new Set([
  "0BSD",
  "Apache-2.0",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "BlueOak-1.0.0",
  "BSL-1.0",
  "CC-BY-4.0",
  "CC0-1.0",
  "CDLA-Permissive-2.0",
  "GPL-3.0-only",
  "ISC",
  "LGPL-2.1-or-later",
  "MIT",
  "MIT-0",
  "MPL-2.0",
  "OFL-1.1",
  "Unicode-3.0",
  "Unlicense",
  "Zlib",
]);

const ALLOWED_EXCEPTIONS = new Set(["LLVM-exception"]);

export function evaluateLicenseExpression(expression) {
  if (typeof expression !== "string" || expression.trim().length === 0) {
    return false;
  }
  const normalized = expression.trim().replace(/\s*\/\s*/g, " OR ");
  const tokens = normalized.match(/\(|\)|[^\s()]+/g);
  if (!tokens) {
    return false;
  }
  let index = 0;
  const peek = () => tokens[index];
  const consume = () => tokens[index++];

  const parsePrimary = () => {
    const token = peek();
    if (token === undefined) {
      throw new Error("unexpected end of expression");
    }
    if (token === "(") {
      consume();
      const value = parseOr();
      if (consume() !== ")") {
        throw new Error("missing closing parenthesis");
      }
      return value;
    }
    if (token === ")" || token === "AND" || token === "OR" || token === "WITH") {
      throw new Error(`unexpected token ${token}`);
    }
    const license = consume();
    if (!ALLOWED_LICENSES.has(license)) {
      // Still consume a valid WITH clause so malformed expressions fail closed.
      if (peek() === "WITH") {
        consume();
        consume();
      }
      return false;
    }
    if (peek() === "WITH") {
      consume();
      const exception = consume();
      if (!exception || !ALLOWED_EXCEPTIONS.has(exception)) {
        return false;
      }
    }
    return true;
  };

  const parseAnd = () => {
    let value = parsePrimary();
    while (peek() === "AND") {
      consume();
      const right = parsePrimary();
      value = value && right;
    }
    return value;
  };

  const parseOr = () => {
    let value = parseAnd();
    while (peek() === "OR") {
      consume();
      const right = parseAnd();
      value = value || right;
    }
    return value;
  };

  try {
    const result = parseOr();
    return index === tokens.length && result;
  } catch {
    return false;
  }
}

export function verifyLicenses({ cargoMetadata, packageLock }) {
  const failures = [];
  const entries = [];

  const cargoPackages = cargoMetadata?.packages;
  if (!Array.isArray(cargoPackages) || cargoPackages.length === 0) {
    failures.push("Cargo metadata: no packages found");
  } else {
    for (const pkg of cargoPackages) {
      const license = pkg.license;
      if (!license) {
        failures.push(`Cargo crate ${pkg.name} ${pkg.version}: missing license metadata`);
        continue;
      }
      if (!evaluateLicenseExpression(license)) {
        failures.push(
          `Cargo crate ${pkg.name} ${pkg.version}: disallowed or unparseable license "${license}"`,
        );
        continue;
      }
      entries.push({
        ecosystem: "cargo",
        name: pkg.name,
        version: pkg.version ?? "",
        license,
        source: pkg.repository ?? pkg.source ?? "",
      });
    }
  }

  const lockPackages = packageLock?.packages;
  if (!lockPackages || typeof lockPackages !== "object") {
    failures.push("package-lock.json: missing packages map");
  } else {
    const keys = Object.keys(lockPackages).filter((key) => key.length > 0);
    if (keys.length === 0) {
      failures.push("package-lock.json: no dependency entries found");
    }
    for (const key of keys) {
      const pkg = lockPackages[key] || {};
      const name = pkg.name || key.replace(/^.*node_modules\//, "");
      const license = pkg.license;
      if (!license) {
        failures.push(`npm package ${name} ${pkg.version ?? ""}: missing license metadata`.trim());
        continue;
      }
      if (!evaluateLicenseExpression(license)) {
        failures.push(
          `npm package ${name} ${pkg.version ?? ""}: disallowed or unparseable license "${license}"`.trim(),
        );
        continue;
      }
      entries.push({
        ecosystem: "npm",
        name,
        version: pkg.version ?? "",
        license,
        source: pkg.resolved ?? "",
      });
    }
  }

  return { failures, entries };
}

function compareEntries(left, right) {
  return (
    left.name.localeCompare(right.name) ||
    left.version.localeCompare(right.version) ||
    left.ecosystem.localeCompare(right.ecosystem)
  );
}

export function formatNotices(entries) {
  const cargo = entries.filter((entry) => entry.ecosystem === "cargo").sort(compareEntries);
  const npm = entries.filter((entry) => entry.ecosystem === "npm").sort(compareEntries);
  const formatEntry = (entry) => {
    const source = entry.source ? ` — ${entry.source}` : "";
    return `- \`${entry.name}\` \`${entry.version}\` — ${entry.license}${source}`;
  };
  return [
    "# Streambert-RS Third-Party Notices",
    "",
    "Streambert-RS is licensed under GPL-3.0-only. This file lists third-party dependencies and their declared license expressions.",
    "",
    "Generated from Cargo.lock (`cargo metadata --format-version 1 --locked`) and `apps/desktop/package-lock.json`.",
    "",
    `## Rust crates (${cargo.length})`,
    "",
    ...cargo.map(formatEntry),
    "",
    `## npm packages (${npm.length})`,
    "",
    ...npm.map(formatEntry),
    "",
  ].join("\n");
}

function fail(message) {
  console.error(`::error::${message}`);
  process.exit(1);
}

function parseArgs(argv) {
  const options = {
    cargoMetadataPath: undefined,
    packageLockPath: path.join(REPO_ROOT, "apps", "desktop", "package-lock.json"),
    outputPath: undefined,
    rootDir: REPO_ROOT,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--cargo-metadata" || arg === "--package-lock" || arg === "--output") {
      const value = argv[index + 1];
      if (!value) {
        fail(`${arg} requires a path`);
      }
      if (arg === "--cargo-metadata") options.cargoMetadataPath = path.resolve(value);
      if (arg === "--package-lock") options.packageLockPath = path.resolve(value);
      if (arg === "--output") options.outputPath = path.resolve(value);
      index += 1;
    } else {
      fail(`Unknown argument: ${arg}`);
    }
  }
  return options;
}

function loadCargoMetadata(metadataPath, rootDir) {
  if (metadataPath) {
    try {
      return JSON.parse(fs.readFileSync(metadataPath, "utf8"));
    } catch (err) {
      fail(`Cargo metadata file ${metadataPath}: failed to read/parse JSON (${err.message})`);
    }
  }
  const cargo = process.env.CARGO ?? "cargo";
  const result = spawnSync(
    cargo,
    ["metadata", "--format-version", "1", "--locked"],
    { cwd: rootDir, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );
  if (result.error) {
    fail(`Failed to execute ${cargo}: ${result.error.message}`);
  }
  if (result.status !== 0) {
    fail(`cargo metadata --locked failed: ${(result.stderr || result.stdout || "").trim()}`);
  }
  try {
    return JSON.parse(result.stdout);
  } catch (err) {
    fail(`cargo metadata output: failed to parse JSON (${err.message})`);
  }
}

function loadPackageLock(lockPath) {
  try {
    return JSON.parse(fs.readFileSync(lockPath, "utf8"));
  } catch (err) {
    fail(`${lockPath}: failed to read/parse JSON (${err.message})`);
  }
}

function isMainModule() {
  return Boolean(process.argv[1]) && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
}

if (isMainModule()) {
  const options = parseArgs(process.argv.slice(2));
  const cargoMetadata = loadCargoMetadata(options.cargoMetadataPath, options.rootDir);
  const packageLock = loadPackageLock(options.packageLockPath);
  const { failures, entries } = verifyLicenses({ cargoMetadata, packageLock });
  if (failures.length > 0) {
    console.error("License verification failed:");
    for (const failure of failures) {
      console.error(`- ${failure}`);
    }
    process.exit(1);
  }

  const notices = formatNotices(entries);
  if (options.outputPath) {
    fs.mkdirSync(path.dirname(options.outputPath), { recursive: true });
    fs.writeFileSync(options.outputPath, notices, "utf8");
  }
  const cargoCount = entries.filter((entry) => entry.ecosystem === "cargo").length;
  const npmCount = entries.filter((entry) => entry.ecosystem === "npm").length;
  const crateWord = cargoCount === 1 ? "crate" : "crates";
  const packageWord = npmCount === 1 ? "package" : "packages";
  console.log(
    `Verified ${cargoCount} Cargo ${crateWord} license${cargoCount === 1 ? "" : "s"} and ` +
      `${npmCount} npm ${packageWord} license${npmCount === 1 ? "" : "s"}.` +
      (options.outputPath ? ` Wrote ${options.outputPath}.` : ""),
  );
}
