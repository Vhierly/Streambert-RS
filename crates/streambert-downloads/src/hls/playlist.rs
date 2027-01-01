use std::collections::HashMap;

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

/// Stable identity of a parsed media playlist (URL plus segment URIs/lengths/ranges),
/// used to reject crash-recovery checkpoints written against a different playlist.
pub(crate) fn playlist_identity(playlist_url: &Url, segments: &[HlsSegment]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(playlist_url.as_str().as_bytes());
    feed(b"\n");
    for seg in segments {
        feed(seg.url.as_str().as_bytes());
        match seg.byte_range {
            Some(br) => feed(format!(":{}:{}", br.offset, br.length).as_bytes()),
            None => feed(b":full"),
        }
        if let Some(init) = &seg.init_map {
            feed(b"|map:");
            feed(init.url.as_str().as_bytes());
            if let Some(br) = init.byte_range {
                feed(format!(":{}:{}", br.offset, br.length).as_bytes());
            }
        }
        feed(if seg.discontinuity_before {
            b"|disc\n"
        } else {
            b"|\n"
        });
    }
    format!("{playlist_url}#{hash:016x}")
}

/// Parsed `#EXT-X-MEDIA:TYPE=AUDIO` rendition metadata from an HLS master playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsAudioRendition {
    pub group_id: String,
    pub name: Option<String>,
    pub language: Option<String>,
    pub url: Option<Url>,
    pub default: bool,
    pub autoselect: bool,
}

/// Parsed `#EXT-X-STREAM-INF` variant with its resolved audio group and optional external audio URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsMasterVariant {
    pub url: Url,
    pub bandwidth: u64,
    pub audio_group: Option<String>,
    pub audio_url: Option<Url>,
}

/// Selected HLS master playlist variant ready for single-stream or demuxed download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsMasterSelection {
    pub video_url: Url,
    pub bandwidth: u64,
    pub audio_url: Option<Url>,
    pub audio_group: Option<String>,
}

enum RawAudioUri {
    MuxedInVariant,
    External(Url),
    InvalidOrBlocked(String),
}

struct RawAudioRendition {
    rendition: HlsAudioRendition,
    uri_state: RawAudioUri,
}

struct RawMasterVariant {
    url: Url,
    bandwidth: u64,
    audio_group: Option<String>,
}

/// Parses an HLS master playlist and returns the highest-bandwidth muxed variant URL.
pub fn parse_master_playlist(base_url: &Url, content: &str) -> Option<Url> {
    parse_master_playlist_with_policy(base_url, content, UrlPolicy::AllowLoopbackForTests)
}

/// Parses an HLS master playlist and returns the highest-bandwidth muxed variant URL allowed by `policy`.
///
/// Demuxed variants that depend on an external `#EXT-X-MEDIA:TYPE=AUDIO` `URI` are excluded so
/// single-URL callers never silently download a mute video stream.
pub fn parse_master_playlist_with_policy(
    base_url: &Url,
    content: &str,
    policy: UrlPolicy,
) -> Option<Url> {
    parse_master_playlist_selection_with_policy(base_url, content, policy, false)
        .ok()
        .map(|selection| selection.video_url)
}

/// Parses all playable variants from an HLS master playlist using loopback test URL rules.
pub fn parse_master_playlist_variants(
    base_url: &Url,
    content: &str,
) -> Result<Vec<HlsMasterVariant>> {
    parse_master_playlist_variants_with_policy(base_url, content, UrlPolicy::AllowLoopbackForTests)
}

/// Parses all playable variants from an HLS master playlist while enforcing [`UrlPolicy`].
pub fn parse_master_playlist_variants_with_policy(
    base_url: &Url,
    content: &str,
    policy: UrlPolicy,
) -> Result<Vec<HlsMasterVariant>> {
    let stripped = strip_bom_and_validate_m3u_header(content)?;
    let mut audio_groups: HashMap<String, Vec<RawAudioRendition>> = HashMap::new();
    let mut raw_variants: Vec<RawMasterVariant> = Vec::new();
    let mut pending_stream: Option<(u64, Option<String>)> = None;
    let mut first_error: Option<DownloadError> = None;

    for raw_line in stripped.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(media_attrs) = line.strip_prefix("#EXT-X-MEDIA:") {
            let is_audio = extract_attr(media_attrs, "TYPE")
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("AUDIO"));
            if !is_audio {
                continue;
            }
            let Some(group_id) = extract_attr(media_attrs, "GROUP-ID")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = extract_attr(media_attrs, "NAME")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let language = extract_attr(media_attrs, "LANGUAGE")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let default = extract_attr(media_attrs, "DEFAULT")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("YES"));
            let autoselect = extract_attr(media_attrs, "AUTOSELECT")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("YES"));

            let (uri_state, resolved_url) = match extract_attr(media_attrs, "URI") {
                None => (RawAudioUri::MuxedInVariant, None),
                Some(raw_uri) => {
                    let trimmed_uri = raw_uri.trim();
                    if trimmed_uri.is_empty() {
                        (RawAudioUri::InvalidOrBlocked(String::new()), None)
                    } else {
                        match resolve_http_url_with_policy(base_url, trimmed_uri, policy) {
                            Ok(url) => (RawAudioUri::External(url.clone()), Some(url)),
                            Err(_) => (RawAudioUri::InvalidOrBlocked(trimmed_uri.to_owned()), None),
                        }
                    }
                }
            };

            let rendition = HlsAudioRendition {
                group_id: group_id.clone(),
                name,
                language,
                url: resolved_url,
                default,
                autoselect,
            };
            audio_groups
                .entry(group_id)
                .or_default()
                .push(RawAudioRendition {
                    rendition,
                    uri_state,
                });
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let bw = extract_bandwidth(attrs).unwrap_or(1);
            let audio_group = extract_attr(attrs, "AUDIO")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            pending_stream = Some((bw, audio_group));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some((bw, audio_group)) = pending_stream.take() {
            match resolve_http_url_with_policy(base_url, line, policy) {
                Ok(url) => raw_variants.push(RawMasterVariant {
                    url,
                    bandwidth: bw,
                    audio_group,
                }),
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
    }

    let mut variants = Vec::with_capacity(raw_variants.len());
    for raw in raw_variants {
        let audio_url = if let Some(group_id) = raw.audio_group.as_deref() {
            if let Some(group_renditions) = audio_groups.get(group_id) {
                let chosen = select_preferred_audio_rendition(group_renditions);
                match &chosen.uri_state {
                    RawAudioUri::MuxedInVariant => None,
                    RawAudioUri::External(url) => Some(url.clone()),
                    RawAudioUri::InvalidOrBlocked(raw_uri) => {
                        if first_error.is_none() {
                            first_error = Some(if raw_uri.is_empty() {
                                DownloadError::InvalidUrl(
                                    "HLS #EXT-X-MEDIA audio rendition has empty URI".to_owned(),
                                )
                            } else {
                                resolve_http_url_with_policy(base_url, raw_uri, policy)
                                    .expect_err("invalid or blocked audio URI must fail validation")
                            });
                        }
                        continue;
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        variants.push(HlsMasterVariant {
            url: raw.url,
            bandwidth: raw.bandwidth,
            audio_group: raw.audio_group,
            audio_url,
        });
    }

    if variants.is_empty() {
        if let Some(err) = first_error {
            return Err(err);
        }
    }

    Ok(variants)
}

fn select_preferred_audio_rendition(renditions: &[RawAudioRendition]) -> &RawAudioRendition {
    renditions
        .iter()
        .find(|r| r.rendition.default)
        .or_else(|| renditions.iter().find(|r| r.rendition.autoselect))
        .unwrap_or(&renditions[0])
}

/// Selects the best playable variant from an HLS master playlist according to muxing support.
pub fn parse_master_playlist_selection_with_policy(
    base_url: &Url,
    content: &str,
    policy: UrlPolicy,
    allow_demuxed: bool,
) -> Result<HlsMasterSelection> {
    let variants = parse_master_playlist_variants_with_policy(base_url, content, policy)?;
    if variants.is_empty() {
        return Err(DownloadError::Http(
            "HLS master playlist has no playable stream variants".to_owned(),
        ));
    }

    if !allow_demuxed {
        let mut best_muxed: Option<HlsMasterVariant> = None;
        for variant in variants {
            if variant.audio_url.is_some() {
                continue;
            }
            let replace = best_muxed
                .as_ref()
                .is_none_or(|cur| variant.bandwidth >= cur.bandwidth);
            if replace {
                best_muxed = Some(variant);
            }
        }
        return match best_muxed {
            Some(v) => Ok(HlsMasterSelection {
                video_url: v.url,
                bandwidth: v.bandwidth,
                audio_url: None,
                audio_group: v.audio_group,
            }),
            None => Err(DownloadError::ToolMissing(
                "FFmpeg is required to mux demuxed HLS streams with separate audio tracks (#EXT-X-MEDIA:TYPE=AUDIO); install FFmpeg and retry".to_owned(),
            )),
        };
    }

    let mut best: Option<HlsMasterVariant> = None;
    for variant in variants {
        let replace = match best.as_ref() {
            None => true,
            Some(cur) => {
                if variant.bandwidth > cur.bandwidth {
                    true
                } else if variant.bandwidth == cur.bandwidth {
                    // Prefer muxed on exact bandwidth tie; match prior >= ordering when muxed status matches.
                    (cur.audio_url.is_some() && variant.audio_url.is_none())
                        || (cur.audio_url.is_some() == variant.audio_url.is_some())
                } else {
                    false
                }
            }
        };
        if replace {
            best = Some(variant);
        }
    }

    let chosen = best.expect("non-empty variants guarantees a selection");
    Ok(HlsMasterSelection {
        video_url: chosen.url,
        bandwidth: chosen.bandwidth,
        audio_url: chosen.audio_url,
        audio_group: chosen.audio_group,
    })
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
                    None => match last_byterange_end
                        .as_ref()
                        .filter(|(prev_url, _)| *prev_url == resolved)
                    {
                        Some((_, end)) => *end,
                        None => {
                            return Err(DownloadError::Http(format!(
                                "HLS EXT-X-BYTERANGE missing explicit offset for {resolved}"
                            )));
                        }
                    },
                };
                let next_end = offset.saturating_add(length);
                last_byterange_end = Some((resolved.clone(), next_end));
                Some(HlsByteRange { offset, length })
            }
            None => {
                last_byterange_end = None;
                None
            }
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
    let parsed = if let Some((len_s, off_s)) = trimmed.split_once('@') {
        let len = len_s
            .trim()
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE length: {e}")))?;
        let off = off_s
            .trim()
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE offset: {e}")))?;
        (len, Some(off))
    } else {
        let len = trimmed
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE length: {e}")))?;
        (len, None)
    };
    if parsed.0 == 0 {
        return Err(DownloadError::Http(
            "HLS BYTERANGE length must be greater than zero".to_owned(),
        ));
    }
    Ok(parsed)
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
