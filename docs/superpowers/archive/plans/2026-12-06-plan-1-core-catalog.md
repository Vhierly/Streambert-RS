# Streambert-RS Plan 1 (Core & Catalog) Implementation Plan

> **Archived historical plan:** Superseded by the current implementation; kept for historical context only. Checkboxes, task steps, and path references are not maintained. See [`docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`](../../specs/2026-12-06-streambert-rust-spec.md) for the current architecture.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build `streambert-core`, the pure-Rust foundation crate providing SQLite persistence, scheduled backups, OS keychain secret storage, RFC 8484 DNS-over-HTTPS resolution, Explore/Search query builders, and TMDB/AniList catalog clients.

**Architecture:** Organize `streambert-core` as a Cargo workspace member with isolated, single-responsibility modules (`error`, `storage`, `secrets`, `doh`, `discover`, `catalog`). All network clients use `reqwest` with `rustls-tls` and pluggable `DohResolver`, while all tests run 100% offline against `wiremock`, `tempfile`, and `MemorySecretStore`.

**Tech Stack:** Rust 2021 (`rust-version = "1.89"`), Tokio, `rusqlite` (bundled), `reqwest` (`rustls-tls`), `keyring`, `serde`/`serde_json`, `thiserror`, `chrono`, `url`, `wiremock`, `tempfile`.

**Spec:** `docs/superpowers/specs/2026-12-06-streambert-rust-spec.md`

## Global Constraints

1. Rust edition `2021`, `rust-version = "1.89"` (CI runs stable Rust; local verification uses `cargo +1.95.0`).
2. Zero OpenSSL dependency on Windows: `reqwest` MUST use `default-features = false, features = ["rustls-tls", "json", "gzip"]`.
3. SQLite MUST use `rusqlite` with `features = ["bundled"]` and WAL mode enabled on file-backed DBs.
4. No secret values (TMDB token, OAuth tokens) may ever appear in `Debug`, `Display`, or error strings.
5. All network-facing unit tests MUST be 100% offline and deterministic using `wiremock` and `MemorySecretStore` (zero real internet requests, zero mutations to Windows Credential Manager during `cargo test`).
6. Zero compiler warnings and zero clippy warnings: `cargo clippy --workspace --all-targets -- -D warnings` must pass.
7. Every task follows strict TDD (failing test -> verify fail -> minimal implementation -> verify pass -> commit) on a feature branch.

## Review Focus

- Corrupted or truncated SQLite cache JSON or expired cache entries must return `Ok(None)` or `Err(CoreError::Parse/Storage)` cleanly without panicking — pinned by `test_cache_ttl_expiration_and_prune` in Task 1.
- Storing empty or whitespace-only secrets or printing `SecretString` via `Debug` must delete the key and redact `[REDACTED]` — pinned by `test_secret_empty_deletes_and_debug_redacts` in Task 2.
- Malicious DNS compression pointer loops (`0xC0` self-reference), `RCODE != 0`, or non-HTTPS custom DoH URLs must return `CoreError::Dns` or `CoreError::InvalidConfig` without hanging or panicking — pinned by `test_wire_rejects_compression_loop_and_error_rcode` and `test_custom_url_validation` in Task 3.
- Anime mode in `build_discover_path` must always inject genre `16`, enforce `with_origin_country=JP`, ignore `orig_lang`, and clamp `pick_random_item` on boundary float `1.0` — pinned by `test_anime_mode_and_random_pick_bounds` in Task 4.
- Cached AniList entries whose titles do not match the requested title must be evicted and refetched, and TMDB semaphore permits must not stay held on `401`/`403` errors — pinned by `test_anilist_mismatch_eviction` and `test_tmdb_auth_error_and_concurrency_cap` in Task 5.

---

### Task 1: Workspace Scaffold, `CoreError`, SQLite `Storage` & Scheduled Backups

**Files:**
- Create: `Cargo.toml`
- Create: `crates/streambert-core/Cargo.toml`
- Create: `crates/streambert-core/src/lib.rs`
- Create: `crates/streambert-core/src/error.rs`
- Create: `crates/streambert-core/src/storage.rs`
- Test: `crates/streambert-core/tests/storage_tests.rs`

**Interfaces:**
- Consumes: none (foundational task)
- Produces:
  - `pub enum CoreError` (`Storage(String)`, `SecretStore(String)`, `InvalidConfig(String)`, `Dns(String)`, `Network(String)`, `Unauthorized(u16)`, `HttpStatus { status: u16, body: String }`, `Parse(String)`, `Io(#[from] std::io::Error)`)
  - `pub type Result<T> = std::result::Result<T, CoreError>;`
  - `pub struct Storage` with `open(path: impl AsRef<Path>) -> Result<Self>`, `open_in_memory() -> Result<Self>`, `schema_version(&self) -> Result<i64>`, `get_setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>>`, `set_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<()>`, `delete_setting(&self, key: &str) -> Result<()>`, `get_cache(&self, key: &str, now_unix_secs: i64) -> Result<Option<String>>`, `set_cache(&self, key: &str, value: &str, expires_at_unix_secs: i64) -> Result<()>`, `delete_cache(&self, key: &str) -> Result<()>`, `prune_expired_cache(&self, now_unix_secs: i64) -> Result<usize>`
  - `pub struct BackupResult { pub path: PathBuf, pub pruned_count: usize }`
  - `pub fn perform_backup(dir: impl AsRef<Path>, payload: &serde_json::Value, keep_count: usize, now: chrono::DateTime<chrono::Utc>) -> Result<BackupResult>`

- [ ] **Step 1: Write workspace manifests, stub modules, and failing `storage_tests.rs`**

Create `Cargo.toml` with `members = ["crates/streambert-core"]`, `resolver = "2"`, and `crates/streambert-core/Cargo.toml` with:
`rusqlite = { version = "0.32", features = ["bundled"] }`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `thiserror = "2"`, `tokio = { version = "1", features = ["macros", "rt-multi-thread", "sync", "time"] }`, `reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "json", "gzip"] }`, `keyring = "3"`, `url = "2"`, `chrono = { version = "0.4", features = ["serde"] }`, and `[dev-dependencies]`: `tempfile = "3"`, `wiremock = "0.6"`.
Run `cargo fetch` once (outside sandbox if crates.io access is required), then keep all test/clippy runs `--offline` inside the sandbox.

Write `crates/streambert-core/tests/storage_tests.rs`:

```rust
use chrono::{TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use streambert_core::storage::{perform_backup, Storage};
use tempfile::tempdir;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct SampleSetting {
    lang: String,
    limit: u32,
}

#[test]
fn test_open_file_enables_wal_and_idempotent_migrations() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("streambert.db");
    let storage = Storage::open(&db_path).unwrap();
    assert_eq!(storage.schema_version().unwrap(), 1);
    drop(storage);

    let reopened = Storage::open(&db_path).unwrap();
    assert_eq!(reopened.schema_version().unwrap(), 1);
}

#[test]
fn test_settings_roundtrip_and_delete() {
    let storage = Storage::open_in_memory().unwrap();
    assert_eq!(storage.get_setting::<SampleSetting>("ui").unwrap(), None);

    let val = SampleSetting { lang: "en-US".into(), limit: 20 };
    storage.set_setting("ui", &val).unwrap();
    assert_eq!(storage.get_setting::<SampleSetting>("ui").unwrap(), Some(val));

    storage.delete_setting("ui").unwrap();
    assert_eq!(storage.get_setting::<SampleSetting>("ui").unwrap(), None);
}

#[test]
fn test_cache_ttl_expiration_and_prune() {
    let storage = Storage::open_in_memory().unwrap();
    storage.set_cache("fresh", "{\"ok\":true}", 200).unwrap();
    storage.set_cache("expired", "{\"ok\":false}", 100).unwrap();

    assert_eq!(storage.get_cache("fresh", 150).unwrap(), Some("{\"ok\":true}".into()));
    assert_eq!(storage.get_cache("expired", 100).unwrap(), None);

    storage.set_cache("expired_2", "v", 120).unwrap();
    let pruned = storage.prune_expired_cache(150).unwrap();
    assert_eq!(pruned, 1);
    assert_eq!(storage.get_cache("fresh", 150).unwrap(), Some("{\"ok\":true}".into()));
}

#[test]
fn test_perform_backup_writes_envelope_and_prunes_oldest() {
    let dir = tempdir().unwrap();
    for sec in [10_u32, 20, 30, 40] {
        let ts = Utc.with_ymd_and_hms(2026, 12, 6, 8, 0, sec).unwrap();
        let res = perform_backup(dir.path(), &json!({ "seq": sec }), 2, ts).unwrap();
        assert!(res.path.exists());
    }

    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec![
        "streambert-backup-2026-12-06T08-00-30.json",
        "streambert-backup-2026-12-06T08-00-40.json",
    ]);

    let latest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join(&names[1])).unwrap())
            .unwrap();
    assert_eq!(latest["version"], 1);
    assert_eq!(latest["scheduledBackup"], true);
    assert_eq!(latest["data"]["seq"], 40);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p streambert-core --test storage_tests --offline`
Expected: FAIL because `Storage` and `perform_backup` are not implemented yet.

- [ ] **Step 3: Implement `error.rs`, `storage.rs`, and `lib.rs`**

Implement `CoreError` in `crates/streambert-core/src/error.rs` using `thiserror::Error` and export `pub type Result<T> = std::result::Result<T, CoreError>;`.
Implement `Storage` and `perform_backup` in `crates/streambert-core/src/storage.rs` using `Mutex<rusqlite::Connection>`, `PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;`, v1 tables (`schema_migrations`, `settings`, `cache_entries`), JSON settings serialization, TTL cache queries, and backup pruning sorted descending by filename/mtime keeping `keep_count.max(1)` files.
Export `pub mod error; pub mod storage;` in `crates/streambert-core/src/lib.rs`.

- [ ] **Step 4: Run test and clippy to verify pass**

Run: `cargo test -p streambert-core --test storage_tests --offline`
Run: `cargo clippy --workspace --all-targets --offline -- -D warnings`
Expected: PASS (4/4 passing, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/streambert-core/
git commit -m "feat(core): add workspace, CoreError, SQLite storage, and backups"
```

---

### Task 2: `SecretStore` Trait, `KeyringSecretStore` & `MemorySecretStore`

**Files:**
- Create: `crates/streambert-core/src/secrets.rs`
- Modify: `crates/streambert-core/src/lib.rs`
- Test: `crates/streambert-core/tests/secrets_tests.rs`

**Interfaces:**
- Consumes: `crate::error::{CoreError, Result}`
- Produces:
  - `pub const DEFAULT_SERVICE_NAME: &str = "streambert-rs";`
  - `pub const TMDB_TOKEN_KEY: &str = "tmdb_read_token";`
  - `pub const ANILIST_TOKEN_KEY: &str = "anilist_oauth_token";`
  - `pub const TRAKT_TOKEN_KEY: &str = "trakt_pkce_auth";`
  - `pub struct SecretString(String)` with `expose(&self) -> &str`, `From<String>`, `From<&str>`, `Clone`, `PartialEq`, `Eq`, and `fmt::Debug` printing `"SecretString([REDACTED])"`
  - `pub trait SecretStore: Send + Sync { fn get(&self, key: &str) -> Result<Option<SecretString>>; fn set(&self, key: &str, value: &str) -> Result<()>; fn delete(&self, key: &str) -> Result<()>; }`
  - `pub struct MemorySecretStore` with `new() -> Self`, `Default`
  - `pub struct KeyringSecretStore` with `new(service: impl Into<String>) -> Self`, `Default` (using `DEFAULT_SERVICE_NAME`)

- [ ] **Step 1: Write the failing test in `crates/streambert-core/tests/secrets_tests.rs`**

```rust
use std::sync::Arc;
use streambert_core::secrets::{
    MemorySecretStore, SecretStore, SecretString, TMDB_TOKEN_KEY,
};

#[test]
fn test_secret_crud_and_thread_safety() {
    let store = Arc::new(MemorySecretStore::new());
    assert_eq!(store.get(TMDB_TOKEN_KEY).unwrap(), None);

    store.set(TMDB_TOKEN_KEY, "eyJ_super_secret").unwrap();
    let fetched = store.get(TMDB_TOKEN_KEY).unwrap().unwrap();
    assert_eq!(fetched.expose(), "eyJ_super_secret");

    let handle = std::thread::spawn({
        let s = Arc::clone(&store);
        move || s.get(TMDB_TOKEN_KEY).unwrap().map(|v| v.expose().to_owned())
    });
    assert_eq!(handle.join().unwrap().as_deref(), Some("eyJ_super_secret"));

    store.delete(TMDB_TOKEN_KEY).unwrap();
    assert_eq!(store.get(TMDB_TOKEN_KEY).unwrap(), None);
}

#[test]
fn test_secret_empty_deletes_and_debug_redacts() {
    let secret = SecretString::from("my-very-private-token");
    let dbg = format!("{secret:?}");
    assert_eq!(dbg, "SecretString([REDACTED])");
    assert!(!dbg.contains("my-very-private-token"));

    let store = MemorySecretStore::new();
    store.set(TMDB_TOKEN_KEY, "initial").unwrap();
    store.set(TMDB_TOKEN_KEY, "   ").unwrap();
    assert_eq!(store.get(TMDB_TOKEN_KEY).unwrap(), None);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p streambert-core --test secrets_tests --offline`
Expected: FAIL because `secrets` module does not exist yet.

- [ ] **Step 3: Implement `crates/streambert-core/src/secrets.rs` and export in `lib.rs`**

Implement `SecretString`, `SecretStore`, `MemorySecretStore` (using `std::sync::RwLock<HashMap<String, String>>`), and `KeyringSecretStore` (using `keyring::Entry::new(&self.service, key)`). Treat empty/whitespace-only `value` in `set()` as `delete(key)`. Map `keyring::Error::NoEntry` to `Ok(None)` in `get()` and `Ok(())` in `delete()`. Never include the secret string in any error message.

- [ ] **Step 4: Run tests and clippy to verify pass**

Run: `cargo test -p streambert-core --test secrets_tests --offline`
Run: `cargo clippy --workspace --all-targets --offline -- -D warnings`
Expected: PASS (2/2 passing, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/streambert-core/src/lib.rs crates/streambert-core/src/secrets.rs crates/streambert-core/tests/secrets_tests.rs
git commit -m "feat(core): add SecretStore, KeyringSecretStore, and MemorySecretStore"
```

---

### Task 3: DNS-over-HTTPS (DoH) RFC 8484 Wire Codec, `DohResolver` & Settings

**Files:**
- Create: `crates/streambert-core/src/doh/mod.rs`
- Create: `crates/streambert-core/src/doh/wire.rs`
- Create: `crates/streambert-core/src/doh/resolver.rs`
- Modify: `crates/streambert-core/src/lib.rs`
- Test: `crates/streambert-core/tests/doh_tests.rs`

**Interfaces:**
- Consumes: `crate::error::{CoreError, Result}`, `crate::storage::Storage`
- Produces:
  - `pub enum DohProvider { Cloudflare, Google, Quad9, AdGuard, Custom }`
  - `pub struct DohSettings { pub enabled: bool, pub provider: DohProvider, pub custom_url: String }` with `resolve_endpoint(&self) -> Result<Option<Url>>`, `load(storage: &Storage) -> Result<Self>`, `save(&self, storage: &Storage) -> Result<()>`
  - `pub enum RecordType { A = 1, Aaaa = 28 }`
  - `pub struct DnsAnswer { pub ip: IpAddr, pub ttl_secs: u32 }`
  - `pub fn encode_query(id: u16, host: &str, qtype: RecordType) -> Result<Vec<u8>>`
  - `pub fn decode_response(packet: &[u8]) -> Result<Vec<DnsAnswer>>`
  - `pub struct DohResolver` implementing `reqwest::dns::Resolve` with `new(endpoint: Url, timeout: Duration) -> Result<Self>`, `resolve_host(&self, host: &str) -> Result<Vec<IpAddr>>`
  - `pub fn build_http_client(settings: &DohSettings, timeout: Duration) -> Result<reqwest::Client>`
  - `pub const DEFAULT_PROBE_URL: &str = "https://1.1.1.1/cdn-cgi/trace";`
  - `pub struct DohProbeResult { pub ok: bool, pub latency_ms: u64, pub active_server: Option<String>, pub error: Option<String> }`
  - `pub async fn probe_doh_connection(client: &reqwest::Client, probe_url: &str, active_server: Option<String>, timeout: Duration) -> DohProbeResult`

- [ ] **Step 1: Write the failing test in `crates/streambert-core/tests/doh_tests.rs`**

```rust
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;
use streambert_core::doh::resolver::{build_http_client, probe_doh_connection, DohResolver};
use streambert_core::doh::wire::{decode_response, encode_query, RecordType};
use streambert_core::doh::{DohProvider, DohSettings};
use streambert_core::storage::Storage;
use url::Url;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn build_mock_dns_response(tx_id: u16, rcode: u8, ipv4: Option<[u8; 4]>) -> Vec<u8> {
    let mut pkt = vec![
        (tx_id >> 8) as u8, (tx_id & 0xff) as u8,
        0x81, 0x80 | (rcode & 0x0f),
        0x00, 0x01,
        0x00, if ipv4.is_some() { 1 } else { 0 },
        0x00, 0x00, 0x00, 0x00,
    ];
    // Question: example.com A IN
    pkt.extend_from_slice(&[7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm', 0]);
    pkt.extend_from_slice(&[0x00, 0x01, 0x00, 0x01]);
    if let Some(ip) = ipv4 {
        pkt.extend_from_slice(&[0xC0, 0x0C, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3C, 0x00, 0x04]);
        pkt.extend_from_slice(&ip);
    }
    pkt
}

#[test]
fn test_wire_encode_and_decode_a_record() {
    let q = encode_query(0x1234, "api.themoviedb.org", RecordType::A).unwrap();
    assert_eq!(&q[0..2], &[0x12, 0x34]);

    let resp = build_mock_dns_response(0x1234, 0, Some([93, 184, 216, 34]));
    let answers = decode_response(&resp).unwrap();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].ip, IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)));
    assert_eq!(answers[0].ttl_secs, 60);
}

#[test]
fn test_wire_rejects_compression_loop_and_error_rcode() {
    let err_resp = build_mock_dns_response(1, 3, None);
    assert!(decode_response(&err_resp).is_err());

    // Compression pointer loop in Answer NAME pointing to offset 12 (itself)
    let mut loop_pkt = vec![0, 1, 0x81, 0x80, 0, 0, 0, 1, 0, 0, 0, 0];
    loop_pkt.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 1, 2, 3, 4]);
    assert!(decode_response(&loop_pkt).is_err());
}

#[test]
fn test_custom_url_validation_and_settings_storage() {
    let storage = Storage::open_in_memory().unwrap();
    let settings = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: "http://insecure.example/dns-query".into(),
    };
    assert!(settings.resolve_endpoint().is_err());

    let too_long = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: format!("https://example.com/{}", "a".repeat(520)),
    };
    assert!(too_long.resolve_endpoint().is_err());

    let valid = DohSettings {
        enabled: true,
        provider: DohProvider::Quad9,
        custom_url: String::new(),
    };
    assert_eq!(
        valid.resolve_endpoint().unwrap().unwrap().as_str(),
        "https://9.9.9.9:5053/dns-query"
    );
    valid.save(&storage).unwrap();
    let loaded = DohSettings::load(&storage).unwrap();
    assert_eq!(loaded, valid);
}

#[tokio::test]
async fn test_doh_resolver_queries_caches_and_probes() {
    let server = MockServer::start().await;
    let body_a = build_mock_dns_response(0, 0, Some([104, 16, 132, 229]));
    let body_empty = build_mock_dns_response(0, 0, None);

    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(header("content-type", "application/dns-message"))
        .respond_with(move |req: &wiremock::Request| {
            // Check QTYPE at last 4 bytes: A=1, AAAA=28
            let qtype = u16::from_be_bytes([req.body[req.body.len() - 4], req.body[req.body.len() - 3]]);
            let bytes = if qtype == 1 { body_a.clone() } else { body_empty.clone() };
            ResponseTemplate::new(200).set_body_bytes(bytes)
        })
        .expect(2) // 1 A + 1 AAAA on first call; 0 on cached second call
        .mount(&server)
        .await;

    let endpoint = Url::parse(&format!("{}/dns-query", server.uri())).unwrap();
    let resolver = DohResolver::new(endpoint, Duration::from_secs(2)).unwrap();

    let ips1 = resolver.resolve_host("example.com").await.unwrap();
    assert_eq!(ips1, vec![IpAddr::V4(Ipv4Addr::new(104, 16, 132, 229))]);
    let ips2 = resolver.resolve_host("example.com").await.unwrap();
    assert_eq!(ips2, ips1);

    // Probe test against mock trace endpoint
    Mock::given(method("GET"))
        .and(path("/trace"))
        .respond_with(ResponseTemplate::new(200).set_body_string("ip=1.2.3.4"))
        .mount(&server)
        .await;
    let client = build_http_client(&DohSettings::default(), Duration::from_secs(2)).unwrap();
    let probe = probe_doh_connection(
        &client,
        &format!("{}/trace", server.uri()),
        None,
        Duration::from_secs(2),
    )
    .await;
    assert!(probe.ok);
    assert_eq!(probe.error, None);
    let _unused: Ipv6Addr = Ipv6Addr::LOCALHOST;
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p streambert-core --test doh_tests --offline`
Expected: FAIL because `doh` module does not exist yet.

- [ ] **Step 3: Implement `doh/wire.rs`, `doh/resolver.rs`, `doh/mod.rs`, and export in `lib.rs`**

- `doh/mod.rs`: `DohProvider`, `DohSettings` (`resolve_endpoint`, `load`, `save`). Reject non-HTTPS or `len > 512` custom URLs with `CoreError::InvalidConfig`.
- `doh/wire.rs`: RFC 8484 DNS query encoder & response decoder with `0xC0` pointer compression, visited-offset/hop limit (`max 16 jumps`) cycle protection, and `RCODE != 0` rejection.
- `doh/resolver.rs`: `DohResolver` using a `reqwest::Client` (built with `rustls-tls`) to POST `application/dns-message` for both `A` and `AAAA`, cache answers clamped to `30..=300` seconds, and implement `reqwest::dns::Resolve` via `tokio::task::spawn_blocking` or `tokio::runtime::Handle::current().spawn` returning `reqwest::dns::Resolving`. Also implement `build_http_client` and `probe_doh_connection`.

- [ ] **Step 4: Run tests and clippy to verify pass**

Run: `cargo test -p streambert-core --test doh_tests --offline`
Run: `cargo clippy --workspace --all-targets --offline -- -D warnings`
Expected: PASS (4/4 passing, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/streambert-core/src/lib.rs crates/streambert-core/src/doh/ crates/streambert-core/tests/doh_tests.rs
git commit -m "feat(core): add RFC 8484 DoH wire codec, resolver, and settings"
```

---

### Task 4: Explore Filter Builder & Smart Search Classifier (`discover`)

**Files:**
- Create: `crates/streambert-core/src/discover.rs`
- Modify: `crates/streambert-core/src/lib.rs`
- Test: `crates/streambert-core/tests/discover_tests.rs`

**Interfaces:**
- Consumes: none (pure domain module)
- Produces:
  - `pub enum DiscoverMode { Movie, Tv, AnimeTv, AnimeMovie }`
  - `pub enum MediaKind { Movie, Tv }`
  - `pub enum DiscoverSort { PopularityDesc, VoteAverageDesc, ReleaseDateDesc, VoteCountDesc }`
  - `pub enum SearchTab { All, Movie, Tv, Anime, Person }`
  - `pub struct WatchProvider { pub id: u32, pub label: &'static str }` and `pub const POPULAR_PROVIDERS: &[WatchProvider]`
  - `pub struct ExploreFilters { pub mode: DiscoverMode, pub genres: Vec<u32>, pub year_preset: String, pub min_rating: f32, pub provider_id: Option<u32>, pub orig_lang: String, pub sort_by: DiscoverSort }`
  - `pub struct YearBounds { pub gte: Option<String>, pub lte: Option<String> }`
  - `pub struct DiscoverQuery { pub path: String, pub media_kind: MediaKind }`
  - `pub struct SearchResultItem { pub id: u64, pub media_type: String, pub genre_ids: Vec<u32>, pub original_language: Option<String>, pub origin_country: Vec<String> }`
  - `pub fn has_custom_explore_filters(filters: &ExploreFilters) -> bool`
  - `pub fn resolve_year_bounds(preset: &str) -> YearBounds`
  - `pub fn build_discover_path(filters: &ExploreFilters, page: u32, watch_region: &str, today_ymd: &str) -> DiscoverQuery`
  - `pub fn is_anime_content(genre_ids: &[u32], original_language: Option<&str>, origin_country: &[String]) -> bool`
  - `pub fn filter_search_results(items: &[SearchResultItem], tab: SearchTab) -> Vec<SearchResultItem>`
  - `pub fn pick_random_item<T>(items: &[T], unit_random: f64) -> Option<&T>`

- [ ] **Step 1: Write the failing test in `crates/streambert-core/tests/discover_tests.rs`**

```rust
use streambert_core::discover::{
    build_discover_path, filter_search_results, has_custom_explore_filters, pick_random_item,
    resolve_year_bounds, DiscoverMode, DiscoverSort, ExploreFilters, MediaKind, SearchResultItem,
    SearchTab,
};

#[test]
fn test_year_bounds_and_custom_filters_detection() {
    let default_f = ExploreFilters::default();
    assert!(!has_custom_explore_filters(&default_f));
    assert!(has_custom_explore_filters(&ExploreFilters {
        min_rating: 7.5,
        ..Default::default()
    }));

    assert_eq!(resolve_year_bounds("2025").gte.as_deref(), Some("2025-01-01"));
    assert_eq!(resolve_year_bounds("2025").lte.as_deref(), Some("2025-12-31"));
    assert_eq!(resolve_year_bounds("2010s").gte.as_deref(), Some("2010-01-01"));
    assert_eq!(resolve_year_bounds("2010s").lte.as_deref(), Some("2019-12-31"));
    assert_eq!(resolve_year_bounds("classic").gte, None);
    assert_eq!(resolve_year_bounds("classic").lte.as_deref(), Some("1989-12-31"));
}

#[test]
fn test_build_discover_path_movie_and_tv_release_sort() {
    let tv = ExploreFilters {
        mode: DiscoverMode::Tv,
        sort_by: DiscoverSort::ReleaseDateDesc,
        min_rating: 7.0,
        provider_id: Some(8),
        orig_lang: "ko".into(),
        ..Default::default()
    };
    let q = build_discover_path(&tv, 0, "ID", "2026-12-06");
    assert_eq!(q.media_kind, MediaKind::Tv);
    assert!(q.path.starts_with("/discover/tv?"));
    assert!(q.path.contains("page=1"));
    assert!(q.path.contains("sort_by=first_air_date.desc"));
    assert!(q.path.contains("first_air_date.lte=2026-12-06"));
    assert!(q.path.contains("vote_count.gte=30"));
    assert!(q.path.contains("with_original_language=ko"));
    assert!(q.path.contains("with_watch_providers=8"));
    assert!(q.path.contains("watch_region=ID"));
}

#[test]
fn test_anime_mode_and_random_pick_bounds() {
    let anime = ExploreFilters {
        mode: DiscoverMode::AnimeTv,
        genres: vec![28, 16],
        orig_lang: "en".into(),
        sort_by: DiscoverSort::VoteAverageDesc,
        ..Default::default()
    };
    let q = build_discover_path(&anime, 2, "US", "2026-12-06");
    assert_eq!(q.media_kind, MediaKind::Tv);
    assert!(q.path.contains("with_genres=28%2C16") || q.path.contains("with_genres=28,16"));
    assert!(q.path.contains("with_origin_country=JP"));
    assert!(!q.path.contains("with_original_language"));
    assert!(q.path.contains("vote_count.gte=80"));

    assert_eq!(pick_random_item::<i32>(&[], 0.5), None);
    assert_eq!(pick_random_item(&[10, 20, 30], 0.0), Some(&10));
    assert_eq!(pick_random_item(&[10, 20, 30], 1.0), Some(&30));
}

#[test]
fn test_filter_search_results_tabs() {
    let items = vec![
        SearchResultItem { id: 1, media_type: "movie".into(), genre_ids: vec![28], original_language: Some("en".into()), origin_country: vec![] },
        SearchResultItem { id: 2, media_type: "tv".into(), genre_ids: vec![16, 10759], original_language: Some("ja".into()), origin_country: vec!["JP".into()] },
        SearchResultItem { id: 3, media_type: "person".into(), genre_ids: vec![], original_language: None, origin_country: vec![] },
        SearchResultItem { id: 4, media_type: "collection".into(), genre_ids: vec![], original_language: None, origin_country: vec![] },
    ];
    assert_eq!(filter_search_results(&items, SearchTab::All).len(), 3);
    assert_eq!(filter_search_results(&items, SearchTab::Anime).iter().map(|i| i.id).collect::<Vec<_>>(), vec![2]);
    assert_eq!(filter_search_results(&items, SearchTab::Person).iter().map(|i| i.id).collect::<Vec<_>>(), vec![3]);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p streambert-core --test discover_tests --offline`
Expected: FAIL because `discover` module does not exist yet.

- [ ] **Step 3: Implement `crates/streambert-core/src/discover.rs` and export in `lib.rs`**

Implement all enums, structs, constants, and functions using `url::form_urlencoded::Serializer` for query params to match `Vhierly/streambert/src/utils/discover.js`.

- [ ] **Step 4: Run tests and clippy to verify pass**

Run: `cargo test -p streambert-core --test discover_tests --offline`
Run: `cargo clippy --workspace --all-targets --offline -- -D warnings`
Expected: PASS (4/4 passing, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/streambert-core/src/lib.rs crates/streambert-core/src/discover.rs crates/streambert-core/tests/discover_tests.rs
git commit -m "feat(core): add Explore filter builder and Smart Search classifier"
```

---

### Task 5: TMDB & AniList Catalog Clients with Concurrency Limit & TTL Caching

**Files:**
- Create: `crates/streambert-core/src/catalog/mod.rs`
- Create: `crates/streambert-core/src/catalog/tmdb.rs`
- Create: `crates/streambert-core/src/catalog/anilist.rs`
- Modify: `crates/streambert-core/src/lib.rs`
- Test: `crates/streambert-core/tests/catalog_tests.rs`

**Interfaces:**
- Consumes: `crate::error::{CoreError, Result}`, `crate::secrets::SecretString`, `crate::storage::Storage`, `crate::discover::{build_discover_path, ExploreFilters}`
- Produces:
  - `tmdb::DEFAULT_TMDB_BASE`, `tmdb::TMDB_IMG_BASE`, `tmdb::TMDB_MAX_INFLIGHT = 4`, `tmdb::TMDB_CACHE_TTL_SECS = 300`, `tmdb::EPISODE_GROUP_TTL_SECS = 7 * 24 * 60 * 60`, `tmdb::img_url(path: Option<&str>, size: &str) -> Option<String>`
  - `tmdb::TmdbClient` with `new(...)`, `set_language(...)`, `clear_cache()`, `fetch_value(&self, path: &str) -> Result<serde_json::Value>`, `discover(...)`, `search_multi(...)`, `fetch_episode_group(group_id, storage, now_unix_secs)`
  - `anilist::DEFAULT_ANILIST_URL`, `anilist::ANILIST_CACHE_TTL_SECS = 24 * 60 * 60`
  - `anilist::AniListTitle`, `AniListDate`, `AniListRelationNode`, `AniListRelationEdge`, `AniListMedia`, `AniListSeason`
  - `anilist::build_anilist_seasons(media: &AniListMedia) -> Vec<AniListSeason>`
  - `anilist::AniListClient` with `new(http: reqwest::Client, endpoint: impl Into<String>) -> Self`, `fetch_media(&self, title: &str, media_type: &str, tmdb_id: Option<u64>, storage: &Storage, now_unix_secs: i64) -> Result<Option<AniListMedia>>`

- [ ] **Step 1: Write the failing test in `crates/streambert-core/tests/catalog_tests.rs`**

```rust
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use serde_json::json;
use streambert_core::catalog::anilist::{build_anilist_seasons, AniListClient, AniListDate, AniListMedia, AniListRelationEdge, AniListRelationNode, AniListTitle};
use streambert_core::catalog::tmdb::{img_url, TmdbClient, EPISODE_GROUP_TTL_SECS};
use streambert_core::discover::ExploreFilters;
use streambert_core::error::CoreError;
use streambert_core::secrets::SecretString;
use streambert_core::storage::Storage;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn test_tmdb_auth_error_and_concurrency_cap() {
    let server = MockServer::start().await;
    let active = Arc::new(AtomicUsize::new(0));
    let max_seen = Arc::new(AtomicUsize::new(0));

    let active_clone = Arc::clone(&active);
    let max_clone = Arc::clone(&max_seen);
    Mock::given(method("GET"))
        .and(path("/trending/all/day"))
        .and(header("authorization", "Bearer test-token"))
        .and(query_param("language", "en-US"))
        .respond_with(move |_req: &wiremock::Request| {
            let cur = active_clone.fetch_add(1, Ordering::SeqCst) + 1;
            max_clone.fetch_max(cur, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(40));
            active_clone.fetch_sub(1, Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({ "results": [] }))
        })
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/unauthorized"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    let client = Arc::new(TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("test-token"),
        "en-US",
    ));

    let mut handles = Vec::new();
    for i in 0..8 {
        let c = Arc::clone(&client);
        handles.push(tokio::spawn(async move {
            c.fetch_value(&format!("/trending/all/day?page={i}")).await
        }));
    }
    for h in handles {
        assert!(h.await.unwrap().is_ok());
    }
    assert!(max_seen.load(Ordering::SeqCst) <= 4);

    let err = client.fetch_value("/unauthorized").await.unwrap_err();
    assert!(matches!(err, CoreError::Unauthorized(401)));
    assert_eq!(img_url(Some("/abc.jpg"), "w500").as_deref(), Some("https://image.tmdb.org/t/p/w500/abc.jpg"));
    assert_eq!(img_url(None, "w500"), None);
}

#[tokio::test]
async fn test_tmdb_discover_and_episode_group_sqlite_cache() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();

    Mock::given(method("GET"))
        .and(path("/tv/episode_group/eg1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "eg1", "groups": [] })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/discover/movie"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": [1] })))
        .mount(&server)
        .await;

    let client = TmdbClient::new(reqwest::Client::new(), server.uri(), SecretString::from("t"), "en-US");
    let first = client.fetch_episode_group("eg1", &storage, 1_000).await.unwrap();
    let second = client.fetch_episode_group("eg1", &storage, 1_000 + EPISODE_GROUP_TTL_SECS - 1).await.unwrap();
    assert_eq!(first, second);

    let disc = client.discover(&ExploreFilters::default(), 1, "US", "2026-12-06").await.unwrap();
    assert_eq!(disc["results"], json!([1]));
}

#[tokio::test]
async fn test_anilist_mismatch_eviction_and_sequel_seasons() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();

    // Seed mismatched cache entry for tmdb_99
    let stale_wrong = json!({
        "id": 1,
        "title": { "romaji": "Wrong Show", "english": "Wrong Show", "native": null },
        "episodes": 12,
        "startDate": { "year": 2020, "month": 1 },
        "seasonYear": 2020,
        "relations": []
    });
    storage.set_cache("anilist:ANIME:tmdb_99", &stale_wrong.to_string(), 10_000).unwrap();

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 100,
                    "title": { "romaji": "Frieren", "english": "Frieren: Beyond Journey's End", "native": null },
                    "episodes": 28,
                    "startDate": { "year": 2023, "month": 9 },
                    "seasonYear": 2023,
                    "relations": {
                        "edges": [
                            {
                                "relationType": "SEQUEL",
                                "node": {
                                    "id": 200,
                                    "type": "ANIME",
                                    "format": "TV",
                                    "title": { "romaji": "Frieren S2", "english": "Frieren Season 2", "native": null },
                                    "episodes": 12,
                                    "startDate": { "year": 2026, "month": 1 },
                                    "seasonYear": 2026
                                }
                            },
                            {
                                "relationType": "SIDE_STORY",
                                "node": {
                                    "id": 300,
                                    "type": "ANIME",
                                    "format": "OVA",
                                    "title": { "romaji": "Frieren OVA", "english": null, "native": null },
                                    "episodes": 1,
                                    "startDate": { "year": 2024, "month": 3 },
                                    "seasonYear": 2024
                                }
                            }
                        ]
                    }
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Frieren", "ANIME", Some(99), &storage, 1_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(media.id, 100);

    let seasons = build_anilist_seasons(&media);
    assert_eq!(seasons.len(), 2);
    assert_eq!(seasons[0].season_num, 1);
    assert_eq!(seasons[0].id, 100);
    assert_eq!(seasons[1].season_num, 2);
    assert_eq!(seasons[1].id, 200);

    // Confirm pure helper handles missing dates safely
    let manual = AniListMedia {
        id: 1,
        title: AniListTitle { romaji: Some("A".into()), english: None, native: None },
        episodes: None,
        start_date: Some(AniListDate { year: None, month: None }),
        season_year: None,
        relations: vec![AniListRelationEdge {
            relation_type: "SEQUEL".into(),
            node: AniListRelationNode {
                id: 2,
                media_type: "ANIME".into(),
                format: Some("TV_SHORT".into()),
                title: AniListTitle { romaji: Some("B".into()), english: None, native: None },
                episodes: Some(4),
                start_date: None,
                season_year: Some(2025),
            },
        }],
    };
    let manual_seasons = build_anilist_seasons(&manual);
    assert_eq!(manual_seasons[0].id, 2);
    assert_eq!(manual_seasons[1].id, 1);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p streambert-core --test catalog_tests --offline`
Expected: FAIL because `catalog` module does not exist yet.

- [ ] **Step 3: Implement `catalog/tmdb.rs`, `catalog/anilist.rs`, `catalog/mod.rs`, and export in `lib.rs`**

- `catalog/tmdb.rs`: `TmdbClient` with `Semaphore::new(TMDB_MAX_INFLIGHT)`, `RwLock<HashMap<...>>` cache (evicting expired when `> 80`), `with_language` helper, dropping semaphore permit immediately after HTTP response headers arrive (before `.json()`), mapping `401`/`403` to `CoreError::Unauthorized`.
- `catalog/anilist.rs`: GraphQL `POST` query matching `Vhierly/streambert/src/utils/api.js` (handling both `{ "relations": { "edges": [...] } }` from GraphQL and direct `Vec<AniListRelationEdge>` serialization in SQLite cache via custom serde or normalized struct), title mismatch sanity check, stale-cache fallback on network error, and `build_anilist_seasons`.

- [ ] **Step 4: Run tests and clippy to verify pass**

Run: `cargo test -p streambert-core --test catalog_tests --offline`
Run: `cargo clippy --workspace --all-targets --offline -- -D warnings`
Expected: PASS (3/3 passing, 0 warnings).

- [ ] **Step 5: Commit**

```bash
git add crates/streambert-core/src/lib.rs crates/streambert-core/src/catalog/ crates/streambert-core/tests/catalog_tests.rs
git commit -m "feat(core): add TMDB and AniList catalog clients with caching"
```
