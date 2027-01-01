use std::collections::HashSet;
use std::time::Duration;

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use streambert_core::discover::MediaKind;
use streambert_core::url_guard::{
    read_bounded_bytes, read_bounded_text, validate_http_url, UrlPolicy,
};
use tokio::task::JoinSet;
use url::form_urlencoded;

use crate::error::{MediaError, Result};

/// Default free Stremio-protocol OpenSubtitles v3 endpoint requiring no API key.
pub const DEFAULT_OPENSUBTITLES_STREMIO_BASE: &str = "https://opensubtitles-v3.strem.io";

const SUBTITLE_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SUBTITLE_BYTES: usize = 8 * 1024 * 1024;
const MAX_HTTP_ERROR_BYTES: usize = 16 * 1024;

/// Online subtitle candidate returned from Stremio subtitle endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OnlineSubtitleItem {
    pub id: String,
    pub lang: String,
    pub lang_label: String,
    pub url: String,
    pub source: String,
}

/// Async client querying free Stremio-compatible subtitle endpoints and converting to WebVTT.
#[derive(Clone)]
pub struct SubtitleSearchClient {
    http: Client,
    default_base: String,
    url_policy: UrlPolicy,
}

impl SubtitleSearchClient {
    /// Creates a [`SubtitleSearchClient`] backed by the shared DoH-aware HTTP client.
    pub fn new(http: Client) -> Self {
        Self::with_url_policy(http, UrlPolicy::PublicOnly)
    }

    /// Creates a [`SubtitleSearchClient`] with an explicit SSRF [`UrlPolicy`].
    pub fn with_url_policy(http: Client, url_policy: UrlPolicy) -> Self {
        Self {
            http,
            default_base: DEFAULT_OPENSUBTITLES_STREMIO_BASE.to_owned(),
            url_policy,
        }
    }

    /// Creates a [`SubtitleSearchClient`] with an explicit base URL (for offline `wiremock` tests).
    pub fn with_base(http: Client, default_base: impl Into<String>) -> Self {
        Self {
            http,
            default_base: default_base.into().trim_end_matches('/').to_owned(),
            url_policy: UrlPolicy::AllowLoopbackForTests,
        }
    }

    /// Searches OpenSubtitles v3 and any extra Stremio addon bases for subtitles matching `imdb_id`.
    pub async fn search(
        &self,
        media_kind: MediaKind,
        imdb_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
        extra_addon_bases: &[String],
    ) -> Vec<OnlineSubtitleItem> {
        let trimmed_imdb = imdb_id.trim();
        let valid_imdb = trimmed_imdb
            .strip_prefix("tt")
            .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()));
        if !valid_imdb {
            return Vec::new();
        }

        let (stremio_type, video_id) = match media_kind {
            MediaKind::Movie => ("movie", trimmed_imdb.to_owned()),
            MediaKind::Tv => (
                "series",
                format!(
                    "{trimmed_imdb}:{}:{}",
                    season.unwrap_or(1),
                    episode.unwrap_or(1)
                ),
            ),
        };
        let encoded_id: String = form_urlencoded::byte_serialize(video_id.as_bytes()).collect();

        let mut bases = Vec::new();
        if validate_http_url(&self.default_base, false, self.url_policy).is_ok() {
            bases.push(self.default_base.clone());
        }
        for extra in extra_addon_bases {
            let clean = extra.trim().trim_end_matches('/').to_owned();
            if validate_http_url(&clean, false, self.url_policy).is_ok() && !bases.contains(&clean)
            {
                bases.push(clean);
            }
        }

        let mut join_set = JoinSet::new();
        for base in bases {
            let client = self.http.clone();
            let req_url = format!("{base}/subtitles/{stremio_type}/{encoded_id}.json");
            let source_label = if base == self.default_base {
                "OpenSubtitles v3".to_owned()
            } else {
                base.clone()
            };
            let policy = self.url_policy;
            join_set.spawn(async move {
                fetch_subtitles_endpoint(&client, &req_url, &source_label, policy).await
            });
        }

        let mut items = Vec::new();
        let mut seen_urls = HashSet::new();
        while let Some(joined) = join_set.join_next().await {
            if let Ok(list) = joined {
                for item in list {
                    if seen_urls.insert(item.url.clone()) {
                        items.push(item);
                    }
                }
            }
        }

        items.sort_by_key(|item| subtitle_lang_priority(&item.lang));
        items
    }

    /// Downloads an SRT/ASS/VTT subtitle URL and normalizes it to WebVTT.
    pub async fn fetch_vtt(&self, url: &str) -> Result<String> {
        let parsed = validate_http_url(url, false, self.url_policy)
            .map_err(|err| MediaError::InvalidUrl(err.to_string()))?;

        let resp = self
            .http
            .get(parsed)
            .header(
                reqwest::header::USER_AGENT,
                concat!("Streambert-RS/", env!("CARGO_PKG_VERSION")),
            )
            .timeout(SUBTITLE_REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|err| MediaError::Network(err.to_string()))?;

        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            let body = read_bounded_text(resp, MAX_HTTP_ERROR_BYTES)
                .await
                .unwrap_or_default();
            return Err(MediaError::HttpStatus { status, body });
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let bytes = read_bounded_bytes(resp, MAX_SUBTITLE_BYTES).await?;
        let raw = decode_subtitle_bytes(&bytes, content_type.as_deref());
        Ok(srt_to_vtt(&raw))
    }
}

/// Decodes raw downloaded subtitle bytes into UTF-8 using BOMs, `Content-Type` charset,
/// BOM-less UTF-16 heuristics, UTF-8 validation, and a Windows-1252 fallback.
pub fn decode_subtitle_bytes(bytes: &[u8], content_type: Option<&str>) -> String {
    if bytes.is_empty() {
        return String::new();
    }

    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[bom_len..])
            .0
            .into_owned();
    }

    let header_encoding = content_type
        .and_then(parse_content_type_charset)
        .and_then(|label| Encoding::for_label(label.as_bytes()));

    if let Some(utf16_enc) = detect_bomless_utf16(bytes) {
        return utf16_enc.decode_without_bom_handling(bytes).0.into_owned();
    }
    if let Some(enc) = header_encoding.filter(|&enc| enc == UTF_16LE || enc == UTF_16BE) {
        return enc.decode_without_bom_handling(bytes).0.into_owned();
    }

    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }

    let fallback = header_encoding
        .filter(|&enc| enc != UTF_8)
        .unwrap_or(WINDOWS_1252);
    fallback.decode_without_bom_handling(bytes).0.into_owned()
}

fn parse_content_type_charset(content_type: &str) -> Option<&str> {
    for param in content_type.split(';').skip(1) {
        let Some((name, value)) = param.split_once('=') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("charset") {
            continue;
        }
        let trimmed = value.trim();
        let unquoted = if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
        {
            &trimmed[1..trimmed.len() - 1]
        } else {
            trimmed
        };
        let cleaned = unquoted.trim();
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

fn detect_bomless_utf16(bytes: &[u8]) -> Option<&'static Encoding> {
    let sample_len = bytes.len().min(512) & !1;
    if sample_len < 4 {
        return None;
    }

    let mut even_nulls = 0usize;
    let mut odd_nulls = 0usize;
    let mut both_nulls = 0usize;

    for &[b0, b1] in bytes[..sample_len].as_chunks::<2>().0 {
        match (b0, b1) {
            (0, 0) => both_nulls += 1,
            (0, _) => even_nulls += 1,
            (_, 0) => odd_nulls += 1,
            _ => {}
        }
    }

    if both_nulls > 0 {
        return None;
    }

    let pairs = sample_len / 2;
    if odd_nulls >= 2 && odd_nulls * 8 >= pairs && odd_nulls >= even_nulls.saturating_mul(4) {
        return Some(UTF_16LE);
    }
    if even_nulls >= 2 && even_nulls * 8 >= pairs && even_nulls >= odd_nulls.saturating_mul(4) {
        return Some(UTF_16BE);
    }

    None
}

async fn fetch_subtitles_endpoint(
    http: &Client,
    url: &str,
    source_label: &str,
    url_policy: UrlPolicy,
) -> Vec<OnlineSubtitleItem> {
    let validated_url = match validate_http_url(url, false, url_policy) {
        Ok(u) => u,
        Err(err) => {
            tracing::warn!(source = source_label, error = %err, "Rejected subtitle endpoint URL");
            return Vec::new();
        }
    };
    let resp = match http
        .get(validated_url)
        .header(
            reqwest::header::USER_AGENT,
            concat!("Streambert-RS/", env!("CARGO_PKG_VERSION")),
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(SUBTITLE_REQUEST_TIMEOUT)
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(source = source_label, error = %err, "Online subtitle search request failed");
            return Vec::new();
        }
    };
    if !resp.status().is_success() {
        tracing::warn!(
            source = source_label,
            status = resp.status().as_u16(),
            "Online subtitle search returned non-success HTTP status"
        );
        return Vec::new();
    }
    let bytes = match read_bounded_bytes(resp, MAX_SUBTITLE_BYTES).await {
        Ok(b) => b,
        Err(err) => {
            tracing::warn!(source = source_label, error = %err, "Failed reading online subtitle search response");
            return Vec::new();
        }
    };
    let json = match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) => v,
        Err(err) => {
            tracing::warn!(source = source_label, error = %err, "Failed parsing online subtitle search JSON");
            return Vec::new();
        }
    };
    let Some(arr) = json.get("subtitles").and_then(Value::as_array) else {
        return Vec::new();
    };

    arr.iter()
        .enumerate()
        .filter_map(|(idx, entry)| {
            let sub_url = entry
                .get("url")
                .and_then(Value::as_str)
                .and_then(|u| validate_http_url(u, false, url_policy).ok())?
                .to_string();
            let raw_lang = entry
                .get("lang")
                .and_then(Value::as_str)
                .unwrap_or("unk")
                .trim();
            let (lang, lang_label) = normalize_subtitle_lang(raw_lang);
            let id = match entry.get("id") {
                Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
                Some(Value::Number(n)) => n.to_string(),
                _ => format!("{source_label}:{idx}"),
            };
            Some(OnlineSubtitleItem {
                id,
                lang,
                lang_label,
                url: sub_url,
                source: source_label.to_owned(),
            })
        })
        .collect()
}

/// Maps 2/3-letter ISO subtitle language codes into canonical short codes and display names.
pub fn normalize_subtitle_lang(raw: &str) -> (String, String) {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "ind" | "id" => ("id".to_owned(), "Indonesian".to_owned()),
        "eng" | "en" => ("en".to_owned(), "English".to_owned()),
        "may" | "msa" | "ms" => ("ms".to_owned(), "Malay".to_owned()),
        "jpn" | "ja" => ("ja".to_owned(), "Japanese".to_owned()),
        "kor" | "ko" => ("ko".to_owned(), "Korean".to_owned()),
        "chi" | "zho" | "zh" | "zh-cn" => ("zh".to_owned(), "Chinese".to_owned()),
        "spa" | "es" => ("es".to_owned(), "Spanish".to_owned()),
        "ara" | "ar" => ("ar".to_owned(), "Arabic".to_owned()),
        "fre" | "fra" | "fr" => ("fr".to_owned(), "French".to_owned()),
        "ger" | "deu" | "de" => ("de".to_owned(), "German".to_owned()),
        "por" | "pob" | "pt" => ("pt".to_owned(), "Portuguese".to_owned()),
        "vie" | "vi" => ("vi".to_owned(), "Vietnamese".to_owned()),
        "tha" | "th" => ("th".to_owned(), "Thai".to_owned()),
        "ita" | "it" => ("it".to_owned(), "Italian".to_owned()),
        "rus" | "ru" => ("ru".to_owned(), "Russian".to_owned()),
        "tur" | "tr" => ("tr".to_owned(), "Turkish".to_owned()),
        "dut" | "nld" | "nl" => ("nl".to_owned(), "Dutch".to_owned()),
        _ => (lower.clone(), lower.to_ascii_uppercase()),
    }
}

fn subtitle_lang_priority(lang: &str) -> u8 {
    match lang {
        "id" => 0,
        "en" => 1,
        "ms" => 2,
        "ja" => 3,
        "ko" => 4,
        _ => 10,
    }
}

/// A single parsed subtitle cue for custom overlay rendering.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubtitleCue {
    pub start_secs: f64,
    pub end_secs: f64,
    pub text: String,
}

/// Converts raw SRT, WebVTT, or basic ASS/SSA subtitle text into valid WebVTT.
pub fn srt_to_vtt(raw: &str) -> String {
    let cleaned = raw
        .trim_start_matches('\u{FEFF}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "WEBVTT\n\n".to_owned();
    }

    if trimmed.starts_with("WEBVTT") {
        return format!("{trimmed}\n");
    }

    if trimmed.contains("[Script Info]") || trimmed.contains("[Events]") {
        return ass_to_vtt(trimmed);
    }

    let mut out = String::from("WEBVTT\n\n");
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in trimmed.lines() {
        let clean = line.trim_end();
        if clean.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(clean);
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    for lines in blocks {
        let timing_idx = if lines[0].contains("-->") {
            0
        } else if lines.len() > 1 && lines[1].contains("-->") {
            1
        } else {
            continue;
        };

        let timing = normalize_srt_timing_line(lines[timing_idx]);
        out.push_str(&timing);
        out.push('\n');

        let text = lines[timing_idx + 1..]
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            out.push_str(&strip_basic_html_font_tags(&text));
            out.push('\n');
        }
        out.push('\n');
    }

    out
}

/// Shifts every WebVTT cue timestamp by `offset_secs`, clamping at `0.0`.
pub fn shift_vtt_timestamps(vtt: &str, offset_secs: f64) -> String {
    if !offset_secs.is_finite() || offset_secs.abs() < f64::EPSILON {
        return vtt.to_owned();
    }

    let normalized = vtt.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = Vec::new();
    for line in normalized.lines() {
        if let Some((start, end, suffix)) = split_vtt_timing_line(line) {
            let new_start = (start + offset_secs).max(0.0);
            let new_end = (end + offset_secs).max(new_start);
            if suffix.is_empty() {
                lines.push(format!(
                    "{} --> {}",
                    format_vtt_timestamp(new_start),
                    format_vtt_timestamp(new_end)
                ));
            } else {
                lines.push(format!(
                    "{} --> {} {}",
                    format_vtt_timestamp(new_start),
                    format_vtt_timestamp(new_end),
                    suffix
                ));
            }
        } else {
            lines.push(line.to_owned());
        }
    }
    let mut joined = lines.join("\n");
    if normalized.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Parses WebVTT text into sorted subtitle cues.
pub fn parse_vtt_cues(vtt: &str) -> Vec<SubtitleCue> {
    let normalized = vtt
        .trim_start_matches('\u{FEFF}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut cues = Vec::new();
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in normalized.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    for lines in blocks {
        let first = lines[0].trim();
        if starts_with_vtt_keyword(first, "WEBVTT")
            || starts_with_vtt_keyword(first, "NOTE")
            || starts_with_vtt_keyword(first, "STYLE")
        {
            continue;
        }

        let Some(timing_idx) = lines.iter().position(|line| line.contains("-->")) else {
            continue;
        };

        let Some((start_secs, end_secs, _)) = split_vtt_timing_line(lines[timing_idx]) else {
            continue;
        };

        let text = lines[timing_idx + 1..]
            .iter()
            .map(|l| strip_basic_html_font_tags(l.trim()))
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            continue;
        }

        cues.push(SubtitleCue {
            start_secs,
            end_secs,
            text,
        });
    }

    cues.sort_by(|a, b| a.start_secs.total_cmp(&b.start_secs));
    cues
}

fn normalize_srt_timing_line(line: &str) -> String {
    let mut parts = line.split("-->");
    let start = parts.next().map(str::trim).unwrap_or("00:00:00.000");
    let rest = parts.next().map(str::trim).unwrap_or("00:00:00.000");
    let mut rest_tokens = rest.split_whitespace();
    let end = rest_tokens.next().unwrap_or("00:00:00.000");
    let trailing: Vec<&str> = rest_tokens.collect();
    let start_norm = parse_timestamp(start)
        .map(format_vtt_timestamp)
        .unwrap_or_else(|| start.replace(',', "."));
    let end_norm = parse_timestamp(end)
        .map(format_vtt_timestamp)
        .unwrap_or_else(|| end.replace(',', "."));
    if trailing.is_empty() {
        format!("{start_norm} --> {end_norm}")
    } else {
        format!("{start_norm} --> {end_norm} {}", trailing.join(" "))
    }
}

fn ass_to_vtt(raw: &str) -> String {
    let mut out = String::from("WEBVTT\n\n");
    let mut format_fields: Vec<String> = Vec::new();
    let mut in_events = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_events = trimmed.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Format:") {
            format_fields = rest
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .collect();
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("Dialogue:") else {
            continue;
        };

        let start_idx = format_fields.iter().position(|f| f == "start").unwrap_or(1);
        let end_idx = format_fields.iter().position(|f| f == "end").unwrap_or(2);
        let text_idx = format_fields.iter().position(|f| f == "text").unwrap_or(9);

        // Only Text can contain commas. Take the fields before it from the
        // left and those after it from the right, leaving the dialogue intact.
        let mut parts: Vec<_> = rest.splitn(text_idx + 1, ',').collect();
        let trailing = format_fields.len().saturating_sub(text_idx + 1);
        if trailing > 0 {
            let Some(tail) = parts.pop() else {
                continue;
            };
            parts.extend(tail.rsplitn(trailing + 1, ','));
            if parts.len() != format_fields.len() {
                continue;
            }
            parts[text_idx..].reverse();
        }
        if parts.len() <= start_idx.max(end_idx).max(text_idx) {
            continue;
        }

        let Some(start) = parse_timestamp(parts[start_idx].trim()) else {
            continue;
        };
        let Some(end) = parse_timestamp(parts[end_idx].trim()) else {
            continue;
        };

        let clean_text = strip_ass_overrides(parts[text_idx].trim())
            .replace("\\N", "\n")
            .replace("\\n", "\n")
            .replace("\\h", " ");
        if clean_text.trim().is_empty() {
            continue;
        }

        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            format_vtt_timestamp(start),
            format_vtt_timestamp(end),
            clean_text.trim()
        ));
    }

    out
}

fn strip_ass_overrides(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut drawing_mode = false;
    let mut current_override = String::new();

    for ch in text.chars() {
        match ch {
            '{' => {
                if depth == 0 {
                    current_override.clear();
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if current_override.contains("\\p0") {
                        drawing_mode = false;
                    } else if has_ass_drawing_start(&current_override) {
                        drawing_mode = true;
                    }
                    current_override.clear();
                }
            }
            _ if depth > 0 => current_override.push(ch),
            _ if !drawing_mode => result.push(ch),
            _ => {}
        }
    }
    result
}

fn has_ass_drawing_start(tag_block: &str) -> bool {
    let mut rest = tag_block;
    while let Some(idx) = rest.find("\\p") {
        let after = &rest[idx + 2..];
        if let Some(ch) = after.chars().next() {
            if ('1'..='9').contains(&ch) {
                return true;
            }
        }
        rest = after;
    }
    false
}

fn starts_with_vtt_keyword(line: &str, keyword: &str) -> bool {
    line == keyword
        || line
            .strip_prefix(keyword)
            .is_some_and(|rest| rest.chars().next().is_some_and(char::is_whitespace))
}

fn strip_basic_html_font_tags(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut idx = 0;
    while idx < text.len() {
        let rest = &text[idx..];
        if let Some(lt_rel) = rest.find('<') {
            result.push_str(&rest[..lt_rel]);
            let after_lt = &rest[lt_rel + 1..];
            if let Some(gt_rel) = after_lt.find('>') {
                let inner = &after_lt[..gt_rel];
                if is_subtitle_markup_tag(inner) {
                    if is_subtitle_line_break_tag(inner) {
                        result.push('\n');
                    }
                    idx += lt_rel + 1 + gt_rel + 1;
                    continue;
                }
            }
            result.push('<');
            idx += lt_rel + 1;
        } else {
            result.push_str(rest);
            break;
        }
    }
    result
}

fn is_subtitle_markup_tag(inner: &str) -> bool {
    subtitle_markup_tag_name(inner).is_some_and(|tag_name| {
        matches!(
            tag_name.as_str(),
            "i" | "b" | "u" | "s" | "font" | "c" | "v" | "lang" | "ruby" | "rt" | "br"
        )
    })
}

fn is_subtitle_line_break_tag(inner: &str) -> bool {
    !inner.trim().starts_with('/') && subtitle_markup_tag_name(inner).as_deref() == Some("br")
}

fn subtitle_markup_tag_name(inner: &str) -> Option<String> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    let name_part = trimmed.strip_prefix('/').unwrap_or(trimmed).trim_start();
    Some(
        name_part
            .split(|c: char| c.is_whitespace() || c == '.' || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase(),
    )
}

fn split_vtt_timing_line(line: &str) -> Option<(f64, f64, String)> {
    let (left, right) = line.split_once("-->")?;
    let start = parse_timestamp(left.trim())?;
    let mut tokens = right.split_whitespace();
    let end = parse_timestamp(tokens.next()?)?;
    let suffix = tokens.collect::<Vec<_>>().join(" ");
    Some((start, end, suffix))
}

fn parse_timestamp(raw: &str) -> Option<f64> {
    let clean = raw.trim();
    if clean.is_empty() || clean.starts_with('-') || clean.contains('-') {
        return None;
    }
    let normalized = clean.replace(',', ".");
    let parts: Vec<&str> = normalized.split(':').collect();
    match parts.as_slice() {
        [mm, ss] => {
            let m: f64 = mm.parse().ok()?;
            let s: f64 = ss.parse().ok()?;
            if !m.is_finite() || !s.is_finite() || m < 0.0 || !(0.0..60.0).contains(&s) {
                return None;
            }
            Some(m * 60.0 + s)
        }
        [hh, mm, ss] => {
            let h: f64 = hh.parse().ok()?;
            let m: f64 = mm.parse().ok()?;
            let s: f64 = ss.parse().ok()?;
            if !h.is_finite()
                || !m.is_finite()
                || !s.is_finite()
                || h < 0.0
                || m < 0.0
                || !(0.0..60.0).contains(&m)
                || !(0.0..60.0).contains(&s)
            {
                return None;
            }
            Some(h * 3600.0 + m * 60.0 + s)
        }
        _ => None,
    }
}

fn format_vtt_timestamp(total_secs: f64) -> String {
    let clamped = total_secs.max(0.0);
    let total_ms = (clamped * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn encode_utf16_le(text: &str, with_bom: bool) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(text.len() * 2 + 2);
        if with_bom {
            bytes.extend_from_slice(&[0xFF, 0xFE]);
        }
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    fn encode_utf16_be(text: &str, with_bom: bool) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(text.len() * 2 + 2);
        if with_bom {
            bytes.extend_from_slice(&[0xFE, 0xFF]);
        }
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        bytes
    }

    #[test]
    fn decode_handles_empty_and_utf8_with_or_without_bom() {
        assert_eq!(decode_subtitle_bytes(&[], None), "");

        let plain = "1\n00:00:01,000 --> 00:00:02,000\nCafé — Halo\n";
        assert_eq!(decode_subtitle_bytes(plain.as_bytes(), None), plain);

        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(plain.as_bytes());
        assert_eq!(decode_subtitle_bytes(&with_bom, None), plain);
    }

    #[test]
    fn decode_handles_utf16_le_and_be_with_boms() {
        let srt = "1\r\n00:00:01,000 --> 00:00:03,500\r\nCafé & naïve\r\n";

        let le_bytes = encode_utf16_le(srt, true);
        assert_eq!(decode_subtitle_bytes(&le_bytes, None), srt);

        let be_bytes = encode_utf16_be(srt, true);
        assert_eq!(decode_subtitle_bytes(&be_bytes, None), srt);
    }

    #[test]
    fn decode_handles_bomless_utf16_le_and_be() {
        let ascii_srt = "1\r\n00:00:01,000 --> 00:00:03,500\r\nHello UTF-16\r\n";
        let le_ascii = encode_utf16_le(ascii_srt, false);
        assert_eq!(decode_subtitle_bytes(&le_ascii, None), ascii_srt);

        let be_ascii = encode_utf16_be(ascii_srt, false);
        assert_eq!(decode_subtitle_bytes(&be_ascii, None), ascii_srt);

        let cjk_srt = "1\r\n00:00:01,000 --> 00:00:03,500\r\n日本語\u{3000}一\r\n";
        let le_cjk = encode_utf16_le(cjk_srt, false);
        assert_eq!(decode_subtitle_bytes(&le_cjk, None), cjk_srt);

        // Non-ASCII BOM-less UTF-16BE with no alternating nulls relies on Content-Type charset.
        let non_ascii_be = encode_utf16_be("Привет", false);
        assert_eq!(
            decode_subtitle_bytes(&non_ascii_be, Some("text/plain; charset=utf-16be")),
            "Привет"
        );
    }

    #[test]
    fn decode_handles_windows_1252_and_mislabeled_utf8_without_replacement_chars() {
        // Windows-1252 bytes for: "¡Hola! ¿Qué tal? — Café €10, François & Müller"
        let win1252_bytes: Vec<u8> = vec![
            0xA1, b'H', b'o', b'l', b'a', b'!', b' ', 0xBF, b'Q', b'u', 0xE9, b' ', b't', b'a',
            b'l', b'?', b' ', 0x97, b' ', b'C', b'a', b'f', 0xE9, b' ', 0x80, b'1', b'0', b',',
            b' ', b'F', b'r', b'a', b'n', 0xE7, b'o', b'i', b's', b' ', b'&', b' ', b'M', 0xFC,
            b'l', b'l', b'e', b'r',
        ];
        let expected = "¡Hola! ¿Qué tal? — Café €10, François & Müller";

        let decoded_default = decode_subtitle_bytes(&win1252_bytes, None);
        assert_eq!(decoded_default, expected);
        assert!(!decoded_default.contains('\u{FFFD}'));

        let decoded_mislabeled =
            decode_subtitle_bytes(&win1252_bytes, Some("text/plain; charset=utf-8"));
        assert_eq!(decoded_mislabeled, expected);
        assert!(!decoded_mislabeled.contains('\u{FFFD}'));
    }

    #[test]
    fn decode_honors_content_type_charsets_and_preserves_valid_utf8() {
        let (win1251, _, had_errors) = encoding_rs::WINDOWS_1251.encode("Привет, мир!");
        assert!(!had_errors);
        assert_eq!(
            decode_subtitle_bytes(&win1251, Some("text/plain; charset=windows-1251")),
            "Привет, мир!"
        );

        let (win1256, _, had_errors) = encoding_rs::WINDOWS_1256.encode("مرحبا بالعالم");
        assert!(!had_errors);
        assert_eq!(
            decode_subtitle_bytes(&win1256, Some("text/plain; charset=\"windows-1256\"")),
            "مرحبا بالعالم"
        );

        // Windows-1252 / ISO-8859-1 with quoted, case-insensitive charset and extra params.
        let iso_bytes = b"Caf\xE9";
        assert_eq!(
            decode_subtitle_bytes(iso_bytes, Some("text/srt; foo=bar; CHARSET = 'ISO-8859-1'")),
            "Café"
        );

        // Valid UTF-8 served with a mislabeled ISO-8859-1 Content-Type must not mojibake.
        let utf8_text = "1\n00:00:01,000 --> 00:00:02,000\nCafé — 日本語\n";
        assert_eq!(
            decode_subtitle_bytes(utf8_text.as_bytes(), Some("text/plain; charset=iso-8859-1")),
            utf8_text
        );
    }

    #[tokio::test]
    async fn fetch_vtt_decodes_utf16_and_legacy_charset_subtitles() {
        let server = MockServer::start().await;
        let srt_accented = "1\r\n00:00:01,000 --> 00:00:03,500\r\n¡Hola! Café\r\n";

        Mock::given(method("GET"))
            .and(path("/utf16le-bom.srt"))
            .respond_with(
                ResponseTemplate::new(200).set_body_bytes(encode_utf16_le(srt_accented, true)),
            )
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/utf16be-bom.srt"))
            .respond_with(
                ResponseTemplate::new(200).set_body_bytes(encode_utf16_be(srt_accented, true)),
            )
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/utf16le-bomless.srt"))
            .respond_with(
                ResponseTemplate::new(200).set_body_bytes(encode_utf16_le(srt_accented, false)),
            )
            .mount(&server)
            .await;

        let (win1252_srt, _, _) = WINDOWS_1252.encode(srt_accented);
        Mock::given(method("GET"))
            .and(path("/win1252.srt"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(win1252_srt.into_owned()))
            .mount(&server)
            .await;

        let cyrillic_srt = "1\r\n00:00:02,000 --> 00:00:04,000\r\nПривет, мир!\r\n";
        let (win1251_srt, _, _) = encoding_rs::WINDOWS_1251.encode(cyrillic_srt);
        Mock::given(method("GET"))
            .and(path("/win1251.srt"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(win1251_srt.into_owned())
                    .insert_header("Content-Type", "text/plain; charset=windows-1251"),
            )
            .mount(&server)
            .await;

        let client = SubtitleSearchClient::with_base(reqwest::Client::new(), server.uri());

        for ep in [
            "/utf16le-bom.srt",
            "/utf16be-bom.srt",
            "/utf16le-bomless.srt",
        ] {
            let vtt = client
                .fetch_vtt(&format!("{}{ep}", server.uri()))
                .await
                .unwrap();
            let cues = parse_vtt_cues(&vtt);
            assert_eq!(cues.len(), 1, "expected 1 cue for {ep}, got vtt:\n{vtt}");
            assert_eq!(cues[0].text, "¡Hola! Café");
            assert!((cues[0].start_secs - 1.0).abs() < 0.01);
            assert!((cues[0].end_secs - 3.5).abs() < 0.01);
        }

        let win1252_vtt = client
            .fetch_vtt(&format!("{}/win1252.srt", server.uri()))
            .await
            .unwrap();
        assert!(!win1252_vtt.contains('\u{FFFD}'));
        let win1252_cues = parse_vtt_cues(&win1252_vtt);
        assert_eq!(win1252_cues.len(), 1);
        assert_eq!(win1252_cues[0].text, "¡Hola! Café");

        let win1251_vtt = client
            .fetch_vtt(&format!("{}/win1251.srt", server.uri()))
            .await
            .unwrap();
        assert!(!win1251_vtt.contains('\u{FFFD}'));
        let win1251_cues = parse_vtt_cues(&win1251_vtt);
        assert_eq!(win1251_cues.len(), 1);
        assert_eq!(win1251_cues[0].text, "Привет, мир!");
    }
}
