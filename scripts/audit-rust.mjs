#!/usr/bin/env node

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const DEFAULT_CONFIG_PATH = path.join(
  REPO_ROOT,
  "scripts",
  "rustsec-ignores.json",
);

export function loadAuditConfig(configPath = DEFAULT_CONFIG_PATH) {
  const config = JSON.parse(fs.readFileSync(configPath, "utf8"));
  if (!Array.isArray(config.ignores) || config.ignores.length === 0) {
    throw new Error(`${configPath}: ignores must be a non-empty array`);
  }
  if (!Array.isArray(config.unbuiltOnLinux) || config.unbuiltOnLinux.length === 0) {
    throw new Error(`${configPath}: unbuiltOnLinux must be a non-empty array`);
  }
  const ids = new Set();
  for (const entry of config.ignores) {
    if (typeof entry.id !== "string" || !/^RUSTSEC-\d{4}-\d{4}$/.test(entry.id)) {
      throw new Error(`${configPath}: invalid advisory id ${JSON.stringify(entry.id)}`);
    }
    if (typeof entry.reason !== "string" || entry.reason.trim().length === 0) {
      throw new Error(`${configPath}: advisory ${entry.id} is missing a rationale`);
    }
    if (ids.has(entry.id)) {
      throw new Error(`${configPath}: duplicate advisory id ${entry.id}`);
    }
    ids.add(entry.id);
  }
  for (const entry of config.unbuiltOnLinux) {
    if (
      typeof entry.crate !== "string" ||
      typeof entry.version !== "string" ||
      !ids.has(entry.advisory)
    ) {
      throw new Error(
        `${configPath}: unbuiltOnLinux entry must name crate, version and a configured advisory id`,
      );
    }
  }
  return config;
}

export function buildAuditArgs(config) {
  return [
    "audit",
    ...config.ignores.flatMap((entry) => ["--ignore", entry.id]),
  ];
}

function runCargoTree(args) {
  const result = spawnSync(process.env.CARGO ?? "cargo", args, {
    cwd: REPO_ROOT,
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
  if (result.error) {
    return { status: null, stdout: "", stderr: result.error.message };
  }
  return { status: result.status, stdout: result.stdout ?? "", stderr: result.stderr ?? "" };
}

export function checkUnbuiltGraph(config, { run = runCargoTree } = {}) {
  const failures = [];
  for (const entry of config.unbuiltOnLinux) {
    const spec = `${entry.crate}@${entry.version}`;
    const result = run([
      "tree",
      "--locked",
      "-p",
      "streambert-desktop",
      "--target",
      "x86_64-unknown-linux-gnu",
      "--prefix",
      "none",
      "-i",
      spec,
    ]);
    if (result.status !== 0) {
      const detail = (result.stderr || result.stdout || "unknown error").trim();
      failures.push(
        `cargo tree failed while checking ${entry.crate} ${entry.version} (${entry.advisory}): ${detail}`,
      );
      continue;
    }
    if (result.stdout.trim().length > 0) {
      failures.push(
        `Ignored advisory ${entry.advisory} crate ${entry.crate} ${entry.version} is present in the Linux build graph; update the dependency and remove the ignore.`,
      );
    }
  }
  return failures;
}

function fail(message) {
  console.error(`::error::${message}`);
  process.exit(1);
}

function parseArgs(argv) {
  const options = {
    configPath: DEFAULT_CONFIG_PATH,
    printAuditArgs: false,
    checkGraphOnly: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--config") {
      const value = argv[index + 1];
      if (!value) {
        fail("--config requires a path");
      }
      options.configPath = path.resolve(value);
      index += 1;
    } else if (arg === "--print-audit-args") {
      options.printAuditArgs = true;
    } else if (arg === "--check-graph-only") {
      options.checkGraphOnly = true;
    } else {
      fail(`Unknown argument: ${arg}`);
    }
  }
  return options;
}

function isMainModule() {
  return Boolean(process.argv[1]) && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
}

if (isMainModule()) {
  const options = parseArgs(process.argv.slice(2));
  let config;
  try {
    config = loadAuditConfig(options.configPath);
  } catch (err) {
    fail(err.message);
  }
  const auditArgs = buildAuditArgs(config);
  if (options.printAuditArgs) {
    console.log(auditArgs.join(" "));
    process.exit(0);
  }

  const graphFailures = checkUnbuiltGraph(config);
  if (graphFailures.length > 0) {
    console.error("Rust audit graph check failed:");
    for (const failure of graphFailures) {
      console.error(`- ${failure}`);
    }
    process.exit(1);
  }
  console.log(
    `Verified ignored optional crates are absent from the Linux build graph: ${config.unbuiltOnLinux
      .map((entry) => `${entry.crate} ${entry.version}`)
      .join(", ")}.`,
  );
  if (options.checkGraphOnly) {
    process.exit(0);
  }

  const cargoAudit = process.env.CARGO_AUDIT_BIN ?? "cargo-audit";
  const result = spawnSync(cargoAudit, auditArgs, { stdio: "inherit", cwd: REPO_ROOT });
  if (result.error) {
    fail(`Failed to execute ${cargoAudit}: ${result.error.message}`);
  }
  process.exit(result.status ?? 1);
}
