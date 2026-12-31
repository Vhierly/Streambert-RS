use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::sync::broadcast;
use url::Url;

use crate::doh::wire::{decode_response_for_id, encode_query, DnsAnswer, RecordType};
use crate::doh::DohSettings;
use crate::error::{CoreError, Result};
use crate::url_guard::{
    is_forbidden_hostname, is_forbidden_ip, read_bounded_bytes, safe_redirect_policy,
    safe_redirect_policy_with_https, validate_http_url, validate_resolved_ips, PolicyDnsResolver,
    UrlPolicy,
};

/// Default endpoint used to verify connectivity through the configured HTTP client and DoH resolver.
pub const DEFAULT_PROBE_URL: &str = "https://one.one.one.one/cdn-cgi/trace";

const MAX_CACHE_TTL_SECS: u64 = 300;
const MAX_DNS_CACHE_ENTRIES: usize = 512;
const MAX_DNS_RESPONSE_BYTES: usize = 64 * 1024;
const DNS_MESSAGE_MIME: &str = "application/dns-message";
const MAX_SINGLEFLIGHT_RETRIES: usize = 2;

type InFlightMap = HashMap<String, broadcast::Sender<std::result::Result<Vec<IpAddr>, String>>>;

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
    in_flight: Arc<Mutex<InFlightMap>>,
    next_id: Arc<AtomicU16>,
    policy: UrlPolicy,
}

impl DohResolver {
    /// Creates a new DoH resolver targeting `endpoint` with the given per-query `timeout`.
    /// Permits loopback endpoints/answers for offline tests; production builders use [`Self::new_with_policy`].
    pub fn new(endpoint: Url, timeout: Duration) -> Result<Self> {
        Self::new_with_policy(endpoint, timeout, UrlPolicy::AllowLoopbackForTests)
    }

    /// Creates a new DoH resolver enforcing the specified [`UrlPolicy`].
    pub fn new_with_policy(endpoint: Url, timeout: Duration, policy: UrlPolicy) -> Result<Self> {
        let validated =
            validate_http_url(endpoint.as_str(), policy == UrlPolicy::PublicOnly, policy)?;

        // Internal client uses system transport protected by PolicyDnsResolver without recursive DoH.
        let require_https_redirects = policy == UrlPolicy::PublicOnly;
        let http = reqwest::Client::builder()
            .use_rustls_tls()
            .dns_resolver(Arc::new(PolicyDnsResolver::new(policy)))
            .redirect(safe_redirect_policy_with_https(
                policy,
                3,
                require_https_redirects,
            ))
            .timeout(timeout)
            .build()
            .map_err(|e| CoreError::Network(format!("failed to build DoH HTTP client: {e}")))?;

        Ok(Self {
            endpoint: validated,
            http,
            cache: Arc::new(RwLock::new(HashMap::new())),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU16::new(1)),
            policy,
        })
    }

    /// Resolves `host` to unique IPv4/IPv6 addresses, using an in-memory TTL cache and singleflight dedup.
    pub async fn resolve_host(&self, host: &str) -> Result<Vec<IpAddr>> {
        let trimmed = host.trim();
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            if is_forbidden_ip(ip, self.policy.allows_loopback()) {
                return Err(CoreError::Dns(format!(
                    "IP address '{ip}' is not permitted by URL policy"
                )));
            }
            return Ok(vec![ip]);
        }

        let key = trimmed.to_ascii_lowercase();
        let clean_host = key.trim_end_matches('.');
        if !self.policy.allows_loopback() && is_forbidden_hostname(clean_host) {
            return Err(CoreError::Dns(format!(
                "hostname '{clean_host}' is not permitted by URL policy"
            )));
        }

        enum Role {
            Leader(broadcast::Sender<std::result::Result<Vec<IpAddr>, String>>),
            Follower(broadcast::Receiver<std::result::Result<Vec<IpAddr>, String>>),
        }

        struct InFlightGuard {
            in_flight: Arc<Mutex<InFlightMap>>,
            key: String,
        }

        impl Drop for InFlightGuard {
            fn drop(&mut self) {
                let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                guard.remove(&self.key);
            }
        }

        for _ in 0..=MAX_SINGLEFLIGHT_RETRIES {
            if let Some(cached) = self.get_cached(&key) {
                return Ok(cached);
            }

            let role = {
                let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(cached) = self.get_cached(&key) {
                    return Ok(cached);
                }
                if let Some(tx) = guard.get(&key) {
                    Role::Follower(tx.subscribe())
                } else {
                    let (tx, _rx) = broadcast::channel(1);
                    guard.insert(key.clone(), tx.clone());
                    Role::Leader(tx)
                }
            };

            let tx = match role {
                Role::Follower(mut rx) => match rx.recv().await {
                    Ok(Ok(ips)) => return Ok(ips),
                    Ok(Err(msg)) => return Err(CoreError::Dns(msg)),
                    Err(
                        broadcast::error::RecvError::Closed
                        | broadcast::error::RecvError::Lagged(_),
                    ) => {
                        if let Some(cached) = self.get_cached(&key) {
                            return Ok(cached);
                        }
                        tracing::warn!(
                            host = %key,
                            "DoH singleflight leader ended before resolving; retrying lookup"
                        );
                        continue;
                    }
                },
                Role::Leader(tx) => tx,
            };

            // Declared after `tx` so on cancellation `in_flight_guard` removes the key
            // before `tx` drops and wakes waiting followers.
            let in_flight_guard = InFlightGuard {
                in_flight: Arc::clone(&self.in_flight),
                key: key.clone(),
            };
            let res = self.resolve_uncached(&key).await;
            if let Err(ref err) = res {
                tracing::warn!(host = %key, error = %err, "DoH host resolution failed");
            }
            drop(in_flight_guard);
            let _ = tx.send(res.as_ref().cloned().map_err(|e| e.to_string()));
            return res;
        }

        tracing::warn!(
            host = %key,
            "DoH singleflight resolution exhausted retries after leader cancellations"
        );
        Err(CoreError::Dns(format!(
            "DoH resolution cancelled for {key}"
        )))
    }

    async fn resolve_uncached(&self, key: &str) -> Result<Vec<IpAddr>> {
        let (a_res, aaaa_res) = tokio::join!(
            self.query_record(key, RecordType::A),
            self.query_record(key, RecordType::Aaaa)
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
        if let Some(ref partial_err) = first_err {
            tracing::debug!(
                host = %key,
                error = %partial_err,
                "DoH partial record query failed; continuing with remaining answers"
            );
        }

        validate_resolved_ips(&ips, self.policy)?;

        if let Some(ttl) = cache_ttl(min_ttl) {
            self.insert_cache(key.to_owned(), ips.clone(), ttl);
        }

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
            let now = Instant::now();
            guard.retain(|_, entry| entry.expires_at > now);
            while guard.len() >= MAX_DNS_CACHE_ENTRIES && !guard.contains_key(&key) {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                } else {
                    break;
                }
            }
            guard.insert(
                key,
                CacheEntry {
                    ips,
                    expires_at: now + ttl,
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
            .map_err(|e| {
                tracing::warn!(
                    host = %host,
                    record_type = ?qtype,
                    error = %e,
                    "DoH query HTTP request failed"
                );
                CoreError::Dns(format!("DoH request failed: {e}"))
            })?;

        if !response.status().is_success() {
            let status = response.status().as_u16();
            tracing::warn!(
                host = %host,
                record_type = ?qtype,
                status = status,
                "DoH server returned non-success HTTP status"
            );
            return Err(CoreError::Dns(format!("DoH server returned HTTP {status}")));
        }

        let body = read_bounded_bytes(response, MAX_DNS_RESPONSE_BYTES)
            .await
            .map_err(|e| {
                tracing::warn!(
                    host = %host,
                    record_type = ?qtype,
                    error = %e,
                    "Failed reading DoH response body"
                );
                CoreError::Dns(format!("failed reading DoH response body: {e}"))
            })?;

        decode_response_for_id(&body, id).inspect_err(|err| {
            tracing::warn!(
                host = %host,
                record_type = ?qtype,
                error = %err,
                "DoH DNS wire response decode failed"
            );
        })
    }
}

/// Returns the cache lifetime for the minimum TTL across merged answers.
/// TTL 0 or absent disables caching; non-zero TTLs are only capped at the maximum,
/// never raised to a minimum, so short TTLs expire at their advertised value.
fn cache_ttl(min_ttl: Option<u32>) -> Option<Duration> {
    match min_ttl {
        Some(ttl) if ttl > 0 => Some(Duration::from_secs(u64::from(ttl).min(MAX_CACHE_TTL_SECS))),
        _ => None,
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

/// Builds an optional shared [`DohResolver`] when DoH is enabled in `settings`.
pub fn build_doh_resolver_with_policy(
    settings: &DohSettings,
    timeout: Duration,
    policy: UrlPolicy,
) -> Result<Option<Arc<DohResolver>>> {
    match settings.resolve_endpoint()? {
        Some(endpoint) => Ok(Some(Arc::new(DohResolver::new_with_policy(
            endpoint, timeout, policy,
        )?))),
        None => Ok(None),
    }
}

/// Builds a `reqwest::Client` using `rustls-tls`, attaching [`DohResolver`] when enabled
/// and enforcing [`UrlPolicy::PublicOnly`].
pub fn build_http_client(settings: &DohSettings, timeout: Duration) -> Result<reqwest::Client> {
    build_http_client_with_policy(settings, timeout, UrlPolicy::PublicOnly)
}

/// Builds a `reqwest::Client` using `rustls-tls` with an explicit [`UrlPolicy`].
pub fn build_http_client_with_policy(
    settings: &DohSettings,
    timeout: Duration,
    policy: UrlPolicy,
) -> Result<reqwest::Client> {
    let doh_resolver = build_doh_resolver_with_policy(settings, timeout, policy)?;
    build_http_client_with_resolver(timeout, policy, doh_resolver)
}

/// Builds a `reqwest::Client` using `rustls-tls` and a pre-built optional shared [`DohResolver`].
pub fn build_http_client_with_resolver(
    timeout: Duration,
    policy: UrlPolicy,
    doh_resolver: Option<Arc<DohResolver>>,
) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .use_rustls_tls()
        .redirect(safe_redirect_policy(policy, 10))
        .timeout(timeout);

    builder = match doh_resolver {
        Some(resolver) => builder.dns_resolver(resolver),
        None => builder.dns_resolver(Arc::new(PolicyDnsResolver::new(policy))),
    };

    builder
        .build()
        .map_err(|e| CoreError::Network(format!("failed to build HTTP client: {e}")))
}

/// Builds a streaming download `reqwest::Client` using `connect_timeout` and per-read `read_timeout`
/// (with no short total-request deadline) while preserving the active DoH/DNS `UrlPolicy`.
pub fn build_download_http_client_with_policy(
    settings: &DohSettings,
    connect_timeout: Duration,
    read_timeout: Duration,
    policy: UrlPolicy,
) -> Result<reqwest::Client> {
    let doh_resolver = build_doh_resolver_with_policy(settings, connect_timeout, policy)?;
    build_download_http_client_with_resolver(connect_timeout, read_timeout, policy, doh_resolver)
}

/// Builds a streaming download `reqwest::Client` using `connect_timeout`, per-read `read_timeout`,
/// and a pre-built optional shared [`DohResolver`].
pub fn build_download_http_client_with_resolver(
    connect_timeout: Duration,
    read_timeout: Duration,
    policy: UrlPolicy,
    doh_resolver: Option<Arc<DohResolver>>,
) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .use_rustls_tls()
        .redirect(safe_redirect_policy(policy, 10))
        .connect_timeout(connect_timeout)
        .read_timeout(read_timeout);

    builder = match doh_resolver {
        Some(resolver) => builder.dns_resolver(resolver),
        None => builder.dns_resolver(Arc::new(PolicyDnsResolver::new(policy))),
    };

    builder
        .build()
        .map_err(|e| CoreError::Network(format!("failed to build download HTTP client: {e}")))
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

    let probe_host = Url::parse(probe_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "<invalid>".to_owned());

    match result {
        Ok(resp) if resp.status().is_success() => DohProbeResult {
            ok: true,
            latency_ms,
            active_server,
            error: None,
        },
        Ok(resp) => {
            let status = resp.status().as_u16();
            tracing::warn!(
                probe_host = %probe_host,
                status = status,
                latency_ms = latency_ms,
                "DoH connectivity probe returned non-success HTTP status"
            );
            DohProbeResult {
                ok: false,
                latency_ms,
                active_server,
                error: Some(format!("HTTP {status}")),
            }
        }
        Err(err) => {
            tracing::warn!(
                probe_host = %probe_host,
                latency_ms = latency_ms,
                error = %err,
                "DoH connectivity probe request failed"
            );
            DohProbeResult {
                ok: false,
                latency_ms,
                active_server,
                error: Some(err.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cache_ttl_disables_zero_and_absent_and_caps_only_max() {
        assert_eq!(cache_ttl(None), None);
        assert_eq!(cache_ttl(Some(0)), None);
        assert_eq!(cache_ttl(Some(1)), Some(Duration::from_secs(1)));
        assert_eq!(cache_ttl(Some(5)), Some(Duration::from_secs(5)));
        assert_eq!(cache_ttl(Some(30)), Some(Duration::from_secs(30)));
        assert_eq!(
            cache_ttl(Some(MAX_CACHE_TTL_SECS as u32)),
            Some(Duration::from_secs(MAX_CACHE_TTL_SECS))
        );
        assert_eq!(
            cache_ttl(Some(3600)),
            Some(Duration::from_secs(MAX_CACHE_TTL_SECS))
        );
        assert_eq!(
            cache_ttl(Some(u32::MAX)),
            Some(Duration::from_secs(MAX_CACHE_TTL_SECS))
        );
    }

    #[tokio::test]
    async fn test_doh_singleflight_bounded_retries_on_repeated_cancellations() {
        let resolver = Arc::new(
            DohResolver::new(
                Url::parse("http://127.0.0.1:9/dns-query").unwrap(),
                Duration::from_secs(2),
            )
            .unwrap(),
        );
        let key = "bounded-cancel.example".to_owned();

        let (mut tx, init_rx) = broadcast::channel(1);
        drop(init_rx);
        {
            let mut guard = resolver.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(key.clone(), tx.clone());
        }

        let follower = tokio::spawn({
            let r = Arc::clone(&resolver);
            async move { r.resolve_host("bounded-cancel.example").await }
        });

        for attempt in 0..=MAX_SINGLEFLIGHT_RETRIES {
            tokio::time::timeout(Duration::from_secs(2), async {
                while tx.receiver_count() == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("follower should subscribe to active leader channel");

            if attempt < MAX_SINGLEFLIGHT_RETRIES {
                let (next_tx, next_rx) = broadcast::channel(1);
                drop(next_rx);
                {
                    let mut guard = resolver.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    guard.insert(key.clone(), next_tx.clone());
                }
                drop(tx);
                tx = next_tx;
            } else {
                {
                    let mut guard = resolver.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&key);
                }
                drop(tx);
                break;
            }
        }

        let err = tokio::time::timeout(Duration::from_secs(2), follower)
            .await
            .expect("follower should stop after bounded retries")
            .expect("follower task should not panic")
            .expect_err("repeated leader cancellations should return an error");
        assert!(
            matches!(err, CoreError::Dns(ref msg) if msg.contains("DoH resolution cancelled")),
            "unexpected error: {err:?}"
        );
    }
}
