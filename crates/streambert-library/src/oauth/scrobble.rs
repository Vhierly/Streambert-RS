use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use streambert_core::discover::MediaKind;
use streambert_core::secrets::{SecretStore, SecretString};
use streambert_core::url_guard::{read_bounded_text, validate_http_url, UrlPolicy};
use url::Url;

use super::sync::{parse_retry_after_delay, send_json_post_with_retry};
use super::token::{
    is_auth_failure, mark_needs_reauth, persist_token_response_with_effective_refresh,
    refresh_access_token_with_policy, refresh_token_http,
};
use super::{
    read_token_metadata, refresh_key_for_provider, resolve_client_id, sanitize_error_body,
    sanitize_single_line, secret_key_for_provider, OAuthEndpoints, MAX_RATE_LIMIT_RETRIES,
    MAX_SYNC_API_BODY_BYTES, TOKEN_EXPIRY_SKEW_SECS,
};
use crate::error::{LibraryError, Result};
use crate::store::LibraryStore;
use crate::types::{
    LibraryStatus, ScrobbleFlushResult, ScrobbleQueueItem, ScrobbleSyncKind, SyncProvider,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum ScrobblePushOutcome {
    Pushed,
    PermanentDrop(String),
}

struct ResolvedOAuthToken {
    effective_client_id: String,
    token_url: String,
    access_token: SecretString,
    stored_refresh: Option<SecretString>,
}

/// Flushes queued outbound scrobbles to explicit AniList or Trakt endpoints using `UrlPolicy::AllowLoopbackForTests`.
pub async fn flush_scrobble_queue_from_endpoints(
    provider: SyncProvider,
    client_id: &str,
    api_url: &str,
    store: &LibraryStore,
    secrets: &dyn SecretStore,
    http: &reqwest::Client,
) -> Result<ScrobbleFlushResult> {
    flush_scrobble_queue_for_provider_with_policy(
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

/// Flushes queued outbound scrobbles for `provider` after validating `api_url` against `policy`.
pub async fn flush_scrobble_queue_for_provider_with_policy(
    provider: SyncProvider,
    client_id: &str,
    api_url: &str,
    store: &LibraryStore,
    secrets: &dyn SecretStore,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<ScrobbleFlushResult> {
    let pending = store.list_pending_scrobbles(Some(provider))?;
    if pending.is_empty() {
        return Ok(ScrobbleFlushResult::default());
    }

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

    let mut pushed = 0usize;
    let mut failed = 0usize;
    let mut last_err: Option<String> = None;

    for item in &pending {
        let mut push_res = push_single_scrobble(
            provider,
            validated_api_url.as_str(),
            &effective_client_id,
            &access_token,
            item,
            http,
        )
        .await;

        if matches!(push_res, Err(LibraryError::HttpStatus { status: 401, .. })) {
            tracing::warn!(
                provider = provider.as_str(),
                "Outbound scrobble received HTTP 401; attempting OAuth token refresh"
            );
            let has_refresh = secrets
                .get(&refresh_key_for_provider(provider))?
                .is_some_and(|s| !s.expose().trim().is_empty());
            if !has_refresh {
                if let Err(err) = mark_needs_reauth(secrets, provider) {
                    tracing::error!(
                        provider = provider.as_str(),
                        error = %err,
                        "Failed to mark provider as needing reauth"
                    );
                }
                let auth_err = LibraryError::AuthRequired(provider.as_str().to_owned());
                let msg = sanitize_single_line(&auth_err.to_string(), 240);
                if let Err(err) = store.record_scrobble_attempt_failure(&item.id, &msg) {
                    tracing::error!(
                        provider = provider.as_str(),
                        item_id = %item.id,
                        error = %err,
                        "Failed to record scrobble attempt failure"
                    );
                }
                let (prev_ts, _) = store.get_scrobble_provider_state(provider)?;
                if let Err(err) = store.set_scrobble_provider_state(provider, prev_ts, Some(&msg)) {
                    tracing::error!(
                        provider = provider.as_str(),
                        error = %err,
                        "Failed to persist scrobble provider auth error state"
                    );
                }
                return Err(auth_err);
            }
            match refresh_access_token_with_policy(
                provider,
                &effective_client_id,
                &token_url,
                http,
                secrets,
                policy,
            )
            .await
            {
                Ok(refreshed) => {
                    access_token = refreshed;
                    push_res = push_single_scrobble(
                        provider,
                        validated_api_url.as_str(),
                        &effective_client_id,
                        &access_token,
                        item,
                        http,
                    )
                    .await;
                }
                Err(refresh_err) => {
                    if is_auth_failure(&refresh_err) {
                        if let Err(err) = mark_needs_reauth(secrets, provider) {
                            tracing::error!(
                                provider = provider.as_str(),
                                error = %err,
                                "Failed to mark provider as needing reauth"
                            );
                        }
                    }
                    let msg = sanitize_single_line(&refresh_err.to_string(), 240);
                    if let Err(err) = store.record_scrobble_attempt_failure(&item.id, &msg) {
                        tracing::error!(
                            provider = provider.as_str(),
                            item_id = %item.id,
                            error = %err,
                            "Failed to record scrobble attempt failure"
                        );
                    }
                    let (prev_ts, _) = store.get_scrobble_provider_state(provider)?;
                    if let Err(err) =
                        store.set_scrobble_provider_state(provider, prev_ts, Some(&msg))
                    {
                        tracing::error!(
                            provider = provider.as_str(),
                            error = %err,
                            "Failed to persist scrobble provider auth error state"
                        );
                    }
                    return Err(refresh_err);
                }
            }
        }

        match push_res {
            Ok(ScrobblePushOutcome::Pushed) => {
                store.delete_scrobble(&item.id)?;
                pushed += 1;
            }
            Ok(ScrobblePushOutcome::PermanentDrop(reason)) => {
                tracing::warn!(
                    provider = provider.as_str(),
                    title = %item.title,
                    reason = %reason,
                    "Dropping unresolvable scrobble item from queue"
                );
                store.delete_scrobble(&item.id)?;
                failed += 1;
                last_err = Some(reason);
            }
            Err(err) => {
                let msg = sanitize_single_line(&err.to_string(), 240);
                store.record_scrobble_attempt_failure(&item.id, &msg)?;
                failed += 1;
                last_err = Some(msg);
                if is_auth_failure(&err) {
                    if let Err(reauth_err) = mark_needs_reauth(secrets, provider) {
                        tracing::error!(
                            provider = provider.as_str(),
                            error = %reauth_err,
                            "Failed to mark provider as needing reauth"
                        );
                    }
                }
                if matches!(
                    err,
                    LibraryError::Network(_) | LibraryError::AuthRequired(_)
                ) {
                    break;
                }
            }
        }
    }

    let remaining = store.count_pending_scrobbles(provider)?;
    let (prev_ts, prev_err) = store.get_scrobble_provider_state(provider)?;
    let next_ts = if pushed > 0 {
        Some(Utc::now().timestamp())
    } else {
        prev_ts
    };
    let next_err = if failed > 0 {
        last_err
    } else if pushed > 0 {
        None
    } else {
        prev_err
    };
    store.set_scrobble_provider_state(provider, next_ts, next_err.as_deref())?;

    Ok(ScrobbleFlushResult {
        pushed,
        failed,
        remaining,
    })
}

/// Flushes queued outbound scrobbles using `Arc<dyn SecretStore>`, offloading blocking DB and keyring I/O.
pub async fn flush_scrobble_queue_for_provider_with_arc(
    provider: SyncProvider,
    client_id: &str,
    api_url: &str,
    store: &LibraryStore,
    secrets: Arc<dyn SecretStore>,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<ScrobbleFlushResult> {
    let store_read = store.clone();
    let pending =
        tokio::task::spawn_blocking(move || store_read.list_pending_scrobbles(Some(provider)))
            .await
            .map_err(|e| LibraryError::OAuth(format!("scrobble queue read task failed: {e}")))??;
    if pending.is_empty() {
        return Ok(ScrobbleFlushResult::default());
    }

    let validated_api_url = validate_http_url(api_url, !policy.allows_loopback(), policy)?;
    let mut resolved =
        match resolve_token_with_arc(provider, client_id, Arc::clone(&secrets), http, policy).await
        {
            Ok(r) => r,
            Err(err) => {
                if is_auth_failure(&err) {
                    mark_needs_reauth_arc(&secrets, provider).await;
                }
                return Err(err);
            }
        };

    let mut pushed = 0usize;
    let mut failed = 0usize;
    let mut last_err: Option<String> = None;

    for item in &pending {
        let mut push_res = push_single_scrobble(
            provider,
            validated_api_url.as_str(),
            &resolved.effective_client_id,
            resolved.access_token.expose(),
            item,
            http,
        )
        .await;

        if matches!(push_res, Err(LibraryError::HttpStatus { status: 401, .. })) {
            tracing::warn!(
                provider = provider.as_str(),
                "Outbound scrobble received HTTP 401; attempting OAuth token refresh"
            );
            if resolved.stored_refresh.is_none() {
                mark_needs_reauth_arc(&secrets, provider).await;
                let auth_err = LibraryError::AuthRequired(provider.as_str().to_owned());
                let msg = sanitize_single_line(&auth_err.to_string(), 240);
                record_item_failure_arc(store, provider, item.id.clone(), msg).await?;
                return Err(auth_err);
            }
            match refresh_token_with_arc(
                provider,
                &resolved.effective_client_id,
                resolved.stored_refresh.as_ref(),
                &resolved.token_url,
                Arc::clone(&secrets),
                http,
                policy,
            )
            .await
            {
                Ok((refreshed_access, refreshed_refresh)) => {
                    resolved.access_token = refreshed_access;
                    resolved.stored_refresh = refreshed_refresh;
                    push_res = push_single_scrobble(
                        provider,
                        validated_api_url.as_str(),
                        &resolved.effective_client_id,
                        resolved.access_token.expose(),
                        item,
                        http,
                    )
                    .await;
                }
                Err(refresh_err) => {
                    if is_auth_failure(&refresh_err) {
                        mark_needs_reauth_arc(&secrets, provider).await;
                    }
                    let msg = sanitize_single_line(&refresh_err.to_string(), 240);
                    record_item_failure_arc(store, provider, item.id.clone(), msg).await?;
                    return Err(refresh_err);
                }
            }
        }

        match push_res {
            Ok(ScrobblePushOutcome::Pushed) => {
                let store_del = store.clone();
                let item_id = item.id.clone();
                tokio::task::spawn_blocking(move || store_del.delete_scrobble(&item_id))
                    .await
                    .map_err(|e| {
                        LibraryError::OAuth(format!("scrobble delete task failed: {e}"))
                    })??;
                pushed += 1;
            }
            Ok(ScrobblePushOutcome::PermanentDrop(reason)) => {
                tracing::warn!(
                    provider = provider.as_str(),
                    title = %item.title,
                    reason = %reason,
                    "Dropping unresolvable scrobble item from queue"
                );
                let store_del = store.clone();
                let item_id = item.id.clone();
                tokio::task::spawn_blocking(move || store_del.delete_scrobble(&item_id))
                    .await
                    .map_err(|e| {
                        LibraryError::OAuth(format!("scrobble delete task failed: {e}"))
                    })??;
                failed += 1;
                last_err = Some(reason);
            }
            Err(err) => {
                let msg = sanitize_single_line(&err.to_string(), 240);
                let store_fail = store.clone();
                let item_id = item.id.clone();
                let msg_clone = msg.clone();
                tokio::task::spawn_blocking(move || {
                    store_fail.record_scrobble_attempt_failure(&item_id, &msg_clone)
                })
                .await
                .map_err(|e| {
                    LibraryError::OAuth(format!("scrobble failure update task failed: {e}"))
                })??;
                failed += 1;
                last_err = Some(msg);
                if is_auth_failure(&err) {
                    mark_needs_reauth_arc(&secrets, provider).await;
                }
                if matches!(
                    err,
                    LibraryError::Network(_) | LibraryError::AuthRequired(_)
                ) {
                    break;
                }
            }
        }
    }

    let store_state = store.clone();
    let final_err = last_err.clone();
    let remaining = tokio::task::spawn_blocking(move || {
        let remaining = store_state.count_pending_scrobbles(provider)?;
        let (prev_ts, prev_err) = store_state.get_scrobble_provider_state(provider)?;
        let next_ts = if pushed > 0 {
            Some(Utc::now().timestamp())
        } else {
            prev_ts
        };
        let next_err = if failed > 0 {
            final_err
        } else if pushed > 0 {
            None
        } else {
            prev_err
        };
        store_state.set_scrobble_provider_state(provider, next_ts, next_err.as_deref())?;
        Ok::<_, LibraryError>(remaining)
    })
    .await
    .map_err(|e| LibraryError::OAuth(format!("scrobble state update task failed: {e}")))??;

    Ok(ScrobbleFlushResult {
        pushed,
        failed,
        remaining,
    })
}

async fn mark_needs_reauth_arc(secrets: &Arc<dyn SecretStore>, provider: SyncProvider) {
    let secrets_owned = Arc::clone(secrets);
    let result =
        tokio::task::spawn_blocking(move || mark_needs_reauth(secrets_owned.as_ref(), provider))
            .await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::error!(
                provider = provider.as_str(),
                error = %err,
                "Failed to mark provider as needing reauth"
            );
        }
        Err(err) => {
            tracing::error!(
                provider = provider.as_str(),
                error = %err,
                "Failed to run reauth marking task"
            );
        }
    }
}

async fn record_item_failure_arc(
    store: &LibraryStore,
    provider: SyncProvider,
    item_id: String,
    msg: String,
) -> Result<()> {
    let store_owned = store.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        if let Err(err) = store_owned.record_scrobble_attempt_failure(&item_id, &msg) {
            tracing::error!(
                provider = provider.as_str(),
                item_id = %item_id,
                error = %err,
                "Failed to record scrobble attempt failure"
            );
            return Err(err);
        }
        match store_owned.get_scrobble_provider_state(provider) {
            Ok((prev_ts, _)) => {
                if let Err(err) =
                    store_owned.set_scrobble_provider_state(provider, prev_ts, Some(&msg))
                {
                    tracing::error!(
                        provider = provider.as_str(),
                        error = %err,
                        "Failed to persist scrobble provider error state"
                    );
                    return Err(err);
                }
                Ok(())
            }
            Err(err) => {
                tracing::error!(
                    provider = provider.as_str(),
                    error = %err,
                    "Failed to read scrobble provider state"
                );
                Err(err)
            }
        }
    })
    .await
    .map_err(|e| LibraryError::OAuth(format!("scrobble failure update task failed: {e}")))?
}

async fn resolve_token_with_arc(
    provider: SyncProvider,
    client_id: &str,
    secrets: Arc<dyn SecretStore>,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<ResolvedOAuthToken> {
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

    let (access_token, stored_refresh) = if needs_refresh {
        refresh_token_with_arc(
            provider,
            &effective_client_id,
            stored_refresh.as_ref(),
            &token_url,
            Arc::clone(&secrets),
            http,
            policy,
        )
        .await?
    } else {
        (
            stored_access.unwrap_or_else(|| SecretString::from("")),
            stored_refresh,
        )
    };

    Ok(ResolvedOAuthToken {
        effective_client_id,
        token_url,
        access_token,
        stored_refresh,
    })
}

async fn refresh_token_with_arc(
    provider: SyncProvider,
    effective_client_id: &str,
    stored_refresh: Option<&SecretString>,
    token_url: &str,
    secrets: Arc<dyn SecretStore>,
    http: &reqwest::Client,
    policy: UrlPolicy,
) -> Result<(SecretString, Option<SecretString>)> {
    let refresh =
        stored_refresh.ok_or_else(|| LibraryError::AuthRequired(provider.as_str().to_owned()))?;
    let (validated_token_url, parsed) = refresh_token_http(
        effective_client_id,
        refresh.expose(),
        token_url,
        http,
        policy,
    )
    .await?;
    let new_token = SecretString::from(parsed.access_token.as_str());
    let client_id_owned = effective_client_id.to_owned();
    let effective_refresh = tokio::task::spawn_blocking(move || {
        persist_token_response_with_effective_refresh(
            provider,
            validated_token_url.as_str(),
            Some(&client_id_owned),
            &parsed,
            secrets.as_ref(),
        )
    })
    .await
    .map_err(|e| LibraryError::OAuth(format!("secret write task failed: {e}")))??;
    Ok((new_token, effective_refresh))
}

async fn push_single_scrobble(
    provider: SyncProvider,
    api_url: &str,
    client_id: &str,
    access_token: &str,
    item: &ScrobbleQueueItem,
    http: &reqwest::Client,
) -> Result<ScrobblePushOutcome> {
    match provider {
        SyncProvider::AniList => push_anilist_scrobble(api_url, access_token, item, http).await,
        SyncProvider::Trakt => {
            push_trakt_scrobble(api_url, client_id, access_token, item, http).await
        }
    }
}

async fn resolve_anilist_media_id(
    api_url: &str,
    access_token: &str,
    title: &str,
    http: &reqwest::Client,
) -> Result<Option<u64>> {
    let query = r#"
        query ($search: String) {
            Media(search: $search, type: ANIME) {
                id
            }
        }
    "#;
    let payload = serde_json::json!({
        "query": query,
        "variables": { "search": title },
    });
    let (status, text) = send_json_post_with_retry(
        http,
        api_url,
        Some(access_token),
        &payload,
        MAX_SYNC_API_BODY_BYTES,
    )
    .await?;
    if status.as_u16() == 404 {
        return Ok(None);
    }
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
            if first_msg.to_ascii_lowercase().contains("not found") {
                return Ok(None);
            }
            return Err(LibraryError::OAuth(sanitize_single_line(first_msg, 240)));
        }
    }
    Ok(val.pointer("/data/Media/id").and_then(|v| v.as_u64()))
}

fn anilist_status_str(status: LibraryStatus) -> &'static str {
    match status {
        LibraryStatus::Watching => "CURRENT",
        LibraryStatus::PlanToWatch => "PLANNING",
        LibraryStatus::Completed => "COMPLETED",
        LibraryStatus::OnHold => "PAUSED",
        LibraryStatus::Dropped => "DROPPED",
    }
}

async fn push_anilist_scrobble(
    api_url: &str,
    access_token: &str,
    item: &ScrobbleQueueItem,
    http: &reqwest::Client,
) -> Result<ScrobblePushOutcome> {
    let media_id = match item.anilist_id {
        Some(id) if id > 0 => id,
        _ => match resolve_anilist_media_id(api_url, access_token, &item.title, http).await? {
            Some(id) => id,
            None => {
                return Ok(ScrobblePushOutcome::PermanentDrop(format!(
                    "AniList entry not found for '{}'",
                    item.title
                )));
            }
        },
    };

    let progress = match item.media_kind {
        MediaKind::Movie => {
            if item.status == LibraryStatus::Completed {
                item.episodes_watched.max(1)
            } else {
                item.episodes_watched
            }
        }
        MediaKind::Tv => {
            if item.season.is_some_and(|s| s > 1) && item.anilist_id.is_some() {
                item.episode.unwrap_or(item.episodes_watched)
            } else {
                item.episodes_watched.max(item.episode.unwrap_or(0))
            }
        }
    };

    let mutation = r#"
        mutation ($mediaId: Int!, $status: MediaListStatus, $progress: Int, $score: Float) {
            SaveMediaListEntry(mediaId: $mediaId, status: $status, progress: $progress, score: $score) {
                id
                status
                progress
                score
            }
        }
    "#;
    let mut variables = serde_json::Map::new();
    variables.insert("mediaId".to_owned(), serde_json::json!(media_id));
    variables.insert(
        "status".to_owned(),
        serde_json::json!(anilist_status_str(item.status)),
    );
    variables.insert("progress".to_owned(), serde_json::json!(progress));
    if let Some(score) = item.rating {
        variables.insert("score".to_owned(), serde_json::json!(f64::from(score)));
    } else if item.sync_kind == ScrobbleSyncKind::Rating {
        // AniList treats score 0 as cleared; omitting score would keep the remote rating.
        variables.insert("score".to_owned(), serde_json::json!(0.0));
    }

    let payload = serde_json::json!({
        "query": mutation,
        "variables": serde_json::Value::Object(variables),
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
                .unwrap_or("AniList GraphQL mutation error");
            return Err(LibraryError::OAuth(sanitize_single_line(first_msg, 240)));
        }
    }

    Ok(ScrobblePushOutcome::Pushed)
}

async fn push_trakt_scrobble(
    api_url: &str,
    client_id: &str,
    access_token: &str,
    item: &ScrobbleQueueItem,
    http: &reqwest::Client,
) -> Result<ScrobblePushOutcome> {
    let mut ids = serde_json::Map::new();
    if let Some(tmdb) = item.tmdb_id.filter(|&v| v > 0) {
        ids.insert("tmdb".to_owned(), serde_json::json!(tmdb));
    }
    if let Some(imdb) = item
        .imdb_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ids.insert("imdb".to_owned(), serde_json::json!(imdb));
    }
    if ids.is_empty() {
        return Ok(ScrobblePushOutcome::PermanentDrop(format!(
            "missing TMDB/IMDb ID for Trakt scrobble '{}'",
            item.title
        )));
    }
    let ids_val = serde_json::Value::Object(ids);
    let base = api_url.trim_end_matches('/');
    let timestamp_iso = DateTime::<Utc>::from_timestamp(item.watched_at, 0)
        .unwrap_or_else(Utc::now)
        .to_rfc3339();

    let explicit_tv_season = item.season.filter(|&season| season > 0);
    let explicit_tv_episode = item.episode.filter(|&episode| episode > 0);
    let has_tv_coordinates = explicit_tv_season.is_some() && explicit_tv_episode.is_some();

    let push_history = match item.sync_kind {
        ScrobbleSyncKind::Watch => match item.media_kind {
            MediaKind::Movie => true,
            MediaKind::Tv => has_tv_coordinates,
        },
        ScrobbleSyncKind::Rating => false,
        ScrobbleSyncKind::LibraryUpdate => {
            (item.media_kind == MediaKind::Movie && item.status == LibraryStatus::Completed)
                || (item.media_kind == MediaKind::Tv && has_tv_coordinates)
        }
    };
    let push_rating = match item.sync_kind {
        ScrobbleSyncKind::Watch => false,
        ScrobbleSyncKind::Rating | ScrobbleSyncKind::LibraryUpdate => true,
    };

    // A TV watch without real season/episode coordinates cannot be represented in
    // Trakt history. Drop it with a clear error instead of fabricating S1E{n}.
    if item.media_kind == MediaKind::Tv
        && item.sync_kind == ScrobbleSyncKind::Watch
        && !has_tv_coordinates
    {
        return Ok(ScrobblePushOutcome::PermanentDrop(format!(
            "missing explicit season/episode for Trakt TV history '{}'",
            item.title
        )));
    }

    if push_history {
        let history_payload = match item.media_kind {
            MediaKind::Movie => serde_json::json!({
                "movies": [{
                    "watched_at": timestamp_iso,
                    "ids": ids_val.clone(),
                }]
            }),
            MediaKind::Tv => {
                let (Some(season_num), Some(ep_num)) = (explicit_tv_season, explicit_tv_episode)
                else {
                    return Ok(ScrobblePushOutcome::PermanentDrop(format!(
                        "missing explicit season/episode for Trakt TV history '{}'",
                        item.title
                    )));
                };
                serde_json::json!({
                    "shows": [{
                        "ids": ids_val.clone(),
                        "seasons": [{
                            "number": season_num,
                            "episodes": [{
                                "number": ep_num,
                                "watched_at": timestamp_iso,
                            }]
                        }]
                    }]
                })
            }
        };

        let (status, text) = send_trakt_post_with_retry(
            http,
            &format!("{base}/sync/history"),
            client_id,
            access_token,
            &history_payload,
        )
        .await?;
        if !status.is_success() {
            return Err(LibraryError::HttpStatus {
                status: status.as_u16(),
                body: sanitize_error_body(&text),
            });
        }
    }

    if push_rating {
        if let Some(rating) = item.rating {
            let ratings_payload = match item.media_kind {
                MediaKind::Movie => serde_json::json!({
                    "movies": [{
                        "rating": rating,
                        "rated_at": timestamp_iso,
                        "ids": ids_val,
                    }]
                }),
                MediaKind::Tv => serde_json::json!({
                    "shows": [{
                        "rating": rating,
                        "rated_at": timestamp_iso,
                        "ids": ids_val,
                    }]
                }),
            };

            let (status, text) = send_trakt_post_with_retry(
                http,
                &format!("{base}/sync/ratings"),
                client_id,
                access_token,
                &ratings_payload,
            )
            .await?;
            if !status.is_success() {
                return Err(LibraryError::HttpStatus {
                    status: status.as_u16(),
                    body: sanitize_error_body(&text),
                });
            }
        } else {
            let remove_payload = match item.media_kind {
                MediaKind::Movie => serde_json::json!({
                    "movies": [{ "ids": ids_val }]
                }),
                MediaKind::Tv => serde_json::json!({
                    "shows": [{ "ids": ids_val }]
                }),
            };
            let (status, text) = send_trakt_post_with_retry(
                http,
                &format!("{base}/sync/ratings/remove"),
                client_id,
                access_token,
                &remove_payload,
            )
            .await?;
            if !status.is_success() {
                return Err(LibraryError::HttpStatus {
                    status: status.as_u16(),
                    body: sanitize_error_body(&text),
                });
            }
        }
    }

    Ok(ScrobblePushOutcome::Pushed)
}

async fn send_trakt_post_with_retry(
    http: &reqwest::Client,
    url: &str,
    client_id: &str,
    access_token: &str,
    payload: &serde_json::Value,
) -> Result<(reqwest::StatusCode, String)> {
    let host = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned());
    let mut attempt = 0usize;
    loop {
        let resp = http
            .post(url)
            .bearer_auth(access_token)
            .header("trakt-api-version", "2")
            .header("trakt-api-key", client_id)
            .json(payload)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(host = %host, error = %e, "Trakt POST request failed");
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
                "Trakt POST rate-limited or unavailable; retrying"
            );
            tokio::time::sleep(delay).await;
            continue;
        }
        return Ok((status, text));
    }
}
