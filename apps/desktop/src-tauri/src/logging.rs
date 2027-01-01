use std::fmt::{self, Write as FmtWrite};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use tracing_core::field::{Field, Visit};
use tracing_core::{span, Event, Level, Metadata, Subscriber};

pub const LOG_FILE_NAME: &str = "streambert.log";
pub const MAX_IPC_ERROR_CHARS: usize = 512;
const DEFAULT_MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const DEFAULT_MAX_ROTATED_FILES: usize = 3;
const MAX_EXPORT_BYTES: usize = 2 * 1024 * 1024;

const TRUNCATION_MARKER: &str = "\n...[truncated]";

static INIT: OnceLock<()> = OnceLock::new();
static EXPORT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Exported diagnostic log bundle returned to the UI and saved under `logs/`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiagnosticLogExport {
    pub logs_text: String,
    pub saved_path: String,
    pub file_name: String,
    pub logs_dir: String,
    pub file_count: usize,
    pub line_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevelFilter {
    Off = 0,
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
    Trace = 5,
}

impl LogLevelFilter {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "error" => Some(Self::Error),
            "warn" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }

    fn allows(self, level: &Level) -> bool {
        let level_rank = match *level {
            Level::ERROR => 1,
            Level::WARN => 2,
            Level::INFO => 3,
            Level::DEBUG => 4,
            Level::TRACE => 5,
        };
        level_rank <= self as u8
    }
}

/// Target-aware `RUST_LOG` filter defaulting to `info` for `streambert*` and `warn` elsewhere.
#[derive(Debug, Clone)]
pub struct LogFilter {
    default_level: LogLevelFilter,
    has_bare_default: bool,
    rules: Vec<(String, LogLevelFilter)>,
}

impl LogFilter {
    pub fn parse(spec: Option<&str>) -> Self {
        let mut default_level = LogLevelFilter::Warn;
        let mut has_bare_default = false;
        let mut rules = Vec::new();

        if let Some(raw_spec) = spec {
            for part in raw_spec.split(',') {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some((target_raw, level_raw)) = trimmed.split_once('=') {
                    let target = target_raw.trim().trim_end_matches('*').trim();
                    if !target.is_empty() {
                        if let Some(level) = LogLevelFilter::parse(level_raw) {
                            rules.push((target.to_owned(), level));
                        }
                    }
                } else if let Some(level) = LogLevelFilter::parse(trimmed) {
                    default_level = level;
                    has_bare_default = true;
                }
            }
        }

        Self {
            default_level,
            has_bare_default,
            rules,
        }
    }

    pub fn enabled_for(&self, target: &str, level: &Level) -> bool {
        self.effective_level(target).allows(level)
    }

    fn effective_level(&self, target: &str) -> LogLevelFilter {
        let mut best: Option<(usize, LogLevelFilter)> = None;
        for (rule_target, rule_level) in &self.rules {
            if target_matches_prefix(target, rule_target) {
                let len = rule_target.len();
                if best.is_none_or(|(best_len, _)| len >= best_len) {
                    best = Some((len, *rule_level));
                }
            }
        }
        if let Some((_, level)) = best {
            return level;
        }
        if !self.has_bare_default && target_matches_prefix(target, "streambert") {
            return LogLevelFilter::Info;
        }
        self.default_level
    }
}

fn target_matches_prefix(target: &str, prefix: &str) -> bool {
    if target == prefix {
        return true;
    }
    let Some(rest) = target.strip_prefix(prefix) else {
        return false;
    };
    rest.starts_with("::") || rest.starts_with('_') || rest.starts_with('-')
}

/// Collapses control characters and whitespace, redacts secrets, and caps length for IPC/event errors.
pub fn sanitize_ipc_error(err: impl fmt::Display) -> String {
    let collapsed = err
        .to_string()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let redacted = redact_secrets(&collapsed);
    if redacted.chars().count() <= MAX_IPC_ERROR_CHARS {
        redacted
    } else {
        let mut truncated: String = redacted
            .chars()
            .take(MAX_IPC_ERROR_CHARS.saturating_sub(3))
            .collect();
        truncated.push_str("...");
        truncated
    }
}

/// Collapses control characters and redacts tokens, API keys, OAuth codes, and secrets.
pub fn redact_secrets(input: &str) -> String {
    let collapsed: String = input
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();

    let mut out = redact_bearer_tokens(&collapsed);
    out = redact_prefixed_tokens(&out);
    for key in [
        "access_token",
        "refresh_token",
        "client_secret",
        "code_verifier",
        "tmdb_read_token",
        "trakt-api-key",
        "trakt_api_key",
        "api_key",
        "apikey",
        "proxy-authorization",
        "authorization",
        "password",
        "secret",
        "token",
        "code",
    ] {
        out = redact_key_value_pattern(&out, key);
    }
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = find_ascii_case_insensitive(rest, "bearer ") {
        result.push_str(&rest[..pos + "bearer ".len()]);
        let after = &rest[pos + "bearer ".len()..];
        let token_len = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '&'))
            .unwrap_or(after.len());
        if token_len > 0 {
            result.push_str("[REDACTED]");
            rest = &after[token_len..];
        } else {
            rest = after;
        }
    }
    result.push_str(rest);
    result
}

fn redact_prefixed_tokens(input: &str) -> String {
    let mut out = input.to_owned();
    for prefix in ["github_pat_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        out = redact_single_prefix(&out, prefix);
    }
    out
}

fn redact_single_prefix(input: &str, prefix: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        let boundary_ok = pos == 0
            || !rest[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if !boundary_ok {
            result.push_str(&rest[..pos + prefix.len()]);
            rest = &rest[pos + prefix.len()..];
            continue;
        }
        let after_prefix = &rest[pos + prefix.len()..];
        let token_len = after_prefix
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after_prefix.len());
        if token_len > 0 {
            result.push_str(&rest[..pos]);
            result.push_str("[REDACTED]");
            rest = &after_prefix[token_len..];
        } else {
            result.push_str(&rest[..pos + prefix.len()]);
            rest = after_prefix;
        }
    }
    result.push_str(rest);
    result
}

fn redact_key_value_pattern(input: &str, key: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = find_ascii_case_insensitive(rest, key) {
        let boundary_ok = pos == 0
            || !rest[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !boundary_ok {
            result.push_str(&rest[..pos + key.len()]);
            rest = &rest[pos + key.len()..];
            continue;
        }

        let after_key = &rest[pos + key.len()..];
        let mut cursor = after_key;
        let key_quoted = if let Some(stripped) = cursor.strip_prefix('"') {
            cursor = stripped;
            true
        } else if let Some(stripped) = cursor.strip_prefix('\'') {
            cursor = stripped;
            true
        } else {
            false
        };
        let trimmed = cursor.trim_start_matches(' ');
        let sep = if trimmed.starts_with('=') {
            '='
        } else if trimmed.starts_with(':') {
            ':'
        } else {
            result.push_str(&rest[..pos + key.len()]);
            rest = after_key;
            continue;
        };

        // Avoid redacting prose like "exit code: 0" while keeping `code=...` and `"code":...`.
        if key == "code" && sep == ':' && !key_quoted {
            result.push_str(&rest[..pos + key.len()]);
            rest = after_key;
            continue;
        }

        let after_sep = trimmed[sep.len_utf8()..].trim_start_matches(' ');
        let prefix_len = rest.len() - after_sep.len();
        result.push_str(&rest[..prefix_len]);

        if let Some(quote) = after_sep.chars().next().filter(|c| *c == '"' || *c == '\'') {
            let inner = &after_sep[1..];
            let end = inner.find(quote).unwrap_or(inner.len());
            result.push(quote);
            result.push_str("[REDACTED]");
            if end < inner.len() {
                result.push(quote);
                rest = &inner[end + 1..];
            } else {
                rest = "";
            }
        } else {
            let end = if is_authorization_header_key(key) {
                authorization_value_end(after_sep)
            } else {
                after_sep
                    .find(|c: char| c.is_whitespace() || matches!(c, '&' | ',' | ';' | ')' | '}'))
                    .unwrap_or(after_sep.len())
            };
            result.push_str("[REDACTED]");
            rest = &after_sep[end..];
        }
    }
    result.push_str(rest);
    result
}

fn is_authorization_header_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("authorization") || key.eq_ignore_ascii_case("proxy-authorization")
}

fn authorization_value_end(value: &str) -> usize {
    let scheme_end = value
        .find(|c: char| c.is_whitespace() || matches!(c, '&' | ',' | ';' | ')' | '}'))
        .unwrap_or(value.len());

    // Digest headers are comma-separated parameter lists with embedded spaces and
    // quoted values; consume through the value terminator so nonce/response do not leak.
    if value[..scheme_end].eq_ignore_ascii_case("digest") {
        return digest_value_end(value);
    }

    if scheme_end == value.len() {
        return scheme_end;
    }

    let after_scheme = &value[scheme_end..];
    let credentials = after_scheme.trim_start_matches(char::is_whitespace);
    if credentials.len() == after_scheme.len() || credentials.is_empty() {
        return scheme_end;
    }

    let credentials_start = value.len() - credentials.len();
    let credentials_len = credentials
        .find(|c: char| c.is_whitespace() || matches!(c, '&' | ',' | ';' | ')' | '}'))
        .unwrap_or(credentials.len());
    credentials_start + credentials_len
}

fn digest_value_end(value: &str) -> usize {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut consumed = 0;
    for (idx, c) in value.char_indices() {
        let len = c.len_utf8();
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if matches!(c, '&' | ';' | ')' | '}') {
            return idx;
        }
        consumed = idx + len;
    }
    consumed
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h_bytes = haystack.as_bytes();
    let n_bytes = needle_lower.as_bytes();
    if n_bytes.is_empty() || h_bytes.len() < n_bytes.len() {
        return None;
    }
    h_bytes
        .windows(n_bytes.len())
        .position(|w| w.eq_ignore_ascii_case(n_bytes))
}

struct RotatingFileWriter {
    logs_dir: PathBuf,
    file_name: String,
    max_file_bytes: u64,
    max_rotated: usize,
    file: Option<File>,
    current_bytes: u64,
}

impl RotatingFileWriter {
    fn new(logs_dir: PathBuf, file_name: &str, max_file_bytes: u64, max_rotated: usize) -> Self {
        Self {
            logs_dir,
            file_name: file_name.to_owned(),
            max_file_bytes: max_file_bytes.max(128),
            max_rotated: max_rotated.max(1),
            file: None,
            current_bytes: 0,
        }
    }

    fn base_path(&self) -> PathBuf {
        self.logs_dir.join(&self.file_name)
    }

    fn rotated_path(&self, index: usize) -> PathBuf {
        self.logs_dir.join(format!("{}.{index}", self.file_name))
    }

    fn ensure_open(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            fs::create_dir_all(&self.logs_dir)?;
            let path = self.base_path();
            let file = OpenOptions::new().create(true).append(true).open(&path)?;
            self.current_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
            self.file = Some(file);
        }
        Ok(self.file.as_mut().expect("file opened above"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
        let oldest = self.rotated_path(self.max_rotated);
        if oldest.exists() {
            let _ = fs::remove_file(&oldest);
        }
        for idx in (1..self.max_rotated).rev() {
            let src = self.rotated_path(idx);
            if src.exists() {
                let dst = self.rotated_path(idx + 1);
                let _ = fs::remove_file(&dst);
                fs::rename(&src, &dst)?;
            }
        }
        let active = self.base_path();
        if active.exists() {
            let first_rotated = self.rotated_path(1);
            let _ = fs::remove_file(&first_rotated);
            fs::rename(&active, &first_rotated)?;
        }
        let fresh = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&active)?;
        self.current_bytes = 0;
        self.file = Some(fresh);
        Ok(())
    }

    fn write_line(&mut self, line: &str) -> io::Result<()> {
        self.ensure_open()?;
        let bytes_needed = line.len() as u64 + 1;
        if self.current_bytes > 0
            && self.current_bytes.saturating_add(bytes_needed) > self.max_file_bytes
        {
            self.rotate()?;
        }
        let file = self.ensure_open()?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()?;
        self.current_bytes = self.current_bytes.saturating_add(bytes_needed);
        Ok(())
    }
}

struct FieldVisitor {
    message: Option<String>,
    fields: String,
}

impl FieldVisitor {
    fn new() -> Self {
        Self {
            message: None,
            fields: String::new(),
        }
    }
}

impl Visit for FieldVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_owned());
        } else {
            let _ = write!(self.fields, " {}={value}", field.name());
        }
    }
}

/// Thread-safe `tracing_core::Subscriber` writing redacted events to rotating files.
pub struct RotatingSubscriber {
    filter: LogFilter,
    writer: Mutex<RotatingFileWriter>,
    next_span_id: AtomicU64,
    mirror_stderr: bool,
}

impl RotatingSubscriber {
    pub fn new(
        logs_dir: &Path,
        max_file_bytes: u64,
        max_rotated: usize,
        rust_log: Option<&str>,
        mirror_stderr: bool,
    ) -> Self {
        Self {
            filter: LogFilter::parse(rust_log),
            writer: Mutex::new(RotatingFileWriter::new(
                logs_dir.to_path_buf(),
                LOG_FILE_NAME,
                max_file_bytes,
                max_rotated,
            )),
            next_span_id: AtomicU64::new(1),
            mirror_stderr,
        }
    }
}

impl Subscriber for RotatingSubscriber {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.filter.enabled_for(metadata.target(), metadata.level())
    }

    fn new_span(&self, _span: &span::Attributes<'_>) -> span::Id {
        let id = self.next_span_id.fetch_add(1, Ordering::Relaxed).max(1);
        span::Id::from_u64(id)
    }

    fn record(&self, _span: &span::Id, _values: &span::Record<'_>) {}

    fn record_follows_from(&self, _span: &span::Id, _follows: &span::Id) {}

    fn event(&self, event: &Event<'_>) {
        let meta = event.metadata();
        if !self.enabled(meta) {
            return;
        }
        let mut visitor = FieldVisitor::new();
        event.record(&mut visitor);

        let body = match (visitor.message, visitor.fields.is_empty()) {
            (Some(msg), true) => msg,
            (Some(msg), false) => format!("{msg}{}", visitor.fields),
            (None, false) => visitor.fields.trim_start().to_owned(),
            (None, true) => String::new(),
        };
        let redacted_body = redact_secrets(&body);
        let ts = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let line = format!("{ts} {} {}: {redacted_body}", meta.level(), meta.target());

        if self.mirror_stderr {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "{line}");
        }

        if let Ok(mut guard) = self.writer.lock() {
            let _ = guard.write_line(&line);
        }
    }

    fn enter(&self, _span: &span::Id) {}

    fn exit(&self, _span: &span::Id) {}
}

/// Initializes the global rotating tracing subscriber idempotently.
pub fn init_logging(logs_dir: &Path) {
    let dir = logs_dir.to_path_buf();
    INIT.get_or_init(|| {
        let rust_log = std::env::var("RUST_LOG").ok();
        let subscriber = RotatingSubscriber::new(
            &dir,
            DEFAULT_MAX_FILE_BYTES,
            DEFAULT_MAX_ROTATED_FILES,
            rust_log.as_deref(),
            cfg!(debug_assertions),
        );
        let _ =
            tracing_core::dispatcher::set_global_default(tracing_core::Dispatch::new(subscriber));
    });
}

/// Collects active and rotated log files, re-redacts lines, and writes a diagnostic export file.
pub fn export_diagnostic_logs(
    logs_dir: &Path,
    app_version: &str,
) -> io::Result<DiagnosticLogExport> {
    fs::create_dir_all(logs_dir)?;

    let mut ordered_paths = Vec::new();
    for idx in (1..=DEFAULT_MAX_ROTATED_FILES).rev() {
        let rotated = logs_dir.join(format!("{LOG_FILE_NAME}.{idx}"));
        if rotated.is_file() {
            ordered_paths.push(rotated);
        }
    }
    let active = logs_dir.join(LOG_FILE_NAME);
    if active.is_file() {
        ordered_paths.push(active);
    }

    let file_count = ordered_paths.len();
    let mut lines: Vec<String> = Vec::new();
    for path in ordered_paths {
        let content = fs::read_to_string(&path)?;
        for raw_line in content.lines() {
            let clean = redact_secrets(raw_line);
            if !clean.trim().is_empty() {
                lines.push(clean);
            }
        }
    }

    let line_count = lines.len();

    let now = Utc::now();
    let mut header = format!(
        "# Streambert-RS Diagnostic Logs\n# Version: {app_version}\n# Exported: {}\n# Logs directory: {}\n",
        now.to_rfc3339_opts(SecondsFormat::Secs, true),
        logs_dir.to_string_lossy()
    );
    if header.len() + 1 > MAX_EXPORT_BYTES {
        header = truncate_to_char_boundary(&header, MAX_EXPORT_BYTES.saturating_sub(1)).to_owned();
    }
    let body_budget = MAX_EXPORT_BYTES.saturating_sub(header.len() + 1);
    let mut body = cap_tail_lines(&lines, body_budget);
    if body.is_empty() {
        const EMPTY_BODY: &str = "(no log entries recorded yet)";
        body = if EMPTY_BODY.len() <= body_budget {
            EMPTY_BODY.to_owned()
        } else {
            truncate_to_char_boundary(EMPTY_BODY, body_budget).to_owned()
        };
    }
    let logs_text = format!("{header}{body}\n");

    let sequence = EXPORT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let file_name = format!(
        "streambert-diagnostics-{}-{sequence:04}.log",
        now.format("%Y%m%d-%H%M%S-%3f")
    );
    let saved_path = logs_dir.join(&file_name);
    let tmp_path = logs_dir.join(format!(".{file_name}.tmp"));
    fs::write(&tmp_path, logs_text.as_bytes())?;
    if let Err(err) = fs::rename(&tmp_path, &saved_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(DiagnosticLogExport {
        logs_text,
        saved_path: saved_path.to_string_lossy().into_owned(),
        file_name,
        logs_dir: logs_dir.to_string_lossy().into_owned(),
        file_count,
        line_count,
    })
}

fn truncate_to_char_boundary(line: &str, max_bytes: usize) -> &str {
    let mut cut = max_bytes.min(line.len());
    while cut > 0 && !line.is_char_boundary(cut) {
        cut -= 1;
    }
    &line[..cut]
}

fn cap_tail_lines(lines: &[String], max_bytes: usize) -> String {
    if lines.is_empty() || max_bytes == 0 {
        return String::new();
    }
    let mut total = 0usize;
    let mut start = lines.len();
    for (idx, line) in lines.iter().enumerate().rev() {
        let separator = usize::from(idx + 1 < lines.len());
        let needed = line.len().saturating_add(separator);
        if total.saturating_add(needed) > max_bytes {
            if start == lines.len() {
                if max_bytes <= TRUNCATION_MARKER.len() {
                    return truncate_to_char_boundary(line, max_bytes).to_owned();
                }
                let budget = max_bytes - TRUNCATION_MARKER.len();
                let prefix = truncate_to_char_boundary(line, budget);
                return format!("{prefix}{TRUNCATION_MARKER}");
            }
            break;
        }
        total = total.saturating_add(needed);
        start = idx;
    }
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_defaults_to_info_for_streambert_and_warn_for_others() {
        let default_filter = LogFilter::parse(None);
        assert!(default_filter.enabled_for("streambert_desktop_lib::state", &Level::INFO));
        assert!(!default_filter.enabled_for("streambert_desktop_lib::state", &Level::DEBUG));
        assert!(default_filter.enabled_for("reqwest::connect", &Level::WARN));
        assert!(!default_filter.enabled_for("reqwest::connect", &Level::INFO));

        let custom_filter = LogFilter::parse(Some("streambert=debug,reqwest=trace"));
        assert!(custom_filter.enabled_for("streambert_desktop_lib::state", &Level::DEBUG));
        assert!(!custom_filter.enabled_for("streambert_desktop_lib::state", &Level::TRACE));
        assert!(custom_filter.enabled_for("reqwest::connect", &Level::TRACE));
        assert!(!custom_filter.enabled_for("hyper::proto", &Level::INFO));

        let global_debug = LogFilter::parse(Some("debug"));
        assert!(global_debug.enabled_for("hyper::proto", &Level::DEBUG));
        assert!(global_debug.enabled_for("streambert_core", &Level::DEBUG));
    }

    #[test]
    fn redact_secrets_strips_tokens_api_keys_and_oauth_codes() {
        let raw = "auth failed: Authorization: Bearer eyJ_secret_jwt \
            url=https://api.themoviedb.org/3/movie/1?api_key=tmdb_secret_99&language=en-US \
            trakt-api-key: trakt_secret_key \
            token=ghp_1234567890abcdef \
            {\"access_token\":\"acc_123\",\"refresh_token\":\"ref_456\"} \
            callback?code=oauth_code_789&state=ok \
            exit code: 0\r\nforged_line";
        let clean = redact_secrets(raw);
        assert!(!clean.contains("eyJ_secret_jwt"));
        assert!(!clean.contains("tmdb_secret_99"));
        assert!(!clean.contains("trakt_secret_key"));
        assert!(!clean.contains("ghp_1234567890abcdef"));
        assert!(!clean.contains("acc_123"));
        assert!(!clean.contains("ref_456"));
        assert!(!clean.contains("oauth_code_789"));
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\r'));
        assert!(clean.contains("exit code: 0"));
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn redact_secrets_fully_redacts_authorization_schemes_and_proxy_authorization() {
        let basic = redact_secrets("Authorization: Basic dXNlcjpwYXNz status=401");
        assert_eq!(basic, "Authorization: [REDACTED] status=401");

        let bearer = redact_secrets("Authorization: Bearer jwt-secret-token status=401");
        assert_eq!(bearer, "Authorization: [REDACTED] status=401");

        let digest = redact_secrets(
            "Proxy-Authorization: Digest username=\"Mufasa\", realm=\"test\", \
             nonce=\"nonce-secret\", response=\"digest-secret\"",
        );
        assert_eq!(digest, "Proxy-Authorization: [REDACTED]");

        let proxy_basic = redact_secrets("Proxy-Authorization: Basic cHJveHk6c2VjcmV0");
        assert_eq!(proxy_basic, "Proxy-Authorization: [REDACTED]");
    }

    #[test]
    fn diagnostic_export_redacts_authorization_and_proxy_authorization() {
        let temp = tempfile::tempdir().unwrap();
        let logs_dir = temp.path().join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        fs::write(
            logs_dir.join(LOG_FILE_NAME),
            "Authorization: Basic dXNlcjpwYXNz\n\
             Proxy-Authorization: Digest username=\"u\", response=\"digest-secret\"\n\
             Authorization: Bearer bearer-secret\n",
        )
        .unwrap();

        let exported = export_diagnostic_logs(&logs_dir, "0.6.6").unwrap();
        assert!(!exported.logs_text.contains("dXNlcjpwYXNz"));
        assert!(!exported.logs_text.contains("digest-secret"));
        assert!(!exported.logs_text.contains("bearer-secret"));
        assert!(!exported.logs_text.contains("Basic"));
        assert!(!exported.logs_text.contains("Digest"));
        assert!(!exported.logs_text.contains("Bearer"));
        assert!(exported.logs_text.contains("Authorization: [REDACTED]"));
        assert!(exported
            .logs_text
            .contains("Proxy-Authorization: [REDACTED]"));
    }

    #[test]
    fn rotating_subscriber_caps_file_size_rotates_and_redacts() {
        let temp = tempfile::tempdir().unwrap();
        let logs_dir = temp.path().join("logs");
        let subscriber =
            RotatingSubscriber::new(&logs_dir, 260, 3, Some("streambert=debug"), false);
        let dispatch = tracing_core::Dispatch::new(subscriber);

        tracing_core::dispatcher::with_default(&dispatch, || {
            for idx in 0..12 {
                tracing::info!(
                    target: "streambert_test",
                    attempt = idx,
                    "calling upstream with Bearer secret-token-{idx} and api_key=key-{idx}"
                );
            }
            tracing::info!(target: "third_party_crate", "should be filtered out");
        });

        let active = logs_dir.join(LOG_FILE_NAME);
        let rot1 = logs_dir.join(format!("{LOG_FILE_NAME}.1"));
        let rot2 = logs_dir.join(format!("{LOG_FILE_NAME}.2"));
        assert!(active.is_file());
        assert!(rot1.is_file());
        assert!(rot2.is_file());
        assert!(!logs_dir.join(format!("{LOG_FILE_NAME}.4")).exists());

        let exported = export_diagnostic_logs(&logs_dir, "0.6.6").unwrap();
        assert!(exported.file_count >= 2);
        assert!(exported.line_count > 0);
        assert!(!exported.logs_text.contains("secret-token-"));
        assert!(!exported.logs_text.contains("key-1"));
        assert!(!exported.logs_text.contains("should be filtered out"));
        assert!(exported.logs_text.contains("[REDACTED]"));
        assert!(PathBuf::from(&exported.saved_path).is_file());
    }

    #[test]
    fn diagnostic_export_names_are_unique_within_same_second() {
        let temp = tempfile::tempdir().unwrap();
        let logs_dir = temp.path().join("logs");
        fs::create_dir_all(&logs_dir).unwrap();

        fs::write(logs_dir.join(LOG_FILE_NAME), "first-entry\n").unwrap();
        let first = export_diagnostic_logs(&logs_dir, "0.6.6").unwrap();
        fs::write(logs_dir.join(LOG_FILE_NAME), "second-entry\n").unwrap();
        let second = export_diagnostic_logs(&logs_dir, "0.6.6").unwrap();

        assert_ne!(first.file_name, second.file_name);
        assert_ne!(first.saved_path, second.saved_path);
        assert!(PathBuf::from(&first.saved_path).is_file());
        assert!(PathBuf::from(&second.saved_path).is_file());
        let first_text = fs::read_to_string(&first.saved_path).unwrap();
        let second_text = fs::read_to_string(&second.saved_path).unwrap();
        assert!(first_text.contains("first-entry"));
        assert!(second_text.contains("second-entry"));
        assert_ne!(first_text, second_text);
    }

    #[test]
    fn diagnostic_exports_are_safe_to_run_concurrently() {
        let temp = tempfile::tempdir().unwrap();
        let logs_dir = temp.path().join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        fs::write(logs_dir.join(LOG_FILE_NAME), "concurrent-entry\n").unwrap();

        let mut handles = Vec::new();
        for _ in 0..8 {
            let dir = logs_dir.clone();
            handles.push(std::thread::spawn(move || {
                export_diagnostic_logs(&dir, "0.6.6").unwrap()
            }));
        }
        let exports: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let mut names: Vec<_> = exports.iter().map(|e| e.file_name.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), exports.len());
        for export in &exports {
            assert!(PathBuf::from(&export.saved_path).is_file());
            assert!(export.logs_text.contains("concurrent-entry"));
        }
        let leftover_tmp = fs::read_dir(&logs_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftover_tmp, 0);
    }

    #[test]
    fn diagnostic_export_total_size_never_exceeds_cap() {
        let temp = tempfile::tempdir().unwrap();
        let logs_dir = temp.path().join("logs");
        fs::create_dir_all(&logs_dir).unwrap();

        let line = "a".repeat(4095);
        let mut content = String::with_capacity(600 * 4096);
        for _ in 0..600 {
            content.push_str(&line);
            content.push('\n');
        }
        fs::write(logs_dir.join(LOG_FILE_NAME), content).unwrap();

        let exported = export_diagnostic_logs(&logs_dir, "0.6.6").unwrap();
        assert!(
            exported.logs_text.len() <= MAX_EXPORT_BYTES,
            "exported text {} exceeds total cap {}",
            exported.logs_text.len(),
            MAX_EXPORT_BYTES
        );
        let on_disk = fs::metadata(&exported.saved_path).unwrap().len() as usize;
        assert!(
            on_disk <= MAX_EXPORT_BYTES,
            "saved export {} exceeds total cap {}",
            on_disk,
            MAX_EXPORT_BYTES
        );
        assert!(exported
            .logs_text
            .contains("# Streambert-RS Diagnostic Logs"));
    }

    #[test]
    fn cap_tail_lines_truncates_single_oversized_line_within_budget() {
        let huge = format!("prefix-{}-suffix", "a".repeat(4096));
        let body = cap_tail_lines(&[huge], 512);
        assert!(body.len() <= 512, "body len {} exceeded budget", body.len());
        assert!(
            body.contains("truncated"),
            "missing truncation marker: {body}"
        );
        assert!(body.starts_with("prefix-"));
    }

    #[test]
    fn cap_tail_lines_truncates_utf8_without_splitting_codepoints() {
        let huge = "é".repeat(1024);
        let body = cap_tail_lines(&[huge], 301);
        assert!(body.len() <= 301);
        assert!(body.is_char_boundary(body.len()));
        assert!(body.contains("truncated"));
    }

    #[test]
    fn cap_tail_lines_keeps_newest_lines_under_budget() {
        let lines = vec!["old".to_owned(), "middle".to_owned(), "new".to_owned()];
        assert_eq!(cap_tail_lines(&lines, 100), "old\nmiddle\nnew");
        assert_eq!(cap_tail_lines(&lines, 10), "middle\nnew");
        assert_eq!(cap_tail_lines(&lines, 3), "new");
        assert_eq!(cap_tail_lines(&lines, 0), "");
    }

    #[test]
    fn filter_enables_all_four_domain_crates_by_default() {
        let default_filter = LogFilter::parse(None);
        let debug_filter = LogFilter::parse(Some("streambert=debug"));

        for target in [
            "streambert_core::doh::resolver",
            "streambert_media::ffmpeg",
            "streambert_downloads::http_dl",
            "streambert_library::oauth",
        ] {
            assert!(default_filter.enabled_for(target, &Level::WARN));
            assert!(default_filter.enabled_for(target, &Level::INFO));
            assert!(!default_filter.enabled_for(target, &Level::DEBUG));

            assert!(debug_filter.enabled_for(target, &Level::DEBUG));
            assert!(!debug_filter.enabled_for(target, &Level::TRACE));
        }
    }

    #[test]
    fn diagnostic_export_captures_domain_events_without_leaking_secrets() {
        struct FailingPrimarySecretStore;

        impl streambert_core::secrets::SecretStore for FailingPrimarySecretStore {
            fn get(
                &self,
                _key: &str,
            ) -> streambert_core::error::Result<Option<streambert_core::secrets::SecretString>>
            {
                Err(streambert_core::error::CoreError::SecretStore(
                    "simulated keyring outage".to_owned(),
                ))
            }

            fn set(&self, _key: &str, _value: &str) -> streambert_core::error::Result<()> {
                Err(streambert_core::error::CoreError::SecretStore(
                    "simulated keyring outage".to_owned(),
                ))
            }

            fn delete(&self, _key: &str) -> streambert_core::error::Result<()> {
                Err(streambert_core::error::CoreError::SecretStore(
                    "simulated keyring outage".to_owned(),
                ))
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let logs_dir = temp.path().join("logs");
        let subscriber = RotatingSubscriber::new(&logs_dir, 64 * 1024, 3, None, false);
        let dispatch = tracing_core::Dispatch::new(subscriber);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let secret_fallback = "super_secret_fallback_val_111";
        let secret_refresh = "super_secret_refresh_222";
        let secret_code = "super_secret_code_333";
        let secret_verifier = "super_secret_verifier_444";

        tracing_core::dispatcher::with_default(&dispatch, || {
            rt.block_on(async {
                // 1. streambert-core: primary keyring read failure falling back to local store.
                let fallback = streambert_core::secrets::MemorySecretStore::default();
                streambert_core::secrets::SecretStore::set(&fallback, "api_token", secret_fallback)
                    .unwrap();
                let composite = streambert_core::secrets::FallbackSecretStore::new(
                    FailingPrimarySecretStore,
                    fallback,
                );
                let recovered =
                    streambert_core::secrets::SecretStore::get(&composite, "api_token").unwrap();
                assert_eq!(
                    recovered.as_ref().map(|s| s.expose()),
                    Some(secret_fallback)
                );

                // 2. streambert-media: disallowed FFmpeg probe protocol warning.
                let probe = streambert_media::ffmpeg::probe_media_with_hint(
                    Path::new("nonexistent-ffmpeg"),
                    "concat:http://127.0.0.1/blocked",
                    false,
                )
                .await;
                assert!(probe.audio_tracks.is_empty());

                // 3 & 4. streambert-downloads + streambert-library against local wiremock server.
                let server = wiremock::MockServer::start().await;
                wiremock::Mock::given(wiremock::matchers::method("GET"))
                    .and(wiremock::matchers::path("/download.mp4"))
                    .respond_with(
                        wiremock::ResponseTemplate::new(500).set_body_string("upstream error"),
                    )
                    .mount(&server)
                    .await;
                wiremock::Mock::given(wiremock::matchers::method("POST"))
                    .and(wiremock::matchers::path("/oauth/token"))
                    .respond_with(wiremock::ResponseTemplate::new(401).set_body_json(
                        serde_json::json!({
                            "error": "invalid_grant",
                            "refresh_token": secret_refresh
                        }),
                    ))
                    .mount(&server)
                    .await;

                let http = reqwest::Client::new();
                let dl_store = std::sync::Arc::new(
                    streambert_downloads::DownloadStore::open_in_memory().unwrap(),
                );
                let now = Utc::now().timestamp();
                let job = streambert_downloads::DownloadJob {
                    id: "diag-dl-1".to_owned(),
                    title: "Diagnostic Test".to_owned(),
                    url: format!("{}/download.mp4", server.uri()),
                    referer: None,
                    kind: streambert_downloads::DownloadKind::Http,
                    status: streambert_downloads::DownloadStatus::Downloading,
                    media_kind: None,
                    tmdb_id: None,
                    season: None,
                    episode: None,
                    file_idx: None,
                    poster_path: None,
                    output_path: temp
                        .path()
                        .join("download.mp4")
                        .to_string_lossy()
                        .into_owned(),
                    bytes_downloaded: 0,
                    total_bytes: None,
                    segments_done: 0,
                    segments_total: None,
                    peers: 0,
                    speed_bps: 0,
                    retries: 0,
                    error_message: None,
                    etag: None,
                    last_modified: None,
                    created_at: now,
                    updated_at: now,
                };
                let (_tx, rx) =
                    tokio::sync::watch::channel(streambert_downloads::http_dl::ControlSignal::Run);
                let dl_res = streambert_downloads::http_dl::download_http_job_with_policy(
                    &http,
                    &dl_store,
                    job,
                    temp.path(),
                    None,
                    rx,
                    streambert_core::url_guard::UrlPolicy::AllowLoopbackForTests,
                )
                .await;
                assert!(dl_res.is_err());

                let lib_secrets = streambert_core::secrets::MemorySecretStore::default();
                streambert_core::secrets::SecretStore::set(
                    &lib_secrets,
                    "oauth_trakt_refresh",
                    secret_refresh,
                )
                .unwrap();
                let token_url = format!("{}/oauth/token", server.uri());
                let refresh_res = streambert_library::oauth::refresh_access_token(
                    streambert_library::types::SyncProvider::Trakt,
                    "diag-client-id",
                    &token_url,
                    &http,
                    &lib_secrets,
                )
                .await;
                assert!(refresh_res.is_err());

                let exchange_res = streambert_library::oauth::exchange_authorization_code(
                    streambert_library::types::SyncProvider::Trakt,
                    "diag-client-id",
                    secret_code,
                    secret_verifier,
                    "http://127.0.0.1:45555/callback",
                    &token_url,
                    &http,
                    &lib_secrets,
                )
                .await;
                assert!(exchange_res.is_err());
            });
        });

        let exported = export_diagnostic_logs(&logs_dir, "0.6.6").unwrap();
        assert!(exported.logs_text.contains("streambert_core::"));
        assert!(exported.logs_text.contains("streambert_media::"));
        assert!(exported.logs_text.contains("streambert_downloads::"));
        assert!(exported.logs_text.contains("streambert_library::"));
        assert!(!exported.logs_text.contains(secret_fallback));
        assert!(!exported.logs_text.contains(secret_refresh));
        assert!(!exported.logs_text.contains(secret_code));
        assert!(!exported.logs_text.contains(secret_verifier));
    }
}
