# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| 1.1.x | Yes — security fixes and signed updates |
| < 1.1.0 (v1.0.x, v0.6.x and earlier) | No — please upgrade to 1.1.x |

## Reporting a Vulnerability

**Please do not report security vulnerabilities in public issues, discussions, or pull requests.**

Use GitHub's private vulnerability reporting:

1. Open a new private report at <https://github.com/Vhierly/Streambert-RS/security/advisories/new> (the **Report a vulnerability** button on the [Security](https://github.com/Vhierly/Streambert-RS/security) tab).
2. Include as much detail as you can:
   - affected version or commit and platform (Windows x64, macOS arm64, Linux x64);
   - a clear description of the issue and its impact;
   - reproduction steps, proof-of-concept, or logs (redact tokens, secrets, and personal data);
   - whether you plan to publish a write-up and any proposed timeline.

The maintainer reviews reports on a best-effort basis and will acknowledge receipt, ask follow-up questions if needed, and coordinate a fix and disclosure with you through the advisory.

## Scope

**In scope**

- The Streambert-RS desktop application (Rust crates under `crates/`, Tauri backend in `apps/desktop/src-tauri/`, React frontend in `apps/desktop/src/`).
- The Tauri IPC boundary (`commands.rs`, capabilities, CSP in `tauri.conf.json`).
- Secret storage (`SecretStore`, keychain integration, Windows DPAPI / AES-256-GCM fallback, file permissions and zeroization).
- Network protections: SSRF/redirect guards, tracker URL validation, DoH resolver, loopback media server, URL policy enforcement.
- Backup & restore (envelope checksums, rollback, path handling), library restore canonicalization, and importers.
- Auto-update verification (Ed25519/Minisign signatures, `latest.json`, updater pubkey handling).
- Release and CI scripts under `scripts/` and `.github/workflows/`.

**Out of scope**

- Vulnerabilities in third-party services (TMDB, AniList, Trakt.tv, OpenSubtitles, Stremio addon servers) or in content/streams you choose to load.
- Behavior of user-supplied Stremio addons, stream URLs, or external players.
- OS-level protections from unsigned installers (SmartScreen/Gatekeeper warnings are a documented limitation) — note updater artifacts are signed and verified; report any signature bypass within the app as in scope.
- Traffic that by design bypasses the DoH resolver (WebView-rendered requests, `librqbit` P2P traffic) or the IP exposure inherent to BitTorrent swarms, as documented in the README.
- Denial of service caused by local resource exhaustion on your own machine, or attacks requiring existing physical/OS-level access.
- Missing hardening headers or best-practice suggestions without a concrete security impact.

If you are unsure whether something is in scope, report it privately and we will triage it.

## Security Design Summary

- **Strict CSP:** `apps/desktop/src-tauri/tauri.conf.json` enforces `object-src 'none'`, explicit remote hosts (no wildcard `https:`), and loopback-only local media allowances.
- **IPC boundary validation:** Tauri commands validate strings, batches, paths, IDs, coordinates, and numbers; errors are sanitized before reaching the UI. Rust/TypeScript IPC argument contracts are machine-checked by `ipc_command_parity`.
- **SSRF & tracker protection:** production HTTP clients use `streambert_core::url_guard` with `UrlPolicy::PublicOnly`; tracker and magnet parameters are validated and normalized.
- **Secret handling:** credentials live in the OS keychain with a DPAPI/AES-256-GCM fallback; secrets are redacted in logs and errors, zeroized on drop/rotate/delete, and non-Windows fallback key files are forced to `0o600`.
- **Signed updates:** `plugins.updater.pubkey` in `tauri.conf.json` is the single authoritative Ed25519 public key; release preflight verifies signing-key and repo-variable parity and refuses tag releases without signed updater artifacts.
- **Backups & restores:** app backups use canonical sorted-key SHA-256 v2 envelopes, validate inputs, roll back on failure, and report incomplete rollbacks instead of claiming success. v0.6.6 library backups are canonicalized on restore.
- **Local playback isolation:** loopback media server validates `Host`/CORS, FFmpeg runs with protocol/format allowlists and bounded process waits, and P2P sessions are locked while live.

## Disclosure Policy

- Please give the maintainer a reasonable opportunity to release a patched version before public disclosure.
- Once a fix is available and released, we may publish a GitHub Security Advisory crediting the reporter unless you prefer to remain anonymous.
- This is a volunteer project with no bug bounty program, but responsible reports are genuinely appreciated and credited.

## Safe Harbor

We consider good-faith security research conducted in accordance with this policy to be authorized and welcome. We will not pursue action against researchers who avoid privacy violations, service disruption, and data destruction, and who report findings promptly and privately. Always test only against your own installations and data, and never access other users' systems or accounts.
