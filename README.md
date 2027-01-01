<div align="center">

# Streambert-RS

**Cross-platform Cinema, Series & Anime Desktop Hub rewritten in Rust with Tauri v2 + React TypeScript — Zero Ads, Zero Tracking**

![Version](https://img.shields.io/badge/Version-1.0.0-c8a96e)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-orange?logo=rust)
![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri)
![React + TypeScript](https://img.shields.io/badge/React-18%20%2B%20TypeScript-61DAFB?logo=react)
![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)

</div>

---

## Overview & Roadmap

Streambert-RS re-architects the Streambert desktop catalog hub onto a modular Rust workspace (`streambert-core`, `streambert-media`, `streambert-downloads`, `streambert-library`) and a Tauri v2 + React 18 TypeScript desktop shell (`apps/desktop`). Credentials live in your OS keychain (with DPAPI-protected AES-256-GCM fallback storage on Windows and permission-guarded fallback storage on non-Windows systems — see the secret-storage note below), catalog and addon HTTP clients optionally route through an RFC 8484 DNS-over-HTTPS resolver, updates verify Minisign signatures directly against GitHub Releases, and every view supports an offline Demo Mode (`?demo=1`).

See [CHANGELOG.md](CHANGELOG.md) for the full release history and tracked fixes.

| Plan | Scope | Status | Key Deliverables |
| :--- | :--- | :--- | :--- |
| **Plan 1** | Core Catalog & Privacy Engine (`crates/streambert-core`) | Implemented | SQLite WAL storage (schema `v2` indexed `watch_progress` + scheduled backups), OS Keychain `SecretStore` + Windows DPAPI-wrapped fallback with `ZeroizingString` memory maps and verified-delete semantics, RFC 8484 DoH anti-ISP resolver (TTL=0 no-cache, short TTLs honored, singleflight leader recovery), Explore/Discover query builder & Smart Search classifier, TMDB + AniList clients with SQLite TTL cache, best-effort cache fallback, AniList transport retry/sequel-batch frontier handling, and TMDB episode-group ID validation |
| **Plan 2** | Desktop Shell & Docs (`apps/desktop`, `scripts/`) | Implemented | Tauri v2 backend (modular `AppState`, 93 IPC commands with boundary validation including skip/subtitle coordinates, real-time push events, rotating secret-redacting diagnostic logs with unique 2 MiB-capped exports, tracked shutdown tasks) + React TypeScript UI with `ErrorBoundary` fault isolation, notification toasts, active-download close guard, Home, Explore, Smart Search (`Ctrl+F`), Media Detail + AniList seasons + Episodes + Cast filmography, sectioned Settings with live DoH probe and scheduled backups, and automated 7-view README screenshot CLI |
| **Plan 3** | Streaming & Playback Pipeline (`crates/streambert-media`) | Implemented | Keep-alive loopback HTTP 206 Range media server with backpressure-safe streaming and peer-FIN disconnect detection, `librqbit` P2P magnet streaming with locked session directories, runtime-verified hardware H.264 encoder probing with `libx264` fallback + `-c:a copy` FFmpeg remuxing (`.mkv`, `.ts`, `.m2ts`, `.avi`) with bounded child waits, Stremio Addon v1 client (path-extension HLS detection, case-insensitive HTTP(S) logo schemes), OpenSubtitles v3 (UTF-8/UTF-16/legacy charset decoding) & embedded MKV WebVTT subtitles (VTT separators, NOTE/STYLE identifiers, `<br>` line breaks, auto-selection with online fallback, styling/timing shortcuts), SkipDB + AniSkip + TheIntroDB intro/outro skip, New Episodes checker, external MPV/VLC launcher (mixed-case scheme handling, Unix child reaping), and cinema `hls.js` desktop video player with persisted preferences, cancellable Up Next countdown, Tauri fullscreen sync, safe shortcut guards, protected watch-progress hydration, and playback shortcuts |
| **Plan 4** | Offline Download Manager (`crates/streambert-downloads`) | Implemented | Concurrent `1x`–`4x` Tokio download queue with priority ordering, bulk queue controls, bandwidth throttling, startup auto-resume, SQLite job persistence with bounded write retries, HTTP Range resume, canonical media extension allowlist, symlink/junction-resolved `download_dir` validation, bounded parallel HLS `.m3u8` downloader with per-task quota reservations, BYTERANGE/206 Content-Range validation, playlist-identity crash-recovery checkpoints, safe `.twbak` finalize replacement and `#EXT-X-MEDIA:TYPE=AUDIO` FFmpeg muxing, permanent `librqbit` P2P magnet downloads, TTL-cached atomic disk quota tracker, `ffmpeg`/`yt-dlp` detection, Downloads page with live speed/ETA, batch season queue UI, and native desktop notifications |
| **Plan 5** | Library 2.0 & Cloud Sync (`crates/streambert-library`) | Implemented | Five-status Library 2.0 shelf, kind-qualified canonical library IDs (`ext:movie:`/`ext:tv:`, `custom:movie:`/`custom:tv:`) with schema migrations through v5 (v4 kind-qualified IDs; v5 hashed manual-title IDs with legacy custom slug migration), custom collections, airing calendar, watch statistics, IMDb/Letterboxd CSV & MyAnimeList XML importers, modular loopback OAuth 2.0 PKCE sync for AniList & Trakt.tv with paginated Trakt sync, token-rotation/reauth handling, and two-way watch progress sync with offline auto-scrobble queue |
| **Plan 6** | Privacy, Auto-Updates & Release | Implemented | Request-level ad/tracker filter (`PrivacyFilter` + `UrlPolicy::PublicOnly` Stremio/magnet tracker validation) & persistent block counter, Picture-in-Picture (PiP) & always-on-top mini mode, spatial gamepad navigation, native Discord Rich Presence IPC, checksummed v2 Backup & Restore with download-directory availability/rollback checks, single-source signed Tauri v2 GitHub Releases auto-updater, and cross-platform Windows/macOS/Linux CI & signed Release packaging |

### What's New in v1.0.0

- **Core, Catalog & Secrets Reliability:** AniList cache failures are best-effort while transport errors retry with bounded backoff, sequel-batch frontier IDs carry forward with partial-expansion TTL, TMDB episode-group IDs are validated before URL/cache-key construction, `FallbackSecretStore` propagates fallback delete failures, and non-Windows `FileSecretStore` key files enforce `0o600` permissions while zeroizing encoded key buffers (`#255`–`#261`). Built zbus dependencies were bumped for `RUSTSEC-2026-0752`.
- **Library 2.0 & Sync Integrity:** Canonical library IDs now include media kind (schema migration v4; manual-title hashes and legacy slug migration follow in schema v5), Trakt sync paginates all watched/watchlist/ratings pages, AniList account names survive 401 refresh retries, fully watched Trakt shows report `Completed`, and upsert preservation semantics are documented (`#262`, `#263`, `#264`, `#265`, `#266`).
- **Downloads, Media & Playback Hardening:** HLS byte-range/Content-Range validation, playlist-identity checkpoints, `.twbak` finalize rollback, quota snapshot race safety, bounded persistence retries, verdict-safe resume rollback, and symlink/junction-resolved download directories (`#272`–`#278`, `#304`, `#307`); bounded FFmpeg waits, live P2P session locks, path-only Stremio HLS detection, VTT separator/NOTE/STYLE/`<br>` handling, and player Up Next/subtitle/fullscreen/shortcut/watch-progress fixes (`#267`–`#271`, `#299`–`#303`).
- **Frontend & Release Gates:** Stale-response guards, serialized library episode increments, busy-locked downloads settings, v2 Demo backup parity, deferred blob URL revocation, preserved settings drafts (`#285`–`#292`); full Ed25519 updater pubkey parity, shared manifest/README version parity, release workflow serialization and tag-signing/main-reachability enforcement, screenshot GraphQL mutation guard (`#279`–`#284`).
- **Docs, Metadata & Repo Hygiene:** Architecture spec refreshed and stale TDD plans archived, unused `chrono` dependency removed from `streambert-media`, generated Tauri schemas untracked, `.gitignore` extended for agent/local artifacts, and `GPL-3.0-only` license metadata aligned across Cargo, npm, and Tauri manifests (`#308`–`#312`).
- **v1.0.0 Readiness Fixes (#325–#333):** Downloads hardening covers full-snapshot resume/retry rollback, retried shutdown requeue, committed cancel/remove scheduling and HLS checkpoint error preservation; media releases P2P session locks only after initialization, bounds torrent stream tokens with LRU eviction, requires executable Unix players and reaps children robustly; library adds Trakt `extended=progress`/`Completed` preservation, rating clearing/coalescing, import rating/genre preservation, cumulative multi-season AniList progress, and schema v5 hashed manual-title canonical IDs; core adds fallback secret override markers, stale-primary cleanup, Discord IPC/activity ordering, malformed AniList fallback and partial sequel expansion; desktop/player/widget hardening adds log-export byte caps, IPC metadata bounds, shutdown snapshot guards, bounded HLS error recovery/retry, subtitle auto-selection retries, serialized scrobble threshold writes, accessibility fixes and duplicate-submit guards.
- **Release Gates & QA Harness (#328, #331, #334–#337):** Rust `1.95.0` and Node 24 are pinned with `--locked` Cargo builds, SPDX license allowlist and RustSec graph audits, README badge/heading plus tag version parity, and tag-release updater-pubkey enforcement; QA adds a legacy downloads schema migration fixture, condition-wait timing hardening, lazy-route preload to remove a Vitest flake, and machine-checked Rust/TypeScript IPC argument contracts.

### What's New in v0.6.6

- **Secret Store Correctness & Memory Hygiene:** `FallbackSecretStore::delete` now returns an error whenever the primary store may still hold a key (and treats fallback read errors as possibly-present), and in-memory secret maps zeroize values on rotate/delete/drop (`#193`, `#208`).
- **DoH TTL & HLS Quota Safety:** DoH answers with `TTL=0`/absent TTL are no longer cached while short TTLs are honored (`#192`); HLS prefetch tasks reserve disk quota before fetching with RAII release and write-time rechecks so in-flight bytes cannot exceed remaining quota (`#197`).
- **Download & Backup Integrity:** Persisted `download_dir` settings are validated at startup/enqueue/scheduling (`#196`), HTTP forced-restart/short-EOF loops are bounded with backoff (`#195`), and backup restore fails and rolls back when the saved download directory is unavailable (`#206`).
- **IPC, Shutdown & Updater Hardening:** Watch-progress and Stremio IPC handlers validate numeric bounds (`#207`), background OAuth/scrobble tasks observe shutdown and are joined (`#188`), the updater pubkey has one authoritative source (`tauri.conf.json`) with release parity checks (`#204`), tag releases require signed updater artifacts (`#185`) and full verification from a `main`-reachable commit (`#184`).
- **Playback, Library & External Player Fixes:** Mixed-case HTTP/HTTPS external player URLs are accepted (`#209`), Unix external player children are reaped (`#194`), disconnect watchers detect peer FIN behind buffered bytes (`#212`), magnet copy failures remove partial files (`#213`), failed magnet launches no longer leak P2P streams (`#201`), OAuth refresh rotation and `needs_reauth` propagation are hardened (`#180`, `#181`), and replace-mode restore clears stale scrobble state (`#182`).
- **Frontend, Test & Script Stability:** Basic auth/digest headers redact fully in logs and IPC errors (`#177`), player shortcuts ignore Ctrl/Meta/Alt combinations (`#214`), full `npm audit` is blocking in CI (`#202`), and timing-sensitive tests use generous margins/condition waits (`#205`).

### What's New in v0.6.5

- **Core Backup & TMDB Cache Integrity:** Backup restore now fails closed when the envelope is missing a valid SHA-256 checksum, corrupted TMDB episode-group cache entries are evicted and refetched, and TMDB tokens are trimmed consistently before use.
- **Stremio, Magnet & Remux Hardening:** Malformed `infoHash` values are rejected, Stremio base addon URLs preserve query strings and match schemes case-insensitively, magnet `btih` hashes are validated, remux disconnect detection no longer swallows pipelined bytes, and external player launches enforce parsed-URL local-origin checks before skipping privacy filtering.
- **Downloads Windows & Quota Safety:** Output-path reservations key on case-insensitive normalized paths, quota scans skip symlinks and Windows reparse points with bounded traversal, directory usage keys are normalized, and corrupted `.rqbit` fastresume state is quarantined and retried once instead of bricking magnet downloads.
- **Library Importer & OAuth Policy:** MyAnimeList XML numeric status codes map correctly, XML entity decoding is bounded to linear time, loopback OAuth validates `api_url` against the URL policy, needs-reauth sessions report disconnected so Reconnect is reachable, and manual TV progress no longer fabricates Trakt history payloads.
- **IPC Bounds & Coordinated Shutdown:** `test_doh_connection` errors are sanitized, oversized subtitle conversion payloads fail closed, numeric media/person/TV IDs and catalog/search pages are bounded, auto-backup ticking and async exit teardown are coordinated with `AppState::shutdown()`, and the workspace clippy parity guard keeps cross-platform lints clean.
- **Frontend Interaction Fixes:** Search clears stale results before the debounce window, Token Setup blocks close during in-flight saves, Home episode-dismiss is keyboard/touch accessible, Stream Source resets stuck addon submission state, and backup load failures surface error/retry states instead of fabricated defaults.

See [`CHANGELOG.md`](CHANGELOG.md) for the full release history.

---

## Screenshots Gallery

All screenshots below are captured automatically by `scripts/capture-screenshots.mjs` from the built desktop UI (supporting both live TMDB metadata via `TMDB_READ_TOKEN` and 100% offline Demo Mode `?demo=1`).

### Home & Daily Trending
![Home & Daily Trending](docs/screenshots/home.png)

### Explore & Anime Discovery
![Explore & Anime Discovery](docs/screenshots/explore.png)

### Smart Search (`Ctrl+F`)
![Smart Search Ctrl+F](docs/screenshots/search.png)

### Media Detail, AniList Seasons & Episodes
![Media Detail, AniList Seasons & Episodes](docs/screenshots/detail.png)

### Library 2.0, Collections, Calendar & Cloud Sync
![Library 2.0, Collections, Calendar & Cloud Sync](docs/screenshots/library.png)

### Offline Download Manager
![Offline Download Manager](docs/screenshots/downloads.png)

### Settings & Live Anti-ISP DoH Latency Probe
![Settings & Live Anti-ISP DoH Latency Probe](docs/screenshots/settings-doh.png)

---

## Getting Started & Fresh-Clone Build Order

### Prerequisites

- **Rust `1.95+`** (workspace MSRV declared in every crate manifest and pinned to `1.95.0` by `rust-toolchain.toml`; the locked Tauri/dependency graph requires 1.95, CI runs pinned `1.95.0` with a separate MSRV job, and local verification commands use `cargo +1.95.0`)
  - **Windows:** Visual Studio Build Tools with the C++ / MSVC (`vcvars64`) toolchain
- **Node.js `24+`** and `npm` (enforced by `engines.node` in `apps/desktop/package.json`)
- **System WebView2** (built into Windows 11 and modern Windows 10; on Linux/macOS, standard Tauri v2 WebKit dependencies apply)
- **FFmpeg** (required for remuxing, HLS audio muxing, and video downloads): Windows downloads a SHA-256-verified static `ffmpeg.exe` into app data `bin/` automatically when none is found. On **macOS and Linux**, install `ffmpeg` yourself and ensure it is executable on `PATH` (or place it in `<app_data_dir>/bin/ffmpeg`); automatic download is Windows-only.

### Upgrading from v0.6.6

- **Automatic SQLite migrations:** Existing data opens in place on first launch and migrates without manual SQL. `streambert-core` upgrades to schema v2 (adds and migrates the indexed `watch_progress` table); `streambert-library` upgrades through schema v5 (v4 rewrites kind-qualified canonical IDs, v5 hashes manual-title IDs and migrates legacy custom slugs); `streambert-downloads` keeps its `download_jobs`/`download_settings` tables and HLS checkpoint columns idempotently. Back up your data directory before upgrading.
- **Backup & Restore envelopes:** App-level Backup & Restore writes v2 envelopes with canonical sorted-key SHA-256 checksums and still reads v1 envelopes (verifying their checksum when present); v2 envelopes without a valid `sha256` are rejected. Core scheduled local backups (`perform_backup` / `restore_backup`) keep the v1 scheduled-backup envelope.
- **No credential reset:** Existing OS-keychain entries and fallback `.secrets.json`/`.key` files remain readable; on non-Windows systems the fallback key file is tightened to `0o600` on read/write.

### Fresh-Clone Build Order

> **Important:** On a fresh clone, always build the frontend (`apps/desktop/dist`) **before** running `cargo build` or `cargo test -p streambert-desktop`, because `tauri::generate_context!()` embeds `apps/desktop/dist` at compile time.

```bash
# 1. Install desktop UI dependencies and build the frontend bundle first
cd apps/desktop
npm install
npm run build
cd ../..

# 2. Build the Rust workspace (core crates + Tauri v2 desktop backend)
cargo +1.95.0 build --workspace --locked

# 3. Build a standalone release executable (embeds apps/desktop/dist, no Vite server required)
cargo +1.95.0 build --release -p streambert-desktop --features custom-protocol --locked

# 4. Build official installers (NSIS .exe Setup & WiX .msi on Windows in target/release/bundle/)
npm --prefix apps/desktop run tauri -- build -- --locked
```

`tauri-build` regenerates `apps/desktop/src-tauri/gen/schemas/` (ACL manifests, `capabilities.json`, and desktop/windows JSON schemas referenced by `capabilities/default.json` for editor validation) on every Rust/Tauri build. The generated directory is gitignored and not tracked.

To launch the desktop app in Tauri dev mode:

```bash
npm --prefix apps/desktop run dev
# In another shell (from apps/desktop/src-tauri or workspace root):
cargo +1.95.0 run -p streambert-desktop
```

Or preview the frontend standalone in offline Demo Mode without a TMDB token:

```bash
npm --prefix apps/desktop run preview -- --port 4173
# Open http://localhost:4173/?demo=1
```

### Running Tests & Verification

```bash
# Desktop React/TypeScript typecheck, unit tests, and production bundle
npm --prefix apps/desktop run typecheck
npm --prefix apps/desktop run test
npm --prefix apps/desktop run build

# Verify script syntax, release script tests, manifest/updater parity, and licenses
node --check scripts/capture-screenshots.mjs
node --check scripts/verify-updater-pubkey.mjs
node --check scripts/verify-version-parity.mjs
node --check scripts/verify-licenses.mjs
node --check scripts/audit-rust.mjs
node --test scripts/verify-updater-pubkey.test.mjs scripts/verify-version-parity.test.mjs scripts/capture-screenshots.test.mjs scripts/verify-licenses.test.mjs scripts/audit-rust.test.mjs
node scripts/verify-updater-pubkey.mjs
node scripts/verify-version-parity.mjs
node scripts/verify-licenses.mjs --output THIRD_PARTY_NOTICES.md
node scripts/audit-rust.mjs --check-graph-only

# Rust formatting & Clippy lints
cargo +1.95.0 fmt --all -- --check
cargo +1.95.0 clippy --workspace --all-targets --locked -- -D warnings

# Verify desktop custom-protocol build
cargo +1.95.0 check -p streambert-desktop --features custom-protocol --locked

# Rust workspace unit & integration tests (requires local loopback TCP for wiremock tests)
cargo +1.95.0 test --workspace --locked
```

> **Note:** Several integration tests bind ephemeral `127.0.0.1` `wiremock` servers and require local loopback TCP access (not blocked by a restrictive sandbox).

---

## CI & Release Packaging

- **Continuous Integration (`.github/workflows/ci.yml`):** Cancels superseded pull-request runs via `concurrency`, pins all external Actions by commit SHA, and runs `check-and-test` on `windows-latest`, `macos-latest`, and `ubuntu-22.04` with pinned Node 24 (`engines.node >=24`) and Rust `1.95.0` (`rust-toolchain.toml`; `--locked` on every cargo command plus a `Cargo.lock` drift gate) (`npm ci`, `typecheck`, `test`, `build`, `node --check scripts/capture-screenshots.mjs`, `node --check scripts/verify-updater-pubkey.mjs`, `node --check scripts/verify-version-parity.mjs`, `node --check scripts/verify-licenses.mjs`, `node --check scripts/audit-rust.mjs`, `node scripts/verify-version-parity.mjs`, `node scripts/verify-updater-pubkey.mjs` with `vars.TAURI_UPDATER_PUBKEY`, `node --test` over all five release script test files, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo check -p streambert-desktop --features custom-protocol --locked`, `cargo test --workspace --locked`) with OS-isolated `Swatinem/rust-cache@v2` keys (`prefix-key: "v1-rust"`, `key: ${{ matrix.os }}`), an `msrv` job pinning Rust `1.95.0` for `cargo check --workspace --locked`, plus a `security-audit` job running production `npm --prefix apps/desktop audit --omit=dev --audit-level=high`, blocking full `npm --prefix apps/desktop audit --audit-level=high`, `node scripts/verify-licenses.mjs` (SPDX expression gate over `cargo metadata --locked` and `apps/desktop/package-lock.json`), and `node scripts/audit-rust.mjs` (`taiki-e/install-action@cargo-audit` plus the shared ignore list and Linux build-graph assertion).
- **Dependency Audit Status:**
  - Both production (`npm --prefix apps/desktop audit --omit=dev --audit-level=high`) and full (`npm --prefix apps/desktop audit --audit-level=high`) npm dependency trees report `0` vulnerabilities after upgrading `vitest` to `^4.1.12` and `jsdom` to `^29.1.1` (resolving patched `parse5` `8.1.1`). Both audit commands are blocking in CI.
  - Rust workspace uses `rusqlite` `0.41` (`libsqlite3-sys >= 0.39.0`, SQLite `3.54+`), resolving `RUSTSEC-2026-0459`. `RUSTSEC-2026-0543` (`chrono`) is an informational unmaintained warning.
  - `scripts/audit-rust.mjs` derives every `cargo-audit --ignore` flag from `scripts/rustsec-ignores.json` (CI and release `verify` both invoke the script, so flags cannot drift) and asserts ignored optional crates `zbus 4.4.0` and `zvariant 4.2.0` are absent from the Linux `streambert-desktop` build graph. Five advisories are currently ignored:
    - `RUSTSEC-2026-0293` (`ringbuf 0.4.8` via `librqbit 9.1.0 -> librqbit-utp 0.7.0`, latest stable): unreachable because `librqbit-utp` only instantiates `SharedRb<Heap<u8>>` (`needs_drop::<u8>() == false`), so the panic-on-drop double-free in `Consumer::skip/clear` cannot occur; remove once `librqbit-utp` updates `ringbuf >= 0.5.2`.
    - `RUSTSEC-2026-0724` (`zbus 4.4.0` via `keyring 3.6 -> secret-service 4.0`): `keyring 3.x` pins `secret-service 4.x`; Streambert is a short-lived D-Bus client (not a bus service), so the peer-triggered DoS does not apply; remove once `keyring`/`secret-service` allow `zbus >= 5.19.1` (`zbus 5/6` in `Cargo.lock` are 5.19.3/6.12.0, already patched).
    - `RUSTSEC-2026-0740` (`zbus 4.4.0`) and `RUSTSEC-2026-0741` (`zvariant 4.2.0` via `zbus 4.4.0`): same unbuilt optional `keyring 3.x -> secret-service 4` path; Linux uses `sync-secret-service` (`dbus-secret-service 4.2.0`), not `zbus 4`.
    - `RUSTSEC-2026-0752` (`zbus 4.4.0`): same unbuilt optional `keyring 3.x -> secret-service 4` path, and no fix exists for zbus 4; the built `zbus 5.19.3` and `zbus 6.12.0` in `Cargo.lock` are patched.
- **Cross-Platform Release & Auto-Updates (`.github/workflows/release.yml`):**
  - `release-preflight` checks syntax of all five release scripts, runs `scripts/verify-version-parity.mjs` (tag and manifest parity, README version badge and `What's New in v<version>` heading), requires `TAURI_SIGNING_PRIVATE_KEY` for any `v*` tag ref — tag push or manual `workflow_dispatch` (failing fast when signing material is missing) — allows unsigned manual `workflow_dispatch` builds only on non-tag refs, and runs `scripts/verify-updater-pubkey.mjs` to verify `vars.TAURI_UPDATER_PUBKEY` parity (key id and full Ed25519 public-key bytes) against the single authoritative `plugins.updater.pubkey` in `apps/desktop/src-tauri/tauri.conf.json`; tag releases fail when `vars.TAURI_UPDATER_PUBKEY` is unset while non-tag runs keep the skip fallback.
  - `verify` runs a three-OS matrix pinning Node 24 and Rust `1.95.0` with `--locked` cargo commands and a `Cargo.lock` drift gate (frontend typecheck/tests/build, all five script tests, cargo fmt/clippy, custom-protocol check, workspace tests, production/full npm audit, license gate with third-party notices upload, and `scripts/audit-rust.mjs` with the shared ignore list + Linux graph assertion) and enforces that tagged commits are reachable from `origin/main` (including tag-ref manual dispatches).
  - Version parity is enforced in CI, `release-preflight`, and `build-release` via the shared `scripts/verify-version-parity.mjs`, covering `apps/desktop/package.json`, `package-lock.json` (root and `packages[""]`), `apps/desktop/src-tauri/tauri.conf.json`, all five workspace package manifests (`crates/streambert-{core,media,downloads,library}` and `apps/desktop/src-tauri`), every `streambert-*` entry in `Cargo.lock`, the README version badge + `What's New` heading, and the `v*` tag name before building.
  - `build-release` verifies `Cargo.lock` with `cargo metadata --locked` before Tauri builds and fails if the Tauri build modifies `Cargo.lock`; probes `TAURI_SIGNING_PRIVATE_KEY` identity against the configured Minisign pubkey (`scripts/verify-updater-pubkey.mjs --check-signing-key`) before building Windows (`.exe` NSIS, `.msi` WiX), macOS (`arm64` `.app.tar.gz` + `.dmg`), and Linux (`.AppImage`, `.deb`) installers; verifies expected bundles are non-empty, requires signed updater artifacts (`.exe.sig`, `.app.tar.gz.sig`, `.AppImage.sig`) for tag releases or signed builds, and rejects filename collisions.
  - `verify`'s license job generates `THIRD_PARTY_NOTICES.md` from `Cargo.lock` and `package-lock.json`; `publish-release` generates `latest.json` only when all three signed platform entries exist, then publishes `SHA256SUMS.txt` (`sha256sum -c SHA256SUMS.txt`) alongside all release assets including `THIRD_PARTY_NOTICES.md`.
  - Concurrent runs for the same ref serialize via the `release-${{ github.ref }}` concurrency group (`cancel-in-progress: false`) so overlapping runs cannot race release creation or `latest.json` upload.

---

## Automated Screenshot Generator (`scripts/capture-screenshots.mjs`)

`scripts/capture-screenshots.mjs` uses `playwright-core` with your locally installed Chrome, Chromium, or Edge binary (no Playwright browser downloads required) to launch an in-process static server against `apps/desktop/dist`, capture live TMDB screenshots when `TMDB_READ_TOKEN` is set (or fall back to offline Demo Mode `/?demo=1`), serve read-only TMDB and AniList proxies (the GraphQL proxy strips comments/strings and rejects mutations/subscriptions), verify zero `pageerror` exceptions, and write all 7 PNGs (`home.png`, `explore.png`, `search.png`, `detail.png`, `library.png`, `downloads.png`, `settings-doh.png`) to `docs/screenshots/`.

Run from the repository root or via the desktop workspace script:

```bash
# Offline Demo Mode (no TMDB key required)
node scripts/capture-screenshots.mjs

# Live TMDB posters, backdrops, and episode stills via server-side proxy
TMDB_READ_TOKEN="your_tmdb_read_token" node scripts/capture-screenshots.mjs

# Or via npm script
npm --prefix apps/desktop run screenshots
```

### CLI Options & Environment Variables

| Option / Env | Default | Description |
| :--- | :--- | :--- |
| `--out <dir>` | `docs/screenshots` | Output directory for captured PNG files |
| `--width <px>` | `1280` | Browser viewport width in pixels |
| `--height <px>` | `800` | Browser viewport height in pixels |
| `--scale <n>` | `2` | Device scale factor (`2` produces crisp `2560x1600` retina PNGs) |
| `--build` | `false` | Force `npm run build` in `apps/desktop` even if `dist/index.html` already exists |
| `--demo` | `false` | Force offline Demo Mode even when `TMDB_READ_TOKEN` is set |
| `--qa` | `false` | Also capture desktop scrolled & `390x844` mobile QA views into `.superpowers/qa-shots` |
| `--help` | — | Print CLI usage and exit |
| `CHROME_PATH` | Auto-detected | Explicit path to a local Chrome, Chromium, or Edge binary |
| `TMDB_READ_TOKEN` | Unset | Optional TMDB Read Access Token kept strictly server-side inside the local proxy |

If `apps/desktop/dist/index.html` is missing (such as on a fresh clone) or `--build` is passed, the script builds `apps/desktop` automatically before starting capture.

---

## Project Architecture

```text
streambert-rs/
├── Cargo.toml                         # Rust workspace root, [workspace.dependencies] & [profile.release]
├── Cargo.lock                         # Locked dependency graph (all CI/build commands use --locked)
├── rust-toolchain.toml                # Pinned Rust 1.95.0 toolchain (clippy + rustfmt)
├── CHANGELOG.md                       # Release history and tracked fixes
├── LICENSE                            # GNU General Public License v3.0
├── README.md
├── crates/
│   ├── streambert-core/
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── lib.rs                 # Public core API surface
│   │   │   ├── discord_rpc.rs         # Native Discord Rich Presence IPC client
│   │   │   ├── error.rs               # Typed core error definitions
│   │   │   ├── privacy.rs             # Ad/tracker domain filter (http/https/udp/wss) & block stats
│   │   │   ├── storage.rs             # SQLite WAL storage (schema v2) + atomic backups/restore
│   │   │   ├── secrets.rs             # OS Keychain SecretStore + DPAPI/AES-256-GCM fallback & SecretString
│   │   │   ├── url_guard.rs           # Shared SSRF, IP-range, redirect, scheme & tracker URL guards
│   │   │   ├── discover.rs            # Explore filter builder & Smart Search classifier
│   │   │   ├── doh/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── resolver.rs        # RFC 8484 DoH anti-ISP resolver, singleflight & latency probe
│   │   │   │   └── wire.rs            # DNS wire-format encoding/decoding
│   │   │   └── catalog/
│   │   │       ├── mod.rs
│   │   │       ├── tmdb.rs            # TMDB v3/v4 client with singleflight & SQLite TTL cache
│   │   │       └── anilist.rs         # AniList GraphQL season mapper
│   │   └── tests/                     # Core integration test suites
│   ├── streambert-media/              # Streaming, P2P, FFmpeg & subtitles crate
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── error.rs
│   │   │   ├── external.rs            # External MPV / VLC launcher
│   │   │   ├── ffmpeg.rs              # Hardware H.264 runtime probe, -c:a copy & HEVC remuxer
│   │   │   ├── progress.rs            # Watch history & Continue Watching types/helpers
│   │   │   ├── server/                # Keep-alive loopback HTTP 206 Range & remux media server
│   │   │   │   ├── mod.rs
│   │   │   │   ├── registry.rs
│   │   │   │   ├── transport.rs       # Backpressure-safe range/chunked writers & disconnect checks
│   │   │   │   ├── remux.rs           # FFmpeg remux streaming + libx264 fallback
│   │   │   │   └── tests.rs
│   │   │   ├── skip.rs                # SkipDB, AniSkip & TheIntroDB intro/outro skip client
│   │   │   ├── stremio.rs             # Stremio Addon v1 client & tracker validation
│   │   │   ├── subtitles.rs           # OpenSubtitles v3 (UTF-16/charset) & MKV VTT extractor
│   │   │   └── torrent.rs             # librqbit P2P magnet streaming manager
│   │   └── tests/
│   │       └── media_tests.rs
│   ├── streambert-downloads/          # Concurrent offline HTTP, HLS & magnet download manager
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── error.rs
│   │   │   ├── hls/                   # Parallel HLS .m3u8 downloader & demuxed audio muxer
│   │   │   │   ├── mod.rs             # Prefetch scheduler + shared quota reservation pool
│   │   │   │   ├── playlist.rs        # Master/media playlist + #EXT-X-MEDIA:TYPE=AUDIO parser
│   │   │   │   ├── init_map.rs        # #EXT-X-MAP init segment fetcher & cache
│   │   │   │   ├── fetcher.rs         # Bounded streaming segment downloader
│   │   │   │   ├── mux.rs             # Secure FFmpeg video + external audio muxing
│   │   │   │   └── tests.rs
│   │   │   ├── http_dl.rs             # Resumable HTTP Range downloader with bounded restarts
│   │   │   ├── magnet_dl.rs           # Permanent librqbit P2P magnet downloader
│   │   │   ├── manager.rs             # 1x-4x Tokio queue, priorities, startup auto-resume
│   │   │   ├── persist.rs             # Bounded retry helper for SQLite/I/O persistence writes
│   │   │   ├── quota.rs               # TTL-cached DirUsageTracker & disk quota guard
│   │   │   ├── store.rs               # SQLite WAL job/settings/HLS-checkpoint persistence
│   │   │   ├── throttle.rs            # Signal-aware token-bucket bandwidth limiter
│   │   │   ├── tools.rs               # ffmpeg & yt-dlp binary detector
│   │   │   └── types.rs
│   │   └── tests/
│   │       └── downloads_tests.rs
│   └── streambert-library/            # Library 2.0 (schema v5), importers & OAuth 2.0 PKCE sync
│       ├── Cargo.toml
│       ├── src/
│       │   ├── lib.rs
│       │   ├── error.rs
│       │   ├── importers.rs           # IMDb CSV, Letterboxd CSV & MAL XML parsers
│       │   ├── oauth/                 # Modular loopback OAuth 2.0 PKCE + AniList & Trakt sync
│       │   │   ├── mod.rs
│       │   │   ├── loopback.rs
│       │   │   ├── token.rs           # Refresh rotation & needs_reauth classification
│       │   │   ├── sync.rs
│       │   │   └── scrobble.rs        # Offline scrobble queue + AniList/Trakt flushes
│       │   ├── stats.rs               # Watch stats & chronological airing calendar
│       │   ├── store.rs               # SQLite WAL entries, collections & scrobble state (schema v5)
│       │   └── types.rs
│       └── tests/
│           └── library_tests.rs
├── apps/
│   └── desktop/
│       ├── package.json
│       ├── src/
│       │   ├── App.tsx                # Floating header shell, shortcuts, ErrorBoundary, downloads monitor
│       │   ├── main.tsx
│       │   ├── components/
│       │   │   ├── ErrorBoundary.tsx  # Scoped recovery boundaries + diagnostic export
│       │   │   ├── VideoPlayerModal.tsx
│       │   │   ├── player/            # Decomposed player hooks, HUD & subtitle controls
│       │   │   ├── StreamSourceModal.tsx
│       │   │   ├── BatchDownloadModal.tsx
│       │   │   ├── ActiveDownloadsCloseDialog.tsx
│       │   │   ├── NotificationToasts.tsx
│       │   │   ├── PersonFilmographyModal.tsx
│       │   │   ├── ExpandableText.tsx
│       │   │   ├── ShortcutsModal.tsx
│       │   │   ├── TrailerModal.tsx
│       │   │   ├── MediaCard.tsx
│       │   │   ├── SearchModal.tsx
│       │   │   ├── TokenSetupModal.tsx
│       │   │   └── ui/                # Radix UI primitives
│       │   ├── pages/
│       │   │   ├── HomePage.tsx
│       │   │   ├── ExplorePage.tsx
│       │   │   ├── LibraryPage.tsx
│       │   │   ├── DownloadsPage.tsx
│       │   │   ├── DetailPage.tsx
│       │   │   ├── SettingsPage.tsx
│       │   │   └── settings/          # General, Network/DoH, Player/Addons, Privacy, Backup, About
│       │   ├── lib/
│       │   │   ├── ipc.ts             # Thin Tauri IPC bridge (lazy demo fallback)
│       │   │   ├── runtimeEnv.ts
│       │   │   ├── demo/              # Lazily loaded Demo Mode & liveProxy runtime
│       │   │   ├── downloadBlob.ts    # Shared deferred blob-URL download helper
│       │   │   ├── notifications.ts
│       │   │   ├── useDownloadsMonitor.ts
│       │   │   ├── downloadMetrics.ts
│       │   │   ├── listFilters.ts
│       │   │   ├── textFormat.ts
│       │   │   ├── playerPrefs.ts
│       │   │   ├── updater.ts
│       │   │   ├── useAppUpdater.ts
│       │   │   ├── useGlobalShortcuts.ts
│       │   │   ├── gamepad.ts
│       │   │   ├── discord.ts
│       │   │   ├── skipSafety.ts
│       │   │   ├── subtitles.ts
│       │   │   └── releaseCountdown.ts
│       │   ├── types/                 # Catalog, player, download, library, privacy, backup DTOs
│       │   └── styles/                # Tailwind CSS & cinema theme tokens
│       └── src-tauri/
│           ├── Cargo.toml
│           ├── tauri.conf.json        # Single authoritative updater pubkey + strict CSP
│           ├── capabilities/          # Least-privilege Tauri v2 capability permissions
│           ├── windows/               # NSIS post-uninstall data preservation hook
│           ├── src/
│           │   ├── lib.rs             # Tauri v2 setup, push events, close guard, shutdown & commands
│           │   ├── main.rs
│           │   ├── commands.rs        # 93 IPC commands + input/path bounds + error redaction
│           │   ├── logging.rs         # Rotating secret-redacting tracing logs, export & IPC sanitizer
│           │   └── state/             # Modular AppState (mod, catalog, media, downloads, library, oauth, backup, tests)
│           └── tests/                 # Desktop backend integration & IPC command parity tests
├── .github/workflows/                 # SHA-pinned cross-platform CI & release packaging
├── scripts/
│   ├── capture-screenshots.mjs        # Automated 7-view Playwright screenshot CLI + read-only proxies
│   ├── capture-screenshots.test.mjs   # Screenshot proxy read-only guard tests
│   ├── audit-rust.mjs                 # Shared cargo-audit ignores + Linux build-graph assertion
│   ├── audit-rust.test.mjs            # Audit wrapper/config regression tests
│   ├── rustsec-ignores.json           # Single source of ignored RUSTSEC IDs, rationales & graph checks
│   ├── verify-licenses.mjs            # SPDX license gate + third-party notices generator
│   ├── verify-licenses.test.mjs       # License gate/notices regression tests
│   ├── verify-updater-pubkey.mjs      # Release parity check: config pubkey vs repo var/signing key
│   ├── verify-updater-pubkey.test.mjs # Updater pubkey verifier regression tests
│   ├── verify-version-parity.mjs      # Shared manifest/README/tag version-parity gate
│   └── verify-version-parity.test.mjs # Version-parity script regression tests
└── docs/
    ├── screenshots/                   # Generated README PNGs
    └── superpowers/                   # Architecture spec and archived historical implementation plans
```

---

## Security, Privacy & Reliability Architecture

- **Strict Tauri CSP & WebView2 Hardening:** Enforces a strict Content Security Policy in `apps/desktop/src-tauri/tauri.conf.json` (`object-src 'none'`, `base-uri 'self'`, `form-action 'self'`, explicit TMDB/AniList/YouTube/GitHub image hosts without wildcard `https:`, and `127.0.0.1:*` loopback allowances without `http://localhost:*`) while keeping Microsoft SmartScreen enabled in `additionalBrowserArgs` and gating dev CORS origins (`:1420`/`:4173`) behind `cfg!(debug_assertions)`.
- **Signed In-App Auto-Updates:** Integrates `tauri-plugin-updater` and `tauri-plugin-process` with an embedded Minisign public key in `tauri.conf.json` (the single authoritative source; no compile-time env override), HTTPS GitHub Releases `latest.json` endpoint, passive Windows install mode, and scoped capabilities (`updater:default`, `process:allow-restart`) so users can update and relaunch in place without uninstalling. Release preflight and build jobs verify repo-variable and signing-key identity parity via `scripts/verify-updater-pubkey.mjs`.
- **SSRF, Redirect & Tracker URL Protection:** Production HTTP clients (`StremioClient`, `SubtitleSearchClient`, `DownloadManager`, OAuth/sync, and `DohResolver`) enforce `streambert_core::url_guard` (`UrlPolicy::PublicOnly`), blocking loopback, private/RFC 1918, link-local (`169.254.0.0/16`), metadata, and userinfo URLs across initial requests and redirects. `validate_tracker_url` and `PrivacyFilter` also normalize WHATWG non-special `udp://` hosts and strip unsafe or blocked `tr`/`ws`/`xs`/`as` and `x.pe` magnet parameters across Stremio streams, P2P streaming, and magnet downloads.
- **IPC & Local Media Boundaries:** `apps/desktop/src-tauri/src/commands.rs` validates string/batch/import/backup/skip/subtitle bounds, rejects null bytes, non-finite numbers, and out-of-range IDs/season/episode/IMDb coordinates, redacts sensitive tokens via `sanitize_ipc_error` in `logging.rs` (shared with OAuth completion events), and offloads synchronous SQLite, OS keyring, Discord IPC, and external player work onto `tokio::task::spawn_blocking`. `register_local_media` canonicalizes paths and rejects relative/`..` traversal, internal `app_data_dir` files, and OS system directories. Diagnostic log exports use unique names and a strict 2 MiB byte cap with UTF-8-safe line truncation.
- **Backup & Restore Integrity:** Settings exposes Backup & Restore (`export_app_backup`, `preview_app_backup`, `restore_app_backup`, `list_local_backups`, `restore_local_backup`, `preview_local_backup`, `delete_local_backup`) using checksummed v2 JSON envelopes (canonical sorted-key SHA-256 verified, excluding secrets/tokens), Merge vs Full Replace preview, automatic pre-restore safety JSON + SQLite `VACUUM INTO` backups under `data_dir/backups`, optional scheduled automatic local backups with retention pruning, and restore-time validation that rejects malformed `auto_backup_settings`, fails and rolls back when the saved `download_dir` is unavailable, and reports `(rollback incomplete: ...)` instead of claiming clean rollback when any rollback step fails. Demo Mode mirrors the v2 envelope, checksum, and restore behavior.
- **Frontend Resilience & Code Splitting:** `apps/desktop/vite.config.ts` splits vendor chunks (`react-vendor`, `radix-ui`, `lucide`, `hls`), `App.tsx` lazy-loads secondary pages via `React.lazy`, `VideoPlayerModal` dynamically imports `hls.js` only for HLS streams, Demo Mode lives in a lazily imported `lib/demo/` bundle never initialized in Tauri production runs, and `ErrorBoundary` isolates root, route, and player crashes with diagnostic log export. Stale async responses are sequence-guarded across new-episode alerts, Continue Watching, Detail status changes, Library row updates, and Downloads settings; dirty DoH/Discord settings drafts survive background refreshes; blob downloads use a shared deferred-revocation helper.
- **Hardened Loopback Media & FFmpeg:** `LocalMediaServer` validates `Host` and explicit CORS origins, removes `.m3u8` from local registration, keeps HTTP/1.1 connections alive cleanly, probes hardware H.264 encoders at runtime with automatic `libx264` startup fallback, streams paused/backpressured remux and range responses without artificial 30s write timeouts, detects peer FIN behind buffered/pipelined bytes via read-close readiness, and bounds concurrent connections/FFmpeg workers (terminating active children on `shutdown()`). Remux FFmpeg startup/shutdown waits are bounded with kill-and-reap on timeout; `MagnetStreamer` session directories hold an exclusive `.session.lock` so stale cleanup never deletes a live session; WebVTT parsing handles whitespace separators, NOTE/STYLE-prefixed cue identifiers, and `<br>` line breaks; Stremio detects HLS only from the URL path extension and accepts case-insensitive HTTP(S) logo schemes. `ensure_ffmpeg` verifies `Content-Length`, PE header, and pinned SHA-256 (`FFMPEG_STATIC_WIN64_SHA256`), enforces Unix `0o755` execute permissions, and restricts `-protocol_whitelist` (`file,pipe` local, loopback `http,tcp,pipe` remote) and `-format_whitelist`.
- **Keychain, DPAPI & Memory Hygiene:** User tokens (TMDB, AniList, Trakt) live in OS credential storage via `SecretStore`. When the OS keychain is unavailable, `FileSecretStore` encrypts secrets with AES-256-GCM, wraps the `.key` file on Windows with user-scoped Windows DPAPI (`dpapi:v1:`), and on non-Windows platforms stores the base64 key in a sibling `.key` file enforced to `0o600` permissions on read and write (this file-permission guard is the only protection there — treat the whole data directory, including `.secrets.json.key`, as sensitive and do not place it in synced or untrusted storage). It surfaces the active backend status in Settings, and zeroizes secrets and encoded key buffers on drop/rotate/delete. `FallbackSecretStore::delete`, `set`, and migration cleanup propagate store deletion errors instead of reporting success while a copy may remain.
- **Structured Observability & Data Integrity:** All four core Rust crates emit structured `tracing` events into rotating, secret-redacting log files exportable from Settings. All SQLite stores use `Arc<Mutex<Connection>>` + WAL mode with `PRAGMA busy_timeout = 5000` and `PRAGMA synchronous = NORMAL`; `DownloadManager` uses a TTL-cached atomic `DirUsageTracker` with per-task HLS quota reservations, enforces HTTP EOF completeness, `ETag`/`Last-Modified`/`If-Range` resume, bounded restart/short-EOF retry backoff, canonical extension allowlist preservation, symlink/junction-resolved `download_dir` validation, `#EXT-X-MAP`/`#EXT-X-BYTERANGE` with 206 `Content-Range` checks, playlist-identity HLS checkpoints, `.twbak`-backed finalize replacement, bounded SQLite/I/O persistence retries, and P2P fastresume; `AppState::shutdown()` drains downloads, torrents, media server, OAuth listeners, background scrobble/OAuth tasks, auto-backup ticker, and Discord RPC on exit.
- **No Piracy Scrapers or Telemetry:** Streambert-RS collects zero analytics/telemetry and intentionally excludes piracy scrapers or unlicensed torrent indexers.

## Troubleshooting & Known Limitations

- **Cross-Platform Verification Scope:** CI compiles and tests Windows, macOS, and Linux targets, while local end-to-end desktop runtime verification was executed on Windows; macOS and Linux runtime behavior has not been executed locally on a macOS/Linux host.
- **Installer Code Signing:** Release installers include `SHA256SUMS.txt` integrity checksums and Minisign updater `.sig` + `latest.json` verification when `TAURI_SIGNING_PRIVATE_KEY` is set (required for `v*` tag releases, optional only for non-tag manual dispatch), while Windows Authenticode and Apple Developer signing/notarization require OS vendor certificates; unsigned installers may trigger OS SmartScreen or Gatekeeper prompts.
- **DoH & Privacy Scope:** Rust backend HTTP clients (TMDB, AniList, Stremio addons, OpenSubtitles, HTTP/HLS downloads, and OAuth sync) route through `DohResolver` when DoH is enabled (and Settings shows a live "DNS-over-HTTPS Scope" breakdown). Browser-rendered WebView2 requests (TMDB images, YouTube trailer embeds, direct HTML5/HLS playback) and `librqbit` BitTorrent P2P/DHT/tracker traffic use the host network stack and bypass `DohResolver` (P2P swarms also expose the host IP to peers/trackers).
- **In-App Demo Mode:** If you do not have a TMDB token yet, click **Preview demo catalog** inside the setup modal (or open `?demo=1` in Vite preview) to explore offline sample data.

---

## Credits & Attribution

Streambert-RS builds directly on the design heritage and ideas of the Streambert community, licensed under the GNU General Public License v3.0 only (`GPL-3.0-only`):

- [**`truelockmc/streambert`**](https://github.com/truelockmc/streambert) — Original Streambert desktop hub concept and design.
- [**`Vhierly/streambert`**](https://github.com/Vhierly/streambert) — Streambert v3.0 fork inspiration for Anti-ISP DoH, Explore filters, Smart Search, AniList season mapping, and desktop UX.
