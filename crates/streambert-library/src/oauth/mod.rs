mod loopback;
mod scrobble;
mod sync;
mod token;

pub use loopback::{
    start_loopback_oauth, start_loopback_oauth_on_port, start_loopback_oauth_with_policy,
};
pub use scrobble::{
    flush_scrobble_queue_for_provider_with_arc, flush_scrobble_queue_for_provider_with_policy,
    flush_scrobble_queue_from_endpoints,
};
pub use sync::{
    enrich_account_name, sync_provider, sync_provider_from_endpoints,
    sync_provider_from_endpoints_with_arc, sync_provider_from_endpoints_with_policy,
    sync_provider_with_arc,
};
pub use token::{
    exchange_authorization_code, exchange_authorization_code_with_arc,
    exchange_authorization_code_with_arc_and_secret, exchange_authorization_code_with_policy,
    refresh_access_token,
};

use std::fmt;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use streambert_core::secrets::{SecretStore, SecretString, ANILIST_TOKEN_KEY, TRAKT_TOKEN_KEY};
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use tokio::task::{AbortHandle, JoinHandle};
use uuid::Uuid;

use crate::error::{LibraryError, Result};
use crate::store::LibraryStore;
use crate::types::{OAuthStartResult, SyncProvider, SyncProviderStatus};

pub(super) const OAUTH_WAIT_TIMEOUT: Duration = Duration::from_secs(300);
pub(super) const CALLBACK_SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const MAX_CONCURRENT_OAUTH_CONNS: usize = 16;
pub(super) const MAX_CALLBACK_REQUEST_BYTES: usize = 16 * 1024;
pub(super) const MAX_OAUTH_TOKEN_BODY_BYTES: usize = 512 * 1024;
pub(super) const MAX_SYNC_API_BODY_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_ERROR_BODY_CHARS: usize = 512;
pub(super) const MAX_RATE_LIMIT_RETRIES: usize = 2;
pub(super) const MAX_ANILIST_CHUNKS: usize = 50;
pub(super) const TOKEN_EXPIRY_SKEW_SECS: i64 = 60;

/// Fixed loopback port for production OAuth flows.
///
/// AniList validates `redirect_uri` against the application's registered Redirect URL,
/// so the desktop flow must always bind the same address: `http://127.0.0.1:53682/callback`.
pub const PRODUCTION_LOOPBACK_PORT: u16 = 53682;

/// Configurable OAuth 2.0 + API endpoints per cloud sync provider.
#[derive(Debug, Clone)]
pub struct OAuthEndpoints {
    pub authorize_url: String,
    pub token_url: String,
    pub api_url: String,
}

impl OAuthEndpoints {
    /// Production endpoints for AniList and Trakt.tv.
    pub fn production(provider: SyncProvider) -> Self {
        match provider {
            SyncProvider::AniList => Self {
                authorize_url: "https://anilist.co/api/v2/oauth/authorize".to_owned(),
                token_url: "https://anilist.co/api/v2/oauth/token".to_owned(),
                api_url: "https://graphql.anilist.co".to_owned(),
            },
            SyncProvider::Trakt => Self {
                authorize_url: "https://trakt.tv/oauth/authorize".to_owned(),
                token_url: "https://api.trakt.tv/oauth/token".to_owned(),
                api_url: "https://api.trakt.tv".to_owned(),
            },
        }
    }

    /// Validates all endpoints against the provided [`UrlPolicy`].
    pub fn validate(&self, require_https: bool, policy: UrlPolicy) -> Result<()> {
        validate_http_url(&self.authorize_url, require_https, policy)?;
        validate_http_url(&self.token_url, require_https, policy)?;
        validate_http_url(&self.api_url, require_https, policy)?;
        Ok(())
    }
}

/// Active loopback OAuth start payload plus completion task handle.
pub struct StartedLoopbackOAuth {
    pub result: OAuthStartResult,
    pub session: PendingOAuthSession,
    pub completion: JoinHandle<Result<()>>,
}

impl StartedLoopbackOAuth {
    /// Returns an [`AbortHandle`] to cancel the background loopback OAuth listener.
    pub fn abort_handle(&self) -> AbortHandle {
        self.completion.abort_handle()
    }

    /// Cancels the background loopback OAuth listener and drops the bound socket.
    pub fn cancel(&self) {
        self.completion.abort();
    }
}

/// Ephemeral PKCE verifier metadata for manual/fallback code completion.
#[derive(Clone)]
pub struct PendingOAuthSession {
    pub provider: SyncProvider,
    pub client_id: String,
    /// Optional confidential-client secret supplied for the token exchange (never persisted).
    pub client_secret: Option<SecretString>,
    pub verifier: SecretString,
    pub redirect_uri: String,
    pub state: String,
    pub token_url: String,
    pub api_url: String,
}

impl fmt::Debug for PendingOAuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingOAuthSession")
            .field("provider", &self.provider)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("verifier", &"[REDACTED]")
            .field("redirect_uri", &self.redirect_uri)
            .field("state", &"[REDACTED]")
            .field("token_url", &self.token_url)
            .field("api_url", &self.api_url)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(super) struct StoredTokenMetadata {
    #[serde(default)]
    pub(super) expires_at: Option<i64>,
    #[serde(default)]
    pub(super) token_url: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub account_name: Option<String>,
    #[serde(default)]
    pub needs_reauth: bool,
}

pub(super) fn clean_non_empty(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

pub(super) fn resolve_client_id(
    caller_client_id: &str,
    meta: &StoredTokenMetadata,
) -> Result<String> {
    if let Some(id) = clean_non_empty(caller_client_id) {
        return Ok(id);
    }
    if let Some(id) = meta.client_id.as_deref().and_then(clean_non_empty) {
        return Ok(id);
    }
    Err(LibraryError::InvalidInput(
        "OAuth client ID is required; reconnect or provide a client ID".to_owned(),
    ))
}

/// Generates an RFC 7636 PKCE `(code_verifier, S256 code_challenge)` pair.
pub fn generate_pkce_pair() -> (String, String) {
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

/// Maps a [`SyncProvider`] to its keyring storage key.
pub fn secret_key_for_provider(provider: SyncProvider) -> &'static str {
    match provider {
        SyncProvider::AniList => ANILIST_TOKEN_KEY,
        SyncProvider::Trakt => TRAKT_TOKEN_KEY,
    }
}

pub(super) fn refresh_key_for_provider(provider: SyncProvider) -> String {
    format!("{}_refresh", secret_key_for_provider(provider))
}

pub(super) fn meta_key_for_provider(provider: SyncProvider) -> String {
    format!("{}_meta", secret_key_for_provider(provider))
}

pub(super) fn read_token_metadata(
    secrets: &dyn SecretStore,
    provider: SyncProvider,
) -> StoredTokenMetadata {
    secrets
        .get(&meta_key_for_provider(provider))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<StoredTokenMetadata>(s.expose()).ok())
        .unwrap_or_default()
}

pub(super) fn save_token_metadata(
    secrets: &dyn SecretStore,
    provider: SyncProvider,
    meta: &StoredTokenMetadata,
) -> Result<()> {
    let json = serde_json::to_string(meta)?;
    secrets.set(&meta_key_for_provider(provider), &json)?;
    Ok(())
}

/// Returns connection status and last sync timestamps without exposing tokens.
pub fn get_sync_statuses(
    store: &LibraryStore,
    secrets: &dyn SecretStore,
) -> Result<Vec<SyncProviderStatus>> {
    let now = Utc::now().timestamp();
    let scrobble_settings = store.get_scrobble_settings()?;
    let mut out = Vec::with_capacity(2);
    for provider in [SyncProvider::AniList, SyncProvider::Trakt] {
        let has_access = secrets
            .get(secret_key_for_provider(provider))?
            .map(|s| !s.expose().trim().is_empty())
            .unwrap_or(false);
        let has_refresh = secrets
            .get(&refresh_key_for_provider(provider))?
            .map(|s| !s.expose().trim().is_empty())
            .unwrap_or(false);
        let meta_info = read_token_metadata(secrets, provider);
        let expired_without_refresh = meta_info
            .expires_at
            .is_some_and(|exp| now >= exp && !has_refresh);
        let connected = has_access && !expired_without_refresh && !meta_info.needs_reauth;
        let client_id = meta_info.client_id.and_then(|c| clean_non_empty(&c));
        let account_name = meta_info.account_name.and_then(|n| clean_non_empty(&n));
        let expires_at = meta_info.expires_at;
        let needs_reauth = meta_info.needs_reauth || (has_access && expired_without_refresh);

        let meta = store.get_sync_metadata(provider)?;
        let pending_scrobbles = store.count_pending_scrobbles(provider)?;
        let (last_scrobble_at, last_scrobble_error) =
            store.get_scrobble_provider_state(provider)?;
        out.push(SyncProviderStatus {
            provider,
            connected,
            last_synced_at: meta.as_ref().map(|(ts, _)| *ts),
            last_summary: meta.map(|(_, summary)| summary),
            client_id,
            auto_scrobble: scrobble_settings.auto_scrobble_enabled(provider),
            pending_scrobbles,
            last_scrobble_at,
            last_scrobble_error,
            account_name,
            expires_at,
            has_refresh_token: has_refresh,
            needs_reauth,
        });
    }
    Ok(out)
}

/// Deletes the stored OAuth token, refresh token, token metadata, and sync timestamp for a provider.
pub fn disconnect_provider(
    provider: SyncProvider,
    store: &LibraryStore,
    secrets: &dyn SecretStore,
) -> Result<()> {
    secrets.delete(secret_key_for_provider(provider))?;
    secrets.delete(&refresh_key_for_provider(provider))?;
    secrets.delete(&meta_key_for_provider(provider))?;
    store.delete_sync_metadata(provider)?;
    store.clear_provider_scrobbles(provider)?;
    Ok(())
}

pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

pub(super) fn sanitize_error_body(raw: &str) -> String {
    let single = sanitize_single_line(raw.trim(), MAX_ERROR_BODY_CHARS);
    if single.contains("access_token") || single.contains("refresh_token") {
        "[redacted error payload]".to_owned()
    } else {
        single
    }
}
