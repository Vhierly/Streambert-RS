use std::collections::HashMap;

use streambert_core::discover::MediaKind;

use crate::error::{LibraryError, Result};
use crate::store::LibraryStore;
use crate::types::{ImportFormat, ImportSummary, LibraryStatus, UpsertLibraryEntryRequest};

/// Imports IMDb CSV, Letterboxd CSV, or MyAnimeList XML content into [`LibraryStore`].
pub fn import_into_store(
    store: &LibraryStore,
    format: ImportFormat,
    content: &str,
) -> Result<ImportSummary> {
    let (parsed, mut skipped, mut errors) = match format {
        ImportFormat::ImdbCsv => parse_imdb_csv(content)?,
        ImportFormat::LetterboxdCsv => parse_letterboxd_csv(content)?,
        ImportFormat::MalXml => parse_mal_xml(content)?,
    };

    let mut imported = 0usize;
    let mut updated = 0usize;

    for req in parsed {
        let key = req.canonical_id();
        let existed = store.get_entry(&key)?.is_some();
        match store.upsert_entry(req) {
            Ok(_) => {
                if existed {
                    updated += 1;
                } else {
                    imported += 1;
                }
            }
            Err(err) => {
                skipped += 1;
                errors.push(err.to_string());
            }
        }
    }

    Ok(ImportSummary {
        format,
        imported,
        updated,
        skipped,
        errors,
    })
}

type ParsedBatch = (Vec<UpsertLibraryEntryRequest>, usize, Vec<String>);

/// Parses an RFC 4180 CSV export into rows of columns, stripping a leading UTF-8 BOM.
pub fn parse_csv_rows(raw: &str) -> Vec<Vec<String>> {
    let input = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut rows = Vec::new();
    let mut current_row = Vec::new();
    let mut current_field = String::new();
    let mut chars = input.chars().peekable();
    let mut in_quotes = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current_field.push(ch);
            }
        } else {
            match ch {
                '"' if current_field.is_empty() => {
                    in_quotes = true;
                }
                ',' => {
                    current_row.push(std::mem::take(&mut current_field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    current_row.push(std::mem::take(&mut current_field));
                    if !(current_row.len() == 1 && current_row[0].is_empty()) {
                        rows.push(std::mem::take(&mut current_row));
                    } else {
                        current_row.clear();
                    }
                }
                '\n' => {
                    current_row.push(std::mem::take(&mut current_field));
                    if !(current_row.len() == 1 && current_row[0].is_empty()) {
                        rows.push(std::mem::take(&mut current_row));
                    } else {
                        current_row.clear();
                    }
                }
                other => current_field.push(other),
            }
        }
    }

    if !current_field.is_empty() || !current_row.is_empty() {
        current_row.push(current_field);
        if !(current_row.len() == 1 && current_row[0].is_empty()) {
            rows.push(current_row);
        }
    }

    rows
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
    let rows = parse_csv_rows(raw);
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
        let media_kind = if title_type.contains("tv") || title_type.contains("series") {
            MediaKind::Tv
        } else {
            MediaKind::Movie
        };
        let rating = col(row, &map, &["your rating"])
            .parse::<f64>()
            .ok()
            .filter(|v| *v > 0.0)
            .map(|v| v.round().clamp(1.0, 10.0) as u8);
        let runtime_mins = col(row, &map, &["runtime (mins)", "runtime"])
            .parse::<u32>()
            .ok();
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
            status: LibraryStatus::Completed,
            rating,
            episodes_watched: if media_kind == MediaKind::Movie { 1 } else { 0 },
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

fn parse_letterboxd_csv(raw: &str) -> Result<ParsedBatch> {
    let rows = parse_csv_rows(raw);
    if rows.is_empty() {
        return Err(LibraryError::Import("Letterboxd CSV file is empty".to_owned()));
    }
    let map = header_index_map(&rows[0]);
    if !map.contains_key("name") {
        return Err(LibraryError::Import(
            "Letterboxd CSV missing required Name column".to_owned(),
        ));
    }

    let mut out = Vec::new();
    let mut skipped = 0usize;
    let mut errors = Vec::new();

    for (line_idx, row) in rows.iter().enumerate().skip(1) {
        let name = col(row, &map, &["name"]);
        if name.is_empty() {
            skipped += 1;
            errors.push(format!("Letterboxd row {} skipped: empty Name", line_idx + 1));
            continue;
        }
        let uri = col(row, &map, &["letterboxd uri"]);
        let year = col(row, &map, &["year"]);
        let rating = col(row, &map, &["rating"])
            .parse::<f64>()
            .ok()
            .filter(|v| *v > 0.0)
            .map(|stars| (stars * 2.0).round().clamp(1.0, 10.0) as u8);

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
            status: LibraryStatus::Completed,
            rating,
            episodes_watched: 1,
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
    if !raw.contains("<anime>") {
        return Err(LibraryError::Import(
            "MyAnimeList XML contained no <anime> entries".to_owned(),
        ));
    }

    let mut out = Vec::new();
    let mut skipped = 0usize;
    let mut errors = Vec::new();
    let mut rest = raw;

    while let Some(start) = rest.find("<anime>") {
        let after_start = &rest[start + "<anime>".len()..];
        let Some(end) = after_start.find("</anime>") else {
            skipped += 1;
            errors.push("Malformed <anime> element without closing tag".to_owned());
            break;
        };
        let block = &after_start[..end];
        rest = &after_start[end + "</anime>".len()..];

        let title = extract_xml_tag(block, "series_title");
        if title.is_empty() {
            skipped += 1;
            errors.push("Skipped MAL <anime> block missing <series_title>".to_owned());
            continue;
        }

        let mal_id = extract_xml_tag(block, "series_animedb_id");
        let total_episodes = extract_xml_tag(block, "series_episodes")
            .parse::<u32>()
            .ok()
            .filter(|v| *v > 0);
        let episodes_watched = extract_xml_tag(block, "my_watched_episodes")
            .parse::<u32>()
            .unwrap_or(0);
        let rating = extract_xml_tag(block, "my_score")
            .parse::<u8>()
            .ok()
            .filter(|v| *v > 0)
            .map(|v| v.clamp(1, 10));
        let status_raw = extract_xml_tag(block, "my_status");
        let status = map_mal_status(&status_raw);

        out.push(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: None,
            external_id: (!mal_id.is_empty()).then(|| format!("mal:{mal_id}")),
            title,
            poster_path: None,
            backdrop_path: None,
            status,
            rating,
            episodes_watched,
            total_episodes,
            runtime_mins: Some(24),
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
        "watching" | "current" => LibraryStatus::Watching,
        "completed" => LibraryStatus::Completed,
        "on-hold" | "on hold" | "paused" => LibraryStatus::OnHold,
        "dropped" => LibraryStatus::Dropped,
        _ => LibraryStatus::PlanToWatch,
    }
}

fn extract_xml_tag(block: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let Some(start) = block.find(&open) else {
        return String::new();
    };
    let after = &block[start + open.len()..];
    let Some(end) = after.find(&close) else {
        return String::new();
    };
    let inner = after[..end].trim();
    if let Some(stripped) = inner.strip_prefix("<![CDATA[") {
        if let Some(cdata_end) = stripped.strip_suffix("]]>") {
            return cdata_end.trim().to_owned();
        }
    }
    decode_xml_entities(inner)
}

fn decode_xml_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#039;", "'")
}
