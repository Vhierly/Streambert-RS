use std::collections::HashMap;

use streambert_core::discover::MediaKind;

use crate::error::{LibraryError, Result};
use crate::store::{ImportMergePolicy, LibraryStore};
use crate::types::{ImportFormat, ImportSummary, LibraryStatus, UpsertLibraryEntryRequest};

/// Maximum import file payload size accepted (16 MiB).
pub const MAX_IMPORT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of rows/entries accepted in a single import operation.
pub const MAX_IMPORT_ROWS: usize = 50_000;

/// Imports IMDb CSV, Letterboxd CSV, or MyAnimeList XML content into [`LibraryStore`] atomically.
pub fn import_into_store(
    store: &LibraryStore,
    format: ImportFormat,
    content: &str,
) -> Result<ImportSummary> {
    if content.len() > MAX_IMPORT_BYTES {
        return Err(LibraryError::InvalidInput(format!(
            "import payload exceeds maximum size of {MAX_IMPORT_BYTES} bytes"
        )));
    }

    let (parsed, mut skipped, mut errors) = match format {
        ImportFormat::ImdbCsv => parse_imdb_csv(content)?,
        ImportFormat::LetterboxdCsv => parse_letterboxd_csv(content)?,
        ImportFormat::MalXml => parse_mal_xml(content)?,
    };

    let outcome =
        store.import_entries_batch(parsed, ImportMergePolicy::PreserveExistingProgress)?;
    skipped += outcome.skipped;
    errors.extend(outcome.errors);

    Ok(ImportSummary {
        format,
        imported: outcome.imported,
        updated: outcome.updated,
        skipped,
        errors,
    })
}

type ParsedBatch = (Vec<UpsertLibraryEntryRequest>, usize, Vec<String>);

/// Parses an RFC 4180 CSV export into rows of columns, stripping a leading UTF-8 BOM.
pub fn parse_csv_rows(raw: &str) -> Vec<Vec<String>> {
    parse_csv_rows_inner(raw, false).unwrap_or_default()
}

/// Strictly parses an RFC 4180 CSV export, rejecting unclosed quotes and oversized row counts.
pub fn parse_csv_rows_strict(raw: &str) -> Result<Vec<Vec<String>>> {
    parse_csv_rows_inner(raw, true)
}

fn parse_csv_rows_inner(raw: &str, strict: bool) -> Result<Vec<Vec<String>>> {
    let input = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut chars = input.chars().peekable();
    let mut in_quotes = false;
    let mut just_closed_quote = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current_field.push('"');
                } else {
                    in_quotes = false;
                    just_closed_quote = true;
                }
            } else {
                current_field.push(ch);
            }
        } else if just_closed_quote {
            match ch {
                ',' => {
                    just_closed_quote = false;
                    current_row.push(std::mem::take(&mut current_field));
                }
                '\r' => {
                    just_closed_quote = false;
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    push_csv_row(&mut rows, &mut current_row, &mut current_field, strict)?;
                }
                '\n' => {
                    just_closed_quote = false;
                    push_csv_row(&mut rows, &mut current_row, &mut current_field, strict)?;
                }
                c if c == ' ' || c == '\t' => {}
                other => {
                    if strict {
                        return Err(LibraryError::Import(format!(
                            "unexpected character '{other}' after closing CSV quote on row {}",
                            rows.len() + 1
                        )));
                    }
                    just_closed_quote = false;
                    current_field.push(other);
                }
            }
        } else {
            match ch {
                '"' if current_field.trim().is_empty() => {
                    current_field.clear();
                    in_quotes = true;
                }
                ',' => {
                    current_row.push(std::mem::take(&mut current_field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    push_csv_row(&mut rows, &mut current_row, &mut current_field, strict)?;
                }
                '\n' => {
                    push_csv_row(&mut rows, &mut current_row, &mut current_field, strict)?;
                }
                other => current_field.push(other),
            }
        }
    }

    if in_quotes && strict {
        return Err(LibraryError::Import(
            "CSV contains an unclosed quoted field".to_owned(),
        ));
    }

    if !current_field.is_empty() || !current_row.is_empty() {
        push_csv_row(&mut rows, &mut current_row, &mut current_field, strict)?;
    }

    Ok(rows)
}

fn push_csv_row(
    rows: &mut Vec<Vec<String>>,
    current_row: &mut Vec<String>,
    current_field: &mut String,
    strict: bool,
) -> Result<()> {
    current_row.push(std::mem::take(current_field));
    if !(current_row.len() == 1 && current_row[0].is_empty()) {
        if strict && rows.len() >= MAX_IMPORT_ROWS {
            return Err(LibraryError::Import(format!(
                "CSV exceeds maximum allowed row limit of {MAX_IMPORT_ROWS}"
            )));
        }
        rows.push(std::mem::take(current_row));
    } else {
        current_row.clear();
    }
    Ok(())
}

fn header_index_map(header: &[String]) -> HashMap<String, usize> {
    header
        .iter()
        .enumerate()
        .map(|(i, h)| (h.trim().to_ascii_lowercase(), i))
        .collect()
}

fn col<'a>(row: &'a [String], map: &HashMap<String, usize>, names: &[&str]) -> &'a str {
    for name in names {
        if let Some(&idx) = map.get(&name.to_ascii_lowercase()) {
            if let Some(val) = row.get(idx) {
                return val.trim();
            }
        }
    }
    ""
}

fn parse_imdb_csv(raw: &str) -> Result<ParsedBatch> {
    let rows = parse_csv_rows_strict(raw)?;
    if rows.is_empty() {
        return Err(LibraryError::Import("IMDb CSV file is empty".to_owned()));
    }
    let map = header_index_map(&rows[0]);
    if !map.contains_key("title") {
        return Err(LibraryError::Import(
            "IMDb CSV missing required Title column".to_owned(),
        ));
    }

    let mut out = Vec::new();
    let mut skipped = 0usize;
    let mut errors = Vec::new();

    for (line_idx, row) in rows.iter().enumerate().skip(1) {
        let title = col(row, &map, &["title"]);
        if title.is_empty() {
            skipped += 1;
            errors.push(format!("IMDb row {} skipped: empty title", line_idx + 1));
            continue;
        }
        let const_id = col(row, &map, &["const"]);
        let title_type = col(row, &map, &["title type"]).to_ascii_lowercase();
        let media_kind = classify_imdb_title_type(&title_type);
        let rating = col(row, &map, &["your rating"])
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 10.0)
            .map(|v| v.round().clamp(1.0, 10.0) as u8);
        let date_rated = col(row, &map, &["date rated"]);
        let status = if rating.is_some() || !date_rated.is_empty() {
            LibraryStatus::Completed
        } else {
            LibraryStatus::PlanToWatch
        };
        let runtime_mins = col(row, &map, &["runtime (mins)", "runtime"])
            .parse::<u32>()
            .ok()
            .filter(|v| *v > 0);
        let genres: Vec<String> = col(row, &map, &["genres"])
            .split(',')
            .map(|g| g.trim().to_owned())
            .filter(|g| !g.is_empty())
            .collect();

        out.push(UpsertLibraryEntryRequest {
            id: None,
            media_kind,
            tmdb_id: None,
            external_id: (!const_id.is_empty()).then(|| const_id.to_owned()),
            title: title.to_owned(),
            poster_path: None,
            backdrop_path: None,
            status,
            rating,
            episodes_watched: if media_kind == MediaKind::Movie
                && status == LibraryStatus::Completed
            {
                1
            } else {
                0
            },
            total_episodes: None,
            runtime_mins,
            genres,
            next_air_date: None,
            notes: None,
            source: Some("imdb".to_owned()),
        });
    }

    Ok((out, skipped, errors))
}

fn classify_imdb_title_type(title_type: &str) -> MediaKind {
    match title_type.trim() {
        "tvmovie" | "tv movie" | "movie" | "short" | "video" => MediaKind::Movie,
        t if t.contains("tv") || t.contains("series") || t.contains("episode") => MediaKind::Tv,
        _ => MediaKind::Movie,
    }
}

fn parse_letterboxd_csv(raw: &str) -> Result<ParsedBatch> {
    let rows = parse_csv_rows_strict(raw)?;
    if rows.is_empty() {
        return Err(LibraryError::Import(
            "Letterboxd CSV file is empty".to_owned(),
        ));
    }
    let map = header_index_map(&rows[0]);
    if !map.contains_key("name") {
        return Err(LibraryError::Import(
            "Letterboxd CSV missing required Name column".to_owned(),
        ));
    }

    let is_watchlist_only = !map.contains_key("rating") && !map.contains_key("watched date");
    let mut out = Vec::new();
    let mut skipped = 0usize;
    let mut errors = Vec::new();

    for (line_idx, row) in rows.iter().enumerate().skip(1) {
        let name = col(row, &map, &["name"]);
        if name.is_empty() {
            skipped += 1;
            errors.push(format!(
                "Letterboxd row {} skipped: empty Name",
                line_idx + 1
            ));
            continue;
        }
        let uri = col(row, &map, &["letterboxd uri"]);
        let year = col(row, &map, &["year"]);
        let rating = col(row, &map, &["rating"])
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 5.0)
            .map(|stars| (stars * 2.0).round().clamp(1.0, 10.0) as u8);

        let status = if is_watchlist_only {
            LibraryStatus::PlanToWatch
        } else {
            LibraryStatus::Completed
        };

        let ext_id = if !uri.is_empty() {
            Some(uri.to_owned())
        } else if !year.is_empty() {
            Some(format!("lb:{}:{}", name.to_ascii_lowercase(), year))
        } else {
            None
        };

        out.push(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: None,
            external_id: ext_id,
            title: name.to_owned(),
            poster_path: None,
            backdrop_path: None,
            status,
            rating,
            episodes_watched: if status == LibraryStatus::Completed {
                1
            } else {
                0
            },
            total_episodes: Some(1),
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: None,
            notes: (!year.is_empty()).then(|| format!("Year: {year}")),
            source: Some("letterboxd".to_owned()),
        });
    }

    Ok((out, skipped, errors))
}

fn parse_mal_xml(raw: &str) -> Result<ParsedBatch> {
    let blocks = extract_xml_blocks(raw, "anime")?;
    if blocks.is_empty() {
        return Err(LibraryError::Import(
            "MyAnimeList XML contained no <anime> entries".to_owned(),
        ));
    }

    let mut out = Vec::new();
    let mut skipped = 0usize;
    let mut errors = Vec::new();

    for block in blocks {
        let title = extract_xml_tag(&block, "series_title");
        if title.is_empty() {
            skipped += 1;
            errors.push("Skipped MAL <anime> block missing <series_title>".to_owned());
            continue;
        }

        let mal_id = extract_xml_tag(&block, "series_animedb_id");
        let series_type = extract_xml_tag(&block, "series_type");
        let media_kind = if series_type.eq_ignore_ascii_case("movie") {
            MediaKind::Movie
        } else {
            MediaKind::Tv
        };
        let total_episodes = extract_xml_tag(&block, "series_episodes")
            .parse::<u32>()
            .ok()
            .filter(|v| *v > 0);
        let episodes_watched = extract_xml_tag(&block, "my_watched_episodes")
            .parse::<u32>()
            .unwrap_or(0);
        let rating = extract_xml_tag(&block, "my_score")
            .parse::<u8>()
            .ok()
            .filter(|v| *v > 0 && *v <= 10);
        let status_raw = extract_xml_tag(&block, "my_status");
        let status = map_mal_status(&status_raw);

        out.push(UpsertLibraryEntryRequest {
            id: None,
            media_kind,
            tmdb_id: None,
            external_id: (!mal_id.is_empty()).then(|| format!("mal:{mal_id}")),
            title,
            poster_path: None,
            backdrop_path: None,
            status,
            rating,
            episodes_watched,
            total_episodes,
            runtime_mins: if media_kind == MediaKind::Tv {
                Some(24)
            } else {
                None
            },
            genres: vec!["Anime".to_owned()],
            next_air_date: None,
            notes: None,
            source: Some("mal".to_owned()),
        });
    }

    Ok((out, skipped, errors))
}

fn map_mal_status(raw: &str) -> LibraryStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        // Official MyAnimeList XML exports encode my_status numerically:
        // 1=watching, 2=completed, 3=on-hold, 4=dropped, 6=plan to watch.
        "watching" | "current" | "1" => LibraryStatus::Watching,
        "completed" | "2" => LibraryStatus::Completed,
        "on-hold" | "on hold" | "paused" | "3" => LibraryStatus::OnHold,
        "dropped" | "4" => LibraryStatus::Dropped,
        "plan to watch" | "plantowatch" | "6" => LibraryStatus::PlanToWatch,
        _ => LibraryStatus::PlanToWatch,
    }
}

/// Finds all top-level `<tag ...>...</tag>` inner contents, ignoring comments and CDATA boundaries.
fn extract_xml_blocks(raw: &str, tag: &str) -> Result<Vec<String>> {
    let mut blocks = Vec::new();
    let mut pos = 0usize;
    let bytes = raw.as_bytes();

    while pos < bytes.len() {
        if raw[pos..].starts_with("<!--") {
            let Some(end) = raw[pos + 4..].find("-->") else {
                return Err(LibraryError::Import("Unclosed XML comment".to_owned()));
            };
            pos += 4 + end + 3;
            continue;
        }
        if raw[pos..].starts_with("<![CDATA[") {
            let Some(end) = raw[pos + 9..].find("]]>") else {
                return Err(LibraryError::Import(
                    "Unclosed XML CDATA section".to_owned(),
                ));
            };
            pos += 9 + end + 3;
            continue;
        }
        if let Some((tag_end, self_closing)) = match_open_tag(&raw[pos..], tag) {
            if self_closing {
                pos += tag_end;
                continue;
            }
            let content_start = pos + tag_end;
            let (content_end, next_pos) = find_closing_tag(raw, content_start, tag)?;
            if blocks.len() >= MAX_IMPORT_ROWS {
                return Err(LibraryError::Import(format!(
                    "XML exceeds maximum allowed entry limit of {MAX_IMPORT_ROWS}"
                )));
            }
            blocks.push(raw[content_start..content_end].to_owned());
            pos = next_pos;
            continue;
        }
        let ch_len = raw[pos..].chars().next().map_or(1, char::len_utf8);
        pos += ch_len;
    }

    Ok(blocks)
}

fn match_open_tag(slice: &str, tag: &str) -> Option<(usize, bool)> {
    let rest = slice.strip_prefix('<')?;
    let after_name = rest.strip_prefix(tag)?;
    let first = after_name.chars().next()?;
    if first != '>' && first != '/' && !first.is_ascii_whitespace() {
        return None;
    }
    let mut in_quote: Option<char> = None;
    for (idx, ch) in after_name.char_indices() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
        } else if ch == '>' {
            let before = after_name[..idx].trim_end();
            let self_closing = before.ends_with('/');
            return Some((1 + tag.len() + idx + 1, self_closing));
        }
    }
    None
}

fn find_closing_tag(raw: &str, start: usize, tag: &str) -> Result<(usize, usize)> {
    let mut pos = start;
    while pos < raw.len() {
        if raw[pos..].starts_with("<!--") {
            let Some(end) = raw[pos + 4..].find("-->") else {
                return Err(LibraryError::Import("Unclosed XML comment".to_owned()));
            };
            pos += 4 + end + 3;
            continue;
        }
        if raw[pos..].starts_with("<![CDATA[") {
            let Some(end) = raw[pos + 9..].find("]]>") else {
                return Err(LibraryError::Import(
                    "Unclosed XML CDATA section".to_owned(),
                ));
            };
            pos += 9 + end + 3;
            continue;
        }
        if let Some(rest) = raw[pos..].strip_prefix("</") {
            if let Some(after_name) = rest.strip_prefix(tag) {
                if let Some(close_rel) = after_name.find('>') {
                    if after_name[..close_rel].trim().is_empty() {
                        return Ok((pos, pos + 2 + tag.len() + close_rel + 1));
                    }
                }
            }
        }
        let ch_len = raw[pos..].chars().next().map_or(1, char::len_utf8);
        pos += ch_len;
    }
    Err(LibraryError::Import(format!(
        "Malformed <{tag}> element without closing tag"
    )))
}

fn extract_xml_tag(block: &str, tag: &str) -> String {
    let mut pos = 0usize;
    while pos < block.len() {
        if block[pos..].starts_with("<!--") {
            if let Some(end) = block[pos + 4..].find("-->") {
                pos += 4 + end + 3;
                continue;
            }
            return String::new();
        }
        if block[pos..].starts_with("<![CDATA[") {
            if let Some(end) = block[pos + 9..].find("]]>") {
                pos += 9 + end + 3;
                continue;
            }
            return String::new();
        }
        if let Some((tag_end, self_closing)) = match_open_tag(&block[pos..], tag) {
            if self_closing {
                return String::new();
            }
            let content_start = pos + tag_end;
            let Ok((content_end, _)) = find_closing_tag(block, content_start, tag) else {
                return String::new();
            };
            return extract_xml_inner_text(&block[content_start..content_end]);
        }
        let ch_len = block[pos..].chars().next().map_or(1, char::len_utf8);
        pos += ch_len;
    }
    String::new()
}

fn extract_xml_inner_text(inner: &str) -> String {
    let mut out = String::new();
    let mut pos = 0usize;
    while pos < inner.len() {
        if inner[pos..].starts_with("<![CDATA[") {
            if let Some(end) = inner[pos + 9..].find("]]>") {
                out.push_str(&inner[pos + 9..pos + 9 + end]);
                pos += 9 + end + 3;
                continue;
            }
            break;
        }
        if inner[pos..].starts_with("<!--") {
            if let Some(end) = inner[pos + 4..].find("-->") {
                pos += 4 + end + 3;
                continue;
            }
            break;
        }
        if let Some(next_special) = inner[pos..].find('<') {
            out.push_str(&decode_xml_entities(&inner[pos..pos + next_special]));
            pos += next_special;
            if !inner[pos..].starts_with("<![CDATA[") && !inner[pos..].starts_with("<!--") {
                // Skip nested markup if present.
                if let Some(close) = inner[pos..].find('>') {
                    pos += close + 1;
                } else {
                    break;
                }
            }
        } else {
            out.push_str(&decode_xml_entities(&inner[pos..]));
            break;
        }
    }
    out.trim().to_owned()
}

fn decode_xml_entities(raw: &str) -> String {
    // Longest valid entity is `&#x10FFFF;` (8 body bytes); bounding the scan keeps
    // malicious titles full of bare `&` characters linear instead of O(n^2).
    const MAX_XML_ENTITY_LEN: usize = 16;
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];
        let entity_end = after_amp
            .char_indices()
            .take(MAX_XML_ENTITY_LEN + 1)
            .find(|&(idx, ch)| ch == ';' && idx <= MAX_XML_ENTITY_LEN);
        if let Some((semi_idx, _)) = entity_end {
            let entity = &after_amp[..semi_idx];
            if let Some(decoded) = decode_single_xml_entity(entity) {
                out.push(decoded);
                rest = &after_amp[semi_idx + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn decode_single_xml_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16).ok()?;
            (code != 0).then(|| char::from_u32(code)).flatten()
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..].parse::<u32>().ok()?;
            (code != 0).then(|| char::from_u32(code)).flatten()
        }
        _ => None,
    }
}
