use std::collections::HashMap;
use std::sync::Arc;

use streambert_core::secrets::{SecretStore, SecretString};
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;
use uuid::Uuid;

use super::sync::enrich_account_name;
use super::token::exchange_authorization_code_with_arc_and_secret;
use super::{
    generate_pkce_pair, sanitize_single_line, OAuthEndpoints, PendingOAuthSession,
    StartedLoopbackOAuth, CALLBACK_SOCKET_IO_TIMEOUT, MAX_CALLBACK_REQUEST_BYTES,
    MAX_CONCURRENT_OAUTH_CONNS, OAUTH_WAIT_TIMEOUT,
};
use crate::error::{LibraryError, Result};
use crate::types::{OAuthStartResult, SyncProvider};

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
    start_loopback_oauth_on_port(
        provider, client_id, None, endpoints, http, secrets, policy, 0,
    )
    .await
}

/// Binds a `127.0.0.1` loopback listener on `port` (0 selects an ephemeral port) and builds an
/// RFC 7636 S256 authorize URL. `client_secret` is sent only to the token endpoint when present.
#[allow(clippy::too_many_arguments)]
pub async fn start_loopback_oauth_on_port(
    provider: SyncProvider,
    client_id: &str,
    client_secret: Option<&str>,
    endpoints: OAuthEndpoints,
    http: reqwest::Client,
    secrets: Arc<dyn SecretStore>,
    policy: UrlPolicy,
    port: u16,
) -> Result<StartedLoopbackOAuth> {
    let clean_client_id = client_id.trim();
    if clean_client_id.is_empty() {
        return Err(LibraryError::InvalidInput(
            "OAuth client ID cannot be empty".to_owned(),
        ));
    }
    let clean_client_secret = client_secret
        .map(str::trim)
        .filter(|secret| !secret.is_empty())
        .map(SecretString::from);

    let require_https = !policy.allows_loopback();
    let mut auth_url = validate_http_url(&endpoints.authorize_url, require_https, policy)?;
    validate_http_url(&endpoints.token_url, require_https, policy)?;
    // The session exposes api_url to callers for account enrichment, so gate it here too.
    validate_http_url(&endpoints.api_url, require_https, policy)?;

    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|err| {
            LibraryError::OAuth(format!(
                "failed to bind OAuth loopback listener on 127.0.0.1:{port}: {err}"
            ))
        })?;
    let bound_port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{bound_port}/callback");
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
        client_secret: clean_client_secret.clone(),
        verifier: verifier.clone(),
        redirect_uri: redirect_uri.clone(),
        state: state.clone(),
        token_url: endpoints.token_url.clone(),
        api_url: endpoints.api_url.clone(),
    };

    let client_id_owned = clean_client_id.to_owned();
    let token_url = endpoints.token_url;
    let api_url = endpoints.api_url;
    let completion = tokio::spawn(async move {
        let code = wait_for_oauth_callback(listener, &state).await?;
        let exchange_res = exchange_authorization_code_with_arc_and_secret(
            provider,
            &client_id_owned,
            clean_client_secret.as_ref().map(SecretString::expose),
            &code,
            verifier.expose(),
            &redirect_uri,
            &token_url,
            &http,
            Arc::clone(&secrets),
            policy,
        )
        .await;
        if exchange_res.is_ok() {
            if let Err(err) = enrich_account_name(
                provider,
                &api_url,
                &client_id_owned,
                &http,
                secrets.as_ref(),
                policy,
            )
            .await
            {
                tracing::warn!(
                    provider = provider.as_str(),
                    error = %err,
                    "OAuth account name enrichment failed"
                );
            }
        }
        exchange_res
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
