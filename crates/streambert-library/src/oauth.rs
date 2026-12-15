use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use streambert_core::discover::MediaKind;
use streambert_core::secrets::{SecretStore, SecretString, ANILIST_TOKEN_KEY, TRAKT_TOKEN_KEY};
use streambert_core::url_guard::{read_bounded_text, validate_http_url, UrlPolicy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::{AbortHandle, JoinHandle, JoinSet};
use url::Url;
use uuid::Uuid;

use crate::error::{LibraryError, Result};
use crate::store::{ImportMergePolicy, LibraryStore};
use crate::types::{
    LibraryStatus, OAuthStartResult, SyncProvider, SyncProviderStatus, SyncRunResult,
    UpsertLibraryEntryRequest,
};

const OAUTH_WAIT_TIMEOUT: Duration = Duration::from_secs(300);
const CALLBACK_SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_OAUTH_CONNS: usize = 16;
const MAX_CALLBACK_REQUEST_BYTES: usize = 16 * 1024;
const MAX_OAUTH_TOKEN_BODY_BYTES: usize = 512 * 1024;
const MAX_SYNC_API_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_BODY_CHARS: usize = 512;
const MAX_RATE_LIMIT_RETRIES: usize = 2;
const MAX_ANILIST_CHUNKS: usize = 50;
const TOKEN_EXPIRY_SKEW_SECS: i64 = 60;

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
    pub verifier: SecretString,
    pub redirect_uri: String,
    pub state: String,
    pub token_url: String,
}

impl fmt::Debug for PendingOAuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingOAuthSession")
            .field("provider", &self.provider)
            .field("client_id", &self.client_id)
            .field("verifier", &"[REDACTED]")
            .field("redirect_uri", &self.redirect_uri)
            .field("state", &"[REDACTED]")
            .field("token_url", &self.token_url)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredTokenMetadata {
    #[serde(default)]
    expires_at: Option<i64>,
    #[serde(default)]
    token_url: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
}

fn clean_non_empty(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn resolve_client_id(caller_client_id: &str, meta: &StoredTokenMetadata) -> Result<String> {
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

fn refresh_key_for_provider(provider: SyncProvider) -> String {
    format!("{}_refresh", secret_key_for_provider(provider))
}

fn meta_key_for_provider(provider: SyncProvider) -> String {
    format!("{}_meta", secret_key_for_provider(provider))
}

fn read_token_metadata(secrets: &dyn SecretStore, provider: SyncProvider) -> StoredTokenMetadata {
    secrets
        .get(&meta_key_for_provider(provider))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<StoredTokenMetadata>(s.expose()).ok())
        .unwrap_or_default()
}

fn save_token_metadata(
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
        let connected = has_access && !expired_without_refresh;
        let client_id = meta_info.client_id.and_then(|c| clean_non_empty(&c));

        let meta = store.get_sync_metadata(provider)?;
        out.push(SyncProviderStatus {
            provider,
            connected,
            last_synced_at: meta.as_ref().map(|(ts, _)| *ts),
            last_summary: meta.map(|(_, summary)| summary),
            client_id,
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
    Ok(())
}

/// Binds an ephemeral `127.0.0.1` loopback listener and builds an RFC 7636 S256 authorize URL.
pub async fn start_loopback_oauth(
    provider: SyncProvider,
    client_id: &str,
    endpoints: OAuthEndpoints,
    http: reqwest::Client,
    secrets: Arc<dyn SecretStore>,
) -> Result<StartedLoopbackOAuth> {
    start_loopback_oauth_with_policy(
        provider,
        client_id,
        endpoints,
        http,
        secrets,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
}

/// Binds an ephemeral `127.0.0.1` loopback listener after validating endpoints with `policy`.
pub async fn start_loopback_oauth_with_policy(
    provider: SyncProvider,
    client_id: &str,
    endpoints: OAuthEndpoints,
    http: reqwest::Client,
    secrets: Arc<dyn SecretStore>,
    policy: UrlPolicy,
) -> Result<StartedLoopbackOAuth> {
    let clean_client_id = client_id.trim();
    if clean_client_id.is_empty() {
        return Err(LibraryError::InvalidInput(
            "OAuth client ID cannot be empty".to_owned(),
        ));
    }

    let require_https = !policy.allows_loopback();
    let mut auth_url = validate_http_url(&endpoints.authorize_url, require_https, policy)?;
    validate_http_url(&endpoints.token_url, require_https, policy)?;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let (raw_verifier, challenge) = generate_pkce_pair();
    let verifier = SecretString::from(raw_verifier);
    let state = Uuid::new_v4().simple().to_string();

    auth_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", clean_client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state);

    let result = OAuthStartResult {
        provider,
        authorize_url: auth_url.to_string(),
        redirect_uri: redirect_uri.clone(),
        state: state.clone(),
    };

    let session = PendingOAuthSession {
        provider,
        client_id: clean_client_id.to_owned(),
        verifier: verifier.clone(),
        redirect_uri: redirect_uri.clone(),
        state: state.clone(),
        token_url: endpoints.token_url.clone(),
    };

    let client_id_owned = clean_client_id.to_owned();
    let token_url = endpoints.token_url;
    let completion = tokio::spawn(async move {
        let code = wait_for_oauth_callback(listener, &state).await?;
        exchange_authorization_code_with_arc(
            provider,
            &client_id_owned,
            &code,
            verifier.expose(),
            &redirect_uri,
            &token_url,
            &http,
            secrets,
            policy,
        )
        .await
    });

    Ok(StartedLoopbackOAuth {
        result,
        session,
        completion,
    })
}

async fn wait_for_oauth_callback(listener: TcpListener, expected_state: &str) -> Result<String> {
    let deadline = tokio::time::Instant::now() + OAUTH_WAIT_TIMEOUT;
    let conn_limit = Arc::new(Semaphore::new(MAX_CONCURRENT_OAUTH_CONNS));
    let mut tasks: JoinSet<Option<Result<String>>> = JoinSet::new();

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            tracing::warn!("Timed out waiting for OAuth callback");
            tasks.abort_all();
            return Err(LibraryError::OAuth(
                "timed out waiting for OAuth callback".to_owned(),
            ));
        }

        tokio::select! {
            Some(joined) = tasks.join_next(), if !tasks.is_empty() => {
                if let Ok(Some(outcome)) = joined {
                    tasks.abort_all();
                    return outcome;
                }
            }
            accepted = tokio::time::timeout(remaining, listener.accept()) => {
                let (socket, _) = match accepted {
                    Ok(res) => res?,
                    Err(_) => {
                        tracing::warn!("Timed out waiting for OAuth callback");
                        tasks.abort_all();
                        return Err(LibraryError::OAuth(
                            "timed out waiting for OAuth callback".to_owned(),
                        ));
                    }
                };
                let Ok(permit) = Arc::clone(&conn_limit).try_acquire_owned() else {
                    tracing::warn!("Dropped OAuth callback connection because concurrency limit was reached");
                    drop(socket);
                    continue;
                };
                let state_owned = expected_state.to_owned();
                tasks.spawn(async move {
                    let _permit = permit;
                    handle_oauth_callback_connection(socket, &state_owned).await
                });
            }
        }
    }
}

async fn handle_oauth_callback_connection(
    mut socket: TcpStream,
    expected_state: &str,
) -> Option<Result<String>> {
    let req_bytes = match read_http_request_head(&mut socket).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(_) => {
            tracing::warn!("Malformed or timed-out OAuth callback request");
            let _ = write_http_response(
                &mut socket,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                "Malformed or timed-out OAuth callback request.",
            )
            .await;
            return None;
        }
    };

    let req_text = String::from_utf8_lossy(&req_bytes);
    let first_line = req_text.lines().next().unwrap_or_default();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();

    if !method.eq_ignore_ascii_case("GET") {
        tracing::warn!(method = method, "Rejected non-GET OAuth callback request");
        let _ = write_http_response(
            &mut socket,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            "Method not allowed.",
        )
        .await;
        return None;
    }

    if !target.starts_with('/') {
        let _ = write_http_response(
            &mut socket,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "Malformed callback URL.",
        )
        .await;
        return None;
    }

    let Ok(parsed) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        let _ = write_http_response(
            &mut socket,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "Malformed callback URL.",
        )
        .await;
        return None;
    };

    if parsed.path() != "/callback" {
        let _ = write_http_response(
            &mut socket,
            "404 Not Found",
            "text/plain; charset=utf-8",
            "Not found.",
        )
        .await;
        return None;
    }

    let params: HashMap<String, String> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    let state_ok = params
        .get("state")
        .map(|s| constant_time_eq(s.as_bytes(), expected_state.as_bytes()))
        .unwrap_or(false);
    if !state_ok {
        tracing::warn!("OAuth callback state parameter missing or mismatched");
        let _ = write_http_response(
            &mut socket,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "Invalid or missing OAuth state parameter.",
        )
        .await;
        return None;
    }

    if let Some(err) = params.get("error") {
        let safe_err = sanitize_single_line(err, 200);
        tracing::warn!(oauth_error = %safe_err, "OAuth authorization denied by provider");
        let body = format!("OAuth authorization denied: {safe_err}");
        let _ = write_http_response(
            &mut socket,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            &body,
        )
        .await;
        return Some(Err(LibraryError::OAuth(body)));
    }

    let Some(code) = params
        .get("code")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        let _ = write_http_response(
            &mut socket,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            "Missing authorization code.",
        )
        .await;
        return None;
    };

    let html = "<!doctype html><html><body style=\"background:#060709;color:#f5f5f2;font-family:sans-serif;padding:40px\"><h2>Streambert-RS</h2><p>Authorization complete. You may close this browser tab.</p></body></html>";
    let _ = write_http_response(&mut socket, "200 OK", "text/html; charset=utf-8", html).await;
    Some(Ok(code.to_owned()))
}

async fn read_http_request_head(
    socket: &mut TcpStream,
) -> std::result::Result<Option<Vec<u8>>, ()> {
    let deadline = tokio::time::Instant::now() + CALLBACK_SOCKET_IO_TIMEOUT;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(());
        }
        let read_res = tokio::time::timeout(remaining, socket.read(&mut chunk))
            .await
            .map_err(|_| ())?;
        let n = read_res.map_err(|_| ())?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(buf));
        }
        if buf.len() + n > MAX_CALLBACK_REQUEST_BYTES {
            return Err(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n") {
            return Ok(Some(buf));
        }
    }
}

async fn write_http_response(
    socket: &mut TcpStream,
    status_line: &str,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {status_line}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n{body}",
        body.len(),
    );
    let _ = tokio::time::timeout(CALLBACK_SOCKET_IO_TIMEOUT, async {
        socket.write_all(resp.as_bytes()).await?;
        socket.shutdown().await
    })
    .await;
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

fn sanitize_error_body(raw: &str) -> String {
    let single = sanitize_single_line(raw.trim(), MAX_ERROR_BODY_CHARS);
    if single.contains("access_token") || single.contains("refresh_token") {
        "[redacted error payload]".to_owned()
    } else {
        single
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

fn persist_token_response(
    provider: SyncProvider,
    token_url: &str,
    client_id: Option<&str>,
    parsed: &TokenResponse,
    secrets: &dyn SecretStore,
) -> Result<()> {
    if parsed.access_token.trim().is_empty() {
        return Err(LibraryError::OAuth(
            "OAuth token response contained an empty access_token".to_owned(),
        ));
    }
    secrets.set(secret_key_for_provider(provider), &parsed.access_token)?;

    if let Some(refresh) = parsed
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        secrets.set(&refresh_key_for_provider(provider), refresh)?;
    }

    let expires_at = parsed
        .expires_in
        .filter(|&secs| secs > 0)
        .map(|secs| Utc::now().timestamp().saturating_add(secs));
    let persisted_client_id = client_id.and_then(clean_non_empty).or_else(|| {
        read_token_metadata(secrets, provider)
            .client_id
            .and_then(|c| clean_non_empty(&c))
    });
    let meta = StoredTokenMetadata {
        expires_at,
        token_url: Some(token_url.to_owned()),
        client_id: persisted_client_id,
    };
    save_token_metadata(secrets, provider, &meta)?;
    Ok(())
}

/// Exchanges an authorization code + PKCE verifier for a token and stores it in [`SecretStore`].
#[allow(clippy::too_many_arguments)]
pub async fn exchange_authorization_code(
    provider: SyncProvider,
    client_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    token_url: &str,
    http: &reqwest::Client,
    secrets: &dyn SecretStore,
) -> Result<()> {
    exchange_authorization_code_with_policy(
        provider,
        client_id,
        code,
        verifier,
        redirect_uri,
        token_url,
        http,
        secrets,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
}

/// Exchanges an authorization code + PKCE verifier after validating `token_url` against `policy`.
#[allow(clippy::too_many_arguments)]
pub async fn exchange_authorization_code_with_policy(
    provider: SyncProvider,
    client_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    token_url: &str,
    http: &reqwest::Client,
    secrets: &dyn SecretStore,
    policy: UrlPolicy,
) -> Result<()> {
    let (validated_token_url, parsed) = exchange_code_http(
        client_id,
        code,
        verifier,
        redirect_uri,
        token_url,
        http,
        policy,
    )
    .await?;
    persist_token_response(
        provider,
        validated_token_url.as_str(),
        Some(client_id),
        &parsed,
        secrets,
    )
}

/// Exchanges an authorization code + PKCE verifier with owned `Arc<dyn SecretStore>`, offloading keyring writes.
#[allow(clippy::too_many_arguments)]
pub async fn exchange_authorization_code_with_arc(
    provider: SyncProvider,
    client_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    token_url: &str,
    http: &reqwest::Client,
    secrets: Arc<dyn SecretStore>,
    policy: UrlPolicy,
) -> Result<()> {
    let (validated_token_url, parsed) = exchange_code_http(
        client_id,
        code,
        verifier,
        redirect_uri,
        token_url,
        http,
        policy,
    )
    .await?;
    let client_id_owned = client_id.to_owned();
    tokio::task::spawn_blocking(move || {
        persist_token_response(
            provider,
            validated_token_url.as_str(),
            Some(&client_id_owned),
            &parsed,
            secrets.as_ref(),
        )
    })
    .await
    .map_err(|e| LibraryError::OAuth(format!("secret persistence task failed: {e}")))?
}

async fn exchange_code_http(
    client_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    token_url: &str,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<(Url, TokenResponse)> {
    let validated_token_url = validate_http_url(token_url, !policy.allows_loopback(), policy)?;
    let payload = serde_json::json!({
        "grant_type": "authorization_code",
        "client_id": client_id,
        "code": code,
        "code_verifier": verifier,
        "redirect_uri": redirect_uri,
    });
    let (status, body) = send_json_post_with_retry(
        http,
        validated_token_url.as_str(),
        None,
        &payload,
        MAX_OAUTH_TOKEN_BODY_BYTES,
    )
    .await?;
    if !status.is_success() {
        tracing::warn!(
            status = status.as_u16(),
            "OAuth authorization code exchange failed"
        );
        return Err(LibraryError::HttpStatus {
            status: status.as_u16(),
            body: sanitize_error_body(&body),
        });
    }

    let parsed: TokenResponse = serde_json::from_str(&body)?;
    Ok((validated_token_url, parsed))
}

/// Refreshes an OAuth access token using the stored refresh token, if present.
pub async fn refresh_access_token(
    provider: SyncProvider,
    client_id: &str,
    token_url: &str,
    http: &reqwest::Client,
    secrets: &dyn SecretStore,
) -> Result<String> {
    refresh_access_token_with_policy(
        provider,
        client_id,
        token_url,
        http,
        secrets,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
}

async fn refresh_access_token_with_policy(
    provider: SyncProvider,
    client_id: &str,
    token_url: &str,
    http: &reqwest::Client,
    secrets: &dyn SecretStore,
    policy: UrlPolicy,
) -> Result<String> {
    let validated_token_url = validate_http_url(token_url, !policy.allows_loopback(), policy)?;
    let meta = read_token_metadata(secrets, provider);
    let effective_client_id = resolve_client_id(client_id, &meta)?;
    let refresh_token = secrets
        .get(&refresh_key_for_provider(provider))?
        .filter(|s| !s.expose().trim().is_empty())
        .ok_or_else(|| LibraryError::AuthRequired(provider.as_str().to_owned()))?;

    let payload = serde_json::json!({
        "grant_type": "refresh_token",
        "client_id": effective_client_id,
        "refresh_token": refresh_token.expose(),
    });
    let (status, body) = send_json_post_with_retry(
        http,
        validated_token_url.as_str(),
        None,
        &payload,
        MAX_OAUTH_TOKEN_BODY_BYTES,
    )
    .await?;
    if !status.is_success() {
        tracing::warn!(
            provider = provider.as_str(),
            status = status.as_u16(),
            "OAuth access token refresh failed"
        );
        return Err(LibraryError::HttpStatus {
            status: status.as_u16(),
            body: sanitize_error_body(&body),
        });
    }

    let parsed: TokenResponse = serde_json::from_str(&body)?;
    persist_token_response(
        provider,
        validated_token_url.as_str(),
        Some(&effective_client_id),
        &parsed,
        secrets,
    )?;
    Ok(parsed.access_token)
}

/// Synchronizes list items from AniList or Trakt into [`LibraryStore`].
pub async fn sync_provider(
    provider: SyncProvider,
    client_id: &str,
    store: &LibraryStore,
    secrets: &dyn SecretStore,
    http: &reqwest::Client,
) -> Result<SyncRunResult> {
    let endpoints = OAuthEndpoints::production(provider);
    endpoints.validate(true, UrlPolicy::PublicOnly)?;
    sync_provider_from_endpoints_with_policy(
        provider,
        client_id,
        &endpoints.api_url,
        store,
        secrets,
        http,
        UrlPolicy::PublicOnly,
    )
    .await
}

/// Synchronizes list items from an explicit AniList or Trakt endpoint (for production & wiremock).
pub async fn sync_provider_from_endpoints(
    provider: SyncProvider,
    client_id: &str,
    api_url: &str,
    store: &LibraryStore,
    secrets: &dyn SecretStore,
    http: &reqwest::Client,
) -> Result<SyncRunResult> {
    sync_provider_from_endpoints_with_policy(
        provider,
        client_id,
        api_url,
        store,
        secrets,
        http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
}

/// Synchronizes list items from AniList or Trakt into [`LibraryStore`], offloading blocking DB and keyring work.
pub async fn sync_provider_with_arc(
    provider: SyncProvider,
    client_id: &str,
    store: &LibraryStore,
    secrets: Arc<dyn SecretStore>,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<SyncRunResult> {
    let endpoints = OAuthEndpoints::production(provider);
    endpoints.validate(!policy.allows_loopback(), policy)?;
    sync_provider_from_endpoints_with_arc(
        provider,
        client_id,
        &endpoints.api_url,
        store,
        secrets,
        http,
        policy,
    )
    .await
}

/// Synchronizes list items from `api_url` using `Arc<dyn SecretStore>`, offloading DB and keyring I/O.
pub async fn sync_provider_from_endpoints_with_arc(
    provider: SyncProvider,
    client_id: &str,
    api_url: &str,
    store: &LibraryStore,
    secrets: Arc<dyn SecretStore>,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<SyncRunResult> {
    let validated_api_url = validate_http_url(api_url, !policy.allows_loopback(), policy)?;
    let secrets_read = Arc::clone(&secrets);
    let (meta, stored_access, stored_refresh) = tokio::task::spawn_blocking(move || {
        let meta = read_token_metadata(secrets_read.as_ref(), provider);
        let access = secrets_read
            .get(secret_key_for_provider(provider))?
            .filter(|s| !s.expose().trim().is_empty());
        let refresh = secrets_read
            .get(&refresh_key_for_provider(provider))?
            .filter(|s| !s.expose().trim().is_empty());
        Ok::<_, LibraryError>((meta, access, refresh))
    })
    .await
    .map_err(|e| LibraryError::OAuth(format!("secret read task failed: {e}")))??;

    let effective_client_id = resolve_client_id(client_id, &meta)?;
    let token_url = meta
        .token_url
        .clone()
        .unwrap_or_else(|| OAuthEndpoints::production(provider).token_url);
    let now = Utc::now().timestamp();
    let needs_refresh = stored_access.is_none()
        || meta
            .expires_at
            .is_some_and(|exp| now >= exp.saturating_sub(TOKEN_EXPIRY_SKEW_SECS));

    let access_token: SecretString = if needs_refresh {
        let refresh = stored_refresh
            .as_ref()
            .ok_or_else(|| LibraryError::AuthRequired(provider.as_str().to_owned()))?;
        let (validated_token_url, parsed) = refresh_token_http(
            &effective_client_id,
            refresh.expose(),
            &token_url,
            http,
            policy,
        )
        .await?;
        let new_token = SecretString::from(parsed.access_token.as_str());
        let secrets_write = Arc::clone(&secrets);
        let client_id_owned = effective_client_id.clone();
        tokio::task::spawn_blocking(move || {
            persist_token_response(
                provider,
                validated_token_url.as_str(),
                Some(&client_id_owned),
                &parsed,
                secrets_write.as_ref(),
            )
        })
        .await
        .map_err(|e| LibraryError::OAuth(format!("secret write task failed: {e}")))??;
        new_token
    } else {
        stored_access.unwrap_or_else(|| SecretString::from(""))
    };

    let fetch_res = match provider {
        SyncProvider::AniList => {
            fetch_anilist_entries(validated_api_url.as_str(), access_token.expose(), http).await
        }
        SyncProvider::Trakt => {
            fetch_trakt_entries(
                validated_api_url.as_str(),
                &effective_client_id,
                access_token.expose(),
                http,
            )
            .await
        }
    };

    let items = match fetch_res {
        Ok(items) => items,
        Err(LibraryError::HttpStatus { status: 401, .. }) => {
            tracing::warn!(
                provider = provider.as_str(),
                "Library sync received HTTP 401; attempting OAuth token refresh"
            );
            let refresh = stored_refresh
                .ok_or_else(|| LibraryError::AuthRequired(provider.as_str().to_owned()))?;
            let (validated_token_url, parsed) = refresh_token_http(
                &effective_client_id,
                refresh.expose(),
                &token_url,
                http,
                policy,
            )
            .await?;
            let refreshed = SecretString::from(parsed.access_token.as_str());
            let secrets_write = Arc::clone(&secrets);
            let client_id_owned = effective_client_id.clone();
            tokio::task::spawn_blocking(move || {
                persist_token_response(
                    provider,
                    validated_token_url.as_str(),
                    Some(&client_id_owned),
                    &parsed,
                    secrets_write.as_ref(),
                )
            })
            .await
            .map_err(|e| LibraryError::OAuth(format!("secret write task failed: {e}")))??;
            match provider {
                SyncProvider::AniList => {
                    fetch_anilist_entries(validated_api_url.as_str(), refreshed.expose(), http)
                        .await?
                }
                SyncProvider::Trakt => {
                    fetch_trakt_entries(
                        validated_api_url.as_str(),
                        &effective_client_id,
                        refreshed.expose(),
                        http,
                    )
                    .await?
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                provider = provider.as_str(),
                error = %err,
                "Library provider sync failed"
            );
            return Err(err);
        }
    };

    persist_synced_entries_async(store, provider, items).await
}

async fn refresh_token_http(
    client_id: &str,
    refresh_token: &str,
    token_url: &str,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<(Url, TokenResponse)> {
    let clean_client_id = clean_non_empty(client_id).ok_or_else(|| {
        LibraryError::InvalidInput(
            "OAuth client ID is required; reconnect or provide a client ID".to_owned(),
        )
    })?;
    let validated_token_url = validate_http_url(token_url, !policy.allows_loopback(), policy)?;
    let payload = serde_json::json!({
        "grant_type": "refresh_token",
        "client_id": clean_client_id,
        "refresh_token": refresh_token,
    });
    let (status, body) = send_json_post_with_retry(
        http,
        validated_token_url.as_str(),
        None,
        &payload,
        MAX_OAUTH_TOKEN_BODY_BYTES,
    )
    .await?;
    if !status.is_success() {
        tracing::warn!(
            status = status.as_u16(),
            "OAuth access token refresh failed"
        );
        return Err(LibraryError::HttpStatus {
            status: status.as_u16(),
            body: sanitize_error_body(&body),
        });
    }
    let parsed: TokenResponse = serde_json::from_str(&body)?;
    Ok((validated_token_url, parsed))
}

async fn persist_synced_entries_async(
    store: &LibraryStore,
    provider: SyncProvider,
    items: Vec<UpsertLibraryEntryRequest>,
) -> Result<SyncRunResult> {
    let store_owned = store.clone();
    let (outcome, synced_at) = tokio::task::spawn_blocking(move || {
        let outcome =
            store_owned.import_entries_batch(items, ImportMergePolicy::SyncFromTracker)?;
        let synced_at = Utc::now().timestamp();
        let summary = format!("{} imported, {} updated", outcome.imported, outcome.updated);
        store_owned.set_sync_metadata(provider, synced_at, &summary)?;
        Ok::<_, LibraryError>((outcome, synced_at))
    })
    .await
    .map_err(|e| LibraryError::OAuth(format!("sync database task failed: {e}")))??;

    Ok(SyncRunResult {
        provider,
        imported: outcome.imported,
        updated: outcome.updated,
        synced_at,
    })
}

/// Synchronizes list items from `api_url` after validating endpoints against `policy`.
pub async fn sync_provider_from_endpoints_with_policy(
    provider: SyncProvider,
    client_id: &str,
    api_url: &str,
    store: &LibraryStore,
    secrets: &dyn SecretStore,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<SyncRunResult> {
    let validated_api_url = validate_http_url(api_url, !policy.allows_loopback(), policy)?;
    let meta = read_token_metadata(secrets, provider);
    let effective_client_id = resolve_client_id(client_id, &meta)?;
    let token_url = meta
        .token_url
        .clone()
        .unwrap_or_else(|| OAuthEndpoints::production(provider).token_url);

    let mut refreshed_now = false;
    let mut access_token = match secrets
        .get(secret_key_for_provider(provider))?
        .filter(|s| !s.expose().trim().is_empty())
    {
        Some(t) => t.expose().to_owned(),
        None => {
            refreshed_now = true;
            refresh_access_token_with_policy(
                provider,
                &effective_client_id,
                &token_url,
                http,
                secrets,
                policy,
            )
            .await?
        }
    };

    let now = Utc::now().timestamp();
    if !refreshed_now
        && meta
            .expires_at
            .is_some_and(|exp| now >= exp.saturating_sub(TOKEN_EXPIRY_SKEW_SECS))
    {
        access_token = refresh_access_token_with_policy(
            provider,
            &effective_client_id,
            &token_url,
            http,
            secrets,
            policy,
        )
        .await?;
    }

    let fetch_res = match provider {
        SyncProvider::AniList => {
            fetch_anilist_entries(validated_api_url.as_str(), &access_token, http).await
        }
        SyncProvider::Trakt => {
            fetch_trakt_entries(
                validated_api_url.as_str(),
                &effective_client_id,
                &access_token,
                http,
            )
            .await
        }
    };

    let items = match fetch_res {
        Ok(items) => items,
        Err(LibraryError::HttpStatus { status: 401, .. }) => {
            tracing::warn!(
                provider = provider.as_str(),
                "Library sync received HTTP 401; attempting OAuth token refresh"
            );
            let has_refresh = secrets
                .get(&refresh_key_for_provider(provider))?
                .is_some_and(|s| !s.expose().trim().is_empty());
            if !has_refresh {
                return Err(LibraryError::AuthRequired(provider.as_str().to_owned()));
            }
            let refreshed = refresh_access_token_with_policy(
                provider,
                &effective_client_id,
                &token_url,
                http,
                secrets,
                policy,
            )
            .await?;
            match provider {
                SyncProvider::AniList => {
                    fetch_anilist_entries(validated_api_url.as_str(), &refreshed, http).await?
                }
                SyncProvider::Trakt => {
                    fetch_trakt_entries(
                        validated_api_url.as_str(),
                        &effective_client_id,
                        &refreshed,
                        http,
                    )
                    .await?
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                provider = provider.as_str(),
                error = %err,
                "Library provider sync failed"
            );
            return Err(err);
        }
    };

    persist_synced_entries_async(store, provider, items).await
}

async fn send_json_post_with_retry(
    http: &reqwest::Client,
    url: &str,
    bearer: Option<&str>,
    payload: &serde_json::Value,
    max_body_bytes: usize,
) -> Result<(reqwest::StatusCode, String)> {
    let host = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned());
    let mut attempt = 0usize;
    loop {
        let mut req = http.post(url).json(payload);
        if let Some(token) = bearer {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await.map_err(|e| {
            tracing::warn!(host = %host, error = %e, "OAuth/sync POST request failed");
            LibraryError::Network(e.to_string())
        })?;
        let status = resp.status();
        let retry_delay = parse_retry_after_delay(resp.headers());
        let text = read_bounded_text(resp, max_body_bytes).await?;

        if (status.as_u16() == 429 || status.as_u16() == 503) && attempt < MAX_RATE_LIMIT_RETRIES {
            attempt += 1;
            let delay = retry_delay.unwrap_or_else(|| Duration::from_millis(250 * attempt as u64));
            tracing::warn!(
                host = %host,
                status = status.as_u16(),
                attempt = attempt,
                delay_ms = delay.as_millis() as u64,
                "OAuth/sync POST rate-limited or unavailable; retrying"
            );
            tokio::time::sleep(delay).await;
            continue;
        }
        return Ok((status, text));
    }
}

async fn send_trakt_get_with_retry(
    http: &reqwest::Client,
    url: &str,
    client_id: &str,
    access_token: &str,
) -> Result<(reqwest::StatusCode, String)> {
    let host = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned());
    let mut attempt = 0usize;
    loop {
        let resp = http
            .get(url)
            .bearer_auth(access_token)
            .header("trakt-api-version", "2")
            .header("trakt-api-key", client_id)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(host = %host, error = %e, "Trakt GET request failed");
                LibraryError::Network(e.to_string())
            })?;
        let status = resp.status();
        let retry_delay = parse_retry_after_delay(resp.headers());
        let text = read_bounded_text(resp, MAX_SYNC_API_BODY_BYTES).await?;

        if (status.as_u16() == 429 || status.as_u16() == 503) && attempt < MAX_RATE_LIMIT_RETRIES {
            attempt += 1;
            let delay = retry_delay.unwrap_or_else(|| Duration::from_millis(250 * attempt as u64));
            tracing::warn!(
                host = %host,
                status = status.as_u16(),
                attempt = attempt,
                delay_ms = delay.as_millis() as u64,
                "Trakt GET rate-limited or unavailable; retrying"
            );
            tokio::time::sleep(delay).await;
            continue;
        }
        return Ok((status, text));
    }
}

fn parse_retry_after_delay(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let raw = headers.get("retry-after")?.to_str().ok()?.trim();
    let secs = raw.parse::<u64>().ok()?;
    Some(Duration::from_secs(secs.min(10)).max(Duration::from_millis(25)))
}

async fn fetch_anilist_entries(
    api_url: &str,
    access_token: &str,
    http: &reqwest::Client,
) -> Result<Vec<UpsertLibraryEntryRequest>> {
    let viewer_payload = serde_json::json!({
        "query": "query { Viewer { id } }",
    });
    let (viewer_status, viewer_text) = send_json_post_with_retry(
        http,
        api_url,
        Some(access_token),
        &viewer_payload,
        MAX_SYNC_API_BODY_BYTES,
    )
    .await?;
    if !viewer_status.is_success() {
        return Err(LibraryError::HttpStatus {
            status: viewer_status.as_u16(),
            body: sanitize_error_body(&viewer_text),
        });
    }
    let viewer_val: serde_json::Value = serde_json::from_str(&viewer_text)?;
    if let Some(errors) = viewer_val.get("errors").and_then(|v| v.as_array()) {
        if !errors.is_empty() {
            let first_msg = errors
                .first()
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("AniList GraphQL error");
            return Err(LibraryError::OAuth(sanitize_single_line(first_msg, 240)));
        }
    }
    let user_id = viewer_val
        .pointer("/data/Viewer/id")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| {
            LibraryError::OAuth("AniList Viewer query did not return a user id".to_owned())
        })?;

    let query = r#"
        query ($userId: Int!, $chunk: Int) {
            MediaListCollection(userId: $userId, type: ANIME, chunk: $chunk, perChunk: 500) {
                hasNextChunk
                lists {
                    entries {
                        status
                        score(format: POINT_10_DECIMAL)
                        progress
                        media {
                            id
                            format
                            episodes
                            duration
                            genres
                            title { english romaji }
                        }
                    }
                }
            }
        }
    "#;

    let mut out = Vec::new();
    let mut chunk = 1usize;

    loop {
        let payload = serde_json::json!({
            "query": query,
            "variables": { "userId": user_id, "chunk": chunk },
        });
        let (status, text) = send_json_post_with_retry(
            http,
            api_url,
            Some(access_token),
            &payload,
            MAX_SYNC_API_BODY_BYTES,
        )
        .await?;
        if !status.is_success() {
            return Err(LibraryError::HttpStatus {
                status: status.as_u16(),
                body: sanitize_error_body(&text),
            });
        }

        let val: serde_json::Value = serde_json::from_str(&text)?;
        if let Some(errors) = val.get("errors").and_then(|v| v.as_array()) {
            if !errors.is_empty() {
                let first_msg = errors
                    .first()
                    .and_then(|e| e.get("message"))
                    .and_then(|m| m.as_str())
                    .unwrap_or("AniList GraphQL error");
                return Err(LibraryError::OAuth(sanitize_single_line(first_msg, 240)));
            }
        }

        let Some(collection) = val.pointer("/data/MediaListCollection") else {
            break;
        };
        let Some(lists) = collection.get("lists").and_then(|v| v.as_array()) else {
            break;
        };

        for list in lists {
            let Some(entries) = list.get("entries").and_then(|v| v.as_array()) else {
                continue;
            };
            for entry in entries {
                let media = &entry["media"];
                let title = media
                    .pointer("/title/english")
                    .and_then(|v| v.as_str())
                    .or_else(|| media.pointer("/title/romaji").and_then(|v| v.as_str()))
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if title.is_empty() {
                    continue;
                }
                let ani_id = media.get("id").and_then(|v| v.as_u64());
                let format_str = media
                    .get("format")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let media_kind = if format_str.eq_ignore_ascii_case("MOVIE") {
                    MediaKind::Movie
                } else {
                    MediaKind::Tv
                };
                let status_str = entry.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let status = LibraryStatus::from_str_lossy(status_str);
                let score = entry
                    .get("score")
                    .and_then(|v| v.as_f64())
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .map(|s| {
                        let normalized = if s > 10.0 { s / 10.0 } else { s };
                        normalized.round().clamp(1.0, 10.0) as u8
                    });
                let progress = entry
                    .get("progress")
                    .and_then(|v| v.as_u64())
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0);
                let episodes = media
                    .get("episodes")
                    .and_then(|v| v.as_u64())
                    .and_then(|v| u32::try_from(v).ok());
                let duration = media
                    .get("duration")
                    .and_then(|v| v.as_u64())
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|v| *v > 0);
                let genres = media
                    .get("genres")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|g| g.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();

                let episodes_watched = if media_kind == MediaKind::Movie
                    && status == LibraryStatus::Completed
                    && progress == 0
                {
                    1
                } else {
                    progress
                };

                out.push(UpsertLibraryEntryRequest {
                    id: None,
                    media_kind,
                    tmdb_id: None,
                    external_id: ani_id.map(|id| format!("anilist:{id}")),
                    title,
                    poster_path: None,
                    backdrop_path: None,
                    status,
                    rating: score,
                    episodes_watched,
                    total_episodes: episodes,
                    runtime_mins: duration,
                    genres,
                    next_air_date: None,
                    notes: None,
                    source: Some("anilist".to_owned()),
                });
            }
        }

        let has_next = collection
            .get("hasNextChunk")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !has_next || chunk >= MAX_ANILIST_CHUNKS {
            break;
        }
        chunk += 1;
    }

    Ok(out)
}

async fn fetch_trakt_entries(
    api_url: &str,
    client_id: &str,
    access_token: &str,
    http: &reqwest::Client,
) -> Result<Vec<UpsertLibraryEntryRequest>> {
    let base = api_url.trim_end_matches('/');

    let watched_movies = fetch_trakt_array(
        http,
        &format!("{base}/sync/watched/movies"),
        client_id,
        access_token,
        false,
    )
    .await?;
    let watched_shows = fetch_trakt_array(
        http,
        &format!("{base}/sync/watched/shows"),
        client_id,
        access_token,
        true,
    )
    .await?;
    let watchlist_movies = fetch_trakt_array(
        http,
        &format!("{base}/sync/watchlist/movies"),
        client_id,
        access_token,
        true,
    )
    .await?;
    let watchlist_shows = fetch_trakt_array(
        http,
        &format!("{base}/sync/watchlist/shows"),
        client_id,
        access_token,
        true,
    )
    .await?;
    let rated_movies = fetch_trakt_array(
        http,
        &format!("{base}/sync/ratings/movies"),
        client_id,
        access_token,
        true,
    )
    .await?;
    let rated_shows = fetch_trakt_array(
        http,
        &format!("{base}/sync/ratings/shows"),
        client_id,
        access_token,
        true,
    )
    .await?;

    let mut ratings_by_key: HashMap<String, u8> = HashMap::new();
    for (kind, arr) in [
        (MediaKind::Movie, rated_movies),
        (MediaKind::Tv, rated_shows),
    ] {
        let obj_key = if kind == MediaKind::Movie {
            "movie"
        } else {
            "show"
        };
        for item in arr {
            let Some(rating) = item
                .get("rating")
                .and_then(|v| v.as_u64())
                .and_then(|v| u8::try_from(v).ok())
                .filter(|v| *v > 0 && *v <= 10)
            else {
                continue;
            };
            let media = &item[obj_key];
            if let Some(tmdb) = media.pointer("/ids/tmdb").and_then(|v| v.as_u64()) {
                ratings_by_key.insert(format!("{:?}:tmdb:{tmdb}", kind), rating);
            }
            if let Some(imdb) = media.pointer("/ids/imdb").and_then(|v| v.as_str()) {
                ratings_by_key.insert(
                    format!("{:?}:imdb:{}", kind, imdb.to_ascii_lowercase()),
                    rating,
                );
            }
        }
    }

    let mut out = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();

    for item in watched_movies {
        if let Some(req) =
            build_trakt_movie_req(&item, LibraryStatus::Completed, 1, &ratings_by_key)
        {
            let key = req.canonical_id();
            seen_keys.insert(key);
            out.push(req);
        }
    }

    for item in watched_shows {
        if let Some(req) = build_trakt_show_req(&item, LibraryStatus::Watching, &ratings_by_key) {
            let key = req.canonical_id();
            seen_keys.insert(key);
            out.push(req);
        }
    }

    for item in watchlist_movies {
        if let Some(req) =
            build_trakt_movie_req(&item, LibraryStatus::PlanToWatch, 0, &ratings_by_key)
        {
            let key = req.canonical_id();
            if seen_keys.insert(key) {
                out.push(req);
            }
        }
    }

    for item in watchlist_shows {
        if let Some(req) = build_trakt_show_req(&item, LibraryStatus::PlanToWatch, &ratings_by_key)
        {
            let key = req.canonical_id();
            if seen_keys.insert(key) {
                out.push(req);
            }
        }
    }

    Ok(out)
}

async fn fetch_trakt_array(
    http: &reqwest::Client,
    url: &str,
    client_id: &str,
    access_token: &str,
    allow_not_found: bool,
) -> Result<Vec<serde_json::Value>> {
    let (status, text) = send_trakt_get_with_retry(http, url, client_id, access_token).await?;
    if allow_not_found && status.as_u16() == 404 {
        return Ok(Vec::new());
    }
    if !status.is_success() {
        return Err(LibraryError::HttpStatus {
            status: status.as_u16(),
            body: sanitize_error_body(&text),
        });
    }
    let arr: Vec<serde_json::Value> = serde_json::from_str(&text)?;
    Ok(arr)
}

fn lookup_trakt_rating(
    kind: MediaKind,
    tmdb_id: Option<u64>,
    imdb_id: Option<&str>,
    ratings: &HashMap<String, u8>,
) -> Option<u8> {
    if let Some(tmdb) = tmdb_id {
        if let Some(&r) = ratings.get(&format!("{kind:?}:tmdb:{tmdb}")) {
            return Some(r);
        }
    }
    if let Some(imdb) = imdb_id {
        if let Some(&r) = ratings.get(&format!("{kind:?}:imdb:{}", imdb.to_ascii_lowercase())) {
            return Some(r);
        }
    }
    None
}

fn build_trakt_movie_req(
    item: &serde_json::Value,
    status: LibraryStatus,
    episodes_watched: u32,
    ratings: &HashMap<String, u8>,
) -> Option<UpsertLibraryEntryRequest> {
    let movie = &item["movie"];
    let title = movie
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_owned();
    if title.is_empty() {
        return None;
    }
    let tmdb_id = movie.pointer("/ids/tmdb").and_then(|v| v.as_u64());
    let imdb_id = movie
        .pointer("/ids/imdb")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let rating = lookup_trakt_rating(MediaKind::Movie, tmdb_id, imdb_id.as_deref(), ratings);

    Some(UpsertLibraryEntryRequest {
        id: None,
        media_kind: MediaKind::Movie,
        tmdb_id,
        external_id: imdb_id,
        title,
        poster_path: None,
        backdrop_path: None,
        status,
        rating,
        episodes_watched,
        total_episodes: Some(1),
        runtime_mins: None,
        genres: Vec::new(),
        next_air_date: None,
        notes: None,
        source: Some("trakt".to_owned()),
    })
}

fn build_trakt_show_req(
    item: &serde_json::Value,
    default_status: LibraryStatus,
    ratings: &HashMap<String, u8>,
) -> Option<UpsertLibraryEntryRequest> {
    let show = &item["show"];
    let title = show
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_owned();
    if title.is_empty() {
        return None;
    }
    let tmdb_id = show.pointer("/ids/tmdb").and_then(|v| v.as_u64());
    let imdb_id = show
        .pointer("/ids/imdb")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let rating = lookup_trakt_rating(MediaKind::Tv, tmdb_id, imdb_id.as_deref(), ratings);

    let episodes_watched: u32 = item
        .get("seasons")
        .and_then(|v| v.as_array())
        .map(|seasons| {
            seasons
                .iter()
                .filter_map(|s| s.get("episodes").and_then(|e| e.as_array()))
                .fold(0u32, |acc, eps| {
                    acc.saturating_add(u32::try_from(eps.len()).unwrap_or(u32::MAX))
                })
        })
        .unwrap_or(0);

    Some(UpsertLibraryEntryRequest {
        id: None,
        media_kind: MediaKind::Tv,
        tmdb_id,
        external_id: imdb_id,
        title,
        poster_path: None,
        backdrop_path: None,
        status: default_status,
        rating,
        episodes_watched,
        total_episodes: None,
        runtime_mins: None,
        genres: Vec::new(),
        next_air_date: None,
        notes: None,
        source: Some("trakt".to_owned()),
    })
}
