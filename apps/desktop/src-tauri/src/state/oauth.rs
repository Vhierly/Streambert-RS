use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use streambert_library::{
    disconnect_provider, enrich_account_name, exchange_authorization_code_with_arc_and_secret,
    flush_scrobble_queue_for_provider_with_arc, get_sync_statuses as read_sync_statuses,
    start_loopback_oauth_on_port, sync_provider_from_endpoints_with_arc, LibraryError,
    OAuthEndpoints, OAuthStartResult, PendingOAuthSession, ScrobbleFlushResult, SyncProvider,
    SyncProviderStatus, SyncRunResult, PRODUCTION_LOOPBACK_PORT,
};

use super::AppState;

const OAUTH_SESSION_TTL: Duration = Duration::from_secs(10 * 60);

pub(super) struct TrackedOAuthSession {
    pub(super) session: PendingOAuthSession,
    pub(super) abort_handle: tokio::task::AbortHandle,
    pub(super) created_at: Instant,
}

/// Payload emitted on `oauth://completed` when loopback or manual PKCE completes or fails.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OAuthCompletedEvent {
    pub provider: SyncProvider,
    pub ok: bool,
    pub error: Option<String>,
}

fn oauth_error_event(provider: SyncProvider, err: impl std::fmt::Display) -> OAuthCompletedEvent {
    OAuthCompletedEvent {
        provider,
        ok: false,
        error: Some(crate::logging::sanitize_ipc_error(err)),
    }
}

impl AppState {
    /// Returns cloud sync connection status without exposing tokens.
    pub fn get_sync_statuses(&self) -> std::result::Result<Vec<SyncProviderStatus>, LibraryError> {
        read_sync_statuses(&self.library, self.secrets.as_ref())
    }

    /// Starts a local loopback OAuth 2.0 PKCE session on the fixed production port and returns
    /// the browser authorize URL. `client_secret` is optional and only used for the token exchange.
    pub async fn start_oauth_pkce(
        &self,
        provider: SyncProvider,
        client_id: &str,
        client_secret: Option<&str>,
    ) -> std::result::Result<OAuthStartResult, LibraryError> {
        self.start_oauth_pkce_with_options(
            provider,
            client_id,
            client_secret,
            OAuthEndpoints::production(provider),
            PRODUCTION_LOOPBACK_PORT,
        )
        .await
    }

    /// Starts a local loopback OAuth 2.0 PKCE session against explicit [`OAuthEndpoints`]
    /// on an ephemeral port (used by tests with loopback mock servers).
    pub async fn start_oauth_pkce_with_endpoints(
        &self,
        provider: SyncProvider,
        client_id: &str,
        endpoints: OAuthEndpoints,
    ) -> std::result::Result<OAuthStartResult, LibraryError> {
        self.start_oauth_pkce_with_options(provider, client_id, None, endpoints, 0)
            .await
    }

    /// Starts a loopback OAuth session with explicit endpoints, port and optional client secret.
    pub async fn start_oauth_pkce_with_options(
        &self,
        provider: SyncProvider,
        client_id: &str,
        client_secret: Option<&str>,
        endpoints: OAuthEndpoints,
        port: u16,
    ) -> std::result::Result<OAuthStartResult, LibraryError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let started = start_loopback_oauth_on_port(
            provider,
            client_id,
            client_secret,
            endpoints,
            http,
            Arc::clone(&self.secrets),
            self.url_policy,
            port,
        )
        .await?;

        let abort_handle = started.abort_handle();
        let session = started.session;
        let result = started.result;
        let completion = started.completion;
        let completed_state = session.state.clone();

        {
            let mut guard = match self.oauth_sessions.lock() {
                Ok(guard) => guard,
                Err(_) => {
                    abort_handle.abort();
                    return Err(LibraryError::InvalidInput(
                        "oauth session mutex poisoned".to_owned(),
                    ));
                }
            };
            prune_expired_oauth_sessions(&mut guard);
            if let Some(previous) = guard.insert(
                provider,
                TrackedOAuthSession {
                    session,
                    abort_handle,
                    created_at: Instant::now(),
                },
            ) {
                previous.abort_handle.abort();
            }
        }

        let cleanup_state = completed_state.clone();
        let state = self.clone();
        let mut shutdown_rx = self.background_shutdown.subscribe();
        let spawned = self.spawn_background_task(async move {
            if *shutdown_rx.borrow() {
                return;
            }
            let outcome = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => return,
                outcome = completion => outcome,
            };
            if *shutdown_rx.borrow() {
                return;
            }
            let event = match outcome {
                Ok(Ok(())) => {
                    if let Ok(mut guard) = state.oauth_sessions.lock() {
                        if guard
                            .get(&provider)
                            .is_some_and(|t| t.session.state == completed_state)
                        {
                            guard.remove(&provider);
                        }
                    }
                    Some(OAuthCompletedEvent {
                        provider,
                        ok: true,
                        error: None,
                    })
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        provider = ?provider,
                        error = %err,
                        "OAuth loopback completion failed"
                    );
                    Some(oauth_error_event(provider, err))
                }
                Err(join_err) if !join_err.is_cancelled() => {
                    tracing::error!(
                        provider = ?provider,
                        error = %join_err,
                        "OAuth loopback listener panicked"
                    );
                    Some(oauth_error_event(provider, join_err))
                }
                Err(_) => None,
            };
            if let Some(ev) = event {
                if let Ok(payload) = serde_json::to_value(ev) {
                    state.emit_event("oauth://completed", payload);
                }
            }
        });
        if !spawned {
            if let Ok(mut guard) = self.oauth_sessions.lock() {
                if guard
                    .get(&provider)
                    .is_some_and(|t| t.session.state == cleanup_state)
                {
                    if let Some(removed) = guard.remove(&provider) {
                        removed.abort_handle.abort();
                    }
                }
            }
            return Err(LibraryError::OAuth(
                "application is shutting down".to_owned(),
            ));
        }

        Ok(result)
    }

    /// Returns whether an unexpired pending OAuth PKCE session is tracked for `provider`.
    #[doc(hidden)]
    pub fn has_pending_oauth_session(&self, provider: SyncProvider) -> bool {
        let Ok(mut guard) = self.oauth_sessions.lock() else {
            return false;
        };
        prune_expired_oauth_sessions(&mut guard);
        guard.contains_key(&provider)
    }

    /// Completes a pending OAuth PKCE session manually from an authorization code.
    pub async fn complete_oauth_code(
        &self,
        provider: SyncProvider,
        code: &str,
    ) -> std::result::Result<(), LibraryError> {
        let session = {
            let mut guard = self.oauth_sessions.lock().map_err(|_| {
                LibraryError::InvalidInput("oauth session mutex poisoned".to_owned())
            })?;
            prune_expired_oauth_sessions(&mut guard);
            guard
                .get(&provider)
                .map(|tracked| tracked.session.clone())
                .ok_or_else(|| LibraryError::OAuth("no active OAuth PKCE session".to_owned()))?
        };
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        exchange_authorization_code_with_arc_and_secret(
            provider,
            &session.client_id,
            session.client_secret.as_ref().map(|secret| secret.expose()),
            code.trim(),
            session.verifier.expose(),
            &session.redirect_uri,
            &session.token_url,
            &http,
            Arc::clone(&self.secrets),
            self.url_policy,
        )
        .await?;
        if let Err(err) = enrich_account_name(
            provider,
            &session.api_url,
            &session.client_id,
            &http,
            self.secrets.as_ref(),
            self.url_policy,
        )
        .await
        {
            tracing::warn!(
                provider = provider.as_str(),
                error = %err,
                "OAuth account name enrichment failed"
            );
        }

        if let Ok(mut guard) = self.oauth_sessions.lock() {
            if guard
                .get(&provider)
                .is_some_and(|tracked| tracked.session.state == session.state)
            {
                if let Some(removed) = guard.remove(&provider) {
                    removed.abort_handle.abort();
                }
            }
        }
        if let Ok(payload) = serde_json::to_value(OAuthCompletedEvent {
            provider,
            ok: true,
            error: None,
        }) {
            self.emit_event("oauth://completed", payload);
        }
        Ok(())
    }

    /// Pulls list updates from AniList or Trakt using the stored OAuth token.
    pub async fn sync_cloud_provider(
        &self,
        provider: SyncProvider,
        client_id: &str,
    ) -> std::result::Result<SyncRunResult, LibraryError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let endpoints = OAuthEndpoints::production(provider);
        let result = sync_provider_from_endpoints_with_arc(
            provider,
            client_id,
            &endpoints.api_url,
            &self.library,
            Arc::clone(&self.secrets),
            &http,
            self.url_policy,
        )
        .await?;
        self.invalidate_new_episodes_cache();
        Ok(result)
    }

    /// Removes stored OAuth credentials and sync metadata for a cloud provider.
    pub fn disconnect_cloud_provider(
        &self,
        provider: SyncProvider,
    ) -> std::result::Result<(), LibraryError> {
        {
            let mut guard = self.oauth_sessions.lock().map_err(|_| {
                LibraryError::InvalidInput("oauth session mutex poisoned".to_owned())
            })?;
            if let Some(removed) = guard.remove(&provider) {
                removed.abort_handle.abort();
            }
        }
        disconnect_provider(provider, &self.library, self.secrets.as_ref())
    }

    /// Returns whether any outbound scrobble items are waiting in the SQLite queue.
    pub fn has_pending_scrobbles(&self) -> bool {
        self.library.has_pending_scrobbles().unwrap_or(false)
    }

    /// Flushes queued outbound scrobbles for one provider or all connected providers.
    pub async fn flush_scrobble_queue(
        &self,
        provider: Option<SyncProvider>,
    ) -> std::result::Result<ScrobbleFlushResult, LibraryError> {
        let targets: Vec<SyncProvider> = match provider {
            Some(p) => vec![p],
            None => vec![SyncProvider::AniList, SyncProvider::Trakt],
        };
        let statuses = self.get_sync_statuses()?;
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let mut total = ScrobbleFlushResult::default();
        let mut first_err: Option<LibraryError> = None;

        for target in targets {
            let status_opt = statuses.iter().find(|s| s.provider == target);
            let is_connected = status_opt.is_some_and(|s| s.connected);
            let client_id = status_opt
                .and_then(|s| s.client_id.as_deref())
                .unwrap_or("");
            if !is_connected || client_id.trim().is_empty() {
                if provider.is_some() {
                    return Err(LibraryError::AuthRequired(target.as_str().to_owned()));
                }
                continue;
            }
            let pending = self.library.count_pending_scrobbles(target)?;
            if pending == 0 {
                continue;
            }
            let endpoints = OAuthEndpoints::production(target);
            match flush_scrobble_queue_for_provider_with_arc(
                target,
                client_id,
                &endpoints.api_url,
                &self.library,
                Arc::clone(&self.secrets),
                &http,
                self.url_policy,
            )
            .await
            {
                Ok(res) => {
                    total.pushed += res.pushed;
                    total.failed += res.failed;
                    total.remaining += res.remaining;
                }
                Err(err) => {
                    if provider.is_some() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    total.remaining += self.library.count_pending_scrobbles(target).unwrap_or(0);
                }
            }
        }

        if total.pushed > 0 || total.failed > 0 {
            self.emit_event(
                "library://scrobble-updated",
                serde_json::json!({
                    "pushed": total.pushed,
                    "failed": total.failed,
                    "remaining": total.remaining,
                }),
            );
        }

        if total.pushed == 0 {
            if let Some(err) = first_err {
                return Err(err);
            }
        }
        Ok(total)
    }

    /// Flushes queued outbound scrobbles against an explicit API endpoint (for wiremock tests).
    pub async fn flush_scrobble_queue_with_endpoints(
        &self,
        provider: SyncProvider,
        client_id: &str,
        api_url: &str,
    ) -> std::result::Result<ScrobbleFlushResult, LibraryError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let res = flush_scrobble_queue_for_provider_with_arc(
            provider,
            client_id,
            api_url,
            &self.library,
            Arc::clone(&self.secrets),
            &http,
            self.url_policy,
        )
        .await?;
        if res.pushed > 0 || res.failed > 0 {
            self.emit_event(
                "library://scrobble-updated",
                serde_json::json!({
                    "pushed": res.pushed,
                    "failed": res.failed,
                    "remaining": res.remaining,
                }),
            );
        }
        Ok(res)
    }

    /// Spawns the startup scrobble queue flush as a tracked background task.
    pub fn spawn_startup_scrobble_flush(&self) {
        if !self.has_pending_scrobbles() {
            return;
        }
        let state = self.clone();
        let mut shutdown_rx = self.background_shutdown.subscribe();
        self.spawn_background_task(async move {
            if *shutdown_rx.borrow() {
                return;
            }
            tokio::select! {
                biased;
                _ = shutdown_rx.changed() => {}
                res = state.flush_scrobble_queue(None) => {
                    if let Err(err) = res {
                        tracing::debug!(
                            error = %err,
                            "Startup scrobble flush deferred; items remain queued"
                        );
                    }
                }
            }
        });
    }

    pub(super) fn flush_scrobble_queue_background(&self, providers: Vec<SyncProvider>) {
        if providers.is_empty()
            || self.url_policy.allows_loopback()
            || tokio::runtime::Handle::try_current().is_err()
        {
            return;
        }
        let state = self.clone();
        let mut shutdown_rx = self.background_shutdown.subscribe();
        self.spawn_background_task(async move {
            for provider in providers {
                if *shutdown_rx.borrow() {
                    break;
                }
                let res = tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => break,
                    res = state.flush_scrobble_queue(Some(provider)) => res,
                };
                if let Err(err) = res {
                    tracing::debug!(
                        provider = provider.as_str(),
                        error = %err,
                        "Background scrobble flush deferred; item remains queued"
                    );
                }
            }
        });
    }
}

fn prune_expired_oauth_sessions(sessions: &mut HashMap<SyncProvider, TrackedOAuthSession>) {
    let expired: Vec<SyncProvider> = sessions
        .iter()
        .filter(|(_, tracked)| tracked.created_at.elapsed() > OAUTH_SESSION_TTL)
        .map(|(provider, _)| *provider)
        .collect();
    for provider in expired {
        if let Some(removed) = sessions.remove(&provider) {
            removed.abort_handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_error_event_redacts_control_chars_and_secrets() {
        let err = LibraryError::HttpStatus {
            status: 401,
            body: "Authorization: Bearer secret-jwt-123\n{\"refresh_token\":\"ref_abc\",\"client_secret\":\"sec_xyz\"}\r\n\ttoken=raw_999".to_owned(),
        };
        let event = oauth_error_event(SyncProvider::Trakt, err);
        assert!(!event.ok);
        let error = event.error.expect("error payload");
        assert!(!error.contains('\n'));
        assert!(!error.contains('\r'));
        assert!(!error.contains('\t'));
        assert!(!error.contains("secret-jwt-123"));
        assert!(!error.contains("ref_abc"));
        assert!(!error.contains("sec_xyz"));
        assert!(!error.contains("raw_999"));
        assert!(error.contains("[REDACTED]"));
    }

    #[test]
    fn oauth_join_error_event_is_truncated_and_redacted() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let join_err = runtime.block_on(async {
            tokio::spawn(async {
                panic!("Authorization: Bearer panic-secret-123 {}", "x".repeat(700));
            })
            .await
            .expect_err("panic JoinError")
        });
        let event = oauth_error_event(SyncProvider::AniList, join_err);
        assert!(!event.ok);
        let error = event.error.expect("error payload");
        assert!(!error.contains("panic-secret-123"));
        assert!(!error.contains('\n'));
        assert_eq!(error.chars().count(), 512);
        assert!(error.ends_with("..."));
    }
}
