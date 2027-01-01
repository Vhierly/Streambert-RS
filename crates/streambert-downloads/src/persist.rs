use std::future::Future;
use std::time::Duration;

use crate::error::{DownloadError, Result};
use crate::store::{DownloadStore, HlsCheckpointSlot};
use crate::types::{DownloadJob, DownloadStatus};

const MAX_PERSIST_ATTEMPTS: usize = 3;
const PERSIST_RETRY_DELAY: Duration = Duration::from_millis(20);

fn is_retryable_persistence_error(err: &DownloadError) -> bool {
    matches!(err, DownloadError::Sqlite(_) | DownloadError::Io(_))
}

/// Runs a persistence write with bounded retries for transient SQLite/I/O failures.
/// Emits a warning per retry and an error when the final attempt fails; returns the error so
/// terminal callers can surface it instead of silently stranding job state.
pub(crate) async fn retry_persist_async<T, F, Fut>(
    operation: &'static str,
    job_id: &str,
    mut op: F,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut attempt = 1usize;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) if attempt < MAX_PERSIST_ATTEMPTS && is_retryable_persistence_error(&err) => {
                tracing::warn!(
                    job_id = %job_id,
                    operation,
                    attempt,
                    max_attempts = MAX_PERSIST_ATTEMPTS,
                    error = %err,
                    "persistence write failed; retrying"
                );
                tokio::time::sleep(PERSIST_RETRY_DELAY).await;
                attempt += 1;
            }
            Err(err) => {
                tracing::error!(
                    job_id = %job_id,
                    operation,
                    attempt,
                    error = %err,
                    "persistence write failed permanently"
                );
                return Err(err);
            }
        }
    }
}

/// Synchronous counterpart to [`retry_persist_async`] for blocking manager paths.
pub(crate) fn retry_persist_sync<T, F>(
    operation: &'static str,
    job_id: &str,
    mut op: F,
) -> Result<T>
where
    F: FnMut() -> Result<T>,
{
    let mut attempt = 1usize;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(err) if attempt < MAX_PERSIST_ATTEMPTS && is_retryable_persistence_error(&err) => {
                tracing::warn!(
                    job_id = %job_id,
                    operation,
                    attempt,
                    max_attempts = MAX_PERSIST_ATTEMPTS,
                    error = %err,
                    "persistence write failed; retrying"
                );
                std::thread::sleep(PERSIST_RETRY_DELAY);
                attempt += 1;
            }
            Err(err) => {
                tracing::error!(
                    job_id = %job_id,
                    operation,
                    attempt,
                    error = %err,
                    "persistence write failed permanently"
                );
                return Err(err);
            }
        }
    }
}

pub(crate) async fn update_job_async(
    store: &DownloadStore,
    operation: &'static str,
    job: &DownloadJob,
) -> Result<()> {
    let store = store.clone();
    let job = job.clone();
    let job_id = job.id.clone();
    retry_persist_async(operation, &job_id, move || {
        let store = store.clone();
        let job = job.clone();
        async move { store.update_job_async(job).await }
    })
    .await
}

pub(crate) async fn update_job_progress_async(
    store: &DownloadStore,
    operation: &'static str,
    job: &DownloadJob,
) -> Result<bool> {
    let store = store.clone();
    let job = job.clone();
    let job_id = job.id.clone();
    retry_persist_async(operation, &job_id, move || {
        let store = store.clone();
        let job = job.clone();
        async move { store.update_job_progress_async(job).await }
    })
    .await
}

pub(crate) async fn update_job_status_async(
    store: &DownloadStore,
    operation: &'static str,
    job_id: &str,
    status: DownloadStatus,
    error_message: Option<&str>,
) -> Result<()> {
    let store = store.clone();
    let job_id_owned = job_id.to_owned();
    let job_id_log = job_id_owned.clone();
    let error_owned = error_message.map(str::to_owned);
    retry_persist_async(operation, &job_id_log, move || {
        let store = store.clone();
        let job_id = job_id_owned.clone();
        let error = error_owned.clone();
        async move { store.update_job_status_async(job_id, status, error).await }
    })
    .await
}

pub(crate) async fn save_hls_checkpoint_async(
    store: &DownloadStore,
    operation: &'static str,
    job_id: &str,
    slot: HlsCheckpointSlot,
    segments_done: u32,
    bytes: u64,
    playlist_identity: &str,
) -> Result<()> {
    let store = store.clone();
    let job_id_owned = job_id.to_owned();
    let job_id_log = job_id_owned.clone();
    let playlist_owned = playlist_identity.to_owned();
    retry_persist_async(operation, &job_id_log, move || {
        let store = store.clone();
        let job_id = job_id_owned.clone();
        let playlist = playlist_owned.clone();
        async move {
            store
                .save_hls_checkpoint_async(job_id, slot, segments_done, bytes, playlist)
                .await
        }
    })
    .await
}

pub(crate) async fn reset_in_flight_to_queued_async(
    store: &DownloadStore,
    operation: &'static str,
) -> Result<usize> {
    let store = store.clone();
    retry_persist_async(operation, "all", move || {
        let store = store.clone();
        async move { store.reset_in_flight_to_queued_async().await }
    })
    .await
}

pub(crate) async fn reset_in_flight_to_paused_async(
    store: &DownloadStore,
    operation: &'static str,
) -> Result<usize> {
    let store = store.clone();
    retry_persist_async(operation, "all", move || {
        let store = store.clone();
        async move { store.reset_in_flight_to_paused_async().await }
    })
    .await
}

pub(crate) fn update_job(
    store: &DownloadStore,
    operation: &'static str,
    job: &DownloadJob,
) -> Result<()> {
    let job_id = job.id.clone();
    retry_persist_sync(operation, &job_id, || store.update_job(job))
}

pub(crate) fn restore_job(
    store: &DownloadStore,
    operation: &'static str,
    job: &DownloadJob,
) -> Result<()> {
    let job_id = job.id.clone();
    retry_persist_sync(operation, &job_id, || store.restore_job(job))
}

pub(crate) fn update_job_status(
    store: &DownloadStore,
    operation: &'static str,
    job_id: &str,
    status: DownloadStatus,
    error_message: Option<&str>,
) -> Result<()> {
    retry_persist_sync(operation, job_id, || {
        store.update_job_status(job_id, status, error_message)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    #[tokio::test]
    async fn test_retry_persist_async_retries_transient_and_succeeds() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let result: Result<usize> = retry_persist_async("test_transient", "job-1", move || {
            let counter = Arc::clone(&counter);
            async move {
                let attempt = counter.fetch_add(1, Ordering::SeqCst) + 1;
                if attempt < 3 {
                    Err(DownloadError::Io(std::io::Error::other(
                        "transient persistence failure",
                    )))
                } else {
                    Ok(attempt)
                }
            }
        })
        .await;
        assert_eq!(result.expect("third attempt succeeds"), 3);
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn test_retry_persist_async_surfaces_terminal_failure_after_bounded_attempts() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let result = retry_persist_async::<(), _, _>("test_terminal", "job-2", move || {
            let counter = Arc::clone(&counter);
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Err(DownloadError::Io(std::io::Error::other(
                    "permanent persistence failure",
                )))
            }
        })
        .await;
        assert!(result.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), MAX_PERSIST_ATTEMPTS);
    }

    #[tokio::test]
    async fn test_retry_persist_async_does_not_retry_non_retryable_error() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let result = retry_persist_async::<(), _, _>("test_non_retryable", "job-3", move || {
            let counter = Arc::clone(&counter);
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Err(DownloadError::JobNotFound("job-3".to_owned()))
            }
        })
        .await;
        assert!(matches!(result, Err(DownloadError::JobNotFound(_))));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }
}
