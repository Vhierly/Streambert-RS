use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use streambert_core::discover::MediaKind;
use streambert_core::secrets::{SecretStore, ANILIST_TOKEN_KEY, TRAKT_TOKEN_KEY};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::Url;
use uuid::Uuid;

use crate::error::{LibraryError, Result};
use crate::store::LibraryStore;
use crate::types::{
    LibraryStatus, OAuthStartResult, SyncProvider, SyncProviderStatus, SyncRunResult,
    UpsertLibraryEntryRequest,
};

const OAUTH_WAIT_TIMEOUT: Duration = Duration::from_secs(300);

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
}

/// Active loopback OAuth start payload plus completion task handle.
pub struct StartedLoopbackOAuth {
    pub result: OAuthStartResult,
    pub session: PendingOAuthSession,
    pub completion: JoinHandle<Result<()>>,
}

/// Ephemeral PKCE verifier metadata for manual/fallback code completion.
#[derive(Debug, Clone)]
pub struct PendingOAuthSession {
    pub provider: SyncProvider,
    pub client_id: String,
    pub verifier: String,
    pub redirect_uri: String,
    pub state: String,
    pub token_url: String,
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

/// Returns connection status and last sync timestamps without exposing tokens.
pub fn get_sync_statuses(
    store: &LibraryStore,
    secrets: &dyn SecretStore,
) -> Result<Vec<SyncProviderStatus>> {
    let mut out = Vec::with_capacity(2);
    for provider in [SyncProvider::AniList, SyncProvider::Trakt] {
        let connected = secrets
            .get(secret_key_for_provider(provider))?
            .map(|s| !s.expose().trim().is_empty())
            .unwrap_or(false);
        let meta = store.get_sync_metadata(provider)?;
        out.push(SyncProviderStatus {
            provider,
            connected,
            last_synced_at: meta.as_ref().map(|(ts, _)| *ts),
            last_summary: meta.map(|(_, summary)| summary),
        });
    }
    Ok(out)
}

/// Deletes the stored OAuth token and sync timestamp for a provider.
pub fn disconnect_provider(
    provider: SyncProvider,
    store: &LibraryStore,
    secrets: &dyn SecretStore,
) -> Result<()> {
    secrets.delete(secret_key_for_provider(provider))?;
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
    let clean_client_id = client_id.trim();
    if clean_client_id.is_empty() {
        return Err(LibraryError::InvalidInput(
            "OAuth client ID cannot be empty".to_owned(),
        ));
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let (verifier, challenge) = generate_pkce_pair();
    let state = Uuid::new_v4().simple().to_string();

    let mut auth_url = Url::parse(&endpoints.authorize_url)
        .map_err(|e| LibraryError::OAuth(format!("invalid authorize URL: {e}")))?;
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
        exchange_authorization_code(
            provider,
            &client_id_owned,
            &code,
            &verifier,
            &redirect_uri,
            &token_url,
            &http,
            secrets.as_ref(),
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
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(LibraryError::OAuth(
                "timed out waiting for OAuth callback".to_owned(),
            ));
        }

        let (mut socket, _) = tokio::time::timeout(remaining, listener.accept())
            .await
            .map_err(|_| LibraryError::OAuth("timed out waiting for OAuth callback".to_owned()))??;

        let mut buf = vec![0u8; 4096];
        let n = socket.read(&mut buf).await?;
        if n == 0 {
            continue;
        }
        let req_text = String::from_utf8_lossy(&buf[..n]);
        let first_line = req_text.lines().next().unwrap_or_default();
        let target = first_line.split_whitespace().nth(1).unwrap_or("/");
        let parsed = Url::parse(&format!("http://127.0.0.1{target}"))
            .map_err(|e| LibraryError::OAuth(format!("malformed callback request: {e}")))?;

        let params: HashMap<String, String> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();

        let state_ok = params
            .get("state")
            .map(|s| s == expected_state)
            .unwrap_or(false);
        if !state_ok {
            let body = "Invalid or missing OAuth state parameter.";
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
            continue;
        }

        if let Some(err) = params.get("error") {
            let body = format!("OAuth authorization denied: {err}");
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
            return Err(LibraryError::OAuth(body));
        }

        let Some(code) = params.get("code").map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            let body = "Missing authorization code.";
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
            continue;
        };

        let html = "<!doctype html><html><body style=\"background:#060709;color:#f5f5f2;font-family:sans-serif;padding:40px\"><h2>Streambert-RS</h2><p>Authorization complete. You may close this browser tab.</p></body></html>";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        let _ = socket.write_all(resp.as_bytes()).await;
        let _ = socket.shutdown().await;
        return Ok(code.to_owned());
    }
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
    let payload = serde_json::json!({
        "grant_type": "authorization_code",
        "client_id": client_id,
        "code": code,
        "code_verifier": verifier,
        "redirect_uri": redirect_uri,
    });
    let resp = http
        .post(token_url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| LibraryError::Network(e.to_string()))?;

    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| LibraryError::Network(e.to_string()))?;
    if !status.is_success() {
        return Err(LibraryError::HttpStatus {
            status: status.as_u16(),
            body,
        });
    }

    #[derive(Deserialize)]
    struct TokenResponse {
        access_token: String,
    }
    let parsed: TokenResponse = serde_json::from_str(&body)?;
    if parsed.access_token.trim().is_empty() {
        return Err(LibraryError::OAuth(
            "OAuth token response contained an empty access_token".to_owned(),
        ));
    }

    secrets.set(secret_key_for_provider(provider), &parsed.access_token)?;
    Ok(())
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
    sync_provider_from_endpoints(
        provider,
        client_id,
        &endpoints.api_url,
        store,
        secrets,
        http,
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
    let token = secrets
        .get(secret_key_for_provider(provider))?
        .filter(|s| !s.expose().trim().is_empty())
        .ok_or_else(|| LibraryError::AuthRequired(provider.as_str().to_owned()))?;

    let items = match provider {
        SyncProvider::AniList => fetch_anilist_entries(api_url, token.expose(), http).await?,
        SyncProvider::Trakt => fetch_trakt_entries(api_url, client_id, token.expose(), http).await?,
    };

    let mut imported = 0usize;
    let mut updated = 0usize;
    for req in items {
        let key = req.canonical_id();
        let existed = store.get_entry(&key)?.is_some();
        store.upsert_entry(req)?;
        if existed {
            updated += 1;
        } else {
            imported += 1;
        }
    }

    let synced_at = Utc::now().timestamp();
    let summary = format!("{imported} imported, {updated} updated");
    store.set_sync_metadata(provider, synced_at, &summary)?;

    Ok(SyncRunResult {
        provider,
        imported,
        updated,
        synced_at,
    })
}

async fn fetch_anilist_entries(
    api_url: &str,
    access_token: &str,
    http: &reqwest::Client,
) -> Result<Vec<UpsertLibraryEntryRequest>> {
    let query = r#"
        query {
            MediaListCollection(type: ANIME) {
                lists {
                    entries {
                        status
                        score
                        progress
                        media {
                            id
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

    let resp = http
        .post(api_url)
        .bearer_auth(access_token)
        .json(&serde_json::json!({ "query": query }))
        .send()
        .await
        .map_err(|e| LibraryError::Network(e.to_string()))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| LibraryError::Network(e.to_string()))?;
    if !status.is_success() {
        return Err(LibraryError::HttpStatus {
            status: status.as_u16(),
            body: text,
        });
    }

    let val: serde_json::Value = serde_json::from_str(&text)?;
    let mut out = Vec::new();
    let Some(lists) = val
        .pointer("/data/MediaListCollection/lists")
        .and_then(|v| v.as_array())
    else {
        return Ok(out);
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
            let status_str = entry.get("status").and_then(|v| v.as_str()).unwrap_or("");
            let score = entry
                .get("score")
                .and_then(|v| v.as_f64())
                .filter(|s| *s > 0.0)
                .map(|s| s.round().clamp(1.0, 10.0) as u8);
            let progress = entry.get("progress").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let episodes = media
                .get("episodes")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
            let duration = media
                .get("duration")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
            let genres = media
                .get("genres")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|g| g.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();

            out.push(UpsertLibraryEntryRequest {
                id: None,
                media_kind: MediaKind::Tv,
                tmdb_id: None,
                external_id: ani_id.map(|id| format!("anilist:{id}")),
                title,
                poster_path: None,
                backdrop_path: None,
                status: LibraryStatus::from_str_lossy(status_str),
                rating: score,
                episodes_watched: progress,
                total_episodes: episodes,
                runtime_mins: duration,
                genres,
                next_air_date: None,
                notes: None,
                source: Some("anilist".to_owned()),
            });
        }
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
    let url = format!("{base}/sync/watched/movies");
    let resp = http
        .get(&url)
        .bearer_auth(access_token)
        .header("trakt-api-version", "2")
        .header("trakt-api-key", client_id)
        .send()
        .await
        .map_err(|e| LibraryError::Network(e.to_string()))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| LibraryError::Network(e.to_string()))?;
    if !status.is_success() {
        return Err(LibraryError::HttpStatus {
            status: status.as_u16(),
            body: text,
        });
    }

    let arr: Vec<serde_json::Value> = serde_json::from_str(&text)?;
    let mut out = Vec::new();
    for item in arr {
        let movie = &item["movie"];
        let title = movie
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_owned();
        if title.is_empty() {
            continue;
        }
        let tmdb_id = movie.pointer("/ids/tmdb").and_then(|v| v.as_u64());
        let imdb_id = movie
            .pointer("/ids/imdb")
            .and_then(|v| v.as_str())
            .map(str::to_owned);

        out.push(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id,
            external_id: imdb_id,
            title,
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: None,
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("trakt".to_owned()),
        });
    }

    Ok(out)
}
