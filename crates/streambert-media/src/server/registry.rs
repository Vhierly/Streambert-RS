use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use librqbit::ManagedTorrent;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::AbortHandle;

use super::{
    MAX_FFMPEG_PROCESSES, MAX_REGISTERED_MEDIA_FILES, MAX_REGISTERED_SUBTITLES,
    MAX_REGISTERED_TORRENT_STREAMS, MAX_REGISTERED_VIDEO_CODECS,
};
use crate::ffmpeg::{AudioTrackInfo, EmbeddedSubtitleInfo};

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
pub(super) struct RegisteredTorrentStream {
    pub(super) handle: Arc<ManagedTorrent>,
    pub(super) file_id: usize,
    pub(super) file_name: String,
    pub(super) mime_type: String,
    pub(super) size_bytes: u64,
}

pub(super) struct BoundedLruMap<V> {
    max_entries: usize,
    next_seq: u64,
    entries: HashMap<String, (u64, V)>,
    order: VecDeque<(u64, String)>,
}

impl<V> BoundedLruMap<V> {
    pub(super) fn new(max_entries: usize) -> Self {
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

    pub(super) fn insert(&mut self, key: String, value: V) -> Option<String> {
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

    pub(super) fn get_cloned(&mut self, key: &str) -> Option<V>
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

    pub(super) fn peek_cloned(&self, key: &str) -> Option<V>
    where
        V: Clone,
    {
        self.entries.get(key).map(|(_, v)| v.clone())
    }

    pub(super) fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(super) fn remove(&mut self, key: &str) -> Option<V> {
        self.entries.remove(key).map(|(_, v)| v)
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

pub(super) struct FfmpegPermit {
    _permit: OwnedSemaphorePermit,
    notify: Arc<Notify>,
}

impl Drop for FfmpegPermit {
    fn drop(&mut self) {
        self.notify.notify_waiters();
    }
}

pub(super) struct ServerRegistry {
    pub(super) port: RwLock<u16>,
    pub(super) media_files: RwLock<BoundedLruMap<PathBuf>>,
    pub(super) subtitles: RwLock<BoundedLruMap<String>>,
    pub(super) torrent_streams: RwLock<BoundedLruMap<RegisteredTorrentStream>>,
    pub(super) video_codecs: RwLock<BoundedLruMap<String>>,
    pub(super) audio_tracks: RwLock<BoundedLruMap<Vec<AudioTrackInfo>>>,
    pub(super) ffmpeg_bin: RwLock<Option<PathBuf>>,
    pub(super) ffmpeg_sem: Arc<Semaphore>,
    pub(super) ffmpeg_permits_notify: Arc<Notify>,
    pub(super) next_conn_id: AtomicU64,
    pub(super) active_conns: Mutex<HashMap<u64, AbortHandle>>,
    pub(super) active_conns_notify: Arc<Notify>,
}

impl Default for ServerRegistry {
    fn default() -> Self {
        Self {
            port: RwLock::new(0),
            media_files: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_MEDIA_FILES)),
            subtitles: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_SUBTITLES)),
            torrent_streams: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_TORRENT_STREAMS)),
            video_codecs: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_VIDEO_CODECS)),
            audio_tracks: RwLock::new(BoundedLruMap::new(MAX_REGISTERED_VIDEO_CODECS)),
            ffmpeg_bin: RwLock::new(None),
            ffmpeg_sem: Arc::new(Semaphore::new(MAX_FFMPEG_PROCESSES)),
            ffmpeg_permits_notify: Arc::new(Notify::new()),
            next_conn_id: AtomicU64::new(1),
            active_conns: Mutex::new(HashMap::new()),
            active_conns_notify: Arc::new(Notify::new()),
        }
    }
}

impl ServerRegistry {
    pub(super) async fn acquire_ffmpeg_permit(&self, timeout: Duration) -> Option<FfmpegPermit> {
        let permit = tokio::time::timeout(timeout, Arc::clone(&self.ffmpeg_sem).acquire_owned())
            .await
            .ok()?
            .ok()?;
        self.ffmpeg_permits_notify.notify_waiters();
        Some(FfmpegPermit {
            _permit: permit,
            notify: Arc::clone(&self.ffmpeg_permits_notify),
        })
    }
}

pub(super) fn resolve_ffmpeg_input_for_token(
    registry: &ServerRegistry,
    token: &str,
) -> Option<String> {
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

pub(super) fn resolve_source_url_for_token(
    registry: &ServerRegistry,
    token: &str,
) -> Option<String> {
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
