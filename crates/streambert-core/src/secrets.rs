use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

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

/// Local JSON file-backed [`SecretStore`] used when the OS keyring is unavailable.
pub struct FileSecretStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileSecretStore {
    /// Creates a local file-backed secret store at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Mutex::new(()),
        }
    }

    /// Returns the filesystem path where secrets are persisted.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_map(&self) -> Result<HashMap<String, String>> {
        if !self.path.exists() {
            return Ok(HashMap::new());
        }
        let raw = fs::read_to_string(&self.path)
            .map_err(|err| CoreError::SecretStore(format!("read secret file failed: {err}")))?;
        if raw.trim().is_empty() {
            return Ok(HashMap::new());
        }
        serde_json::from_str(&raw)
            .map_err(|err| CoreError::SecretStore(format!("parse secret file failed: {err}")))
    }

    fn write_map(&self, map: &HashMap<String, String>) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                CoreError::SecretStore(format!("create secret dir failed: {err}"))
            })?;
        }
        let payload = serde_json::to_string_pretty(map).map_err(|err| {
            CoreError::SecretStore(format!("serialize secret file failed: {err}"))
        })?;
        fs::write(&self.path, payload)
            .map_err(|err| CoreError::SecretStore(format!("write secret file failed: {err}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(0o600);
            let _ = fs::set_permissions(&self.path, perms);
        }
        Ok(())
    }
}

impl fmt::Debug for FileSecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileSecretStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl SecretStore for FileSecretStore {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| CoreError::SecretStore("file secret store lock poisoned".to_owned()))?;
        let map = self.read_map()?;
        Ok(map.get(key).cloned().map(SecretString::from))
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        if value.trim().is_empty() {
            return self.delete(key);
        }
        let _guard = self
            .lock
            .lock()
            .map_err(|_| CoreError::SecretStore("file secret store lock poisoned".to_owned()))?;
        let mut map = self.read_map()?;
        map.insert(key.to_owned(), value.to_owned());
        self.write_map(&map)
    }

    fn delete(&self, key: &str) -> Result<()> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| CoreError::SecretStore("file secret store lock poisoned".to_owned()))?;
        if !self.path.exists() {
            return Ok(());
        }
        let mut map = self.read_map()?;
        if map.remove(key).is_some() {
            self.write_map(&map)?;
        }
        Ok(())
    }
}

/// Composite [`SecretStore`] that tries a primary OS keyring first and falls back locally.
#[derive(Debug)]
pub struct FallbackSecretStore<P, F> {
    primary: P,
    fallback: F,
}

impl<P, F> FallbackSecretStore<P, F> {
    /// Creates a composite secret store using `primary` with `fallback` backup.
    pub fn new(primary: P, fallback: F) -> Self {
        Self { primary, fallback }
    }
}

impl<P: SecretStore, F: SecretStore> SecretStore for FallbackSecretStore<P, F> {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        if let Ok(Some(secret)) = self.primary.get(key) {
            return Ok(Some(secret));
        }
        self.fallback.get(key)
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        if value.trim().is_empty() {
            return self.delete(key);
        }
        let primary_res = self.primary.set(key, value);
        // Mirror locally as well so restarts never lose the token if the OS keyring
        // backend cannot be unlocked or drops credentials across updates.
        let fallback_res = self.fallback.set(key, value);
        match (primary_res, fallback_res) {
            (Ok(()), _) | (_, Ok(())) => Ok(()),
            (Err(err), Err(_)) => Err(err),
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        let primary_res = self.primary.delete(key);
        let fallback_res = self.fallback.delete(key);
        match (primary_res, fallback_res) {
            (Ok(()), _) | (_, Ok(())) => Ok(()),
            (Err(err), Err(_)) => Err(err),
        }
    }
}
