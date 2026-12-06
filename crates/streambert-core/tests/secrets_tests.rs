use std::sync::Arc;
use std::thread;

use streambert_core::secrets::{
    KeyringSecretStore, MemorySecretStore, SecretStore, SecretString, ANILIST_TOKEN_KEY,
    DEFAULT_SERVICE_NAME, TMDB_TOKEN_KEY, TRAKT_TOKEN_KEY,
};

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
