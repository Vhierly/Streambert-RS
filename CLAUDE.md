# CLAUDE.md

Project guidelines and invariants for `Streambert-RS` (Rust workspace + Tauri v2 + React/TypeScript).

## Context Pointers

- Read `README.md` for feature overview, setup prerequisites, and release packaging commands.
- Read `docs/superpowers/specs/2026-12-06-streambert-rust-spec.md` when changing core architecture, storage schemas, or major user flows.
- Read `.github/workflows/ci.yml` and `.github/workflows/release.yml` before modifying build commands, target platforms, or Tauri bundle settings.

## Architecture Boundaries

- Keep catalog clients (TMDB, AniList), SQLite WAL persistence (`busy_timeout=5000`, `synchronous=NORMAL`, atomic backups), OS keyring `SecretStore` (`Zeroize` on `SecretString`), RFC 8484 DoH resolver, shared SSRF/redirect/body-size `url_guard` (`UrlPolicy::PublicOnly` in production, `AllowLoopbackForTests` in `wiremock` tests), and discover/search logic in `crates/streambert-core`.
- Keep streaming, `librqbit` P2P magnet handling, FFmpeg SHA-256 verification/remuxing (`-protocol_whitelist`), loopback HTTP 206 server (Host/CORS allowlist, no local `.m3u8`), Stremio Addon v1 client, subtitle conversion/extraction, intro skip, external players (`--` separator), and watch progress in `crates/streambert-media`.
- Keep persistent concurrent downloads, HTTP EOF/`ETag`/`If-Range` resume, HLS `#EXT-X-MAP`/`#EXT-X-BYTERANGE` parsing, P2P fastresume, and `download_dir` validation in `crates/streambert-downloads`.
- Keep Library 2.0 SQLite persistence, transactional importers, and PKCE OAuth/sync in `crates/streambert-library`.
- Keep `apps/desktop/src-tauri` as a thin Tauri IPC bridge (`src/commands.rs` with boundary validation, `sanitize_ipc_error`, and `tokio::task::spawn_blocking` offloading for sync SQLite/keyring/IPC calls; `src/state.rs` with `Clone` `AppState`, Backup & Restore SHA-256 envelopes, and `AppState::shutdown()` hooked into `RunEvent::ExitRequested`/`Exit` in `src/lib.rs`).
- Keep `apps/desktop/vite.config.ts` manual chunk splitting (`react-vendor`, `radix-ui`, `lucide`, `hls`), `React.lazy` secondary pages, and dynamic `import("hls.js")` intact so eager bundle chunks stay well under 500 kB.
- Mirror every new or changed Tauri command in `apps/desktop/src/lib/ipc.ts`, preserving both standalone `?demo=1` and in-app `setDemoPreview` fallback behavior where applicable.
- Keep `rust-version = "1.89"` and `edition = "2021"` aligned across all workspace crates.

## Build & Verification Order

- Build frontend assets (`npm --prefix apps/desktop run build`) before running `cargo test --workspace` or `cargo build -p streambert-desktop` on a clean checkout: `tauri::generate_context!()` requires `apps/desktop/dist` to exist at compile time.
- On local Windows shells without MSVC on `PATH`, initialize Visual Studio 2022 Build Tools (`vcvars64.bat`) before running `cargo` or `tauri build` because native dependencies (`aws-lc-sys`, `libsqlite3-sys`) require `cl.exe`.
- Run all applicable checks before finishing a task:
  - Frontend typecheck: `npm --prefix apps/desktop run typecheck`
  - Frontend tests: `npm --prefix apps/desktop run test`
  - Frontend bundle (when UI or Tauri config changes): `npm --prefix apps/desktop run build`
  - Screenshot script syntax (when `scripts/` changes): `node --check scripts/capture-screenshots.mjs`
  - Rust formatting & lints: `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`
  - Dependency security audits (CI `security-audit` job): `npm --prefix apps/desktop audit --omit=dev --audit-level=high` and `rustsec/audit-check@v2`
  - Rust workspace tests (when Rust code changes; loopback `wiremock` tests require local loopback TCP access): `cargo test --workspace`
  - Desktop custom-protocol check: `cargo check -p streambert-desktop --features custom-protocol`
- Build official Windows installers (NSIS `.exe` and WiX `.msi` into `target/release/bundle/`) with `npm --prefix apps/desktop run tauri build` (CI also builds macOS `.dmg` and Linux `.AppImage`/`.deb` and publishes `SHA256SUMS.txt`).

## Playback, Subtitles & WebView2 Invariants

- Keep `additionalBrowserArgs` in `apps/desktop/src-tauri/tauri.conf.json` intact (`--disable-features=msWebOOUI,msPdfOOUI --disable-direct-composition-video-overlays --enable-blink-features=AudioVideoTracks`) without disabling `msSmartScreenProtection`: `--disable-direct-composition-video-overlays` prevents WebView2 hardware overlays from hiding fullscreen HUD controls and subtitles, and `--enable-blink-features=AudioVideoTracks` enables multi-audio track switching.
- Keep the strict `security.csp` in `apps/desktop/src-tauri/tauri.conf.json` intact (never revert to `"csp": null`), preserving `ipc:` / `http://ipc.localhost`, loopback media/connect, `youtube-nocookie.com` frames, and `object-src 'none'`.
- Keep `core:window:allow-set-fullscreen` and `core:window:allow-is-fullscreen` in `apps/desktop/src-tauri/capabilities/default.json`, and lock page scroll (`html`/`body` overflow) while the fullscreen player is open.
- Route multi-audio, non-AAC audio, or HEVC playback through `crates/streambert-media/src/ffmpeg.rs` (AAC audio + HEVC `hvc1` copy remux) and enforce a single enabled audio track in `apps/desktop/src/components/VideoPlayerModal.tsx` so multi-audio releases never mix tracks simultaneously.
- Keep embedded MKV subtitle extraction streaming progressively as WebVTT (`crates/streambert-media/src/subtitles.rs`) and keep Online Subtitles (OpenSubtitles v3) rendered above the bounded scrollable Embedded Tracks list in `VideoPlayerModal.tsx`.
- Serve local and `librqbit` magnet media through the `127.0.0.1` loopback HTTP 206 Range server (`crates/streambert-media/src/server.rs`), and stop active torrent/FFmpeg child processes when playback closes.

## UI & Design System Invariants

- Preserve the obsidian and warm brass theme tokens in `apps/desktop/src/styles/theme.css` (`--bg-void: #060709`, `--bg-surface: #101216`, `--bg-elevated: #181b21`, `--accent: #e1b866`, `"Bricolage Grotesque"` headings, `"Plus Jakarta Sans"` body).
- Keep `apps/desktop/src/pages/HomePage.tsx` sections as responsive poster grids with Continue Watching rather than horizontal scroll carousels.
- Keep season and episode browsing in `apps/desktop/src/pages/DetailPage.tsx` in its compact Netflix-inspired layout.

## Security, Testing & Git Hygiene

- Store user tokens and credentials exclusively via `SecretStore` / OS keyring (`crates/streambert-core/src/secrets.rs`), redacted in `Debug` output; keep repository files, `.git/config`, and logs free of tokens, PATs, and API keys.
- Write deterministic, offline unit and integration tests using `InMemorySecretStore`, `tempfile`, and `wiremock` rather than live external APIs or real OS keychain writes.
- Keep `target/`, `apps/desktop/dist/`, and local analysis caches (such as `graphify-out/`, excluded via `.git/info/exclude`) out of commits.
- Prefer focused edits on touched files; avoid unrelated refactors or formatting churn outside the active task.
- Update `CHANGELOG.md` under `## [Unreleased]` for every user-facing feature, bug fix, security fix, or breaking change before committing or opening a PR, matching the existing Keep a Changelog entry format (issue number, affected files, and concrete behavior change).
