# Plan 5: Library 2.0 & Cloud Sync Implementation Plan

> **Archived historical plan:** Superseded by the current implementation; kept for historical context only. Checkboxes, task steps, and path references are not maintained. See [`docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`](../../specs/2026-12-06-streambert-rust-spec.md) for the current architecture.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans and superpowers:test-driven-development to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement Library 2.0 (`Watching`, `Plan to Watch`, `Completed`, `On Hold`, `Dropped`), custom collections, airing calendar, watch statistics, IMDb CSV / Letterboxd CSV / MyAnimeList XML importers, and local loopback OAuth 2.0 PKCE sync for AniList & Trakt.tv in `crates/streambert-library`, wire it into Tauri IPC commands, and build the Library UI in `apps/desktop`.

**Architecture:** `streambert-library` persists library entries, custom collections, and sync timestamps in SQLite WAL (`LibraryStore`), aggregates stats & airing schedules (`stats.rs`), parses RFC 4180 CSV & MAL XML cleanly in pure Rust (`importers.rs`), and executes RFC 7636 `S256` PKCE loopback auth storing tokens exclusively in `SecretStore` (`oauth/mod.rs`). `apps/desktop/src-tauri` exposes 17 Tauri commands, and React (`LibraryPage`, `DetailPage`, `App`) renders shelf filters, collections, airing calendar, stats, file/text import, and cloud sync controls.

**Tech Stack:** Rust 2021 (`tokio`, `reqwest` rustls-tls, `rusqlite` bundled WAL, `sha2`, `base64`, `url`, `chrono`, `uuid`), Tauri v2, React 18 TypeScript, Vitest, `wiremock`, `tempfile`.

**Spec:** `docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`

## Global Constraints

- Rust edition `2021`, `rust-version = "1.89"`.
- Zero OpenSSL dependency on Windows: `reqwest` uses `default-features = false, features = ["rustls-tls", "json", "gzip"]`.
- Offline dependencies only from `Cargo.lock`: `base64 = "0.22"`, `sha2 = "0.11"`, `rusqlite` bundled WAL, `chrono`, `reqwest`, `serde`, `serde_json`, `thiserror`, `tokio`, `url`, `uuid`.
- Store AniList & Trakt OAuth tokens exclusively in `SecretStore` (`ANILIST_TOKEN_KEY` / `TRAKT_TOKEN_KEY`), never in SQLite or logs, and embed zero private client secrets.
- Build the frontend bundle (`npm --prefix apps/desktop run build`, generated into the gitignored `apps/desktop/dist` directory) before `cargo test --workspace` / `cargo clippy --workspace --all-targets`.
- `cargo clippy --workspace --all-targets -- -D warnings` must pass with zero warnings.

## Review Focus

- CSV exports with UTF-8 BOM and quoted commas/quotes (`"Title, With Comma"` / `""`): RFC 4180 state-machine parser handles CRLF, BOM, and escaped quotes accurately.
- MAL XML CDATA & XML entities (`<![CDATA[Steins;Gate & Friends]]>`, `&amp;`, `&quot;`, `&apos;`): clean decoder handles CDATA blocks and entities while mapping MAL statuses (`Plan to Watch`, `On-Hold`, `Watching`, `Completed`, `Dropped`).
- Duplicate entry upsert & collection cascade delete: re-importing or updating `(media_kind, tmdb_id_or_external_key)` updates without creating duplicate rows, and deleting entries or collections cascades `collection_items` cleanly via foreign keys.
- OAuth PKCE CSRF `state` mismatch rejection: loopback listener rejects callbacks whose `state` query parameter differs from the pending session's cryptographic state.
- SecretStore redaction: `MemorySecretStore` and `KeyringSecretStore` hold OAuth tokens strictly in `SecretString`; `Debug` output and SQLite `sync_metadata` never contain tokens.

---

### Task 1: Crate Scaffold, SQLite Store, Collections, Stats & Airing Calendar (TDD)

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/streambert-library/Cargo.toml`
- Create: `crates/streambert-library/src/error.rs`
- Create: `crates/streambert-library/src/types.rs`
- Create: `crates/streambert-library/src/store.rs`
- Create: `crates/streambert-library/src/stats.rs`
- Create: `crates/streambert-library/src/lib.rs`
- Test: `crates/streambert-library/tests/library_tests.rs`

- [ ] **Step 1: Write failing tests for library CRUD, custom collections cascade, watch stats, and airing calendar**
- [ ] **Step 2: Run `cargo test -p streambert-library --offline` and verify RED failure**
- [ ] **Step 3: Implement `error.rs`, `types.rs`, `store.rs`, and `stats.rs`**
- [ ] **Step 4: Run tests and verify GREEN**

### Task 2: IMDb CSV, Letterboxd CSV & MyAnimeList XML Importers (TDD)

**Files:**
- Create: `crates/streambert-library/src/importers.rs`
- Test: `crates/streambert-library/tests/library_tests.rs`

- [ ] **Step 1: Write failing tests for BOM + quoted CSVs, Letterboxd 0.5-5.0 scaling, MAL CDATA/entities, and idempotent re-imports**
- [ ] **Step 2: Verify failing test run**
- [ ] **Step 3: Implement pure-Rust RFC 4180 CSV parser, MAL XML tag/CDATA parser, and `import_into_store`**
- [ ] **Step 4: Verify tests pass**

### Task 3: Local Loopback OAuth 2.0 PKCE & AniList/Trakt Sync Clients (TDD)

**Files:**
- Create: `crates/streambert-library/src/oauth/mod.rs`
- Modify: `crates/streambert-library/src/lib.rs`
- Test: `crates/streambert-library/tests/library_tests.rs`

- [ ] **Step 1: Write failing `wiremock` + `MemorySecretStore` tests for `S256` PKCE, loopback CSRF `state` validation, token exchange, and AniList/Trakt sync**
- [ ] **Step 2: Verify failing test run**
- [ ] **Step 3: Implement `oauth/mod.rs` with `sha2` + `base64` URL-safe `S256`, ephemeral `127.0.0.1:0` callback server, and AniList GraphQL / Trakt REST sync**
- [ ] **Step 4: Verify all `streambert-library` tests pass and commit crate**

### Task 4: Tauri `AppState` & IPC Commands Integration

**Files:**
- Modify: `apps/desktop/src-tauri/Cargo.toml`
- Modify: `apps/desktop/src-tauri/src/state/mod.rs`
- Modify: `apps/desktop/src-tauri/src/commands.rs`
- Modify: `apps/desktop/src-tauri/src/lib.rs`
- Test: `apps/desktop/src-tauri/tests/state_tests.rs`

- [ ] **Step 1: Write failing `AppState` library, collection, import, calendar, stats & sync test in `state_tests.rs`**
- [ ] **Step 2: Verify RED failure**
- [ ] **Step 3: Wire `LibraryStore` and 17 `#[tauri::command]` handlers into `AppState`, `commands.rs`, and `lib.rs`**
- [ ] **Step 4: Verify `state_tests` passes**

### Task 5: Desktop Frontend Types, IPC Bridge, `LibraryPage` & `DetailPage` Integration (TDD)

**Files:**
- Create: `apps/desktop/src/types/library.ts`
- Test: `apps/desktop/src/pages/LibraryPage.test.tsx`
- Modify: `apps/desktop/src/lib/ipc.ts`
- Create: `apps/desktop/src/pages/LibraryPage.tsx`
- Modify: `apps/desktop/src/pages/DetailPage.tsx`
- Modify: `apps/desktop/src/App.tsx`

- [ ] **Step 1: Write failing Vitest tests in `LibraryPage.test.tsx`**
- [ ] **Step 2: Verify RED failure via Vitest**
- [ ] **Step 3: Implement types, Demo Mode/IPC bridge, `LibraryPage` (Shelf, Collections, Calendar, Stats, Import & Sync), `DetailPage` library status selector, and navbar `Library` route**
- [ ] **Step 4: Verify `typecheck` and Vitest pass**

### Task 6: Update `README.md` & Run Full Workspace Verification

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Update `README.md` Roadmap (`Plan 5 -> Implemented`) and Architecture tree (`crates/streambert-library`)**
- [ ] **Step 2: Run `typecheck`, Vitest, `npm run build`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, and `cargo test --workspace --offline`**
- [ ] **Step 3: Commit cleanly on a feature branch (do NOT push)**
