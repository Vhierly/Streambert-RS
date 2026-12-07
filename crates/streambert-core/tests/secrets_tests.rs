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
