mod registry;
mod remux;
#[cfg(test)]
mod tests;
mod transport;

pub use registry::{RegisteredMedia, RegisteredSubtitle};
pub use transport::mime_for_media_path;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use librqbit::ManagedTorrent;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::{AbortHandle, JoinHandle};
use uuid::Uuid;

use crate::error::{MediaError, Result};
use crate::ffmpeg::AudioTrackInfo;
use registry::{resolve_source_url_for_token, RegisteredTorrentStream, ServerRegistry};
use transport::{handle_connection, verify_mpeg_ts_magic};

pub(super) const ALLOWED_MEDIA_EXTENSIONS: &[&str] =
    &["mp4", "mkv", "webm", "mov", "m4v", "avi", "ts", "m2ts"];
pub(super) const MAX_REQUEST_HEADER_BYTES: usize = 16 * 1024;
pub(super) const MAX_CONCURRENT_CONNECTIONS: usize = 64;
pub(super) const MAX_FFMPEG_PROCESSES: usize = 6;
pub(super) const MAX_MULTI_RANGES: usize = 16;
pub(super) const MAX_STDERR_CAPTURE_BYTES: usize = 16 * 1024;
pub(super) const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const KEEP_ALIVE_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const MAX_REQUESTS_PER_CONNECTION: usize = 100;
pub(super) const STREAM_READ_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
/// Bounds control, response header, and error writes only (not active media stream payloads subject to client pause/backpressure).
pub(super) const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const FFMPEG_STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const FFMPEG_REMUX_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
pub(super) const FFMPEG_SUBTITLE_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
pub(super) const STREAM_CHUNK_BYTES: usize = 64 * 1024;
pub(super) const REMUX_CHUNK_BYTES: usize = 16 * 1024;
pub(super) const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);

/// Maximum retained local media tokens before oldest unused tokens are evicted.
pub const MAX_REGISTERED_MEDIA_FILES: usize = 256;
/// Maximum retained WebVTT subtitle tokens before oldest unused tokens are evicted.
pub const MAX_REGISTERED_SUBTITLES: usize = 256;
/// Maximum retained P2P torrent stream tokens before oldest unused tokens are evicted.
pub const MAX_REGISTERED_TORRENT_STREAMS: usize = 256;
/// Maximum retained video codec hint entries before oldest unused entries are evicted.
pub const MAX_REGISTERED_VIDEO_CODECS: usize = 512;

struct ConnTrackGuard {
    conn_id: u64,
    registry: Arc<ServerRegistry>,
}

impl Drop for ConnTrackGuard {
    fn drop(&mut self) {
        self.registry
            .active_conns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.conn_id);
        self.registry.active_conns_notify.notify_waiters();
    }
}

async fn wait_for_registry_condition(notify: &Notify, mut condition: impl FnMut() -> bool) {
    loop {
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if condition() {
            return;
        }
        notified.await;
    }
}

fn is_immediate_retry_accept_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
    )
}

trait AcceptSource: Send {
    type Stream: Send + 'static;

    fn accept(&mut self)
        -> impl std::future::Future<Output = std::io::Result<Self::Stream>> + Send;
}

impl AcceptSource for TcpListener {
    type Stream = TcpStream;

    async fn accept(&mut self) -> std::io::Result<Self::Stream> {
        let (stream, _peer) = TcpListener::accept(self).await?;
        Ok(stream)
    }
}

fn spawn_tracked_connection<F>(
    registry: &Arc<ServerRegistry>,
    permit: tokio::sync::OwnedSemaphorePermit,
    task_fut: F,
) where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let conn_id = registry.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let conn_registry = Arc::clone(registry);
    // Hold active_conns across spawn+insert so ConnTrackGuard::drop cannot remove before insertion.
    let mut active = registry
        .active_conns
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let join = tokio::spawn(async move {
        let _permit = permit;
        let _guard = ConnTrackGuard {
            conn_id,
            registry: conn_registry,
        };
        task_fut.await;
    });
    active.insert(conn_id, join.abort_handle());
    drop(active);
    registry.active_conns_notify.notify_waiters();
}

async fn run_accept_loop<S, HandleFn, HandleFut>(
    mut source: S,
    mut handle_fn: HandleFn,
    registry: Arc<ServerRegistry>,
    conn_sem: Arc<Semaphore>,
    mut shutdown_rx: watch::Receiver<bool>,
    error_backoff: Duration,
) where
    S: AcceptSource,
    HandleFn: FnMut(S::Stream, Arc<ServerRegistry>, watch::Receiver<bool>) -> HandleFut + Send,
    HandleFut: std::future::Future<Output = ()> + Send + 'static,
{
    loop {
        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown_rx) => {
                break;
            }
            accepted = source.accept() => {
                match accepted {
                    Ok(stream) => {
                        let Ok(permit) = Arc::clone(&conn_sem).try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let fut = handle_fn(stream, Arc::clone(&registry), shutdown_rx.clone());
                        spawn_tracked_connection(&registry, permit, fut);
                    }
                    Err(err) => {
                        if is_immediate_retry_accept_error(&err) {
                            continue;
                        }
                        tracing::warn!(
                            error = %err,
                            "Local media server accept failed; backing off"
                        );
                        tokio::select! {
                            _ = wait_for_shutdown(&mut shutdown_rx) => {
                                break;
                            }
                            _ = tokio::time::sleep(error_backoff) => {}
                        }
                    }
                }
            }
        }
    }
}

/// Ephemeral loopback HTTP/1.1 Range (`206 Partial Content`) server for local media and WebVTT.
pub struct LocalMediaServer {
    addr: SocketAddr,
    registry: Arc<ServerRegistry>,
    conn_sem: Arc<Semaphore>,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Drop for LocalMediaServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.task.abort();
        let handles: Vec<AbortHandle> = {
            let mut guard = self
                .registry
                .active_conns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, h)| h).collect()
        };
        for h in handles {
            h.abort();
        }
    }
}

impl LocalMediaServer {
    /// Starts the local media server bound to an ephemeral `127.0.0.1:0` port.
    pub async fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let registry = Arc::new(ServerRegistry::default());
        *registry.port.write().unwrap_or_else(|e| e.into_inner()) = addr.port();
        let conn_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let task_registry = Arc::clone(&registry);
        let task_sem = Arc::clone(&conn_sem);

        let task = tokio::spawn(async move {
            run_accept_loop(
                listener,
                |stream, conn_registry, conn_shutdown| async move {
                    let _ = handle_connection(stream, conn_registry, conn_shutdown).await;
                },
                task_registry,
                task_sem,
                shutdown_rx,
                ACCEPT_ERROR_BACKOFF,
            )
            .await;
        });

        Ok(Self {
            addr,
            registry,
            conn_sem,
            shutdown_tx,
            task,
        })
    }

    /// Gracefully stops accepting requests, kills active streams/FFmpeg children immediately, and clears tokens.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        self.task.abort();
        let graceful = tokio::time::timeout(
            Duration::from_millis(500),
            self.conn_sem
                .acquire_many(MAX_CONCURRENT_CONNECTIONS as u32),
        )
        .await;
        if graceful.is_err() {
            let handles: Vec<AbortHandle> = {
                let mut guard = self
                    .registry
                    .active_conns
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.drain().map(|(_, h)| h).collect()
            };
            for h in handles {
                h.abort();
            }
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                self.conn_sem
                    .acquire_many(MAX_CONCURRENT_CONNECTIONS as u32),
            )
            .await;
        }
        self.registry
            .media_files
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.registry
            .subtitles
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.registry
            .torrent_streams
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.registry
            .video_codecs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.registry
            .audio_tracks
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Returns the base origin URL (`http://127.0.0.1:<port>`).
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    /// Returns the number of currently available FFmpeg process semaphore permits.
    pub fn available_ffmpeg_permits(&self) -> usize {
        self.registry.ffmpeg_sem.available_permits()
    }

    /// Acquires an FFmpeg process semaphore permit, timing out if all slots are busy.
    pub async fn acquire_ffmpeg_permit(&self) -> Result<OwnedSemaphorePermit> {
        tokio::time::timeout(
            Duration::from_secs(2),
            Arc::clone(&self.registry.ffmpeg_sem).acquire_owned(),
        )
        .await
        .map_err(|_| MediaError::Process("Too many concurrent FFmpeg processes".to_owned()))?
        .map_err(|_| MediaError::Process("FFmpeg semaphore closed".to_owned()))
    }

    /// Returns the count of currently tracked active connection tasks.
    pub fn active_connection_count(&self) -> usize {
        self.registry
            .active_conns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Waits until every FFmpeg concurrency permit is available again.
    pub async fn wait_for_all_ffmpeg_permits(&self) {
        wait_for_registry_condition(&self.registry.ffmpeg_permits_notify, || {
            self.available_ffmpeg_permits() == MAX_FFMPEG_PROCESSES
        })
        .await;
    }

    /// Waits until at least one FFmpeg concurrency permit is held in use.
    pub async fn wait_for_ffmpeg_permit_in_use(&self) {
        wait_for_registry_condition(&self.registry.ffmpeg_permits_notify, || {
            self.available_ffmpeg_permits() < MAX_FFMPEG_PROCESSES
        })
        .await;
    }

    /// Waits until no tracked connection tasks remain active.
    pub async fn wait_for_no_active_connections(&self) {
        wait_for_registry_condition(&self.registry.active_conns_notify, || {
            self.active_connection_count() == 0
        })
        .await;
    }

    /// Configures the host FFmpeg executable path used for live AAC audio remuxing.
    pub fn set_ffmpeg_bin(&self, path: PathBuf) {
        *self
            .registry
            .ffmpeg_bin
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(path);
    }

    /// Returns the currently configured host FFmpeg executable path, if any.
    pub fn ffmpeg_bin(&self) -> Option<PathBuf> {
        self.registry
            .ffmpeg_bin
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Resolves the loopback raw stream URL for a registered media or torrent token.
    pub fn resolve_token_loopback_url(&self, token: &str) -> Option<String> {
        resolve_source_url_for_token(&self.registry, token)
    }

    /// Stores the probed video codec for a registered stream token.
    pub fn set_token_video_codec(&self, token: &str, codec: &str) {
        if codec.trim().is_empty() {
            return;
        }
        self.registry
            .video_codecs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.to_owned(), codec.to_ascii_lowercase());
    }

    /// Stores probed audio track metadata for a registered stream token.
    pub fn set_token_audio_tracks(&self, token: &str, tracks: &[AudioTrackInfo]) {
        self.registry
            .audio_tracks
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.to_owned(), tracks.to_vec());
    }

    /// Validates an existing local media file and issues a token URL (`/media/{token}`).
    pub fn register_media_file(&self, path: &Path) -> Result<RegisteredMedia> {
        let canonical = std::fs::canonicalize(path).map_err(|_| {
            MediaError::NotFound(format!("local media file not found: {}", path.display()))
        })?;
        if !canonical.is_file() {
            return Err(MediaError::NotFound(format!(
                "local media file not found: {}",
                path.display()
            )));
        }
        let mime_type = mime_for_media_path(&canonical)?;
        if canonical
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ts") || ext.eq_ignore_ascii_case("m2ts"))
        {
            verify_mpeg_ts_magic(&canonical)?;
        }
        let metadata = std::fs::metadata(&canonical)?;
        let size_bytes = metadata.len();
        let file_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("media")
            .to_owned();
        let token = Uuid::new_v4().simple().to_string();

        let evicted = self
            .registry
            .media_files
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.clone(), canonical);
        if let Some(old_token) = evicted {
            self.registry
                .video_codecs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&old_token);
            self.registry
                .audio_tracks
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&old_token);
        }

        let url = format!("{}/media/{token}", self.base_url());
        let remux_url = Some(format!("{}/remux/{token}", self.base_url()));
        Ok(RegisteredMedia {
            token,
            url,
            file_name,
            mime_type: mime_type.to_owned(),
            size_bytes,
            remux_url,
            duration_secs: 0.0,
            needs_audio_remux: false,
            needs_video_transcode: false,
            audio_tracks: Vec::new(),
            embedded_subs: Vec::new(),
        })
    }

    /// Registers a converted WebVTT payload and returns a token URL (`/subtitles/{token}.vtt`).
    pub fn register_subtitle_content(&self, vtt: String) -> RegisteredSubtitle {
        let token = Uuid::new_v4().simple().to_string();
        self.registry
            .subtitles
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.clone(), vtt);
        RegisteredSubtitle {
            url: format!("{}/subtitles/{token}.vtt", self.base_url()),
            token,
        }
    }

    /// Registers a sequential P2P torrent file stream and returns a token URL (`/torrent/{token}`).
    pub fn register_torrent_stream(
        &self,
        handle: Arc<ManagedTorrent>,
        file_id: usize,
        file_name: String,
        mime_type: String,
        size_bytes: u64,
    ) -> RegisteredMedia {
        let token = Uuid::new_v4().simple().to_string();
        let evicted = self
            .registry
            .torrent_streams
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                token.clone(),
                RegisteredTorrentStream {
                    handle,
                    file_id,
                    file_name: file_name.clone(),
                    mime_type: mime_type.clone(),
                    size_bytes,
                },
            );
        if let Some(old_token) = evicted {
            self.registry
                .video_codecs
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&old_token);
            self.registry
                .audio_tracks
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&old_token);
        }

        RegisteredMedia {
            url: format!("{}/torrent/{token}", self.base_url()),
            remux_url: Some(format!("{}/remux/{token}", self.base_url())),
            token,
            file_name,
            mime_type,
            size_bytes,
            duration_secs: 0.0,
            needs_audio_remux: false,
            needs_video_transcode: false,
            audio_tracks: Vec::new(),
            embedded_subs: Vec::new(),
        }
    }

    /// Unregisters a local media file token and its cached video codec hint.
    pub fn unregister_media_file(&self, token: &str) {
        self.registry
            .media_files
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
        self.registry
            .video_codecs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
        self.registry
            .audio_tracks
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
    }

    /// Unregisters an in-memory WebVTT subtitle token.
    pub fn unregister_subtitle(&self, token: &str) {
        self.registry
            .subtitles
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
    }

    /// Unregisters a sequential P2P torrent file stream token.
    pub fn unregister_torrent_stream(&self, token: &str) {
        self.registry
            .torrent_streams
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
        self.registry
            .video_codecs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
        self.registry
            .audio_tracks
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
    }
}

pub(super) async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow_and_update() {
            return;
        }
    }
}
