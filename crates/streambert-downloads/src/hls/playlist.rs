use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use url::Url;

use crate::error::{DownloadError, Result};

/// Byte range (`offset..offset + length`) within an HLS resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HlsByteRange {
    pub offset: u64,
    pub length: u64,
}

/// Initialization segment metadata from `#EXT-X-MAP`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsInitMap {
    pub url: Url,
    pub byte_range: Option<HlsByteRange>,
}

/// Parsed HLS media segment with optional byte-range, init map, and discontinuity marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsSegment {
    pub url: Url,
    pub byte_range: Option<HlsByteRange>,
    pub init_map: Option<HlsInitMap>,
    pub discontinuity_before: bool,
}

/// Parses an HLS master playlist and returns the highest-bandwidth variant URL.
pub fn parse_master_playlist(base_url: &Url, content: &str) -> Option<Url> {
    parse_master_playlist_with_policy(base_url, content, UrlPolicy::AllowLoopbackForTests)
}

/// Parses an HLS master playlist and returns the highest-bandwidth variant URL allowed by `policy`.
pub fn parse_master_playlist_with_policy(
    base_url: &Url,
    content: &str,
    policy: UrlPolicy,
) -> Option<Url> {
    let Ok(stripped) = strip_bom_and_validate_m3u_header(content) else {
        return None;
    };
    let mut best_bw: u64 = 0;
    let mut best_url: Option<Url> = None;
    let mut pending_bw: Option<u64> = None;

    for raw_line in stripped.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending_bw = extract_bandwidth(attrs).or(Some(1));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(bw) = pending_bw.take() {
            if let Ok(resolved) = resolve_http_url_with_policy(base_url, line, policy) {
                if bw >= best_bw || best_url.is_none() {
                    best_bw = bw;
                    best_url = Some(resolved);
                }
            }
        }
    }

    best_url
}

/// Parses an HLS media playlist into ordered segment URLs, rejecting encrypted streams.
pub fn parse_media_playlist(base_url: &Url, content: &str) -> Result<Vec<Url>> {
    Ok(parse_media_playlist_segments(base_url, content)?
        .into_iter()
        .map(|s| s.url)
        .collect())
}

/// Parses an HLS media playlist into segments with `#EXT-X-MAP`, `#EXT-X-BYTERANGE`, and `#EXT-X-DISCONTINUITY`.
pub fn parse_media_playlist_segments(base_url: &Url, content: &str) -> Result<Vec<HlsSegment>> {
    parse_media_playlist_segments_with_policy(base_url, content, UrlPolicy::AllowLoopbackForTests)
}

/// Parses an HLS media playlist into segments while enforcing [`UrlPolicy`] on every URL.
pub fn parse_media_playlist_segments_with_policy(
    base_url: &Url,
    content: &str,
    policy: UrlPolicy,
) -> Result<Vec<HlsSegment>> {
    let stripped = strip_bom_and_validate_m3u_header(content)?;
    let mut segments = Vec::new();
    let mut current_map: Option<HlsInitMap> = None;
    let mut pending_byterange: Option<(u64, Option<u64>)> = None;
    let mut last_byterange_end: Option<(Url, u64)> = None;
    let mut pending_discontinuity = false;

    for raw_line in stripped.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(key_attrs) = line.strip_prefix("#EXT-X-KEY:") {
            if let Some(key_uri) = extract_attr(key_attrs, "URI") {
                if !key_uri.trim().is_empty() {
                    let _ = resolve_http_url_with_policy(base_url, &key_uri, policy)?;
                }
            }
            let method = extract_attr(key_attrs, "METHOD").unwrap_or_default();
            if !method.eq_ignore_ascii_case("NONE") {
                return Err(DownloadError::UnsupportedProtocol(
                    "encrypted HLS streams are not supported for offline download".to_owned(),
                ));
            }
            continue;
        }
        if let Some(map_attrs) = line.strip_prefix("#EXT-X-MAP:") {
            let raw_uri = extract_attr(map_attrs, "URI").ok_or_else(|| {
                DownloadError::Http("HLS #EXT-X-MAP tag missing URI attribute".to_owned())
            })?;
            let map_url = resolve_http_url_with_policy(base_url, &raw_uri, policy)?;
            let map_range = match extract_attr(map_attrs, "BYTERANGE") {
                Some(raw_range) => {
                    let (len, maybe_offset) = parse_byterange_spec(&raw_range)?;
                    let offset = maybe_offset.unwrap_or(0);
                    Some(HlsByteRange {
                        offset,
                        length: len,
                    })
                }
                None => None,
            };
            current_map = Some(HlsInitMap {
                url: map_url,
                byte_range: map_range,
            });
            continue;
        }
        if let Some(raw_range) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            let (length, maybe_offset) = parse_byterange_spec(raw_range)?;
            pending_byterange = Some((length, maybe_offset));
            continue;
        }
        if line == "#EXT-X-DISCONTINUITY" {
            pending_discontinuity = true;
            last_byterange_end = None;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        let resolved = resolve_http_url_with_policy(base_url, line, policy)?;
        let byte_range = match pending_byterange.take() {
            Some((length, maybe_offset)) => {
                let offset = match maybe_offset {
                    Some(off) => off,
                    None => last_byterange_end
                        .as_ref()
                        .filter(|(prev_url, _)| *prev_url == resolved)
                        .map(|(_, end)| *end)
                        .unwrap_or(0),
                };
                let next_end = offset.saturating_add(length);
                last_byterange_end = Some((resolved.clone(), next_end));
                Some(HlsByteRange { offset, length })
            }
            None => None,
        };

        segments.push(HlsSegment {
            url: resolved,
            byte_range,
            init_map: current_map.clone(),
            discontinuity_before: pending_discontinuity,
        });
        pending_discontinuity = false;
    }

    if segments.is_empty() {
        return Err(DownloadError::Http(
            "HLS playlist contained no media segments".to_owned(),
        ));
    }

    Ok(segments)
}

fn strip_bom_and_validate_m3u_header(content: &str) -> Result<&str> {
    let stripped = content.trim_start_matches('\u{feff}');
    let first_non_empty = stripped
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty());
    if first_non_empty != Some("#EXTM3U") {
        return Err(DownloadError::Http(
            "invalid HLS playlist: missing #EXTM3U header".to_owned(),
        ));
    }
    Ok(stripped)
}

pub(super) fn is_master_playlist(content: &str) -> bool {
    let Ok(stripped) = strip_bom_and_validate_m3u_header(content) else {
        return false;
    };
    stripped
        .lines()
        .any(|line| line.trim_start().starts_with("#EXT-X-STREAM-INF:"))
}

fn resolve_http_url_with_policy(base_url: &Url, raw: &str, policy: UrlPolicy) -> Result<Url> {
    let resolved = base_url
        .join(raw.trim())
        .map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let scheme = resolved.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(DownloadError::UnsupportedProtocol(scheme));
    }
    validate_http_url(resolved.as_str(), false, policy)?;
    Ok(resolved)
}

fn parse_byterange_spec(raw: &str) -> Result<(u64, Option<u64>)> {
    let trimmed = raw.trim().trim_matches('"');
    if let Some((len_s, off_s)) = trimmed.split_once('@') {
        let len = len_s
            .trim()
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE length: {e}")))?;
        let off = off_s
            .trim()
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE offset: {e}")))?;
        Ok((len, Some(off)))
    } else {
        let len = trimmed
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE length: {e}")))?;
        Ok((len, None))
    }
}

fn extract_attr(attrs: &str, key: &str) -> Option<String> {
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        let eq_pos = rest.find('=')?;
        let k = rest[..eq_pos].trim();
        rest = rest[eq_pos + 1..].trim_start();
        let (val, after) = if let Some(after_quote) = rest.strip_prefix('"') {
            let end_quote = after_quote.find('"')?;
            let v = &after_quote[..end_quote];
            let rem = after_quote[end_quote + 1..].trim_start();
            let rem = rem.strip_prefix(',').unwrap_or(rem).trim_start();
            (v, rem)
        } else if let Some(comma_pos) = rest.find(',') {
            let v = rest[..comma_pos].trim();
            let rem = rest[comma_pos + 1..].trim_start();
            (v, rem)
        } else {
            (rest.trim(), "")
        };

        if k.eq_ignore_ascii_case(key) {
            return Some(val.to_owned());
        }
        rest = after;
    }
    None
}

fn extract_bandwidth(attrs: &str) -> Option<u64> {
    extract_attr(attrs, "BANDWIDTH")?.trim().parse::<u64>().ok()
}
