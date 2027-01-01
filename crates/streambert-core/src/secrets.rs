use std::collections::HashMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::error::{CoreError, Result};

const SECRET_ENVELOPE_VERSION: u8 = 2;
const SECRET_ENVELOPE_ALG: &str = "aes-256-gcm";
const SECRET_ENVELOPE_AAD: &[u8] = b"streambert-rs:file-secret-store:v2";
const WINDOWS_DPAPI_KEY_PREFIX: &str = "dpapi:v1:";
#[cfg(target_os = "windows")]
const WINDOWS_DPAPI_KEY_ENTROPY: &[u8] = b"streambert-rs:file-secret-store:key:v3";

/// Default OS keyring service identifier for `streambert-rs`.
pub const DEFAULT_SERVICE_NAME: &str = "streambert-rs";

/// Reserved fallback-store key prefix for per-key override markers. A marker means the fallback
/// copy is authoritative and must win over a possibly stale primary value.
const FALLBACK_OVERRIDE_MARKER_PREFIX: &str = "__streambert_fallback_override__:";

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

/// Internal in-memory map value that zeroizes plaintext bytes when overwritten, removed, or dropped.
#[derive(Clone)]
struct ZeroizingString(String);

impl ZeroizingString {
    fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for ZeroizingString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl From<&str> for ZeroizingString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl Serialize for ZeroizingString {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.expose())
    }
}

impl<'de> Deserialize<'de> for ZeroizingString {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Self)
    }
}

type SecretMap = HashMap<String, ZeroizingString>;

/// Non-secret indicator of which storage backend is currently active for credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretStorageBackend {
    #[default]
    OsKeyring,
    EncryptedFileFallback,
    Memory,
}

/// Abstract key-value store for sensitive credentials and tokens.
pub trait SecretStore: Send + Sync {
    /// Retrieves a secret by key, returning `None` if no entry exists.
    fn get(&self, key: &str) -> Result<Option<SecretString>>;

    /// Stores a secret under `key`. Empty or whitespace-only values delete the key.
    fn set(&self, key: &str, value: &str) -> Result<()>;

    /// Deletes a secret by key. Deleting a missing key succeeds.
    fn delete(&self, key: &str) -> Result<()>;

    /// Reports which non-secret storage backend is currently active.
    fn storage_backend(&self) -> SecretStorageBackend {
        SecretStorageBackend::OsKeyring
    }
}

/// Thread-safe in-memory [`SecretStore`] for offline tests and ephemeral sessions.
#[derive(Default)]
pub struct MemorySecretStore {
    entries: RwLock<SecretMap>,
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
        Ok(guard
            .get(key)
            .map(|value| SecretString::from(value.expose().to_owned())))
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        if value.trim().is_empty() {
            return self.delete(key);
        }
        let mut guard = self
            .entries
            .write()
            .map_err(|_| CoreError::SecretStore("memory secret store lock poisoned".to_owned()))?;
        guard.insert(key.to_owned(), ZeroizingString::from(value));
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

    fn storage_backend(&self) -> SecretStorageBackend {
        SecretStorageBackend::Memory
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

    fn storage_backend(&self) -> SecretStorageBackend {
        SecretStorageBackend::OsKeyring
    }
}

fn map_keyring_error(action: &str, key: &str, err: keyring::Error) -> CoreError {
    let detail = match err {
        keyring::Error::BadEncoding(_) => "stored credential is not valid UTF-8".to_owned(),
        other => other.to_string(),
    };
    CoreError::SecretStore(format!("keyring {action} failed for key '{key}': {detail}"))
}

#[derive(Debug, Serialize, Deserialize)]
struct EncryptedSecretEnvelope {
    version: u8,
    alg: String,
    nonce: String,
    ciphertext: String,
}

/// Local encrypted JSON file-backed [`SecretStore`] used when the OS keyring is unavailable.
///
/// On Windows the AES-256-GCM key file is wrapped with user-scoped DPAPI. On non-Windows
/// platforms the key is stored as base64 in a sibling `.key` file guarded only by strict
/// `0o600` permissions on Unix; the data directory holds both ciphertext and key and must
/// be treated as sensitive (for example, do not sync it to untrusted storage).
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

    fn key_path(&self) -> PathBuf {
        let mut os = self.path.as_os_str().to_owned();
        os.push(".key");
        PathBuf::from(os)
    }

    fn load_key(&self) -> Result<Option<[u8; 32]>> {
        let kp = self.key_path();
        reject_if_symlink(&kp)?;
        if !kp.exists() {
            return Ok(None);
        }
        #[cfg(unix)]
        enforce_private_permissions(&kp)?;
        let mut raw = fs::read_to_string(&kp)
            .map_err(|err| CoreError::SecretStore(format!("read secret key failed: {err}")))?;
        let decode_res = decode_key_from_disk(raw.trim());
        raw.zeroize();
        let (mut key, needs_upgrade) = decode_res?;
        if needs_upgrade {
            if let Err(err) = self.persist_key(&key) {
                key.zeroize();
                return Err(err);
            }
        }
        Ok(Some(key))
    }

    fn persist_key(&self, key: &[u8; 32]) -> Result<()> {
        let encoded = encode_key_for_disk(key)?;
        write_bytes_atomic_private(&self.key_path(), encoded.as_bytes())
    }

    fn load_or_create_key(&self) -> Result<[u8; 32]> {
        if let Some(key) = self.load_key()? {
            return Ok(key);
        }
        let mut key = [0u8; 32];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| CoreError::SecretStore("failed generating secret store key".to_owned()))?;
        if let Err(err) = self.persist_key(&key) {
            key.zeroize();
            return Err(err);
        }
        Ok(key)
    }

    fn decrypt_envelope(&self, env: &EncryptedSecretEnvelope) -> Result<SecretMap> {
        if env.version != SECRET_ENVELOPE_VERSION || env.alg != SECRET_ENVELOPE_ALG {
            return Err(CoreError::SecretStore(
                "unsupported encrypted secret envelope format".to_owned(),
            ));
        }
        let mut nonce_bytes = BASE64_STANDARD
            .decode(env.nonce.trim())
            .map_err(|err| CoreError::SecretStore(format!("invalid secret nonce: {err}")))?;
        if nonce_bytes.len() != 12 {
            nonce_bytes.zeroize();
            return Err(CoreError::SecretStore(
                "invalid encrypted secret nonce length".to_owned(),
            ));
        }
        let mut nonce_arr = [0u8; 12];
        nonce_arr.copy_from_slice(&nonce_bytes);
        nonce_bytes.zeroize();

        let mut buf = BASE64_STANDARD
            .decode(env.ciphertext.trim())
            .map_err(|err| CoreError::SecretStore(format!("invalid secret ciphertext: {err}")))?;
        let mut key_bytes = self.load_key()?.ok_or_else(|| {
            CoreError::SecretStore("missing secret store encryption key".to_owned())
        })?;
        let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
            .map_err(|_| CoreError::SecretStore("invalid AES-256-GCM secret store key".to_owned()));
        key_bytes.zeroize();
        let key = LessSafeKey::new(unbound?);

        let open_res = key.open_in_place(
            Nonce::assume_unique_for_key(nonce_arr),
            Aad::from(SECRET_ENVELOPE_AAD),
            &mut buf,
        );
        nonce_arr.zeroize();
        let plaintext = match open_res {
            Ok(pt) => pt,
            Err(_) => {
                buf.zeroize();
                return Err(CoreError::SecretStore(
                    "failed decrypting local secret store".to_owned(),
                ));
            }
        };
        let parsed = serde_json::from_slice::<SecretMap>(plaintext).map_err(|err| {
            CoreError::SecretStore(format!("parse decrypted secrets failed: {err}"))
        });
        buf.zeroize();
        parsed
    }

    fn encrypt_map(&self, map: &SecretMap) -> Result<Vec<u8>> {
        let mut key_bytes = self.load_or_create_key()?;
        let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
            .map_err(|_| CoreError::SecretStore("invalid AES-256-GCM secret store key".to_owned()));
        key_bytes.zeroize();
        let key = LessSafeKey::new(unbound?);

        let mut nonce_arr = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce_arr)
            .map_err(|_| CoreError::SecretStore("failed generating secret nonce".to_owned()))?;
        let mut plaintext = serde_json::to_vec(map).map_err(|err| {
            CoreError::SecretStore(format!("serialize secret file failed: {err}"))
        })?;

        if key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_arr),
                Aad::from(SECRET_ENVELOPE_AAD),
                &mut plaintext,
            )
            .is_err()
        {
            nonce_arr.zeroize();
            plaintext.zeroize();
            return Err(CoreError::SecretStore(
                "failed encrypting local secret store".to_owned(),
            ));
        }

        let envelope = EncryptedSecretEnvelope {
            version: SECRET_ENVELOPE_VERSION,
            alg: SECRET_ENVELOPE_ALG.to_owned(),
            nonce: BASE64_STANDARD.encode(nonce_arr),
            ciphertext: BASE64_STANDARD.encode(&plaintext),
        };
        nonce_arr.zeroize();
        plaintext.zeroize();

        serde_json::to_vec_pretty(&envelope).map_err(|err| {
            CoreError::SecretStore(format!("serialize encrypted secret envelope failed: {err}"))
        })
    }

    fn read_map(&self) -> Result<(SecretMap, bool)> {
        reject_if_symlink(&self.path)?;
        if !self.path.exists() {
            return Ok((HashMap::new(), false));
        }
        #[cfg(unix)]
        enforce_private_permissions(&self.path)?;
        let mut raw = fs::read_to_string(&self.path)
            .map_err(|err| CoreError::SecretStore(format!("read secret file failed: {err}")))?;
        if raw.trim().is_empty() {
            raw.zeroize();
            return Ok((HashMap::new(), false));
        }
        if let Ok(env) = serde_json::from_str::<EncryptedSecretEnvelope>(&raw) {
            raw.zeroize();
            let map = self.decrypt_envelope(&env)?;
            return Ok((map, false));
        }
        let legacy = serde_json::from_str::<SecretMap>(&raw)
            .map_err(|err| CoreError::SecretStore(format!("parse secret file failed: {err}")));
        raw.zeroize();
        Ok((legacy?, true))
    }

    fn write_map(&self, map: &SecretMap) -> Result<()> {
        if map.is_empty() {
            for target in [self.path.clone(), self.key_path()] {
                match fs::remove_file(&target) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(CoreError::SecretStore(format!(
                            "remove empty secret file failed: {err}"
                        )));
                    }
                }
            }
            return Ok(());
        }
        let mut payload = self.encrypt_map(map)?;
        let res = write_bytes_atomic_private(&self.path, &payload);
        payload.zeroize();
        res
    }
}

fn encode_key_for_disk(key: &[u8; 32]) -> Result<Zeroizing<String>> {
    #[cfg(target_os = "windows")]
    {
        let mut protected = windows_dpapi::encrypt_data(
            key,
            windows_dpapi::Scope::User,
            Some(WINDOWS_DPAPI_KEY_ENTROPY),
        )
        .map_err(|err| {
            CoreError::SecretStore(format!(
                "protect secret key with Windows DPAPI failed: {err}"
            ))
        })?;
        let mut b64 = BASE64_STANDARD.encode(&protected);
        protected.zeroize();
        let out = Zeroizing::new(format!("{WINDOWS_DPAPI_KEY_PREFIX}{b64}"));
        b64.zeroize();
        Ok(out)
    }
    #[cfg(not(target_os = "windows"))]
    {
        // No platform key-protection API is assumed here; the caller writes this
        // encoded key with strict 0600 permissions on Unix. Zeroizing wipes the
        // intermediate base64 buffer as soon as the write finishes.
        Ok(Zeroizing::new(BASE64_STANDARD.encode(key)))
    }
}

fn decode_raw_base64_key(trimmed: &str) -> Result<[u8; 32]> {
    let mut decoded = BASE64_STANDARD
        .decode(trimmed)
        .map_err(|err| CoreError::SecretStore(format!("decode secret key failed: {err}")))?;
    if decoded.len() != 32 {
        decoded.zeroize();
        return Err(CoreError::SecretStore(
            "invalid secret store key length".to_owned(),
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&decoded);
    decoded.zeroize();
    Ok(key)
}

fn decode_key_from_disk(trimmed: &str) -> Result<([u8; 32], bool)> {
    #[cfg(target_os = "windows")]
    {
        if let Some(encoded_blob) = trimmed.strip_prefix(WINDOWS_DPAPI_KEY_PREFIX) {
            let mut blob = BASE64_STANDARD.decode(encoded_blob.trim()).map_err(|err| {
                CoreError::SecretStore(format!("decode DPAPI secret key failed: {err}"))
            })?;
            let decrypt_res = windows_dpapi::decrypt_data(
                &blob,
                windows_dpapi::Scope::User,
                Some(WINDOWS_DPAPI_KEY_ENTROPY),
            );
            blob.zeroize();
            let mut decrypted = decrypt_res.map_err(|err| {
                CoreError::SecretStore(format!(
                    "unprotect secret key with Windows DPAPI failed: {err}"
                ))
            })?;
            if decrypted.len() != 32 {
                decrypted.zeroize();
                return Err(CoreError::SecretStore(
                    "invalid secret store key length".to_owned(),
                ));
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&decrypted);
            decrypted.zeroize();
            Ok((key, false))
        } else {
            let key = decode_raw_base64_key(trimmed)?;
            Ok((key, true))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if trimmed.starts_with(WINDOWS_DPAPI_KEY_PREFIX) {
            return Err(CoreError::SecretStore(
                "Windows DPAPI-protected secret key cannot be decrypted on this platform"
                    .to_owned(),
            ));
        }
        let key = decode_raw_base64_key(trimmed)?;
        Ok((key, false))
    }
}

fn reject_if_symlink(path: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(CoreError::SecretStore(format!(
                "refusing symlink at secret path '{}'",
                path.display()
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn enforce_private_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = fs::Permissions::from_mode(0o600);
    fs::set_permissions(path, perms)
        .map_err(|err| CoreError::SecretStore(format!("set secret file permissions failed: {err}")))
}

fn write_bytes_atomic_private(path: &Path, bytes: &[u8]) -> Result<()> {
    reject_if_symlink(path)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| CoreError::SecretStore(format!("create secret dir failed: {err}")))?;
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut rnd = [0u8; 8];
    SystemRandom::new()
        .fill(&mut rnd)
        .map_err(|_| CoreError::SecretStore("failed generating temp file entropy".to_owned()))?;
    let suffix: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secrets");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{suffix}"));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp_path)
        .map_err(|err| CoreError::SecretStore(format!("create temp secret file failed: {err}")))?;

    let write_res = (|| -> Result<()> {
        file.write_all(bytes)
            .map_err(|err| CoreError::SecretStore(format!("write secret file failed: {err}")))?;
        file.sync_all()
            .map_err(|err| CoreError::SecretStore(format!("sync secret file failed: {err}")))?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    #[cfg(unix)]
    if let Err(err) = enforce_private_permissions(&tmp_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::SecretStore(format!(
            "rename secret file failed: {err}"
        )));
    }

    #[cfg(unix)]
    enforce_private_permissions(path)?;

    Ok(())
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
        let (map, is_legacy_plaintext) = self.read_map()?;
        if is_legacy_plaintext && !map.is_empty() {
            self.write_map(&map)?;
        }
        Ok(map
            .get(key)
            .map(|value| SecretString::from(value.expose().to_owned())))
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        if value.trim().is_empty() {
            return self.delete(key);
        }
        let _guard = self
            .lock
            .lock()
            .map_err(|_| CoreError::SecretStore("file secret store lock poisoned".to_owned()))?;
        let (mut map, _) = self.read_map()?;
        map.insert(key.to_owned(), ZeroizingString::from(value));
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
        let (mut map, is_legacy_plaintext) = self.read_map()?;
        let removed = map.remove(key).is_some();
        if removed || is_legacy_plaintext {
            self.write_map(&map)?;
        }
        Ok(())
    }

    fn storage_backend(&self) -> SecretStorageBackend {
        SecretStorageBackend::EncryptedFileFallback
    }
}

/// Composite [`SecretStore`] that prefers the primary OS keyring and falls back locally
/// only when the primary keyring is unavailable or already holds a legacy fallback secret.
#[derive(Debug)]
pub struct FallbackSecretStore<P, F> {
    primary: P,
    fallback: F,
    using_fallback: AtomicBool,
}

impl<P, F> FallbackSecretStore<P, F> {
    /// Creates a composite secret store using `primary` with `fallback` backup.
    pub fn new(primary: P, fallback: F) -> Self {
        Self {
            primary,
            fallback,
            using_fallback: AtomicBool::new(false),
        }
    }
}

impl<P: SecretStore, F: SecretStore> FallbackSecretStore<P, F> {
    fn override_marker_key(key: &str) -> String {
        format!("{FALLBACK_OVERRIDE_MARKER_PREFIX}{key}")
    }

    fn clear_override_marker(&self, key: &str) {
        let marker_key = Self::override_marker_key(key);
        if let Err(err) = self.fallback.delete(&marker_key) {
            tracing::warn!(
                key = key,
                error = %err,
                "Fallback override marker delete failed"
            );
        }
    }

    fn get_primary_first(&self, key: &str) -> Result<Option<SecretString>> {
        match self.primary.get(key) {
            Ok(Some(secret)) => {
                self.using_fallback.store(false, Ordering::Release);
                Ok(Some(secret))
            }
            Ok(None) => match self.fallback.get(key)? {
                Some(secret) => {
                    if let Err(err) = self.primary.set(key, secret.expose()) {
                        tracing::warn!(
                            key = key,
                            error = %err,
                            "Primary secret store failed migrating fallback entry; keeping fallback active"
                        );
                        self.using_fallback.store(true, Ordering::Release);
                    } else {
                        self.clear_override_marker(key);
                        if let Err(fallback_err) = self.fallback.delete(key) {
                            tracing::warn!(
                                key = key,
                                error = %fallback_err,
                                "Fallback secret store delete failed after migrating entry to primary"
                            );
                            return Err(fallback_err);
                        } else {
                            self.using_fallback.store(false, Ordering::Release);
                        }
                    }
                    Ok(Some(secret))
                }
                None => {
                    self.using_fallback.store(false, Ordering::Release);
                    Ok(None)
                }
            },
            Err(err) => {
                tracing::warn!(
                    key = key,
                    error = %err,
                    "Primary secret store read failed; falling back to local encrypted store"
                );
                self.using_fallback.store(true, Ordering::Release);
                self.fallback.get(key)
            }
        }
    }
}

impl<P: SecretStore, F: SecretStore> SecretStore for FallbackSecretStore<P, F> {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        let marker_key = Self::override_marker_key(key);
        match self.fallback.get(&marker_key) {
            Ok(Some(_)) => match self.fallback.get(key) {
                Ok(Some(secret)) => {
                    self.using_fallback.store(true, Ordering::Release);
                    return Ok(Some(secret));
                }
                Ok(None) => {
                    // A stale marker with no fallback value cannot authoritatively shadow primary.
                    self.clear_override_marker(key);
                }
                Err(err) => {
                    tracing::warn!(
                        key = key,
                        error = %err,
                        "Fallback override active but fallback value read failed"
                    );
                    return Err(err);
                }
            },
            Ok(None) => {}
            Err(marker_err) => {
                tracing::warn!(
                    key = key,
                    error = %marker_err,
                    "Fallback override marker read failed; checking fallback copy before primary"
                );
                match self.fallback.get(key) {
                    Ok(Some(secret)) => {
                        self.using_fallback.store(true, Ordering::Release);
                        return Ok(Some(secret));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!(
                            key = key,
                            error = %err,
                            "Fallback read failed after override marker read error; trying primary"
                        );
                    }
                }
            }
        }
        self.get_primary_first(key)
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        if value.trim().is_empty() {
            return self.delete(key);
        }
        match self.primary.set(key, value) {
            Ok(()) => {
                // Primary now holds the newest value; a previous override marker must not make a
                // stale fallback copy win.
                self.clear_override_marker(key);
                match self.fallback.delete(key) {
                    Ok(()) => {
                        self.using_fallback.store(false, Ordering::Release);
                        Ok(())
                    }
                    Err(fallback_err) => {
                        // A fallback read error means presence cannot be ruled out, so treat it as present.
                        let fallback_may_hold_key = !matches!(self.fallback.get(key), Ok(None));
                        if fallback_may_hold_key {
                            tracing::warn!(
                                key = key,
                                error = %fallback_err,
                                "Fallback secret store delete failed after primary write"
                            );
                            Err(fallback_err)
                        } else {
                            self.using_fallback.store(false, Ordering::Release);
                            Ok(())
                        }
                    }
                }
            }
            Err(primary_err) => match self.fallback.set(key, value) {
                Ok(()) => match self.primary.delete(key) {
                    Ok(()) => {
                        self.clear_override_marker(key);
                        tracing::warn!(
                            key = key,
                            error = %primary_err,
                            "Primary secret store write failed; stored secret in fallback store after clearing stale primary entry"
                        );
                        self.using_fallback.store(true, Ordering::Release);
                        Ok(())
                    }
                    Err(delete_err) => {
                        // Only a confirmed miss proves no primary entry can shadow the fallback
                        // copy later. A read error means presence cannot be ruled out.
                        let primary_get = self.primary.get(key);
                        if matches!(&primary_get, Ok(None)) {
                            self.clear_override_marker(key);
                            tracing::warn!(
                                key = key,
                                primary_error = %primary_err,
                                delete_error = %delete_err,
                                "Primary secret store write and cleanup failed; primary confirmed no entry shadows fallback"
                            );
                            self.using_fallback.store(true, Ordering::Release);
                            Ok(())
                        } else {
                            // Primary may still serve a stale value after it recovers. Persist an
                            // override marker so get() keeps preferring the fallback copy.
                            let marker_key = Self::override_marker_key(key);
                            match self.fallback.set(&marker_key, "1") {
                                Ok(()) => {
                                    tracing::warn!(
                                        key = key,
                                        primary_error = %primary_err,
                                        delete_error = %delete_err,
                                        primary_read_failed = primary_get.is_err(),
                                        "Primary secret store write and cleanup failed; stored fallback override marker"
                                    );
                                    self.using_fallback.store(true, Ordering::Release);
                                    Ok(())
                                }
                                Err(marker_err) => {
                                    tracing::error!(
                                        key = key,
                                        primary_error = %primary_err,
                                        delete_error = %delete_err,
                                        marker_error = %marker_err,
                                        "Primary secret store may hold stale entry and fallback override marker could not be persisted"
                                    );
                                    Err(marker_err)
                                }
                            }
                        }
                    }
                },
                Err(fallback_err) => {
                    tracing::error!(
                        key = key,
                        primary_error = %primary_err,
                        fallback_error = %fallback_err,
                        "Primary and fallback secret store writes failed"
                    );
                    Err(primary_err)
                }
            },
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        // A fallback read error means presence cannot be ruled out, so treat it as present.
        let fallback_may_hold_key = !matches!(self.fallback.get(key), Ok(None));
        let primary_res = self.primary.delete(key);
        let fallback_res = self.fallback.delete(key);
        self.clear_override_marker(key);
        match (primary_res, fallback_res) {
            (Ok(()), Ok(())) => {
                self.using_fallback.store(false, Ordering::Release);
                Ok(())
            }
            (Ok(()), Err(fallback_err)) => {
                if fallback_may_hold_key {
                    Err(fallback_err)
                } else {
                    self.using_fallback.store(false, Ordering::Release);
                    Ok(())
                }
            }
            (Err(primary_err), _) => {
                tracing::warn!(
                    key = key,
                    error = %primary_err,
                    "Secret store delete failed"
                );
                Err(primary_err)
            }
        }
    }

    fn storage_backend(&self) -> SecretStorageBackend {
        if self.using_fallback.load(Ordering::Acquire) {
            self.fallback.storage_backend()
        } else {
            self.primary.storage_backend()
        }
    }
}
