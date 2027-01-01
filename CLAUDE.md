# CLAUDE.md

Project guidelines and mandatory invariants for `Streambert-RS` (Rust workspace + Tauri v2 + React/TypeScript).

# MANDATORY: READ FIRST — STRICT PROJECT RULES

**These instructions are mandatory and must be read completely before performing any task. They are not optional suggestions.**

1. **Read this entire `CLAUDE.md` file before doing anything else.** Do not skip sections, skim through it, or rely on summaries from previous sessions.
2. Treat every rule, invariant, architecture boundary, and restriction in this document as binding.
3. Before modifying any file, inspect the relevant existing implementation and understand how it currently works. Do not make assumptions about the architecture, behavior, UI, or intended implementation.
4. Read every applicable document listed under `Context Pointers` before changing the corresponding area. These documents are mandatory reading when their conditions apply.
5. Check the existing project skills, instructions, and conventions relevant to the task before implementing changes. Follow them rather than introducing an unrelated approach.
6. Preserve existing functionality, architecture, security boundaries, and established behavior unless the task explicitly requires changing them.
7. **Never make unrelated changes.** Do not use a requested task as an excuse to refactor, redesign, reorganize, or rewrite unrelated parts of the project.
8. If a requested change conflicts with an existing invariant, investigate the conflict and choose the smallest safe solution. Do not silently remove or weaken an invariant.
9. Verify changes using the applicable checks listed in this document. Do not claim that something passed unless the corresponding check was actually executed successfully.
10. Before finishing, review the changes against this document and confirm that no existing features, invariants, or unrelated files were unintentionally affected.

**Execution rule:** Reading these instructions and the applicable context documents must happen before implementation. Do not start editing files first and read the guidelines afterward.

If a requirement is unclear, inspect the existing implementation and follow its established patterns. Do not invent a new architecture or design without a concrete reason.

## Context Pointers

- Read `README.md` for feature overview, setup prerequisites, and release packaging commands.
- Read `docs/superpowers/specs/2026-12-06-streambert-rust-spec.md` when changing core architecture, storage schemas, or major user flows. `docs/superpowers/archive/plans/` holds historical 2026-12-06 TDD plans for context only.
- Read `.github/workflows/ci.yml` and `.github/workflows/release.yml` before modifying build commands, target platforms, or Tauri bundle settings.

## Architecture Boundaries

- Keep catalog clients (TMDB, AniList), SQLite WAL persistence (`busy_timeout=5000`, `synchronous=NORMAL`, atomic backups), OS keyring `SecretStore` (`Zeroize` on `SecretString`, `ZeroizingString`-wrapped in-memory maps and compressed/encoded key buffers; `FallbackSecretStore` delete/set/migration cleanup must return an error unless every store deletion is confirmed; non-Windows `FileSecretStore` key files rely on enforced `0o600` permissions and are documented as such), RFC 8484 DoH resolver (TTL=0/absent uncached, short TTLs honored, max-only cap), shared SSRF/redirect/body-size `url_guard` (`UrlPolicy::PublicOnly` in production, `AllowLoopbackForTests` in `wiremock` tests), and discover/search logic in `crates/streambert-core`. Catalog cache failures are best-effort while upstream errors still propagate; AniList retries transport errors with bounded backoff, carries unvisited sequel-batch frontier IDs forward, and uses partial-expansion TTL when `/data/Page/media` is missing; TMDB validates episode-group IDs before URL/cache-key construction.
- Keep streaming, `librqbit` P2P magnet handling (per-instance `.session.lock` guards before stale session cleanup), FFmpeg SHA-256 verification/remuxing (`-protocol_whitelist`; remux child startup/shutdown waits bounded with kill and reap), loopback HTTP 206 server (`src/server/`, Host/CORS allowlist, no local `.m3u8`), Stremio Addon v1 client (HLS classification only from URL path extension; case-insensitive HTTP(S) logo schemes), subtitle conversion/extraction (VTT whitespace separators, exact `NOTE`/`STYLE` keywords preserving identifiers like `NOTEWORTHY`, `<br>` to newlines), intro skip, external players (`--` separator, case-insensitive scheme detection, Unix child reaping), and watch progress in `crates/streambert-media`.
- Keep persistent concurrent downloads, bandwidth throttling, priority/bulk queue controls, HTTP EOF/`ETag`/`If-Range` resume, bounded HLS prefetch with per-task quota reservations (`#EXT-X-MAP`/`#EXT-X-BYTERANGE` with 206 `Content-Range` and BYTERANGE validation, quota released on failure/cancel/drop), canonical media extension allowlist preservation for HTTP filenames, symlink/junction-resolved `download_dir` validation before creation and after creation, playlist-identity HLS checkpoints (discard stale `.part` when playlist URL/hash changes), `.twbak` backup-and-restore around finalize rename failures, quota-refresh race-safe snapshot accounting, bounded 3-attempt persistence write retries, resume status rollback on scheduling failure, P2P fastresume, and `download_dir` validation at startup, enqueue, and scheduling in `crates/streambert-downloads`.
- Keep Library 2.0 SQLite persistence (schema migrations through v5: v4 rewrites kindless canonical IDs to `ext:movie:`/`ext:tv:`/`custom:movie:`/`custom:tv:` while preserving collection links, and v5 hashes manual-title IDs with an 8-hex kind+lowercased-title digest and migrates legacy custom slugs; upserts reject changing an existing row's media kind), transactional importers preserving existing ratings/genres, PKCE OAuth/sync with refresh-token rotation, needs-reauth handling, paginated Trakt sync endpoints (`extended=progress` keeps watched shows Completed), rating clearing/coalescing, AniList account-name preservation after 401 refresh retry, cumulative multi-season AniList progress, watched-show Trakt completion/aired-episode mapping, the offline scrobble queue, and bounded retry persistence writes in `crates/streambert-library` (`src/oauth/scrobble.rs`).
- Keep `apps/desktop/src-tauri` as a thin Tauri IPC bridge (`src/commands.rs` with boundary validation including skip-segment/online-subtitle coordinates and IMDb IDs, `sanitize_ipc_error`, and `tokio::task::spawn_blocking` offloading for sync SQLite/keyring/IPC calls; `src/logging.rs` owning the shared IPC error sanitizer and unique 2 MiB-capped diagnostic exports; `src/state/mod.rs` with `Clone` `AppState`, Backup & Restore canonical SHA-256 v2 envelopes that validate `auto_backup_settings`, fail/roll back when `download_dir` is unavailable, and report incomplete rollbacks; TMDB token/cache mutation ordering; tracked and joined background tasks including magnet watchers; `AppState::shutdown()` hooked into `RunEvent::ExitRequested`/`Exit` in `src/lib.rs`). `apps/desktop/src-tauri/tests/ipc_command_parity.rs` guards command/IPC parity.
- Keep `apps/desktop/vite.config.ts` manual chunk splitting (`react-vendor`, `radix-ui`, `lucide`, `hls`), `React.lazy` secondary pages, and dynamic `import("hls.js")` intact so eager bundle chunks stay well under 500 kB.
- Mirror every new or changed Tauri command in `apps/desktop/src/lib/ipc.ts`, preserving both standalone `?demo=1` and in-app `setDemoPreview` fallback behavior where applicable (the parity integration test enforces this). Demo Mode library IDs stay kind-qualified and Demo backup export/restore mirrors the native v2 canonical sorted-key SHA-256 envelope.
- Keep `rust-version = "1.95"` and `edition = "2021"` aligned across all workspace crates. `rust-toolchain.toml` pins Rust `1.95.0` (components `clippy`, `rustfmt`); CI and release workflows install pinned `1.95.0` with a separate MSRV `cargo check --workspace --locked` job, and local verification uses `cargo +1.95.0`. `apps/desktop/package.json` requires Node `>=24` (`engines.node`), and CI/release pin Node 24.
- Keep `GPL-3.0-only` license metadata aligned across workspace Cargo manifests (`Cargo.toml` `[workspace.package]` + `license.workspace = true`), `apps/desktop/package.json`/lockfile, and `apps/desktop/src-tauri/tauri.conf.json` bundle metadata.

## Build & Verification Order

- Build frontend assets (`npm --prefix apps/desktop run build`) before running `cargo test --workspace` or `cargo build -p streambert-desktop` on a clean checkout: `tauri::generate_context!()` requires `apps/desktop/dist` to exist at compile time.
- On local Windows shells without MSVC on `PATH`, initialize Visual Studio 2022 Build Tools (`vcvars64.bat`) before running `cargo` or `tauri build` because native dependencies (`aws-lc-sys`, `libsqlite3-sys`) require `cl.exe`.
- Run all applicable checks before finishing a task (using `cargo +1.95.0` locally; CI uses pinned Rust `1.95.0`):
  - Frontend typecheck: `npm --prefix apps/desktop run typecheck`
  - Frontend tests: `npm --prefix apps/desktop run test`
  - Frontend bundle (when UI or Tauri config changes): `npm --prefix apps/desktop run build`
  - Release script syntax and tests (when `scripts/` changes): `node --check scripts/capture-screenshots.mjs`, `node --check scripts/verify-updater-pubkey.mjs`, `node --check scripts/verify-version-parity.mjs`, `node --check scripts/verify-licenses.mjs`, `node --check scripts/audit-rust.mjs`, and `node --test scripts/verify-updater-pubkey.test.mjs scripts/verify-version-parity.test.mjs scripts/capture-screenshots.test.mjs scripts/verify-licenses.test.mjs scripts/audit-rust.test.mjs`
  - Rust formatting & lints: `cargo +1.95.0 fmt --all -- --check` and `cargo +1.95.0 clippy --workspace --all-targets --locked -- -D warnings`
  - Dependency security and license audits (CI `security-audit` job): both `npm --prefix apps/desktop audit --omit=dev --audit-level=high` and full `npm --prefix apps/desktop audit --audit-level=high` are blocking; `node scripts/verify-licenses.mjs` validates every Cargo and npm license expression against the GPL-3.0-only-compatible allowlist and can emit `THIRD_PARTY_NOTICES.md`; `node scripts/audit-rust.mjs` derives every `cargo-audit --ignore` flag from `scripts/rustsec-ignores.json` (the single source of ignored advisory IDs and rationales) and asserts `zbus 4.4.0` / `zvariant 4.2.0` are absent from the Linux build graph (`--check-graph-only` skips cargo-audit).
  - Rust workspace tests (when Rust code changes; loopback `wiremock` tests require local loopback TCP access): `cargo +1.95.0 test --workspace --locked`
  - Desktop custom-protocol check: `cargo +1.95.0 check -p streambert-desktop --features custom-protocol --locked`
  - Updater pubkey parity (when updater config/scripts/release workflow changes): `node scripts/verify-updater-pubkey.mjs` (tag releases fail when `vars.TAURI_UPDATER_PUBKEY` is unset; non-tag runs skip)
  - Manifest version parity (when manifests, README, or release config change): `node scripts/verify-version-parity.mjs` (includes README version badge and `What's New in v<version>` heading)
- Build official Windows installers (NSIS `.exe` and WiX `.msi` into `target/release/bundle/`) with `npm --prefix apps/desktop run tauri -- build -- --locked` (CI also builds macOS `.dmg` and Linux `.AppImage`/`.deb` and publishes `SHA256SUMS.txt`; all cargo commands use `--locked` and CI gates `Cargo.lock` drift).
- Release workflow invariants (`.github/workflows/release.yml`): `release-preflight` checks syntax of all five release scripts, runs `scripts/verify-version-parity.mjs` (tag/manifest/README badge + What's New heading), requires `TAURI_SIGNING_PRIVATE_KEY` for any `v*` tag ref (push or `workflow_dispatch`), and verifies updater pubkey parity (`scripts/verify-updater-pubkey.mjs` with `IS_TAG_RELEASE`, which fails tag releases when `vars.TAURI_UPDATER_PUBKEY` is unset); `verify` runs the full CI matrix with pinned Node 24, pinned Rust `1.95.0`, `--locked` cargo commands, all five release script test files, license gate (generating `THIRD_PARTY_NOTICES.md` artifact), `scripts/audit-rust.mjs`, and checks tagged commits are reachable from `origin/main`; CI's `check-and-test` job runs `scripts/verify-version-parity.mjs`, `scripts/verify-updater-pubkey.mjs`, license/audit script tests, and a `Cargo.lock` drift gate, plus an `msrv` job runs `cargo check --workspace --locked` on 1.95.0; version parity is enforced in CI, `release-preflight`, and `build-release` via `scripts/verify-version-parity.mjs`, covering `package.json`, `package-lock.json`, `tauri.conf.json`, all five workspace package manifests, `streambert-*` entries in `Cargo.lock`, and README badge/heading; `build-release` verifies `Cargo.lock` with `cargo metadata --locked` before building and fails if the Tauri build modifies `Cargo.lock`, probes signing key identity (`--check-signing-key`) before building, and tag releases fail unless all three signed updater artifacts and `latest.json` exist; concurrent runs for the same ref serialize via the `release-${{ github.ref }}` concurrency group (`cancel-in-progress: false`). Unsigned builds are allowed only for non-tag `workflow_dispatch`.
- Updater public-key single source: `apps/desktop/src-tauri/tauri.conf.json` `plugins.updater.pubkey` is authoritative. Do not reintroduce a compile-time `TAURI_UPDATER_PUBKEY` env override; the release script cross-checks both the key id and full Ed25519 public-key bytes of the repo variable and signing key against the configured pubkey, and refuses tag releases when `vars.TAURI_UPDATER_PUBKEY` is unset.

## Playback, Subtitles & WebView2 Invariants

- Keep `additionalBrowserArgs` in `apps/desktop/src-tauri/tauri.conf.json` intact (`--disable-features=msWebOOUI,msPdfOOUI --disable-direct-composition-video-overlays --enable-blink-features=AudioVideoTracks`) without disabling `msSmartScreenProtection`: `--disable-direct-composition-video-overlays` prevents WebView2 hardware overlays from hiding fullscreen HUD controls and subtitles, and `--enable-blink-features=AudioVideoTracks` enables multi-audio track switching.
- Keep the strict `security.csp` in `apps/desktop/src-tauri/tauri.conf.json` intact (never revert to `"csp": null`), preserving `ipc:` / `http://ipc.localhost`, loopback media/connect, `youtube-nocookie.com` frames, and `object-src 'none'`.
- Keep `core:window:allow-set-fullscreen` and `core:window:allow-is-fullscreen` in `apps/desktop/src-tauri/capabilities/default.json`, and lock page scroll (`html`/`body` overflow) while the fullscreen player is open.
- Route multi-audio, non-AAC audio, or HEVC playback through `crates/streambert-media/src/ffmpeg.rs` (AAC audio + HEVC `hvc1` copy remux) and enforce a single enabled audio track in `apps/desktop/src/components/VideoPlayerModal.tsx` so multi-audio releases never mix tracks simultaneously.
- Keep embedded MKV subtitle extraction streaming progressively as WebVTT (`crates/streambert-media/src/subtitles.rs`), preserving VTT cue parsing for whitespace-only separators, exact `NOTE`/`STYLE`/`WEBVTT` keywords (identifiers like `NOTEWORTHY` stay cue IDs), and `<br>`/`<br/>` line breaks, and keep Online Subtitles (OpenSubtitles v3) rendered above the bounded scrollable Embedded Tracks list in `VideoPlayerModal.tsx`. Embedded subtitle auto-selection records handled only after activation succeeds so failures fall back to matching online subtitles.
- Serve local and `librqbit` magnet media through the `127.0.0.1` loopback HTTP 206 Range server (`crates/streambert-media/src/server/mod.rs`), and stop active torrent/FFmpeg child processes when playback closes. Bound remux FFmpeg startup/shutdown waits (2s timeout, then kill and reap) and lock live P2P session directories with `.session.lock` so cleanup cannot remove a live session.
- Keep disconnect detection in `server/transport.rs` and `server/remux.rs` observing Tokio read-close (`is_read_closed`) rather than peeking for empty buffers, so peer FIN behind pipelined keep-alive bytes is detected.
- Keep player behavior invariants in `VideoPlayerModal.tsx` and `src/components/player/`: Up Next countdown cancels on user play/seek; Tauri fullscreen state re-queries on OS/window resize/fullscreen changes; single-key shortcuts ignore focused interactive controls and ARIA roles while keeping Escape/Tab; pending watch-progress hydration never overwrites user playback/seek; Ctrl/Meta/Alt combinations stay untouched.

## UI & Design System Invariants

### Existing Design System Must Be Preserved

**The current UI/UX is the source of truth. Any UI/UX change must follow the project's existing visual language and established design patterns. Do not redesign or overhaul the interface unless the task explicitly requests a redesign.**

- Preserve the obsidian and warm brass theme tokens in `apps/desktop/src/styles/theme.css` (`--bg-void: #060709`, `--bg-surface: #101216`, `--bg-elevated: #181b21`, `--accent: #e1b866`, `"Bricolage Grotesque"` headings, `"Plus Jakarta Sans"` body).
- Keep `apps/desktop/src/pages/HomePage.tsx` sections as responsive poster grids with Continue Watching rather than horizontal scroll carousels.
- Keep season and episode browsing in `apps/desktop/src/pages/DetailPage.tsx` in its compact Netflix-inspired layout.

### Strict UI/UX Change Rules

1. **Inspect Before Designing:** Before changing any UI, inspect the existing page, related components, shared styles, theme tokens, and nearby UI implementations. Understand the current design before writing code.
2. **Follow Existing Patterns:** New or modified UI must visually and behaviorally match the existing application. Reuse established components, layouts, spacing, typography, colors, borders, radii, shadows, icons, and interaction patterns.
3. **No Unrequested Redesign:** Do not overhaul, modernize, restyle, restructure, or reinterpret existing pages just because a different design looks better to you.
4. **Minimal, Targeted Changes:** Only change the UI elements directly required by the task. Keep surrounding layouts, sections, component hierarchy, and existing visual behavior intact.
5. **Preserve Design Tokens:** Use the existing CSS variables and design tokens. Do not introduce arbitrary colors, fonts, spacing systems, gradients, shadows, or visual effects when equivalent project tokens or established styles already exist.
6. **Reuse Before Creating:** Prefer existing shared components and utilities. Do not create duplicate buttons, dialogs, cards, inputs, navigation elements, or other UI primitives when suitable components already exist.
7. **Preserve Page Consistency:** A new feature must look like a natural extension of its existing page, not a visually separate product or a new design system.
8. **Preserve Responsive Behavior:** Maintain existing responsive breakpoints, grid behavior, spacing, and mobile/desktop layouts. Do not introduce overflow, broken alignment, or unnecessary layout changes.
9. **Preserve Interactions:** Do not unintentionally change existing navigation, keyboard behavior, hover states, focus states, loading states, empty states, disabled states, animations, or other interaction patterns.
10. **Preserve Accessibility:** Maintain the project's existing accessibility conventions, including semantic elements, keyboard navigation, focus visibility, and appropriate ARIA attributes.
11. **Avoid Scope Creep:** Do not modify unrelated pages, shared components, global styles, or theme tokens to complete a localized UI task unless technically necessary.
12. **No Arbitrary Dependencies:** Do not add a new UI library, icon pack, styling framework, or animation dependency when the existing stack already provides the required functionality.
13. **Match Existing Visual Quality:** Avoid generic AI-generated UI patterns, unnecessary decoration, excessive gradients, oversized cards, random icons, inconsistent spacing, or visual elements that do not belong to the existing design language.
14. **Respect Existing Inconsistencies:** When multiple implementations exist, follow the closest relevant established pattern. Do not use a small UI task as an opportunity to normalize or redesign the entire application.
15. **Verify Visually:** For UI changes, inspect the resulting implementation and, where practical, run the application or use the existing screenshot workflow to verify that the changed UI matches the surrounding application.

### UI/UX Decision Rule

Before implementing a UI change, determine:

- What exact UI element or behavior needs to change?
- Which existing component or page provides the closest design reference?
- Which existing theme tokens and shared components should be reused?
- How can the requested change be implemented without disturbing unrelated UI?

**Default decision: Preserve the current design and make the smallest necessary change.**

Only perform a broader visual redesign when the user explicitly asks for one. A request to add a feature, fix a bug, improve functionality, or adjust a component does not automatically authorize redesigning the surrounding interface.

If the requested feature cannot reasonably fit the existing design, adapt the feature to the current design system first. Do not replace the design system to accommodate the feature.

## Security, Testing & Git Hygiene

- Store user tokens and credentials exclusively via `SecretStore` / OS keyring (`crates/streambert-core/src/secrets.rs`), redacted in `Debug` output; keep repository files, `.git/config`, and logs free of tokens, PATs, and API keys.
- Write deterministic, offline unit and integration tests using `InMemorySecretStore`, `tempfile`, and `wiremock` rather than live external APIs or real OS keychain writes. Timing-sensitive tests must use generous margins, timeout-bounded condition waits, or `tokio::time::pause` (never tight sub-second wall-clock assertions or fixed poll loops); `#205` and `#307` stabilized the remaining hotspots in `doh_tests.rs`, `catalog_tests.rs`, `downloads_tests.rs`, `media_tests.rs`, `discord_rpc_tests.rs`, `state_tests.rs`, and the paused-time `throttle` tests.
- Keep `target/`, `apps/desktop/dist/`, `.opencode/`, and local analysis caches (such as `graphify-out/`, excluded via `.git/info/exclude`) out of commits. `.gitignore` also covers generated Tauri schemas and local artifacts (`coverage/`, `*.log`, `*.tmp`, `*.bak`, `.env`, `*.tsbuildinfo`, `.DS_Store`).
- Prefer focused edits on touched files; avoid unrelated refactors or formatting churn outside the active task.
- Update `CHANGELOG.md` under `## [Unreleased]` for every user-facing feature, bug fix, security fix, or breaking change before committing or opening a PR, matching the existing Keep a Changelog entry format (issue number, affected files, and concrete behavior change).
- Do not weaken or delete a test to make a check pass; adjust tests that encode buggy behavior only with explicit justification (for example `#193` changing the expected fallback secret-delete error contract).
