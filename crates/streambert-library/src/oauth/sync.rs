use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use streambert_core::discover::MediaKind;
use streambert_core::secrets::{SecretStore, SecretString};
use streambert_core::url_guard::{read_bounded_text, validate_http_url, UrlPolicy};
use url::Url;

use super::scrobble::{
    flush_scrobble_queue_for_provider_with_arc, flush_scrobble_queue_for_provider_with_policy,
};
use super::token::{
    is_auth_failure, mark_needs_reauth, persist_token_response_with_effective_refresh,
    refresh_access_token_with_policy, refresh_token_http,
};
use super::{
    clean_non_empty, read_token_metadata, refresh_key_for_provider, resolve_client_id,
    sanitize_error_body, sanitize_single_line, save_token_metadata, secret_key_for_provider,
    OAuthEndpoints, MAX_ANILIST_CHUNKS, MAX_RATE_LIMIT_RETRIES, MAX_SYNC_API_BODY_BYTES,
    TOKEN_EXPIRY_SKEW_SECS,
};
use crate::error::{LibraryError, Result};
use crate::store::{ImportMergePolicy, LibraryStore};
use crate::types::{
    LibraryStatus, ScrobbleFlushResult, SyncProvider, SyncRunResult, UpsertLibraryEntryRequest,
};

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
    let store_count = store.clone();
    let pending_count =
        tokio::task::spawn_blocking(move || store_count.count_pending_scrobbles(provider))
            .await
            .map_err(|e| LibraryError::OAuth(format!("scrobble queue count task failed: {e}")))??;
    let flush_result = if pending_count > 0 {
        flush_scrobble_queue_for_provider_with_arc(
            provider,
            client_id,
            validated_api_url.as_str(),
            store,
            Arc::clone(&secrets),
            http,
            policy,
        )
        .await?
    } else {
        ScrobbleFlushResult::default()
    };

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

    let mut current_refresh = stored_refresh;
    let access_token: SecretString = if needs_refresh {
        let Some(refresh) = current_refresh.as_ref() else {
            mark_needs_reauth_arc(&secrets, provider).await;
            return Err(LibraryError::AuthRequired(provider.as_str().to_owned()));
        };
        let (validated_token_url, parsed) = match refresh_token_http(
            &effective_client_id,
            refresh.expose(),
            &token_url,
            http,
            policy,
        )
        .await
        {
            Ok(v) => v,
            Err(err) => {
                if is_auth_failure(&err) {
                    mark_needs_reauth_arc(&secrets, provider).await;
                }
                return Err(err);
            }
        };
        let new_token = SecretString::from(parsed.access_token.as_str());
        let secrets_write = Arc::clone(&secrets);
        let client_id_owned = effective_client_id.clone();
        current_refresh = tokio::task::spawn_blocking(move || {
            persist_token_response_with_effective_refresh(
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
        SyncProvider::Trakt => fetch_trakt_entries(
            validated_api_url.as_str(),
            &effective_client_id,
            access_token.expose(),
            http,
        )
        .await
        .map(|items| (items, None)),
    };

    let (items, account_name) = match fetch_res {
        Ok((items, account_name)) => {
            let account_name = if provider == SyncProvider::Trakt && account_name.is_none() {
                fetch_account_name_or_none(
                    provider,
                    validated_api_url.as_str(),
                    &effective_client_id,
                    access_token.expose(),
                    http,
                )
                .await
            } else {
                account_name
            };
            (items, account_name)
        }
        Err(LibraryError::HttpStatus { status: 401, .. }) => {
            tracing::warn!(
                provider = provider.as_str(),
                "Library sync received HTTP 401; attempting OAuth token refresh"
            );
            let Some(refresh) = current_refresh.as_ref() else {
                mark_needs_reauth_arc(&secrets, provider).await;
                return Err(LibraryError::AuthRequired(provider.as_str().to_owned()));
            };
            let (validated_token_url, parsed) = match refresh_token_http(
                &effective_client_id,
                refresh.expose(),
                &token_url,
                http,
                policy,
            )
            .await
            {
                Ok(v) => v,
                Err(err) => {
                    if is_auth_failure(&err) {
                        mark_needs_reauth_arc(&secrets, provider).await;
                    }
                    return Err(err);
                }
            };
            let refreshed = SecretString::from(parsed.access_token.as_str());
            let secrets_write = Arc::clone(&secrets);
            let client_id_owned = effective_client_id.clone();
            current_refresh = tokio::task::spawn_blocking(move || {
                persist_token_response_with_effective_refresh(
                    provider,
                    validated_token_url.as_str(),
                    Some(&client_id_owned),
                    &parsed,
                    secrets_write.as_ref(),
                )
            })
            .await
            .map_err(|e| LibraryError::OAuth(format!("secret write task failed: {e}")))??;
            debug_assert!(current_refresh.is_some());
            let retry_res = match provider {
                SyncProvider::AniList => {
                    fetch_anilist_entries(validated_api_url.as_str(), refreshed.expose(), http)
                        .await
                }
                SyncProvider::Trakt => fetch_trakt_entries(
                    validated_api_url.as_str(),
                    &effective_client_id,
                    refreshed.expose(),
                    http,
                )
                .await
                .map(|items| (items, None)),
            };
            let (items, retry_account_name) = match retry_res {
                Ok(pair) => pair,
                Err(err) => {
                    if is_auth_failure(&err) {
                        mark_needs_reauth_arc(&secrets, provider).await;
                    }
                    return Err(err);
                }
            };
            let account_name = if provider == SyncProvider::Trakt && retry_account_name.is_none() {
                fetch_account_name_or_none(
                    provider,
                    validated_api_url.as_str(),
                    &effective_client_id,
                    refreshed.expose(),
                    http,
                )
                .await
            } else {
                retry_account_name
            };
            (items, account_name)
        }
        Err(err) => {
            if is_auth_failure(&err) {
                mark_needs_reauth_arc(&secrets, provider).await;
            }
            tracing::warn!(
                provider = provider.as_str(),
                error = %err,
                "Library provider sync failed"
            );
            return Err(err);
        }
    };

    let result = persist_synced_entries_async(store, provider, items, flush_result).await?;
    record_sync_success_metadata_arc(&secrets, provider, account_name).await?;
    Ok(result)
}

async fn persist_synced_entries_async(
    store: &LibraryStore,
    provider: SyncProvider,
    items: Vec<UpsertLibraryEntryRequest>,
    flush_result: ScrobbleFlushResult,
) -> Result<SyncRunResult> {
    let store_owned = store.clone();
    let (outcome, synced_at) = tokio::task::spawn_blocking(move || {
        let outcome =
            store_owned.import_entries_batch(items, ImportMergePolicy::SyncFromTracker)?;
        let synced_at = Utc::now().timestamp();
        let mut summary = format!("{} imported, {} updated", outcome.imported, outcome.updated);
        if flush_result.pushed > 0 || flush_result.failed > 0 {
            summary.push_str(&format!(", {} pushed", flush_result.pushed));
            if flush_result.failed > 0 {
                summary.push_str(&format!(", {} queued", flush_result.failed));
            }
        }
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
        pushed: flush_result.pushed,
        push_failed: flush_result.failed,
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
    let flush_result = if store.count_pending_scrobbles(provider)? > 0 {
        flush_scrobble_queue_for_provider_with_policy(
            provider,
            client_id,
            validated_api_url.as_str(),
            store,
            secrets,
            http,
            policy,
        )
        .await?
    } else {
        ScrobbleFlushResult::default()
    };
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
        SyncProvider::Trakt => fetch_trakt_entries(
            validated_api_url.as_str(),
            &effective_client_id,
            &access_token,
            http,
        )
        .await
        .map(|items| (items, None)),
    };

    let (items, account_name) = match fetch_res {
        Ok((items, account_name)) => {
            let account_name = if provider == SyncProvider::Trakt && account_name.is_none() {
                fetch_account_name_or_none(
                    provider,
                    validated_api_url.as_str(),
                    &effective_client_id,
                    &access_token,
                    http,
                )
                .await
            } else {
                account_name
            };
            (items, account_name)
        }
        Err(LibraryError::HttpStatus { status: 401, .. }) => {
            tracing::warn!(
                provider = provider.as_str(),
                "Library sync received HTTP 401; attempting OAuth token refresh"
            );
            let has_refresh = secrets
                .get(&refresh_key_for_provider(provider))?
                .is_some_and(|s| !s.expose().trim().is_empty());
            if !has_refresh {
                let _ = mark_needs_reauth(secrets, provider);
                return Err(LibraryError::AuthRequired(provider.as_str().to_owned()));
            }
            let refreshed = match refresh_access_token_with_policy(
                provider,
                &effective_client_id,
                &token_url,
                http,
                secrets,
                policy,
            )
            .await
            {
                Ok(v) => v,
                Err(err) => {
                    if is_auth_failure(&err) {
                        let _ = mark_needs_reauth(secrets, provider);
                    }
                    return Err(err);
                }
            };
            let retry_res = match provider {
                SyncProvider::AniList => {
                    fetch_anilist_entries(validated_api_url.as_str(), &refreshed, http).await
                }
                SyncProvider::Trakt => fetch_trakt_entries(
                    validated_api_url.as_str(),
                    &effective_client_id,
                    &refreshed,
                    http,
                )
                .await
                .map(|items| (items, None)),
            };
            let (items, retry_account_name) = match retry_res {
                Ok(pair) => pair,
                Err(err) => {
                    if is_auth_failure(&err) {
                        let _ = mark_needs_reauth(secrets, provider);
                    }
                    return Err(err);
                }
            };
            let account_name = if provider == SyncProvider::Trakt && retry_account_name.is_none() {
                fetch_account_name_or_none(
                    provider,
                    validated_api_url.as_str(),
                    &effective_client_id,
                    &refreshed,
                    http,
                )
                .await
            } else {
                retry_account_name
            };
            (items, account_name)
        }
        Err(err) => {
            if is_auth_failure(&err) {
                let _ = mark_needs_reauth(secrets, provider);
            }
            tracing::warn!(
                provider = provider.as_str(),
                error = %err,
                "Library provider sync failed"
            );
            return Err(err);
        }
    };

    let result = persist_synced_entries_async(store, provider, items, flush_result).await?;
    record_sync_success_metadata(secrets, provider, account_name)?;
    Ok(result)
}

pub(super) async fn send_json_post_with_retry(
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

const MAX_TRAKT_PAGES: usize = 100;
const TRAKT_PAGE_LIMIT: usize = 100;

async fn send_trakt_get_with_retry(
    http: &reqwest::Client,
    url: &str,
    client_id: &str,
    access_token: &str,
) -> Result<(reqwest::StatusCode, reqwest::header::HeaderMap, String)> {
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
        let headers = resp.headers().clone();
        let retry_delay = parse_retry_after_delay(&headers);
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
        return Ok((status, headers, text));
    }
}

pub(super) fn parse_retry_after_delay(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let raw = headers.get("retry-after")?.to_str().ok()?.trim();
    let secs = raw.parse::<u64>().ok()?;
    Some(Duration::from_secs(secs.min(10)).max(Duration::from_millis(25)))
}

async fn fetch_anilist_entries(
    api_url: &str,
    access_token: &str,
    http: &reqwest::Client,
) -> Result<(Vec<UpsertLibraryEntryRequest>, Option<String>)> {
    let viewer_payload = serde_json::json!({
        "query": "query { Viewer { id name } }",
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
    let account_name = viewer_val
        .pointer("/data/Viewer/name")
        .and_then(|v| v.as_str())
        .and_then(clean_non_empty);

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
            return Err(LibraryError::OAuth(
                "AniList response missing MediaListCollection".to_owned(),
            ));
        };
        let Some(lists) = collection.get("lists").and_then(|v| v.as_array()) else {
            return Err(LibraryError::OAuth(
                "AniList MediaListCollection missing lists".to_owned(),
            ));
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

    Ok((out, account_name))
}

async fn fetch_account_name(
    provider: SyncProvider,
    api_url: &str,
    client_id: &str,
    access_token: &str,
    http: &reqwest::Client,
) -> Result<Option<String>> {
    match provider {
        SyncProvider::AniList => {
            let payload = serde_json::json!({
                "query": "query { Viewer { id name } }",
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
            Ok(val
                .pointer("/data/Viewer/name")
                .and_then(|v| v.as_str())
                .and_then(clean_non_empty))
        }
        SyncProvider::Trakt => {
            let base = api_url.trim_end_matches('/');
            let (status, _headers, text) = send_trakt_get_with_retry(
                http,
                &format!("{base}/users/settings"),
                client_id,
                access_token,
            )
            .await?;
            if !status.is_success() {
                return Ok(None);
            }
            let val: serde_json::Value = serde_json::from_str(&text)?;
            Ok(val
                .pointer("/user/username")
                .and_then(|v| v.as_str())
                .or_else(|| val.pointer("/user/name").and_then(|v| v.as_str()))
                .and_then(clean_non_empty))
        }
    }
}

async fn fetch_account_name_or_none(
    provider: SyncProvider,
    api_url: &str,
    client_id: &str,
    access_token: &str,
    http: &reqwest::Client,
) -> Option<String> {
    match fetch_account_name(provider, api_url, client_id, access_token, http).await {
        Ok(name) => name,
        Err(err) => {
            tracing::warn!(
                provider = provider.as_str(),
                error = %err,
                "Account name lookup failed during sync"
            );
            None
        }
    }
}

/// Fetches the authenticated account handle for `provider` and stores it as non-secret metadata.
pub async fn enrich_account_name(
    provider: SyncProvider,
    api_url: &str,
    client_id: &str,
    http: &reqwest::Client,
    secrets: &dyn SecretStore,
    policy: UrlPolicy,
) -> Result<()> {
    let validated_api_url = validate_http_url(api_url, !policy.allows_loopback(), policy)?;
    let Some(access) = secrets
        .get(secret_key_for_provider(provider))?
        .filter(|s| !s.expose().trim().is_empty())
    else {
        return Ok(());
    };
    let Some(name) = fetch_account_name(
        provider,
        validated_api_url.as_str(),
        client_id,
        access.expose(),
        http,
    )
    .await?
    else {
        return Ok(());
    };
    let mut meta = read_token_metadata(secrets, provider);
    meta.account_name = Some(name);
    meta.needs_reauth = false;
    save_token_metadata(secrets, provider, &meta)
}

fn record_sync_success_metadata(
    secrets: &dyn SecretStore,
    provider: SyncProvider,
    account_name: Option<String>,
) -> Result<()> {
    let mut meta = read_token_metadata(secrets, provider);
    if let Some(name) = account_name.and_then(|n| clean_non_empty(&n)) {
        meta.account_name = Some(name);
    }
    meta.needs_reauth = false;
    save_token_metadata(secrets, provider, &meta)
}

async fn mark_needs_reauth_arc(secrets: &Arc<dyn SecretStore>, provider: SyncProvider) {
    let secrets_owned = Arc::clone(secrets);
    let _ =
        tokio::task::spawn_blocking(move || mark_needs_reauth(secrets_owned.as_ref(), provider))
            .await;
}

async fn record_sync_success_metadata_arc(
    secrets: &Arc<dyn SecretStore>,
    provider: SyncProvider,
    account_name: Option<String>,
) -> Result<()> {
    let secrets_owned = Arc::clone(secrets);
    tokio::task::spawn_blocking(move || {
        record_sync_success_metadata(secrets_owned.as_ref(), provider, account_name)
    })
    .await
    .map_err(|e| LibraryError::OAuth(format!("secret write task failed: {e}")))?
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
        &format!("{base}/sync/watched/shows?extended=progress"),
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

fn trakt_paged_url(url: &str, page: usize) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}page={page}&limit={TRAKT_PAGE_LIMIT}")
}

fn trakt_has_next_page(page: usize, headers: &reqwest::header::HeaderMap) -> bool {
    if let Some(page_count) = headers
        .get("x-pagination-page-count")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        return page < page_count;
    }
    headers
        .get("link")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("rel=\"next\""))
}

fn trakt_dedupe_key(item: &serde_json::Value) -> String {
    for media_key in ["movie", "show"] {
        let Some(ids) = item.get(media_key).and_then(|m| m.get("ids")) else {
            continue;
        };
        if let Some(tmdb) = ids.get("tmdb").and_then(|v| v.as_u64()) {
            return format!("{media_key}:tmdb:{tmdb}");
        }
        if let Some(imdb) = ids.get("imdb").and_then(|v| v.as_str()) {
            return format!("{media_key}:imdb:{}", imdb.to_ascii_lowercase());
        }
        if let Some(trakt) = ids.get("trakt").and_then(|v| v.as_u64()) {
            return format!("{media_key}:trakt:{trakt}");
        }
    }
    format!("raw:{}", item)
}

async fn fetch_trakt_array(
    http: &reqwest::Client,
    url: &str,
    client_id: &str,
    access_token: &str,
    allow_not_found: bool,
) -> Result<Vec<serde_json::Value>> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for page in 1..=MAX_TRAKT_PAGES {
        let page_url = trakt_paged_url(url, page);
        let (status, headers, text) =
            send_trakt_get_with_retry(http, &page_url, client_id, access_token).await?;
        if allow_not_found && status.as_u16() == 404 {
            return Ok(out);
        }
        if !status.is_success() {
            return Err(LibraryError::HttpStatus {
                status: status.as_u16(),
                body: sanitize_error_body(&text),
            });
        }
        let arr: Vec<serde_json::Value> = serde_json::from_str(&text)?;
        let page_empty = arr.is_empty();
        for item in arr {
            let key = trakt_dedupe_key(&item);
            if seen.insert(key) {
                out.push(item);
            }
        }
        if page_empty || !trakt_has_next_page(page, &headers) {
            break;
        }
    }
    Ok(out)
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
    let total_episodes = show
        .get("aired_episodes")
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v > 0);
    let status = if default_status == LibraryStatus::Watching
        && total_episodes.is_some_and(|total| episodes_watched >= total)
    {
        LibraryStatus::Completed
    } else {
        default_status
    };

    Some(UpsertLibraryEntryRequest {
        id: None,
        media_kind: MediaKind::Tv,
        tmdb_id,
        external_id: imdb_id,
        title,
        poster_path: None,
        backdrop_path: None,
        status,
        rating,
        episodes_watched,
        total_episodes,
        runtime_mins: None,
        genres: Vec::new(),
        next_air_date: None,
        notes: None,
        source: Some("trakt".to_owned()),
    })
}
