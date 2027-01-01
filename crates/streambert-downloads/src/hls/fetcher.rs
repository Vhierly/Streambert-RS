use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{CONTENT_RANGE, RANGE, REFERER};
use reqwest::StatusCode;
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use tokio::sync::watch;
use url::Url;

use super::init_map::InitMapCache;
use super::playlist::{HlsByteRange, HlsSegment};
use super::{
    check_signal_nonblocking, QuotaPool, QuotaReservation, MAX_HLS_ATTEMPTS,
    MAX_HLS_FULL_FALLBACK_BYTES, MAX_HLS_PLAYLIST_BYTES, MAX_HLS_SEGMENT_BYTES,
};
use crate::error::{DownloadError, Result};
use crate::http_dl::{parse_content_range, ControlSignal};
use crate::throttle::BandwidthLimiter;

pub(super) struct PrefetchedSegment {
    pub(super) init_bytes: Option<Arc<Vec<u8>>>,
    pub(super) segment_bytes: Vec<u8>,
    pub(super) reservations: Vec<QuotaReservation>,
}

pub(super) struct PrefetchTaskOutput {
    pub(super) idx: usize,
    pub(super) outcome: Result<FetchOutcome<PrefetchedSegment>>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn fetch_segment_with_init(
    http: &reqwest::Client,
    seg: &HlsSegment,
    need_init_map: bool,
    referer: Option<&str>,
    quota: Option<&Arc<QuotaPool>>,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
    init_cache: &InitMapCache,
    rate_limiter: Option<&BandwidthLimiter>,
) -> Result<FetchOutcome<PrefetchedSegment>> {
    let mut reservations = Vec::new();
    let init_bytes = if need_init_map {
        if let Some(init_map) = &seg.init_map {
            match init_cache
                .get_or_fetch(
                    http,
                    init_map,
                    referer,
                    quota,
                    signal_rx,
                    url_policy,
                    rate_limiter,
                )
                .await?
            {
                FetchOutcome::Data((bytes, reservation)) => {
                    reservations.push(reservation);
                    Some(bytes)
                }
                FetchOutcome::Signal(sig) => return Ok(FetchOutcome::Signal(sig)),
            }
        } else {
            None
        }
    } else {
        None
    };

    let (segment_bytes, segment_reservation) = match fetch_bytes_with_retry(
        http,
        &seg.url,
        referer,
        seg.byte_range,
        quota,
        signal_rx,
        url_policy,
        rate_limiter,
    )
    .await?
    {
        FetchOutcome::Data(fetched) => fetched,
        FetchOutcome::Signal(sig) => return Ok(FetchOutcome::Signal(sig)),
    };
    reservations.push(segment_reservation);

    Ok(FetchOutcome::Data(PrefetchedSegment {
        init_bytes,
        segment_bytes,
        reservations,
    }))
}

pub(super) enum FetchOutcome<T> {
    Data(T),
    Signal(ControlSignal),
}

pub(super) async fn fetch_text_with_retry(
    http: &reqwest::Client,
    url: &Url,
    referer: Option<&str>,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
) -> Result<FetchOutcome<(Url, String)>> {
    validate_http_url(url.as_str(), false, url_policy)?;
    let host = url.host_str().unwrap_or("unknown").to_owned();
    'attempts: for attempt in 0..MAX_HLS_ATTEMPTS {
        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            return Ok(FetchOutcome::Signal(sig));
        }

        let mut req = http.get(url.as_str());
        if let Some(ref_url) = referer {
            req = req.header(REFERER, ref_url);
        }

        let resp_res = tokio::select! {
            _ = signal_rx.changed() => {
                if let Some(sig) = check_signal_nonblocking(signal_rx) {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            res = req.send() => res,
        };

        let mut resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                    tracing::warn!(
                        host = %host,
                        attempt = attempt + 1,
                        error = %e,
                        "HLS playlist fetch failed; retrying"
                    );
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                tracing::warn!(
                    host = %host,
                    attempt = attempt + 1,
                    error = %e,
                    "HLS playlist fetch failed permanently"
                );
                return Err(DownloadError::from_reqwest(&e));
            }
        };

        validate_http_url(resp.url().as_str(), false, url_policy)?;
        let status = resp.status();
        if !status.is_success() {
            let retryable = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if retryable && attempt + 1 < MAX_HLS_ATTEMPTS {
                tracing::warn!(
                    host = %host,
                    status = status.as_u16(),
                    attempt = attempt + 1,
                    "HLS playlist returned retryable status; retrying"
                );
                if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            tracing::warn!(
                host = %host,
                status = status.as_u16(),
                "HLS playlist returned non-success HTTP status"
            );
            return Err(DownloadError::Http(format!("HTTP {status} for {url}")));
        }

        let expected_len = resp.content_length();
        if let Some(cl) = expected_len {
            if cl > MAX_HLS_PLAYLIST_BYTES as u64 {
                return Err(DownloadError::Http(format!(
                    "HLS playlist exceeds maximum size ({cl} bytes > {MAX_HLS_PLAYLIST_BYTES}) for {url}"
                )));
            }
        }

        let final_url = resp.url().clone();
        let capacity = expected_len
            .and_then(|cl| usize::try_from(cl).ok())
            .unwrap_or(0)
            .min(MAX_HLS_PLAYLIST_BYTES);
        let mut buf = Vec::with_capacity(capacity);

        loop {
            let chunk_res = tokio::select! {
                _ = signal_rx.changed() => {
                    if let Some(sig) = check_signal_nonblocking(signal_rx) {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                res = resp.chunk() => res,
            };

            match chunk_res {
                Ok(Some(chunk)) => {
                    if buf.len().saturating_add(chunk.len()) > MAX_HLS_PLAYLIST_BYTES {
                        return Err(DownloadError::Http(format!(
                            "HLS playlist exceeds maximum size ({MAX_HLS_PLAYLIST_BYTES} bytes) for {url}"
                        )));
                    }
                    buf.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) => {
                    if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                        tracing::warn!(
                            host = %host,
                            attempt = attempt + 1,
                            error = %e,
                            "HLS playlist stream interrupted; retrying"
                        );
                        if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                            return Ok(FetchOutcome::Signal(sig));
                        }
                        continue 'attempts;
                    }
                    return Err(DownloadError::from_reqwest(&e));
                }
            }
        }

        if let Some(expected) = expected_len {
            if (buf.len() as u64) != expected {
                if attempt + 1 < MAX_HLS_ATTEMPTS {
                    tracing::warn!(
                        host = %host,
                        attempt = attempt + 1,
                        received = buf.len(),
                        expected = expected,
                        "HLS playlist truncated; retrying"
                    );
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                return Err(DownloadError::Http(format!(
                    "HLS playlist truncated: received {} of {expected} bytes for {url}",
                    buf.len()
                )));
            }
        }

        let text = String::from_utf8(buf)
            .unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned());
        return Ok(FetchOutcome::Data((final_url, text)));
    }

    Err(DownloadError::Http(format!(
        "failed to fetch HLS playlist {url}"
    )))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn fetch_bytes_with_retry(
    http: &reqwest::Client,
    url: &Url,
    referer: Option<&str>,
    byte_range: Option<HlsByteRange>,
    quota: Option<&Arc<QuotaPool>>,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
    rate_limiter: Option<&BandwidthLimiter>,
) -> Result<FetchOutcome<(Vec<u8>, QuotaReservation)>> {
    validate_http_url(url.as_str(), false, url_policy)?;
    let mut range_reservation = None;
    if let Some(br) = byte_range {
        if br.length == 0 {
            return Ok(FetchOutcome::Data((
                Vec::new(),
                QuotaReservation::new(quota),
            )));
        }
        if br.length > MAX_HLS_SEGMENT_BYTES as u64 || br.offset.checked_add(br.length).is_none() {
            return Err(DownloadError::Http(format!(
                "HLS byte-range {br:?} exceeds maximum segment limit for {url}"
            )));
        }
        let mut reservation = QuotaReservation::new(quota);
        reservation.reserve(br.length)?;
        range_reservation = Some(reservation);
    }

    let host = url.host_str().unwrap_or("unknown").to_owned();
    'attempts: for attempt in 0..MAX_HLS_ATTEMPTS {
        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            return Ok(FetchOutcome::Signal(sig));
        }

        let mut req = http.get(url.as_str());
        if let Some(ref_url) = referer {
            req = req.header(REFERER, ref_url);
        }
        if let Some(br) = byte_range {
            let end = br.offset + br.length - 1;
            req = req.header(RANGE, format!("bytes={}-{end}", br.offset));
        }

        let resp_res = tokio::select! {
            _ = signal_rx.changed() => {
                if let Some(sig) = check_signal_nonblocking(signal_rx) {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            res = req.send() => res,
        };

        let mut resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                    tracing::warn!(
                        host = %host,
                        attempt = attempt + 1,
                        error = %e,
                        "HLS segment request failed; retrying"
                    );
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                return Err(DownloadError::from_reqwest(&e));
            }
        };

        validate_http_url(resp.url().as_str(), false, url_policy)?;
        let status = resp.status();
        if !status.is_success() {
            let retryable = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if retryable && attempt + 1 < MAX_HLS_ATTEMPTS {
                tracing::warn!(
                    host = %host,
                    status = status.as_u16(),
                    attempt = attempt + 1,
                    "HLS segment returned retryable status; retrying"
                );
                if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            return Err(DownloadError::Http(format!("HTTP {status} for {url}")));
        }

        let resp_content_length = resp.content_length();
        let content_range = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range);

        match byte_range {
            Some(br) if status == StatusCode::PARTIAL_CONTENT => {
                let cr = content_range.ok_or_else(|| {
                    DownloadError::Http(format!(
                        "HLS byte-range 206 missing or invalid Content-Range header for {url}"
                    ))
                })?;
                if cr.start != Some(br.offset) {
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range Content-Range start {:?} does not match requested offset {} for {url}",
                        cr.start, br.offset
                    )));
                }
                let Some(end) = cr.end else {
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range Content-Range missing end offset for {url}"
                    )));
                };
                let cr_len = end.saturating_sub(br.offset).saturating_add(1);
                if cr_len != br.length {
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range Content-Range length {cr_len} does not match requested {} for {url}",
                        br.length
                    )));
                }
                if let Some(cl) = resp_content_length {
                    if cl > br.length {
                        return Err(DownloadError::Http(format!(
                            "HLS byte-range 206 Content-Length {cl} exceeds requested {} bytes for {url}",
                            br.length
                        )));
                    }
                    if cl < br.length {
                        if attempt + 1 < MAX_HLS_ATTEMPTS {
                            tracing::warn!(
                                host = %host,
                                attempt = attempt + 1,
                                content_length = cl,
                                expected = br.length,
                                "HLS byte-range 206 Content-Length shorter than requested; retrying"
                            );
                            if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await
                            {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        return Err(DownloadError::Http(format!(
                            "HLS byte-range 206 truncated: expected {} bytes, got {cl} for {url}",
                            br.length
                        )));
                    }
                }

                let cap = usize::try_from(br.length)
                    .unwrap_or(0)
                    .min(MAX_HLS_SEGMENT_BYTES);
                let mut buf = Vec::with_capacity(cap);
                loop {
                    let chunk_res = tokio::select! {
                        _ = signal_rx.changed() => {
                            if let Some(sig) = check_signal_nonblocking(signal_rx) {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        res = resp.chunk() => res,
                    };

                    match chunk_res {
                        Ok(Some(chunk)) => {
                            if (buf.len() as u64).saturating_add(chunk.len() as u64) > br.length {
                                return Err(DownloadError::Http(format!(
                                    "HLS byte-range 206 exceeded requested {} bytes for {url}",
                                    br.length
                                )));
                            }
                            buf.extend_from_slice(&chunk);
                            if let Some(limiter) = rate_limiter {
                                if let Some(sig) =
                                    limiter.acquire(chunk.len() as u64, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                                tracing::warn!(
                                    host = %host,
                                    attempt = attempt + 1,
                                    error = %e,
                                    "HLS byte-range 206 stream interrupted; retrying"
                                );
                                if let Some(sig) =
                                    wait_backoff_or_signal(attempt + 1, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                                continue 'attempts;
                            }
                            return Err(DownloadError::from_reqwest(&e));
                        }
                    }
                }

                if (buf.len() as u64) != br.length {
                    if attempt + 1 < MAX_HLS_ATTEMPTS {
                        tracing::warn!(
                            host = %host,
                            attempt = attempt + 1,
                            received = buf.len(),
                            expected = br.length,
                            "HLS byte-range 206 response truncated; retrying"
                        );
                        if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                            return Ok(FetchOutcome::Signal(sig));
                        }
                        continue;
                    }
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range 206 truncated: expected {} bytes, got {} for {url}",
                        br.length,
                        buf.len()
                    )));
                }
                return Ok(FetchOutcome::Data((
                    buf,
                    range_reservation
                        .take()
                        .expect("byte-range reservation is held for successful fetch"),
                )));
            }
            Some(br) if status == StatusCode::OK => {
                let range_end = br.offset + br.length;
                if range_end > MAX_HLS_FULL_FALLBACK_BYTES {
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range {br:?} exceeds bounded 200 OK fallback limit ({MAX_HLS_FULL_FALLBACK_BYTES} bytes) for {url}"
                    )));
                }
                if resp_content_length.is_some_and(|cl| cl < range_end) {
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range {br:?} out of bounds for {url}"
                    )));
                }

                let cap = usize::try_from(br.length)
                    .unwrap_or(0)
                    .min(MAX_HLS_SEGMENT_BYTES);
                let mut buf = Vec::with_capacity(cap);
                let mut stream_pos = 0u64;

                loop {
                    let chunk_res = tokio::select! {
                        _ = signal_rx.changed() => {
                            if let Some(sig) = check_signal_nonblocking(signal_rx) {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        res = resp.chunk() => res,
                    };

                    match chunk_res {
                        Ok(Some(chunk)) => {
                            let chunk_end = stream_pos.saturating_add(chunk.len() as u64);
                            let overlap_start = br.offset.max(stream_pos);
                            let overlap_end = range_end.min(chunk_end);
                            if overlap_start < overlap_end {
                                let s = (overlap_start - stream_pos) as usize;
                                let e = (overlap_end - stream_pos) as usize;
                                buf.extend_from_slice(&chunk[s..e]);
                            }
                            stream_pos = chunk_end;
                            if let Some(limiter) = rate_limiter {
                                if let Some(sig) =
                                    limiter.acquire(chunk.len() as u64, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                            }
                            if stream_pos >= range_end {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                                if let Some(sig) =
                                    wait_backoff_or_signal(attempt + 1, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                                continue 'attempts;
                            }
                            return Err(DownloadError::from_reqwest(&e));
                        }
                    }
                }

                if (buf.len() as u64) != br.length {
                    if resp_content_length.is_some_and(|cl| cl >= range_end)
                        && attempt + 1 < MAX_HLS_ATTEMPTS
                    {
                        if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                            return Ok(FetchOutcome::Signal(sig));
                        }
                        continue;
                    }
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range {br:?} out of bounds for {url}"
                    )));
                }
                return Ok(FetchOutcome::Data((
                    buf,
                    range_reservation
                        .take()
                        .expect("byte-range reservation is held for successful fetch"),
                )));
            }
            Some(_) => {
                return Err(DownloadError::Http(format!(
                    "unexpected HTTP {status} for byte-range {url}"
                )));
            }
            None => {
                let mut reservation = QuotaReservation::new(quota);
                if let Some(cl) = resp_content_length {
                    if cl > MAX_HLS_SEGMENT_BYTES as u64 {
                        return Err(DownloadError::Http(format!(
                            "HLS segment exceeds maximum size ({cl} bytes > {MAX_HLS_SEGMENT_BYTES}) for {url}"
                        )));
                    }
                    reservation.reserve(cl)?;
                }

                let cap = resp_content_length
                    .and_then(|cl| usize::try_from(cl).ok())
                    .unwrap_or(0)
                    .min(MAX_HLS_SEGMENT_BYTES);
                let mut buf = Vec::with_capacity(cap);
                let mut reserved_len = resp_content_length.unwrap_or(0);

                loop {
                    let chunk_res = tokio::select! {
                        _ = signal_rx.changed() => {
                            if let Some(sig) = check_signal_nonblocking(signal_rx) {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        res = resp.chunk() => res,
                    };

                    match chunk_res {
                        Ok(Some(chunk)) => {
                            let next_len = buf.len().saturating_add(chunk.len());
                            if next_len > MAX_HLS_SEGMENT_BYTES {
                                return Err(DownloadError::Http(format!(
                                    "HLS segment exceeds maximum size ({MAX_HLS_SEGMENT_BYTES} bytes) for {url}"
                                )));
                            }
                            if (next_len as u64) > reserved_len {
                                reservation.reserve((next_len as u64) - reserved_len)?;
                                reserved_len = next_len as u64;
                            }
                            buf.extend_from_slice(&chunk);
                            if let Some(limiter) = rate_limiter {
                                if let Some(sig) =
                                    limiter.acquire(chunk.len() as u64, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                                tracing::warn!(
                                    host = %host,
                                    attempt = attempt + 1,
                                    error = %e,
                                    "HLS segment stream interrupted; retrying"
                                );
                                if let Some(sig) =
                                    wait_backoff_or_signal(attempt + 1, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                                continue 'attempts;
                            }
                            return Err(DownloadError::from_reqwest(&e));
                        }
                    }
                }

                if let Some(expected) = resp_content_length {
                    if (buf.len() as u64) != expected {
                        if attempt + 1 < MAX_HLS_ATTEMPTS {
                            tracing::warn!(
                                host = %host,
                                attempt = attempt + 1,
                                received = buf.len(),
                                expected = expected,
                                "HLS segment truncated at EOF; retrying"
                            );
                            if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await
                            {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        return Err(DownloadError::Http(format!(
                            "HLS segment truncated: received {} of {expected} bytes for {url}",
                            buf.len()
                        )));
                    }
                }
                return Ok(FetchOutcome::Data((buf, reservation)));
            }
        }
    }

    Err(DownloadError::Http(format!(
        "failed to fetch HLS segment {url}"
    )))
}

pub(super) async fn wait_backoff_or_signal(
    attempt: usize,
    signal_rx: &mut watch::Receiver<ControlSignal>,
) -> Option<ControlSignal> {
    let delay = Duration::from_millis(250 * (attempt as u64));
    tokio::select! {
        _ = signal_rx.changed() => check_signal_nonblocking(signal_rx),
        _ = tokio::time::sleep(delay) => None,
    }
}
