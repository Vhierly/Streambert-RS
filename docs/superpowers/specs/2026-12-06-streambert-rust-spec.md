# Streambert-RS Specification

**Date:** 2026-12-06
**Last updated:** 2027-01-01
**Target Reference:** `Vhierly/streambert` v3.0.7 (Electron + React + Vite)
**Target Implementation:** Rust Cargo Workspace + Tauri v2 + React TypeScript

## 1. Overview & Architecture

Streambert-RS is a cross-platform desktop application for discovering, organizing, streaming, and downloading movies, TV series, and anime with zero telemetry and zero tracking.

The backend runs as a modular Rust Cargo workspace embedded inside a Tauri v2 desktop shell, paired with a React TypeScript frontend rendered via the OS WebView (WebView2 on Windows).

### Workspace Layout

```text
streambert-rs/
├── Cargo.toml                         # Workspace manifest (resolver = "2")
├── docs/superpowers/
│   ├── specs/                         # Architecture specification (current reference)
│   └── archive/plans/                 # Historical 2026-12-06 TDD plans (archived, unmaintained)
├── crates/
│   ├── streambert-core/               # Storage, secrets, DoH, URL guard, Discover, TMDB & AniList
│   ├── streambert-media/              # Loopback HTTP 206 server, librqbit P2P, FFmpeg remux, Stremio v1, subtitles, IntroSkip
│   ├── streambert-downloads/          # Tokio download queue (1x-4x), HLS/HTTP/P2P downloads, yt-dlp/ffmpeg detection
│   └── streambert-library/            # Library 2.0, collections, calendar, stats, CSV/XML import, OAuth PKCE + scrobble
└── apps/
    └── desktop/                       # Tauri v2 shell, IPC commands, ad/tracker filter, PiP, Discord RPC, UI
```

### Ethical & Scope Boundaries

- **Included:** Metadata catalogs (TMDB, AniList), Explore/Discover filters, Smart Search, DNS-over-HTTPS (DoH), secure OS Keychain secret storage with DPAPI/AES-256-GCM file fallback, SQLite persistence (schema v2 `watch_progress`), scheduled SHA-256-verified backups, Stremio Addon Protocol v1 client, custom loopback HTTP 206 Range media server, `librqbit` P2P magnet streaming, FFmpeg hardware-probe remuxing, OpenSubtitles v3 and embedded MKV WebVTT subtitles, AniSkip/TheIntroDB markers, concurrent download queue (user-supplied or addon-resolved streams, optional `yt-dlp`/`ffmpeg`), Library 2.0, OAuth 2.0 PKCE sync (AniList/Trakt), ad/tracker blocking, PiP, and Discord Rich Presence.
- **Excluded:** Hardcoded piracy scrapers, unlicensed torrent indexers (no YTS, EZTV, AnimeTosho, HiAnime), or third-party piracy embed lists.

## 2. Six-Plan Roadmap

1. **Plan 1 (`streambert-core`):** Cargo workspace, SQLite WAL storage schema v2 with `watch_progress` migration and SHA-256-verified scheduled backups, `SecretStore` (OS Keychain, Windows DPAPI/AES-256-GCM file fallback, `ZeroizingString` memory store for tests, verified-delete `FallbackSecretStore`), RFC 8484 DoH client & settings, Discover/Explore filter builder & Smart Search classifier, TMDB & AniList catalog clients.
2. **Plan 2 (`apps/desktop` Shell & Catalog UI):** Tauri v2 app scaffold with boundary-validated IPC commands and push events, first-run TMDB token setup, Home, Explore, Smart Search (`Ctrl+F`), Detail pages, sectioned Settings (DoH, playback/addons, privacy, v2 Backup & Restore, About), signed in-app auto-updates, and offline Demo Mode.
3. **Plan 3 (`streambert-media`):** Custom keep-alive loopback `127.0.0.1` HTTP 206 Range media server (Host/CORS allowlist, peer-FIN detection), `librqbit` P2P magnet streaming with locked session directories, FFmpeg runtime H.264 probe and `-c:a copy`/HEVC `hvc1` remuxing with bounded child waits, Stremio Addon v1 client with tracker validation and path-extension HLS detection, OpenSubtitles v3 and embedded MKV WebVTT subtitles, AniSkip & TheIntroDB clients, watch-progress helpers, and external MPV/VLC launcher with Unix reaping.
4. **Plan 4 (`streambert-downloads`):** Concurrent Tokio download queue (`1x-4x`), pause/resume/retry, SQLite job persistence with bounded write retries, HTTP Range/HLS/magnet downloaders with quota reservations and playlist-identity checkpoints, `yt-dlp`/`ffmpeg` detection, batch season queue UI.
5. **Plan 5 (`streambert-library`):** Library statuses (`Watching`, `Plan to Watch`, `Completed`, `On Hold`, `Dropped`) with kind-qualified canonical IDs and schema migrations through v5 (v4 rewrites kindless IDs to `ext:movie:`/`ext:tv:`/`custom:movie:`/`custom:tv:` while preserving collection links; v5 hashes manual-title IDs with an 8-hex kind+lowercased-title digest and migrates legacy custom slugs), custom collections, airing calendar, watch stats, IMDb CSV / Letterboxd CSV / MyAnimeList XML importers, local loopback OAuth 2.0 PKCE for AniList & Trakt.tv with paginated sync and offline scrobble queue.
6. **Plan 6 (Privacy, Polish & Release):** Request-level ad/tracker filter & block counter, PiP pop-out window, gamepad navigation, native Discord Rich Presence, checksummed v2 Backup & Restore, single-source Minisign-signed Tauri auto-updater, GitHub Actions CI & cross-platform signed releases.

## 3. Global Constraints

1. Rust edition `2021`, `rust-version = "1.95"` aligned across all workspace manifests; `rust-toolchain.toml` pins `1.95.0`, CI/release use pinned `1.95.0` with a separate MSRV `cargo check --workspace --locked` job, and local verification uses `cargo +1.95.0`.
2. Zero OpenSSL dependency on Windows: `reqwest` MUST use `default-features = false, features = ["rustls-tls", "json", "gzip"]`.
3. SQLite MUST use `rusqlite` with `features = ["bundled"]` and WAL mode enabled on file-backed DBs.
4. No secret values (TMDB token, OAuth tokens) may ever appear in `Debug`, `Display`, or error strings.
5. All network-facing unit tests MUST be 100% offline and deterministic using `wiremock` and `MemorySecretStore` (zero real internet requests, zero mutations to Windows Credential Manager during `cargo test`).
6. Zero compiler warnings and zero clippy warnings: `cargo clippy --workspace --all-targets -- -D warnings` must pass.
7. Changes must pass the checks in `CLAUDE.md` (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, workspace tests, frontend typecheck/tests/build, and release script tests where touched); tests must not be weakened or deleted to make a check pass.

## 4. Plan 1 Detailed Specifications (`streambert-core`)

### 4.1 Storage & Scheduled Backups (`storage.rs`)

- **SQLite Pragmas:** File-backed DBs enable `PRAGMA journal_mode = WAL;`, `PRAGMA synchronous = NORMAL;`, `PRAGMA busy_timeout = 5000;`, and `PRAGMA foreign_keys = ON;`. In-memory DBs enable `busy_timeout = 5000` and `foreign_keys = ON`.
- **Schema v2 Tables (migration version 2):**
  - v1: `schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL)`, `settings(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)` (JSON-serialized values), `cache_entries(key TEXT PRIMARY KEY, value TEXT NOT NULL, expires_at INTEGER NOT NULL)` with index `idx_cache_entries_expires_at(expires_at)`.
  - v2 adds `watch_progress(key TEXT PRIMARY KEY, media_kind TEXT NOT NULL, tmdb_id INTEGER NOT NULL, season INTEGER, episode INTEGER, position_secs REAL NOT NULL, duration_secs REAL NOT NULL, updated_at INTEGER NOT NULL, title TEXT NOT NULL DEFAULT '', poster_path TEXT, backdrop_path TEXT, episode_name TEXT)` with index `idx_watch_progress_updated_at(updated_at DESC)`.
  - v2 migration imports the legacy `settings["watch_progress_v1"]` JSON array into `watch_progress` (newest `updated_at` first, capped at 200 entries) and deletes the legacy setting key.
- **Cache Behavior:** `get_cache(key, now_unix_secs)` returns `None` and deletes the row if `expires_at <= now_unix_secs`. `prune_expired_cache(now_unix_secs)` deletes all rows with `expires_at <= now_unix_secs` and returns deleted count.
- **Scheduled Backup (`perform_backup`):**
  - Creates target directory if missing and returns `BackupResult { path, pruned_count }`.
  - Allocates `streambert-backup-YYYY-MM-DDTHH-MM-SS.json` from UTC timestamp `now`, adding a `_{millis:03}` / `_{millis:03}_{attempt:03}` suffix when milliseconds are non-zero or the exact name already exists; writes atomically via a temporary `.tmp` file, `sync_all`, and rename.
  - Computes `sha256` as the lowercase hex SHA-256 of `serde_json::to_vec(payload)` and writes the JSON envelope:
    ```json
    {
      "version": 1,
      "exportedAt": "<RFC3339 UTC>",
      "scheduledBackup": true,
      "sha256": "<64-char lowercase hex>",
      "data": <payload>
    }
    ```
  - `restore_backup(path)` (the core scheduled-backup path) rejects files larger than 16 MiB, requires integer `version == 1`, `data`, and a 64-character hex `sha256`, re-serializes `data` with `serde_json::to_vec`, and verifies the checksum with constant-time comparison before returning `data`. This is separate from the desktop app-level Backup & Restore parser (`apps/desktop/src-tauri/src/state/backup.rs`), which accepts structured envelopes with `version` 1 or 2: v2 requires a valid `sha256`, while v1 checksum is optional but verified when present and legacy flat v1 settings payloads are accepted.
  - Prunes files matching `streambert-backup-*.json` sorted newest-first by filename, keeping `keep_count.max(1)` files and returning the number of pruned files.

### 4.2 Secret Storage (`secrets.rs`)

- `DEFAULT_SERVICE_NAME = "streambert-rs"`
- Well-known keys:
  - `TMDB_TOKEN_KEY = "tmdb_read_token"`
  - `ANILIST_TOKEN_KEY = "anilist_oauth_token"`
  - `TRAKT_TOKEN_KEY = "trakt_pkce_auth"`
- `SecretString`: wraps `String`; `fmt::Debug` outputs `"SecretString([REDACTED])"`; `expose(&self) -> &str` accesses inner value.
- `SecretStore`: `get(&self, key: &str)`, `set(&self, key: &str, value: &str)`, `delete(&self, key: &str)`. Setting an empty or whitespace-only string deletes the key.
- `KeyringSecretStore`: wraps `keyring::Entry::new(&self.service, key)`. Maps `keyring::Error::NoEntry` to `Ok(None)` on `get` and `Ok(())` on `delete`. Error messages never include the secret value.
- `MemorySecretStore`: thread-safe `RwLock<HashMap<String, ZeroizingString>>` implementation for tests; `ZeroizingString` wraps the value, serializes transparently, and zeroizes its plaintext on overwrite, remove, or drop (`zeroize`). `Debug` is non-exhaustive and never prints secrets. `storage_backend()` reports `SecretStorageBackend::Memory`.
- `FileSecretStore`: local AES-256-GCM encrypted JSON file fallback (`.secrets.json`) used when the OS keyring is unavailable, with secret map values wrapped in `ZeroizingString`; on Windows the AES key file is wrapped with user-scoped Windows DPAPI (`dpapi:v1:`), and on non-Windows platforms the sibling `.secrets.json.key` is enforced to `0o600` permissions on read and write.
- `FallbackSecretStore<P, F>`: combines a primary and fallback store. `delete` returns an error unless every store deletion (and required fallback cleanup) is confirmed; `set` and migration cleanup propagate fallback delete failures, and successful fallback writes persist a per-key override marker when the primary write or cleanup cannot be confirmed so stale primary entries cannot shadow the newer fallback value.

### 4.3 DNS-over-HTTPS (`doh/`)

- **Providers (IP-literal endpoints to defeat plain-UDP DNS hijacking):**
  - `Cloudflare` -> `"https://1.1.1.1/dns-query"`
  - `Google` -> `"https://8.8.8.8/dns-query"`
  - `Quad9` -> `"https://9.9.9.9:5053/dns-query"`
  - `AdGuard` -> `"https://94.140.14.14/dns-query"`
  - `Custom` -> user-supplied URL (trimmed, length `<= 512`, must use `https://` scheme in production `resolve_endpoint()`)
- **Settings:** Stored under SQLite setting key `"doh_settings"`; default `{ enabled: false, provider: "cloudflare", custom_url: "" }`.
- **RFC 8484 Wire Format (`wire.rs`):**
  - Encodes standard DNS query packet (`RD=1`, `QDCOUNT=1`, `QCLASS=IN (1)`, `QTYPE=A (1)` or `AAAA (28)`).
  - Decodes DNS response packet: checks length `>= 12`, `QR == 1`, `RCODE == 0` (otherwise `CoreError::Dns`), skips question section, decodes answer RRs with DNS name pointer compression (`0xC0`) and cycle/bounds protection, extracts IPv4 (`A`) and IPv6 (`AAAA`) records with TTL.
- **Resolver (`resolver.rs`):**
  - Implements `reqwest::dns::Resolve`.
  - Queries `A` and `AAAA` via `POST` with `Content-Type: application/dns-message` and `Accept: application/dns-message`, honoring the caller-supplied `timeout` (the desktop state uses `HTTP_TIMEOUT = 12s`).
  - Uses in-memory singleflight deduplication (followers wait on a broadcast result; leader cancellation retries up to `MAX_SINGLEFLIGHT_RETRIES = 2`).
  - Caches resolved IPs in memory using the minimum TTL across merged A/AAAA answers: TTL `0` or absent is not cached and short non-zero TTLs expire at their advertised value; only the maximum is capped at `MAX_CACHE_TTL_SECS = 300` (no minimum floor). Cache holds at most `MAX_DNS_CACHE_ENTRIES = 512` entries, evicting expired entries first and then the nearest-expiry entry.
  - If one record family succeeds and the other returns empty or errors, returns available IPs; if both yield no IPs, returns `CoreError::Dns`. Resolved IPs are checked against `UrlPolicy`.
  - `probe_doh_connection(client, probe_url, active_server, timeout)` issues a GET with the caller-supplied timeout and returns `DohProbeResult { ok, latency_ms, active_server, error }`. The default probe URL is `DEFAULT_PROBE_URL = "https://one.one.one.one/cdn-cgi/trace"`; the desktop state uses `HTTP_TIMEOUT` (12s).

### 4.4 Discover / Explore & Smart Search (`discover.rs`)

Matches `Vhierly/streambert/src/utils/discover.js`:
- **Modes:** `Movie` (`movie`, non-anime), `Tv` (`tv`, non-anime), `AnimeTv` (`tv`, anime), `AnimeMovie` (`movie`, anime).
- **Sorts:** `PopularityDesc` (`popularity.desc`), `VoteAverageDesc` (`vote_average.desc`), `ReleaseDateDesc` (`release_date.desc` -> mapped to `primary_release_date.desc` for `movie` or `first_air_date.desc` for `tv`), `VoteCountDesc` (`vote_count.desc`).
- **Popular Watch Providers:** Netflix (`8`), Prime Video (`9`), Disney+ (`337`), Max (`1899`), Apple TV+ (`350`), Crunchyroll (`283`), Hulu (`15`), Paramount+ (`531`).
- **Year Presets:**
  - `""` -> `(None, None)`
  - `"YYYY"` -> `(YYYY-01-01, YYYY-12-31)`
  - `"YYYYs"` -> `(YYYY-01-01, (YYYY+9)-12-31)`
  - `"classic"` -> `(None, 1989-12-31)`
- **Discover Query Rules:**
  - `include_adult=false`, `page` clamped `>= 1`.
  - Anime modes always inject genre `16` (Animation) into `with_genres` (deduplicated) and set `with_origin_country=JP`, ignoring `orig_lang`.
  - Non-anime modes include `with_original_language` when `orig_lang` is non-empty.
  - Rating floors: `vote_average.gte` when `min_rating > 0.0`.
  - Vote count guard: `vote_count.gte` is `80` (anime) or `150` (non-anime) when sorting by `vote_average.desc`, else `30` when `min_rating > 0.0`.
  - Date upper bound: if `lte` is `None` and sorting by release date (`primary_release_date.desc` or `first_air_date.desc`), sets `{date_field}.lte` to `today_ymd`.
  - Watch providers: sets `with_watch_providers` and `watch_region` (default `"US"`) when `provider_id` is `Some`.
- **Smart Search Tabs:** `All`, `Movie`, `Tv`, `Anime`, `Person`. Only keeps `media_type` in `{"movie", "tv", "person"}`; `Anime` tab uses `is_anime_content` (`genre_ids.contains(&16)` AND (`original_language == Some("ja")` OR `origin_country.contains("JP")`)).
- **Random Pick:** `pick_random_item(items, unit_random)` returns `None` if empty, otherwise indexes `floor(clamp(unit_random, 0.0, 1.0) * len)` clamped to `len - 1`.

### 4.5 TMDB & AniList Catalog Clients (`catalog/`)

- **TMDB (`catalog/tmdb.rs`):**
  - `DEFAULT_TMDB_BASE = "https://api.themoviedb.org/3"`
  - `TMDB_IMG_BASE = "https://image.tmdb.org/t/p"`
  - `TMDB_MAX_INFLIGHT = 4` (Tokio `Semaphore`)
  - `TMDB_CACHE_TTL_SECS = 300` (5-minute in-memory TTL cache; evicts expired entries when cache exceeds 80 entries; cleared when `set_language` is called).
  - `EPISODE_GROUP_TTL_SECS = 7 * 24 * 60 * 60` (7-day persistent SQLite cache via `Storage`).
  - Appends `language=<lang>` (using `?` or `&`), sends `Authorization: Bearer <token>`, releases semaphore permit before parsing JSON body, maps HTTP 401/403 to `CoreError::Unauthorized(status)`.
- **AniList (`catalog/anilist.rs`):**
  - `DEFAULT_ANILIST_URL = "https://graphql.anilist.co"`
  - `ANILIST_CACHE_TTL_SECS = 24 * 60 * 60` (24-hour SQLite cache).
  - Cache key: `anilist:{type}:tmdb_{id}` when `tmdb_id` is `Some`, else `anilist:{type}:{title.trim().to_lowercase()}`.
  - Title mismatch sanity-check: if cached entry has non-empty titles (`romaji`, `english`, `native`) and none contains or is contained by `search_title` (case-insensitive), evict the cached entry and refetch.
  - On network error, if a cached entry exists (even stale) and passes sanity check, return it; otherwise propagate the error.
  - `build_anilist_seasons(media)`: combines `media` and direct `SEQUEL` relation edges where `media_type == "ANIME"` and `format` is `"TV"` or `"TV_SHORT"`, sorts by `(year.unwrap_or(9999), month.unwrap_or(0))`, and numbers seasons `1..=n`.
