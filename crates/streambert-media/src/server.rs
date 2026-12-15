use std::collections::{HashMap, VecDeque};
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use librqbit::ManagedTorrent;
use serde::{Deserialize, Serialize};
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::{AbortHandle, JoinHandle};
use uuid::Uuid;

use crate::error::{MediaError, Result};
use crate::ffmpeg::{
    can_copy_audio_track, container_needs_aac_adtstoasc, filename_suggests_hevc,
    probe_hw_h264_encoder, spawn_remux_process_with_options,
    spawn_subtitle_extract_process_with_hint, AudioTrackInfo, EmbeddedSubtitleInfo, RemuxOptions,
};

const ALLOWED_MEDIA_EXTENSIONS: &[&str] =
    &["mp4", "mkv", "webm", "mov", "m4v", "avi", "ts", "m2ts"];
const MAX_REQUEST_HEADER_BYTES: usize = 16 * 1024;
const MAX_CONCURRENT_CONNECTIONS: usize = 64;
const MAX_FFMPEG_PROCESSES: usize = 6;
const MAX_MULTI_RANGES: usize = 16;
const MAX_STDERR_CAPTURE_BYTES: usize = 16 * 1024;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
const KEEP_ALIVE_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REQUESTS_PER_CONNECTION: usize = 100;
const STREAM_READ_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const FFMPEG_STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const FFMPEG_REMUX_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const FFMPEG_SUBTITLE_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const REMUX_CHUNK_BYTES: usize = 16 * 1024;
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);

/// Maximum retained local media tokens before oldest unused tokens are evicted.
pub const MAX_REGISTERED_MEDIA_FILES: usize = 256;
/// Maximum retained WebVTT subtitle tokens before oldest unused tokens are evicted.
pub const MAX_REGISTERED_SUBTITLES: usize = 256;
/// Maximum retained video codec hint entries before oldest unused entries are evicted.
pub const MAX_REGISTERED_VIDEO_CODECS: usize = 512;

/// Registered local video asset served on `127.0.0.1` via opaque token.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegisteredMedia {
    pub token: String,
    pub url: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub remux_url: Option<String>,
    #[serde(default)]
    pub duration_secs: f64,
    #[serde(default)]
    pub needs_audio_remux: bool,
    #[serde(default)]
    pub needs_video_transcode: bool,
    #[serde(default)]
    pub audio_tracks: Vec<AudioTrackInfo>,
    #[serde(default)]
    pub embedded_subs: Vec<EmbeddedSubtitleInfo>,
}

/// Registered in-memory WebVTT track served on `127.0.0.1` via opaque token.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegisteredSubtitle {
    pub token: String,
    pub url: String,
}

#[derive(Clone)]
struct RegisteredTorrentStream {
    handle: Arc<ManagedTorrent>,
    file_id: usize,
    file_name: String,
    mime_type: String,
    size_bytes: u64,
}

struct BoundedLruMap<V> {
    max_entries: usize,
    next_seq: u64,
    entries: HashMap<String, (u64, V)>,
    order: VecDeque<(u64, String)>,
}

impl<V> BoundedLruMap<V> {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            next_seq: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn compact_order(&mut self) {
        if self.order.len() > self.max_entries.saturating_mul(2) {
            self.order.retain(|(seq, key)| {
                self.entries
                    .get(key)
                    .is_some_and(|(cur_seq, _)| *cur_seq == *seq)
            });
        }
    }

    fn insert(&mut self, key: String, value: V) -> Option<String> {
        if self.max_entries == 0 {
            return None;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.entries.insert(key.clone(), (seq, value));
        self.order.push_back((seq, key));

        let mut evicted = None;
        while self.entries.len() > self.max_entries {
            let Some((entry_seq, candidate)) = self.order.pop_front() else {
                break;
            };
            let is_live = self
                .entries
                .get(&candidate)
                .is_some_and(|(cur_seq, _)| *cur_seq == entry_seq);
            if is_live {
                self.entries.remove(&candidate);
                evicted = Some(candidate);
            }
        }
        self.compact_order();
        evicted
    }

    fn get_cloned(&mut self, key: &str) -> Option<V>
    where
        V: Clone,
    {
        let seq = self.next_seq;
        let (entry_seq, value) = self.entries.get_mut(key)?;
        self.next_seq += 1;
        *entry_seq = seq;
        let cloned = value.clone();
        self.order.push_back((seq, key.to_owned()));
        self.compact_order();
        Some(cloned)
    }

    fn peek_cloned(&self, key: &str) -> Option<V>
    where
        V: Clone,
    {
        self.entries.get(key).map(|(_, v)| v.clone())
    }

    fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    fn remove(&mut self, key: &str) -> Option<V> {
        self.entries.remove(key).map(|(_, v)| v)
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

struct ServerRegistry {
    port: RwLock<u16>,
    media_files: RwLock<BoundedLruMap<PathBuf>>,
    subtitles: RwLock<BoundedLruMap<String>>,
    torrent_streams: RwLock<HashMap<String, RegisteredTorrentStream>>,
    video_codecs: RwLock<BoundedLruMap<String>>,
    audio_tracks: RwLock<BoundedLruMap<Vec<AudioTrackInfo>>>,
    ffmpeg_bin: RwLock<Option<PathBuf>>,
    ffmpeg_sem: Arc<Semaphore>,
    next_conn_id: AtomicU64,
    active_conns: Mutex<HashMap<u64, AbortHandle>>,
}

impl Default for ServerRegistry {
    fn default() -> Self {
        Self {
            port: RwLock::new(0),
            media_files: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_MEDIA_FILES)),
            subtitles: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_SUBTITLES)),
            torrent_streams: RwLock::new(HashMap::new()),
            video_codecs: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_VIDEO_CODECS)),
            audio_tracks: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_VIDEO_CODECS)),
            ffmpeg_bin: RwLock::new(None),
            ffmpeg_sem: Arc::new(Semaphore::new(MAX_FFMPEG_PROCESSES)),
            next_conn_id: AtomicU64::new(1),
            active_conns: Mutex::new(HashMap::new()),
        }
    }
}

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
        self.registry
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

/// Validates allowed media extensions and resolves MIME content-type.
pub fn mime_for_media_path(path: &Path) -> Result<&'static str> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if !ALLOWED_MEDIA_EXTENSIONS.contains(&ext.as_str()) {
        return Err(MediaError::UnsupportedFormat(format!(
            "unsupported media extension: .{ext}"
        )));
    }

    Ok(match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "ts" | "m2ts" => "video/mp2t",
        _ => "application/octet-stream",
    })
}

async fn handle_connection(
    stream: TcpStream,
    registry: Arc<ServerRegistry>,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    handle_connection_with_limits(
        stream,
        registry,
        shutdown_rx,
        KEEP_ALIVE_IDLE_TIMEOUT,
        MAX_REQUESTS_PER_CONNECTION,
    )
    .await
}

async fn handle_connection_with_limits(
    mut stream: TcpStream,
    registry: Arc<ServerRegistry>,
    mut shutdown_rx: watch::Receiver<bool>,
    keep_alive_idle_timeout: Duration,
    max_requests: usize,
) -> Result<()> {
    let mut header_buf = Vec::with_capacity(1024);
    let mut temp = [0u8; 1024];

    for req_idx in 0..max_requests {
        let header_end = loop {
            if let Some(pos) = find_header_end(&header_buf) {
                if pos > MAX_REQUEST_HEADER_BYTES {
                    write_simple_response(
                        &mut stream,
                        431,
                        "Request Header Fields Too Large",
                        b"",
                        None,
                    )
                    .await?;
                    return Ok(());
                }
                break pos;
            }
            if header_buf.len() > MAX_REQUEST_HEADER_BYTES {
                write_simple_response(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    b"",
                    None,
                )
                .await?;
                return Ok(());
            }

            let waiting_for_next_idle = req_idx > 0 && header_buf.is_empty();
            let timeout = if waiting_for_next_idle {
                keep_alive_idle_timeout
            } else {
                HEADER_READ_TIMEOUT
            };
            let read_res = tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    return Ok(());
                }
                res = tokio::time::timeout(timeout, stream.read(&mut temp)) => res,
            };
            let Ok(read_io) = read_res else {
                if waiting_for_next_idle {
                    return Ok(());
                }
                write_simple_response(
                    &mut stream,
                    408,
                    "Request Timeout",
                    b"Request Timeout",
                    None,
                )
                .await?;
                return Ok(());
            };
            let read = read_io?;
            if read == 0 {
                return Ok(());
            }
            header_buf.extend_from_slice(&temp[..read]);
        };

        let raw_head = String::from_utf8_lossy(&header_buf[..header_end]);
        let mut lines = raw_head.split("\r\n");
        let request_line = lines.next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_owned();
        let raw_target = parts.next().unwrap_or("/");
        let version = parts.next().unwrap_or("").to_owned();
        let extra_request_line_tokens = parts.next().is_some();
        let (path, query) = raw_target
            .split_once('?')
            .map_or((raw_target.to_owned(), String::new()), |(p, q)| {
                (p.to_owned(), q.to_owned())
            });

        let mut host_header: Option<String> = None;
        let mut origin_header: Option<String> = None;
        let mut range_header: Option<String> = None;
        let mut connection_headers: Vec<String> = Vec::new();
        let mut has_unhandled_body = false;
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                let clean_name = name.trim();
                let clean_val = val.trim();
                if clean_name.eq_ignore_ascii_case("host") {
                    host_header = Some(clean_val.to_owned());
                } else if clean_name.eq_ignore_ascii_case("origin") {
                    origin_header = Some(clean_val.to_owned());
                } else if clean_name.eq_ignore_ascii_case("range") {
                    range_header = Some(clean_val.to_owned());
                } else if clean_name.eq_ignore_ascii_case("connection") {
                    connection_headers.push(clean_val.to_owned());
                } else if clean_name.eq_ignore_ascii_case("content-length") {
                    if clean_val.parse::<u64>().ok() != Some(0) {
                        has_unhandled_body = true;
                    }
                } else if clean_name.eq_ignore_ascii_case("transfer-encoding") {
                    has_unhandled_body = true;
                }
            }
        }
        drop(raw_head);
        header_buf.drain(..header_end);

        let port = *registry.port.read().unwrap_or_else(|e| e.into_inner());
        let Some(ref host) = host_header else {
            write_simple_response(&mut stream, 403, "Forbidden", b"Forbidden", None).await?;
            return Ok(());
        };
        if !is_valid_loopback_host(host, port) {
            write_simple_response(&mut stream, 403, "Forbidden", b"Forbidden", None).await?;
            return Ok(());
        }

        let allowed_origin = match origin_header.as_deref() {
            Some(origin) => {
                if let Some(valid) = match_allowed_origin(origin, port) {
                    Some(valid)
                } else {
                    write_simple_response(&mut stream, 403, "Forbidden", b"Forbidden", None)
                        .await?;
                    return Ok(());
                }
            }
            None => None,
        };

        let is_last_allowed_request = req_idx + 1 >= max_requests;
        let keep_alive = !extra_request_line_tokens
            && parse_connection_keep_alive(
                &version,
                &connection_headers,
                has_unhandled_body,
                is_last_allowed_request,
            );

        if method == "OPTIONS" {
            let conn_val = connection_header_value(keep_alive);
            let cors = format_cors_headers(allowed_origin.as_deref(), true);
            let resp = format!(
                "HTTP/1.1 204 No Content\r\n{cors}Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\nAccess-Control-Allow-Headers: Range\r\nConnection: {conn_val}\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).await?;
            if keep_alive {
                continue;
            }
            return Ok(());
        }

        if method != "GET" && method != "HEAD" {
            write_simple_response(
                &mut stream,
                405,
                "Method Not Allowed",
                b"Method Not Allowed",
                allowed_origin.as_deref(),
            )
            .await?;
            return Ok(());
        }

        let head_only = method == "HEAD";

        if let Some(token) = path.strip_prefix("/media/") {
            let keep_open = serve_media(
                &mut stream,
                &registry,
                token,
                head_only,
                range_header.as_deref(),
                allowed_origin.as_deref(),
                keep_alive,
                &mut shutdown_rx,
            )
            .await?;
            if keep_open {
                continue;
            }
            return Ok(());
        }

        if let Some(token) = path.strip_prefix("/torrent/") {
            let keep_open = serve_torrent(
                &mut stream,
                &registry,
                token,
                head_only,
                range_header.as_deref(),
                allowed_origin.as_deref(),
                keep_alive,
                &mut shutdown_rx,
            )
            .await?;
            if keep_open {
                continue;
            }
            return Ok(());
        }

        if let Some(token) = path.strip_prefix("/remux/") {
            serve_remux(
                &mut stream,
                &registry,
                token,
                &query,
                head_only,
                allowed_origin.as_deref(),
                &mut shutdown_rx,
            )
            .await?;
            return Ok(());
        }

        if let Some(sub_path) = path.strip_prefix("/extract-sub/") {
            if let Some((token, idx_str)) = sub_path.split_once('/') {
                let clean_idx = idx_str.strip_suffix(".vtt").unwrap_or(idx_str);
                if let Ok(sub_idx) = clean_idx.parse::<usize>() {
                    serve_extracted_subtitle(
                        &mut stream,
                        &registry,
                        token,
                        sub_idx,
                        &query,
                        head_only,
                        allowed_origin.as_deref(),
                        &mut shutdown_rx,
                    )
                    .await?;
                    return Ok(());
                }
            }
        }

        if let Some(sub_rest) = path.strip_prefix("/subtitles/") {
            if let Some(token) = sub_rest.strip_suffix(".vtt") {
                let keep_open = serve_subtitle(
                    &mut stream,
                    &registry,
                    token,
                    head_only,
                    allowed_origin.as_deref(),
                    keep_alive,
                )
                .await?;
                if keep_open {
                    continue;
                }
                return Ok(());
            }
        }

        write_simple_response(
            &mut stream,
            404,
            "Not Found",
            b"Not Found",
            allowed_origin.as_deref(),
        )
        .await?;
        return Ok(());
    }

    Ok(())
}

fn connection_header_value(keep_alive: bool) -> &'static str {
    if keep_alive {
        "keep-alive"
    } else {
        "close"
    }
}

fn parse_connection_keep_alive(
    version: &str,
    connection_headers: &[String],
    has_unhandled_body: bool,
    is_last_allowed_request: bool,
) -> bool {
    if has_unhandled_body || is_last_allowed_request {
        return false;
    }
    let mut wants_close = false;
    let mut wants_keep_alive = false;
    for header_val in connection_headers {
        for token in header_val.split(',') {
            let tok = token.trim();
            if tok.eq_ignore_ascii_case("close") {
                wants_close = true;
            } else if tok.eq_ignore_ascii_case("keep-alive") {
                wants_keep_alive = true;
            }
        }
    }
    if wants_close {
        return false;
    }
    if version.eq_ignore_ascii_case("HTTP/1.1") {
        true
    } else if version.eq_ignore_ascii_case("HTTP/1.0") {
        wants_keep_alive
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_media(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
    range_header: Option<&str>,
    allowed_origin: Option<&str>,
    keep_alive: bool,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<bool> {
    let path_opt = registry
        .media_files
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .get_cloned(token);

    let Some(file_path) = path_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found", allowed_origin).await?;
        return Ok(false);
    };

    let Ok(mime) = mime_for_media_path(&file_path) else {
        write_simple_response(stream, 415, "Unsupported Media Type", b"", allowed_origin).await?;
        return Ok(false);
    };

    let mut file = match File::open(&file_path).await {
        Ok(f) => f,
        Err(_) => {
            write_simple_response(stream, 404, "Not Found", b"Not Found", allowed_origin).await?;
            return Ok(false);
        }
    };
    let size = file.metadata().await?.len();

    serve_seekable_response(
        stream,
        &mut file,
        size,
        mime,
        head_only,
        range_header,
        allowed_origin,
        keep_alive,
        shutdown_rx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_torrent(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
    range_header: Option<&str>,
    allowed_origin: Option<&str>,
    keep_alive: bool,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<bool> {
    let entry_opt = registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(token)
        .cloned();

    let Some(entry) = entry_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found", allowed_origin).await?;
        return Ok(false);
    };

    if head_only {
        let mut empty = std::io::Cursor::new(&[][..]);
        return serve_seekable_response(
            stream,
            &mut empty,
            entry.size_bytes,
            &entry.mime_type,
            true,
            range_header,
            allowed_origin,
            keep_alive,
            shutdown_rx,
        )
        .await;
    }

    let mut file_stream = match entry.handle.stream(entry.file_id).await {
        Ok(s) => s,
        Err(_) => {
            write_simple_response(
                stream,
                503,
                "Service Unavailable",
                b"Stream unavailable",
                allowed_origin,
            )
            .await?;
            return Ok(false);
        }
    };

    serve_seekable_response(
        stream,
        &mut file_stream,
        entry.size_bytes,
        &entry.mime_type,
        false,
        range_header,
        allowed_origin,
        keep_alive,
        shutdown_rx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_seekable_response<R>(
    stream: &mut TcpStream,
    reader: &mut R,
    size: u64,
    mime: &str,
    head_only: bool,
    range_header: Option<&str>,
    allowed_origin: Option<&str>,
    keep_alive: bool,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<bool>
where
    R: AsyncRead + AsyncSeek + Unpin,
{
    let cors = format_cors_headers(allowed_origin, true);
    let conn_val = connection_header_value(keep_alive);

    if let Some(raw_range) = range_header {
        let Some(ranges) = parse_byte_ranges(raw_range, size) else {
            let headers = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nContent-Length: 0\r\n{cors}Connection: {conn_val}\r\n\r\n"
            );
            stream.write_all(headers.as_bytes()).await?;
            return Ok(keep_alive);
        };

        if ranges.len() == 1 {
            let (start, end) = ranges[0];
            let chunk_len = end - start + 1;
            let headers = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nContent-Length: {chunk_len}\r\nContent-Range: bytes {start}-{end}/{size}\r\nAccept-Ranges: bytes\r\n{cors}Cache-Control: no-store\r\nConnection: {conn_val}\r\n\r\n"
            );
            stream.write_all(headers.as_bytes()).await?;
            if !head_only {
                reader.seek(SeekFrom::Start(start)).await?;
                stream_file_range(stream, reader, chunk_len, shutdown_rx).await?;
            }
            return Ok(keep_alive);
        }

        let boundary = format!("streambert-range-{}", Uuid::new_v4().simple());
        let mut part_headers = Vec::with_capacity(ranges.len());
        let mut total_len: u64 = 0;
        for &(start, end) in &ranges {
            let hdr = format!(
                "--{boundary}\r\nContent-Type: {mime}\r\nContent-Range: bytes {start}-{end}/{size}\r\n\r\n"
            );
            total_len += hdr.len() as u64 + (end - start + 1) + 2;
            part_headers.push(hdr);
        }
        let closing = format!("--{boundary}--\r\n");
        total_len += closing.len() as u64;

        let headers = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: multipart/byteranges; boundary={boundary}\r\nContent-Length: {total_len}\r\nAccept-Ranges: bytes\r\n{cors}Cache-Control: no-store\r\nConnection: {conn_val}\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await?;
        if !head_only {
            for ((start, end), hdr) in ranges.iter().zip(part_headers.iter()) {
                stream.write_all(hdr.as_bytes()).await?;
                reader.seek(SeekFrom::Start(*start)).await?;
                stream_file_range(stream, reader, end - start + 1, shutdown_rx).await?;
                stream.write_all(b"\r\n").await?;
            }
            stream.write_all(closing.as_bytes()).await?;
        }
        return Ok(keep_alive);
    }

    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nAccept-Ranges: bytes\r\n{cors}Cache-Control: no-store\r\nConnection: {conn_val}\r\n\r\n"
    );
    stream.write_all(headers.as_bytes()).await?;
    if !head_only && size > 0 {
        stream_file_range(stream, reader, size, shutdown_rx).await?;
    }
    Ok(keep_alive)
}

async fn serve_subtitle(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
    allowed_origin: Option<&str>,
    keep_alive: bool,
) -> Result<bool> {
    let vtt_opt = registry
        .subtitles
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .get_cloned(token);
    let Some(vtt) = vtt_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found", allowed_origin).await?;
        return Ok(false);
    };
    let body = vtt.into_bytes();
    let cors = format_cors_headers(allowed_origin, false);
    let conn_val = connection_header_value(keep_alive);
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\nContent-Length: {}\r\n{cors}Cache-Control: no-store\r\nConnection: {conn_val}\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    if !head_only {
        stream.write_all(&body).await?;
    }
    Ok(keep_alive)
}

async fn serve_remux(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    query: &str,
    head_only: bool,
    allowed_origin: Option<&str>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let Some(ffmpeg_bin) = registry
        .ffmpeg_bin
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        write_simple_response(
            stream,
            503,
            "Service Unavailable",
            b"FFmpeg not configured",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let Some(source_url) = resolve_ffmpeg_input_for_token(registry, token) else {
        write_simple_response(
            stream,
            404,
            "Not Found",
            b"Stream token not found",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let cors = format_cors_headers(allowed_origin, false);
    if head_only {
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await?;
        return Ok(());
    }

    let Ok(Ok(_ffmpeg_permit)) = tokio::time::timeout(
        Duration::from_secs(2),
        Arc::clone(&registry.ffmpeg_sem).acquire_owned(),
    )
    .await
    else {
        tracing::warn!("Timed out waiting for FFmpeg remux concurrency permit");
        write_simple_response(
            stream,
            503,
            "Service Unavailable",
            b"Too many concurrent FFmpeg remux processes",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let mut start_secs = 0.0_f64;
    let mut audio_idx = 0_usize;
    let mut vtranscode = false;
    let mut hevc_hint = false;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "start" => {
                    start_secs = v
                        .parse::<f64>()
                        .ok()
                        .filter(|s| s.is_finite() && *s >= 0.0)
                        .unwrap_or(0.0);
                }
                "audio" => audio_idx = v.parse::<usize>().unwrap_or(0),
                "vtranscode" => vtranscode = v == "1" || v.eq_ignore_ascii_case("true"),
                "hevc" => hevc_hint = v == "1" || v.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }

    let probed_codec = registry
        .video_codecs
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .get_cloned(token);
    let torrent_file_name = registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(token)
        .map(|ts| ts.file_name.clone());
    let registered_file_name = torrent_file_name.clone().or_else(|| {
        registry
            .media_files
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .peek_cloned(token)
            .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
    });
    let is_hevc = hevc_hint
        || match probed_codec.as_deref() {
            Some(codec) => codec == "hevc",
            None => registered_file_name
                .as_deref()
                .is_some_and(filename_suggests_hevc),
        };

    let is_torrent_mkv = torrent_file_name
        .as_deref()
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".mkv"));
    let prefer_sequential = is_torrent_mkv && !(start_secs.is_finite() && start_secs > 0.5);

    let copy_audio = registry
        .audio_tracks
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .peek_cloned(token)
        .and_then(|tracks| tracks.into_iter().find(|tr| tr.audio_idx == audio_idx))
        .is_some_and(|tr| can_copy_audio_track(&tr));
    let needs_aac_adtstoasc = copy_audio
        && registered_file_name
            .as_deref()
            .is_some_and(container_needs_aac_adtstoasc);
    let hw_encoder = if vtranscode {
        probe_hw_h264_encoder(&ffmpeg_bin).await
    } else {
        None
    };

    let child = match spawn_remux_process_with_options(
        &ffmpeg_bin,
        &source_url,
        start_secs,
        audio_idx,
        vtranscode,
        is_hevc,
        prefer_sequential,
        RemuxOptions {
            copy_audio,
            needs_aac_adtstoasc,
            hw_encoder,
        },
    ) {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to start FFmpeg remux response");
            write_simple_response(
                stream,
                500,
                "Internal Server Error",
                err.to_string().as_bytes(),
                allowed_origin,
            )
            .await?;
            return Ok(());
        }
    };

    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    stream_ffmpeg_chunked_response(
        stream,
        child,
        &headers,
        REMUX_CHUNK_BYTES,
        FFMPEG_REMUX_IDLE_TIMEOUT,
        allowed_origin,
        shutdown_rx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_extracted_subtitle(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    sub_idx: usize,
    query: &str,
    head_only: bool,
    allowed_origin: Option<&str>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let Some(ffmpeg_bin) = registry
        .ffmpeg_bin
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        write_simple_response(
            stream,
            503,
            "Service Unavailable",
            b"FFmpeg not configured",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let Some(source_input) = resolve_ffmpeg_input_for_token(registry, token) else {
        write_simple_response(
            stream,
            404,
            "Not Found",
            b"Stream token not found",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let cors = format_cors_headers(allowed_origin, false);
    if head_only {
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await?;
        return Ok(());
    }

    let Ok(Ok(_ffmpeg_permit)) = tokio::time::timeout(
        Duration::from_secs(2),
        Arc::clone(&registry.ffmpeg_sem).acquire_owned(),
    )
    .await
    else {
        tracing::warn!(
            sub_idx = sub_idx,
            "Timed out waiting for FFmpeg subtitle extraction concurrency permit"
        );
        write_simple_response(
            stream,
            503,
            "Service Unavailable",
            b"Too many concurrent FFmpeg processes",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let mut start_secs = 0.0_f64;
    for pair in query.split('&') {
        if let Some(("start", v)) = pair.split_once('=') {
            start_secs = v
                .parse::<f64>()
                .ok()
                .filter(|s| s.is_finite() && *s >= 0.0)
                .unwrap_or(0.0);
        }
    }

    let is_torrent_mkv = registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(token)
        .is_some_and(|ts| ts.file_name.to_ascii_lowercase().ends_with(".mkv"));
    let prefer_sequential = is_torrent_mkv && !(start_secs.is_finite() && start_secs > 0.5);

    let child = match spawn_subtitle_extract_process_with_hint(
        &ffmpeg_bin,
        &source_input,
        sub_idx,
        start_secs,
        prefer_sequential,
    ) {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(
                sub_idx = sub_idx,
                error = %err,
                "Failed to start FFmpeg subtitle extraction response"
            );
            write_simple_response(
                stream,
                500,
                "Internal Server Error",
                err.to_string().as_bytes(),
                allowed_origin,
            )
            .await?;
            return Ok(());
        }
    };

    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\nTransfer-Encoding: chunked\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    stream_ffmpeg_chunked_response(
        stream,
        child,
        &headers,
        4096,
        FFMPEG_SUBTITLE_IDLE_TIMEOUT,
        allowed_origin,
        shutdown_rx,
    )
    .await
}

async fn terminate_ffmpeg_child(
    child: &mut tokio::process::Child,
    stderr_handle: Option<JoinHandle<String>>,
) {
    let _ = child.kill().await;
    if let Some(h) = stderr_handle {
        let abort = h.abort_handle();
        if tokio::time::timeout(Duration::from_millis(250), h)
            .await
            .is_err()
        {
            abort.abort();
        }
    }
}

async fn wait_for_client_disconnect(stream: &TcpStream) {
    let mut discard = [0u8; 64];
    loop {
        if stream.readable().await.is_err() {
            return;
        }
        match stream.try_read(&mut discard) {
            Ok(0) => return,
            Ok(_) => continue,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(_) => return,
        }
    }
}

async fn stream_ffmpeg_chunked_response(
    stream: &mut TcpStream,
    mut child: tokio::process::Child,
    ok_headers: &str,
    chunk_size: usize,
    idle_timeout: Duration,
    allowed_origin: Option<&str>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        write_simple_response(
            stream,
            500,
            "Internal Server Error",
            b"No FFmpeg stdout",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move {
            let mut captured = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                match stderr.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let remaining = MAX_STDERR_CAPTURE_BYTES.saturating_sub(captured.len());
                        if remaining > 0 {
                            captured.extend_from_slice(&tmp[..n.min(remaining)]);
                        }
                    }
                }
            }
            String::from_utf8_lossy(&captured).trim().to_owned()
        })
    });

    let mut buf = vec![0u8; chunk_size];
    let first_read = tokio::select! {
        _ = wait_for_shutdown(shutdown_rx) => {
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            write_simple_response(stream, 503, "Service Unavailable", b"Server shutting down", allowed_origin).await?;
            return Ok(());
        }
        _ = wait_for_client_disconnect(stream) => {
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            return Ok(());
        }
        res = tokio::time::timeout(FFMPEG_STARTUP_TIMEOUT, stdout.read(&mut buf)) => res,
    };

    let first_len = match first_read {
        Ok(Ok(n)) if n > 0 => n,
        Ok(Ok(_)) => {
            let status = child.wait().await.ok();
            let stderr_msg = match stderr_handle {
                Some(h) => h.await.unwrap_or_default(),
                None => String::new(),
            };
            tracing::error!(
                exit_code = ?status.and_then(|s| s.code()),
                stderr = %stderr_msg,
                "FFmpeg exited without producing initial output"
            );
            let msg = if stderr_msg.is_empty() {
                "FFmpeg exited without producing output".to_owned()
            } else {
                format!("FFmpeg failed: {stderr_msg}")
            };
            write_simple_response(
                stream,
                500,
                "Internal Server Error",
                msg.as_bytes(),
                allowed_origin,
            )
            .await?;
            return Ok(());
        }
        Ok(Err(err)) => {
            tracing::error!(error = %err, "FFmpeg stdout read failed during startup");
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            write_simple_response(
                stream,
                500,
                "Internal Server Error",
                err.to_string().as_bytes(),
                allowed_origin,
            )
            .await?;
            return Ok(());
        }
        Err(_) => {
            tracing::warn!("FFmpeg timed out waiting for initial output");
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            write_simple_response(
                stream,
                504,
                "Gateway Timeout",
                b"FFmpeg timed out waiting for initial output",
                allowed_origin,
            )
            .await?;
            return Ok(());
        }
    };

    let header_write = tokio::select! {
        _ = wait_for_shutdown(shutdown_rx) => Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "media server shutting down",
        )),
        res = stream.write_all(ok_headers.as_bytes()) => res,
    };
    if header_write.is_err()
        || write_chunk_with_timeout(stream, &buf[..first_len], shutdown_rx)
            .await
            .is_err()
    {
        terminate_ffmpeg_child(&mut child, stderr_handle).await;
        return Ok(());
    }

    loop {
        let read_res = tokio::select! {
            _ = wait_for_shutdown(shutdown_rx) => {
                terminate_ffmpeg_child(&mut child, stderr_handle).await;
                return Ok(());
            }
            _ = wait_for_client_disconnect(stream) => {
                terminate_ffmpeg_child(&mut child, stderr_handle).await;
                return Ok(());
            }
            res = tokio::time::timeout(idle_timeout, stdout.read(&mut buf)) => res,
        };
        let read = match read_res {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "FFmpeg stdout read failed mid-stream");
                terminate_ffmpeg_child(&mut child, stderr_handle).await;
                return Ok(());
            }
            Err(_) => {
                tracing::warn!("FFmpeg stdout read timed out mid-stream");
                terminate_ffmpeg_child(&mut child, stderr_handle).await;
                return Ok(());
            }
        };
        if write_chunk_with_timeout(stream, &buf[..read], shutdown_rx)
            .await
            .is_err()
        {
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            return Ok(());
        }
    }

    let _ = tokio::time::timeout(STREAM_WRITE_TIMEOUT, stream.write_all(b"0\r\n\r\n")).await;
    let exit_status = child.wait().await.ok();
    let stderr_msg = if let Some(h) = stderr_handle {
        let abort = h.abort_handle();
        match tokio::time::timeout(Duration::from_millis(250), h).await {
            Ok(Ok(msg)) => msg,
            Ok(Err(_)) => String::new(),
            Err(_) => {
                abort.abort();
                String::new()
            }
        }
    } else {
        String::new()
    };
    if let Some(status) = exit_status {
        if !status.success() {
            tracing::warn!(
                exit_code = ?status.code(),
                stderr = %stderr_msg,
                "FFmpeg exited with non-zero status"
            );
        }
    }
    Ok(())
}

async fn write_chunk_with_timeout(
    stream: &mut TcpStream,
    data: &[u8],
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let chunk_header = format!("{:X}\r\n", data.len());
    let write_fut = async {
        stream.write_all(chunk_header.as_bytes()).await?;
        stream.write_all(data).await?;
        stream.write_all(b"\r\n").await?;
        Ok::<(), std::io::Error>(())
    };
    tokio::select! {
        _ = wait_for_shutdown(shutdown_rx) => {
            Err(MediaError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "media server shutting down",
            )))
        }
        res = tokio::time::timeout(STREAM_WRITE_TIMEOUT, write_fut) => {
            res.map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "chunk write timed out")
            })??;
            Ok(())
        }
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow_and_update() {
            return;
        }
    }
}

fn resolve_ffmpeg_input_for_token(registry: &ServerRegistry, token: &str) -> Option<String> {
    if let Some(path) = registry
        .media_files
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .peek_cloned(token)
    {
        return Some(path.to_string_lossy().into_owned());
    }
    resolve_source_url_for_token(registry, token)
}

fn resolve_source_url_for_token(registry: &ServerRegistry, token: &str) -> Option<String> {
    let port = *registry.port.read().unwrap_or_else(|e| e.into_inner());
    if port == 0 {
        return None;
    }
    if registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(token)
    {
        return Some(format!("http://127.0.0.1:{port}/torrent/{token}"));
    }
    if registry
        .media_files
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(token)
    {
        return Some(format!("http://127.0.0.1:{port}/media/{token}"));
    }
    None
}

async fn stream_file_range<R>(
    stream: &mut TcpStream,
    reader: &mut R,
    remaining: u64,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()>
where
    R: AsyncRead + Unpin,
{
    stream_file_range_with_idle_timeout(
        stream,
        reader,
        remaining,
        shutdown_rx,
        STREAM_READ_IDLE_TIMEOUT,
    )
    .await
}

async fn stream_file_range_with_idle_timeout<R>(
    stream: &mut TcpStream,
    reader: &mut R,
    mut remaining: u64,
    shutdown_rx: &mut watch::Receiver<bool>,
    idle_timeout: Duration,
) -> Result<()>
where
    R: AsyncRead + Unpin,
{
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    while remaining > 0 {
        let to_read = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        let read_res = tokio::select! {
            _ = wait_for_shutdown(shutdown_rx) => {
                return Err(MediaError::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "media server shutting down",
                )));
            }
            _ = wait_for_client_disconnect(stream) => {
                return Err(MediaError::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "client disconnected",
                )));
            }
            res = tokio::time::timeout(idle_timeout, reader.read(&mut buf[..to_read])) => {
                match res {
                    Ok(io_res) => io_res,
                    Err(_) => {
                        tracing::warn!(
                            remaining_bytes = remaining,
                            "Local media stream read timed out"
                        );
                        return Err(MediaError::Io(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "media stream read timed out",
                        )));
                    }
                }
            }
        };
        let read = read_res?;
        if read == 0 {
            tracing::warn!(
                remaining_bytes = remaining,
                "Underlying media stream ended before promised Content-Length"
            );
            return Err(MediaError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "underlying media stream ended before promised Content-Length",
            )));
        }
        tokio::select! {
            _ = wait_for_shutdown(shutdown_rx) => {
                return Err(MediaError::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "media server shutting down",
                )));
            }
            res = tokio::time::timeout(STREAM_WRITE_TIMEOUT, stream.write_all(&buf[..read])) => {
                res.map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "socket write timed out")
                })??;
            }
        }
        remaining -= read as u64;
    }
    Ok(())
}

async fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &[u8],
    allowed_origin: Option<&str>,
) -> Result<()> {
    let cors = format_cors_headers(allowed_origin, false);
    let headers = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n{cors}Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    Ok(())
}

fn is_valid_loopback_host(host: &str, port: u16) -> bool {
    let trimmed = host.trim();
    trimmed == format!("127.0.0.1:{port}")
        || trimmed.eq_ignore_ascii_case(&format!("localhost:{port}"))
}

fn match_allowed_origin(origin: &str, port: u16) -> Option<String> {
    match_allowed_origin_with_dev(origin, port, cfg!(debug_assertions))
}

fn match_allowed_origin_with_dev(
    origin: &str,
    port: u16,
    allow_dev_origins: bool,
) -> Option<String> {
    let trimmed = origin.trim();
    let release_allowed = [
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
    ];
    if release_allowed
        .iter()
        .any(|o| trimmed.eq_ignore_ascii_case(o))
    {
        return Some(trimmed.to_owned());
    }
    if allow_dev_origins {
        let dev_allowed = [
            "http://localhost:1420",
            "http://127.0.0.1:1420",
            "http://localhost:4173",
            "http://127.0.0.1:4173",
        ];
        if dev_allowed.iter().any(|o| trimmed.eq_ignore_ascii_case(o)) {
            return Some(trimmed.to_owned());
        }
    }
    let self_ip = format!("http://127.0.0.1:{port}");
    let self_local = format!("http://localhost:{port}");
    if trimmed.eq_ignore_ascii_case(&self_ip) || trimmed.eq_ignore_ascii_case(&self_local) {
        return Some(trimmed.to_owned());
    }
    None
}

fn format_cors_headers(allowed_origin: Option<&str>, expose_range_headers: bool) -> String {
    let mut out = String::from("Vary: Origin\r\n");
    if let Some(origin) = allowed_origin {
        out.push_str(&format!("Access-Control-Allow-Origin: {origin}\r\n"));
    }
    if expose_range_headers {
        out.push_str(
            "Access-Control-Expose-Headers: Content-Range, Content-Length, Accept-Ranges\r\n",
        );
    }
    out
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

const MAX_ID3_TAGS: usize = 4;
const MAX_ID3_SKIP_BYTES: u64 = 16 * 1024 * 1024;

fn has_mpeg_ts_sync(slice: &[u8]) -> bool {
    let is_ts_188 = (slice.len() >= 189 && slice[0] == 0x47 && slice[188] == 0x47)
        || (slice.len() == 188 && slice[0] == 0x47);
    let is_m2ts_192 = (slice.len() >= 197 && slice[4] == 0x47 && slice[196] == 0x47)
        || (slice.len() == 192 && slice[4] == 0x47);
    is_ts_188 || is_m2ts_192
}

fn parse_id3v2_tag_len(slice: &[u8]) -> Option<u64> {
    if slice.len() < 10
        || &slice[0..3] != b"ID3"
        || slice[3] == 0xFF
        || slice[4] == 0xFF
        || !slice[6..10].iter().all(|b| (b & 0x80) == 0)
    {
        return None;
    }
    let body_len = (u64::from(slice[6] & 0x7F) << 21)
        | (u64::from(slice[7] & 0x7F) << 14)
        | (u64::from(slice[8] & 0x7F) << 7)
        | u64::from(slice[9] & 0x7F);
    let footer_len = if (slice[5] & 0x10) != 0 { 10 } else { 0 };
    Some(10 + body_len + footer_len)
}

fn has_iso_bmff_ftyp(slice: &[u8]) -> bool {
    if slice.len() < 16 || &slice[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]);
    if box_size == 1 {
        if slice.len() < 24 {
            return false;
        }
        let ext_size = u64::from_be_bytes([
            slice[8], slice[9], slice[10], slice[11], slice[12], slice[13], slice[14], slice[15],
        ]);
        return (24..=1_048_576).contains(&ext_size)
            && slice[16..20]
                .iter()
                .all(|b| b.is_ascii_graphic() || *b == b' ');
    }
    (16..=1_048_576).contains(&box_size)
        && slice[8..12]
            .iter()
            .all(|b| b.is_ascii_graphic() || *b == b' ')
}

fn verify_mpeg_ts_magic(path: &Path) -> Result<()> {
    use std::io::{Read, Seek};

    let mut file = std::fs::File::open(path)?;
    let mut offset = 0u64;
    for _ in 0..=MAX_ID3_TAGS {
        let mut buf = [0u8; 400];
        let mut read_total = 0usize;
        while read_total < buf.len() {
            let n = file.read(&mut buf[read_total..])?;
            if n == 0 {
                break;
            }
            read_total += n;
        }
        let slice = &buf[..read_total];
        if has_mpeg_ts_sync(slice) {
            return Ok(());
        }
        if offset == 0 && has_iso_bmff_ftyp(slice) {
            return Ok(());
        }
        let Some(tag_len) = parse_id3v2_tag_len(slice) else {
            break;
        };
        let Some(next_offset) = offset
            .checked_add(tag_len)
            .filter(|&off| off <= MAX_ID3_SKIP_BYTES)
        else {
            break;
        };
        file.seek(SeekFrom::Start(next_offset))?;
        offset = next_offset;
    }
    Err(MediaError::UnsupportedFormat(
        "File does not contain valid MPEG-TS sync bytes (0x47)".to_owned(),
    ))
}

fn parse_byte_ranges(header: &str, total_size: u64) -> Option<Vec<(u64, u64)>> {
    if total_size == 0 {
        return None;
    }
    let trimmed = header.trim();
    let spec = if trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("bytes=") {
        &trimmed[6..]
    } else {
        return None;
    };

    let mut ranges = Vec::new();
    for raw_part in spec.split(',') {
        let part = raw_part.trim();
        if part.is_empty() {
            return None;
        }
        let (start_str, end_str) = part.split_once('-')?;

        let range = if start_str.trim().is_empty() {
            let suffix: u64 = end_str.trim().parse().ok()?;
            if suffix == 0 {
                return None;
            }
            let start = total_size.saturating_sub(suffix);
            (start, total_size - 1)
        } else {
            let start: u64 = start_str.trim().parse().ok()?;
            if start >= total_size {
                return None;
            }
            let end = if end_str.trim().is_empty() {
                total_size - 1
            } else {
                let parsed_end: u64 = end_str.trim().parse().ok()?;
                if parsed_end < start {
                    return None;
                }
                parsed_end.min(total_size - 1)
            };
            (start, end)
        };
        ranges.push(range);
        if ranges.len() > MAX_MULTI_RANGES {
            return None;
        }
    }

    if ranges.is_empty() {
        None
    } else {
        Some(ranges)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::sync::OwnedSemaphorePermit;

    struct BlockingPermitReader {
        _permit: OwnedSemaphorePermit,
        payload_left: Option<Vec<u8>>,
        pos: u64,
        total_len: u64,
    }

    impl AsyncRead for BlockingPermitReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            if let Some(chunk) = self.payload_left.take() {
                let n = chunk.len().min(buf.remaining());
                buf.put_slice(&chunk[..n]);
                self.pos += n as u64;
                if n < chunk.len() {
                    self.payload_left = Some(chunk[n..].to_vec());
                }
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        }
    }

    impl AsyncSeek for BlockingPermitReader {
        fn start_seek(mut self: Pin<&mut Self>, position: SeekFrom) -> std::io::Result<()> {
            let next = match position {
                SeekFrom::Start(p) => p,
                SeekFrom::End(delta) => (self.total_len as i64 + delta).max(0) as u64,
                SeekFrom::Current(delta) => (self.pos as i64 + delta).max(0) as u64,
            };
            self.pos = next;
            Ok(())
        }

        fn poll_complete(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<u64>> {
            Poll::Ready(Ok(self.pos))
        }
    }

    #[tokio::test]
    async fn test_stream_file_range_client_disconnect_releases_reader_permits() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let permits = Arc::new(Semaphore::new(8));
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);

        let srv_permits = Arc::clone(&permits);
        let server_task = tokio::spawn(async move {
            for _ in 0..17 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut rx = shutdown_rx.clone();
                let p = Arc::clone(&srv_permits);
                tokio::spawn(async move {
                    let permit = p.acquire_owned().await.unwrap();
                    let mut req_buf = [0u8; 512];
                    let _ = stream.read(&mut req_buf).await;
                    let req = String::from_utf8_lossy(&req_buf);
                    let want_ok = req.contains("Range: bytes=0-3");
                    let mut reader = BlockingPermitReader {
                        _permit: permit,
                        payload_left: if want_ok {
                            Some(b"data".to_vec())
                        } else {
                            None
                        },
                        pos: 0,
                        total_len: 1024,
                    };
                    let _ = serve_seekable_response(
                        &mut stream,
                        &mut reader,
                        1024,
                        "video/mp4",
                        false,
                        Some(if want_ok {
                            "bytes=0-3"
                        } else {
                            "bytes=100-200"
                        }),
                        None,
                        false,
                        &mut rx,
                    )
                    .await;
                });
            }
        });

        for _ in 0..16 {
            let mut client = TcpStream::connect(addr).await.unwrap();
            client
                .write_all(
                    b"GET /torrent/t HTTP/1.1\r\nHost: localhost\r\nRange: bytes=100-200\r\n\r\n",
                )
                .await
                .unwrap();
            let mut hdr_buf = [0u8; 256];
            let _ = client.read(&mut hdr_buf).await.unwrap();
            drop(client);
        }

        tokio::time::timeout(Duration::from_secs(2), async {
            while permits.available_permits() < 8 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("disconnected range requests must release all 8 permits promptly");

        let mut ok_client = TcpStream::connect(addr).await.unwrap();
        ok_client
            .write_all(b"GET /torrent/t HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-3\r\n\r\n")
            .await
            .unwrap();
        let mut resp = Vec::new();
        ok_client.read_to_end(&mut resp).await.unwrap();
        let text = String::from_utf8_lossy(&resp);
        assert!(text.contains("HTTP/1.1 206 Partial Content"));
        assert!(text.ends_with("data"));

        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn test_stream_file_range_idle_timeout_cancels_stalled_reader() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let permits = Arc::new(Semaphore::new(1));
        let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let _client = TcpStream::connect(addr).await.unwrap();
        let (mut server_stream, _) = listener.accept().await.unwrap();
        let permit = Arc::clone(&permits).acquire_owned().await.unwrap();
        let mut reader = BlockingPermitReader {
            _permit: permit,
            payload_left: None,
            pos: 0,
            total_len: 1024,
        };

        let err = stream_file_range_with_idle_timeout(
            &mut server_stream,
            &mut reader,
            100,
            &mut shutdown_rx,
            Duration::from_millis(80),
        )
        .await
        .expect_err("stalled reader should hit idle timeout");
        drop(reader);

        assert!(matches!(
            err,
            MediaError::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::TimedOut
        ));
        assert_eq!(permits.available_permits(), 1);
    }

    #[test]
    fn test_match_allowed_origin_blocks_dev_origins_in_release_mode() {
        assert_eq!(
            match_allowed_origin_with_dev("http://localhost:1420", 48200, false),
            None
        );
        assert_eq!(
            match_allowed_origin_with_dev("http://127.0.0.1:1420", 48200, false),
            None
        );
        assert_eq!(
            match_allowed_origin_with_dev("http://localhost:4173", 48200, false),
            None
        );
        assert_eq!(
            match_allowed_origin_with_dev("http://127.0.0.1:4173", 48200, false),
            None
        );
        assert_eq!(
            match_allowed_origin_with_dev("tauri://localhost", 48200, false).as_deref(),
            Some("tauri://localhost")
        );
        assert_eq!(
            match_allowed_origin_with_dev("http://127.0.0.1:48200", 48200, false).as_deref(),
            Some("http://127.0.0.1:48200")
        );
        assert_eq!(
            match_allowed_origin_with_dev("http://localhost:1420", 48200, true).as_deref(),
            Some("http://localhost:1420")
        );
    }

    #[tokio::test]
    async fn test_accept_loop_survives_transient_and_backoff_errors_and_honors_shutdown() {
        use std::collections::VecDeque;

        struct MockAcceptSource {
            outcomes: VecDeque<std::io::Result<u64>>,
            emfile_notified: Option<tokio::sync::oneshot::Sender<()>>,
        }

        impl AcceptSource for MockAcceptSource {
            type Stream = u64;

            async fn accept(&mut self) -> std::io::Result<Self::Stream> {
                let next = self.outcomes.pop_front();
                if next.is_none() {
                    if let Some(tx) = self.emfile_notified.take() {
                        let _ = tx.send(());
                    }
                }
                match next {
                    Some(res) => res,
                    None => Err(std::io::Error::other("EMFILE")),
                }
            }
        }

        let registry = Arc::new(ServerRegistry::default());
        let conn_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (handled_tx, mut handled_rx) = tokio::sync::mpsc::unbounded_channel();

        let source = MockAcceptSource {
            outcomes: VecDeque::from([
                Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "reset",
                )),
                Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "aborted",
                )),
                Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "interrupted",
                )),
                Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "wouldblock",
                )),
                Ok(1),
                Err(std::io::Error::other("EMFILE")),
                Ok(2),
            ]),
            emfile_notified: None,
        };

        let loop_registry = Arc::clone(&registry);
        let loop_sem = Arc::clone(&conn_sem);
        let loop_handle = tokio::spawn(async move {
            run_accept_loop(
                source,
                move |item, _reg, _rx| {
                    let tx = handled_tx.clone();
                    async move {
                        let _ = tx.send(item);
                    }
                },
                loop_registry,
                loop_sem,
                shutdown_rx,
                Duration::from_millis(15),
            )
            .await;
        });

        let first = tokio::time::timeout(Duration::from_secs(1), handled_rx.recv())
            .await
            .expect("first item timed out")
            .unwrap();
        let second = tokio::time::timeout(Duration::from_secs(1), handled_rx.recv())
            .await
            .expect("second item after backoff timed out")
            .unwrap();
        assert_eq!(vec![first, second], vec![1, 2]);

        let _ = shutdown_tx.send(true);
        tokio::time::timeout(Duration::from_secs(1), loop_handle)
            .await
            .expect("accept loop must stop on shutdown")
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            while conn_sem.available_permits() < MAX_CONCURRENT_CONNECTIONS {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("permits must return");
        assert!(registry.active_conns.lock().unwrap().is_empty());

        // Long backoff on repeated resource exhaustion must cancel promptly on shutdown.
        let (emfile_tx, emfile_rx) = tokio::sync::oneshot::channel();
        let (shutdown2_tx, shutdown2_rx) = watch::channel(false);
        let stall_source = MockAcceptSource {
            outcomes: VecDeque::new(),
            emfile_notified: Some(emfile_tx),
        };
        let stall_handle = tokio::spawn(run_accept_loop(
            stall_source,
            |_, _, _| async {},
            Arc::new(ServerRegistry::default()),
            Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS)),
            shutdown2_rx,
            Duration::from_secs(10),
        ));
        emfile_rx.await.unwrap();
        let _ = shutdown2_tx.send(true);
        tokio::time::timeout(Duration::from_millis(250), stall_handle)
            .await
            .expect("shutdown must cancel active accept backoff promptly")
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_spawn_tracked_connection_never_leaks_active_conns_under_multithreaded_race() {
        let registry = Arc::new(ServerRegistry::default());
        let conn_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));

        for _ in 0..1_000 {
            let permit = Arc::clone(&conn_sem).acquire_owned().await.unwrap();
            spawn_tracked_connection(&registry, permit, async {});
        }

        tokio::time::timeout(Duration::from_secs(5), async {
            while conn_sem.available_permits() < MAX_CONCURRENT_CONNECTIONS {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("all permits must be released after tasks complete");

        assert!(registry.active_conns.lock().unwrap().is_empty());
    }

    #[test]
    fn test_verify_mpeg_ts_magic_accepts_ts_m2ts_id3_ts_and_fmp4_and_rejects_text() {
        fn make_ts_packets(count: usize) -> Vec<u8> {
            let mut out = vec![0u8; count * 188];
            for idx in 0..count {
                out[idx * 188] = 0x47;
            }
            out
        }

        fn make_m2ts_packets(count: usize) -> Vec<u8> {
            let mut out = vec![0u8; count * 192];
            for idx in 0..count {
                out[idx * 192 + 4] = 0x47;
            }
            out
        }

        fn make_id3_tag(body_len: usize, footer: bool) -> Vec<u8> {
            let mut out = Vec::with_capacity(10 + body_len + if footer { 10 } else { 0 });
            out.extend_from_slice(b"ID3");
            out.push(0x04);
            out.push(0x00);
            out.push(if footer { 0x10 } else { 0x00 });
            let size_u32 = body_len as u32;
            out.push(((size_u32 >> 21) & 0x7F) as u8);
            out.push(((size_u32 >> 14) & 0x7F) as u8);
            out.push(((size_u32 >> 7) & 0x7F) as u8);
            out.push((size_u32 & 0x7F) as u8);
            out.extend(std::iter::repeat_n(b'T', body_len));
            if footer {
                out.extend_from_slice(b"3DI");
                out.extend_from_slice(&[0x04, 0x00, 0x10, 0, 0, 0, 0]);
            }
            out
        }

        let dir = tempfile::tempdir().unwrap();

        let ts_path = dir.path().join("plain.ts");
        std::fs::write(&ts_path, make_ts_packets(2)).unwrap();
        verify_mpeg_ts_magic(&ts_path).expect("standard 188-byte TS must pass");

        let m2ts_path = dir.path().join("bluray.m2ts");
        std::fs::write(&m2ts_path, make_m2ts_packets(2)).unwrap();
        verify_mpeg_ts_magic(&m2ts_path).expect("192-byte M2TS must pass");

        let mut id3_ts = make_id3_tag(600, false);
        id3_ts.extend_from_slice(&make_ts_packets(2));
        let id3_ts_path = dir.path().join("id3.ts");
        std::fs::write(&id3_ts_path, id3_ts).unwrap();
        verify_mpeg_ts_magic(&id3_ts_path).expect("ID3v2-prefixed TS must pass");

        let mut id3_footer_ts = make_id3_tag(128, true);
        id3_footer_ts.extend_from_slice(&make_ts_packets(2));
        let id3_footer_path = dir.path().join("id3_footer.ts");
        std::fs::write(&id3_footer_path, id3_footer_ts).unwrap();
        verify_mpeg_ts_magic(&id3_footer_path).expect("ID3v2 with footer TS must pass");

        let mut stacked_id3_ts = make_id3_tag(40, false);
        stacked_id3_ts.extend_from_slice(&make_id3_tag(60, false));
        stacked_id3_ts.extend_from_slice(&make_ts_packets(2));
        let stacked_path = dir.path().join("stacked_id3.ts");
        std::fs::write(&stacked_path, stacked_id3_ts).unwrap();
        verify_mpeg_ts_magic(&stacked_path).expect("stacked ID3v2 TS must pass");

        let fmp4_bytes = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2avc1".to_vec();
        let fmp4_path = dir.path().join("legacy_fmp4.ts");
        std::fs::write(&fmp4_path, fmp4_bytes).unwrap();
        verify_mpeg_ts_magic(&fmp4_path).expect("legacy fMP4 saved as .ts must pass");

        let text_ts = dir.path().join("source.ts");
        std::fs::write(&text_ts, b"export const answer: number = 42;\n").unwrap();
        assert!(matches!(
            verify_mpeg_ts_magic(&text_ts),
            Err(MediaError::UnsupportedFormat(_))
        ));

        let bogus_ftyp = dir.path().join("bogus_ftyp.ts");
        std::fs::write(&bogus_ftyp, b"AAAAftypisom\x00\x00\x02\x00isom").unwrap();
        assert!(matches!(
            verify_mpeg_ts_magic(&bogus_ftyp),
            Err(MediaError::UnsupportedFormat(_))
        ));

        let mut id3_text = make_id3_tag(32, false);
        id3_text.extend_from_slice(b"not valid mpeg transport packets");
        let id3_text_path = dir.path().join("id3_text.ts");
        std::fs::write(&id3_text_path, id3_text).unwrap();
        assert!(matches!(
            verify_mpeg_ts_magic(&id3_text_path),
            Err(MediaError::UnsupportedFormat(_))
        ));

        let empty_ts = dir.path().join("empty.ts");
        std::fs::write(&empty_ts, b"").unwrap();
        assert!(matches!(
            verify_mpeg_ts_magic(&empty_ts),
            Err(MediaError::UnsupportedFormat(_))
        ));
    }

    #[test]
    fn test_bounded_lru_map_evicts_oldest_unused_and_retains_recently_accessed() {
        let mut map = BoundedLruMap::new(3);
        assert_eq!(map.insert("a".to_owned(), 1), None);
        assert_eq!(map.insert("b".to_owned(), 2), None);
        assert_eq!(map.insert("c".to_owned(), 3), None);
        assert_eq!(map.len(), 3);

        // Touch "a" so "b" becomes least recently used.
        assert_eq!(map.get_cloned("a"), Some(1));
        assert_eq!(map.insert("d".to_owned(), 4), Some("b".to_owned()));
        assert_eq!(map.len(), 3);
        assert!(!map.contains_key("b"));
        assert!(map.contains_key("a"));
        assert!(map.contains_key("c"));
        assert!(map.contains_key("d"));
    }

    #[test]
    fn test_parse_connection_keep_alive_rules() {
        assert!(parse_connection_keep_alive("HTTP/1.1", &[], false, false));
        assert!(!parse_connection_keep_alive(
            "HTTP/1.1",
            &["close".to_owned()],
            false,
            false
        ));
        assert!(!parse_connection_keep_alive(
            "HTTP/1.1",
            &["keep-alive, close".to_owned()],
            false,
            false
        ));
        assert!(!parse_connection_keep_alive("HTTP/1.1", &[], true, false));
        assert!(!parse_connection_keep_alive("HTTP/1.1", &[], false, true));
        assert!(!parse_connection_keep_alive("HTTP/1.0", &[], false, false));
        assert!(parse_connection_keep_alive(
            "HTTP/1.0",
            &["Keep-Alive".to_owned()],
            false,
            false
        ));
    }

    #[tokio::test]
    async fn test_handle_connection_keep_alive_idle_timeout_and_max_requests() {
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let addr = listener.local_addr().unwrap();
        let registry = Arc::new(ServerRegistry::default());
        *registry.port.write().unwrap() = addr.port();
        let sub_tok = "subtok".to_owned();
        registry.subtitles.write().unwrap().insert(
            sub_tok.clone(),
            "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHi\n".to_owned(),
        );
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);

        // 1. Idle timeout closes cleanly without sending 408.
        let reg1 = Arc::clone(&registry);
        let rx1 = shutdown_rx.clone();
        let l1 = Arc::clone(&listener);
        let srv1 = tokio::spawn(async move {
            let (stream, _) = l1.accept().await.unwrap();
            handle_connection_with_limits(stream, reg1, rx1, Duration::from_millis(60), 10)
                .await
                .unwrap();
        });
        let mut client1 = TcpStream::connect(addr).await.unwrap();
        let req = format!("GET /subtitles/{sub_tok}.vtt HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        client1.write_all(req.as_bytes()).await.unwrap();
        let mut first = Vec::new();
        let mut tmp = [0u8; 512];
        while !String::from_utf8_lossy(&first)
            .contains("\r\n\r\nWEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHi\n")
        {
            let n = tokio::time::timeout(Duration::from_secs(2), client1.read(&mut tmp))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0);
            first.extend_from_slice(&tmp[..n]);
        }
        let first_str = String::from_utf8_lossy(&first);
        assert!(first_str.contains("Connection: keep-alive"));
        let mut rest = Vec::new();
        client1.read_to_end(&mut rest).await.unwrap();
        assert!(
            rest.is_empty(),
            "idle keep-alive should close without 408: {rest:?}"
        );
        srv1.await.unwrap();

        // 2. Max requests caps connection and emits Connection: close on final request.
        let reg2 = Arc::clone(&registry);
        let rx2 = shutdown_rx.clone();
        let l2 = Arc::clone(&listener);
        let srv2 = tokio::spawn(async move {
            let (stream, _) = l2.accept().await.unwrap();
            handle_connection_with_limits(stream, reg2, rx2, Duration::from_secs(5), 2)
                .await
                .unwrap();
        });
        let mut client2 = TcpStream::connect(addr).await.unwrap();
        let req2 = format!(
            "GET /subtitles/{sub_tok}.vtt HTTP/1.1\r\nHost: {addr}\r\n\r\nGET /subtitles/{sub_tok}.vtt HTTP/1.1\r\nHost: {addr}\r\n\r\n"
        );
        client2.write_all(req2.as_bytes()).await.unwrap();
        let mut all = Vec::new();
        client2.read_to_end(&mut all).await.unwrap();
        let all_str = String::from_utf8_lossy(&all);
        assert_eq!(all_str.matches("HTTP/1.1 200 OK").count(), 2);
        assert_eq!(all_str.matches("Connection: keep-alive").count(), 1);
        assert_eq!(all_str.matches("Connection: close").count(), 1);
        srv2.await.unwrap();
    }
}
