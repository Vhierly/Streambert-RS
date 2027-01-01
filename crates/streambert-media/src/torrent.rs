use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, DhtSessionConfig, ManagedTorrent, Session, SessionOptions,
};
use serde::{Deserialize, Serialize};
use streambert_core::url_guard::{validate_http_url, validate_tracker_url, UrlPolicy};
use tokio::sync::{watch, Notify, OnceCell};
use url::{form_urlencoded, Url};
use uuid::Uuid;

use crate::error::{MediaError, Result};
use crate::ffmpeg::{
    container_requires_remux, filename_suggests_audio_remux, probe_media_with_hint, AudioTrackInfo,
    EmbeddedSubtitleInfo,
};
use crate::server::{mime_for_media_path, LocalMediaServer};
use crate::stremio::is_valid_info_hash;

const METADATA_TIMEOUT: Duration = Duration::from_secs(45);
const STALE_SESSION_AGE: Duration = Duration::from_secs(6 * 60 * 60);
const SESSION_LOCK_FILE: &str = ".session.lock";
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mkv", "webm", "mov", "m4v", "avi", "ts", "m2ts"];

/// Reliable public fallback trackers appended when a magnet URI lacks trackers.
/// Encrypted `https://` trackers are listed first, followed by `udp://` fallbacks.
pub const DEFAULT_PUBLIC_TRACKERS: &[&str] = &[
    "https://tracker.tamersunion.org:443/announce",
    "https://tracker.gbitt.info:443/announce",
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.tracker.cl:1337/announce",
    "udp://tracker.openbittorrent.com:6969/announce",
];

/// Transparent privacy notice explaining that BitTorrent traffic bypasses Rust HTTP DoH.
pub const P2P_DOH_PRIVACY_NOTE: &str = "BitTorrent P2P peer connections, DHT lookups, and UDP/tracker announces cannot be routed through Rust HTTP DNS-over-HTTPS (DoH) and expose your public IP address to the swarm.";

/// Returns the user-facing privacy notice describing P2P DoH scope limitations.
pub fn p2p_privacy_notice() -> &'static str {
    P2P_DOH_PRIVACY_NOTE
}

/// Builds privacy-hardened `librqbit` [`SessionOptions`] without sacrificing tracker/DHT connectivity.
///
/// Disables inbound listening/UPnP (`listen: None`), disables LAN multicast Local Service Discovery
/// (`disable_local_service_discovery: true`), disables persistent session/DHT state, and caps peers.
pub fn default_p2p_session_options() -> SessionOptions {
    SessionOptions {
        dht: Some(DhtSessionConfig {
            persistence: None,
            ..Default::default()
        }),
        persistence: None,
        fastresume: false,
        listen: None,
        disable_local_service_discovery: true,
        peer_limit: Some(64),
        ..Default::default()
    }
}

/// Returned metadata when a magnet stream has resolved and is ready to play over loopback HTTP.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MagnetStreamInfo {
    pub token: String,
    pub torrent_id: usize,
    pub stream_url: String,
    pub remux_url: Option<String>,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub duration_secs: f64,
    pub needs_audio_remux: bool,
    pub needs_video_transcode: bool,
    pub audio_tracks: Vec<AudioTrackInfo>,
    pub embedded_subs: Vec<EmbeddedSubtitleInfo>,
    pub peers: u32,
    pub download_speed_bps: u64,
    pub downloaded_bytes: u64,
    pub progress_pct: f64,
}

/// Live swarm progress snapshot for an active magnet playback session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MagnetStreamStatus {
    pub token: String,
    pub file_name: String,
    pub peers: u32,
    pub download_speed_bps: u64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub progress_pct: f64,
    pub state: String,
}

#[derive(Clone)]
struct ActiveMagnetEntry {
    torrent_id: usize,
    file_id: usize,
    file_name: String,
    size_bytes: u64,
    handle: Arc<ManagedTorrent>,
}

/// Manages a lazy `librqbit` BitTorrent session and exposes video files over [`LocalMediaServer`].
pub struct MagnetStreamer {
    session: OnceCell<Arc<Session>>,
    session_dir: PathBuf,
    session_lock: Mutex<Option<File>>,
    start_lock: tokio::sync::Mutex<()>,
    cancel_tx: watch::Sender<u64>,
    shutting_down: AtomicBool,
    start_in_progress: AtomicBool,
    start_in_progress_notify: Notify,
    active: Mutex<HashMap<String, ActiveMagnetEntry>>,
}

struct StartInProgressGuard<'a> {
    streamer: &'a MagnetStreamer,
}

impl Drop for StartInProgressGuard<'_> {
    fn drop(&mut self) {
        self.streamer
            .start_in_progress
            .store(false, Ordering::Release);
        self.streamer.start_in_progress_notify.notify_waiters();
    }
}

impl Drop for MagnetStreamer {
    fn drop(&mut self) {
        release_session_lock(&self.session_lock);
        let _ = std::fs::remove_dir_all(&self.session_dir);
    }
}

impl Default for MagnetStreamer {
    fn default() -> Self {
        Self::new()
    }
}

impl MagnetStreamer {
    /// Creates an idle [`MagnetStreamer`] whose `librqbit` session initializes on first P2P play.
    pub fn new() -> Self {
        let root = std::env::temp_dir().join("streambert-rs-p2p");
        let session_dir = root.join(format!("session-{}", Uuid::new_v4().simple()));
        let (cancel_tx, _) = watch::channel(0u64);
        Self {
            session: OnceCell::new(),
            session_dir,
            session_lock: Mutex::new(None),
            start_lock: tokio::sync::Mutex::new(()),
            cancel_tx,
            shutting_down: AtomicBool::new(false),
            start_in_progress: AtomicBool::new(false),
            start_in_progress_notify: Notify::new(),
            active: Mutex::new(HashMap::new()),
        }
    }

    /// Waits until an in-flight [`start_stream`](Self::start_stream) call has begun.
    pub async fn wait_for_start_in_progress(&self) {
        loop {
            let notified = self.start_in_progress_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.start_in_progress.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }

    fn bump_cancel_gen(&self) -> u64 {
        let mut next = 0u64;
        self.cancel_tx.send_modify(|gen_val| {
            *gen_val = gen_val.wrapping_add(1);
            next = *gen_val;
        });
        next
    }

    fn is_cancelled(&self, expected_gen: u64) -> bool {
        self.shutting_down.load(Ordering::SeqCst) || *self.cancel_tx.borrow() != expected_gen
    }

    async fn acquire_session_lock(&self) -> Result<File> {
        let session_dir = self.session_dir.clone();
        tokio::task::spawn_blocking(move || -> std::io::Result<File> {
            let root = std::env::temp_dir().join("streambert-rs-p2p");
            let _ = std::fs::create_dir_all(&root);
            cleanup_stale_p2p_dirs(&root, &session_dir);
            std::fs::create_dir_all(&session_dir)?;
            acquire_session_dir_lock(&session_dir)
        })
        .await
        .map_err(|err| MediaError::Network(format!("P2P session setup task failed: {err}")))?
        .map_err(MediaError::from)
    }

    async fn initialize_session_with<Fut>(&self, init: Fut) -> Result<Arc<Session>>
    where
        Fut: std::future::Future<Output = Result<Arc<Session>>>,
    {
        let session_lock = self.acquire_session_lock().await?;
        let session = init.await?;
        *self.session_lock.lock().unwrap_or_else(|e| e.into_inner()) = Some(session_lock);
        Ok(session)
    }

    async fn ensure_session(&self) -> Result<&Arc<Session>> {
        self.session
            .get_or_try_init(|| async {
                let session_dir = self.session_dir.clone();
                self.initialize_session_with(async move {
                    let opts = default_p2p_session_options();
                    Session::new_with_opts(session_dir, opts)
                        .await
                        .map_err(|err| {
                            tracing::error!(error = %err, "Failed to initialize P2P magnet session");
                            MediaError::Network(err.to_string())
                        })
                })
                .await
            })
            .await
    }

    /// Resolves a magnet URI, selects its main video file, and registers `/torrent/{token}`.
    pub async fn start_stream(
        &self,
        magnet_uri: &str,
        preferred_file_idx: Option<usize>,
        server: &LocalMediaServer,
    ) -> Result<MagnetStreamInfo> {
        self.start_stream_with_filter(magnet_uri, preferred_file_idx, server, |_| true)
            .await
    }

    /// Resolves a magnet URI after applying `UrlPolicy::PublicOnly` and `allow_url` filtering.
    pub async fn start_stream_with_filter<F>(
        &self,
        magnet_uri: &str,
        preferred_file_idx: Option<usize>,
        server: &LocalMediaServer,
        allow_url: F,
    ) -> Result<MagnetStreamInfo>
    where
        F: FnMut(&str) -> bool,
    {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(MediaError::Network(
                "Magnet streamer is shutting down".to_owned(),
            ));
        }
        let _start_guard = StartInProgressGuard { streamer: self };
        self.start_in_progress.store(true, Ordering::Release);
        self.start_in_progress_notify.notify_waiters();
        let enriched = enrich_magnet_uri_with_filter(magnet_uri, allow_url)?;
        let req_gen = self.bump_cancel_gen();
        let _op_guard = self.start_lock.lock().await;
        if self.is_cancelled(req_gen) {
            return Err(MediaError::Network("Magnet stream cancelled".to_owned()));
        }
        self.stop_all_locked(Some(server)).await;

        let mut cancel_rx = self.cancel_tx.subscribe();
        let session = tokio::select! {
            _ = wait_for_generation_change(&mut cancel_rx, req_gen) => {
                return Err(MediaError::Network("Magnet stream cancelled".to_owned()));
            }
            res = self.ensure_session() => Arc::clone(res?),
        };
        if self.is_cancelled(req_gen) {
            return Err(MediaError::Network("Magnet stream cancelled".to_owned()));
        }

        let add_resp = tokio::select! {
            _ = wait_for_generation_change(&mut cancel_rx, req_gen) => {
                return Err(MediaError::Network("Magnet stream cancelled".to_owned()));
            }
            res = session.add_torrent(
                AddTorrent::from_url(enriched),
                Some(AddTorrentOptions {
                    overwrite: true,
                    ..Default::default()
                }),
            ) => res.map_err(|err| {
                tracing::warn!(error = %err, "Failed to add magnet torrent to P2P session");
                MediaError::Network(err.to_string())
            })?,
        };

        let handle = add_resp.into_handle().ok_or_else(|| {
            MediaError::InvalidAddon("magnet returned no torrent handle".to_owned())
        })?;
        let torrent_id = handle.id();

        let init_res = tokio::select! {
            _ = wait_for_generation_change(&mut cancel_rx, req_gen) => {
                let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                return Err(MediaError::Network("Magnet stream cancelled".to_owned()));
            }
            res = tokio::time::timeout(METADATA_TIMEOUT, handle.wait_until_initialized()) => res,
        };
        match init_res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::warn!(
                    torrent_id = torrent_id,
                    error = %err,
                    "Magnet torrent initialization failed"
                );
                let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                return Err(MediaError::Network(err.to_string()));
            }
            Err(_) => {
                tracing::warn!(
                    torrent_id = torrent_id,
                    "Timed out waiting for P2P peers and magnet metadata (45s)"
                );
                let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                return Err(MediaError::Network(
                    "Timed out waiting for P2P peers and magnet metadata (45s).".to_owned(),
                ));
            }
        }

        let files = match handle.with_metadata(|meta| {
            meta.file_infos
                .iter()
                .enumerate()
                .map(|(id, fi)| {
                    (
                        id,
                        fi.relative_filename.to_string_lossy().into_owned(),
                        fi.len,
                    )
                })
                .collect::<Vec<_>>()
        }) {
            Ok(files) => files,
            Err(err) => {
                tracing::warn!(
                    torrent_id = torrent_id,
                    error = %err,
                    "Failed to read magnet torrent metadata"
                );
                let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                return Err(MediaError::Parse(err.to_string()));
            }
        };

        let Some((file_id, file_name, size_bytes)) = select_video_file(&files, preferred_file_idx)
        else {
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
            return Err(MediaError::UnsupportedFormat(
                "Torrent contains no supported playable video file".to_owned(),
            ));
        };

        let mut only = HashSet::new();
        only.insert(file_id);
        if let Err(err) = session.update_only_files(&handle, &only).await {
            tracing::warn!(
                torrent_id = torrent_id,
                file_id = file_id,
                error = %err,
                "Failed to isolate selected torrent video file"
            );
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
            return Err(MediaError::Network(format!(
                "Failed to isolate selected torrent video file: {err}"
            )));
        }

        let mime_type = mime_for_media_path(Path::new(&file_name))
            .unwrap_or("video/x-matroska")
            .to_owned();
        let reg = server.register_torrent_stream(
            Arc::clone(&handle),
            file_id,
            file_name.clone(),
            mime_type.clone(),
            size_bytes,
        );

        let is_mkv = file_name.to_ascii_lowercase().ends_with(".mkv");
        let probe = if let Some(ffmpeg_bin) = server.ffmpeg_bin() {
            tokio::select! {
                _ = wait_for_generation_change(&mut cancel_rx, req_gen) => {
                    server.unregister_torrent_stream(&reg.token);
                    let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                    return Err(MediaError::Network("Magnet stream cancelled".to_owned()));
                }
                res = probe_media_with_hint(&ffmpeg_bin, &reg.url, is_mkv) => res,
            }
        } else {
            Default::default()
        };
        if self.is_cancelled(req_gen) {
            tracing::debug!(torrent_id = torrent_id, "Magnet stream startup cancelled");
            server.unregister_torrent_stream(&reg.token);
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
            return Err(MediaError::Network("Magnet stream cancelled".to_owned()));
        }
        if !probe.video_codec.is_empty() {
            server.set_token_video_codec(&reg.token, &probe.video_codec);
        }
        if !probe.audio_tracks.is_empty() {
            server.set_token_audio_tracks(&reg.token, &probe.audio_tracks);
        }
        let needs_audio_remux = probe.needs_audio_remux
            || probe.audio_tracks.len() > 1
            || container_requires_remux(&file_name)
            || (probe.audio_tracks.is_empty() && filename_suggests_audio_remux(&file_name));

        let stats_snap = read_stats_snapshot(&handle, file_id, size_bytes);
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                reg.token.clone(),
                ActiveMagnetEntry {
                    torrent_id,
                    file_id,
                    file_name: file_name.clone(),
                    size_bytes,
                    handle,
                },
            );

        Ok(MagnetStreamInfo {
            token: reg.token,
            torrent_id,
            stream_url: reg.url,
            remux_url: reg.remux_url,
            file_name,
            mime_type,
            size_bytes,
            duration_secs: probe.duration_secs,
            needs_audio_remux,
            needs_video_transcode: probe.needs_video_transcode,
            audio_tracks: probe.audio_tracks,
            embedded_subs: probe.embedded_subs,
            peers: stats_snap.0,
            download_speed_bps: stats_snap.1,
            downloaded_bytes: stats_snap.2,
            progress_pct: stats_snap.3,
        })
    }

    /// Reads live peer count, download speed, and progress for an active magnet stream.
    pub fn get_status(&self, token: &str) -> Result<MagnetStreamStatus> {
        let entry = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(token)
            .cloned()
            .ok_or_else(|| MediaError::NotFound(format!("magnet stream not found: {token}")))?;

        let (peers, download_speed_bps, downloaded_bytes, progress_pct, state) =
            read_stats_snapshot(&entry.handle, entry.file_id, entry.size_bytes);

        Ok(MagnetStreamStatus {
            token: token.to_owned(),
            file_name: entry.file_name,
            peers,
            download_speed_bps,
            downloaded_bytes,
            total_bytes: entry.size_bytes,
            progress_pct,
            state,
        })
    }

    /// Stops an active magnet stream, unregisters its HTTP token, and removes temporary P2P data.
    pub async fn stop_stream(&self, token: &str, server: Option<&LocalMediaServer>) -> Result<()> {
        let _op_guard = self.start_lock.lock().await;
        if let Some(srv) = server {
            srv.unregister_torrent_stream(token);
        }
        let removed = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);

        if let Some(entry) = removed {
            if let Some(session) = self.session.get() {
                let _ = session
                    .delete(TorrentIdOrHash::Id(entry.torrent_id), true)
                    .await;
            }
        }
        Ok(())
    }

    /// Stops all currently tracked magnet streams to reclaim disk space and bandwidth.
    pub async fn stop_all(&self, server: Option<&LocalMediaServer>) {
        self.bump_cancel_gen();
        let _op_guard = self.start_lock.lock().await;
        self.stop_all_locked(server).await;
    }

    /// Stops all active magnet streams, halts the `librqbit` session, and removes temp P2P storage.
    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.bump_cancel_gen();
        let _op_guard = self.start_lock.lock().await;
        self.stop_all_locked(None).await;
        if let Some(session) = self.session.get() {
            session.stop().await;
        }
        release_session_lock(&self.session_lock);
        let _ = std::fs::remove_dir_all(&self.session_dir);
    }

    async fn stop_all_locked(&self, server: Option<&LocalMediaServer>) {
        let entries: Vec<(String, ActiveMagnetEntry)> = {
            let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().collect()
        };
        for (token, entry) in entries {
            if let Some(srv) = server {
                srv.unregister_torrent_stream(&token);
            }
            if let Some(session) = self.session.get() {
                let _ = session
                    .delete(TorrentIdOrHash::Id(entry.torrent_id), true)
                    .await;
            }
        }
    }
}

async fn wait_for_generation_change(rx: &mut watch::Receiver<u64>, expected_gen: u64) {
    if *rx.borrow_and_update() != expected_gen {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow_and_update() != expected_gen {
            return;
        }
    }
}

fn release_session_lock(slot: &Mutex<Option<File>>) {
    slot.lock().unwrap_or_else(|e| e.into_inner()).take();
}

fn acquire_session_dir_lock(dir: &Path) -> std::io::Result<File> {
    let lock_path = dir.join(SESSION_LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "P2P session directory is locked by another instance",
        )),
        Err(std::fs::TryLockError::Error(err)) => Err(err),
    }
}

fn cleanup_stale_p2p_dirs(root: &Path, current_dir: &Path) {
    cleanup_stale_p2p_dirs_older_than(root, current_dir, STALE_SESSION_AGE);
}

fn cleanup_stale_p2p_dirs_older_than(root: &Path, current_dir: &Path, stale_after: Duration) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if path == current_dir {
            continue;
        }
        let is_session_dir = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("session-"));
        if !is_session_dir {
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        let lock_path = path.join(SESSION_LOCK_FILE);
        if lock_path.is_file() {
            let Ok(lock_file) = OpenOptions::new().read(true).write(true).open(&lock_path) else {
                continue;
            };
            if lock_file.try_lock().is_err() {
                continue;
            }
            let stale = std::fs::metadata(&lock_path)
                .and_then(|meta| meta.modified())
                .ok()
                .is_some_and(|modified| {
                    now.duration_since(modified).unwrap_or_default() >= stale_after
                });
            drop(lock_file);
            if stale {
                let _ = std::fs::remove_dir_all(&path);
            }
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if now.duration_since(modified).unwrap_or_default() >= stale_after {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
        }
    }
}

fn read_stats_snapshot(
    handle: &ManagedTorrent,
    file_id: usize,
    file_len: u64,
) -> (u32, u64, u64, f64, String) {
    let stats = handle.stats();
    let peers = stats
        .live
        .as_ref()
        .map(|l| l.snapshot.peer_stats.live)
        .unwrap_or(0);
    let speed = stats
        .live
        .as_ref()
        .map(|l| l.download_speed.as_bytes())
        .unwrap_or(0);
    let downloaded = stats
        .file_progress
        .get(file_id)
        .copied()
        .unwrap_or_else(|| {
            if file_len > 0 {
                stats.progress_bytes.min(file_len)
            } else {
                stats.progress_bytes
            }
        });
    let pct = if file_len > 0 {
        ((downloaded as f64 / file_len as f64) * 100.0).min(100.0)
    } else {
        0.0
    };
    (peers, speed, downloaded, pct, stats.state.to_string())
}

/// Extracts deduplicated public-policy-valid tracker (`tr`), web-seed (`ws`), and source (`xs`/`as`) URLs from a magnet URI.
pub fn extract_magnet_network_urls(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.chars().any(char::is_control)
        || !trimmed.to_ascii_lowercase().starts_with("magnet:?")
    {
        return Vec::new();
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return Vec::new();
    };
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for (k, v) in parsed.query_pairs() {
        let key_lower = k.trim().to_ascii_lowercase();
        let val = v.trim();
        let is_valid = if is_indexed_param(&key_lower, "tr") {
            validate_tracker_url(val, UrlPolicy::PublicOnly).is_ok()
        } else if is_indexed_param(&key_lower, "ws")
            || is_indexed_param(&key_lower, "xs")
            || is_indexed_param(&key_lower, "as")
        {
            validate_http_url(val, false, UrlPolicy::PublicOnly).is_ok()
        } else {
            false
        };
        if is_valid && seen.insert(val.to_owned()) {
            urls.push(val.to_owned());
        }
    }
    urls
}

/// Validates and rebuilds a magnet URI, stripping unsafe or disallowed `tr`/`ws`/`xs`/`as` and peer (`x.pe`) params.
pub fn sanitize_magnet_uri(raw: &str) -> Result<String> {
    sanitize_magnet_uri_with_filter(raw, |_| true)
}

/// Validates and rebuilds a magnet URI, keeping only public `tr`/`ws`/`xs`/`as` URLs permitted by `allow_url`.
pub fn sanitize_magnet_uri_with_filter<F>(raw: &str, allow_url: F) -> Result<String>
where
    F: FnMut(&str) -> bool,
{
    let (sanitized, _) = sanitize_magnet_components(raw, allow_url)?;
    Ok(sanitized)
}

/// Validates a magnet URI, strips unsafe params, and appends [`DEFAULT_PUBLIC_TRACKERS`] without duplicating trackers.
pub fn enrich_magnet_uri(raw: &str) -> Result<String> {
    enrich_magnet_uri_with_filter(raw, |_| true)
}

/// Validates a magnet URI, strips unsafe/filtered params, and appends allowed [`DEFAULT_PUBLIC_TRACKERS`].
pub fn enrich_magnet_uri_with_filter<F>(raw: &str, mut allow_url: F) -> Result<String>
where
    F: FnMut(&str) -> bool,
{
    let (base_with_maybe_frag, existing_trackers) =
        sanitize_magnet_components(raw, &mut allow_url)?;
    let (base, fragment) = match base_with_maybe_frag.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (base_with_maybe_frag.as_str(), None),
    };

    let mut out = base.to_owned();
    for tracker in DEFAULT_PUBLIC_TRACKERS {
        let canonical = validate_tracker_url(tracker, UrlPolicy::PublicOnly)
            .ok()
            .map(|u| u.to_string());
        if existing_trackers.contains(*tracker)
            || canonical
                .as_deref()
                .is_some_and(|c| existing_trackers.contains(c))
        {
            continue;
        }
        if !allow_url(tracker) {
            continue;
        }
        let encoded: String = form_urlencoded::byte_serialize(tracker.as_bytes()).collect();
        out.push_str("&tr=");
        out.push_str(&encoded);
    }
    if let Some(frag) = fragment {
        out.push('#');
        out.push_str(frag);
    }

    Ok(out)
}

fn sanitize_magnet_components<F>(raw: &str, mut allow_url: F) -> Result<(String, HashSet<String>)>
where
    F: FnMut(&str) -> bool,
{
    let trimmed = raw.trim();
    if trimmed.chars().any(char::is_control) {
        return Err(MediaError::InvalidUrl(
            "magnet URI must not contain control characters".to_owned(),
        ));
    }
    if !trimmed.to_ascii_lowercase().starts_with("magnet:?") {
        return Err(MediaError::InvalidUrl(
            "URI must start with magnet:?".to_owned(),
        ));
    }

    let parsed = Url::parse(trimmed).map_err(|err| MediaError::InvalidUrl(err.to_string()))?;

    let mut xt_params: Vec<String> = Vec::new();
    let mut meta_params: Vec<(&'static str, String)> = Vec::new();
    let mut tracker_params: Vec<String> = Vec::new();
    let mut http_source_params: Vec<(&'static str, String)> = Vec::new();
    let mut existing_trackers: HashSet<String> = HashSet::new();
    let mut seen_http_sources: HashSet<(&'static str, String)> = HashSet::new();
    let mut has_btih = false;

    for (k, v) in parsed.query_pairs() {
        let key_lower = k.trim().to_ascii_lowercase();
        let val = v.trim();
        if val.is_empty() || val.chars().any(char::is_control) {
            continue;
        }

        if is_indexed_param(&key_lower, "xt") {
            if let Some(rest) = strip_prefix_ignore_ascii_case(val, "urn:btih:") {
                let hash = rest.trim();
                if is_valid_info_hash(hash) {
                    has_btih = true;
                    xt_params.push(format!("urn:btih:{hash}"));
                }
            } else if val.to_ascii_lowercase().starts_with("urn:")
                && !val
                    .chars()
                    .any(|c| c.is_whitespace() || c == '&' || c == '#' || c == '=')
            {
                xt_params.push(val.to_owned());
            }
        } else if is_indexed_param(&key_lower, "tr") {
            if let Ok(validated) = validate_tracker_url(val, UrlPolicy::PublicOnly) {
                let canonical = validated.to_string();
                if allow_url(val)
                    && existing_trackers.insert(val.to_owned())
                    && (canonical == val || existing_trackers.insert(canonical))
                {
                    tracker_params.push(val.to_owned());
                }
            }
        } else if let Some(param_name) = match_http_magnet_param(&key_lower) {
            if let Ok(validated) = validate_http_url(val, false, UrlPolicy::PublicOnly) {
                let canonical = validated.to_string();
                if allow_url(val) && seen_http_sources.insert((param_name, canonical)) {
                    http_source_params.push((param_name, val.to_owned()));
                }
            }
        } else if let Some(meta_name) = match_meta_magnet_param(&key_lower) {
            meta_params.push((meta_name, val.to_owned()));
        }
    }

    if !has_btih {
        return Err(MediaError::InvalidUrl(
            "magnet URI is missing xt=urn:btih info hash".to_owned(),
        ));
    }

    let mut out = String::from("magnet:?");
    let mut first = true;
    for xt in xt_params {
        if !first {
            out.push('&');
        }
        first = false;
        out.push_str("xt=");
        out.push_str(&xt);
    }
    for (k, v) in meta_params {
        out.push('&');
        out.push_str(k);
        out.push('=');
        let encoded: String = form_urlencoded::byte_serialize(v.as_bytes()).collect();
        out.push_str(&encoded);
    }
    for tr in tracker_params {
        out.push('&');
        out.push_str("tr=");
        let encoded: String = form_urlencoded::byte_serialize(tr.as_bytes()).collect();
        out.push_str(&encoded);
    }
    for (k, v) in http_source_params {
        out.push('&');
        out.push_str(k);
        out.push('=');
        let encoded: String = form_urlencoded::byte_serialize(v.as_bytes()).collect();
        out.push_str(&encoded);
    }

    if let Some(frag) = parsed
        .fragment()
        .filter(|f| !f.chars().any(char::is_control))
    {
        out.push('#');
        out.push_str(frag);
    }

    Ok((out, existing_trackers))
}

fn is_indexed_param(key_lower: &str, base: &str) -> bool {
    key_lower == base
        || key_lower
            .strip_prefix(base)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|idx| !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit()))
}

fn match_http_magnet_param(key_lower: &str) -> Option<&'static str> {
    if is_indexed_param(key_lower, "ws") {
        Some("ws")
    } else if is_indexed_param(key_lower, "xs") {
        Some("xs")
    } else if is_indexed_param(key_lower, "as") {
        Some("as")
    } else {
        None
    }
}

fn match_meta_magnet_param(key_lower: &str) -> Option<&'static str> {
    match key_lower {
        "dn" => Some("dn"),
        "xl" => Some("xl"),
        "so" => Some("so"),
        "kt" => Some("kt"),
        _ => None,
    }
}

fn strip_prefix_ignore_ascii_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    input
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &input[prefix.len()..])
}

/// Selects the best playable video file index `(file_id, file_name, len)` inside a torrent.
pub fn select_video_file(
    files: &[(usize, String, u64)],
    preferred_idx: Option<usize>,
) -> Option<(usize, String, u64)> {
    if let Some(pref) = preferred_idx {
        if let Some(found) = files
            .iter()
            .find(|(idx, name, _)| *idx == pref && is_video_name(name))
        {
            return Some(found.clone());
        }
    }

    let non_sample = files
        .iter()
        .filter(|(_, name, _)| is_video_name(name) && !is_sample_name(name))
        .max_by_key(|(_, _, len)| *len)
        .cloned();
    if non_sample.is_some() {
        return non_sample;
    }

    files
        .iter()
        .filter(|(_, name, _)| is_video_name(name))
        .max_by_key(|(_, _, len)| *len)
        .cloned()
}

fn is_video_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|ext| VIDEO_EXTENSIONS.contains(&ext.as_str()))
}

fn is_sample_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("sample") || lower.contains("trailer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_stale_p2p_dirs_preserves_locked_session_and_reclaims_stale_unlocked_session() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let current = root.join("session-current");
        std::fs::create_dir_all(&current).unwrap();

        let live = root.join("session-live");
        std::fs::create_dir_all(&live).unwrap();
        let live_data = live.join("piece.bin");
        std::fs::write(&live_data, b"live").unwrap();
        let live_lock_path = live.join(SESSION_LOCK_FILE);
        let live_lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&live_lock_path)
            .unwrap();
        live_lock.try_lock().unwrap();

        let stale = root.join("session-stale");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("piece.bin"), b"stale").unwrap();
        let stale_lock_path = stale.join(SESSION_LOCK_FILE);
        let stale_lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&stale_lock_path)
            .unwrap();
        drop(stale_lock);

        cleanup_stale_p2p_dirs_older_than(root, &current, Duration::ZERO);

        assert!(live.exists(), "locked live session dir must be preserved");
        assert!(
            live_data.exists(),
            "live session data must not be removed by another instance"
        );
        assert!(
            !stale.exists(),
            "unlocked stale session dir must be reclaimed"
        );
        drop(live_lock);
    }

    #[tokio::test]
    async fn cancelled_session_initialization_releases_session_dir_lock() {
        let streamer = MagnetStreamer::new();
        {
            let (started_tx, started_rx) = tokio::sync::oneshot::channel();
            let init = streamer.initialize_session_with(async move {
                let _ = started_tx.send(());
                std::future::pending::<Result<Arc<Session>>>().await
            });
            tokio::pin!(init);
            tokio::select! {
                _ = &mut init => panic!("pending session initialization must not complete"),
                started = started_rx => started.expect("lock acquisition should start initialization"),
            }
        }

        let held = streamer
            .session_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(
            held.is_none(),
            "cancelled initialization must not retain the session directory lock"
        );
        drop(held);
        acquire_session_dir_lock(&streamer.session_dir)
            .expect("session directory lock must be acquirable after cancelled initialization");
    }
}
