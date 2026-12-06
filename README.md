<div align="center">

# Streambert-RS

**Cross-platform Cinema, Series & Anime Desktop Hub rewritten in Rust with Tauri v2 + React TypeScript — Zero Ads, Zero Tracking**

![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust)
![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri)
![React + TypeScript](https://img.shields.io/badge/React-18%20%2B%20TypeScript-61DAFB?logo=react)
![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)

</div>

---

## Overview & Roadmap

Streambert-RS re-architects the Streambert desktop catalog hub onto a native Rust core (`streambert-core`) and a Tauri v2 + React TypeScript desktop shell (`apps/desktop`). Credentials stay in your operating system keychain, metadata requests optionally route through an RFC 8484 DNS-over-HTTPS resolver, and every view supports an offline Demo Mode (`?demo=1`).

| Plan | Scope | Status | Key Deliverables |
| :--- | :--- | :--- | :--- |
| **Plan 1** | Core Catalog & Privacy Engine (`crates/streambert-core`) | Implemented | SQLite WAL storage + scheduled backups, OS Keychain `SecretStore`, RFC 8484 DoH anti-ISP resolver, Explore/Discover query builder & Smart Search classifier, TMDB + AniList clients |
| **Plan 2** | Desktop Shell & Docs (`apps/desktop`, `scripts/`) | Implemented | Tauri v2 backend + React TypeScript UI for Home, Explore, Smart Search (`Ctrl+F`), Media Detail + AniList seasons + Episodes + Cast filmography, Settings with live DoH toggle + latency probe, and automated README screenshot tool |
| **Plan 3** | Streaming & Playback Pipeline (`crates/streambert-media`) | Implemented | Loopback HTTP 206 Range media server, `librqbit` P2P magnet streaming, automatic FFmpeg AAC & HEVC `hvc1` remuxing, Stremio Addon v1 client & settings manager, OpenSubtitles v3 & progressive embedded MKV WebVTT subtitles, AniSkip & TheIntroDB intro skip, external MPV/VLC launcher, Continue Watching home, Netflix-inspired Season/Episode UI, YouTube trailer modal, and cinema `hls.js` desktop video player |
| **Plan 4** | Offline Download Manager (`crates/streambert-downloads`) | Implemented | Concurrent `1x`–`4x` Tokio download queue, SQLite job persistence, HTTP Range resume, HLS `.m3u8` downloader, permanent `librqbit` P2P magnet downloads, disk quota guard, `ffmpeg`/`yt-dlp` detection, Downloads page, and batch season queue UI |
| **Plan 5** | Library 2.0 & Cloud Sync (`crates/streambert-library`) | Implemented | Five-status Library 2.0 shelf, custom collections, airing calendar, watch statistics, IMDb/Letterboxd CSV & MyAnimeList XML importers, and local loopback OAuth 2.0 PKCE sync for AniList & Trakt.tv |
| **Plan 6** | Privacy, Polish & Release | Implemented | Request-level ad/tracker filter & persistent block counter, Picture-in-Picture (PiP) & always-on-top mini mode, spatial gamepad navigation, native Discord Rich Presence IPC, and cross-platform Windows/macOS/Linux GitHub Actions CI & Release packaging |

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

- **Rust `1.85+`** (via `rustup`)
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

### Running Tests

```bash
# Rust workspace unit & integration tests (offline)
cargo test --workspace --offline

# Desktop React/TypeScript tests & typecheck
npm --prefix apps/desktop run test
npm --prefix apps/desktop run typecheck
```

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
├── LICENSE                            # GNU General Public License v3.0
├── README.md
├── crates/
│   ├── streambert-core/
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── lib.rs                 # Public core API surface
│   │   │   ├── discord_rpc.rs         # Native Discord Rich Presence IPC client
│   │   │   ├── error.rs               # Typed core error definitions
│   │   │   ├── privacy.rs             # Ad/tracker domain filter & block counter
│   │   │   ├── storage.rs             # SQLite WAL storage + scheduled backups
│   │   │   ├── secrets.rs             # OS Keychain SecretStore wrapper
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
│   │   │   ├── skip.rs                # AniSkip & TheIntroDB intro skip client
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
│       │   ├── lib/                   # Tauri IPC bridge, gamepad nav, live proxy & Demo Mode dataset
│       │   ├── types/                 # Catalog TypeScript DTOs
│       │   └── styles/                # Tailwind CSS & cinema theme tokens
│       └── src-tauri/
│           ├── Cargo.toml
│           ├── tauri.conf.json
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

## Privacy & Ethical Scope

- **Zero Telemetry & Zero Tracking:** Streambert-RS collects no analytics, crash reports, or usage telemetry.
- **OS Keychain Secret Storage:** Your TMDB Read Access Token is stored via `SecretStore` in your operating system's native credential vault rather than plaintext config files.
- **Anti-ISP Encrypted DNS (DoH):** Optional RFC 8484 DNS-over-HTTPS resolution (Cloudflare, Google, Quad9, AdGuard, or Custom HTTPS) prevents plaintext DNS snooping and ISP DNS blocking on catalog queries.
- **No Piracy Scrapers or Unlicensed Indexers:** Streambert-RS intentionally excludes hardcoded piracy scrapers and unlicensed torrent indexers.

---

## Credits & Attribution

Streambert-RS builds directly on the design heritage and ideas of the Streambert community, licensed under the GNU General Public License v3.0 (`GPL-3.0`):

- [**`truelockmc/streambert`**](https://github.com/truelockmc/streambert) — Original Streambert desktop hub concept and design.
- [**`Vhierly/streambert`**](https://github.com/Vhierly/streambert) — Streambert v3.0 fork inspiration for Anti-ISP DoH, Explore filters, Smart Search, AniList season mapping, and desktop UX.
