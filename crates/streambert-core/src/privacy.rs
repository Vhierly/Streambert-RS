use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{CoreError, Result};
use crate::storage::Storage;

pub const PRIVACY_SETTINGS_KEY: &str = "privacy_filter_settings";
pub const PRIVACY_STATS_KEY: &str = "privacy_block_stats";
pub const MAX_RECENT_BLOCKED: usize = 25;

/// Curated list of ad, popunder, telemetry, and tracker domains blocked at the request layer.
pub const BUILTIN_BLOCKED_DOMAINS: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "google-analytics.com",
    "googletagmanager.com",
    "adnxs.com",
    "adsrvr.org",
    "taboola.com",
    "outbrain.com",
    "criteo.com",
    "pubmatic.com",
    "rubiconproject.com",
    "scorecardresearch.com",
    "quantserve.com",
    "hotjar.com",
    "mixpanel.com",
    "segment.io",
    "amplitude.com",
    "clarity.ms",
    "facebook.net",
    "connect.facebook.net",
    "pixel.advertising.com",
    "popads.net",
    "popcash.net",
    "propellerads.com",
    "exoclick.com",
    "juicyads.com",
    "adsterra.com",
    "hilltopads.net",
    "monetag.com",
    "mgid.com",
    "revcontent.com",
    "openx.net",
    "casalemedia.com",
    "amazon-adsystem.com",
    "ads.twitter.com",
    "bat.bing.com",
    "mc.yandex.ru",
    "sentry.io",
    "bugsnag.com",
    "newrelic.com",
    "nr-data.net",
    "fullstory.com",
    "datadoghq.com",
    "optimizely.com",
];

fn default_enabled() -> bool {
    true
}

/// Persisted configuration for the request-level ad and tracker filter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrivacyFilterSettings {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub custom_blocked_domains: Vec<String>,
}

impl Default for PrivacyFilterSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            custom_blocked_domains: Vec::new(),
        }
    }
}

impl PrivacyFilterSettings {
    /// Lowercases, deduplicates, and strips scheme/path/port/wildcard prefixes from custom rules.
    pub fn normalize(&self) -> Self {
        let mut seen = HashSet::new();
        let mut cleaned = Vec::new();
        for raw in &self.custom_blocked_domains {
            if let Some(domain) = normalize_domain_rule(raw) {
                if seen.insert(domain.clone()) {
                    cleaned.push(domain);
                }
            }
        }
        Self {
            enabled: self.enabled,
            custom_blocked_domains: cleaned,
        }
    }

    /// Loads persisted privacy filter settings or returns defaults.
    pub fn load(storage: &Storage) -> Result<Self> {
        let loaded = storage
            .get_setting::<Self>(PRIVACY_SETTINGS_KEY)?
            .unwrap_or_default();
        Ok(loaded.normalize())
    }

    /// Normalizes and persists privacy filter settings.
    pub fn save(&self, storage: &Storage) -> Result<Self> {
        let normalized = self.normalize();
        storage.set_setting(PRIVACY_SETTINGS_KEY, &normalized)?;
        Ok(normalized)
    }
}

/// One blocked request entry stored in the recent-blocked ring buffer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlockedRequestEntry {
    pub domain: String,
    pub reason: String,
    pub blocked_at: i64,
}

/// Persisted request-level ad/tracker block counters and recent-blocked log.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct StoredPrivacyStats {
    #[serde(default)]
    pub blocked_total: u64,
    #[serde(default)]
    pub recent_blocked: Vec<BlockedRequestEntry>,
}

/// Privacy filter statistics and active rule state exposed to the UI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrivacyBlockStats {
    pub enabled: bool,
    pub blocked_total: u64,
    pub builtin_rule_count: usize,
    pub custom_domains: Vec<String>,
    pub recent_blocked: Vec<BlockedRequestEntry>,
}

/// Result returned when evaluating one outgoing URL against the privacy filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterDecision {
    Allowed,
    Blocked { domain: String, reason: String },
}

/// Stateless evaluator matching hostnames against built-in and custom domain rules.
pub struct PrivacyFilter;

impl PrivacyFilter {
    /// Evaluates whether a URL should be allowed or blocked.
    pub fn evaluate_url(settings: &PrivacyFilterSettings, raw_url: &str) -> FilterDecision {
        if !settings.enabled {
            return FilterDecision::Allowed;
        }
        let normalized_custom: Vec<String> = settings
            .custom_blocked_domains
            .iter()
            .filter_map(|rule| normalize_domain_rule(rule))
            .collect();
        evaluate_url_with_normalized_rules(&normalized_custom, raw_url)
    }
}

fn evaluate_url_with_normalized_rules(
    normalized_custom: &[String],
    raw_url: &str,
) -> FilterDecision {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return FilterDecision::Allowed;
    };
    if !matches!(parsed.scheme(), "http" | "https" | "udp" | "wss") {
        return FilterDecision::Allowed;
    }
    let Some(host_raw) = parsed.host_str() else {
        return FilterDecision::Allowed;
    };
    let decoded_host = crate::url_guard::decode_percent_utf8(host_raw);
    let host = match url::Host::parse(&decoded_host) {
        Ok(url::Host::Domain(dom)) => dom.trim_end_matches('.').to_ascii_lowercase(),
        Ok(url::Host::Ipv4(v4)) => v4.to_string(),
        Ok(url::Host::Ipv6(v6)) => v6.to_string(),
        Err(_) => host_raw.trim_end_matches('.').to_ascii_lowercase(),
    };
    if host.is_empty() {
        return FilterDecision::Allowed;
    }

    for clean_rule in normalized_custom {
        if domain_matches(&host, clean_rule) {
            return FilterDecision::Blocked {
                domain: host,
                reason: "Custom blocklist".to_owned(),
            };
        }
    }

    for rule in BUILTIN_BLOCKED_DOMAINS {
        if domain_matches(&host, rule) {
            return FilterDecision::Blocked {
                domain: host,
                reason: "Built-in ad/tracker filter".to_owned(),
            };
        }
    }

    FilterDecision::Allowed
}

/// Evaluates `raw_urls` against pre-normalized rules and persists all blocked stats in one transaction.
pub fn check_and_record_urls(
    storage: &Storage,
    settings: &PrivacyFilterSettings,
    raw_urls: &[&str],
    now_unix: i64,
) -> Result<Vec<FilterDecision>> {
    if !settings.enabled || raw_urls.is_empty() {
        return Ok(vec![FilterDecision::Allowed; raw_urls.len()]);
    }
    let normalized_custom: Vec<String> = settings
        .custom_blocked_domains
        .iter()
        .filter_map(|rule| normalize_domain_rule(rule))
        .collect();
    let mut decisions = Vec::with_capacity(raw_urls.len());
    let mut blocked_entries = Vec::new();
    for &raw_url in raw_urls {
        let decision = evaluate_url_with_normalized_rules(&normalized_custom, raw_url);
        if let FilterDecision::Blocked {
            ref domain,
            ref reason,
        } = decision
        {
            blocked_entries.push(BlockedRequestEntry {
                domain: domain.clone(),
                reason: reason.clone(),
                blocked_at: now_unix,
            });
        }
        decisions.push(decision);
    }
    if !blocked_entries.is_empty() {
        storage.update_setting::<serde_json::Value, _>(PRIVACY_STATS_KEY, |raw| {
            let mut stored: StoredPrivacyStats =
                serde_json::from_value(raw.take()).unwrap_or_default();
            stored.blocked_total = stored
                .blocked_total
                .saturating_add(blocked_entries.len() as u64);
            for entry in blocked_entries {
                stored.recent_blocked.insert(0, entry);
            }
            stored.recent_blocked.truncate(MAX_RECENT_BLOCKED);
            *raw = serde_json::to_value(&stored).unwrap_or_default();
        })?;
    }
    Ok(decisions)
}

/// Evaluates `raw_url` and increments persistent block counters when blocked.
pub fn check_and_record_url(
    storage: &Storage,
    settings: &PrivacyFilterSettings,
    raw_url: &str,
    now_unix: i64,
) -> Result<FilterDecision> {
    let mut results = check_and_record_urls(storage, settings, &[raw_url], now_unix)?;
    Ok(results.pop().unwrap_or(FilterDecision::Allowed))
}

/// Loads combined privacy settings and persistent block statistics.
pub fn load_privacy_stats(storage: &Storage) -> Result<PrivacyBlockStats> {
    let settings = PrivacyFilterSettings::load(storage)?;
    let stored = match storage.get_setting::<StoredPrivacyStats>(PRIVACY_STATS_KEY) {
        Ok(Some(stats)) => stats,
        Ok(None) | Err(CoreError::Parse(_)) => StoredPrivacyStats::default(),
        Err(err) => return Err(err),
    };
    Ok(PrivacyBlockStats {
        enabled: settings.enabled,
        blocked_total: stored.blocked_total,
        builtin_rule_count: BUILTIN_BLOCKED_DOMAINS.len(),
        custom_domains: settings.custom_blocked_domains,
        recent_blocked: stored.recent_blocked,
    })
}

/// Clears persistent block counters and recent blocked log entries.
pub fn reset_privacy_stats(storage: &Storage) -> Result<PrivacyBlockStats> {
    let empty = StoredPrivacyStats::default();
    storage.set_setting(PRIVACY_STATS_KEY, &empty)?;
    load_privacy_stats(storage)
}

fn domain_matches(host: &str, rule: &str) -> bool {
    host == rule
        || (host.len() > rule.len()
            && host.ends_with(rule)
            && host.as_bytes()[host.len() - rule.len() - 1] == b'.')
}

fn normalize_domain_rule(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }

    let candidate = if trimmed.contains("://") {
        Url::parse(&trimmed)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))?
    } else {
        trimmed
            .split('/')
            .next()
            .unwrap_or_default()
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned()
    };

    let clean = candidate
        .trim_start_matches("*.")
        .trim_matches('.')
        .to_owned();
    if clean.is_empty() || clean.contains('*') {
        return None;
    }
    let normalized = match url::Host::parse(&clean).ok()? {
        url::Host::Domain(dom) => dom.to_ascii_lowercase(),
        url::Host::Ipv4(v4) => v4.to_string(),
        url::Host::Ipv6(_) => return None,
    };
    if normalized.is_empty() || !normalized.contains('.') {
        return None;
    }
    Some(normalized)
}
