use serde::{Deserialize, Serialize};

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
    for block in trimmed.split("\n\n") {
        let lines: Vec<&str> = block.lines().map(str::trim_end).collect();
        if lines.is_empty() {
            continue;
        }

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
    if offset_secs.abs() < f64::EPSILON {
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

    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        if lines.is_empty() {
            continue;
        }
        let first = lines[0].trim();
        if first.starts_with("WEBVTT") || first.starts_with("NOTE") || first.starts_with("STYLE") {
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
    let start_norm = start.replace(',', ".");
    let end_norm = end.replace(',', ".");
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

        let parts: Vec<&str> = rest.splitn(text_idx + 1, ',').collect();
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
    for ch in text.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => result.push(ch),
            _ => {}
        }
    }
    result
}

fn strip_basic_html_font_tags(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => result.push(ch),
            _ => {}
        }
    }
    result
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
    let normalized = raw.trim().replace(',', ".");
    let parts: Vec<&str> = normalized.split(':').collect();
    match parts.as_slice() {
        [mm, ss] => {
            let m: f64 = mm.parse().ok()?;
            let s: f64 = ss.parse().ok()?;
            Some(m * 60.0 + s)
        }
        [hh, mm, ss] => {
            let h: f64 = hh.parse().ok()?;
            let m: f64 = mm.parse().ok()?;
            let s: f64 = ss.parse().ok()?;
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
