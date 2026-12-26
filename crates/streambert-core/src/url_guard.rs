use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;

use crate::error::{CoreError, Result};

/// Policy controlling whether loopback addresses (`127.0.0.0/8`, `::1`, `localhost`) are permitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlPolicy {
    PublicOnly,
    AllowLoopbackForTests,
}

impl UrlPolicy {
    /// Returns `true` when loopback targets are allowed (for offline wiremock tests).
    pub fn allows_loopback(self) -> bool {
        matches!(self, Self::AllowLoopbackForTests)
    }
}

/// Validates an HTTP or HTTPS URL against SSRF and syntax rules for the given [`UrlPolicy`].
pub fn validate_http_url(
    raw: &str,
    require_https: bool,
    policy: UrlPolicy,
) -> Result<reqwest::Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidConfig("URL must not be empty".to_owned()));
    }
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err(CoreError::InvalidConfig(
            "URL must not contain control characters".to_owned(),
        ));
    }

    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|err| CoreError::InvalidConfig(format!("invalid URL: {err}")))?;

    match parsed.scheme() {
        "https" => {}
        "http" if !require_https => {}
        "http" => {
            return Err(CoreError::InvalidConfig("URL must use https://".to_owned()));
        }
        other => {
            return Err(CoreError::InvalidConfig(format!(
                "unsupported URL scheme '{other}'"
            )));
        }
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(CoreError::InvalidConfig(
            "URL must not contain embedded credentials".to_owned(),
        ));
    }

    validate_parsed_host(&parsed, policy)?;

    Ok(parsed)
}

/// Validates a URL against SSRF, credential, control-character, and scheme allowlist rules.
pub fn validate_url_with_schemes(
    raw: &str,
    allowed_schemes: &[&str],
    policy: UrlPolicy,
) -> Result<reqwest::Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidConfig("URL must not be empty".to_owned()));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(CoreError::InvalidConfig(
            "URL must not contain control characters".to_owned(),
        ));
    }

    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|err| CoreError::InvalidConfig(format!("invalid URL: {err}")))?;

    let scheme = parsed.scheme();
    if !allowed_schemes
        .iter()
        .any(|s| s.eq_ignore_ascii_case(scheme))
    {
        return Err(CoreError::InvalidConfig(format!(
            "unsupported URL scheme '{scheme}'"
        )));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(CoreError::InvalidConfig(
            "URL must not contain embedded credentials".to_owned(),
        ));
    }

    validate_parsed_host(&parsed, policy)?;

    Ok(parsed)
}

/// Validates a BitTorrent tracker URL (`udp`, `http`, `https`, `wss`) against [`UrlPolicy`].
pub fn validate_tracker_url(raw: &str, policy: UrlPolicy) -> Result<reqwest::Url> {
    validate_url_with_schemes(raw, &["udp", "http", "https", "wss"], policy)
}

fn validate_parsed_host(parsed: &reqwest::Url, policy: UrlPolicy) -> Result<()> {
    let allow_loopback = policy.allows_loopback();
    let Some(host_str) = parsed.host_str().filter(|h| !h.is_empty()) else {
        return Err(CoreError::InvalidConfig(
            "URL must include a valid host".to_owned(),
        ));
    };

    // Re-parse host_str via url::Host::parse after percent-decoding UTF-8 so non-special schemes
    // (e.g. udp://) still normalize decimal/hex/shorthand IPv4, IPv6 literals, and IDNA punycode.
    let decoded_host = decode_percent_utf8(host_str);
    let host = url::Host::parse(&decoded_host).map_err(|err| {
        CoreError::InvalidConfig(format!("URL host '{host_str}' is invalid: {err}"))
    })?;

    match host {
        url::Host::Ipv4(v4) => {
            if is_forbidden_ip(IpAddr::V4(v4), allow_loopback) {
                return Err(CoreError::InvalidConfig(format!(
                    "URL target IP '{v4}' is not permitted"
                )));
            }
        }
        url::Host::Ipv6(v6) => {
            if is_forbidden_ip(IpAddr::V6(v6), allow_loopback) {
                return Err(CoreError::InvalidConfig(format!(
                    "URL target IP '{v6}' is not permitted"
                )));
            }
        }
        url::Host::Domain(domain) => {
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            if normalized.is_empty() {
                return Err(CoreError::InvalidConfig(
                    "URL host must not be empty".to_owned(),
                ));
            }
            if let Ok(ip) = normalized.parse::<IpAddr>() {
                if is_forbidden_ip(ip, allow_loopback) {
                    return Err(CoreError::InvalidConfig(format!(
                        "URL target IP '{ip}' is not permitted"
                    )));
                }
            } else if !allow_loopback && is_forbidden_hostname(&normalized) {
                return Err(CoreError::InvalidConfig(format!(
                    "URL host '{normalized}' is not permitted"
                )));
            }
        }
    }

    Ok(())
}

/// Returns `true` when `normalized_host` is a reserved local/internal hostname.
pub fn is_forbidden_hostname(normalized_host: &str) -> bool {
    normalized_host == "localhost"
        || normalized_host.ends_with(".localhost")
        || normalized_host.ends_with(".local")
        || normalized_host.ends_with(".internal")
        || normalized_host.ends_with(".localdomain")
        || normalized_host == "home.arpa"
        || normalized_host.ends_with(".home.arpa")
}

pub(crate) fn decode_percent_utf8(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Returns `true` when `ip` is in a non-public / reserved range (optionally permitting loopback).
pub fn is_forbidden_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4, allow_loopback),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6, allow_loopback),
    }
}

fn is_forbidden_ipv4(v4: Ipv4Addr, allow_loopback: bool) -> bool {
    let octets = v4.octets();
    if v4.is_loopback() {
        return !allow_loopback;
    }
    // 0.0.0.0/8 ("this network" / unspecified)
    if octets[0] == 0 {
        return true;
    }
    if v4.is_private() || v4.is_link_local() || v4.is_multicast() || v4.is_broadcast() {
        return true;
    }
    // 100.64.0.0/10 (CGNAT / Shared Address Space, RFC 6598)
    if octets[0] == 100 && (octets[1] & 0b1100_0000) == 64 {
        return true;
    }
    // 192.0.0.0/24 (IETF Protocol Assignments)
    if octets[0] == 192 && octets[1] == 0 && octets[2] == 0 {
        return true;
    }
    // 192.88.99.0/24 (deprecated 6to4 relay anycast)
    if octets[0] == 192 && octets[1] == 88 && octets[2] == 99 {
        return true;
    }
    // 192.0.2.0/24 (TEST-NET-1), 198.51.100.0/24 (TEST-NET-2), 203.0.113.0/24 (TEST-NET-3)
    if (octets[0] == 192 && octets[1] == 0 && octets[2] == 2)
        || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
    {
        return true;
    }
    // 198.18.0.0/15 (Benchmarking)
    if octets[0] == 198 && (octets[1] == 18 || octets[1] == 19) {
        return true;
    }
    // 240.0.0.0/4 (Reserved for future use)
    if octets[0] >= 240 {
        return true;
    }
    false
}

fn is_forbidden_ipv6(v6: Ipv6Addr, allow_loopback: bool) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_forbidden_ipv4(mapped, allow_loopback);
    }

    let segs = v6.segments();
    // Deprecated IPv4-compatible IPv6 (::w.x.y.z) excluding :: and ::1
    if segs[0..6] == [0, 0, 0, 0, 0, 0] && !(segs[6] == 0 && segs[7] <= 1) {
        let compat = Ipv4Addr::from(u32::from(segs[6]) << 16 | u32::from(segs[7]));
        return is_forbidden_ipv4(compat, allow_loopback);
    }

    if v6.is_loopback() {
        return !allow_loopback;
    }
    if v6.is_unspecified()
        || v6.is_multicast()
        || v6.is_unique_local()
        || v6.is_unicast_link_local()
    {
        return true;
    }
    // Deprecated site-local fec0::/10
    if (segs[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    // Documentation prefix 2001:db8::/32
    if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        return true;
    }
    // Discard-only 100::/64
    if segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 {
        return true;
    }
    // 64:ff9b::/32 (NAT64 well-known and local-use IPv4 translation prefixes)
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        return true;
    }
    // 2002::/16 (6to4, embeds an IPv4 address)
    if segs[0] == 0x2002 {
        return true;
    }
    // 2001::/32 (Teredo IPv6/IPv4 tunneling)
    if segs[0] == 0x2001 && segs[1] == 0x0000 {
        return true;
    }
    false
}

/// Validates a set of DNS-resolved IP addresses against [`UrlPolicy`].
pub fn validate_resolved_ips(ips: &[IpAddr], policy: UrlPolicy) -> Result<()> {
    let allow_loopback = policy.allows_loopback();
    if let Some(bad) = ips
        .iter()
        .copied()
        .find(|ip| is_forbidden_ip(*ip, allow_loopback))
    {
        return Err(CoreError::Dns(format!(
            "resolved IP '{bad}' is not permitted by URL policy"
        )));
    }
    Ok(())
}

/// Builds a `reqwest` redirect policy that caps hop count and validates every redirect target.
pub fn safe_redirect_policy(policy: UrlPolicy, max_hops: usize) -> Policy {
    safe_redirect_policy_with_https(policy, max_hops, false)
}

/// Builds a `reqwest` redirect policy that optionally requires HTTPS on every redirect target.
pub fn safe_redirect_policy_with_https(
    policy: UrlPolicy,
    max_hops: usize,
    require_https: bool,
) -> Policy {
    Policy::custom(move |attempt| {
        if attempt.previous().len() >= max_hops {
            return attempt.error(std::io::Error::other("too many HTTP redirects"));
        }
        if let Err(err) = validate_http_url(attempt.url().as_str(), require_https, policy) {
            return attempt.error(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                err.to_string(),
            ));
        }
        attempt.follow()
    })
}

/// DNS resolver enforcing [`UrlPolicy`] via [`validate_resolved_ips`] on system lookups.
#[derive(Debug, Clone, Copy)]
pub struct PolicyDnsResolver {
    policy: UrlPolicy,
}

impl PolicyDnsResolver {
    /// Creates a DNS policy resolver enforcing `policy`.
    pub fn new(policy: UrlPolicy) -> Self {
        Self { policy }
    }

    /// Resolves `host` via the OS resolver and rejects any non-permitted IP ranges.
    pub async fn resolve_host(&self, host: &str) -> Result<Vec<IpAddr>> {
        let trimmed = host.trim();
        if trimmed.is_empty() {
            return Err(CoreError::Dns("DNS host must not be empty".to_owned()));
        }
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            if is_forbidden_ip(ip, self.policy.allows_loopback()) {
                return Err(CoreError::Dns(format!(
                    "IP address '{ip}' is not permitted by URL policy"
                )));
            }
            return Ok(vec![ip]);
        }

        let normalized = trimmed.trim_end_matches('.').to_ascii_lowercase();
        if !self.policy.allows_loopback() && is_forbidden_hostname(&normalized) {
            return Err(CoreError::Dns(format!(
                "hostname '{normalized}' is not permitted by URL policy"
            )));
        }

        let resolved = tokio::net::lookup_host((trimmed, 0)).await.map_err(|err| {
            CoreError::Dns(format!("system DNS lookup failed for {trimmed}: {err}"))
        })?;
        let mut ips = Vec::new();
        for addr in resolved {
            let ip = addr.ip();
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
        if ips.is_empty() {
            return Err(CoreError::Dns(format!(
                "no DNS records found for {trimmed}"
            )));
        }
        validate_resolved_ips(&ips, self.policy)?;
        Ok(ips)
    }
}

impl Resolve for PolicyDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = *self;
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let ips = resolver.resolve_host(&host).await?;
            let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

/// Reads a `reqwest::Response` body up to `max_bytes`, failing fast if exceeded.
pub async fn read_bounded_bytes(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    if let Some(len) = response.content_length() {
        if len > max_bytes as u64 {
            return Err(CoreError::Parse(format!(
                "response body size ({len} bytes) exceeds limit of {max_bytes} bytes"
            )));
        }
    }

    let initial_cap = response
        .content_length()
        .and_then(|l| usize::try_from(l).ok())
        .map(|l| l.min(max_bytes))
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| CoreError::Network(err.to_string()))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(CoreError::Parse(format!(
                "response body exceeded limit of {max_bytes} bytes"
            )));
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(buf)
}

/// Reads a UTF-8 `reqwest::Response` body up to `max_bytes`.
pub async fn read_bounded_text(response: reqwest::Response, max_bytes: usize) -> Result<String> {
    let bytes = read_bounded_bytes(response, max_bytes).await?;
    String::from_utf8(bytes)
        .map_err(|err| CoreError::Parse(format!("response body is not valid UTF-8: {err}")))
}
