use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use streambert_core::doh::resolver::{
    build_doh_resolver_with_policy, build_download_http_client_with_policy,
    build_download_http_client_with_resolver, build_http_client, build_http_client_with_resolver,
    probe_doh_connection, DohResolver, DEFAULT_PROBE_URL,
};
use streambert_core::doh::wire::{decode_response, encode_query, DnsAnswer, RecordType};
use streambert_core::doh::{DohProvider, DohSettings};
use streambert_core::error::CoreError;
use streambert_core::storage::Storage;
use tokio::sync::Notify;
use url::Url;
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, Respond, ResponseTemplate};

fn build_dns_response(query: &[u8], rcode: u8, answers: &[(&[u8], u16, u32, &[u8])]) -> Vec<u8> {
    let mut pkt = Vec::new();
    // Copy ID from query or use 0x1234
    if query.len() >= 2 {
        pkt.extend_from_slice(&query[0..2]);
    } else {
        pkt.extend_from_slice(&[0x12, 0x34]);
    }
    // Flags: QR=1, RD=1, RA=1, RCODE=rcode
    pkt.push(0x81);
    pkt.push(0x80 | (rcode & 0x0F));
    // QDCOUNT = 1 (if query has question) or 0
    let question_slice = if query.len() > 12 { &query[12..] } else { &[] };
    let qdcount: u16 = if question_slice.is_empty() { 0 } else { 1 };
    pkt.extend_from_slice(&qdcount.to_be_bytes());
    pkt.extend_from_slice(&(answers.len() as u16).to_be_bytes());
    pkt.extend_from_slice(&0_u16.to_be_bytes()); // NSCOUNT
    pkt.extend_from_slice(&0_u16.to_be_bytes()); // ARCOUNT
    pkt.extend_from_slice(question_slice);

    for (name, rtype, ttl, rdata) in answers {
        pkt.extend_from_slice(name);
        pkt.extend_from_slice(&rtype.to_be_bytes());
        pkt.extend_from_slice(&1_u16.to_be_bytes()); // CLASS IN
        pkt.extend_from_slice(&ttl.to_be_bytes());
        pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        pkt.extend_from_slice(rdata);
    }
    pkt
}

struct QtypeMatcher(u16);

impl Match for QtypeMatcher {
    fn matches(&self, request: &Request) -> bool {
        let body = &request.body;
        if body.len() < 12 + 5 {
            return false;
        }
        // Skip QNAME starting at offset 12
        let mut idx = 12;
        while idx < body.len() {
            let len = body[idx];
            if len == 0 {
                idx += 1;
                break;
            }
            idx += 1 + (len as usize);
        }
        if idx + 4 > body.len() {
            return false;
        }
        let qtype = u16::from_be_bytes([body[idx], body[idx + 1]]);
        qtype == self.0
    }
}

struct DnsResponder {
    rtype: u16,
    ttl: u32,
    rdata: Vec<u8>,
}

impl Respond for DnsResponder {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body = build_dns_response(
            &request.body,
            0,
            &[(&[0xC0, 0x0C], self.rtype, self.ttl, &self.rdata)],
        );
        ResponseTemplate::new(200)
            .insert_header("content-type", "application/dns-message")
            .set_body_bytes(body)
    }
}

#[test]
fn test_wire_encode_and_decode_a_record() {
    let query = encode_query(0xABCD, "api.themoviedb.org", RecordType::A).unwrap();
    assert_eq!(&query[0..2], &[0xAB, 0xCD]);
    assert_eq!(&query[2..4], &[0x01, 0x00]); // RD=1
    assert_eq!(&query[4..6], &[0x00, 0x01]); // QDCOUNT=1
    assert_eq!(
        &query[12..],
        &[
            3, b'a', b'p', b'i', 10, b't', b'h', b'e', b'm', b'o', b'v', b'i', b'e', b'd', b'b', 3,
            b'o', b'r', b'g', 0, 0x00, 0x01, 0x00, 0x01
        ]
    );

    let a_resp = build_dns_response(
        &query,
        0,
        &[
            (&[0xC0, 0x0C], 5, 60, &[0xC0, 0x0C]), // CNAME record skipped cleanly
            (&[0xC0, 0x0C], 1, 120, &[13, 224, 1, 2]),
        ],
    );
    let answers = decode_response(&a_resp).unwrap();
    assert_eq!(
        answers,
        vec![DnsAnswer {
            ip: IpAddr::V4(Ipv4Addr::new(13, 224, 1, 2)),
            ttl_secs: 120,
        }]
    );

    // Also verify AAAA encoding & decoding
    let aaaa_query = encode_query(0x1122, "api.themoviedb.org", RecordType::Aaaa).unwrap();
    assert_eq!(
        &aaaa_query[aaaa_query.len() - 4..],
        &[0x00, 0x1C, 0x00, 0x01]
    );

    let v6 = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);
    let aaaa_resp = build_dns_response(&aaaa_query, 0, &[(&[0xC0, 0x0C], 28, 300, &v6.octets())]);
    let aaaa_answers = decode_response(&aaaa_resp).unwrap();
    assert_eq!(
        aaaa_answers,
        vec![DnsAnswer {
            ip: IpAddr::V6(v6),
            ttl_secs: 300,
        }]
    );

    // Invalid hostnames must fail cleanly
    assert!(matches!(
        encode_query(1, "", RecordType::A),
        Err(CoreError::Dns(_))
    ));
    assert!(matches!(
        encode_query(1, "a..b", RecordType::A),
        Err(CoreError::Dns(_))
    ));
    let long_label = "a".repeat(64);
    assert!(matches!(
        encode_query(1, &long_label, RecordType::A),
        Err(CoreError::Dns(_))
    ));
}

#[test]
fn test_wire_rejects_compression_loop_and_error_rcode() {
    let query = encode_query(0x4242, "example.com", RecordType::A).unwrap();

    // Non-zero RCODE (NXDOMAIN = 3)
    let err_pkt = build_dns_response(&query, 3, &[]);
    assert!(matches!(decode_response(&err_pkt), Err(CoreError::Dns(_))));

    // Truncated packet
    assert!(matches!(
        decode_response(&[0x00; 11]),
        Err(CoreError::Dns(_))
    ));

    // Self-referential 0xC0 compression loop in answer NAME
    let answer_offset = query.len() as u16;
    let ptr = (0xC000_u16 | answer_offset).to_be_bytes();
    let loop_pkt = build_dns_response(&query, 0, &[(&ptr, 1, 60, &[1, 2, 3, 4])]);
    assert!(matches!(decode_response(&loop_pkt), Err(CoreError::Dns(_))));

    // Two-hop pointer cycle inside answer NAME
    let mut cycle_pkt = build_dns_response(&query, 0, &[]);
    // Set ANCOUNT = 1
    cycle_pkt[6] = 0;
    cycle_pkt[7] = 1;
    let off_a = cycle_pkt.len() as u16;
    let off_b = off_a + 2;
    cycle_pkt.extend_from_slice(&(0xC000_u16 | off_b).to_be_bytes());
    cycle_pkt.extend_from_slice(&(0xC000_u16 | off_a).to_be_bytes());
    cycle_pkt.extend_from_slice(&1_u16.to_be_bytes()); // TYPE A
    cycle_pkt.extend_from_slice(&1_u16.to_be_bytes()); // CLASS IN
    cycle_pkt.extend_from_slice(&60_u32.to_be_bytes()); // TTL
    cycle_pkt.extend_from_slice(&4_u16.to_be_bytes()); // RDLENGTH
    cycle_pkt.extend_from_slice(&[1, 2, 3, 4]);
    assert!(matches!(
        decode_response(&cycle_pkt),
        Err(CoreError::Dns(_))
    ));
}

#[test]
fn test_custom_url_validation_and_settings_storage() {
    let storage = Storage::open_in_memory().unwrap();

    // Missing key returns default
    let loaded_default = DohSettings::load(&storage).unwrap();
    assert_eq!(loaded_default, DohSettings::default());
    assert!(!loaded_default.enabled);
    assert_eq!(loaded_default.provider, DohProvider::Cloudflare);
    assert_eq!(loaded_default.resolve_endpoint().unwrap(), None);

    // Preset endpoints
    let quad9 = DohSettings {
        enabled: true,
        provider: DohProvider::Quad9,
        custom_url: String::new(),
    };
    assert_eq!(
        quad9.resolve_endpoint().unwrap().unwrap().as_str(),
        "https://9.9.9.9:5053/dns-query"
    );

    let cloudflare = DohSettings {
        enabled: true,
        provider: DohProvider::Cloudflare,
        custom_url: String::new(),
    };
    assert_eq!(
        cloudflare.resolve_endpoint().unwrap().unwrap().as_str(),
        "https://1.1.1.1/dns-query"
    );

    let google = DohSettings {
        enabled: true,
        provider: DohProvider::Google,
        custom_url: String::new(),
    };
    assert_eq!(
        google.resolve_endpoint().unwrap().unwrap().as_str(),
        "https://8.8.8.8/dns-query"
    );

    let adguard = DohSettings {
        enabled: true,
        provider: DohProvider::AdGuard,
        custom_url: String::new(),
    };
    assert_eq!(
        adguard.resolve_endpoint().unwrap().unwrap().as_str(),
        "https://94.140.14.14/dns-query"
    );

    // Custom URL validations
    let http_custom = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: "http://dns.example/dns-query".into(),
    };
    assert!(matches!(
        http_custom.resolve_endpoint(),
        Err(CoreError::InvalidConfig(_))
    ));

    let too_long = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: format!("https://example.com/{}", "a".repeat(500)),
    };
    assert!(matches!(
        too_long.resolve_endpoint(),
        Err(CoreError::InvalidConfig(_))
    ));
    assert!(matches!(
        too_long.save(&storage),
        Err(CoreError::InvalidConfig(_))
    ));

    let invalid_loopback = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: "http://127.0.0.1/dns-query".into(),
    };
    assert!(matches!(
        invalid_loopback.save(&storage),
        Err(CoreError::InvalidConfig(_))
    ));
    assert_eq!(DohSettings::load(&storage).unwrap(), DohSettings::default());

    let empty_custom = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: "   ".into(),
    };
    assert!(matches!(
        empty_custom.resolve_endpoint(),
        Err(CoreError::InvalidConfig(_))
    ));

    // Valid custom URL trims whitespace and roundtrips via Storage
    let valid_custom = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: "  https://dns.example/dns-query  ".into(),
    };
    assert_eq!(
        valid_custom.resolve_endpoint().unwrap().unwrap().as_str(),
        "https://dns.example/dns-query"
    );
    valid_custom.save(&storage).unwrap();

    let reloaded = DohSettings::load(&storage).unwrap();
    assert!(reloaded.enabled);
    assert_eq!(reloaded.provider, DohProvider::Custom);
    assert_eq!(reloaded.custom_url, "https://dns.example/dns-query");
}

#[tokio::test]
async fn test_doh_resolver_queries_caches_and_probes() {
    assert_eq!(DEFAULT_PROBE_URL, "https://one.one.one.one/cdn-cgi/trace");
    assert!(matches!(
        Url::parse(DEFAULT_PROBE_URL).unwrap().host(),
        Some(url::Host::Domain("one.one.one.one"))
    ));

    let server = MockServer::start().await;
    let endpoint = Url::parse(&format!("{}/dns-query", server.uri())).unwrap();

    let v4 = Ipv4Addr::new(93, 184, 216, 34);
    let v6 = Ipv6Addr::new(0x2606, 0x2800, 0x220, 1, 0x248, 0x1893, 0x25c8, 0x1946);

    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(header("content-type", "application/dns-message"))
        .and(QtypeMatcher(1))
        .respond_with(DnsResponder {
            rtype: 1,
            ttl: 60,
            rdata: v4.octets().to_vec(),
        })
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(header("content-type", "application/dns-message"))
        .and(QtypeMatcher(28))
        .respond_with(DnsResponder {
            rtype: 28,
            ttl: 60,
            rdata: v6.octets().to_vec(),
        })
        .expect(1)
        .mount(&server)
        .await;

    let resolver = DohResolver::new(endpoint, Duration::from_secs(2)).unwrap();

    // First call hits mock server once for A and once for AAAA
    let ips_first = resolver.resolve_host("example.com").await.unwrap();
    assert!(ips_first.contains(&IpAddr::V4(v4)));
    assert!(ips_first.contains(&IpAddr::V6(v6)));

    // Second call must be served from in-memory cache (expect(1) verifies no second HTTP call)
    let ips_second = resolver.resolve_host("example.com").await.unwrap();
    assert_eq!(ips_first, ips_second);

    // Ensure DohResolver works end-to-end as a reqwest::dns::Resolve implementation
    let api_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ping"))
        .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
        .expect(1)
        .mount(&api_server)
        .await;

    let api_port = Url::parse(&api_server.uri()).unwrap().port().unwrap();
    let e2e_doh = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(DnsResponder {
            rtype: 1,
            ttl: 60,
            rdata: vec![127, 0, 0, 1],
        })
        .mount(&e2e_doh)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .mount(&e2e_doh)
        .await;

    let e2e_resolver = Arc::new(
        DohResolver::new(
            Url::parse(&format!("{}/dns-query", e2e_doh.uri())).unwrap(),
            Duration::from_secs(2),
        )
        .unwrap(),
    );
    let e2e_client = reqwest::Client::builder()
        .use_rustls_tls()
        .dns_resolver(e2e_resolver)
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let pong = e2e_client
        .get(format!("http://mock-api.test:{api_port}/ping"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(pong, "pong");
    api_server.verify().await;

    // Ensure DohResolver implements reqwest::dns::Resolve cleanly
    let _trait_obj: Arc<dyn reqwest::dns::Resolve> = Arc::new(resolver);
    server.verify().await;

    // Verify build_http_client succeeds with DoH enabled
    let enabled_settings = DohSettings {
        enabled: true,
        provider: DohProvider::Cloudflare,
        custom_url: String::new(),
    };
    assert!(build_http_client(&enabled_settings, Duration::from_secs(2)).is_ok());

    // Error handling on 500 response
    let failing_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&failing_server)
        .await;
    let failing_endpoint = Url::parse(&format!("{}/dns-query", failing_server.uri())).unwrap();
    let failing_resolver = DohResolver::new(failing_endpoint, Duration::from_secs(1)).unwrap();
    assert!(matches!(
        failing_resolver.resolve_host("broken.example").await,
        Err(CoreError::Dns(_))
    ));

    // Probe test against wiremock /trace
    let probe_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/trace"))
        .respond_with(ResponseTemplate::new(200).set_body_string("fl=123\nip=127.0.0.1\n"))
        .mount(&probe_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trace-fail"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&probe_server)
        .await;

    let client = build_http_client(&DohSettings::default(), Duration::from_secs(2)).unwrap();
    let ok_probe = probe_doh_connection(
        &client,
        &format!("{}/trace", probe_server.uri()),
        Some("Cloudflare".into()),
        Duration::from_secs(2),
    )
    .await;
    assert!(ok_probe.ok);
    assert_eq!(ok_probe.active_server.as_deref(), Some("Cloudflare"));
    assert_eq!(ok_probe.error, None);

    let err_probe = probe_doh_connection(
        &client,
        &format!("{}/trace-fail", probe_server.uri()),
        Some("Cloudflare".into()),
        Duration::from_secs(2),
    )
    .await;
    assert!(!err_probe.ok);
    assert!(err_probe.error.is_some());
}

#[tokio::test]
async fn test_doh_resolver_does_not_cache_zero_ttl_answers() {
    let server = MockServer::start().await;
    let endpoint = Url::parse(&format!("{}/dns-query", server.uri())).unwrap();

    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(DnsResponder {
            rtype: 1,
            ttl: 0,
            rdata: vec![93, 184, 216, 34],
        })
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .expect(2)
        .mount(&server)
        .await;

    let resolver = DohResolver::new(endpoint, Duration::from_secs(2)).unwrap();
    let expected = vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))];

    assert_eq!(
        resolver.resolve_host("zero-ttl.example").await.unwrap(),
        expected
    );
    assert_eq!(
        resolver.resolve_host("zero-ttl.example").await.unwrap(),
        expected
    );
    server.verify().await;
}

#[tokio::test]
async fn test_doh_resolver_expires_short_ttl_at_advertised_value() {
    let server = MockServer::start().await;
    let endpoint = Url::parse(&format!("{}/dns-query", server.uri())).unwrap();

    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(DnsResponder {
            rtype: 1,
            ttl: 2,
            rdata: vec![93, 184, 216, 34],
        })
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .expect(2)
        .mount(&server)
        .await;

    let resolver = DohResolver::new(endpoint, Duration::from_secs(2)).unwrap();
    let expected = vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))];

    assert_eq!(
        resolver.resolve_host("short-ttl.example").await.unwrap(),
        expected
    );
    // Served from cache while the 2s TTL is still valid.
    assert_eq!(
        resolver.resolve_host("short-ttl.example").await.unwrap(),
        expected
    );
    // Once the advertised TTL passes, the entry must expire and re-query (not stay for 30s).
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(
        resolver.resolve_host("short-ttl.example").await.unwrap(),
        expected
    );
    server.verify().await;
}

#[tokio::test]
async fn test_doh_wire_id_tc_pointer_bounds_and_public_policy() {
    use streambert_core::doh::wire::decode_response_for_id;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::task::JoinSet;

    let query = encode_query(0x1337, "example.com", RecordType::A).unwrap();
    let valid_resp = build_dns_response(&query, 0, &[(&[0xC0, 0x0C], 1, 60, &[93, 184, 216, 34])]);

    assert!(decode_response_for_id(&valid_resp, 0x1337).is_ok());
    assert!(matches!(
        decode_response_for_id(&valid_resp, 0xDEAD),
        Err(CoreError::Dns(_))
    ));

    // Truncated TC=1 bit (0x0200) must fail
    let mut tc_resp = valid_resp.clone();
    tc_resp[2] |= 0x02;
    assert!(matches!(
        decode_response_for_id(&tc_resp, 0x1337),
        Err(CoreError::Dns(_))
    ));

    // Pointer into 12-byte DNS header (ptr = 2) must fail
    let hdr_ptr_resp = build_dns_response(&query, 0, &[(&[0xC0, 0x02], 1, 60, &[1, 2, 3, 4])]);
    assert!(matches!(
        decode_response(&hdr_ptr_resp),
        Err(CoreError::Dns(_))
    ));

    // Custom DoH settings reject private/loopback/userinfo endpoints
    for bad in [
        "https://127.0.0.1/dns-query",
        "https://169.254.169.254/dns-query",
        "https://user:pass@dns.example/dns-query",
    ] {
        let s = DohSettings {
            enabled: true,
            provider: DohProvider::Custom,
            custom_url: bad.to_owned(),
        };
        assert!(matches!(
            s.resolve_endpoint(),
            Err(CoreError::InvalidConfig(_))
        ));
    }

    // Singleflight deduplication & PublicOnly rejection of loopback answers
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(DnsResponder {
            rtype: 1,
            ttl: 60,
            rdata: vec![127, 0, 0, 1],
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;

    let resolver = Arc::new(
        DohResolver::new_with_policy(
            Url::parse(&format!("{}/dns-query", server.uri())).unwrap(),
            Duration::from_secs(2),
            UrlPolicy::AllowLoopbackForTests,
        )
        .unwrap(),
    );
    let mut set = JoinSet::new();
    for _ in 0..6 {
        let r = Arc::clone(&resolver);
        set.spawn(async move { r.resolve_host("dedup.example").await });
    }
    while let Some(res) = set.join_next().await {
        assert_eq!(
            res.unwrap().unwrap(),
            vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))]
        );
    }
    server.verify().await;

    // PublicOnly rejects resolved loopback/private IPs and blocks HTTP redirects to metadata IPs.
    let public_client = build_http_client(&DohSettings::default(), Duration::from_secs(2)).unwrap();
    let redir_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/redir-meta"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "http://169.254.169.254/latest/meta-data/"),
        )
        .mount(&redir_server)
        .await;
    let redir_err = public_client
        .get(format!("{}/redir-meta", redir_server.uri()))
        .send()
        .await
        .expect_err("build_http_client must block redirect to metadata IP");
    assert!(redir_err.is_redirect());

    // Cancelling a leader resolve_host future mid-flight must not wedge future lookups for the host.
    let cancel_server = MockServer::start().await;
    struct DelayedDnsResponder {
        delay_ms: u64,
    }
    impl Respond for DelayedDnsResponder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body =
                build_dns_response(&request.body, 0, &[(&[0xC0, 0x0C], 1, 60, &[127, 0, 0, 1])]);
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/dns-message")
                .set_body_bytes(body)
                .set_delay(Duration::from_millis(self.delay_ms))
        }
    }
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(DelayedDnsResponder { delay_ms: 500 })
        .mount(&cancel_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .mount(&cancel_server)
        .await;

    let cancel_resolver = DohResolver::new_with_policy(
        Url::parse(&format!("{}/dns-query", cancel_server.uri())).unwrap(),
        Duration::from_secs(2),
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    let timed_out = tokio::time::timeout(
        Duration::from_millis(100),
        cancel_resolver.resolve_host("cancel-recovery.example"),
    )
    .await;
    assert!(timed_out.is_err());

    let recovered = cancel_resolver
        .resolve_host("cancel-recovery.example")
        .await
        .expect("host must not remain wedged in in_flight after cancellation");
    assert_eq!(recovered, vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))]);
}

#[tokio::test]
async fn test_disabled_doh_and_custom_doh_enforce_dns_ssrf_protection() {
    use streambert_core::url_guard::UrlPolicy;

    // 1. Even with DoH disabled (default), build_http_client attaches PolicyDnsResolver(PublicOnly),
    //    blocking hostnames that resolve to loopback (e.g. "localhost") before any HTTP request is sent.
    let probe_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ssrf-probe"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&probe_server)
        .await;
    let port = probe_server.address().port();
    let default_client =
        build_http_client(&DohSettings::default(), Duration::from_secs(2)).unwrap();
    let localhost_err = default_client
        .get(format!("http://localhost:{port}/ssrf-probe"))
        .send()
        .await
        .expect_err("PublicOnly default client must block hostname resolving to loopback");
    assert!(
        localhost_err.is_connect() || localhost_err.is_request(),
        "unexpected error variant: {localhost_err:?}"
    );
    probe_server.verify().await;

    // 2. DohResolver under AllowLoopbackForTests still rejects private/metadata IP literals.
    let dns_server = MockServer::start().await;
    let resolver = DohResolver::new_with_policy(
        Url::parse(&format!("{}/dns-query", dns_server.uri())).unwrap(),
        Duration::from_secs(2),
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    for bad_ip in ["169.254.169.254", "10.0.0.1", "::ffff:169.254.169.254"] {
        assert!(
            matches!(resolver.resolve_host(bad_ip).await, Err(CoreError::Dns(_))),
            "expected DohResolver to reject private/metadata IP {bad_ip}"
        );
    }

    // 3. Mixed public + metadata DNS answer is rejected by DohResolver, and PublicOnly
    //    rejects prohibited internal/localhost hostnames before making any DoH network request.
    let mixed_server = MockServer::start().await;
    struct MixedDnsResponder;
    impl Respond for MixedDnsResponder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let mut resp = build_dns_response(
                &request.body,
                0,
                &[(&[0xC0, 0x0C], 1, 60, &[93, 184, 216, 34])],
            );
            // Append second A record (169.254.169.254) by patching ANCOUNT = 2
            resp[7] = 2;
            resp.extend_from_slice(&[
                0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 169, 254, 169, 254,
            ]);
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/dns-message")
                .set_body_bytes(resp)
        }
    }
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(MixedDnsResponder)
        .mount(&mixed_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .mount(&mixed_server)
        .await;

    let mixed_resolver = DohResolver::new_with_policy(
        Url::parse(&format!("{}/dns-query", mixed_server.uri())).unwrap(),
        Duration::from_secs(2),
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    assert!(matches!(
        mixed_resolver.resolve_host("mixed-ssrf.example").await,
        Err(CoreError::Dns(_))
    ));

    let public_doh = DohResolver::new_with_policy(
        Url::parse("https://1.1.1.1/dns-query").unwrap(),
        Duration::from_secs(2),
        UrlPolicy::PublicOnly,
    )
    .unwrap();
    for bad_host in [
        "localhost",
        "sub.localhost",
        "metadata.internal",
        "printer.local",
    ] {
        assert!(
            matches!(
                public_doh.resolve_host(bad_host).await,
                Err(CoreError::Dns(_))
            ),
            "PublicOnly DohResolver must reject forbidden host {bad_host}"
        );
    }
    assert!(matches!(
        streambert_core::url_guard::validate_resolved_ips(
            &[
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            ],
            UrlPolicy::PublicOnly,
        ),
        Err(CoreError::Dns(_))
    ));

    // Custom DoH settings with prohibited hostname must also fail
    let custom_local = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: "https://metadata.internal/dns-query".to_owned(),
    };
    assert!(matches!(
        custom_local.resolve_endpoint(),
        Err(CoreError::InvalidConfig(_))
    ));
}

#[tokio::test]
async fn test_doh_probe_exercises_doh_resolver_and_fails_when_doh_broken() {
    let probe_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/cdn-cgi/trace"))
        .respond_with(ResponseTemplate::new(200).set_body_string("fl=ok\n"))
        .expect(1)
        .mount(&probe_server)
        .await;
    let probe_port = Url::parse(&probe_server.uri()).unwrap().port().unwrap();
    let domain_probe_url = format!("http://probe.example.test:{probe_port}/cdn-cgi/trace");

    // 1. Broken DoH server (HTTP 500) must fail domain probe even though probe_server is healthy.
    let broken_doh = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .respond_with(ResponseTemplate::new(500))
        .expect(2..) // A + AAAA queries
        .mount(&broken_doh)
        .await;

    let broken_resolver = Arc::new(
        DohResolver::new(
            Url::parse(&format!("{}/dns-query", broken_doh.uri())).unwrap(),
            Duration::from_secs(2),
        )
        .unwrap(),
    );
    let broken_client = reqwest::Client::builder()
        .use_rustls_tls()
        .dns_resolver(broken_resolver)
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();

    let failed = probe_doh_connection(
        &broken_client,
        &domain_probe_url,
        Some(format!("{}/dns-query", broken_doh.uri())),
        Duration::from_secs(2),
    )
    .await;
    assert!(!failed.ok);
    assert!(failed.error.is_some());
    broken_doh.verify().await;

    // 2. Working DoH server resolves probe.example.test -> 127.0.0.1 and succeeds.
    let working_doh = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(DnsResponder {
            rtype: 1,
            ttl: 60,
            rdata: vec![127, 0, 0, 1],
        })
        .expect(1)
        .mount(&working_doh)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .mount(&working_doh)
        .await;

    let working_resolver = Arc::new(
        DohResolver::new(
            Url::parse(&format!("{}/dns-query", working_doh.uri())).unwrap(),
            Duration::from_secs(2),
        )
        .unwrap(),
    );
    let working_client = reqwest::Client::builder()
        .use_rustls_tls()
        .dns_resolver(working_resolver)
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();

    let passed = probe_doh_connection(
        &working_client,
        &domain_probe_url,
        Some(format!("{}/dns-query", working_doh.uri())),
        Duration::from_secs(2),
    )
    .await;
    assert!(passed.ok, "probe unexpectedly failed: {:?}", passed.error);
    assert_eq!(passed.error, None);
    working_doh.verify().await;
    probe_server.verify().await;
}

#[tokio::test]
async fn test_download_http_client_allows_streaming_past_read_timeout_and_times_out_on_stall() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.contains("/paced") {
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 24\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    for chunk in [b"AAAA", b"BBBB", b"CCCC", b"DDDD", b"EEEE", b"FFFF"] {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        if sock.write_all(chunk).await.is_err() {
                            return;
                        }
                    }
                    let _ = sock.shutdown().await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\nPART")
                        .await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    let _ = sock.shutdown().await;
                }
            });
        }
    });

    let client = build_download_http_client_with_policy(
        &DohSettings::default(),
        Duration::from_secs(2),
        Duration::from_millis(1500),
        streambert_core::url_guard::UrlPolicy::AllowLoopbackForTests,
    )
    .expect("download client");

    // 1. Paced stream (~1.8s total > 1.5s read_timeout) succeeds because each 300ms chunk gap is well under the timeout.
    let paced_bytes = client
        .get(format!("http://{addr}/paced"))
        .send()
        .await
        .expect("paced send")
        .bytes()
        .await
        .expect("paced body should not hit read_timeout");
    assert_eq!(&paced_bytes[..], b"AAAABBBBCCCCDDDDEEEEFFFF");

    // 2. Stalled stream (> 1.5s gap after headers/first bytes) fails with a timeout error.
    let stalled_res = client
        .get(format!("http://{addr}/stalled"))
        .send()
        .await
        .expect("stalled send")
        .bytes()
        .await;
    assert!(stalled_res.is_err(), "stalled stream must time out");
}

#[tokio::test]
async fn test_shared_doh_resolver_shares_dns_cache_between_http_and_download_clients() {
    use streambert_core::url_guard::UrlPolicy;

    let disabled_resolver = build_doh_resolver_with_policy(
        &DohSettings::default(),
        Duration::from_secs(2),
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    assert!(disabled_resolver.is_none());

    let enabled_resolver = build_doh_resolver_with_policy(
        &DohSettings {
            enabled: true,
            provider: DohProvider::Cloudflare,
            custom_url: String::new(),
        },
        Duration::from_secs(2),
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    assert!(enabled_resolver.is_some());

    let doh_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(DnsResponder {
            rtype: 1,
            ttl: 60,
            rdata: vec![127, 0, 0, 1],
        })
        .expect(1)
        .mount(&doh_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&doh_server)
        .await;

    let api_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/item"))
        .respond_with(ResponseTemplate::new(200).set_body_string("meta"))
        .expect(1)
        .mount(&api_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/file"))
        .respond_with(ResponseTemplate::new(200).set_body_string("payload"))
        .expect(1)
        .mount(&api_server)
        .await;

    let shared_resolver = Arc::new(
        DohResolver::new(
            Url::parse(&format!("{}/dns-query", doh_server.uri())).unwrap(),
            Duration::from_secs(2),
        )
        .unwrap(),
    );
    let http = build_http_client_with_resolver(
        Duration::from_secs(2),
        UrlPolicy::AllowLoopbackForTests,
        Some(Arc::clone(&shared_resolver)),
    )
    .unwrap();
    let download_http = build_download_http_client_with_resolver(
        Duration::from_secs(2),
        Duration::from_secs(2),
        UrlPolicy::AllowLoopbackForTests,
        Some(shared_resolver),
    )
    .unwrap();

    let api_port = Url::parse(&api_server.uri()).unwrap().port().unwrap();
    let item_body = http
        .get(format!("http://shared-doh.test:{api_port}/item"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(item_body, "meta");

    // Second request via download_http reuses cached DNS entry without hitting DoH server again.
    let file_body = download_http
        .get(format!("http://shared-doh.test:{api_port}/file"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(file_body, "payload");

    doh_server.verify().await;
    api_server.verify().await;
}

#[tokio::test]
async fn test_doh_singleflight_leader_cancellation_recovers_followers() {
    struct LeaderAbortDnsResponder {
        a_calls: Arc<AtomicUsize>,
        first_arrived: Arc<Notify>,
        ip: [u8; 4],
    }

    impl Respond for LeaderAbortDnsResponder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let call_idx = self.a_calls.fetch_add(1, Ordering::SeqCst);
            let body = build_dns_response(&request.body, 0, &[(&[0xC0, 0x0C], 1, 60, &self.ip)]);
            if call_idx == 0 {
                self.first_arrived.notify_waiters();
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/dns-message")
                    .set_body_bytes(body)
                    .set_delay(Duration::from_secs(5))
            } else {
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/dns-message")
                    .set_body_bytes(body)
                    .set_delay(Duration::from_millis(250))
            }
        }
    }

    let server = MockServer::start().await;
    let a_calls = Arc::new(AtomicUsize::new(0));
    let first_arrived = Arc::new(Notify::new());

    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(1))
        .respond_with(LeaderAbortDnsResponder {
            a_calls: Arc::clone(&a_calls),
            first_arrived: Arc::clone(&first_arrived),
            ip: [93, 184, 216, 34],
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/dns-query"))
        .and(QtypeMatcher(28))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let resolver = Arc::new(
        DohResolver::new(
            Url::parse(&format!("{}/dns-query", server.uri())).unwrap(),
            Duration::from_secs(10),
        )
        .unwrap(),
    );

    let leader = tokio::spawn({
        let r = Arc::clone(&resolver);
        async move { r.resolve_host("leader-cancel.example").await }
    });

    tokio::time::timeout(Duration::from_secs(2), first_arrived.notified())
        .await
        .expect("leader DoH query should reach server");

    let follower1 = tokio::spawn({
        let r = Arc::clone(&resolver);
        async move { r.resolve_host("leader-cancel.example").await }
    });
    let follower2 = tokio::spawn({
        let r = Arc::clone(&resolver);
        async move { r.resolve_host("leader-cancel.example").await }
    });

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(a_calls.load(Ordering::SeqCst), 1);

    leader.abort();
    let _ = leader.await;

    let res1 = tokio::time::timeout(Duration::from_secs(3), follower1)
        .await
        .expect("follower1 should complete after leader abort")
        .expect("follower1 task should not panic")
        .expect("follower1 should recover");
    let res2 = tokio::time::timeout(Duration::from_secs(3), follower2)
        .await
        .expect("follower2 should complete after leader abort")
        .expect("follower2 task should not panic")
        .expect("follower2 should recover");

    let expected = vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))];
    assert_eq!(res1, expected);
    assert_eq!(res2, expected);
    assert_eq!(a_calls.load(Ordering::SeqCst), 2);
}
