use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, DhtSessionConfig, ManagedTorrent, Session, SessionOptions,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, OnceCell};
use url::{form_urlencoded, Url};
use uuid::Uuid;

use crate::error::{MediaError, Result};
use crate::ffmpeg::{
    container_requires_remux, filename_suggests_audio_remux, probe_media_with_hint, AudioTrackInfo,
    EmbeddedSubtitleInfo,
};
use crate::server::{mime_for_media_path, LocalMediaServer};

const METADATA_TIMEOUT: Duration = Duration::from_secs(45);
const STALE_SESSION_AGE: Duration = Duration::from_secs(6 * 60 * 60);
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
    start_lock: tokio::sync::Mutex<()>,
    cancel_tx: watch::Sender<u64>,
    shutting_down: AtomicBool,
    active: Mutex<HashMap<String, ActiveMagnetEntry>>,
}

impl Drop for MagnetStreamer {
    fn drop(&mut self) {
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
            start_lock: tokio::sync::Mutex::new(()),
            cancel_tx,
            shutting_down: AtomicBool::new(false),
            active: Mutex::new(HashMap::new()),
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

    async fn ensure_session(&self) -> Result<&Arc<Session>> {
        self.session
            .get_or_try_init(|| async {
                let session_dir = self.session_dir.clone();
                tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                    let root = std::env::temp_dir().join("streambert-rs-p2p");
                    let _ = std::fs::create_dir_all(&root);
                    cleanup_stale_p2p_dirs(&root, &session_dir);
                    std::fs::create_dir_all(&session_dir)?;
                    Ok(())
                })
                .await
                .map_err(|err| {
                    MediaError::Network(format!("P2P session setup task failed: {err}"))
                })??;
                let opts = default_p2p_session_options();
                Session::new_with_opts(self.session_dir.clone(), opts)
                    .await
                    .map_err(|err| {
                        tracing::error!(error = %err, "Failed to initialize P2P magnet session");
                        MediaError::Network(err.to_string())
                    })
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
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(MediaError::Network(
                "Magnet streamer is shutting down".to_owned(),
            ));
        }
        let enriched = enrich_magnet_uri(magnet_uri)?;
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

        let files = handle
            .with_metadata(|meta| {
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
            })
            .map_err(|err| MediaError::Parse(err.to_string()))?;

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

fn cleanup_stale_p2p_dirs(root: &Path, current_dir: &Path) {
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
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if now.duration_since(modified).unwrap_or_default() >= STALE_SESSION_AGE {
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

/// Validates a magnet URI and appends [`DEFAULT_PUBLIC_TRACKERS`] without duplicating trackers.
pub fn enrich_magnet_uri(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if !trimmed.to_ascii_lowercase().starts_with("magnet:?") {
        return Err(MediaError::InvalidUrl(
            "URI must start with magnet:?".to_owned(),
        ));
    }

    let parsed = Url::parse(trimmed).map_err(|err| MediaError::InvalidUrl(err.to_string()))?;
    let mut has_xt = false;
    let mut existing_trackers = HashSet::new();

    for (k, v) in parsed.query_pairs() {
        if k == "xt" && v.to_ascii_lowercase().starts_with("urn:btih:") {
            has_xt = true;
        } else if k == "tr" {
            existing_trackers.insert(v.trim().to_owned());
        }
    }

    if !has_xt {
        return Err(MediaError::InvalidUrl(
            "magnet URI is missing xt=urn:btih info hash".to_owned(),
        ));
    }

    let (base, fragment) = match trimmed.split_once('#') {
        Some((b, f)) => (b.trim_end_matches('&'), Some(f)),
        None => (trimmed.trim_end_matches('&'), None),
    };
    let mut out = base.to_owned();
    for tracker in DEFAULT_PUBLIC_TRACKERS {
        if existing_trackers.contains(*tracker) {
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
