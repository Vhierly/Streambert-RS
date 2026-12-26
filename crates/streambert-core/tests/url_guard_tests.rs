use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use streambert_core::error::CoreError;
use streambert_core::url_guard::{
    is_forbidden_ip, read_bounded_bytes, safe_redirect_policy, safe_redirect_policy_with_https,
    validate_http_url, validate_resolved_ips, validate_tracker_url, PolicyDnsResolver, UrlPolicy,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn test_validate_http_url_policies_and_ip_ranges() {
    // Public HTTPS succeeds
    let ok = validate_http_url(
        "https://api.themoviedb.org/3/trending",
        true,
        UrlPolicy::PublicOnly,
    )
    .expect("public https should pass");
    assert_eq!(ok.host_str(), Some("api.themoviedb.org"));

    // Forbidden schemes, credentials, control chars
    for bad in [
        "",
        "   ",
        "file:///etc/passwd",
        "ftp://example.com/file",
        "http://example.com/path",
        "https://user:pass@example.com/path",
        "https://example.com/path\r\nX-Inject: 1",
        "https://localhost/dns-query",
        "https://sub.localhost/dns-query",
        "https://printer.local/api",
        "https://metadata.internal/latest",
        "https://127.0.0.1/dns-query",
        "https://10.0.0.1/admin",
        "https://172.16.5.4/admin",
        "https://192.168.1.1/admin",
        "https://169.254.169.254/latest/meta-data/",
        "https://100.64.0.1/cgnat",
        "https://0.0.0.0/",
        "https://[::1]/dns-query",
        "https://[fe80::1]/",
        "https://[fc00::1]/",
        "https://[::ffff:127.0.0.1]/",
        "https://[::ffff:169.254.169.254]/",
        "https://2130706433/",                             // decimal 127.0.0.1
        "https://[64:ff9b::a9fe:a9fe]/",                   // NAT64 translation to 169.254.169.254
        "https://[2002:7f00:1::]/",                        // 6to4 embedding 127.0.0.1
        "https://[2001:0:4136:e378:8000:63bf:3fff:fdd2]/", // Teredo
        "https://192.88.99.1/",                            // deprecated 6to4 relay anycast
    ] {
        let res = validate_http_url(bad, true, UrlPolicy::PublicOnly);
        assert!(
            matches!(res, Err(CoreError::InvalidConfig(_))),
            "expected PublicOnly rejection for {bad:?}, got {res:?}"
        );
    }

    // Loopback allowed under AllowLoopbackForTests when require_https = false
    let loopback = validate_http_url(
        "http://127.0.0.1:8080/test",
        false,
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("loopback should pass under AllowLoopbackForTests");
    assert_eq!(loopback.port(), Some(8080));

    // Private non-loopback still rejected under AllowLoopbackForTests
    assert!(validate_http_url(
        "http://169.254.169.254/latest",
        false,
        UrlPolicy::AllowLoopbackForTests
    )
    .is_err());

    // Direct IP checks
    assert!(!is_forbidden_ip(
        IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
        false
    ));
    assert!(is_forbidden_ip(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        false
    ));
    assert!(!is_forbidden_ip(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        true
    ));
    assert!(is_forbidden_ip(
        IpAddr::V6(Ipv6Addr::from_str("::ffff:10.1.2.3").unwrap()),
        true
    ));
    assert!(is_forbidden_ip(
        IpAddr::V6(Ipv6Addr::from_str("64:ff9b::7f00:1").unwrap()),
        false
    ));
    assert!(is_forbidden_ip(
        IpAddr::V6(Ipv6Addr::from_str("2002:7f00:1::").unwrap()),
        false
    ));
    assert!(is_forbidden_ip(
        IpAddr::V6(Ipv6Addr::from_str("2001:0:4136:e378:8000:63bf:3fff:fdd2").unwrap()),
        false
    ));
    assert!(is_forbidden_ip(
        IpAddr::V4(Ipv4Addr::new(192, 88, 99, 1)),
        false
    ));
    assert!(!is_forbidden_ip(
        IpAddr::V6(Ipv6Addr::from_str("2606:4700:4700::1111").unwrap()),
        false
    ));
    assert!(validate_resolved_ips(
        &[IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))],
        UrlPolicy::PublicOnly
    )
    .is_err());
    assert!(validate_resolved_ips(
        &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
        UrlPolicy::PublicOnly
    )
    .is_ok());
}

#[tokio::test]
async fn test_safe_redirect_policy_and_bounded_reader() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/redir-ssrf"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "http://169.254.169.254/meta"),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/big"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 2048]))
        .mount(&server)
        .await;

    let client = reqwest::Client::builder()
        .redirect(safe_redirect_policy(UrlPolicy::PublicOnly, 3))
        .build()
        .unwrap();

    let redir_err = client
        .get(format!("{}/redir-ssrf", server.uri()))
        .send()
        .await
        .expect_err("redirect to metadata IP must be blocked");
    assert!(redir_err.is_redirect());

    let resp = client
        .get(format!("{}/big", server.uri()))
        .send()
        .await
        .unwrap();
    let too_big = read_bounded_bytes(resp, 512).await;
    assert!(matches!(too_big, Err(CoreError::Parse(_))));
}

#[tokio::test]
async fn test_policy_dns_resolver_blocks_ssrf_and_https_downgrade_redirects() {
    let public_dns = PolicyDnsResolver::new(UrlPolicy::PublicOnly);
    for host in [
        "localhost",
        "sub.localhost",
        "127.0.0.1",
        "::1",
        "169.254.169.254",
        "10.0.0.1",
        "printer.local",
        "metadata.internal",
    ] {
        assert!(
            matches!(public_dns.resolve_host(host).await, Err(CoreError::Dns(_))),
            "expected PublicOnly PolicyDnsResolver to reject {host:?}"
        );
    }

    let test_dns = PolicyDnsResolver::new(UrlPolicy::AllowLoopbackForTests);
    let loopback_ips = test_dns
        .resolve_host("127.0.0.1")
        .await
        .expect("AllowLoopbackForTests allows 127.0.0.1");
    assert_eq!(loopback_ips, vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))]);
    assert!(
        matches!(
            test_dns.resolve_host("169.254.169.254").await,
            Err(CoreError::Dns(_))
        ),
        "AllowLoopbackForTests must still reject metadata/private IPs"
    );

    // safe_redirect_policy_with_https blocks redirects downgrading to plain http://
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/downgrade"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "http://example.com/dns-query"),
        )
        .mount(&server)
        .await;
    let https_client = reqwest::Client::builder()
        .redirect(safe_redirect_policy_with_https(
            UrlPolicy::PublicOnly,
            3,
            true,
        ))
        .build()
        .unwrap();
    let err = https_client
        .get(format!("{}/downgrade", server.uri()))
        .send()
        .await
        .expect_err("HTTPS-only redirect policy must block downgrade to http://");
    assert!(err.is_redirect());
}

#[test]
fn test_validate_tracker_url_blocks_loopback_lan_ula_and_metadata_across_schemes() {
    for ok in [
        "udp://tracker.opentrackr.org:1337/announce",
        "http://tracker.public.example:80/announce",
        "https://tracker.tamersunion.org:443/announce",
        "wss://tracker.webtorrent.example:443",
    ] {
        assert!(
            validate_tracker_url(ok, UrlPolicy::PublicOnly).is_ok(),
            "expected public tracker {ok:?} to be allowed"
        );
    }

    for bad in [
        "",
        "   ",
        "udp://127.0.0.1:1337/announce",
        "http://127.0.0.1:8080/announce",
        "https://127.1:443/announce",
        "udp://127.1:1337/announce",
        "udp://2130706433:1337/announce",
        "udp://0x7f000001:1337/announce",
        "udp://[::1]:1337/announce",
        "http://localhost:6969/announce",
        "udp://sub.localhost:1337/announce",
        "wss://localhost.:443/announce",
        "udp://10.0.0.1:1337/announce",
        "http://172.16.0.1:80/announce",
        "https://192.168.1.1:443/announce",
        "http://169.254.169.254/latest/meta-data/",
        "udp://[fe80::1]:1337/announce",
        "udp://[::ffff:169.254.169.254]:1337/announce",
        "udp://[fc00::1]:1337/announce",
        "https://[fd00::1]:443/announce",
        "udp://100.64.0.1:1337/announce",
        "udp://printer.local:1337/announce",
        "http://metadata.internal/announce",
        "https://router.home.arpa/announce",
        "https://user:pass@tracker.example.com/announce",
        "udp://tracker.example.com:1337/announce\nInjected",
        "file:///etc/passwd",
        "ws://tracker.example.com:80",
        "ftp://tracker.example.com/announce",
        "javascript:alert(1)",
    ] {
        let res = validate_tracker_url(bad, UrlPolicy::PublicOnly);
        assert!(
            matches!(res, Err(CoreError::InvalidConfig(_))),
            "expected PublicOnly rejection for tracker {bad:?}, got {res:?}"
        );
    }
}
