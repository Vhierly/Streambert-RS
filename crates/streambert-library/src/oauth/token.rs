use std::sync::Arc;

use chrono::Utc;
use serde::Deserialize;
use streambert_core::secrets::{SecretStore, SecretString};
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use url::Url;

use super::sync::send_json_post_with_retry;
use super::{
    clean_non_empty, read_token_metadata, refresh_key_for_provider, resolve_client_id,
    sanitize_error_body, save_token_metadata, secret_key_for_provider, StoredTokenMetadata,
    MAX_OAUTH_TOKEN_BODY_BYTES,
};
use crate::error::{LibraryError, Result};
use crate::types::SyncProvider;

#[derive(Deserialize)]
pub(super) struct TokenResponse {
    pub(super) access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

pub(super) fn persist_token_response(
    provider: SyncProvider,
    token_url: &str,
    client_id: Option<&str>,
    parsed: &TokenResponse,
    secrets: &dyn SecretStore,
) -> Result<()> {
    persist_token_response_with_effective_refresh(provider, token_url, client_id, parsed, secrets)
        .map(|_| ())
}

/// Persists a token response and returns the refresh token that must be used next.
///
/// Providers may omit `refresh_token` when the existing one remains valid. In that case the
/// previously stored token is returned so callers keep an up-to-date local copy without rotating
/// to an empty value.
pub(super) fn persist_token_response_with_effective_refresh(
    provider: SyncProvider,
    token_url: &str,
    client_id: Option<&str>,
    parsed: &TokenResponse,
    secrets: &dyn SecretStore,
) -> Result<Option<SecretString>> {
    if parsed.access_token.trim().is_empty() {
        return Err(LibraryError::OAuth(
            "OAuth token response contained an empty access_token".to_owned(),
        ));
    }
    secrets.set(secret_key_for_provider(provider), &parsed.access_token)?;

    let refresh_key = refresh_key_for_provider(provider);
    let rotated_refresh = parsed
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(refresh) = rotated_refresh.as_deref() {
        secrets.set(&refresh_key, refresh)?;
    }
    let effective_refresh = match rotated_refresh {
        Some(refresh) => Some(SecretString::from(refresh)),
        None => secrets
            .get(&refresh_key)?
            .filter(|s| !s.expose().trim().is_empty()),
    };

    let expires_at = parsed
        .expires_in
        .filter(|&secs| secs > 0)
        .map(|secs| Utc::now().timestamp().saturating_add(secs));
    let existing = read_token_metadata(secrets, provider);
    let persisted_client_id = client_id
        .and_then(clean_non_empty)
        .or_else(|| existing.client_id.and_then(|c| clean_non_empty(&c)));
    let meta = StoredTokenMetadata {
        expires_at,
        token_url: Some(token_url.to_owned()),
        client_id: persisted_client_id,
        account_name: existing.account_name.and_then(|n| clean_non_empty(&n)),
        needs_reauth: false,
    };
    save_token_metadata(secrets, provider, &meta)?;
    Ok(effective_refresh)
}

pub(super) fn mark_needs_reauth(secrets: &dyn SecretStore, provider: SyncProvider) -> Result<()> {
    let mut meta = read_token_metadata(secrets, provider);
    if meta.needs_reauth {
        return Ok(());
    }
    meta.needs_reauth = true;
    save_token_metadata(secrets, provider, &meta)
}

pub(super) fn is_auth_failure(err: &LibraryError) -> bool {
    match err {
        LibraryError::AuthRequired(_) => true,
        LibraryError::HttpStatus {
            status: 401 | 403, ..
        } => true,
        LibraryError::HttpStatus { status: 400, body } => is_terminal_oauth_error_body(body),
        _ => false,
    }
}

/// OAuth token endpoints return HTTP 400 for both terminal credential failures and transient or
/// malformed requests. Only terminal OAuth error codes mean the stored session is unusable.
fn is_terminal_oauth_error_body(body: &str) -> bool {
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    matches!(
        payload.get("error").and_then(serde_json::Value::as_str),
        Some(
            "invalid_grant"
                | "invalid_client"
                | "unauthorized_client"
                | "access_denied"
                | "invalid_token"
                | "expired_token"
        )
    )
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
        None,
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
    exchange_authorization_code_with_arc_and_secret(
        provider,
        client_id,
        None,
        code,
        verifier,
        redirect_uri,
        token_url,
        http,
        secrets,
        policy,
    )
    .await
}

/// Exchanges an authorization code + PKCE verifier with owned `Arc<dyn SecretStore>`, sending an
/// optional confidential-client `client_secret` to the token endpoint (e.g. AniList requires one).
#[allow(clippy::too_many_arguments)]
pub async fn exchange_authorization_code_with_arc_and_secret(
    provider: SyncProvider,
    client_id: &str,
    client_secret: Option<&str>,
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
        client_secret,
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn exchange_code_http(
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    token_url: &str,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<(Url, TokenResponse)> {
    let validated_token_url = validate_http_url(token_url, !policy.allows_loopback(), policy)?;
    let mut payload = serde_json::json!({
        "grant_type": "authorization_code",
        "client_id": client_id,
        "code": code,
        "code_verifier": verifier,
        "redirect_uri": redirect_uri,
    });
    if let Some(secret) = client_secret.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(object) = payload.as_object_mut() {
            object.insert(
                "client_secret".to_owned(),
                serde_json::Value::String(secret.to_owned()),
            );
        }
    }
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

pub(super) async fn refresh_access_token_with_policy(
    provider: SyncProvider,
    client_id: &str,
    token_url: &str,
    http: &reqwest::Client,
    secrets: &dyn SecretStore,
    policy: UrlPolicy,
) -> Result<String> {
    let res =
        refresh_access_token_inner(provider, client_id, token_url, http, secrets, policy).await;
    if let Err(ref err) = res {
        if is_auth_failure(err) {
            let _ = mark_needs_reauth(secrets, provider);
        }
    }
    res
}

async fn refresh_access_token_inner(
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

pub(super) async fn refresh_token_http(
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
