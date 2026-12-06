# Streambert-RS Specification

**Date:** 2026-12-06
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
│   ├── specs/                         # Architecture and module specifications
│   └── plans/                         # Task-level TDD implementation plans
├── crates/
│   ├── streambert-core/               # Plan 1: Storage, Keychain, DoH, Discover, TMDB & AniList
│   ├── streambert-media/              # Plan 3: Axum HTTP 206 server, StreamProvider, Stremio v1, SRT->VTT, IntroSkip
│   ├── streambert-downloads/          # Plan 4: Tokio download queue (1x-4x), HLS/HTTP, yt-dlp/ffmpeg detection
│   └── streambert-library/            # Plan 5: Library 2.0, collections, calendar, stats, CSV/XML import, OAuth PKCE
└── apps/
    └── desktop/                       # Plan 2 & 6: Tauri v2 shell, IPC commands, ad/tracker filter, PiP, Discord RPC, UI
```

### Ethical & Scope Boundaries

- **Included:** Metadata catalogs (TMDB, AniList), Explore/Discover filters, Smart Search, DNS-over-HTTPS (DoH), secure OS Keychain secret storage, SQLite persistence, scheduled backups, modular `StreamProvider` trait, Stremio Addon Protocol v1 client, local HTTP 206 Range media server, SRT-to-WebVTT conversion, AniSkip/TheIntroDB markers, concurrent download queue (user-supplied or addon-resolved streams, optional `yt-dlp`/`ffmpeg`), Library 2.0, OAuth 2.0 PKCE sync (AniList/Trakt), ad/tracker blocking, PiP, and Discord Rich Presence.
- **Excluded:** Hardcoded piracy scrapers, unlicensed torrent indexers (no YTS, EZTV, AnimeTosho, HiAnime), or third-party piracy embed lists.

## 2. Six-Plan Roadmap

1. **Plan 1 (`streambert-core`):** Cargo workspace, SQLite storage & migrations, scheduled backups, `SecretStore` (OS Keychain + in-memory test store), RFC 8484 DoH client & settings, Discover/Explore filter builder & Smart Search classifier, TMDB & AniList catalog clients.
2. **Plan 2 (`apps/desktop` Shell & Catalog UI):** Tauri v2 app scaffold, IPC bindings to `streambert-core`, first-run TMDB token setup, Home, Explore, Smart Search (`Ctrl+F`), Detail pages, and DoH Settings UI.
3. **Plan 3 (`streambert-media`):** Axum `127.0.0.1` HTTP 206 Range server, `StreamProvider` trait, Stremio Addon v1 client & stream ranker, SRT-to-WebVTT converter with time shift, AniSkip & TheIntroDB clients, source health ping, external MPV/VLC launcher.
4. **Plan 4 (`streambert-downloads`):** Concurrent Tokio download queue (`1x-4x`), pause/resume/retry, SQLite job persistence, HTTP/HLS downloader, `yt-dlp`/`ffmpeg` detection, batch season queue UI.
5. **Plan 5 (`streambert-library`):** Library statuses (`Watching`, `Plan to Watch`, `Completed`, `On Hold`, `Dropped`), custom collections, airing calendar, watch stats, IMDb CSV / Letterboxd CSV / MyAnimeList XML importers, local loopback OAuth 2.0 PKCE for AniList & Trakt.tv.
6. **Plan 6 (Privacy, Polish & Release):** Request-level ad/tracker filter & block counter, PiP pop-out window, gamepad navigation, Discord Rich Presence, GitHub Actions CI & cross-platform installers.

## 3. Global Constraints

1. Rust edition `2021`, MSRV `1.85+` (verified on `rustc 1.100.0`, `x86_64-pc-windows-msvc`).
2. Zero OpenSSL dependency on Windows: `reqwest` MUST use `default-features = false, features = ["rustls-tls", "json", "gzip"]`.
3. SQLite MUST use `rusqlite` with `features = ["bundled"]` and WAL mode enabled on file-backed DBs.
4. No secret values (TMDB token, OAuth tokens) may ever appear in `Debug`, `Display`, or error strings.
5. All network-facing unit tests MUST be 100% offline and deterministic using `wiremock` and `MemorySecretStore` (zero real internet requests, zero mutations to Windows Credential Manager during `cargo test`).
6. Zero compiler warnings and zero clippy warnings: `cargo clippy --workspace --all-targets -- -D warnings` must pass.
7. Every task follows strict TDD (failing test -> verify fail -> minimal implementation -> verify pass -> commit) on feature branch `feat/plan-1-core-catalog`.

## 4. Plan 1 Detailed Specifications (`streambert-core`)

### 4.1 Storage & Scheduled Backups (`storage.rs`)

- **SQLite Pragmas:** File-backed DBs enable `PRAGMA journal_mode = WAL;` and `PRAGMA foreign_keys = ON;`.
- **Schema v1 Tables:**
  - `schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL)`
  - `settings(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)` (JSON-serialized values)
  - `cache_entries(key TEXT PRIMARY KEY, value TEXT NOT NULL, expires_at INTEGER NOT NULL)`
- **Cache Behavior:** `get_cache(key, now_unix_secs)` returns `None` and deletes the row if `expires_at <= now_unix_secs`. `prune_expired_cache(now_unix_secs)` deletes all rows with `expires_at <= now_unix_secs` and returns deleted count.
- **Scheduled Backup (`perform_backup`):**
  - Creates target directory if missing.
  - Writes `streambert-backup-YYYY-MM-DDTHH-MM-SS.json` formatted from UTC timestamp `now`.
  - JSON envelope:
    ```json
    {
      "version": 1,
      "exportedAt": "<RFC3339 UTC>",
      "scheduledBackup": true,
      "data": <payload>
    }
    ```
  - Prunes files matching `streambert-backup-*.json` sorted newest-first, keeping `keep_count.max(1)` files and returning the number of pruned files.

### 4.2 Secret Storage (`secrets.rs`)

- `DEFAULT_SERVICE_NAME = "streambert-rs"`
- Well-known keys:
  - `TMDB_TOKEN_KEY = "tmdb_read_token"`
  - `ANILIST_TOKEN_KEY = "anilist_oauth_token"`
  - `TRAKT_TOKEN_KEY = "trakt_pkce_auth"`
- `SecretString`: wraps `String`; `fmt::Debug` outputs `"SecretString([REDACTED])"`; `expose(&self) -> &str` accesses inner value.
- `SecretStore`: `get(&self, key: &str)`, `set(&self, key: &str, value: &str)`, `delete(&self, key: &str)`. Setting an empty or whitespace-only string deletes the key.
- `KeyringSecretStore`: wraps `keyring::Entry::new(&self.service, key)`. Maps `keyring::Error::NoEntry` to `Ok(None)` on `get` and `Ok(())` on `delete`. Error messages never include the secret value.
- `MemorySecretStore`: thread-safe `RwLock<HashMap<String, String>>` implementation for tests.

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
  - Queries `A` and `AAAA` via `POST` with `Content-Type: application/dns-message` and `Accept: application/dns-message`, honoring `timeout` (default 6s).
  - Caches resolved IPs in memory with TTL clamped to `[30s, 300s]`.
  - If one record family succeeds and the other returns empty or errors, returns available IPs; if both yield no IPs, returns `CoreError::Dns`.
  - `probe_doh_connection` queries a probe URL (default `"https://1.1.1.1/cdn-cgi/trace"`, 6000ms timeout) and returns `DohProbeResult { ok, latency_ms, active_server, error }`.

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
