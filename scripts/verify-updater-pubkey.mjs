#!/usr/bin/env node

import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const DEFAULT_CONFIG_PATH = path.join(REPO_ROOT, "apps", "desktop", "src-tauri", "tauri.conf.json");
const DEFAULT_TAURI_CLI_PATH = path.join(
  REPO_ROOT,
  "apps",
  "desktop",
  "node_modules",
  "@tauri-apps",
  "cli",
  "tauri.js",
);
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

function fail(message) {
  console.error(`::error::${message}`);
  process.exit(1);
}

function isTagRelease() {
  return process.env.IS_TAG_RELEASE === "true" || (process.env.GITHUB_REF ?? "").startsWith("refs/tags/v");
}

function parseArgs(argv) {
  const options = {
    checkSigningKey: false,
    configPath: DEFAULT_CONFIG_PATH,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--check-signing-key") {
      options.checkSigningKey = true;
    } else if (arg === "--config") {
      const value = argv[index + 1];
      if (!value) {
        fail("--config requires a path");
      }
      options.configPath = path.resolve(value);
      index += 1;
    } else {
      fail(`Unknown argument: ${arg}`);
    }
  }
  return options;
}

function decodeBase64Strict(value, source) {
  const trimmed = value.trim();
  if (!trimmed || !/^[A-Za-z0-9+/]+={0,2}$/.test(trimmed)) {
    fail(`${source}: invalid base64 content`);
  }
  const decoded = Buffer.from(trimmed, "base64");
  if (decoded.length === 0) {
    fail(`${source}: decoded base64 content is empty`);
  }
  return decoded;
}

function parseMinisignPublicKey(encoded, source) {
  const normalized = encoded.trim();
  const decodedText = decodeBase64Strict(normalized, source).toString("utf8").replace(/\r\n/g, "\n");
  const lines = decodedText.trim().split("\n");
  if (lines.length < 2 || !lines[0].startsWith("untrusted comment:")) {
    fail(`${source}: expected a two-line Minisign public key`);
  }
  const raw = decodeBase64Strict(lines[1], `${source} public key body`);
  if (raw.length !== 42 || raw.subarray(0, 2).toString("ascii") !== "Ed") {
    fail(`${source}: expected an Ed25519 Minisign public key (42 bytes starting with "Ed")`);
  }
  const keyId = Buffer.from(raw.subarray(2, 10));
  const keyIdHex = Buffer.from(keyId).reverse().toString("hex").toUpperCase();
  return {
    encoded: normalized,
    keyId,
    keyIdHex,
    publicKey: raw.subarray(10, 42),
  };
}

function loadConfiguredPubkey(configPath) {
  let config;
  try {
    config = JSON.parse(fs.readFileSync(configPath, "utf8"));
  } catch (error) {
    fail(`${configPath}: failed to read/parse tauri config (${error.message})`);
  }
  const encoded = config?.plugins?.updater?.pubkey;
  if (typeof encoded !== "string" || encoded.trim().length === 0) {
    fail(`${configPath}: plugins.updater.pubkey must be a non-empty string`);
  }
  return parseMinisignPublicKey(encoded, `${configPath} plugins.updater.pubkey`);
}

function verifyRepoVariableParity(configKey) {
  const repoPubkey = (process.env.REPO_UPDATER_PUBKEY ?? "").trim();
  if (!repoPubkey) {
    if (isTagRelease()) {
      fail(
        "vars.TAURI_UPDATER_PUBKEY is not set; tag releases require the repository variable to match tauri.conf.json.",
      );
    }
    console.log("No vars.TAURI_UPDATER_PUBKEY configured; tauri.conf.json is the sole authoritative pubkey.");
    return;
  }
  const variableKey = parseMinisignPublicKey(repoPubkey, "vars.TAURI_UPDATER_PUBKEY");
  if (Buffer.compare(variableKey.keyId, configKey.keyId) !== 0) {
    fail(
      "vars.TAURI_UPDATER_PUBKEY does not match tauri.conf.json plugins.updater.pubkey " +
        `(variable key id ${variableKey.keyIdHex}, config key id ${configKey.keyIdHex})`,
    );
  }
  if (Buffer.compare(variableKey.publicKey, configKey.publicKey) !== 0) {
    fail(
      "vars.TAURI_UPDATER_PUBKEY does not match tauri.conf.json plugins.updater.pubkey " +
        `(public key bytes differ for key id ${configKey.keyIdHex})`,
    );
  }
  console.log(`vars.TAURI_UPDATER_PUBKEY matches tauri.conf.json (key id ${configKey.keyIdHex}).`);
}

function verifySigningIdentity(configKey) {
  const privateKey = (process.env.TAURI_SIGNING_PRIVATE_KEY ?? "").trim();
  if (!privateKey) {
    if (isTagRelease()) {
      fail("TAURI_SIGNING_PRIVATE_KEY is not set; tag releases require a signing identity.");
    }
    console.log("No signing key configured; skipping signing identity check for unsigned manual dispatch build.");
    return;
  }

  const cliPath = process.env.TAURI_CLI_PATH
    ? path.resolve(process.env.TAURI_CLI_PATH)
    : DEFAULT_TAURI_CLI_PATH;
  if (!fs.existsSync(cliPath)) {
    fail(`Tauri CLI not found at ${cliPath}; cannot verify updater signing identity.`);
  }

  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "streambert-updater-key-"));
  try {
    const probePath = path.join(tempDir, "probe.txt");
    fs.writeFileSync(
      probePath,
      `streambert-updater-signing-key-check:${configKey.keyIdHex}\n`,
      "utf8",
    );

    const signResult = spawnSync(process.execPath, [cliPath, "signer", "sign", probePath], {
      env: { ...process.env, TAURI_SIGNING_PRIVATE_KEY: privateKey },
      encoding: "utf8",
      maxBuffer: 4 * 1024 * 1024,
    });
    if (signResult.status !== 0) {
      const detail = (signResult.stderr || signResult.stdout || "unknown error").trim();
      fail(`Failed to sign probe with TAURI_SIGNING_PRIVATE_KEY: ${detail}`);
    }

    const signaturePath = `${probePath}.sig`;
    if (!fs.existsSync(signaturePath)) {
      fail("Tauri signer did not produce a probe signature file");
    }
    const outerSignature = fs.readFileSync(signaturePath, "utf8").trim();
    const inner = decodeBase64Strict(outerSignature, "probe signature").toString("utf8");
    const lines = inner.replace(/\r\n/g, "\n").trim().split("\n");
    if (lines.length < 2) {
      fail("Probe signature is malformed");
    }
    const signatureRaw = decodeBase64Strict(lines[1], "probe signature body");
    if (signatureRaw.length < 74) {
      fail("Probe signature body is too short");
    }

    const algorithm = signatureRaw.subarray(0, 2).toString("ascii");
    const signatureKeyId = signatureRaw.subarray(2, 10);
    const signature = signatureRaw.subarray(10, 74);
    if (Buffer.compare(signatureKeyId, configKey.keyId) !== 0) {
      fail(
        "TAURI_SIGNING_PRIVATE_KEY identity does not match tauri.conf.json updater pubkey " +
          `(signing key id ${Buffer.from(signatureKeyId).reverse().toString("hex").toUpperCase()}, ` +
          `config key id ${configKey.keyIdHex})`,
      );
    }

    const probe = fs.readFileSync(probePath);
    let signedPayload;
    if (algorithm === "ED") {
      signedPayload = crypto.createHash("blake2b512").update(probe).digest();
    } else if (algorithm === "Ed") {
      signedPayload = probe;
    } else {
      fail(`Unsupported Minisign signature algorithm "${algorithm}"`);
    }

    const publicKey = crypto.createPublicKey({
      key: Buffer.concat([ED25519_SPKI_PREFIX, configKey.publicKey]),
      format: "der",
      type: "spki",
    });
    if (!crypto.verify(null, signedPayload, publicKey, signature)) {
      fail("TAURI_SIGNING_PRIVATE_KEY does not verify against the updater pubkey in tauri.conf.json");
    }
    console.log(
      `TAURI_SIGNING_PRIVATE_KEY matches tauri.conf.json updater pubkey (key id ${configKey.keyIdHex}).`,
    );
  } finally {
    fs.rmSync(tempDir, { recursive: true, force: true });
  }
}

const options = parseArgs(process.argv.slice(2));
const configKey = loadConfiguredPubkey(options.configPath);
verifyRepoVariableParity(configKey);
if (options.checkSigningKey) {
  verifySigningIdentity(configKey);
}
