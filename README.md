<div align="center">

# Streambert-RS

**Cross-platform Cinema, Series & Anime Desktop Hub rewritten in Rust with Tauri v2 + React TypeScript — Zero Ads, Zero Tracking**

![Rust](https://img.shields.io/badge/Rust-1.89%2B-orange?logo=rust)
![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri)
![React + TypeScript](https://img.shields.io/badge/React-18%20%2B%20TypeScript-61DAFB?logo=react)
![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)

</div>

---

## Overview & Roadmap

Streambert-RS re-architects the Streambert desktop catalog hub onto a native Rust core (`streambert-core`) and a Tauri v2 + React TypeScript desktop shell (`apps/desktop`). Credentials stay in your operating system keychain, metadata requests optionally route through an RFC 8484 DNS-over-HTTPS resolver, updates verify Minisign signatures directly against GitHub Releases, and every view supports an offline Demo Mode (`?demo=1`).

See [CHANGELOG.md](CHANGELOG.md) for the full release history and tracked fixes.

| Plan | Scope | Status | Key Deliverables |
| :--- | :--- | :--- | :--- |
| **Plan 1** | Core Catalog & Privacy Engine (`crates/streambert-core`) | Implemented | SQLite WAL storage + scheduled backups, OS Keychain `SecretStore`, RFC 8484 DoH anti-ISP resolver, Explore/Discover query builder & Smart Search classifier, TMDB + AniList clients |
| **Plan 2** | Desktop Shell & Docs (`apps/desktop`, `scripts/`) | Implemented | Tauri v2 backend + React TypeScript UI for Home, Explore, Smart Search (`Ctrl+F`), Media Detail + AniList seasons + Episodes + Cast filmography, Settings with live DoH toggle + latency probe, and automated README screenshot tool |
| **Plan 3** | Streaming & Playback Pipeline (`crates/streambert-media`) | Implemented | Loopback HTTP 206 Range media server, `librqbit` P2P magnet streaming, automatic FFmpeg AAC & HEVC `hvc1` remuxing (`.mkv`, `.ts`, `.m2ts`, `.avi`), Stremio Addon v1 client & settings manager, OpenSubtitles v3 & progressive embedded MKV WebVTT subtitles, SkipDB + AniSkip + TheIntroDB intro/outro skip, New Episodes checker & release countdowns, external MPV/VLC launcher, Continue Watching home, Netflix-inspired Season/Episode UI, YouTube trailer modal, and cinema `hls.js` desktop video player |
| **Plan 4** | Offline Download Manager (`crates/streambert-downloads`) | Implemented | Concurrent `1x`–`4x` Tokio download queue, SQLite job persistence, HTTP Range resume, HLS `.m3u8` downloader, permanent `librqbit` P2P magnet downloads, disk quota guard, `ffmpeg`/`yt-dlp` detection, Downloads page, and batch season queue UI |
| **Plan 5** | Library 2.0 & Cloud Sync (`crates/streambert-library`) | Implemented | Five-status Library 2.0 shelf, custom collections, airing calendar, watch statistics, IMDb/Letterboxd CSV & MyAnimeList XML importers, and local loopback OAuth 2.0 PKCE sync for AniList & Trakt.tv |
| **Plan 6** | Privacy, Auto-Updates & Release | Implemented | Request-level ad/tracker filter & persistent block counter, Picture-in-Picture (PiP) & always-on-top mini mode, spatial gamepad navigation, native Discord Rich Presence IPC, checksummed v2 Backup & Restore, signed Tauri v2 GitHub Releases auto-updater, and cross-platform Windows/macOS/Linux GitHub Actions CI & Release packaging |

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

### Settings & Live Anti-ISP DoH Latency Probe
![Settings & Live Anti-ISP DoH Latency Probe](docs/screenshots/settings-doh.png)

---

## Getting Started & Fresh-Clone Build Order

### Prerequisites

- **Rust `1.89+`** (via `rustup`)
  - **Windows:** Visual Studio Build Tools with the C++ / MSVC (`vcvars64`) toolchain
- **Node.js `20+`** and `npm`
- **System WebView2** (built into Windows 11 and modern Windows 10; on Linux/macOS, standard Tauri v2 WebKit dependencies apply)

### Fresh-Clone Build Order

> **Important:** On a fresh clone, always build the frontend (`apps/desktop/dist`) **before** running `cargo build` or `cargo test -p streambert-desktop`, because `tauri::generate_context!()` embeds `apps/desktop/dist` at compile time.

```bash
# 1. Install desktop UI dependencies and build the frontend bundle first
cd apps/desktop
npm install
npm run build
cd ../..

# 2. Build the Rust workspace (core crate + Tauri v2 desktop backend)
cargo build --workspace

# 3. Build a standalone release executable (embeds apps/desktop/dist, no Vite server required)
cargo build --release -p streambert-desktop --features custom-protocol

# 4. Build official Windows installers (NSIS .exe Setup & WiX .msi in target/release/bundle/)
npm --prefix apps/desktop run tauri build
```

To launch the desktop app in Tauri dev mode:

```bash
npm --prefix apps/desktop run dev
# In another shell (from apps/desktop/src-tauri or workspace root):
cargo run -p streambert-desktop
```

Or preview the frontend standalone in offline Demo Mode without a TMDB token:

```bash
npm --prefix apps/desktop run preview -- --port 4173
# Open http://localhost:4173/?demo=1
```

### Running Tests & Verification

```bash
# Rust formatting & Clippy lints
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Rust workspace unit & integration tests (requires local loopback TCP for wiremock tests)
cargo test --workspace

# Verify desktop custom-protocol build
cargo check -p streambert-desktop --features custom-protocol

# Desktop React/TypeScript typecheck, unit tests, and production bundle
npm --prefix apps/desktop run typecheck
npm --prefix apps/desktop run test
npm --prefix apps/desktop run build
```

> **Note:** Several integration tests bind ephemeral `127.0.0.1` `wiremock` servers and require local loopback TCP access (not blocked by a restrictive sandbox).

---

## CI & Release Packaging

- **Continuous Integration (`.github/workflows/ci.yml`):** Runs `check-and-test` on `windows-latest`, `macos-latest`, and `ubuntu-22.04` (`npm ci`, `typecheck`, `test`, `build`, `node --check scripts/capture-screenshots.mjs`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo check -p streambert-desktop --features custom-protocol`, `cargo test --workspace`) with OS-isolated `Swatinem/rust-cache@v2` keys (`prefix-key: "v1-rust"`, `key: ${{ matrix.os }}`), plus a `security-audit` job running `npm --prefix apps/desktop audit --omit=dev --audit-level=high`, a non-blocking full `npm --prefix apps/desktop audit --audit-level=high`, and `taiki-e/install-action@cargo-audit` (`cargo-audit audit --ignore RUSTSEC-2026-0293`).
- **Dependency Audit Status:**
  - Both production (`npm --prefix apps/desktop audit --omit=dev`) and full (`npm --prefix apps/desktop audit`) npm dependency trees report `0` vulnerabilities after upgrading `vitest` to `^4.1.12`.
  - Rust workspace uses `rusqlite` `0.41` (`libsqlite3-sys >= 0.39.0`, SQLite `3.54+`), resolving `RUSTSEC-2026-0459`. `RUSTSEC-2026-0293` (`ringbuf 0.4.8` via `librqbit-utp 0.7.0`) is documented in `.github/workflows/ci.yml` as unreachable because `librqbit-utp` only instantiates `SharedRb<Heap<u8>>` (`needs_drop::<u8>() == false`). `RUSTSEC-2026-0543` (`chrono`) is an informational unmaintained warning.
- **Cross-Platform Release & Auto-Updates (`.github/workflows/release.yml`):** Builds Windows (`.exe` NSIS, `.msi` WiX), macOS (`arm64` `.app.tar.gz` + `.dmg`), and Linux (`.AppImage`, `.deb`) installers on tagged releases (`v*`), verifies non-empty outputs, checks for filename collisions, signs updater bundles with Minisign and generates `latest.json` when `TAURI_SIGNING_PRIVATE_KEY` is configured in repository Actions secrets (falling back to unsigned installers if unset), and publishes `SHA256SUMS.txt` alongside all release assets (`sha256sum -c SHA256SUMS.txt`).

---

## Automated Screenshot Generator (`scripts/capture-screenshots.mjs`)

`scripts/capture-screenshots.mjs` uses `playwright-core` with your locally installed Chrome, Chromium, or Edge binary (no Playwright browser downloads required) to launch an in-process static server against `apps/desktop/dist`, capture live TMDB screenshots when `TMDB_READ_TOKEN` is set (or fall back to offline Demo Mode `/?demo=1`), verify zero `pageerror` exceptions, and write all 5 PNGs to `docs/screenshots/`.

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
| `--help` | — | Print CLI usage and exit |
| `CHROME_PATH` | Auto-detected | Explicit path to a local Chrome, Chromium, or Edge binary |
| `TMDB_READ_TOKEN` | Unset | Optional TMDB Read Access Token kept strictly server-side inside the local proxy |

If `apps/desktop/dist/index.html` is missing (such as on a fresh clone) or `--build` is passed, the script builds `apps/desktop` automatically before starting capture.

---

## Project Architecture

```text
streambert-rs/
├── Cargo.toml                         # Rust workspace root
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
│   │   │   ├── privacy.rs             # Ad/tracker domain filter & atomic block counter
│   │   │   ├── storage.rs             # SQLite WAL storage + atomic backups/restore
│   │   │   ├── secrets.rs             # OS Keychain SecretStore + AES-256-GCM fallback & SecretString
│   │   │   ├── url_guard.rs           # Shared SSRF, IP-range, redirect & body-size guards
│   │   │   ├── discover.rs            # Explore filter builder & Smart Search classifier
│   │   │   ├── doh/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── resolver.rs        # RFC 8484 DoH anti-ISP resolver & latency probe
│   │   │   │   └── wire.rs            # DNS wire-format encoding/decoding
│   │   │   └── catalog/
│   │       ├── mod.rs
│   │       ├── tmdb.rs            # TMDB v3/v4 API client
│   │       └── anilist.rs         # AniList GraphQL season mapper
│   │   └── tests/                     # Core integration test suites
│   ├── streambert-media/              # Streaming, P2P, FFmpeg & subtitles crate
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── error.rs
│   │   │   ├── external.rs            # External MPV / VLC launcher
│   │   │   ├── ffmpeg.rs              # AAC audio & HEVC hvc1 progressive remuxer
│   │   │   ├── progress.rs            # Watch history & Continue Watching persistence
│   │   │   ├── server.rs              # Loopback HTTP 206 Range media server
│   │   │   ├── skip.rs                # SkipDB, AniSkip & TheIntroDB intro/outro skip client
│   │   │   ├── stremio.rs             # Stremio Addon v1 client
│   │   │   ├── subtitles.rs           # OpenSubtitles v3 & MKV VTT subtitle extractor
│   │   │   └── torrent.rs             # librqbit P2P magnet streaming manager
│   │   └── tests/
│   │       └── media_tests.rs
│   ├── streambert-downloads/          # Concurrent offline HTTP & HLS download manager
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── error.rs
│   │   │   ├── hls.rs                 # HLS master/media .m3u8 segment downloader
│   │   │   ├── http_dl.rs             # Resumable HTTP Range downloader
│   │   │   ├── manager.rs             # 1x-4x Tokio concurrent queue coordinator
│   │   │   ├── quota.rs               # Disk usage & quota guard
│   │   │   ├── store.rs               # SQLite WAL job & settings persistence
│   │   │   ├── tools.rs               # ffmpeg & yt-dlp binary detector
│   │   │   └── types.rs
│   │   └── tests/
│   │       └── downloads_tests.rs
│   └── streambert-library/            # Library 2.0, importers & OAuth 2.0 PKCE sync
│       ├── Cargo.toml
│       ├── src/
│       │   ├── lib.rs
│       │   ├── error.rs
│       │   ├── importers.rs           # IMDb CSV, Letterboxd CSV & MAL XML parsers
│       │   ├── oauth.rs               # Loopback OAuth 2.0 PKCE + AniList & Trakt sync
│       │   ├── stats.rs               # Watch stats & chronological airing calendar
│       │   ├── store.rs               # SQLite WAL entries, collections & sync state
│       │   └── types.rs
│       └── tests/
│           └── library_tests.rs
├── apps/
│   └── desktop/
│       ├── package.json
│       ├── src/
│       │   ├── App.tsx                # Floating header shell, Ctrl+F / Ctrl+E shortcuts, routing
│       │   ├── main.tsx
│       │   ├── components/            # MediaCard, SearchModal, TokenSetupModal, Radix UI primitives
│       │   ├── pages/                 # HomePage, ExplorePage, LibraryPage, DownloadsPage, DetailPage, SettingsPage
│       │   ├── lib/                   # Tauri IPC bridge, auto-updater, gamepad nav, live proxy & Demo Mode
│       │   ├── types/                 # Catalog TypeScript DTOs
│       │   └── styles/                # Tailwind CSS & cinema theme tokens
│       └── src-tauri/
│           ├── Cargo.toml
│           ├── tauri.conf.json
│           ├── capabilities/          # Least-privilege Tauri v2 capability permissions
│           ├── windows/               # NSIS post-uninstall data preservation hook
│           ├── src/                   # Tauri v2 entrypoints, AppState, IPC commands
│           └── tests/                 # Desktop backend state tests
├── .github/workflows/                 # Cross-platform CI & release packaging workflows
├── scripts/
│   └── capture-screenshots.mjs        # Automated Demo Mode Playwright screenshot CLI
└── docs/
    ├── screenshots/                   # Generated README PNGs
    └── superpowers/                   # Architecture specs and implementation plans
```

---

## Security, Privacy & Reliability Architecture

- **Strict Tauri CSP & WebView2 Hardening:** Enforces a strict Content Security Policy in `apps/desktop/src-tauri/tauri.conf.json` (`object-src 'none'`, `base-uri 'self'`, `form-action 'self'`, explicit TMDB/AniList/YouTube/GitHub image hosts without wildcard `https:`, and `127.0.0.1:*` loopback allowances without `http://localhost:*`) while keeping Microsoft SmartScreen enabled in `additionalBrowserArgs` and gating dev CORS origins (`:1420`/`:4173`) behind `cfg!(debug_assertions)`.
- **Signed In-App Auto-Updates:** Integrates `tauri-plugin-updater` and `tauri-plugin-process` with an embedded Minisign public key, HTTPS GitHub Releases `latest.json` endpoint, passive Windows install mode, and scoped capabilities (`updater:default`, `process:allow-restart`) so users can update and relaunch in place without uninstalling.
- **SSRF & Redirect Protection:** Production HTTP clients (`StremioClient`, `SubtitleSearchClient`, `DownloadManager`, OAuth/sync, and `DohResolver`) enforce `streambert_core::url_guard` (`UrlPolicy::PublicOnly`), blocking loopback, private/RFC 1918, link-local (`169.254.0.0/16`), metadata, and userinfo URLs across initial requests and redirects.
- **IPC & Local Media Boundaries:** `apps/desktop/src-tauri/src/commands.rs` validates string/batch/import/backup bounds, rejects null bytes and non-finite numbers, redacts sensitive tokens via `sanitize_ipc_error`, and offloads synchronous SQLite, OS keyring, Discord IPC, and external player work onto `tokio::task::spawn_blocking`. `register_local_media` canonicalizes paths and rejects relative/`..` traversal, internal `app_data_dir` files, and OS system directories.
- **Backup & Restore Integrity:** Settings exposes Backup & Restore (`export_app_backup`, `preview_app_backup`, `restore_app_backup`, `list_local_backups`, `restore_local_backup`) using checksummed v2 JSON envelopes (SHA-256 verified, excluding secrets/tokens), Merge vs Full Replace preview, and automatic pre-restore safety JSON + SQLite `VACUUM INTO` backups under `data_dir/backups`.
- **Frontend Code Splitting:** `apps/desktop/vite.config.ts` splits vendor chunks (`react-vendor`, `radix-ui`, `lucide`, `hls`), `App.tsx` lazy-loads secondary pages via `React.lazy`, and `VideoPlayerModal` is lazy-loaded and dynamically imports `hls.js` only for HLS streams.
- **Hardened Loopback Media & FFmpeg:** `LocalMediaServer` validates `Host` and explicit CORS origins, removes `.m3u8` from local registration, and bounds concurrent connections/FFmpeg workers (terminating active FFmpeg children on `shutdown()`). `ensure_ffmpeg` verifies `Content-Length`, PE header, and pinned SHA-256 (`FFMPEG_STATIC_WIN64_SHA256`), enforces Unix `0o755` execute permissions on discovery and download, and FFmpeg invocations restrict `-protocol_whitelist` (`file,pipe` local, loopback `http,tcp,pipe` remote) and `-format_whitelist`.
- **Keychain & Memory Hygiene:** User tokens (TMDB, AniList, Trakt) live in OS credential storage via `SecretStore` (with an AES-256-GCM encrypted `FileSecretStore` fallback using `0o600` Unix permissions), with `SecretString` implementing `Zeroize` on `Drop`.
- **Data Integrity & Graceful Shutdown:** All SQLite stores use `Arc<Mutex<Connection>>` + WAL mode with `PRAGMA busy_timeout = 5000` and `PRAGMA synchronous = NORMAL`; `DownloadManager` enforces HTTP EOF completeness, `ETag`/`Last-Modified`/`If-Range` resume, HLS `#EXT-X-MAP`/`#EXT-X-BYTERANGE`, and P2P fastresume; `LibraryStore` runs transactional imports/snapshots and PKCE OAuth polling + manual code completion; `AppState::shutdown()` drains downloads, torrents, media server, OAuth listeners, and Discord RPC on exit.
- **No Piracy Scrapers or Telemetry:** Streambert-RS collects zero analytics/telemetry and intentionally excludes piracy scrapers or unlicensed torrent indexers.

## Troubleshooting & Known Limitations

- **Cross-Platform Verification Scope:** CI compiles and tests Windows, macOS, and Linux targets, while local end-to-end desktop runtime verification was executed on Windows; macOS and Linux runtime behavior has not been executed locally on a macOS/Linux host.
- **Installer Code Signing:** Release installers include `SHA256SUMS.txt` integrity checksums and Minisign updater `.sig` + `latest.json` verification when `TAURI_SIGNING_PRIVATE_KEY` is set, while Windows Authenticode and Apple Developer signing/notarization require OS vendor certificates; unsigned installers may trigger OS SmartScreen or Gatekeeper prompts.
- **DoH & Privacy Scope:** Rust backend HTTP clients (TMDB, AniList, Stremio addons, OpenSubtitles, HTTP/HLS downloads, and OAuth sync) route through `DohResolver` when DoH is enabled (and Settings shows a live "DNS-over-HTTPS Scope" breakdown). Browser-rendered WebView2 requests (TMDB images, YouTube trailer embeds, direct HTML5/HLS playback) and `librqbit` BitTorrent P2P/DHT/tracker traffic use the host network stack and bypass `DohResolver` (P2P swarms also expose the host IP to peers/trackers).
- **In-App Demo Mode:** If you do not have a TMDB token yet, click **Preview demo catalog** inside the setup modal (or open `?demo=1` in Vite preview) to explore offline sample data.

---

## Credits & Attribution

Streambert-RS builds directly on the design heritage and ideas of the Streambert community, licensed under the GNU General Public License v3.0 (`GPL-3.0`):

- [**`truelockmc/streambert`**](https://github.com/truelockmc/streambert) — Original Streambert desktop hub concept and design.
- [**`Vhierly/streambert`**](https://github.com/Vhierly/streambert) — Streambert v3.0 fork inspiration for Anti-ISP DoH, Explore filters, Smart Search, AniList season mapping, and desktop UX.
