<div align="center">

# Streambert-RS

**Cross-platform Cinema, Series & Anime Desktop Hub** — rebuilt in Rust with Tauri v2 and React TypeScript. Zero ads, zero tracking, zero telemetry.

![Version](https://img.shields.io/badge/Version-1.0.0-c8a96e)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-orange?logo=rust)
![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri)
![React + TypeScript](https://img.shields.io/badge/React-18%20%2B%20TypeScript-61DAFB?logo=react)
![License: GPL-3.0-only](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)

[Download](#download--install) · [Features](#highlights) · [Build from source](#build-from-source) · [Architecture](#architecture) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

</div>

---

## Overview

Streambert-RS is a desktop hub for discovering, organizing, streaming, and downloading movies, TV series, and anime. It pairs a modular Rust workspace (`streambert-core`, `streambert-media`, `streambert-downloads`, `streambert-library`) with a Tauri v2 + React 18 TypeScript desktop shell (`apps/desktop`).

Credentials stay in your OS keychain (with a DPAPI/AES-256-GCM fallback), catalog and addon traffic can optionally route through an RFC 8484 DNS-over-HTTPS resolver, updates verify Ed25519 signatures against GitHub Releases, and every view supports an offline Demo Mode (`?demo=1`).

## Highlights

- **Discover & Search** — TMDB and AniList catalogs, Explore filters, Smart Search (`Ctrl+F`), trending and airing calendars.
- **Library 2.0 & Sync** — Five watch statuses, custom collections, watch stats, IMDb/Letterboxd/MyAnimeList importers, and OAuth 2.0 PKCE two-way sync for AniList and Trakt.tv with an offline scrobble queue.
- **Streaming & Playback** — Keep-alive loopback HTTP 206 media server, `librqbit` P2P magnet streaming, FFmpeg remuxing with hardware H.264 probing, `hls.js` player, SkipDB/AniSkip/TheIntroDB skip markers, OpenSubtitles v3 and embedded MKV WebVTT subtitles, and MPV/VLC external playback.
- **Offline Downloads** — Concurrent `1x`–`4x` HTTP, HLS (parallel segments + audio muxing), and P2P magnet download queue with pause/resume/retry, bandwidth throttling, crash-safe checkpoints, disk quotas, and batch season downloads.
- **Privacy by Design** — Request-level ad/tracker filter with block counter, optional RFC 8484 DoH, SSRF/tracker URL guard, strict Tauri CSP, rotating secret-redacted logs, and no analytics of any kind.
- **Desktop Comforts** — Picture-in-Picture, always-on-top mini mode, gamepad navigation, Discord Rich Presence, checksummed v2 Backup & Restore, and signed in-app auto-updates.

## Screenshots

All screenshots are captured automatically from the built desktop UI by `scripts/capture-screenshots.mjs` (live TMDB data with `TMDB_READ_TOKEN`, or offline Demo Mode).

| Home & Daily Trending | Explore & Anime Discovery |
| :---: | :---: |
| ![Home & Daily Trending](docs/screenshots/home.png) | ![Explore & Anime Discovery](docs/screenshots/explore.png) |
| **Smart Search (`Ctrl+F`)** | **Media Detail, AniList Seasons & Episodes** |
| ![Smart Search](docs/screenshots/search.png) | ![Media Detail](docs/screenshots/detail.png) |
| **Library 2.0, Collections, Calendar & Cloud Sync** | **Offline Download Manager** |
| ![Library 2.0](docs/screenshots/library.png) | ![Offline Download Manager](docs/screenshots/downloads.png) |
| **Settings & Live Anti-ISP DoH Probe** | |
| ![Settings & DoH Probe](docs/screenshots/settings-doh.png) | |

---

## Download & Install

Prebuilt installers are published on the [GitHub Releases](https://github.com/Vhierly/Streambert-RS/releases) page.

| Platform | Architecture | Installer assets |
| :--- | :--- | :--- |
| **Windows** | x64 | `.exe` (NSIS setup), `.msi` (WiX) |
| **macOS** | Apple Silicon (`arm64`) only | `.dmg` (macOS 11.0+) |
| **Linux** | x64 | `.AppImage`, `.deb` |

Each release also publishes `SHA256SUMS.txt`, `latest.json` for in-app updates, signed updater artifacts (`.sig`), and `THIRD_PARTY_NOTICES.md`. Verify downloads with:

```bash
sha256sum -c SHA256SUMS.txt
```

> **Installer signing:** In-app update artifacts are signed and verified (Minisign/Ed25519). OS installers themselves are unsigned — Windows Authenticode and Apple notarization require vendor certificates — so SmartScreen or Gatekeeper may prompt on first launch.

### Requirements & first launch

- **TMDB Read Access Token** for the live catalog. The first-run setup wizard guides you through entering it; credentials are stored in your OS credential store (Windows Credential Manager, macOS Keychain, or Secret Service on Linux), with an AES-256-GCM file fallback when no keychain is available.
- **No token?** Click **Preview demo catalog**, or run the frontend preview and open `?demo=1`, to explore offline sample data.
- **FFmpeg** is required for remuxing, HLS audio muxing, and some downloads. On Windows, Streambert downloads a SHA-256-verified static `ffmpeg.exe` into app data `bin/` automatically when none is found. On macOS and Linux, install `ffmpeg` yourself on `PATH` or place it at `<app_data_dir>/bin/ffmpeg`.
- **macOS / Linux runtime** is covered by CI builds and tests, while local end-to-end runtime verification is tracked on Windows. See [Known limitations](#known-limitations).

### Upgrading from v0.6.6

- **SQLite migrations run automatically in place on first launch.** `streambert-core` upgrades to schema v2 (indexed `watch_progress`); `streambert-library` upgrades through schema v5 (v4 adds media-kind-qualified canonical IDs, v5 hashes manual-title IDs and migrates legacy custom slugs); `streambert-downloads` keeps its `download_jobs`/`download_settings` tables and HLS checkpoint columns idempotently. Back up your data directory first.
- **Backup & Restore:** App-level backups write checksummed v2 envelopes (canonical sorted-key SHA-256) and still read v1 envelopes; v2 envelopes without a valid `sha256` are rejected. Core scheduled local backups keep the v1 envelope.
- **No credential reset:** Existing keychain entries and fallback secrets remain readable; on non-Windows systems the fallback key file is tightened to `0o600` on read/write.
- Restoring a v0.6.6 library backup into v1.0.0 canonicalizes legacy entry IDs and collection links automatically.

---

## Build from Source

### Prerequisites

- **Rust `1.95+`** — `rust-toolchain.toml` pins `1.95.0` (with `clippy` and `rustfmt`); local commands below use `cargo +1.95.0`.
  - **Windows:** Visual Studio 2022 Build Tools with the C++/MSVC toolchain (`vcvars64.bat`). Native dependencies (`aws-lc-sys`, `libsqlite3-sys`) need `cl.exe` on `PATH`.
  - **Linux:** Tauri v2 system dependencies (WebKitGTK and related dev packages) plus `patchelf`/AppImage tooling for bundle builds.
  - **macOS:** Xcode Command Line Tools (Apple Silicon target for v1.0.0 builds).
- **Node.js `24+`** and `npm` (enforced by `engines.node` in `apps/desktop/package.json`).
- **FFmpeg** for manual runtime testing on macOS/Linux (Windows auto-downloads it as noted above).

### Fresh-clone build order

> **Important:** build `apps/desktop/dist` **before** any `cargo build` or `cargo test -p streambert-desktop`; `tauri::generate_context!()` embeds the frontend bundle at compile time.

```bash
# 1. Frontend dependencies and bundle (must come first)
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build

# 2. Rust workspace (core crates + Tauri v2 desktop backend)
cargo +1.95.0 build --workspace --locked

# 3. Standalone release executable (embeds the built frontend, no Vite server)
cargo +1.95.0 build --release -p streambert-desktop --features custom-protocol --locked

# 4. Official installers (NSIS .exe and WiX .msi on Windows under target/release/bundle/)
npm --prefix apps/desktop run tauri -- build -- --locked
```

Run in development:

```bash
npm --prefix apps/desktop run dev          # Vite dev server on :1420
cargo +1.95.0 run -p streambert-desktop    # in another shell
```

Preview the frontend in offline Demo Mode (no TMDB token needed):

```bash
npm --prefix apps/desktop run preview -- --port 4173
# open http://localhost:4173/?demo=1
```

### Verification commands

```bash
# Frontend
npm --prefix apps/desktop run typecheck
npm --prefix apps/desktop run test
npm --prefix apps/desktop run build

# Rust formatting, lints, custom-protocol check, and tests
cargo +1.95.0 fmt --all -- --check
cargo +1.95.0 clippy --workspace --all-targets --locked -- -D warnings
cargo +1.95.0 check -p streambert-desktop --features custom-protocol --locked
cargo +1.95.0 test --workspace --locked

# Release scripts, parity, and audits
node --check scripts/capture-screenshots.mjs
node --check scripts/verify-updater-pubkey.mjs
node --check scripts/verify-version-parity.mjs
node --check scripts/verify-licenses.mjs
node --check scripts/audit-rust.mjs
node --test scripts/verify-updater-pubkey.test.mjs scripts/verify-version-parity.test.mjs scripts/capture-screenshots.test.mjs scripts/verify-licenses.test.mjs scripts/audit-rust.test.mjs
node scripts/verify-version-parity.mjs
node scripts/verify-updater-pubkey.mjs
node scripts/verify-licenses.mjs
node scripts/audit-rust.mjs --check-graph-only
```

Several integration tests bind ephemeral `127.0.0.1` `wiremock` servers and need local loopback TCP access. Full contributor setup, conventions, and PR expectations are in [CONTRIBUTING.md](CONTRIBUTING.md).

---

## Architecture

Streambert-RS is a Cargo workspace with four library crates and one Tauri desktop application:

| Component | Responsibility |
| :--- | :--- |
| [`crates/streambert-core`](crates/streambert-core) | SQLite WAL storage and backups, OS keychain `SecretStore` + encrypted fallback, RFC 8484 DoH resolver, SSRF/tracker `url_guard`, Discover/Smart Search, TMDB and AniList clients, Discord IPC, privacy filter. |
| [`crates/streambert-media`](crates/streambert-media) | Loopback HTTP 206 Range media server, `librqbit` P2P streaming, FFmpeg remuxing and hardware encoding probes, Stremio Addon v1 client, OpenSubtitles v3 and embedded VTT subtitles, intro/outro skip, external player launcher. |
| [`crates/streambert-downloads`](crates/streambert-downloads) | Concurrent HTTP/HLS/magnet download queue, resumable Range transfers, bandwidth throttling, quota tracking, playlist-identity checkpoints, SQLite job persistence. |
| [`crates/streambert-library`](crates/streambert-library) | Library 2.0 store (schema v5), collections, watch stats and airing calendar, IMDb/Letterboxd/MyAnimeList importers, OAuth 2.0 PKCE sync for AniList and Trakt.tv, offline scrobble queue. |
| [`apps/desktop`](apps/desktop) | Tauri v2 backend (thin, boundary-validated IPC bridge, logging, backup, app state) and React 18 + TypeScript UI. |

```text
streambert-rs/
├── Cargo.toml / Cargo.lock            # Workspace + locked dependency graph
├── rust-toolchain.toml                # Pinned Rust 1.95.0
├── crates/
│   ├── streambert-core/               # Catalog, storage, secrets, DoH, privacy, Discord
│   ├── streambert-media/              # Streaming, P2P, FFmpeg, subtitles, intro skip
│   ├── streambert-downloads/          # HTTP / HLS / magnet download manager
│   └── streambert-library/            # Library 2.0, importers, OAuth sync & scrobble
├── apps/desktop/
│   ├── src/                           # React + TypeScript UI (pages, components, lib, demo)
│   └── src-tauri/                     # Tauri v2 Rust backend, IPC commands, capabilities
├── scripts/                           # Release checks, license/audit wrappers, screenshot CLI
├── docs/
│   ├── screenshots/                   # README captures
│   └── superpowers/specs/             # Architecture specification
└── .github/workflows/                 # CI, CodeQL, signed release pipeline
```

<details>
<summary><strong>Detailed source layout</strong></summary>

```text
crates/streambert-core/src/
├── lib.rs            discord_rpc.rs   error.rs       privacy.rs
├── storage.rs        secrets.rs       url_guard.rs   discover.rs
├── doh/              # resolver.rs, wire.rs
└── catalog/          # tmdb.rs, anilist.rs

crates/streambert-media/src/
├── lib.rs            error.rs         external.rs    ffmpeg.rs
├── progress.rs       skip.rs          stremio.rs     subtitles.rs
├── torrent.rs
└── server/           # mod.rs, registry.rs, transport.rs, remux.rs

crates/streambert-downloads/src/
├── lib.rs            error.rs         http_dl.rs     magnet_dl.rs
├── manager.rs        persist.rs       quota.rs       store.rs
├── throttle.rs       tools.rs         types.rs
└── hls/              # playlist, init_map, fetcher, mux

crates/streambert-library/src/
├── lib.rs            error.rs         importers.rs   stats.rs
├── store.rs          types.rs
└── oauth/            # loopback.rs, token.rs, sync.rs, scrobble.rs

apps/desktop/src/
├── App.tsx           main.tsx         styles/        types/
├── components/       # Player, UI primitives, modals, toasts, ErrorBoundary
├── pages/            # Home, Explore, Library, Downloads, Detail, Settings
└── lib/              # ipc.ts, runtimeEnv, demo/, updater, gamepad, discord, subtitles

apps/desktop/src-tauri/src/
├── lib.rs            main.rs          commands.rs    logging.rs
└── state/            # catalog, media, downloads, library, oauth, backup
```

</details>

The full architecture specification lives in [`docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`](docs/superpowers/specs/2026-12-06-streambert-rust-spec.md). Historical 2026-12-06 TDD plans are archived under [`docs/superpowers/archive/plans/`](docs/superpowers/archive/plans/).

---

## Privacy, Security & Reliability

- **No ads, no telemetry, no piracy scrapers.** Streambert collects zero analytics and intentionally excludes hardcoded pirate sources, unlicensed torrent indexers, and third-party piracy embed lists.
- **Strict Tauri CSP & WebView2 hardening** in `apps/desktop/src-tauri/tauri.conf.json`, with `object-src 'none'`, explicit remote hosts, no wildcard `https:`, loopback-only media allowances, and least-privilege capabilities.
- **SSRF & tracker URL protection** through the shared `streambert_core::url_guard` (`UrlPolicy::PublicOnly`) across catalog, subtitle, download, OAuth, and DoH clients, plus tracker URL validation and magnet parameter stripping.
- **Signed auto-updates** via `tauri-plugin-updater`: update signatures verify against the single Ed25519 public key embedded in `tauri.conf.json`; release preflight checks the signing key and repo variable parity.
- **Secret hygiene:** tokens never appear in `Debug`/error output, IPC errors are redacted, logs rotate and redact, and fallback stores zeroize key material on drop/rotate/delete.
- **Validated IPC & backups:** every Tauri command validates inputs at the boundary; app backups use checksummed v2 envelopes with validated restore, rollback on failure, and pre-restore safety copies.
- **Hardened local playback:** loopback server with Host/CORS checks, bounded FFmpeg workers with kill-and-reap on shutdown, `.session.lock` protection for live P2P sessions, and path/packet guards around remuxing and streaming.

Report vulnerabilities privately — see [SECURITY.md](SECURITY.md). Usage guardrails, installer-signing scope, DoH scope, and platform caveats are covered under [Known limitations](#known-limitations).

### What's New in v1.0.0

- **Core, Catalog & Secrets Reliability:** AniList cache failures are best-effort while transport errors retry with bounded backoff; sequel-batch frontiers and partial-expansion TTL carry forward; TMDB episode-group IDs are validated before URL/cache-key use; `FallbackSecretStore` propagates delete failures (with per-key override markers so stale primary values cannot shadow newer fallback writes); non-Windows key files enforce `0o600` and zeroize encoded key buffers. `zbus` was bumped for `RUSTSEC-2026-0752`.
- **Library 2.0 & Sync Integrity:** Canonical IDs carry media kind (schema v4) and hashed manual-title IDs (schema v5); legacy v0.6.6 backups are canonicalized on restore. Trakt sync paginates all watched/watchlist/rating pages with `extended=progress` and keeps watched shows `Completed`; AniList account names survive 401 refresh retries; ratings clear/coalesce correctly; imports preserve existing ratings/genres.
- **Downloads, Media & Playback Hardening:** HLS byte-range/Content-Range checks, playlist-identity checkpoints, `.twbak` finalize rollback, quota snapshot race safety, bounded persistence retries, verdict-safe resume/retry rollback, symlink/junction-resolved download directories; P2P session locks after initialization, bounded torrent streams, executable-bit-gated Unix player reaping, bounded FFmpeg waits, VTT NOTE/STYLE/`<br>` handling, and player Up Next/subtitle/fullscreen/shortcut/hydration fixes.
- **Desktop, Frontend & IPC:** Stale-response guards, serialized library episode increments and scrobble writes, busy-locked downloads settings, validated backup previews, v2 Demo backup parity, accessibility and duplicate-submit fixes; machine-checked Rust/TypeScript IPC argument contracts.
- **Release & Supply-Chain Gates:** Rust `1.95.0` and Node 24 pinned, `--locked` Cargo builds, SPDX license allowlist and RustSec graph audits, README/tag/manifest version parity, tag-release updater-pubkey enforcement, protected `release` environment for publishing, and 3-OS CI/CodeQL gates.

Full history and per-PR details are in [CHANGELOG.md](CHANGELOG.md).

---

## Known Limitations

- **Platform runtime coverage:** CI builds and tests on Windows, macOS, and Linux; day-to-day manual runtime verification is performed on Windows. macOS and Linux runtime behavior is not verified locally on those hosts.
- **macOS arm64 only:** v1.0.0 ships Apple Silicon (`arm64`) builds only. Intel Macs and Rosetta are not supported by the release artifacts.
- **Unsigned installers:** OS installers are unsigned (SmartScreen/Gatekeeper prompts possible), while updater artifacts are signed and verified.
- **DoH scope:** Rust backend clients (TMDB, AniList, Stremio addons, OpenSubtitles, HTTP/HLS downloads, OAuth sync) honor DoH. WebView-rendered requests (images, YouTube trailers, direct HTML5/HLS playback) and `librqbit` P2P/DHT/tracker traffic use the host network stack and bypass DoH; P2P swarms expose the host IP to peers/trackers.
- **FFmpeg on macOS/Linux:** automatic verified download is Windows-only; install FFmpeg yourself elsewhere.
- **Demo Mode:** offline sample catalog only; not connected to live metadata, playback sources, or sync accounts.

---

## Community & Contributing

- **Contributions:** [CONTRIBUTING.md](CONTRIBUTING.md) covers setup, verification commands, coding standards, and the PR checklist.
- **Code of Conduct:** [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) (Contributor Covenant 2.1).
- **Security policy:** [SECURITY.md](SECURITY.md) — report vulnerabilities privately through GitHub Security Advisories; do not open public issues for security reports.
- **Questions & bugs:** open a [GitHub issue](https://github.com/Vhierly/Streambert-RS/issues); use the PR template for changes and include the verification commands you ran.

## License

Streambert-RS is licensed under the **GNU General Public License v3.0 only (GPL-3.0-only)**. See [LICENSE](LICENSE) for the full text. Third-party dependency licenses are audited in CI and published as `THIRD_PARTY_NOTICES.md` with each release.

## Credits & Attribution

Streambert-RS builds on the design heritage and ideas of the Streambert community:

- [**`truelockmc/streambert`**](https://github.com/truelockmc/streambert) — Original Streambert desktop hub concept and design.
- [**`Vhierly/streambert`**](https://github.com/Vhierly/streambert) — Streambert v3.0 fork inspiration for Anti-ISP DoH, Explore filters, Smart Search, AniList season mapping, and desktop UX.
