use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use streambert_core::url_guard::UrlPolicy;
use tokio::sync::{watch, Mutex};
use url::Url;

use super::fetcher::{fetch_bytes_with_retry, FetchOutcome};
use super::playlist::{HlsByteRange, HlsInitMap, HlsSegment};
use super::{
    check_signal_nonblocking, MAX_HLS_INIT_MAP_CACHE_BYTES, MAX_HLS_INIT_MAP_CACHE_ENTRIES,
};
use crate::error::{DownloadError, Result};
use crate::http_dl::ControlSignal;
use crate::throttle::BandwidthLimiter;

type InitMapKey = (Url, Option<HlsByteRange>);

pub(super) struct InitMapCacheState {
    entries: VecDeque<(InitMapKey, Arc<Vec<u8>>)>,
    pub(super) total_bytes: usize,
    in_flight: HashMap<InitMapKey, Arc<Mutex<()>>>,
}

impl InitMapCacheState {
    pub(super) fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
            in_flight: HashMap::new(),
        }
    }

    pub(super) fn get_lru(&mut self, key: &InitMapKey) -> Option<Arc<Vec<u8>>> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let item = self.entries.remove(pos)?;
        let bytes = Arc::clone(&item.1);
        self.entries.push_back(item);
        Some(bytes)
    }

    pub(super) fn insert_bounded(
        &mut self,
        key: InitMapKey,
        bytes: Arc<Vec<u8>>,
        max_entries: usize,
        max_bytes: usize,
    ) {
        let len = bytes.len();
        if len > max_bytes || max_entries == 0 {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            if let Some((_, old)) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
            }
        }
        while self.entries.len() >= max_entries || self.total_bytes.saturating_add(len) > max_bytes
        {
            if let Some((_, evicted)) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            } else {
                break;
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.entries.push_back((key, bytes));
    }
}

pub(super) struct InitMapCache {
    state: Mutex<InitMapCacheState>,
    max_entries: usize,
    max_bytes: usize,
}

impl InitMapCache {
    pub(super) fn new() -> Self {
        Self::with_limits(MAX_HLS_INIT_MAP_CACHE_ENTRIES, MAX_HLS_INIT_MAP_CACHE_BYTES)
    }

    pub(super) fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(InitMapCacheState::new()),
            max_entries,
            max_bytes,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn get_or_fetch(
        &self,
        http: &reqwest::Client,
        init_map: &HlsInitMap,
        referer: Option<&str>,
        remaining_quota: Option<u64>,
        signal_rx: &mut watch::Receiver<ControlSignal>,
        url_policy: UrlPolicy,
        rate_limiter: Option<&BandwidthLimiter>,
    ) -> Result<FetchOutcome<Arc<Vec<u8>>>> {
        let key = (init_map.url.clone(), init_map.byte_range);

        let key_lock = {
            let mut state = self.state.lock().await;
            if let Some(cached) = state.get_lru(&key) {
                return check_cached_init_quota(cached, remaining_quota).map(FetchOutcome::Data);
            }
            state
                .in_flight
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };

        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            return Ok(FetchOutcome::Signal(sig));
        }

        let _guard = loop {
            tokio::select! {
                biased;
                res = signal_rx.changed() => {
                    if let Some(sig) = check_signal_nonblocking(signal_rx) {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    if res.is_err() {
                        break key_lock.lock().await;
                    }
                }
                guard = key_lock.lock() => break guard,
            }
        };

        {
            let mut state = self.state.lock().await;
            if let Some(cached) = state.get_lru(&key) {
                return check_cached_init_quota(cached, remaining_quota).map(FetchOutcome::Data);
            }
        }

        let fetch_res = fetch_bytes_with_retry(
            http,
            &init_map.url,
            referer,
            init_map.byte_range,
            remaining_quota,
            signal_rx,
            url_policy,
            rate_limiter,
        )
        .await;

        let mut state = self.state.lock().await;
        state.in_flight.remove(&key);
        match fetch_res {
            Ok(FetchOutcome::Data(bytes)) => {
                let arc_bytes = Arc::new(bytes);
                state.insert_bounded(
                    key,
                    Arc::clone(&arc_bytes),
                    self.max_entries,
                    self.max_bytes,
                );
                Ok(FetchOutcome::Data(arc_bytes))
            }
            Ok(FetchOutcome::Signal(sig)) => Ok(FetchOutcome::Signal(sig)),
            Err(err) => Err(err),
        }
    }
}

pub(super) fn check_cached_init_quota(
    bytes: Arc<Vec<u8>>,
    remaining_quota: Option<u64>,
) -> Result<Arc<Vec<u8>>> {
    if let Some(avail) = remaining_quota {
        let len = bytes.len() as u64;
        if len > avail {
            return Err(DownloadError::QuotaExceeded {
                required_bytes: len,
                available_bytes: avail,
            });
        }
    }
    Ok(bytes)
}

pub(super) fn segment_needs_init_map(segments: &[HlsSegment], idx: usize) -> bool {
    let seg = &segments[idx];
    let prev_map = idx
        .checked_sub(1)
        .and_then(|prev| segments.get(prev))
        .and_then(|s| s.init_map.as_ref());
    match (&seg.init_map, prev_map) {
        (Some(curr), Some(prev)) => curr != prev || seg.discontinuity_before,
        (Some(_), None) => true,
        (None, _) => false,
    }
}
