# Plan 4: Offline Download Manager Implementation Plan

> **Archived historical plan:** Superseded by the current implementation; kept for historical context only. Checkboxes, task steps, and path references are not maintained. See [`docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`](../../specs/2026-12-06-streambert-rust-spec.md) for the current architecture.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans and superpowers:test-driven-development to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement a persistent, concurrent (`1x`–`4x`) offline download manager for HTTP and HLS streams in `crates/streambert-downloads`, wire it into Tauri IPC commands, and add the Downloads queue and Batch Season Download UI in `apps/desktop`.

**Architecture:** `streambert-downloads` owns SQLite job/settings persistence (`DownloadStore`), tool discovery (`ffmpeg` + `yt-dlp`), disk quota enforcement, resumable HTTP Range / HLS `.m3u8` download workers, and a Tokio `DownloadManager` queue coordinator. `apps/desktop/src-tauri` exposes the queue via 10 Tauri commands, and React (`DownloadsPage`, `BatchDownloadModal`, `StreamSourceModal`, `DetailPage`) renders live progress, controls, and offline playback integration.

**Tech Stack:** Rust 2021 (`tokio`, `reqwest` rustls-tls, `rusqlite` bundled WAL, `url`, `chrono`, `uuid`), Tauri v2, React 18 TypeScript, Vitest, `wiremock`, `tempfile`.

**Spec:** `docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`

## Global Constraints

- Rust edition `2021`, `rust-version = "1.89"`.
- Zero OpenSSL dependency on Windows: `reqwest` uses `default-features = false, features = ["rustls-tls", "json", "gzip"]`.
- SQLite uses `rusqlite` with `features = ["bundled"]` and WAL mode enabled on file-backed DBs.
- All tests are 100% offline and deterministic (`wiremock`, `tempfile`, `MemorySecretStore`, Vitest).
- Build `apps/desktop/dist` (`npm --prefix apps/desktop run build`) before `cargo test --workspace` or `cargo clippy --workspace --all-targets`.
- `cargo clippy --workspace --all-targets -- -D warnings` must pass with zero warnings.

## Review Focus

- HTTP Range `200 OK` fallback: when a `.part` file exists and server ignores `Range` by replying `200 OK`, truncate `.part` to 0 instead of appending duplicate bytes.
- Disk quota overflow: enforce `disk_quota_mb` both pre-flight (when `Content-Length` is known) and dynamically during chunked HTTP or multi-segment HLS streaming.
- Crash mid-download recovery: reopening `DownloadStore` resets any `Downloading` jobs to `Paused` so partial `.part` files resume cleanly without stuck slots.
- URL & path safety: reject non-`http`/`https` URLs (`file://`, `javascript:`) and sanitize filenames against `..`, slashes, control chars, and Windows reserved chars (`<>:"|?*`).
- Concurrency cap (`1x`–`4x`) under burst queueing: enforce `max_concurrent` strictly across simultaneous queued HTTP/HLS tasks without dropping queued items.

---

### Task 1: Crate Scaffold, Types, Sanitization, SQLite Store & Tool Detection

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/streambert-downloads/Cargo.toml`
- Create: `crates/streambert-downloads/src/error.rs`
- Create: `crates/streambert-downloads/src/types.rs`
- Create: `crates/streambert-downloads/src/store.rs`
- Create: `crates/streambert-downloads/src/tools.rs`
- Create: `crates/streambert-downloads/src/lib.rs`
- Test: `crates/streambert-downloads/tests/downloads_tests.rs`

- [ ] **Step 1: Write failing tests for URL validation, filename sanitization, SQLite crash recovery, and `yt-dlp` detection**
- [ ] **Step 2: Run `cargo test -p streambert-downloads --offline` and verify compilation/test failure**
- [ ] **Step 3: Implement `error.rs`, `types.rs`, `store.rs`, `tools.rs`, and `lib.rs`**
- [ ] **Step 4: Run `cargo test -p streambert-downloads --offline` and verify pass**

### Task 2: Quota Guard, Resumable HTTP Downloader & HLS `.m3u8` Downloader

**Files:**
- Create: `crates/streambert-downloads/src/quota.rs`
- Create: `crates/streambert-downloads/src/http_dl.rs`
- Create: `crates/streambert-downloads/src/hls/mod.rs`
- Test: `crates/streambert-downloads/tests/downloads_tests.rs`

- [ ] **Step 1: Write failing `wiremock` + `tempfile` tests for HTTP download/Range resume/`200` fallback, quota exceeded, and HLS master/media `.m3u8` segment downloads**
- [ ] **Step 2: Verify failing test run**
- [ ] **Step 3: Implement `quota.rs`, `http_dl.rs`, and `hls/mod.rs`**
- [ ] **Step 4: Verify passing test run**

### Task 3: Concurrent Tokio `DownloadManager` (`1x`–`4x`), Pause/Resume/Retry/Cancel

**Files:**
- Create: `crates/streambert-downloads/src/manager.rs`
- Modify: `crates/streambert-downloads/src/lib.rs`
- Test: `crates/streambert-downloads/tests/downloads_tests.rs`

- [ ] **Step 1: Write failing concurrency-cap, pause/resume, retry, and cancel cleanup tests**
- [ ] **Step 2: Verify failing test run**
- [ ] **Step 3: Implement `DownloadManager` scheduler and lifecycle methods**
- [ ] **Step 4: Verify all `streambert-downloads` tests pass and commit crate**

### Task 4: Tauri `AppState` & IPC Commands Integration

**Files:**
- Modify: `apps/desktop/src-tauri/Cargo.toml`
- Modify: `apps/desktop/src-tauri/src/state/mod.rs`
- Modify: `apps/desktop/src-tauri/src/commands.rs`
- Modify: `apps/desktop/src-tauri/src/lib.rs`
- Test: `apps/desktop/src-tauri/tests/state_tests.rs`

- [ ] **Step 1: Write failing `AppState` download integration test in `state_tests.rs`**
- [ ] **Step 2: Verify failure**
- [ ] **Step 3: Wire `DownloadManager` into `AppState`, `commands.rs`, and `lib.rs`**
- [ ] **Step 4: Verify `state_tests` passes**

### Task 5: Desktop Frontend Types, IPC Bridge, Downloads Page & Batch Season UI

**Files:**
- Create: `apps/desktop/src/types/downloads.ts`
- Modify: `apps/desktop/src/lib/ipc.ts`
- Create: `apps/desktop/src/pages/DownloadsPage.tsx`
- Create: `apps/desktop/src/components/BatchDownloadModal.tsx`
- Modify: `apps/desktop/src/components/StreamSourceModal.tsx`
- Modify: `apps/desktop/src/pages/DetailPage.tsx`
- Modify: `apps/desktop/src/App.tsx`
- Test: `apps/desktop/src/pages/DownloadsPage.test.tsx`

- [ ] **Step 1: Write failing Vitest suites in `DownloadsPage.test.tsx`**
- [ ] **Step 2: Verify failure via `npm --prefix apps/desktop run test`**
- [ ] **Step 3: Implement types, IPC/Demo bridge, `DownloadsPage`, `BatchDownloadModal`, and integrations in `StreamSourceModal`, `DetailPage`, and `App`**
- [ ] **Step 4: Verify `typecheck` and Vitest pass**

### Task 6: Update `README.md` & Run Full Workspace Verification

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Update `README.md` roadmap status and architecture tree for `crates/streambert-downloads`**
- [ ] **Step 2: Run `typecheck`, Vitest, `npm run build`, `cargo test --workspace --offline`, and `cargo clippy --workspace --all-targets --offline -- -D warnings`**
- [ ] **Step 3: Commit cleanly on a feature branch**
