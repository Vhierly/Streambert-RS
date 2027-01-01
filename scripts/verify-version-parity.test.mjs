import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { verifyVersionParity } from "./verify-version-parity.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SCRIPT = path.join(__dirname, "verify-version-parity.mjs");

const CRATES = [
  "streambert-core",
  "streambert-media",
  "streambert-downloads",
  "streambert-library",
];

function writeJson(root, relativePath, value) {
  const fullPath = path.join(root, relativePath);
  fs.mkdirSync(path.dirname(fullPath), { recursive: true });
  fs.writeFileSync(fullPath, `${JSON.stringify(value, null, 2)}\n`, "utf8");
}

function writeText(root, relativePath, value) {
  const fullPath = path.join(root, relativePath);
  fs.mkdirSync(path.dirname(fullPath), { recursive: true });
  fs.writeFileSync(fullPath, value, "utf8");
}

function writeFixture(root, { version = "1.2.3" } = {}) {
  writeJson(root, "apps/desktop/package.json", { name: "streambert", version });
  writeJson(root, "apps/desktop/package-lock.json", {
    name: "streambert",
    version,
    packages: { "": { name: "streambert", version } },
  });
  writeJson(root, "apps/desktop/src-tauri/tauri.conf.json", { version });
  writeText(
    root,
    "README.md",
    [
      "# Streambert-RS",
      "",
      `![Version](https://img.shields.io/badge/Version-${version}-c8a96e)`,
      "",
      `### What's New in v${version}`,
      "",
    ].join("\n"),
  );

  const cargoManifest = (name, manifestVersion) =>
    `[package]\nname = "${name}"\nversion = "${manifestVersion}"\nedition = "2021"\n`;
  writeText(
    root,
    "apps/desktop/src-tauri/Cargo.toml",
    cargoManifest("streambert-desktop", version),
  );
  for (const crate of CRATES) {
    writeText(
      root,
      `crates/${crate}/Cargo.toml`,
      cargoManifest(crate, version),
    );
  }

  const lockPackages = [
    ["streambert-desktop", version],
    ...CRATES.map((crate) => [crate, version]),
    ["serde", "9.9.9"],
  ]
    .map(
      ([name, packageVersion]) =>
        `[[package]]\nname = "${name}"\nversion = "${packageVersion}"\n`,
    )
    .join("\n");
  writeText(root, "Cargo.lock", `version = 4\n\n${lockPackages}`);
}

function withFixture(options, run) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "version-parity-test-"));
  try {
    writeFixture(root, options);
    return run(root);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

test("passes when every manifest and lock entry matches", () => {
  withFixture({}, (root) => {
    const result = verifyVersionParity(root, {
      ref: "refs/tags/v1.2.3",
      refName: "v1.2.3",
    });
    assert.deepEqual(result, { version: "1.2.3", failures: [] });
  });
});

test("reports tauri.conf.json version drift", () => {
  withFixture({}, (root) => {
    writeJson(root, "apps/desktop/src-tauri/tauri.conf.json", {
      version: "1.2.4",
    });
    const { failures } = verifyVersionParity(root, { ref: "", refName: "" });
    assert.equal(failures.length, 1);
    assert.match(failures[0], /tauri\.conf\.json/);
    assert.match(failures[0], /expected version 1\.2\.3, got "1\.2\.4"/);
  });
});

test("reports package-lock root version drift", () => {
  withFixture({}, (root) => {
    writeJson(root, "apps/desktop/package-lock.json", {
      name: "streambert",
      version: "1.2.3",
      packages: { "": { name: "streambert", version: "1.2.1" } },
    });
    const { failures } = verifyVersionParity(root, { ref: "", refName: "" });
    assert.equal(failures.length, 1);
    assert.match(failures[0], /package-lock\.json .*packages\[""\]\.version/);
  });
});

test("reports workspace crate manifest drift", () => {
  withFixture({}, (root) => {
    writeText(
      root,
      "crates/streambert-core/Cargo.toml",
      '[package]\nname = "streambert-core"\nversion = "1.2.0"\n',
    );
    const { failures } = verifyVersionParity(root, { ref: "", refName: "" });
    assert.equal(failures.length, 1);
    assert.match(failures[0], /crates\/streambert-core\/Cargo\.toml/);
  });
});

test("reports Cargo.lock drift and missing streambert entries", () => {
  withFixture({}, (root) => {
    writeText(
      root,
      "Cargo.lock",
      [
        "version = 4",
        "",
        '[[package]]\nname = "streambert-desktop"\nversion = "1.2.3"\n',
        '[[package]]\nname = "serde"\nversion = "9.9.9"\n',
      ].join("\n"),
    );
    const { failures } = verifyVersionParity(root, { ref: "", refName: "" });
    assert.ok(
      failures.some((failure) =>
        failure.includes("missing expected workspace package entry streambert-core"),
      ),
    );
  });
});

test("reports README version badge drift", () => {
  withFixture({}, (root) => {
    writeText(
      root,
      "README.md",
      [
        "# Streambert-RS",
        "",
        "![Version](https://img.shields.io/badge/Version-1.2.2-c8a96e)",
        "",
        "### What's New in v1.2.3",
        "",
      ].join("\n"),
    );
    const { failures } = verifyVersionParity(root, { ref: "", refName: "" });
    assert.equal(failures.length, 1);
    assert.match(failures[0], /README\.md/);
    assert.match(failures[0], /version badge/);
    assert.match(failures[0], /expected version 1\.2\.3, got "1\.2\.2"/);
  });
});

test("reports missing README What's New heading for the release version", () => {
  withFixture({}, (root) => {
    writeText(
      root,
      "README.md",
      [
        "# Streambert-RS",
        "",
        "![Version](https://img.shields.io/badge/Version-1.2.3-c8a96e)",
        "",
        "### What's New in v1.2.2",
        "",
      ].join("\n"),
    );
    const { failures } = verifyVersionParity(root, { ref: "", refName: "" });
    assert.equal(failures.length, 1);
    assert.match(failures[0], /README\.md/);
    assert.match(failures[0], /What's New in v1\.2\.3/);
  });
});

test("rejects tag reference that does not match manifest version", () => {
  withFixture({}, (root) => {
    const { failures } = verifyVersionParity(root, {
      ref: "refs/tags/v1.2.4",
      refName: "v1.2.4",
    });
    assert.equal(failures.length, 1);
    assert.match(failures[0], /Git tag 'v1\.2\.4' does not match manifest version/);
  });
});

test("CLI exits non-zero on mismatch and zero on match", () => {
  withFixture({}, (root) => {
    const ok = spawnSync(process.execPath, [SCRIPT, "--root", root], {
      encoding: "utf8",
      env: { ...process.env, GITHUB_REF: "refs/heads/main", GITHUB_REF_NAME: "main" },
    });
    assert.equal(ok.status, 0, ok.stderr);
    assert.match(ok.stdout, /Verified version parity: 1\.2\.3/);

    writeJson(root, "apps/desktop/src-tauri/tauri.conf.json", {
      version: "9.9.9",
    });
    const bad = spawnSync(process.execPath, [SCRIPT, "--root", root], {
      encoding: "utf8",
      env: { ...process.env, GITHUB_REF: "", GITHUB_REF_NAME: "" },
    });
    assert.equal(bad.status, 1);
    assert.match(bad.stderr, /Version parity check failed:/);
    assert.match(bad.stderr, /tauri\.conf\.json/);
  });
});
