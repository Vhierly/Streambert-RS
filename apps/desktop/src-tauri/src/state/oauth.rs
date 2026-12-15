use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use streambert_library::{
    disconnect_provider, exchange_authorization_code_with_arc,
    get_sync_statuses as read_sync_statuses, start_loopback_oauth_with_policy,
    sync_provider_from_endpoints_with_arc, LibraryError, OAuthEndpoints, OAuthStartResult,
    PendingOAuthSession, SyncProvider, SyncProviderStatus, SyncRunResult,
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

impl AppState {
    /// Returns cloud sync connection status without exposing tokens.
    pub fn get_sync_statuses(&self) -> std::result::Result<Vec<SyncProviderStatus>, LibraryError> {
        read_sync_statuses(&self.library, self.secrets.as_ref())
    }

    /// Starts a local loopback OAuth 2.0 PKCE session and returns the browser authorize URL.
    pub async fn start_oauth_pkce(
        &self,
        provider: SyncProvider,
        client_id: &str,
    ) -> std::result::Result<OAuthStartResult, LibraryError> {
        self.start_oauth_pkce_with_endpoints(
            provider,
            client_id,
            OAuthEndpoints::production(provider),
        )
        .await
    }

    /// Starts a local loopback OAuth 2.0 PKCE session against explicit [`OAuthEndpoints`].
    pub async fn start_oauth_pkce_with_endpoints(
        &self,
        provider: SyncProvider,
        client_id: &str,
        endpoints: OAuthEndpoints,
    ) -> std::result::Result<OAuthStartResult, LibraryError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let started = start_loopback_oauth_with_policy(
            provider,
            client_id,
            endpoints,
            http,
            Arc::clone(&self.secrets),
            self.url_policy,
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

        let oauth_sessions = Arc::clone(&self.oauth_sessions);
        let event_emitter = Arc::clone(&self.event_emitter);
        tokio::spawn(async move {
            let outcome = completion.await;
            let event = match outcome {
                Ok(Ok(())) => {
                    if let Ok(mut guard) = oauth_sessions.lock() {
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
                    Some(OAuthCompletedEvent {
                        provider,
                        ok: false,
                        error: Some(err.to_string()),
                    })
                }
                Err(join_err) if !join_err.is_cancelled() => {
                    tracing::error!(
                        provider = ?provider,
                        error = %join_err,
                        "OAuth loopback listener panicked"
                    );
                    Some(OAuthCompletedEvent {
                        provider,
                        ok: false,
                        error: Some(join_err.to_string()),
                    })
                }
                Err(_) => None,
            };
            if let Some(ev) = event {
                if let Ok(payload) = serde_json::to_value(ev) {
                    let emitter = event_emitter
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    if let Some(cb) = emitter {
                        cb("oauth://completed", payload);
                    }
                }
            }
        });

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
        exchange_authorization_code_with_arc(
            provider,
            &session.client_id,
            code.trim(),
            session.verifier.expose(),
            &session.redirect_uri,
            &session.token_url,
            &http,
            Arc::clone(&self.secrets),
            self.url_policy,
        )
        .await?;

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
