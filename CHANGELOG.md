# Changelog

All notable changes to **Streambert-RS** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **#119 — Structured tracing instrumentation across the four core Rust crates** (`Cargo.toml`, `crates/streambert-{core,media,downloads,library}`, `apps/desktop/src-tauri/{Cargo.toml,src/logging.rs}`): Centralized `tracing` in `[workspace.dependencies]` and added structured `warn`/`error`/`debug` events at retry, timeout, fallback, and process-error boundaries (DoH singleflight/queries, TMDB/AniList retries and cache fallbacks, SecretStore/Discord IPC fallbacks, FFmpeg probing/remuxing/extraction, P2P magnet timeouts, HTTP/HLS/magnet download retries and quota/truncation checks, and OAuth callback/refresh/sync retries) without logging credentials or per-chunk hot paths, verified with end-to-end diagnostic log export tests.

### Security
- **#131 — Validate Stremio tracker URLs and magnet URI parameters against `UrlPolicy::PublicOnly` and `PrivacyFilter`** (`crates/streambert-core/src/{url_guard.rs,privacy.rs}`, `crates/streambert-media/src/{stremio.rs,torrent.rs}`, `crates/streambert-downloads/src/{types.rs,magnet_dl.rs,manager.rs}`, `apps/desktop/src-tauri/src/state/{mod.rs,media.rs,downloads.rs}`): Added `validate_url_with_schemes` and `validate_tracker_url` (with WHATWG non-special `udp://` host re-parsing so decimal, shorthand, and IPv6 literals are normalized consistently), expanded `PrivacyFilter` to evaluate `udp://` and `wss://` tracker URLs, enforced public-host checks in `stremio::is_valid_tracker_url`, rewrote `enrich_magnet_uri` / `sanitize_magnet_uri` to strip unsafe or blocked `tr`/`ws`/`xs`/`as` and `x.pe` parameters instead of forwarding raw query strings verbatim, and wired `PrivacyFilter` filtering and block recording into `fetch_stremio_streams`, `start_magnet_stream`, `enqueue_download`, and `DownloadManager` magnet workers.
- **#117 — Protect Windows `FileSecretStore` encryption key with DPAPI & surface fallback storage status** (`crates/streambert-core/{Cargo.toml,src/secrets.rs,tests/secrets_tests.rs}`, `apps/desktop/src-tauri/{src/state.rs,tests/state_tests.rs}`, `apps/desktop/src/{types/catalog.ts,lib/ipc.ts,pages/SettingsPage.tsx,pages/DetailAndSettings.test.tsx}`): Wrapped `.secrets.json.key` AES-256-GCM key bytes on Windows with user-scoped Windows DPAPI (`dpapi:v1:` prefix via `windows-dpapi`), automatically upgraded legacy v2 raw base64 `.key` files in place without losing stored tokens, added `SecretStorageBackend` reporting to `SecretStore` and `BootstrapStatus`, and surfaced an amber warning banner in Settings when `encrypted_file_fallback` is active.

### Added
- **#116 — React `ErrorBoundary` around root app, lazy routes, and `VideoPlayerModal`** (`apps/desktop/src/components/ErrorBoundary.tsx`, `apps/desktop/src/components/ErrorBoundary.test.tsx`, `apps/desktop/src/{main.tsx,App.tsx}`, `apps/desktop/src/pages/{DetailPage.tsx,DownloadsPage.tsx}`): Added a reusable obsidian/brass `ErrorBoundary` wrapping `<App />`, the `<Suspense>` route outlet, and both lazy `VideoPlayerModal` mounts with scoped recovery actions (`Reload App`, `Back to Home`, `Close Player`, `Try Again`), automatic reset on route or playback session changes, and diagnostic log export via `api.exportDiagnosticLogs()`.

### Fixed
- **#130 — Support demuxed HLS master playlists with external `#EXT-X-MEDIA:TYPE=AUDIO` renditions** (`crates/streambert-downloads/src/hls/{playlist.rs,mux.rs,mod.rs,tests.rs}`, `crates/streambert-downloads/src/manager.rs`): Extended master playlist parsing to resolve `#EXT-X-MEDIA:TYPE=AUDIO` renditions and `AUDIO="..."` groups (preferring `DEFAULT=YES`, then `AUTOSELECT=YES`, and excluding demuxed variants from single-URL selection), downloaded and muxed separate video and audio HLS streams via FFmpeg (`-c copy` with per-input `-protocol_whitelist` and `-format_whitelist`) when available, preferred muxed variants or returned `DownloadError::ToolMissing` instead of silently completing mute video files when FFmpeg is unavailable, wired `.audio.part` and `.mux.part` cleanup into `DownloadManager`, and added unit and integration tests.
- **#118 — Recover concurrent singleflight followers when a leader is cancelled** (`crates/streambert-core/src/catalog/tmdb.rs`, `crates/streambert-core/src/doh/resolver.rs`, `crates/streambert-core/tests/catalog_tests.rs`, `crates/streambert-core/tests/doh_tests.rs`): Re-checked the cache and boundedly re-elected a new singleflight leader (`MAX_SINGLEFLIGHT_RETRIES = 2`) when a waiting follower observes `RecvError::Closed` or `RecvError::Lagged(_)` in `TmdbClient::fetch_value` and `DohResolver::resolve_host`, preventing dropped callers from failing healthy concurrent requests.
- **Audio-copy remux track registration** (`apps/desktop/src-tauri/src/state.rs`, `crates/streambert-media/src/torrent.rs`): Wired `LocalMediaServer::set_token_audio_tracks` after `probe_media` in `register_local_media` and `MagnetStreamer::start_stream` so `/remux/{token}` uses `-c:a copy` (and `-bsf:a aac_adtstoasc` when needed) for browser-compatible audio tracks instead of re-encoding.
- **Async blocking offloading across download watcher, P2P setup, and subtitle IPC** (`crates/streambert-downloads/src/manager.rs`, `crates/streambert-media/src/torrent.rs`, `apps/desktop/src-tauri/src/commands.rs`): Offloaded `emit_snapshot_throttled`, `emit_snapshot_immediate`, `cleanup_stale_p2p_dirs`, and `convert_subtitle_text` onto `tokio::task::spawn_blocking`.

### Changed
- **#115 — Decompose monolith god nodes in Tauri `AppState`, `ipc.ts`, `VideoPlayerModal`, and `SettingsPage`** (`apps/desktop/src-tauri/src/state/{mod,catalog,media,downloads,library,oauth,backup,tests}.rs`, `apps/desktop/src/lib/{ipc,runtimeEnv}.ts`, `apps/desktop/src/lib/demo/{state,catalog,backup,runtime}.ts`, `apps/desktop/src/components/{VideoPlayerModal.tsx,player/*}`, `apps/desktop/src/pages/{SettingsPage.tsx,settings/*}`): Split `AppState` into seven domain submodules while keeping `crate::state::*` public APIs and all 78 Tauri commands unchanged, moved the Demo Mode and live-proxy runtime out of `ipc.ts` into a lazily imported `lib/demo/` bundle so production Tauri runs never initialize Demo Mode state, extracted focused hooks and HUD components from `VideoPlayerModal.tsx`, and split `SettingsPage.tsx` into six section components.
- **#114 — Share TTL-cached directory usage tracker with atomic chunk deltas across downloads** (`crates/streambert-downloads/src/{quota.rs,manager.rs,http_dl.rs,hls.rs,magnet_dl.rs,lib.rs}`, `crates/streambert-downloads/tests/downloads_tests.rs`): Replaced per-512 KiB and periodic full recursive `calculate_dir_usage_async` scans during active HTTP, HLS, and magnet downloads with a shared `DirUsageTracker` (`TrackedDir`) combining a 5-second TTL baseline, monotonic atomic byte-delta accounting (`record_written`/`record_reclaimed`), coalesced cold refreshes, and exact `refresh_usage_async` verification before quota rejections and finalization.
- **Download manager P2P cleanup & backup settings lookup** (`crates/streambert-downloads/src/{manager.rs,magnet_dl.rs}`, `apps/desktop/src-tauri/src/state.rs`): Removed the unused `DownloadManager::p2p_session` / `ensure_p2p_session` scaffolding and replaced `downloads.snapshot()` with `downloads.settings()` during backup restore pre-snapshots.

---

## [0.5.4] - 2026-12-10

PR [#98](https://github.com/Vhierly/Streambert-RS/pull/98) through PR [#111](https://github.com/Vhierly/Streambert-RS/pull/111) — SQLite Watch Progress Migration, Tauri Push Events, Parallel HLS & Media Server Keep-Alive, Hardware Encode/Copy Remux, Structured Diagnostics, TMDB Singleflight & Concurrency Fixes.

### Added
- **#85 — Persist `VideoPlayerModal` user preferences across episodes and sessions** (`apps/desktop/src/lib/playerPrefs.ts`, `apps/desktop/src/lib/playerPrefs.test.ts`, `apps/desktop/src/components/VideoPlayerModal.tsx`): Persisted player `volume`, `muted`, `playbackRate`, `subLangFilter`, and `subSizePx` to `localStorage` with bounded sanitization and applied hydrated values to the `<video>` element across episode/source transitions.
- **#79 (PR #105) — Bounded parallel HLS segment prefetching** (`crates/streambert-downloads/src/hls.rs`, `crates/streambert-downloads/tests/downloads_tests.rs`): Added bounded parallel HLS segment prefetching with ordered `.part` writes and an `#EXT-X-MAP` initialization segment cache.
- **#80 (PR #106) — Real-time Tauri push events & cached download scans** (`apps/desktop/src-tauri/src/{lib.rs,state.rs}`, `apps/desktop/src/pages/{DownloadsPage.tsx,LibraryPage.tsx,SettingsPage.tsx}`): Emitted real-time `downloads://snapshot`, `oauth://completed`, and `magnet://status` Tauri events and cached download tool and directory scans.
- **#81 (PR #107) — Browser-safe audio stream copy & hardware H.264 encoder probing** (`crates/streambert-media/src/{ffmpeg.rs,server.rs}`, `crates/streambert-media/tests/media_tests.rs`): Added browser-safe `-c:a copy` audio stream copy when codecs are already compatible and cached platform hardware H.264 encoder probing.
- **#82 (PR #108) — HTTP/1.1 keep-alive, media unregistration & LRU caps** (`crates/streambert-media/src/server.rs`, `crates/streambert-media/tests/media_tests.rs`): Added HTTP/1.1 keep-alive connection handling, `unregister_media_file` / `unregister_subtitle` lifecycle APIs, and `BoundedLruMap` caps to `LocalMediaServer`.
- **#83 (PR #109) — Schema v2 SQLite `watch_progress` table** (`crates/streambert-core/src/{db.rs,storage.rs}`, `apps/desktop/src-tauri/tests/state_tests.rs`): Migrated watch progress from the `settings` JSON blob to an indexed schema `v2` SQLite `watch_progress` table with automatic `v1` migration and backup compatibility.
- **#84 (PR #110) — Structured tracing & rotating diagnostic log files** (`apps/desktop/src-tauri/src/{logging.rs,commands.rs,lib.rs,state.rs}`, `apps/desktop/src/pages/SettingsPage.tsx`): Replaced detached `eprintln!` diagnostics with rotating, secret-redacting `tracing` log files and Settings diagnostic log export.
- **#86 (PR #111) — TMDB singleflight deduplication, SQLite TTL cache & shared DoH resolver** (`crates/streambert-core/src/{tmdb.rs,doh/resolver.rs}`, `apps/desktop/src-tauri/tests/state_tests.rs`): Added singleflight request deduplication, transient `GET` retries, and SQLite TTL caching to `TmdbClient`, and shared `Arc<DohResolver>` across HTTP clients.

### Changed
- **#87 — Tune Cargo `[profile.release]` and harden CI/release workflows** (`Cargo.toml`, `.github/workflows/ci.yml`, `.github/workflows/release.yml`): Added `[profile.release]` (`opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`), enabled pull-request concurrency cancellation in `ci.yml`, pinned all external GitHub Actions in both workflows to immutable commit SHAs, and added a pre-build version parity check in `release.yml` across `package.json`, `tauri.conf.json`, `Cargo.toml`, and `v*` tags.

### Fixed
- **#68 (PR #98) — `useAppUpdater` concurrency & stale native handle races** (`apps/desktop/src/lib/useAppUpdater.ts`, `apps/desktop/src/lib/useAppUpdater.test.ts`): Guarded concurrent updater checks/installs and closed superseded native `Update` handles cleanly.
- **#72 (PR #99) — `StreamSourceModal` leaked magnet & local playback cancellation guards** (`apps/desktop/src/components/StreamSourceModal.tsx`): Cleaned up leaked magnets on external player launch failure and guarded `handlePlayLocalPath` against modal close/cancellation races.
- **#73 (PR #100) — Persist OAuth `client_id` across restarts** (`crates/streambert-library/src/oauth.rs`, `apps/desktop/src-tauri/src/state.rs`): Persisted OAuth `client_id` across navigation and restarts and removed the `"streambert-client"` fallback.
- **#75 (PR #101) — OAuth PKCE session lifecycle & disconnect abort** (`crates/streambert-library/src/oauth.rs`, `apps/desktop/src-tauri/src/state.rs`): Fixed the `start_oauth_pkce` spawn-before-insert session leak race and aborted active OAuth listeners on `disconnect_cloud_provider`.
- **#76 (PR #102) — Invalidate `new_episodes_cache` on state mutations** (`apps/desktop/src-tauri/src/state.rs`, `apps/desktop/src-tauri/tests/state_tests.rs`): Invalidated `new_episodes_cache` across library, watch progress, backup restore, and TMDB config mutations.
- **#77 (PR #103) — Bounded media I/O reads & `ffmpeg_sem` subtitle gating** (`crates/streambert-media/src/{ffmpeg.rs,server.rs,subtitles.rs}`): Bounded non-2xx HTTP error reads, FFmpeg download size, and FFmpeg pipe reads, and gated `extract_embedded_subtitle` with `ffmpeg_sem`.
- **#78 (PR #104) — `VideoPlayerModal::handleSelectOnlineSub` race guards** (`apps/desktop/src/components/VideoPlayerModal.tsx`): Guarded online subtitle selection for request ordering, track deduplication, unmount cleanup, and embedded-stream cancellation.

---

## [0.5.3] - 2026-12-09

PR [#38](https://github.com/Vhierly/Streambert-RS/pull/38), PR [#59](https://github.com/Vhierly/Streambert-RS/pull/59), PR [#60](https://github.com/Vhierly/Streambert-RS/pull/60), PR [#61](https://github.com/Vhierly/Streambert-RS/pull/61), PR [#62](https://github.com/Vhierly/Streambert-RS/pull/62), PR [#63](https://github.com/Vhierly/Streambert-RS/pull/63), and PR [#64](https://github.com/Vhierly/Streambert-RS/pull/64) — In-App Auto-Updater, Security Hardening, Download/Media Lifecycles & Vitest 4 Upgrade.

### Added
- **#64 — Signed in-app GitHub Releases auto-updater** (`apps/desktop/src-tauri/{Cargo.toml,tauri.conf.json,capabilities/default.json,src/lib.rs}`, `apps/desktop/src/lib/{updater.ts,useAppUpdater.ts}`, `apps/desktop/src/{App.tsx,pages/SettingsPage.tsx}`, `.github/workflows/release.yml`): Added official Tauri v2 updater (`tauri-plugin-updater`) and process relaunch (`tauri-plugin-process`) integration with an embedded Minisign public key, silent startup update checks with a dismissible notification banner and Settings indicator dot, a **Software Updates** card in Settings (`Check for Updates`, release notes, download progress bar, **Download & Install**, and **Restart Now**), and automated `.sig` + `latest.json` release manifest generation (including macOS `app,dmg` updater tarballs) when `TAURI_SIGNING_PRIVATE_KEY` is configured.

### Fixed
- **#17 — Enforce Unix execute permissions (`0o755`) on FFmpeg downloads & binary discovery** (`crates/streambert-media/src/ffmpeg.rs`, `crates/streambert-downloads/src/tools.rs`): Checked executable mode bits (`mode & 0o111 != 0`) on Unix inside `resolve_ffmpeg_path` and `detect_yt_dlp_in_dirs`, applied `0o755` permissions in `ensure_ffmpeg_from_url`, and added `$HOME/.local/bin` to non-Windows `yt-dlp` search paths.
- **#29 — Gate dev CORS origins in release builds & tighten WebView CSP** (`crates/streambert-media/src/server.rs`, `apps/desktop/src-tauri/tauri.conf.json`): Guarded `:1420` and `:4173` dev/preview origins in `match_allowed_origin` behind `cfg!(debug_assertions)`, and removed wildcard `https:` from `img-src` and `http://localhost:*` from `media-src` and `connect-src`.
- **#34 — Add regression coverage for Tauri IPC contracts, path guards, FFmpeg remux & Discord reconnect** (`apps/desktop/src/lib/ipc.test.ts`, `apps/desktop/src-tauri/tests/state_tests.rs`, `crates/streambert-media/tests/media_tests.rs`, `crates/streambert-core/tests/discord_rpc_tests.rs`): Verified full `api.*` IPC command names and camelCase arguments, `downloads/.p2p` and system-path guards, `ensure_ffmpeg` offline lookup, disallowed remux protocols, `/extract-sub/` HTTP errors, and single-retry Discord `BrokenPipe` reconnection.
- **#58 — Resolve npm devDependency advisories & surface full audit in CI** (`apps/desktop/package.json`, `apps/desktop/package-lock.json`, `.github/workflows/ci.yml`): Upgraded `vitest` to `^4.1.12` (removing vulnerable `@vitest/mocker` and `tinypool` transitive dependencies with `0` audit advisories under Node 20 compatibility) and added a non-blocking full `npm audit --audit-level=high` step in CI.
- **#45 — Force container remux & ensure FFmpeg for `.ts`, `.m2ts`, `.avi`, and `.mkv`** (`crates/streambert-media/src/{ffmpeg.rs,torrent.rs}`, `apps/desktop/src-tauri/src/state.rs`): Added `container_requires_remux` so `.ts`, `.m2ts`, `.avi`, and `.mkv` files always set `needs_audio_remux = true` across `register_local_media` and `MagnetStreamer::start_stream`, and ensured `register_local_media` resolves or provisions FFmpeg when unset.
- **#27 — Verify MPEG-TS sync bytes & enforce path guards in `launch_external_player`** (`crates/streambert-media/src/server.rs`, `apps/desktop/src-tauri/src/state.rs`): Verified `0x47` MPEG-TS / BDAV packet sync bytes for `.ts` and `.m2ts` files inside `LocalMediaServer::register_media_file`, and enforced `validate_local_media_path` for local file targets in `AppState::launch_external_player`.
- **#26 — Offload `check_new_episodes` SQLite reads & guard/throttle download progress updates** (`apps/desktop/src-tauri/src/state.rs`, `crates/streambert-downloads/src/{store.rs,http_dl.rs,hls.rs,magnet_dl.rs}`): Moved `library.list_entries` and `read_all_watch_progress` in `check_new_episodes_on_date` into `tokio::task::spawn_blocking`, added `DownloadStore::update_job_progress` (`WHERE id = ?1 AND status = 'downloading'`) for HTTP, HLS, and magnet progress flushes, and throttled HLS segment progress flushes (`250ms` / `256 KiB`).
- **#28 — Block OS system and internal `data_dir` paths in `validate_and_prepare_download_dir`** (`crates/streambert-downloads/src/manager.rs`): Rejected OS system directories, `data_dir` root, `bin/`, `backups/`, and `downloads/.p2p/` (both before creation and after canonicalization) while allowing external folders and `data_dir/downloads`.
- **#33 — Concurrent `DownloadManager::shutdown` grace window & graceful magnet session stops** (`crates/streambert-downloads/src/{manager.rs,magnet_dl.rs}`): Awaited all active worker `JoinHandle`s concurrently in a `JoinSet` under a shared `SHUTDOWN_GRACE_PERIOD`, and bounded `session.stop().await` (`1s` timeout) on magnet pause, cancel, and completion before releasing directory handles.
- **#35 — Prune expired cache on startup & batch Stremio privacy transactions** (`crates/streambert-core/src/privacy.rs`, `apps/desktop/src-tauri/src/state.rs`): Triggered `Storage::prune_expired_cache` during `AppState` initialization and added `check_and_record_urls` so `fetch_stremio_streams` normalizes custom rules once and persists all blocked stats in one SQLite transaction.
- **#44 — Release torrent `FileStream` permits on client disconnect or read stall** (`crates/streambert-media/src/server.rs`): Raced `wait_for_client_disconnect` and a `45s` `STREAM_READ_IDLE_TIMEOUT` inside `stream_file_range_with_idle_timeout` so dropped `/torrent/{token}` HTTP range requests cancel stalled reads and release `librqbit` `BlockingSpawner` semaphore permits promptly.
- **#30 — Prioritize managed `app_data_dir/bin` over `PATH` and `C:\ffmpeg\bin` for FFmpeg discovery** (`crates/streambert-media/src/ffmpeg.rs`): Checked `app_data_dir/bin` before `PATH` and fallback directories in `resolve_ffmpeg_path`, removed `current_exe().parent()` sibling lookup, and ordered `C:\Program Files\ffmpeg\bin\ffmpeg.exe` ahead of `C:\ffmpeg\bin\ffmpeg.exe` in Windows fallbacks.
- **#46 — Cancel in-flight magnet starts on modal close or shutdown** (`crates/streambert-media/src/torrent.rs`, `apps/desktop/src/components/StreamSourceModal.tsx`): Added generation-based `watch::Sender` cancellation and a `shutting_down` flag in `MagnetStreamer` so `stop_all` and `shutdown` abort `start_stream` without waiting behind `start_lock`, and guarded `handlePlayMagnet` / `handleExternalMagnet` with `openRef` / `reqIdRef` checks that stop stale resolved tokens.
- **#47 — Keep `Escape`, `Tab` trap, and shortcuts active on player Volume slider & make hidden HUD `inert`** (`apps/desktop/src/components/VideoPlayerModal.tsx`, `apps/desktop/src/lib/gamepad.ts`): Allowed `Tab` focus trapping, `Escape`, and non-arrow playback shortcuts when `<input type="range" aria-label="Volume">` is focused, applied the `inert` attribute to top and bottom HUD bars while hidden, and excluded `[inert]` descendants from `Tab` and `collectVisibleFocusables`.
- **#31 — Concurrent OAuth callback handling, `SecretString` wrapping & IPC error sanitization** (`crates/streambert-library/src/oauth.rs`, `apps/desktop/src-tauri/src/{commands.rs,state.rs}`): Served OAuth callback connections concurrently in a bounded `JoinSet`, wrapped `PendingOAuthSession.verifier` and synced OAuth tokens in `SecretString`, converted `clear_watch_progress` to `async` with `run_blocking_result`, and routed `check_new_episodes` errors through `sanitize_ipc_error`.
- **#51 — Dedicated download HTTP timeouts & bounded `206` retry resets** (`crates/streambert-core/src/doh/resolver.rs`, `apps/desktop/src-tauri/src/state.rs`, `crates/streambert-downloads/src/http_dl.rs`): Built a download-specific HTTP client with a `15s` connect timeout, a `30s` read timeout, and no total body deadline, and reset retry attempts on forward progress across bounded `206` slices and up to `16` stream errors.
- **#54 — Original magnet `.p2p` directory cleanup after folder changes** (`crates/streambert-downloads/src/manager.rs`): Resolved `.p2p/{id}` cleanup paths from `job.output_path.parent()` before falling back to `settings.download_dir`, so canceling or removing a magnet after changing the download folder removes its original temp directory.
- **#41 — Strict backup settings validation, restore rollback & startup fallbacks** (`apps/desktop/src-tauri/src/state.rs`): Rejected `null` and wrong-typed schemas for all six known settings keys during backup validation, rolled back all databases if `DiscordRpcSettings::load` fails on restore, and fell back to defaults when stored settings JSON is corrupted during startup or bootstrap.
- **#43 — Serialize backup export against concurrent restores** (`apps/desktop/src-tauri/src/state.rs`): Acquired `backup_restore_lock` inside `export_app_backup_blocking` so concurrent exports cannot capture torn multi-database state while a restore is running.
- **#39 — Disable download controls until initial snapshot loads** (`apps/desktop/src/pages/DownloadsPage.tsx`): Disabled the `1x`–`4x` concurrency buttons and `Settings & Tools` button while `snapshot` is `null`, preventing early clicks from writing default settings.
- **#48 — Guard gamepad navigation while modals or player are open** (`apps/desktop/src/App.tsx`): Ignored gamepad tab-cycling (`LB`/`RB`) and search (`Y`) triggers while the search modal, token modal, any dialog, or the video player is open.
- **#49 — Refresh add-ons, Continue Watching & download count after restore** (`apps/desktop/src/pages/SettingsPage.tsx`, `apps/desktop/src/App.tsx`): Reloaded Stremio add-ons, Continue Watching, and the download badge count immediately after a backup restore.
- **#40 — AniList fallback title retries on `404` / GraphQL `Not Found`** (`crates/streambert-core/src/catalog/anilist.rs`): Continued trying `fallback_titles` after HTTP `404` or GraphQL `Not Found` misses and skipped blank primary titles when a non-blank fallback exists.
- **#42 — Normalize Stremio add-on URLs before privacy filtering** (`apps/desktop/src-tauri/src/state.rs`): Normalized `stremio://` and scheme-less add-on URLs to `https://` before applying `PrivacyFilter`, preventing ad and tracker domains from bypassing privacy blocking.
- **#50 — Resolve signed-in AniList viewer ID before library sync** (`crates/streambert-library/src/oauth.rs`): Queried `Viewer { id }` before `MediaListCollection` instead of sending a hardcoded `userId: 0`, fixing AniList library sync for signed-in accounts.
- **#52 — Strip UTF-8 BOM & enforce `#EXTM3U` on HLS playlists** (`crates/streambert-downloads/src/hls.rs`): Stripped leading UTF-8 BOMs and required an `#EXTM3U` header before parsing HLS playlists, rejecting malformed responses early.
- **#53 — Truncate `.part` on mid-stream HLS segment & init write errors** (`crates/streambert-downloads/src/hls.rs`): Unconditionally truncated and flushed `.part` back to its pre-segment length whenever an HLS segment or `#EXT-X-MAP` init write fails mid-stream, preventing corrupted partial writes on resume.
- **#55 — Map AniList `REPEATING` & Trakt `rewatching` to `Watching`** (`crates/streambert-library/src/types.rs`): Mapped AniList `REPEATING` and Trakt `rewatching` entries to `LibraryStatus::Watching` so active rewatches are preserved.
- **#56 — Avoid duplicate OAuth refresh when access token is missing** (`crates/streambert-library/src/oauth.rs`): Performed a single OAuth token refresh when the access token is missing and stored token metadata is already expired.
- **#57 — Checked `u64` math & bounds checks in HTTP `206` parsing** (`crates/streambert-downloads/src/http_dl.rs`): Used checked `u64` arithmetic with `u64::MAX` and `Content-Range` total bounds checks when parsing HTTP `206 Partial Content` headers, preventing integer overflow on oversized responses.
- **#11 — Bounded HLS streaming & strict HTTP `206` range checks** (`crates/streambert-downloads/src/hls.rs`): Replaced unbounded `resp.text()` / `resp.bytes()` buffering with `resp.chunk()` streaming capped at `8 MiB` for playlists and `128 MiB` for segments / `200 OK` fallback reads, stopped `200 OK` byte-range fallback reads once the target slice completes, and validated HTTP `206 Partial Content` length and `Content-Range` consistency to reject truncated segments.
- **#12 — Atomic `#EXT-X-MAP` init segment commits** (`crates/streambert-downloads/src/hls.rs`): Fetch both the optional `#EXT-X-MAP` init segment and media segment before disk-quota checks and file writes, rolling back with `set_len` and deferring `written_map` updates until both succeed so pause, error, or quota retries never duplicate init headers.
- **#13 — HTTP `200 OK` restart quota & validator reset** (`crates/streambert-downloads/src/http_dl.rs`): Always subtract truncated `.part` `existing_len` from `disk_used_at_start` and clear stale `ETag` / `Last-Modified` validators when falling back to a full `200 OK` restart.
- **#14 — Synchronized magnet output alignment & worker cleanup guards** (`crates/streambert-downloads/src/{magnet_dl.rs,manager.rs}`): Replaced overwrite-prone `fs::rename` with `fs::hard_link` / `OpenOptions::create_new(true)` completion moves and `AlreadyExists` re-alignment retries, added synchronized `align_job_output_path` / `align_active_job_output_path`, and shared `cleaning_paths` reservations (`CleaningPathGuard`) across `enqueue_batch`, `cancel`, `remove`, and worker cleanup.
- **Exiting-worker `retry()` & `remove()` races** (`crates/streambert-downloads/src/{manager.rs,store.rs}`): Added `WorkerIntent::CancelAndRequeue`, allowed `DownloadManager::retry()` while an exiting worker is still draining `coord.active` (while rejecting duplicate concurrent retries), synchronously deleted finalized output files on `remove(id, true)` for completed jobs, and made `DownloadStore::update_job()` preserve monotonic `retries = MAX(retries, ?7)`.
- **#7 — Windows Discord RPC named-pipe timeouts & `clear_activity()` race** (`crates/streambert-core/src/discord_rpc.rs`, `crates/streambert-core/Cargo.toml`): Implemented safe Tokio `WindowsPipeTransport` with a 2s `IPC_IO_TIMEOUT` (zero `unsafe`), constructed `tokio::time::timeout` inside `rt.block_on(async { ... })`, held `io_guard` across post-I/O state validation, and ensured `connected = false` when `stale_or_disabled` races with `clear_activity()` or `apply_settings(disabled)`.
- **#21 — Domain-based DoH probe & fresh client** (`crates/streambert-core/src/doh/resolver.rs`, `apps/desktop/src-tauri/src/state.rs`): Switched `DEFAULT_PROBE_URL` from `https://1.1.1.1/cdn-cgi/trace` to `https://one.one.one.one/cdn-cgi/trace` and built a fresh `reqwest::Client` from active `DohSettings` in `AppState::test_doh_connection` so probes exercise `DohResolver`.
- **#22 — Clamp `ReleaseDateDesc` upper bound to `today_ymd`** (`crates/streambert-core/src/discover.rs`, `apps/desktop/src/lib/ipc.ts`): Clamped the upper release-date filter bound to `today_ymd` when sorting by `ReleaseDateDesc`, even when year or ongoing-decade presets are selected.

### Changed
- **#32 — Fork-PR safe CI security audit & per-format release verification** (`.github/workflows/ci.yml`, `.github/workflows/release.yml`): Removed `checks: write` in `ci.yml`, switched `security-audit` to `taiki-e/install-action@cargo-audit` + `cargo-audit audit --ignore RUSTSEC-2026-0293`, passed explicit per-OS `--bundles` (`nsis,msi`, `dmg`, `appimage,deb`) in `release.yml`, and verified every expected installer glob produces non-empty artifacts.

---

## [0.5.2] - 2026-12-07

PR [#37](https://github.com/Vhierly/Streambert-RS/pull/37) — Wave 2A: Playback, Anime Metadata & Resume Polish.

### Fixed
- **#10 — Multi-hop AniList sequel chains & locale cache separation** (`crates/streambert-core`, `apps/desktop/src-tauri/src/state.rs`): Traversed AniList `SEQUEL` edges across multi-hop chains via batched `Page(id_in)` queries so Season 3+ metadata, `mal_id` mappings, airing countdowns, and `RELEASING` cache TTLs are preserved; forwarded TMDB `original_title` / `original_name` fallbacks and guarded live responses with `has_title_mismatch_any` before caching; namespaced AniList cache keys by TMDB `MediaKind` (`movie` vs `tv`).
- **#20 — Preserve position across AAC remux toggles & prevent progress clobber** (`apps/desktop/src/components/VideoPlayerModal.tsx`): Preserved the active playback timestamp through `switchRemuxMode` when toggling AAC Audio Remux in Settings or error recovery (*Try direct stream* / *Try AAC remux*), and gated watch-progress saves on `resumeHydratedRef` / `pendingHydratedRemuxOffsetRef`.
- **#23 — Forward `malId` for P2P magnet & local playback** (`apps/desktop/src/components/StreamSourceModal.tsx`): Included `malId` in `handlePlayMagnet` and `handlePlayLocalPath` so AniSkip intro/outro skipping works across P2P magnet and local file sources.
- **#24 — Prefer exact `video.duration` over TMDB hint** (`apps/desktop/src/components/VideoPlayerModal.tsx`): Prioritized measured `video.duration` over TMDB `durationHintSecs` and retained unclamped raw `skipSegments` for accurate Skip Outro / auto-next triggers.
- **#25 — Season-scoped `nextEpisodeAfterActive` & resume sync** (`apps/desktop/src/pages/DetailPage.tsx`): Filtered next-episode candidates by active `season_number` and synced `selectedSeason` when launching from the hero `Resume S{n} E{m}` button.
- **#16 — Strip Windows verbatim `\\?\` prefix for external players** (`crates/streambert-media/src/external.rs`): Normalized local file paths (stripping `\\?\` and mapping `\\?\UNC\` to `\\server\share`) before invoking VLC or MPV.

---

## [0.5.1] - 2026-12-07

PR [#2](https://github.com/Vhierly/Streambert-RS/pull/2) & PR [#36](https://github.com/Vhierly/Streambert-RS/pull/36) (`4f35bf2`) — Security Hotfix, SkipDB, New Episodes & Release Countdowns.

### Added
- **SkipDB + AniSkip v2 + TheIntroDB integration**: Added `skipdb.tv` segment lookup, automatic AniList `idMal` resolution, `skipSafety` EOF clamping, and resilient subtitle state preservation during skips (`#2`).
- **New episode checker & countdown badges**: Added background `check_new_episodes` with 15-minute caching, a **Checking for new episodes...** indicator, a Home **New episodes** shelf, Library new-episode badges, and live **Unreleased** / `Tomorrow` / `In Xd` countdown badges cross-checked against AniList airing schedules (`#2`).
- **Watch history clearing & isolated dev profile**: Added a one-click **Clear watch history** button in Settings and separated debug app data into a `dev/` subfolder (`#2`).

### Security
- **#4 — Enforce DNS policy resolver when DoH is disabled & on custom DoH**: Added `PolicyDnsResolver` and HTTPS-only redirect validation (`safe_redirect_policy_with_https`) across direct connections and `DohResolver`'s internal HTTP client (`crates/streambert-core/src/{url_guard.rs,doh/resolver.rs}`).
- **#5 — Encrypt `FileSecretStore` at rest & preserve keyring errors**: Upgraded fallback token storage to AES-256-GCM authenticated encryption with atomic `0o600` file creation, symlink rejection, legacy plaintext migration, removal of unconditional plaintext mirroring on `FallbackSecretStore::set()`, and primary keyring error preservation on `delete()` (`crates/streambert-core/src/secrets.rs`).
- **#18 — Restrict FFmpeg `-protocol_whitelist` & `-format_whitelist`**: Scoped FFmpeg protocol whitelists to `file,pipe` (local files) and loopback-only `http,tcp,pipe` (rejecting non-loopback/remote URLs) with explicit `-format_whitelist` across probe, remux, and subtitle extraction (`crates/streambert-media/src/ffmpeg.rs`).
- **Dependency advisory `RUSTSEC-2026-0649`**: Updated `serde_json` to `1.0.157`.

### Fixed
- **#3 — React Rules of Hooks crash in `DetailPage`**: Fixed hook call ordering across Person and Movie/TV route transitions (`apps/desktop/src/{App.tsx,pages/DetailPage.tsx}`).
- **#6 — Preserve user data in Windows NSIS post-uninstall hook**: Removed `$APPDATA\com.streambert.rs` deletion from `NSIS_HOOK_POSTUNINSTALL`, scoping cleanup strictly to disposable `$TEMP\streambert-rs-p2p` (`apps/desktop/src-tauri/windows/installer-hooks.nsh`).
- **#8 — Fix FFmpeg 6-permit semaphore leak**: Added client-disconnect racing, bounded child termination (`terminate_ffmpeg_child`), and idle timeouts (`45s` remux / `300s` subtitle) in `crates/streambert-media/src/server.rs`.
- **#9 — Enable P2P MKV seeking/resuming past `0.5s`**: Passed `-seekable 1 -multiple_requests 1` when `start_secs > 0.5` while keeping `-seekable 0` on initial sequential playback start (`crates/streambert-media/src/{ffmpeg.rs,server.rs}`).
- **#15 — Atomic multi-DB backup restore & DoH validation**: Added `DohSettings::validate()`, early `doh_settings` / `discord_rpc_settings` validation in `parse_and_validate_app_backup()`, `backup_restore_lock` serialization with full multi-DB rollback, and resilient startup DoH fallback (`apps/desktop/src-tauri/src/state.rs`).
- **#19 — Embedded subtitle freeze on Off/`c`, cue deduplication & seek gaps**: Added `mergeVttTracks`, disjoint `SubtitleCoverageRange` tracking (`skipSafety.ts`), unified embedded track activation (`VideoPlayerModal.tsx`), and season/episode-keyed modal state resets (`DetailPage.tsx`).
- **OS Keychain token persistence**: Enabled `keyring` OS backends (`windows-native`, `apple-native`, `sync-secret-service`) so TMDB tokens persist reliably across app restarts (`#2`).

---

## [0.5.0] - 2026-12-06

PR [#1](https://github.com/Vhierly/Streambert-RS/pull/1) — Production-Grade Enhancement & Hardening.

### Added
- Checksummed v2 JSON Backup & Restore in Settings (`Merge` / `Full Replace` preview and automatic pre-restore safety JSON + SQLite `VACUUM INTO` backups).
- Route-level `React.lazy` code splitting and manual Vite vendor chunks (`react-vendor`, `radix-ui`, `lucide`, dynamic `hls.js`).
- Automated `npm audit --omit=dev --audit-level=high` and RustSec advisory checks in GitHub Actions CI.

### Changed & Security
- Offloaded synchronous SQLite queries and OS keyring calls onto Tokio `spawn_blocking` workers with WAL concurrency tuning (`busy_timeout=5000`, `synchronous=NORMAL`).
- Hardened graceful `AppState::shutdown()` draining downloads, BitTorrent sessions, loopback media server, OAuth listeners, and Discord Rich Presence on exit.
- Enforced workspace-wide `UrlPolicy::PublicOnly` SSRF/redirect guards, strict WebView2 Content Security Policy (`security.csp`), `Zeroize` on `SecretString`, upgraded `rusqlite` to `0.41` (`RUSTSEC-2026-0459`), and isolated Cargo CI caches by OS.

### Fixed
- Hardened HTTP Range resume (`ETag`/`Last-Modified` checks, HTTP `416` handling, truncated EOF detection), bounded HLS segment retries, single-track FFmpeg AAC remux selection, SHA-256 verification for managed FFmpeg downloads, Windows BitTorrent early-cancel cleanup races, and transactional rollbacks for IMDb/Letterboxd/MAL importers.

---

## [0.2.0] - 2026-12-06

Plans 4–6 — Offline Downloads, Library 2.0, Privacy & Desktop Polish.

### Added
- **Offline Download Manager** (`crates/streambert-downloads`): Concurrent `1x`–`4x` Tokio download queue with SQLite persistence, resumable HTTP Range downloads, HLS `.m3u8` master/media segment downloads, permanent `librqbit` P2P magnet downloads, disk quota guard, `ffmpeg`/`yt-dlp` binary detection, Downloads UI page, and batch season queue controls.
- **Library 2.0 & Cloud Sync** (`crates/streambert-library`): Five-status Library shelf, custom collections, airing calendar, watch statistics, IMDb/Letterboxd CSV & MyAnimeList XML importers, and loopback OAuth 2.0 PKCE sync for AniList & Trakt.tv.
- **Privacy, PiP, Gamepad & Discord RPC**: Request-level ad/tracker privacy filter with persistent block counter, Picture-in-Picture pop-out & always-on-top mini mode, modal-scoped spatial gamepad navigation, zero-config Discord Rich Presence IPC (`Watching` status + cover art), compact episode range picker for long seasons, and cross-platform Windows/macOS/Linux GitHub Actions CI & Tauri installer workflows.

---

## [0.1.0] - 2026-12-06

Plans 1–3 — Initial Release.

### Added
- **Core Catalog & Anti-ISP DoH Engine** (`crates/streambert-core`): SQLite WAL storage + automated backups, OS keyring `SecretStore`, RFC 8484 DNS-over-HTTPS wire codec & resolver, Explore/Discover query builder, Smart Search classifier, and TMDB + AniList clients with stale-cache fallback.
- **Desktop Shell & Cinema UI** (`apps/desktop`): Tauri v2 backend + React/TypeScript cinema UI (Home with Continue Watching grids, Explore, Smart Search `Ctrl+F`, Netflix-inspired Media Detail + AniList seasons + Episodes + Cast filmography, Settings with live DoH latency probe), offline Demo Mode (`?demo=1`), and Playwright screenshot CLI (`scripts/capture-screenshots.mjs`).
- **Streaming & Playback Pipeline** (`crates/streambert-media`): Loopback HTTP 206 Range media server, sequential `librqbit` P2P magnet streaming, FFmpeg AAC & HEVC `hvc1` remuxing, Stremio Addon v1 client, OpenSubtitles v3 & progressive embedded MKV WebVTT subtitle extraction, intro skip support, external MPV/VLC launcher, YouTube trailer modal, and `hls.js` desktop video player.

[Unreleased]: https://github.com/Vhierly/Streambert-RS/compare/v0.5.4...HEAD
[0.5.4]: https://github.com/Vhierly/Streambert-RS/compare/v0.5.3...v0.5.4
[0.5.3]: https://github.com/Vhierly/Streambert-RS/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/Vhierly/Streambert-RS/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/Vhierly/Streambert-RS/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/Vhierly/Streambert-RS/compare/v0.2.0...v0.5.0
[0.2.0]: https://github.com/Vhierly/Streambert-RS/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Vhierly/Streambert-RS/releases/tag/v0.1.0
