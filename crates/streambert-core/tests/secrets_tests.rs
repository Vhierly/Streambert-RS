use std::sync::Arc;
use std::thread;

use streambert_core::error::CoreError;
use streambert_core::secrets::{
    FallbackSecretStore, FileSecretStore, KeyringSecretStore, MemorySecretStore, SecretStore,
    SecretString, ANILIST_TOKEN_KEY, DEFAULT_SERVICE_NAME, TMDB_TOKEN_KEY, TRAKT_TOKEN_KEY,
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
fn test_fallback_secret_store_survives_primary_keyring_failure() {
    let dir = TempDir::new().unwrap();
    let secrets_path = dir.path().join(".secrets.json");

    let store = FallbackSecretStore::new(FailingSecretStore, FileSecretStore::new(&secrets_path));
    store.set(TMDB_TOKEN_KEY, "fallback-token").unwrap();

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

    reopened.delete(TMDB_TOKEN_KEY).unwrap();
    assert_eq!(reopened.get(TMDB_TOKEN_KEY).unwrap(), None);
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
