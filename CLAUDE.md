# CLAUDE.md

Project guidelines and invariants for `Streambert-RS` (Rust workspace + Tauri v2 + React/TypeScript).

## Context Pointers

- Read `README.md` for feature overview, setup prerequisites, and release packaging commands.
- Read `docs/superpowers/specs/2026-12-06-streambert-rust-spec.md` when changing core architecture, storage schemas, or major user flows.
- Read `.github/workflows/ci.yml` and `.github/workflows/release.yml` before modifying build commands, target platforms, or Tauri bundle settings.

## Architecture Boundaries

- Keep catalog clients (TMDB, AniList), SQLite WAL persistence, OS keyring `SecretStore`, RFC 8484 DoH resolver, and discover/search logic in `crates/streambert-core`.
- Keep streaming, `librqbit` P2P magnet handling, FFmpeg remuxing, loopback HTTP 206 server, Stremio Addon v1 client, subtitle conversion/extraction, intro skip, external players, and watch progress in `crates/streambert-media`.
- Keep `apps/desktop/src-tauri` as a thin Tauri IPC bridge (`src/commands.rs`, `src/state.rs`, registered in `src/lib.rs`).
- Mirror every new or changed Tauri command in `apps/desktop/src/lib/ipc.ts`, preserving Demo Mode fallback behavior where applicable.
- Keep `rust-version = "1.85"` and `edition = "2021"` aligned across all workspace crates.

## Build & Verification Order

- Build frontend assets (`npm --prefix apps/desktop run build`) before running `cargo test --workspace` or `cargo build -p streambert-desktop` on a clean checkout: `tauri::generate_context!()` requires `apps/desktop/dist` to exist at compile time.
- On local Windows shells without MSVC on `PATH`, initialize Visual Studio 2022 Build Tools (`vcvars64.bat`) before running `cargo` or `tauri build` because native dependencies (`aws-lc-sys`, `libsqlite3-sys`) require `cl.exe`.
- Run all applicable checks before finishing a task:
  - Frontend typecheck: `npm --prefix apps/desktop run typecheck`
  - Frontend tests: `npm --prefix apps/desktop run test`
  - Frontend bundle (when UI or Tauri config changes): `npm --prefix apps/desktop run build`
  - Rust workspace tests (when Rust code changes): `cargo test --workspace`
- Build official Windows installers (NSIS `.exe` and WiX `.msi` into `target/release/bundle/`) with `npm --prefix apps/desktop run tauri build`.

## Playback, Subtitles & WebView2 Invariants

- Keep `additionalBrowserArgs` in `apps/desktop/src-tauri/tauri.conf.json` intact: `--disable-direct-composition-video-overlays` prevents WebView2 hardware overlays from hiding fullscreen HUD controls and subtitles, and `--enable-blink-features=AudioVideoTracks` enables multi-audio track switching.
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
