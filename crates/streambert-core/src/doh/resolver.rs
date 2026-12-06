use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::Url;

use crate::doh::wire::{decode_response, encode_query, DnsAnswer, RecordType};
use crate::doh::DohSettings;
use crate::error::{CoreError, Result};

/// Default endpoint used to verify connectivity through the configured HTTP client.
pub const DEFAULT_PROBE_URL: &str = "https://1.1.1.1/cdn-cgi/trace";

const MIN_CACHE_TTL_SECS: u64 = 30;
const MAX_CACHE_TTL_SECS: u64 = 300;
const DNS_MESSAGE_MIME: &str = "application/dns-message";

#[derive(Debug, Clone)]
struct CacheEntry {
    ips: Vec<IpAddr>,
    expires_at: Instant,
}

/// DNS-over-HTTPS (RFC 8484) resolver implementing [`reqwest::dns::Resolve`].
#[derive(Debug, Clone)]
pub struct DohResolver {
    endpoint: Url,
    http: reqwest::Client,
    cache: Arc<RwLock<HashMap<String, CacheEntry>>>,
    next_id: Arc<AtomicU16>,
}

impl DohResolver {
    /// Creates a new DoH resolver targeting `endpoint` with the given per-query `timeout`.
    pub fn new(endpoint: Url, timeout: Duration) -> Result<Self> {
        if endpoint.scheme() != "http" && endpoint.scheme() != "https" {
            return Err(CoreError::InvalidConfig(
                "DoH endpoint URL must use http:// or https://".to_owned(),
            ));
        }
        if endpoint.host_str().is_none() {
            return Err(CoreError::InvalidConfig(
                "DoH endpoint URL must include a host".to_owned(),
            ));
        }

        // Internal client uses system/IP-literal transport without a recursive custom resolver.
        let http = reqwest::Client::builder()
            .use_rustls_tls()
            .timeout(timeout)
            .build()
            .map_err(|e| CoreError::Network(format!("failed to build DoH HTTP client: {e}")))?;

        Ok(Self {
            endpoint,
            http,
            cache: Arc::new(RwLock::new(HashMap::new())),
            next_id: Arc::new(AtomicU16::new(1)),
        })
    }

    /// Resolves `host` to unique IPv4/IPv6 addresses, using an in-memory TTL cache.
    pub async fn resolve_host(&self, host: &str) -> Result<Vec<IpAddr>> {
        let trimmed = host.trim();
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }

        let key = trimmed.to_ascii_lowercase();
        if let Some(cached) = self.get_cached(&key) {
            return Ok(cached);
        }

        let (a_res, aaaa_res) = tokio::join!(
            self.query_record(&key, RecordType::A),
            self.query_record(&key, RecordType::Aaaa)
        );

        let mut ips = Vec::new();
        let mut min_ttl: Option<u32> = None;
        let mut first_err: Option<CoreError> = None;

        for result in [a_res, aaaa_res] {
            match result {
                Ok(answers) => merge_answers(&mut ips, &mut min_ttl, answers),
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }

        if ips.is_empty() {
            return Err(first_err
                .unwrap_or_else(|| CoreError::Dns(format!("no DNS records found for {key}"))));
        }

        let ttl_secs = u64::from(min_ttl.unwrap_or(MIN_CACHE_TTL_SECS as u32))
            .clamp(MIN_CACHE_TTL_SECS, MAX_CACHE_TTL_SECS);
        self.insert_cache(key, ips.clone(), Duration::from_secs(ttl_secs));

        Ok(ips)
    }

    fn get_cached(&self, key: &str) -> Option<Vec<IpAddr>> {
        let guard = self.cache.read().ok()?;
        let entry = guard.get(key)?;
        if entry.expires_at > Instant::now() {
            Some(entry.ips.clone())
        } else {
            None
        }
    }

    fn insert_cache(&self, key: String, ips: Vec<IpAddr>, ttl: Duration) {
        if let Ok(mut guard) = self.cache.write() {
            guard.insert(
                key,
                CacheEntry {
                    ips,
                    expires_at: Instant::now() + ttl,
                },
            );
        }
    }

    async fn query_record(&self, host: &str, qtype: RecordType) -> Result<Vec<DnsAnswer>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let wire_query = encode_query(id, host, qtype)?;

        let response = self
            .http
            .post(self.endpoint.clone())
            .header(reqwest::header::CONTENT_TYPE, DNS_MESSAGE_MIME)
            .header(reqwest::header::ACCEPT, DNS_MESSAGE_MIME)
            .body(wire_query)
            .send()
            .await
            .map_err(|e| CoreError::Dns(format!("DoH request failed: {e}")))?;

        if !response.status().is_success() {
            return Err(CoreError::Dns(format!(
                "DoH server returned HTTP {}",
                response.status().as_u16()
            )));
        }

        let body = response
            .bytes()
            .await
            .map_err(|e| CoreError::Dns(format!("failed reading DoH response body: {e}")))?;

        decode_response(&body)
    }
}

fn merge_answers(ips: &mut Vec<IpAddr>, min_ttl: &mut Option<u32>, answers: Vec<DnsAnswer>) {
    for answer in answers {
        if !ips.contains(&answer.ip) {
            ips.push(answer.ip);
        }
        *min_ttl = Some(match *min_ttl {
            Some(current) => current.min(answer.ttl_secs),
            None => answer.ttl_secs,
        });
    }
}

impl Resolve for DohResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = self.clone();
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let ips = resolver.resolve_host(&host).await?;
            let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

/// Builds a `reqwest::Client` using `rustls-tls` and attaching [`DohResolver`] when enabled.
pub fn build_http_client(settings: &DohSettings, timeout: Duration) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder().use_rustls_tls().timeout(timeout);

    if let Some(endpoint) = settings.resolve_endpoint()? {
        let resolver = Arc::new(DohResolver::new(endpoint, timeout)?);
        builder = builder.dns_resolver(resolver);
    }

    builder
        .build()
        .map_err(|e| CoreError::Network(format!("failed to build HTTP client: {e}")))
}

/// Diagnostic result produced by [`probe_doh_connection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DohProbeResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub active_server: Option<String>,
    pub error: Option<String>,
}

/// Executes a diagnostic HTTP GET probe against `probe_url` using `client`.
pub async fn probe_doh_connection(
    client: &reqwest::Client,
    probe_url: &str,
    active_server: Option<String>,
    timeout: Duration,
) -> DohProbeResult {
    let started = Instant::now();
    let result = client.get(probe_url).timeout(timeout).send().await;
    let latency_ms = started.elapsed().as_millis() as u64;

    match result {
        Ok(resp) if resp.status().is_success() => DohProbeResult {
            ok: true,
            latency_ms,
            active_server,
            error: None,
        },
        Ok(resp) => DohProbeResult {
            ok: false,
            latency_ms,
            active_server,
            error: Some(format!("HTTP {}", resp.status().as_u16())),
        },
        Err(err) => DohProbeResult {
            ok: false,
            latency_ms,
            active_server,
            error: Some(err.to_string()),
        },
    }
}
