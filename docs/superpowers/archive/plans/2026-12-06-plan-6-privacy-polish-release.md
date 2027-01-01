# Plan 6: Privacy, Polish & Release Implementation Plan

> **Archived historical plan:** Superseded by the current implementation; kept for historical context only. Checkboxes, task steps, and path references are not maintained. See [`docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`](../../specs/2026-12-06-streambert-rust-spec.md) for the current architecture.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans and superpowers:test-driven-development to implement this plan task-by-task following lean-build and karpathy-guidelines.

**Goal:** Deliver Plan 6 of Streambert-RS: request-level ad/tracker filter with persistent block counter, Discord Rich Presence IPC, Picture-in-Picture pop-out + always-on-top mini mode, Spatial Gamepad Navigation, cross-platform GitHub Actions CI & Release workflows, and Settings UI polish.

**Architecture:** Zero new Cargo dependencies. Privacy filter (`privacy.rs`) and native Discord IPC framing over Windows named pipes / Unix sockets (`discord_rpc.rs`) live in `streambert-core` and persist settings/stats in SQLite WAL. `apps/desktop/src-tauri` exposes async Tauri v2 IPC commands and adds `core:window:allow-set-always-on-top`, while the React UI integrates PiP, Discord status sync, gamepad spatial focus navigation, and the Settings Privacy & Experience section in the Obsidian & Warm Brass theme.

**Tech Stack:** Rust 1.89 MSRV (Edition 2021), SQLite (`rusqlite`), Tauri v2, React 18, TypeScript, Tailwind CSS, Vitest, GitHub Actions.

**Spec:** [docs/superpowers/specs/2026-12-06-streambert-rust-spec.md](../specs/2026-12-06-streambert-rust-spec.md)

## Global Constraints

- Rust edition `2021`, `rust-version = "1.89"`.
- Zero OpenSSL dependency on Windows (`reqwest` keeps `rustls-tls` only).
- All offline tests deterministic (`Storage::open_in_memory`, `tempfile`, mock transports, no live Discord/network).
- Zero compiler warnings and zero clippy warnings (`cargo clippy --workspace --all-targets --offline -- -D warnings`).
- Preserve existing `additionalBrowserArgs` and fullscreen/window capabilities in `tauri.conf.json` and `capabilities/default.json`.
- Mirror all Tauri IPC commands in `apps/desktop/src/lib/ipc.ts` with Demo Mode support.

## Review Focus

- Domain suffix matching must not false-positive on unrelated domains sharing trailing characters (e.g., `notdoubleclick.net` must remain allowed while `ads.doubleclick.net` is blocked).
- Non-HTTP URLs (`magnet:?xt=...`) passed to stream resolvers or filters must always be allowed and never crash URL parsing.
- Discord Rich Presence must degrade cleanly (`connected: false`, non-fatal `last_error`) when Discord desktop is not running.
- Gamepad RAF loop must only run while a gamepad is connected and navigation is enabled, never leaking timers on unmount.
- Exiting VideoPlayerModal must cleanly exit Picture-in-Picture, reset `setAlwaysOnTop(false)`, and clear Discord Rich Presence.

---

### Task 1: Request-Level Ad/Tracker Filter & Block Counter (`crates/streambert-core/src/privacy.rs`)

- [ ] Write failing integration tests in `crates/streambert-core/tests/privacy_tests.rs`.
- [ ] Run `cargo test -p streambert-core --test privacy_tests --offline` and verify RED failure.
- [ ] Implement `privacy.rs` with `PrivacyFilterSettings`, `PrivacyBlockStats`, `BlockedRequestEntry`, `FilterDecision`, `PrivacyFilter::evaluate_url`, `check_and_record_url`, `load_privacy_stats`, and `reset_privacy_stats`.
- [ ] Export `pub mod privacy;` in `crates/streambert-core/src/lib.rs`.
- [ ] Run `cargo test -p streambert-core --test privacy_tests --offline` and verify GREEN pass.

### Task 2: Discord Rich Presence IPC (`crates/streambert-core/src/discord_rpc.rs`)

- [ ] Write failing integration tests in `crates/streambert-core/tests/discord_rpc_tests.rs`.
- [ ] Run `cargo test -p streambert-core --test discord_rpc_tests --offline` and verify RED failure.
- [ ] Implement `discord_rpc.rs` with binary LE frame encode/decode, `DiscordIpcTransport`, `SystemDiscordTransport` (Windows named pipes + Unix sockets), `DiscordRpcSettings`, `DiscordActivity`, `DiscordRpcStatus`, and `DiscordRpcManager`.
- [ ] Export `pub mod discord_rpc;` in `crates/streambert-core/src/lib.rs`.
- [ ] Run `cargo test -p streambert-core --test discord_rpc_tests --offline` and verify GREEN pass.
- [ ] Commit Tasks 1 and 2 to a feature branch.

### Task 3: Tauri v2 Backend Bridge (`AppState`, `commands.rs`, `lib.rs`, `capabilities/default.json`)

- [ ] Add `core:window:allow-set-always-on-top` to `apps/desktop/src-tauri/capabilities/default.json`.
- [ ] Wire `DiscordRpcManager` and `PrivacyFilterSettings`/`PrivacyBlockStats` into `AppState` and `fetch_stremio_streams`.
- [ ] Expose 8 async Tauri commands in `commands.rs` and register them in `lib.rs`.
- [ ] Add integration test `test_privacy_filter_and_discord_rpc_state` in `apps/desktop/src-tauri/tests/state_tests.rs`.
- [ ] Run `cargo test -p streambert-desktop --offline` and verify GREEN pass; commit.

### Task 4: Frontend Types/IPC, Gamepad Hook, PiP Pop-Out, Discord Sync, and Privacy Settings UI

- [ ] Write failing unit/UI tests in `apps/desktop/src/lib/gamepad.test.ts`, `DetailAndSettings.test.tsx`, and `PlayerFlow.test.tsx`.
- [ ] Run `npm --prefix apps/desktop run test` and verify RED failure.
- [ ] Create `src/types/privacy.ts` and `src/lib/gamepad.ts`; update `src/lib/ipc.ts`, `src/components/VideoPlayerModal.tsx`, `src/pages/SettingsPage.tsx`, and `src/App.tsx`.
- [ ] Run `npm --prefix apps/desktop run typecheck` and `npm --prefix apps/desktop run test` and verify GREEN pass; commit.

### Task 5: Cross-Platform GitHub Actions CI & Release Workflows + README

- [ ] Update `.github/workflows/ci.yml` to run matrix CI on `windows-latest` and `ubuntu-latest` including `cargo clippy --workspace --all-targets -- -D warnings`.
- [ ] Update `.github/workflows/release.yml` to build Windows (NSIS/MSI), macOS (DMG), and Linux (AppImage/DEB) installers and upload together on tag releases.
- [ ] Update Plan 6 status and architecture tree in `README.md`; commit.

### Task 6: Full Verification Gate

- [ ] Run `npm --prefix apps/desktop run typecheck`, `npm --prefix apps/desktop run test`, and `npm --prefix apps/desktop run build`.
- [ ] Run `cargo clippy --workspace --all-targets --offline -- -D warnings`.
- [ ] Run `cargo test --workspace --offline`.
