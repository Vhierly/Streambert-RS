import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SCRIPT = path.join(__dirname, "verify-updater-pubkey.mjs");

function buildMinisignPublicKey({
  keyIdHex = "A527C0095B6E8F7B",
  publicKeySeed = 7,
  flipPublicKeyByte = false,
} = {}) {
  const keyId = Buffer.from(keyIdHex, "hex").reverse();
  const publicKey = Buffer.alloc(32);
  for (let index = 0; index < publicKey.length; index += 1) {
    publicKey[index] = (publicKeySeed + index * 13) & 0xff;
  }
  if (flipPublicKeyByte) {
    publicKey[0] ^= 0x01;
  }
  const raw = Buffer.concat([Buffer.from("Ed", "ascii"), keyId, publicKey]);
  const comment = `untrusted comment: minisign public key: ${keyIdHex}`;
  return Buffer.from(`${comment}\n${raw.toString("base64")}\n`, "utf8").toString(
    "base64",
  );
}

function runVerifier(configPubkey, envPubkey, extraEnv = {}) {
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "pubkey-verifier-test-"));
  const configPath = path.join(tempDir, "tauri.conf.json");
  fs.writeFileSync(
    configPath,
    JSON.stringify({ plugins: { updater: { pubkey: configPubkey } } }),
    "utf8",
  );
  try {
    return spawnSync(process.execPath, [SCRIPT, "--config", configPath], {
      encoding: "utf8",
      env: {
        ...process.env,
        GITHUB_REF: "",
        GITHUB_REF_NAME: "",
        REPO_UPDATER_PUBKEY: envPubkey,
        IS_TAG_RELEASE: "false",
        ...extraEnv,
      },
    });
  } finally {
    fs.rmSync(tempDir, { recursive: true, force: true });
  }
}

test("accepts matching repo variable public key", () => {
  const configKey = buildMinisignPublicKey();
  const result = runVerifier(configKey, configKey);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /matches tauri\.conf\.json/);
});

test("rejects same-key-id repo variable with mutated public key bytes", () => {
  const configKey = buildMinisignPublicKey();
  const mutatedKey = buildMinisignPublicKey({ flipPublicKeyByte: true });
  const result = runVerifier(configKey, mutatedKey);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /public key/i);
  assert.doesNotMatch(result.stdout, /matches tauri\.conf\.json/);
});

test("rejects repo variable with a different key id", () => {
  const configKey = buildMinisignPublicKey({ keyIdHex: "A527C0095B6E8F7B" });
  const otherKey = buildMinisignPublicKey({ keyIdHex: "1122334455667788" });
  const result = runVerifier(configKey, otherKey);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /key id/i);
});

test("skips parity on non-tag runs when repo variable is unset", () => {
  const configKey = buildMinisignPublicKey();
  const result = runVerifier(configKey, "");
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /sole authoritative pubkey/);
});

test("fails a tag release when repo variable is unset", () => {
  const configKey = buildMinisignPublicKey();
  const result = runVerifier(configKey, "", { IS_TAG_RELEASE: "true" });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /TAURI_UPDATER_PUBKEY is not set/i);
  assert.doesNotMatch(result.stdout, /sole authoritative pubkey/);
});

test("infers a tag release from GITHUB_REF when repo variable is unset", () => {
  const configKey = buildMinisignPublicKey();
  const result = runVerifier(configKey, "", {
    GITHUB_REF: "refs/tags/v1.0.0",
    GITHUB_REF_NAME: "v1.0.0",
  });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /TAURI_UPDATER_PUBKEY is not set/i);
});

test("treats non-tag GITHUB_REF as a non-tag run when repo variable is unset", () => {
  const configKey = buildMinisignPublicKey();
  const result = runVerifier(configKey, "", {
    GITHUB_REF: "refs/heads/main",
    GITHUB_REF_NAME: "main",
  });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /sole authoritative pubkey/);
});
