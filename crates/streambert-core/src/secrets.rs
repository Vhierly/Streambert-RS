use std::collections::HashMap;
use std::fmt;
use std::sync::RwLock;

use zeroize::Zeroize;

use crate::error::{CoreError, Result};

/// Default OS keyring service identifier for `streambert-rs`.
pub const DEFAULT_SERVICE_NAME: &str = "streambert-rs";

/// Key under which the TMDB API read access token is stored.
pub const TMDB_TOKEN_KEY: &str = "tmdb_read_token";

/// Key under which the AniList OAuth token is stored.
pub const ANILIST_TOKEN_KEY: &str = "anilist_oauth_token";

/// Key under which the Trakt PKCE auth payload is stored.
pub const TRAKT_TOKEN_KEY: &str = "trakt_pkce_auth";

/// Wrapper for secret strings that redacts its value in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    /// Returns the underlying secret string slice.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString([REDACTED])")
    }
}

/// Abstract key-value store for sensitive credentials and tokens.
pub trait SecretStore: Send + Sync {
    /// Retrieves a secret by key, returning `None` if no entry exists.
    fn get(&self, key: &str) -> Result<Option<SecretString>>;

    /// Stores a secret under `key`. Empty or whitespace-only values delete the key.
    fn set(&self, key: &str, value: &str) -> Result<()>;

    /// Deletes a secret by key. Deleting a missing key succeeds.
    fn delete(&self, key: &str) -> Result<()>;
}

/// Thread-safe in-memory [`SecretStore`] for offline tests and ephemeral sessions.
#[derive(Default)]
pub struct MemorySecretStore {
    entries: RwLock<HashMap<String, String>>,
}

impl MemorySecretStore {
    /// Creates an empty in-memory secret store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemorySecretStore").finish_non_exhaustive()
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        let guard = self
            .entries
            .read()
            .map_err(|_| CoreError::SecretStore("memory secret store lock poisoned".to_owned()))?;
        Ok(guard.get(key).cloned().map(SecretString::from))
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        if value.trim().is_empty() {
            return self.delete(key);
        }
        let mut guard = self
            .entries
            .write()
            .map_err(|_| CoreError::SecretStore("memory secret store lock poisoned".to_owned()))?;
        guard.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        let mut guard = self
            .entries
            .write()
            .map_err(|_| CoreError::SecretStore("memory secret store lock poisoned".to_owned()))?;
        guard.remove(key);
        Ok(())
    }
}

/// OS credential manager backed [`SecretStore`] using the `keyring` crate.
#[derive(Debug, Clone)]
pub struct KeyringSecretStore {
    service: String,
}

impl KeyringSecretStore {
    /// Creates a keyring store scoped to the given OS service name.
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, key)
            .map_err(|err| map_keyring_error("open entry", key, err))
    }
}

impl Default for KeyringSecretStore {
    fn default() -> Self {
        Self::new(DEFAULT_SERVICE_NAME)
    }
}

impl SecretStore for KeyringSecretStore {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        let entry = self.entry(key)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(SecretString::from(secret))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(map_keyring_error("get", key, err)),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        if value.trim().is_empty() {
            return self.delete(key);
        }
        let entry = self.entry(key)?;
        entry
            .set_password(value)
            .map_err(|err| map_keyring_error("set", key, err))
    }

    fn delete(&self, key: &str) -> Result<()> {
        let entry = self.entry(key)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_keyring_error("delete", key, err)),
        }
    }
}

fn map_keyring_error(action: &str, key: &str, err: keyring::Error) -> CoreError {
    let detail = match err {
        keyring::Error::BadEncoding(_) => "stored credential is not valid UTF-8".to_owned(),
        other => other.to_string(),
    };
    CoreError::SecretStore(format!("keyring {action} failed for key '{key}': {detail}"))
}
