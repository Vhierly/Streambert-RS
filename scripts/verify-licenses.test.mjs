import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  evaluateLicenseExpression,
  formatNotices,
  verifyLicenses,
} from "./verify-licenses.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SCRIPT = path.join(__dirname, "verify-licenses.mjs");

function cargoPackage(name, version, license, extra = {}) {
  return {
    name,
    version,
    license,
    source: "registry+https://github.com/rust-lang/crates.io-index",
    ...extra,
  };
}

function fixtureMetadata(packages = [cargoPackage("serde", "1.0.0", "MIT OR Apache-2.0")]) {
  return { packages };
}

function fixtureLock(packages) {
  return {
    name: "streambert-desktop-ui",
    version: "0.6.6",
    lockfileVersion: 3,
    packages,
  };
}

function withTempDir(run) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "verify-licenses-test-"));
  try {
    return run(dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

test("accepts allowed SPDX expressions including AND, OR, WITH and slash aliases", () => {
  for (const expression of [
    "MIT",
    "MIT OR Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "MIT/Apache-2.0",
    "Apache-2.0 / MIT",
    "MIT AND BSD-3-Clause",
    "MIT OR Apache-2.0 OR LGPL-2.1-or-later",
    "(Apache-2.0 OR MIT) AND BSD-3-Clause",
    "Unlicense OR MIT",
  ]) {
    assert.equal(evaluateLicenseExpression(expression), true, expression);
  }
});

test("rejects disallowed, missing and malformed license expressions", () => {
  for (const expression of [
    "",
    "Proprietary",
    "GPL-2.0-only",
    "AGPL-3.0-only",
    "MIT AND Proprietary",
    "MIT OR (Proprietary",
    "Apache-2.0 WITH Unknown-exception",
  ]) {
    assert.equal(evaluateLicenseExpression(expression), false, expression);
  }
});

test("verifyLicenses reports disallowed and missing crate licenses", () => {
  const { failures } = verifyLicenses({
    cargoMetadata: fixtureMetadata([
      cargoPackage("serde", "1.0.0", "MIT OR Apache-2.0"),
      cargoPackage("bad-crate", "0.1.0", "GPL-2.0-only"),
      cargoPackage("no-license", "0.2.0", undefined),
    ]),
    packageLock: fixtureLock({
      "node_modules/react": { version: "18.3.1", license: "MIT" },
    }),
  });
  assert.equal(failures.length, 2);
  assert.ok(failures.some((failure) => /bad-crate/.test(failure) && /GPL-2\.0-only/.test(failure)));
  assert.ok(failures.some((failure) => /no-license/.test(failure) && /missing license/.test(failure)));
});

test("verifyLicenses reports disallowed and missing npm licenses", () => {
  const { failures } = verifyLicenses({
    cargoMetadata: fixtureMetadata(),
    packageLock: fixtureLock({
      "node_modules/react": { version: "18.3.1", license: "MIT" },
      "node_modules/weird": { version: "1.0.0", license: "Proprietary" },
      "node_modules/no-license": { version: "2.0.0" },
    }),
  });
  assert.equal(failures.length, 2);
  assert.ok(failures.some((failure) => /weird/.test(failure) && /Proprietary/.test(failure)));
  assert.ok(failures.some((failure) => /no-license/.test(failure) && /missing license/.test(failure)));
});

test("formatNotices lists sorted Cargo and npm entries", () => {
  const { entries } = verifyLicenses({
    cargoMetadata: fixtureMetadata([
      cargoPackage("serde", "1.0.0", "MIT OR Apache-2.0"),
      cargoPackage("anyhow", "1.0.0", "MIT OR Apache-2.0"),
    ]),
    packageLock: fixtureLock({
      "node_modules/react": { version: "18.3.1", license: "MIT", resolved: "https://registry.npmjs.org/react" },
    }),
  });
  const notices = formatNotices(entries);
  assert.match(notices, /# Streambert-RS Third-Party Notices/);
  const anyhowIndex = notices.indexOf("`anyhow` `1.0.0`");
  const serdeIndex = notices.indexOf("`serde` `1.0.0`");
  assert.ok(anyhowIndex >= 0 && serdeIndex > anyhowIndex);
  assert.match(notices, /`react` `18\.3\.1`/);
});

test("CLI writes notices and exits zero for compliant fixtures", () => {
  withTempDir((dir) => {
    const metadataPath = path.join(dir, "metadata.json");
    const lockPath = path.join(dir, "package-lock.json");
    const outputPath = path.join(dir, "THIRD_PARTY_NOTICES.md");
    fs.writeFileSync(metadataPath, JSON.stringify(fixtureMetadata()), "utf8");
    fs.writeFileSync(
      lockPath,
      JSON.stringify(
        fixtureLock({
          "node_modules/react": { version: "18.3.1", license: "MIT" },
        }),
      ),
      "utf8",
    );
    const result = spawnSync(
      process.execPath,
      [
        SCRIPT,
        "--cargo-metadata",
        metadataPath,
        "--package-lock",
        lockPath,
        "--output",
        outputPath,
      ],
      { encoding: "utf8" },
    );
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /Verified 1 Cargo crate license and 1 npm package license/);
    const notices = fs.readFileSync(outputPath, "utf8");
    assert.match(notices, /`serde` `1\.0\.0`/);
    assert.match(notices, /`react` `18\.3\.1`/);
  });
});

test("CLI exits non-zero when a license is disallowed", () => {
  withTempDir((dir) => {
    const metadataPath = path.join(dir, "metadata.json");
    const lockPath = path.join(dir, "package-lock.json");
    fs.writeFileSync(
      metadataPath,
      JSON.stringify(fixtureMetadata([cargoPackage("bad-crate", "0.1.0", "Proprietary")])),
      "utf8",
    );
    fs.writeFileSync(
      lockPath,
      JSON.stringify(fixtureLock({ "node_modules/react": { version: "18.3.1", license: "MIT" } })),
      "utf8",
    );
    const result = spawnSync(
      process.execPath,
      [SCRIPT, "--cargo-metadata", metadataPath, "--package-lock", lockPath],
      { encoding: "utf8" },
    );
    assert.equal(result.status, 1);
    assert.match(result.stderr, /License verification failed:/);
    assert.match(result.stderr, /bad-crate/);
  });
});
