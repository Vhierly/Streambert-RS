# Streambert-RS Plan 2 (Desktop Shell, Screenshot CLI & README) Implementation Plan

> **Archived historical plan:** Superseded by the current implementation; kept for historical context only. Checkboxes, task steps, and path references are not maintained. See [`docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`](../../specs/2026-12-06-streambert-rust-spec.md) for the current architecture.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the Tauri v2 desktop backend (`apps/desktop/src-tauri`) and React TypeScript frontend (`apps/desktop/src`) on top of `streambert-core`, add an automated Playwright screenshot CLI (`scripts/capture-screenshots.mjs`), capture real UI screenshots into `docs/screenshots/`, and write a GitHub-ready `README.md` for **Streambert-RS** crediting `truelockmc/streambert` and `Vhierly/streambert`.

**Architecture:** `apps/desktop/src-tauri` wraps `streambert-core` in a testable `AppState` (independent of any OS window) exposed through thin `#[tauri::command]` handlers. The React TypeScript frontend communicates over a typed `ipc.ts` adapter that seamlessly switches between live Tauri IPC and a self-contained offline Demo Mode (`?demo=1`) powered by SVG data-URI artwork so both Vitest tests and automated README screenshot capture run 100% offline.

**Tech Stack:** Rust 2021 (`tauri = "2"`, `tauri-build = "2"`, `streambert-core`, `tokio`, `reqwest` `rustls-tls`), React 18, TypeScript 5, Vite 6, Vitest, Testing Library, `lucide-react`, `playwright-core` + local Chrome/Edge.

**Spec:** `docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`

## Global Constraints

1. Rust edition `2021`, `rust-version = "1.89"`, zero OpenSSL (`reqwest` uses `rustls-tls` only), bundled `rusqlite` with WAL mode.
2. Zero secret leakage (TMDB token never returned in `BootstrapStatus`, never printed in `Debug`/`Display`/errors/logs).
3. All Rust and Vitest tests MUST run 100% offline (using `wiremock`, `MemorySecretStore`, and local `demoData.ts` with embedded SVG data URIs — no external image URLs that fail offline).
4. Zero compiler warnings and zero clippy warnings: `cargo clippy --workspace --all-targets --offline -- -D warnings` must pass.
5. Zero hardcoded piracy scrapers or unlicensed torrent indexers anywhere in Rust or TypeScript.
6. Screenshot tool (`scripts/capture-screenshots.mjs`) MUST work with `playwright-core` + local Chrome/Edge auto-detection (no 200MB browser download), cleanly tear down its local Vite server on exit/error, and produce all 5 real PNGs in `docs/screenshots/`.
7. `README.md` MUST brand the repo as `Streambert-RS`, embed all 5 generated screenshots from `docs/screenshots/`, document the screenshot tool, and explicitly credit both `https://github.com/truelockmc/streambert` and `https://github.com/Vhierly/streambert`.

## Review Focus

- `BootstrapStatus` and any IPC error returned from Rust commands must never contain the raw TMDB token, and clearing the token must also clear the cached `TmdbClient` — pinned by `test_bootstrap_and_token_lifecycle_never_exposes_secret` in Task 1.
- Updating DoH settings via `set_doh_settings` must rebuild both the active `TmdbClient` and `AniListClient` HTTP clients immediately without requiring an app restart, and reject invalid non-HTTPS custom URLs without overwriting saved settings — pinned by `test_doh_settings_rebuilds_clients_and_rejects_invalid_url` in Task 1.
- Non-Tauri browser environments (and `?demo=1`) must automatically route `ipc.ts` through the offline demo bridge without throwing `window.__TAURI_INTERNALS__` undefined errors — pinned by `ipc.test.ts` in Task 2.
- Rapid typing or tab switching in `SearchModal` (`Ctrl+F`) and changing filters in `ExplorePage` (`Ctrl+E`) must respect Anime mode rules and avoid stale response overwrites — pinned by `ExploreAndSearch.test.tsx` in Task 3.
- `scripts/capture-screenshots.mjs` must always terminate its spawned Vite preview server in a `finally` block even if a Playwright step fails, and must never load external network assets in Demo Mode — pinned by Task 5 verification (`node scripts/capture-screenshots.mjs`).

---

### Task 1: Tauri v2 Backend Crate (`apps/desktop/src-tauri`), `AppState` & IPC Commands

**Files:**
- Modify: `Cargo.toml`
- Generate (gitignored): `dist/index.html` under `apps/desktop` via `npm --prefix apps/desktop run build`
- Create: `apps/desktop/src-tauri/Cargo.toml`
- Create: `apps/desktop/src-tauri/build.rs`
- Create: `apps/desktop/src-tauri/tauri.conf.json`
- Create: `apps/desktop/src-tauri/capabilities/default.json`
- Create: `apps/desktop/src-tauri/icons/32x32.png`
- Create: `apps/desktop/src-tauri/icons/128x128.png`
- Create: `apps/desktop/src-tauri/icons/icon.ico`
- Create: `apps/desktop/src-tauri/src/state/mod.rs`
- Create: `apps/desktop/src-tauri/src/commands.rs`
- Create: `apps/desktop/src-tauri/src/lib.rs`
- Create: `apps/desktop/src-tauri/src/main.rs`
- Test: `apps/desktop/src-tauri/tests/state_tests.rs`

**Interfaces:**
- Consumes: `streambert_core::{catalog::{anilist::*, tmdb::*}, discover::*, doh::{resolver::*, DohSettings}, error::CoreError, secrets::{KeyringSecretStore, SecretStore, TMDB_TOKEN_KEY}, storage::Storage}`
- Produces:
  - `BootstrapStatus { pub has_tmdb_token: bool, pub tmdb_language: String, pub doh: DohSettings, pub app_version: String }`
  - `DohApplyResult { pub ok: bool, pub active_server: Option<String>, pub settings: DohSettings }`
  - `DiscoverResponse { pub media_kind: MediaKind, pub page: u32, pub total_pages: u32, pub results: Vec<serde_json::Value> }`
  - `AppState` (`new(...)`, `for_app_data_dir(...)`, `bootstrap`, `set_tmdb_token`, `clear_tmdb_token`, `set_tmdb_language`, `get_doh_settings`, `set_doh_settings`, `test_doh_connection`, `fetch_home_trending`, `discover_catalog`, `smart_search`, `fetch_media_detail`, `fetch_tv_season`, `fetch_person_credits`)
  - Tauri `#[tauri::command]` handlers in `commands.rs` registered in `lib.rs`

- [ ] **Step 1: Scaffold Tauri manifest, config, valid icons, placeholder dist, and failing `state_tests.rs` (RED)**
  - Run `cargo fetch` once outside sandbox (`BypassSandbox: true`) after updating `Cargo.toml` and `apps/desktop/src-tauri/Cargo.toml`.
  - Generate valid RGBA PNGs (`32x32.png`, `128x128.png`) and multi-image `icon.ico` using a one-off Node script in `apps/desktop/src-tauri/icons/`.
  - Write `state_tests.rs` covering `test_bootstrap_and_token_lifecycle_never_exposes_secret`, `test_doh_settings_rebuilds_clients_and_rejects_invalid_url`, and `test_home_discover_search_and_anime_detail_via_wiremock`.
- [ ] **Step 2: Run test to verify it fails**
  - `cargo test -p streambert-desktop --test state_tests --offline`
- [ ] **Step 3: Implement `state.rs`, `commands.rs`, `lib.rs`, `main.rs` (GREEN)**
- [ ] **Step 4: Verify fmt, clippy, and tests pass**
  - `cargo fmt --check`
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test -p streambert-desktop --test state_tests --offline` (`BypassSandbox: true`)
- [ ] **Step 5: Commit**
  - `git add Cargo.toml Cargo.lock apps/desktop/src-tauri/` (dist is generated and gitignored)
  - `git commit -m "feat(desktop): add Tauri v2 backend AppState and IPC commands"`

---

### Task 2: React TypeScript Scaffold, Cinema Theme, Typed IPC Layer & Demo Data Bridge

**Files:**
- Create: `apps/desktop/package.json`
- Create: `apps/desktop/tsconfig.json`
- Create: `apps/desktop/vite.config.ts`
- Create: `apps/desktop/vitest.config.ts`
- Create: `apps/desktop/index.html`
- Create: `apps/desktop/src/main.tsx`
- Create: `apps/desktop/src/styles/theme.css`
- Create: `apps/desktop/src/types/catalog.ts`
- Create: `apps/desktop/src/lib/demoData.ts`
- Create: `apps/desktop/src/lib/ipc.ts`
- Test: `apps/desktop/src/lib/ipc.test.ts`

**Interfaces:**
- Consumes: Tauri command names & JSON shapes from Task 1 (`bootstrap`, `set_tmdb_token`, `clear_tmdb_token`, `set_tmdb_language`, `get_doh_settings`, `set_doh_settings`, `test_doh_connection`, `fetch_home_trending`, `discover_catalog`, `smart_search`, `fetch_media_detail`, `fetch_tv_season`, `fetch_person_credits`).
- Produces:
  - `types/catalog.ts` matching Rust serde shapes
  - `demoData.ts` with 12+ movies/TV/anime/people and embedded SVG data URIs
  - `ipc.ts` exporting `isTauriRuntime()`, `isDemoMode()`, `api` object

- [ ] **Step 1: Scaffold npm project, install packages (`BypassSandbox: true`), write `ipc.test.ts` (RED)**
- [ ] **Step 2: Run Vitest to verify failure**
  - `npm --prefix apps/desktop run test`
- [ ] **Step 3: Implement `theme.css`, `types/catalog.ts`, `demoData.ts`, `ipc.ts`, `main.tsx` (GREEN)**
- [ ] **Step 4: Run Vitest & TypeScript check**
  - `npm --prefix apps/desktop run test`
  - `npm --prefix apps/desktop run typecheck`
- [ ] **Step 5: Commit**

---

### Task 3: App Shell, Onboarding Modal, Home Page, Explore Page & Smart Search (`Ctrl+F`)

**Files:**
- Create: `apps/desktop/src/components/MediaCard.tsx`
- Create: `apps/desktop/src/components/TokenSetupModal.tsx`
- Create: `apps/desktop/src/components/SearchModal.tsx`
- Create: `apps/desktop/src/pages/HomePage.tsx`
- Create: `apps/desktop/src/pages/ExplorePage.tsx`
- Create: `apps/desktop/src/App.tsx`
- Test: `apps/desktop/src/pages/ExploreAndSearch.test.tsx`

**Interfaces:**
- Consumes: `api` from `src/lib/ipc.ts`, types from `src/types/catalog.ts`.
- Produces: Navigation shell (`Home`, `Explore`, `Settings`, `Search` trigger), `Ctrl+F` / `Ctrl+E` / `Escape` keyboard shortcuts, `TokenSetupModal` with Demo Preview toggle, `HomePage`, `ExplorePage` (with Anime Series mode, genre chips, provider select, rating floor, Surprise Me), `SearchModal` (All/Movies/TV/Anime/People tabs + keyboard nav).

- [ ] **Step 1: Write failing tests in `ExploreAndSearch.test.tsx` (RED)**
- [ ] **Step 2: Run Vitest to verify failure**
- [ ] **Step 3: Implement components, pages, and `App.tsx` (GREEN)**
- [ ] **Step 4: Run Vitest & typecheck**
- [ ] **Step 5: Commit**

---

### Task 4: Media Detail Page & Settings Page (Live DoH Toggle + Latency Probe)

**Files:**
- Create: `apps/desktop/src/pages/DetailPage.tsx`
- Create: `apps/desktop/src/pages/SettingsPage.tsx`
- Modify: `apps/desktop/src/App.tsx`
- Test: `apps/desktop/src/pages/DetailAndSettings.test.tsx`

**Interfaces:**
- Consumes: `api.fetchMediaDetail`, `api.fetchTvSeason`, `api.fetchPersonCredits`, `api.setTmdbToken`, `api.clearTmdbToken`, `api.setTmdbLanguage`, `api.setDohSettings`, `api.testDohConnection`.
- Produces: `DetailPage` (backdrop, metadata, cast strip + filmography modal, TV/Anime season tabs + episodes + AniList season indicator) and `SettingsPage` (TMDB Token & Language, Anti-ISP DoH provider selector + custom HTTPS input + live toggle + Test Latency readout, Credits section naming `truelockmc/streambert` and `Vhierly/streambert`).

- [ ] **Step 1: Write failing tests in `DetailAndSettings.test.tsx` (RED)**
- [ ] **Step 2: Run Vitest to verify failure**
- [ ] **Step 3: Implement `DetailPage.tsx`, `SettingsPage.tsx`, and wire into `App.tsx` (GREEN)**
- [ ] **Step 4: Run Vitest, typecheck, and `npm --prefix apps/desktop run build`**
- [ ] **Step 5: Commit**

---

### Task 5: Automated Screenshot Tool (`scripts/capture-screenshots.mjs`), Real Screenshots & `README.md` with Credits

**Files:**
- Create: `scripts/capture-screenshots.mjs`
- Create: `docs/screenshots/home.png`
- Create: `docs/screenshots/explore.png`
- Create: `docs/screenshots/search.png`
- Create: `docs/screenshots/detail.png`
- Create: `docs/screenshots/settings-doh.png`
- Create: `LICENSE`
- Create: `README.md`

**Interfaces:**
- Consumes: built Vite bundle in `apps/desktop/dist`, `playwright-core`, local Chrome/Edge binary.
- Produces: Reusable CLI `node scripts/capture-screenshots.mjs` (plus `npm --prefix apps/desktop run screenshots`), 5 high-DPI screenshots in `docs/screenshots/`, `LICENSE` (GPL-3.0), and GitHub-ready `README.md` for `Streambert-RS`.

- [ ] **Step 1: Write `scripts/capture-screenshots.mjs` with local browser auto-detection, Vite preview lifecycle with `finally` cleanup, and deterministic navigation through Home, Explore (Anime Series), Search (`Ctrl+F`), Detail, and Settings (DoH enabled + Latency tested)**
- [ ] **Step 2: Run `node scripts/capture-screenshots.mjs` (`BypassSandbox: true`) and verify all 5 PNGs exist in `docs/screenshots/` and exceed 10 KB**
- [ ] **Step 3: Inspect generated screenshots (via subagent or metadata check) to confirm clean rendering with no blank pages or overlapping text**
- [ ] **Step 4: Create `LICENSE` and `README.md` with Streambert-RS branding, screenshot gallery, screenshot CLI guide, architecture diagram, ethical disclaimer, and explicit credits to `truelockmc/streambert` and `Vhierly/streambert`**
- [ ] **Step 5: Commit**
