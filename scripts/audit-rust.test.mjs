import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  buildAuditArgs,
  checkUnbuiltGraph,
  loadAuditConfig,
} from "./audit-rust.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SCRIPT = path.join(__dirname, "audit-rust.mjs");

test("shared audit config has the five ignored advisories with rationales", () => {
  const config = loadAuditConfig();
  const ids = config.ignores.map((entry) => entry.id).sort();
  assert.deepEqual(ids, [
    "RUSTSEC-2026-0293",
    "RUSTSEC-2026-0724",
    "RUSTSEC-2026-0740",
    "RUSTSEC-2026-0741",
    "RUSTSEC-2026-0752",
  ]);
  for (const entry of config.ignores) {
    assert.ok(entry.reason && entry.reason.length > 20, entry.id);
  }
  assert.ok(
    config.unbuiltOnLinux.some(
      (entry) => entry.crate === "zbus" && entry.version === "4.4.0",
    ),
  );
  assert.ok(
    config.unbuiltOnLinux.some(
      (entry) => entry.crate === "zvariant" && entry.version === "4.2.0",
    ),
  );
});

test("buildAuditArgs derives every --ignore flag from the shared config", () => {
  const config = loadAuditConfig();
  const args = buildAuditArgs(config);
  assert.deepEqual(args.slice(0, 2), ["audit", "--ignore"]);
  const ignored = [];
  for (let index = 1; index < args.length; index += 2) {
    assert.equal(args[index], "--ignore");
    ignored.push(args[index + 1]);
  }
  assert.deepEqual(ignored.sort(), config.ignores.map((entry) => entry.id).sort());
});

test("checkUnbuiltGraph fails when an ignored optional crate appears in the Linux graph", () => {
  const config = loadAuditConfig();
  const failures = checkUnbuiltGraph(config, {
    run: (args) => {
      const target = args[args.length - 1];
      if (target === "zbus@4.4.0") {
        return { status: 0, stdout: "zbus v4.4.0\n└── keyring v3.6.3\n", stderr: "" };
      }
      return { status: 0, stdout: "", stderr: "" };
    },
  });
  assert.equal(failures.length, 1);
  assert.match(failures[0], /zbus 4\.4\.0/);
  assert.match(failures[0], /Linux/);
});

test("checkUnbuiltGraph passes when every ignored optional crate is absent", () => {
  const config = loadAuditConfig();
  const failures = checkUnbuiltGraph(config, {
    run: () => ({ status: 0, stdout: "", stderr: "" }),
  });
  assert.deepEqual(failures, []);
});

test("checkUnbuiltGraph reports cargo tree command failures", () => {
  const config = loadAuditConfig();
  const failures = checkUnbuiltGraph(config, {
    run: () => ({ status: 101, stdout: "", stderr: "boom" }),
  });
  assert.equal(failures.length, config.unbuiltOnLinux.length);
  assert.match(failures[0], /cargo tree failed/);
});

test("CLI --print-audit-args prints the shared ignore flags", () => {
  const result = spawnSync(process.execPath, [SCRIPT, "--print-audit-args"], {
    encoding: "utf8",
  });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /RUSTSEC-2026-0293/);
  assert.match(result.stdout, /RUSTSEC-2026-0752/);
});
