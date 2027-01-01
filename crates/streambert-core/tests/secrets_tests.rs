use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use streambert_core::error::CoreError;
use streambert_core::secrets::{
    FallbackSecretStore, FileSecretStore, KeyringSecretStore, MemorySecretStore,
    SecretStorageBackend, SecretStore, SecretString, ANILIST_TOKEN_KEY, DEFAULT_SERVICE_NAME,
    TMDB_TOKEN_KEY, TRAKT_TOKEN_KEY,
};
use tempfile::TempDir;

#[test]
fn test_secret_crud_and_thread_safety() {
    assert_eq!(DEFAULT_SERVICE_NAME, "streambert-rs");
    assert_eq!(TMDB_TOKEN_KEY, "tmdb_read_token");
    assert_eq!(ANILIST_TOKEN_KEY, "anilist_oauth_token");
    assert_eq!(TRAKT_TOKEN_KEY, "trakt_pkce_auth");

    // Ensure KeyringSecretStore constructors compile without accessing the OS keyring.
    let _default_keyring = KeyringSecretStore::default();
    let _custom_keyring = KeyringSecretStore::new("custom-service");

    let store = Arc::new(MemorySecretStore::new());

    assert_eq!(store.get(TMDB_TOKEN_KEY).unwrap(), None);

    store
        .set(TMDB_TOKEN_KEY, "super-secret-tmdb-token")
        .unwrap();
    let fetched = store
        .get(TMDB_TOKEN_KEY)
        .unwrap()
        .expect("secret should exist");
    assert_eq!(fetched.expose(), "super-secret-tmdb-token");
    assert_eq!(fetched, SecretString::from("super-secret-tmdb-token"));

    let store_clone = Arc::clone(&store);
    let handle = thread::spawn(move || store_clone.get(TMDB_TOKEN_KEY).unwrap());
    let thread_fetched = handle.join().expect("thread should not panic");
    assert_eq!(
        thread_fetched.as_ref().map(SecretString::expose),
        Some("super-secret-tmdb-token")
    );

    store.delete(TMDB_TOKEN_KEY).unwrap();
    assert_eq!(store.get(TMDB_TOKEN_KEY).unwrap(), None);

    // Deleting a non-existent key should succeed idempotently.
    store.delete(TMDB_TOKEN_KEY).unwrap();
}

#[test]
fn test_secret_empty_deletes_and_debug_redacts() {
    let raw = "my-sensitive-oauth-token";
    let secret = SecretString::from(raw.to_owned());
    let cloned = secret.clone();
    assert_eq!(secret, cloned);
    assert_eq!(secret.expose(), raw);

    let debug_output = format!("{secret:?}");
    assert_eq!(debug_output, "SecretString([REDACTED])");
    assert!(!debug_output.contains(raw));

    let store = MemorySecretStore::default();
    store.set(ANILIST_TOKEN_KEY, raw).unwrap();
    assert!(!format!("{store:?}").contains(raw));
    assert_eq!(
        store
            .get(ANILIST_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some(raw)
    );

    // Whitespace-only value deletes existing key.
    store.set(ANILIST_TOKEN_KEY, "   ").unwrap();
    assert_eq!(store.get(ANILIST_TOKEN_KEY).unwrap(), None);

    // Empty value also deletes existing key.
    store.set(TRAKT_TOKEN_KEY, "trakt-secret").unwrap();
    assert!(store.get(TRAKT_TOKEN_KEY).unwrap().is_some());
    store.set(TRAKT_TOKEN_KEY, "").unwrap();
    assert_eq!(store.get(TRAKT_TOKEN_KEY).unwrap(), None);
}

#[test]
fn test_memory_secret_store_rotation_and_delete_paths() {
    let store = MemorySecretStore::new();
    store.set(TMDB_TOKEN_KEY, "initial-memory-token").unwrap();
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("initial-memory-token")
    );

    // Rotating replaces the stored map value; the overwritten value is dropped.
    store.set(TMDB_TOKEN_KEY, "rotated-memory-token").unwrap();
    let rotated = store
        .get(TMDB_TOKEN_KEY)
        .unwrap()
        .expect("rotated secret should exist");
    assert_eq!(rotated.expose(), "rotated-memory-token");
    assert_ne!(rotated, SecretString::from("initial-memory-token"));

    // Removing the entry drops the stored map value, and repeated deletes stay idempotent.
    store.delete(TMDB_TOKEN_KEY).unwrap();
    assert_eq!(store.get(TMDB_TOKEN_KEY).unwrap(), None);
    store.delete(TMDB_TOKEN_KEY).unwrap();
    assert_eq!(store.get(TMDB_TOKEN_KEY).unwrap(), None);
}

struct FailingSecretStore;

impl SecretStore for FailingSecretStore {
    fn get(&self, _key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        Err(CoreError::SecretStore("keyring unavailable".to_owned()))
    }

    fn set(&self, _key: &str, _value: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("keyring unavailable".to_owned()))
    }

    fn delete(&self, _key: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("keyring unavailable".to_owned()))
    }
}

#[derive(Default)]
struct DeleteFailingMemoryStore {
    inner: MemorySecretStore,
}

impl SecretStore for DeleteFailingMemoryStore {
    fn get(&self, key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        self.inner.get(key)
    }

    fn set(&self, key: &str, value: &str) -> streambert_core::error::Result<()> {
        self.inner.set(key, value)
    }

    fn delete(&self, _key: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("primary delete failed".to_owned()))
    }
}

struct WriteFailingReadableStore {
    inner: Arc<MemorySecretStore>,
}

impl SecretStore for WriteFailingReadableStore {
    fn get(&self, key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        self.inner.get(key)
    }

    fn set(&self, _key: &str, _value: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("primary write failed".to_owned()))
    }

    fn delete(&self, key: &str) -> streambert_core::error::Result<()> {
        self.inner.delete(key)
    }
}

struct WriteAndDeleteFailingReadableStore {
    inner: Arc<MemorySecretStore>,
}

impl SecretStore for WriteAndDeleteFailingReadableStore {
    fn get(&self, key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        self.inner.get(key)
    }

    fn set(&self, _key: &str, _value: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("primary write failed".to_owned()))
    }

    fn delete(&self, _key: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("primary delete failed".to_owned()))
    }
}

struct TransientGetWriteDeleteFailingStore {
    inner: Arc<MemorySecretStore>,
    fail_get: Arc<AtomicBool>,
}

impl SecretStore for TransientGetWriteDeleteFailingStore {
    fn get(&self, key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        if self.fail_get.load(Ordering::SeqCst) {
            Err(CoreError::SecretStore(
                "primary read temporarily failed".to_owned(),
            ))
        } else {
            self.inner.get(key)
        }
    }

    fn set(&self, _key: &str, _value: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("primary write failed".to_owned()))
    }

    fn delete(&self, _key: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("primary delete failed".to_owned()))
    }
}

struct SharedMemoryStore {
    inner: Arc<MemorySecretStore>,
}

impl SecretStore for SharedMemoryStore {
    fn get(&self, key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        self.inner.get(key)
    }

    fn set(&self, key: &str, value: &str) -> streambert_core::error::Result<()> {
        self.inner.set(key, value)
    }

    fn delete(&self, key: &str) -> streambert_core::error::Result<()> {
        self.inner.delete(key)
    }
}

struct MarkerWriteFailingFallbackStore {
    inner: MemorySecretStore,
}

impl SecretStore for MarkerWriteFailingFallbackStore {
    fn get(&self, key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        self.inner.get(key)
    }

    fn set(&self, key: &str, value: &str) -> streambert_core::error::Result<()> {
        if key == TMDB_TOKEN_KEY {
            self.inner.set(key, value)
        } else {
            Err(CoreError::SecretStore(
                "fallback marker write failed".to_owned(),
            ))
        }
    }

    fn delete(&self, key: &str) -> streambert_core::error::Result<()> {
        self.inner.delete(key)
    }
}

struct MarkerReadFailingFallbackStore {
    inner: MemorySecretStore,
}

impl SecretStore for MarkerReadFailingFallbackStore {
    fn get(&self, key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        if key == TMDB_TOKEN_KEY {
            self.inner.get(key)
        } else {
            Err(CoreError::SecretStore(
                "fallback marker read failed".to_owned(),
            ))
        }
    }

    fn set(&self, key: &str, value: &str) -> streambert_core::error::Result<()> {
        self.inner.set(key, value)
    }

    fn delete(&self, key: &str) -> streambert_core::error::Result<()> {
        self.inner.delete(key)
    }
}

#[test]
fn test_file_secret_store_persists_across_restarts_and_redacts_debug() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");

    {
        let store = FileSecretStore::new(&secrets_path);
        store.set(TMDB_TOKEN_KEY, "persisted-tmdb-token").unwrap();
        assert!(!format!("{store:?}").contains("persisted-tmdb-token"));
    }

    let reopened = FileSecretStore::new(&secrets_path);
    let loaded = reopened
        .get(TMDB_TOKEN_KEY)
        .unwrap()
        .expect("token should reload from disk after restart");
    assert_eq!(loaded.expose(), "persisted-tmdb-token");

    reopened.delete(TMDB_TOKEN_KEY).unwrap();
    assert_eq!(reopened.get(TMDB_TOKEN_KEY).unwrap(), None);
}

#[test]
fn test_file_secret_store_rotation_and_delete_paths() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");
    let store = FileSecretStore::new(&secrets_path);

    store.set(TMDB_TOKEN_KEY, "initial-file-token").unwrap();
    let initial_on_disk = std::fs::read_to_string(&secrets_path).unwrap();
    assert!(!initial_on_disk.contains("initial-file-token"));

    // Rotating rewrites the decrypted map with the replacement value and drops old entries.
    store.set(TMDB_TOKEN_KEY, "rotated-file-token").unwrap();
    let rotated_on_disk = std::fs::read_to_string(&secrets_path).unwrap();
    assert_ne!(rotated_on_disk, initial_on_disk);
    assert!(!rotated_on_disk.contains("rotated-file-token"));
    assert_eq!(
        FileSecretStore::new(&secrets_path)
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("rotated-file-token")
    );

    // Deleting one key drops only that map entry and keeps other secrets readable.
    store.set(ANILIST_TOKEN_KEY, "anilist-file-token").unwrap();
    store.delete(TMDB_TOKEN_KEY).unwrap();
    assert_eq!(store.get(TMDB_TOKEN_KEY).unwrap(), None);
    assert_eq!(
        store
            .get(ANILIST_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("anilist-file-token")
    );

    // Deleting the last key removes the encrypted envelope and key files.
    store.delete(ANILIST_TOKEN_KEY).unwrap();
    assert_eq!(store.get(ANILIST_TOKEN_KEY).unwrap(), None);
    assert!(!secrets_path.exists());
    assert!(!dir.path().join(".secrets.json.key").exists());
}

#[test]
fn test_fallback_secret_store_survives_primary_keyring_failure() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");

    let store = FallbackSecretStore::new(FailingSecretStore, FileSecretStore::new(&secrets_path));
    store.set(TMDB_TOKEN_KEY, "fallback-token").unwrap();

    // The fallback copy is still readable while the primary remains unavailable.
    let reopened =
        FallbackSecretStore::new(FailingSecretStore, FileSecretStore::new(&secrets_path));
    assert_eq!(
        reopened
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("fallback-token")
    );

    // Fallback removal must still happen, but delete must not report success while
    // the primary keyring delete could not be confirmed.
    let delete_err = reopened
        .delete(TMDB_TOKEN_KEY)
        .expect_err("primary delete failure must propagate even when fallback held the key");
    assert!(
        matches!(&delete_err, CoreError::SecretStore(message) if message == "keyring unavailable"),
        "unexpected delete error: {delete_err}"
    );
    assert_eq!(reopened.get(TMDB_TOKEN_KEY).unwrap(), None);
    assert!(
        !secrets_path.exists(),
        "fallback secret file should be removed even when primary delete fails"
    );
}

#[test]
fn test_fallback_secret_store_delete_errors_when_primary_still_holds_secret() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");

    let primary = DeleteFailingMemoryStore::default();
    primary.set(TMDB_TOKEN_KEY, "primary-still-holds").unwrap();
    let fallback = FileSecretStore::new(&secrets_path);
    fallback.set(TMDB_TOKEN_KEY, "fallback-copy").unwrap();

    let store = FallbackSecretStore::new(primary, FileSecretStore::new(&secrets_path));
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("primary-still-holds")
    );

    let err = store
        .delete(TMDB_TOKEN_KEY)
        .expect_err("delete must fail when primary cannot confirm removal");
    assert!(
        matches!(&err, CoreError::SecretStore(message) if message == "primary delete failed"),
        "unexpected delete error: {err}"
    );

    // The fallback copy is removed, while the primary still holds the secret.
    assert_eq!(
        FileSecretStore::new(&secrets_path)
            .get(TMDB_TOKEN_KEY)
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("primary-still-holds")
    );
}

#[test]
fn test_fallback_secret_store_avoids_plaintext_mirror_and_preserves_keyring_errors() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");

    // 1. Primary success never creates fallback file on disk.
    let primary = MemorySecretStore::new();
    let store = FallbackSecretStore::new(primary, FileSecretStore::new(&secrets_path));
    store.set(TMDB_TOKEN_KEY, "keyring-primary-token").unwrap();
    assert!(
        !secrets_path.exists(),
        "working primary keyring must never mirror secrets to .secrets.json"
    );
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("keyring-primary-token")
    );
    store.delete(TMDB_TOKEN_KEY).unwrap();

    // 2. Primary delete error must NOT be masked when fallback does not hold the key.
    let failing = FallbackSecretStore::new(FailingSecretStore, FileSecretStore::new(&secrets_path));
    assert!(matches!(
        failing.delete(TMDB_TOKEN_KEY),
        Err(CoreError::SecretStore(_))
    ));
}

#[test]
fn test_file_secret_store_encrypts_at_rest_and_migrates_legacy_plaintext() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");
    let raw_token = "super-sensitive-fallback-value";

    // Encrypted at rest when written by FileSecretStore.
    let file_store = FileSecretStore::new(&secrets_path);
    file_store.set(TMDB_TOKEN_KEY, raw_token).unwrap();
    let on_disk = std::fs::read_to_string(&secrets_path).unwrap();
    assert!(
        !on_disk.contains(raw_token),
        "encrypted secret file must not contain plaintext token"
    );
    assert!(on_disk.contains("\"aes-256-gcm\""));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let key_path = dir.path().join(".secrets.json.key");
        for path in [&secrets_path, &key_path] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "expected 0o600 permissions on {path:?}");
        }
    }

    // Deleting the last key removes both envelope and key files cleanly.
    file_store.delete(TMDB_TOKEN_KEY).unwrap();
    assert!(!secrets_path.exists());
    assert!(!dir.path().join(".secrets.json.key").exists());

    // Legacy v0.5.0 plaintext .secrets.json migrates seamlessly into primary keyring on get().
    std::fs::write(
        &secrets_path,
        r#"{"tmdb_read_token":"legacy-v050-plaintext-token"}"#,
    )
    .unwrap();
    let migrated_store = FallbackSecretStore::new(
        MemorySecretStore::new(),
        FileSecretStore::new(&secrets_path),
    );
    let migrated = migrated_store
        .get(TMDB_TOKEN_KEY)
        .unwrap()
        .expect("legacy plaintext token must still load");
    assert_eq!(migrated.expose(), "legacy-v050-plaintext-token");
    assert!(
        !secrets_path.exists(),
        "migrated secret should be removed from fallback file once stored in primary"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn test_windows_file_secret_store_wraps_key_with_dpapi_and_upgrades_legacy_v2() {
    use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};

    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");
    let key_path = dir.path().join(".secrets.json.key");

    // 1. New FileSecretStore writes wrap the AES key using Windows DPAPI.
    {
        let store = FileSecretStore::new(&secrets_path);
        store.set(TMDB_TOKEN_KEY, "dpapi-protected-tmdb").unwrap();
    }
    let key_on_disk = std::fs::read_to_string(&key_path).unwrap();
    assert!(
        key_on_disk.starts_with("dpapi:v1:"),
        "expected DPAPI-prefixed key on Windows, got {key_on_disk}"
    );
    assert!(
        BASE64_STANDARD.decode(key_on_disk.trim()).is_err(),
        "DPAPI-protected key file must not decode as raw base64 AES key bytes"
    );

    let reopened = FileSecretStore::new(&secrets_path);
    assert_eq!(
        reopened
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("dpapi-protected-tmdb")
    );

    // 2. Tampered DPAPI key file must fail cleanly without leaking or panicking.
    std::fs::write(&key_path, "dpapi:v1:AAAA").unwrap();
    assert!(matches!(
        reopened.get(TMDB_TOKEN_KEY),
        Err(CoreError::SecretStore(_))
    ));

    // 3. Legacy v2 raw base64 .key + encrypted envelope upgrades seamlessly in place.
    let legacy_dir = TempDir::new().unwrap();
    let legacy_secrets_path = legacy_dir.path().join(".secrets.json");
    let legacy_key_path = legacy_dir.path().join(".secrets.json.key");

    let raw_key = [0x42u8; 32];
    let raw_key_b64 = BASE64_STANDARD.encode(raw_key);
    let nonce_bytes = [0x11u8; 12];
    let unbound = UnboundKey::new(&AES_256_GCM, &raw_key).unwrap();
    let aes_key = LessSafeKey::new(unbound);
    let mut payload =
        br#"{"tmdb_read_token":"legacy-v2-tmdb","anilist_oauth_token":"legacy-v2-anilist"}"#
            .to_vec();
    aes_key
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(b"streambert-rs:file-secret-store:v2"),
            &mut payload,
        )
        .unwrap();
    let legacy_envelope = serde_json::json!({
        "version": 2,
        "alg": "aes-256-gcm",
        "nonce": BASE64_STANDARD.encode(nonce_bytes),
        "ciphertext": BASE64_STANDARD.encode(&payload),
    });
    std::fs::write(
        &legacy_secrets_path,
        serde_json::to_vec_pretty(&legacy_envelope).unwrap(),
    )
    .unwrap();
    std::fs::write(&legacy_key_path, raw_key_b64.as_bytes()).unwrap();

    let upgraded_store = FileSecretStore::new(&legacy_secrets_path);
    assert_eq!(
        upgraded_store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("legacy-v2-tmdb")
    );
    assert_eq!(
        upgraded_store
            .get(ANILIST_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("legacy-v2-anilist")
    );

    let upgraded_key_on_disk = std::fs::read_to_string(&legacy_key_path).unwrap();
    assert!(
        upgraded_key_on_disk.starts_with("dpapi:v1:"),
        "expected legacy v2 key to upgrade in place to DPAPI format"
    );
    assert_ne!(upgraded_key_on_disk.trim(), raw_key_b64);

    let reopened_upgraded = FileSecretStore::new(&legacy_secrets_path);
    assert_eq!(
        reopened_upgraded
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("legacy-v2-tmdb")
    );
    assert_eq!(
        reopened_upgraded
            .get(ANILIST_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("legacy-v2-anilist")
    );
}

#[test]
fn test_fallback_secret_store_reports_active_storage_backend() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");

    assert_eq!(
        MemorySecretStore::new().storage_backend(),
        SecretStorageBackend::Memory
    );
    assert_eq!(
        KeyringSecretStore::default().storage_backend(),
        SecretStorageBackend::OsKeyring
    );
    assert_eq!(
        FileSecretStore::new(&secrets_path).storage_backend(),
        SecretStorageBackend::EncryptedFileFallback
    );

    let primary_ok = FallbackSecretStore::new(
        MemorySecretStore::new(),
        FileSecretStore::new(&secrets_path),
    );
    primary_ok.set(TMDB_TOKEN_KEY, "primary-token").unwrap();
    assert_eq!(primary_ok.storage_backend(), SecretStorageBackend::Memory);
    assert_eq!(
        primary_ok
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("primary-token")
    );
    assert_eq!(primary_ok.storage_backend(), SecretStorageBackend::Memory);

    let fallback_active =
        FallbackSecretStore::new(FailingSecretStore, FileSecretStore::new(&secrets_path));
    fallback_active
        .set(TMDB_TOKEN_KEY, "fallback-token")
        .unwrap();
    assert_eq!(
        fallback_active.storage_backend(),
        SecretStorageBackend::EncryptedFileFallback
    );
    assert_eq!(
        fallback_active
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("fallback-token")
    );
    assert_eq!(
        fallback_active.storage_backend(),
        SecretStorageBackend::EncryptedFileFallback
    );
}

struct DeleteFailingSharedStore {
    inner: Arc<MemorySecretStore>,
}

impl SecretStore for DeleteFailingSharedStore {
    fn get(&self, key: &str) -> streambert_core::error::Result<Option<SecretString>> {
        self.inner.get(key)
    }

    fn set(&self, key: &str, value: &str) -> streambert_core::error::Result<()> {
        self.inner.set(key, value)
    }

    fn delete(&self, _key: &str) -> streambert_core::error::Result<()> {
        Err(CoreError::SecretStore("fallback delete failed".to_owned()))
    }
}

#[test]
fn test_fallback_secret_store_set_propagates_fallback_delete_failure() {
    let fallback_inner = Arc::new(MemorySecretStore::new());
    fallback_inner
        .set(TMDB_TOKEN_KEY, "stale-fallback-token")
        .unwrap();
    let store = FallbackSecretStore::new(
        MemorySecretStore::new(),
        DeleteFailingSharedStore {
            inner: Arc::clone(&fallback_inner),
        },
    );

    let err = store
        .set(TMDB_TOKEN_KEY, "new-primary-token")
        .expect_err("fallback delete failure must not be swallowed after primary write");
    assert!(
        matches!(&err, CoreError::SecretStore(message) if message == "fallback delete failed"),
        "unexpected set error: {err}"
    );
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("new-primary-token")
    );
    assert_eq!(
        fallback_inner
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("stale-fallback-token"),
        "stale fallback copy remains when its delete failed"
    );
}

#[test]
fn test_fallback_secret_store_migration_get_propagates_fallback_delete_failure() {
    let fallback_inner = Arc::new(MemorySecretStore::new());
    fallback_inner
        .set(TMDB_TOKEN_KEY, "fallback-migrated-token")
        .unwrap();
    let store = FallbackSecretStore::new(
        MemorySecretStore::new(),
        DeleteFailingSharedStore {
            inner: Arc::clone(&fallback_inner),
        },
    );

    let err = store
        .get(TMDB_TOKEN_KEY)
        .expect_err("migration cleanup failure must not be reported as success");
    assert!(
        matches!(&err, CoreError::SecretStore(message) if message == "fallback delete failed"),
        "unexpected get error: {err}"
    );
    assert_eq!(
        fallback_inner
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("fallback-migrated-token"),
        "fallback copy remains when its delete failed"
    );
    // The primary copy was written before cleanup failed, so a retry reads it.
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("fallback-migrated-token")
    );
}

#[test]
fn test_fallback_secret_store_set_primary_write_failure_clears_stale_primary() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");
    let primary_inner = Arc::new(MemorySecretStore::new());
    primary_inner
        .set(TMDB_TOKEN_KEY, "old-primary-token")
        .unwrap();
    let store = FallbackSecretStore::new(
        WriteFailingReadableStore {
            inner: Arc::clone(&primary_inner),
        },
        FileSecretStore::new(&secrets_path),
    );

    store
        .set(TMDB_TOKEN_KEY, "new-fallback-token")
        .expect("fallback write plus stale primary cleanup should succeed");

    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("new-fallback-token"),
        "new fallback secret must not be shadowed by a stale readable primary value"
    );
    assert_eq!(
        store.storage_backend(),
        SecretStorageBackend::EncryptedFileFallback
    );
    assert_eq!(
        primary_inner.get(TMDB_TOKEN_KEY).unwrap(),
        None,
        "stale primary entry must be cleared when fallback becomes authoritative"
    );
}

#[test]
fn test_fallback_secret_store_set_primary_write_and_delete_failure_marks_override() {
    let primary_inner = Arc::new(MemorySecretStore::new());
    primary_inner
        .set(TMDB_TOKEN_KEY, "old-primary-token")
        .unwrap();
    let store = FallbackSecretStore::new(
        WriteAndDeleteFailingReadableStore {
            inner: Arc::clone(&primary_inner),
        },
        MemorySecretStore::new(),
    );

    store.set(TMDB_TOKEN_KEY, "new-fallback-token").expect(
        "fallback write must succeed and mark fallback authoritative when stale primary remains",
    );
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("new-fallback-token"),
        "fallback override must win over the stale readable primary value"
    );
    assert_eq!(
        primary_inner
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("old-primary-token")
    );
}

#[test]
fn test_fallback_secret_store_set_primary_delete_and_get_failure_marks_override() {
    let primary_inner = Arc::new(MemorySecretStore::new());
    primary_inner
        .set(TMDB_TOKEN_KEY, "old-primary-token")
        .unwrap();
    let fail_get = Arc::new(AtomicBool::new(true));
    let store = FallbackSecretStore::new(
        TransientGetWriteDeleteFailingStore {
            inner: Arc::clone(&primary_inner),
            fail_get: Arc::clone(&fail_get),
        },
        MemorySecretStore::new(),
    );

    store
        .set(TMDB_TOKEN_KEY, "new-fallback-token")
        .expect("fallback write must succeed even when primary cleanup state is unverifiable");

    // Once the primary recovers it still holds the old value; the persisted override
    // marker must keep serving the new fallback secret instead.
    fail_get.store(false, Ordering::SeqCst);
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("new-fallback-token")
    );
}

#[test]
fn test_fallback_secret_store_override_marker_survives_reopen_and_clears_on_primary_set() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");
    let primary_inner = Arc::new(MemorySecretStore::new());
    primary_inner
        .set(TMDB_TOKEN_KEY, "old-primary-token")
        .unwrap();

    {
        let store = FallbackSecretStore::new(
            WriteAndDeleteFailingReadableStore {
                inner: Arc::clone(&primary_inner),
            },
            FileSecretStore::new(&secrets_path),
        );
        store
            .set(TMDB_TOKEN_KEY, "new-fallback-token")
            .expect("fallback write with override marker should succeed");
    }

    let reopened = FallbackSecretStore::new(
        SharedMemoryStore {
            inner: Arc::clone(&primary_inner),
        },
        FileSecretStore::new(&secrets_path),
    );
    assert_eq!(
        reopened
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("new-fallback-token"),
        "persisted override marker must prevent stale primary shadowing after restart"
    );

    // A successful primary write clears the override and fallback copy.
    reopened
        .set(TMDB_TOKEN_KEY, "recovered-primary-token")
        .unwrap();
    assert_eq!(
        reopened
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("recovered-primary-token")
    );
    assert!(
        FileSecretStore::new(&secrets_path)
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .is_none(),
        "fallback copy should be removed after primary write succeeds"
    );
}

#[test]
fn test_fallback_secret_store_override_marker_write_failure_fails_closed() {
    let primary_inner = Arc::new(MemorySecretStore::new());
    primary_inner
        .set(TMDB_TOKEN_KEY, "old-primary-token")
        .unwrap();
    let store = FallbackSecretStore::new(
        WriteAndDeleteFailingReadableStore {
            inner: Arc::clone(&primary_inner),
        },
        MarkerWriteFailingFallbackStore {
            inner: MemorySecretStore::new(),
        },
    );

    let err = store
        .set(TMDB_TOKEN_KEY, "new-fallback-token")
        .expect_err("marker write failure must fail closed");
    assert!(
        matches!(&err, CoreError::SecretStore(message) if message == "fallback marker write failed"),
        "unexpected set error: {err}"
    );
}

#[test]
fn test_fallback_secret_store_override_marker_read_error_prefers_fallback_copy() {
    let primary_inner = Arc::new(MemorySecretStore::new());
    primary_inner
        .set(TMDB_TOKEN_KEY, "old-primary-token")
        .unwrap();
    let store = FallbackSecretStore::new(
        WriteAndDeleteFailingReadableStore {
            inner: Arc::clone(&primary_inner),
        },
        MarkerReadFailingFallbackStore {
            inner: MemorySecretStore::new(),
        },
    );

    store
        .set(TMDB_TOKEN_KEY, "new-fallback-token")
        .expect("marker can be written even though marker reads fail");
    assert_eq!(
        store
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("new-fallback-token"),
        "marker read error must still prefer the fallback copy over stale primary"
    );
}

#[test]
fn test_fallback_secret_store_set_primary_write_failure_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");
    let primary_inner = Arc::new(MemorySecretStore::new());
    primary_inner
        .set(TMDB_TOKEN_KEY, "old-primary-token")
        .unwrap();

    {
        let store = FallbackSecretStore::new(
            WriteFailingReadableStore {
                inner: Arc::clone(&primary_inner),
            },
            FileSecretStore::new(&secrets_path),
        );
        store
            .set(TMDB_TOKEN_KEY, "new-fallback-token")
            .expect("stale primary cleanup should succeed");
    }

    let reopened = FallbackSecretStore::new(
        WriteFailingReadableStore {
            inner: Arc::clone(&primary_inner),
        },
        FileSecretStore::new(&secrets_path),
    );
    assert_eq!(
        reopened
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(SecretString::expose),
        Some("new-fallback-token")
    );
}

#[cfg(unix)]
#[test]
fn test_file_secret_store_tightens_broad_permissions_on_read() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");
    let key_path = dir.path().join(".secrets.json.key");
    let store = FileSecretStore::new(&secrets_path);
    store.set(TMDB_TOKEN_KEY, "perm-token").unwrap();

    for path in [&secrets_path, &key_path] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    // Loading the encrypted map tightens both the envelope and key file back to 0600.
    let loaded = store
        .get(TMDB_TOKEN_KEY)
        .unwrap()
        .expect("token should load");
    assert_eq!(loaded.expose(), "perm-token");
    for path in [&secrets_path, &key_path] {
        let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected 0o600 permissions on {path:?}");
    }
}
