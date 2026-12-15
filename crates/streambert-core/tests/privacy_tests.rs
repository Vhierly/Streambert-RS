use streambert_core::privacy::{
    check_and_record_url, check_and_record_urls, load_privacy_stats, reset_privacy_stats,
    FilterDecision, PrivacyFilter, PrivacyFilterSettings, MAX_RECENT_BLOCKED, PRIVACY_STATS_KEY,
};
use streambert_core::storage::Storage;

#[test]
fn test_privacy_filter_evaluates_exact_subdomains_and_safe_urls() {
    let settings = PrivacyFilterSettings::default();
    assert!(settings.enabled);

    assert!(matches!(
        PrivacyFilter::evaluate_url(&settings, "https://ads.doubleclick.net/pixel.gif"),
        FilterDecision::Blocked { ref domain, .. } if domain == "ads.doubleclick.net"
    ));
    assert!(matches!(
        PrivacyFilter::evaluate_url(&settings, "https://popads.net/pop.js"),
        FilterDecision::Blocked { .. }
    ));

    // Must not false-positive on suffix-similar legitimate domains or magnet links.
    assert_eq!(
        PrivacyFilter::evaluate_url(&settings, "https://notdoubleclick.net/video.mp4"),
        FilterDecision::Allowed
    );
    assert_eq!(
        PrivacyFilter::evaluate_url(&settings, "https://api.themoviedb.org/3/trending/all/day"),
        FilterDecision::Allowed
    );
    assert_eq!(
        PrivacyFilter::evaluate_url(
            &settings,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"
        ),
        FilterDecision::Allowed
    );
}

#[test]
fn test_privacy_filter_custom_domains_normalization_and_disabled_mode() {
    let storage = Storage::open_in_memory().expect("in-memory db");
    let raw_settings = PrivacyFilterSettings {
        enabled: true,
        custom_blocked_domains: vec![
            "https://*.Tracker.Example.COM/beacon.js".to_owned(),
            "tracker.example.com".to_owned(),
            "invalid-without-dot".to_owned(),
            "".to_owned(),
        ],
    };
    let saved = raw_settings.save(&storage).expect("save settings");
    assert_eq!(
        saved.custom_blocked_domains,
        vec!["tracker.example.com".to_owned()]
    );

    let loaded = PrivacyFilterSettings::load(&storage).expect("load settings");
    assert_eq!(loaded, saved);

    assert!(matches!(
        PrivacyFilter::evaluate_url(&loaded, "https://sub.tracker.example.com/ad"),
        FilterDecision::Blocked { ref reason, .. } if reason == "Custom blocklist"
    ));

    let disabled = PrivacyFilterSettings {
        enabled: false,
        custom_blocked_domains: saved.custom_blocked_domains,
    };
    assert_eq!(
        PrivacyFilter::evaluate_url(&disabled, "https://ads.doubleclick.net/pixel.gif"),
        FilterDecision::Allowed
    );
}

#[test]
fn test_privacy_filter_persists_block_counter_ring_buffer_and_resets() {
    let storage = Storage::open_in_memory().expect("in-memory db");
    let settings = PrivacyFilterSettings::default();

    for i in 0..(MAX_RECENT_BLOCKED + 5) {
        let url = format!("https://sub{i}.doubleclick.net/ad?i={i}");
        let decision = check_and_record_url(&storage, &settings, &url, 1_700_000_000 + i as i64)
            .expect("record blocked url");
        assert!(matches!(decision, FilterDecision::Blocked { .. }));
    }

    let allowed = check_and_record_url(
        &storage,
        &settings,
        "https://cdn.example.com/stream.m3u8",
        1_700_000_999,
    )
    .expect("check allowed url");
    assert_eq!(allowed, FilterDecision::Allowed);

    let stats = load_privacy_stats(&storage).expect("load stats");
    assert_eq!(stats.blocked_total, (MAX_RECENT_BLOCKED + 5) as u64);
    assert_eq!(stats.recent_blocked.len(), MAX_RECENT_BLOCKED);
    assert_eq!(
        stats.recent_blocked[0].domain,
        format!("sub{}.doubleclick.net", MAX_RECENT_BLOCKED + 4)
    );
    assert!(stats.builtin_rule_count >= 40);

    let reset = reset_privacy_stats(&storage).expect("reset stats");
    assert_eq!(reset.blocked_total, 0);
    assert!(reset.recent_blocked.is_empty());
}

#[test]
fn test_privacy_concurrent_stats_and_idn_punycode() {
    use std::sync::Arc;

    let idn_settings = PrivacyFilterSettings {
        enabled: true,
        custom_blocked_domains: vec!["bücher.example".to_owned()],
    }
    .normalize();
    assert_eq!(
        idn_settings.custom_blocked_domains,
        vec!["xn--bcher-kva.example".to_owned()]
    );
    assert!(matches!(
        PrivacyFilter::evaluate_url(&idn_settings, "https://sub.bücher.example/ad.js"),
        FilterDecision::Blocked { .. }
    ));

    let storage = Arc::new(Storage::open_in_memory().expect("mem db"));
    let settings = Arc::new(PrivacyFilterSettings::default());
    let mut handles = Vec::new();
    for t in 0..8 {
        let s = Arc::clone(&storage);
        let cfg = Arc::clone(&settings);
        handles.push(std::thread::spawn(move || {
            for i in 0..10 {
                let url = format!("https://t{t}-{i}.doubleclick.net/px");
                check_and_record_url(&s, &cfg, &url, 1_700_000_000).unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let stats = load_privacy_stats(&storage).unwrap();
    assert_eq!(stats.blocked_total, 80);
}

#[test]
fn test_check_and_record_urls_batches_multiple_blocks_accurately() {
    let storage = Storage::open_in_memory().expect("in-memory db");
    let settings = PrivacyFilterSettings {
        enabled: true,
        custom_blocked_domains: vec!["tracker.custom.invalid".to_owned()],
    };
    let urls = [
        "https://cdn.example.com/ok.mp4",
        "https://sub.tracker.custom.invalid/ad.mp4",
        "https://ads.doubleclick.net/beacon.js",
        "https://stream.example.org/video.mkv",
    ];
    let decisions =
        check_and_record_urls(&storage, &settings, &urls, 1_700_000_500).expect("batch eval");

    assert_eq!(decisions.len(), 4);
    assert_eq!(decisions[0], FilterDecision::Allowed);
    assert!(matches!(
        decisions[1],
        FilterDecision::Blocked { ref domain, ref reason }
            if domain == "sub.tracker.custom.invalid" && reason == "Custom blocklist"
    ));
    assert!(matches!(
        decisions[2],
        FilterDecision::Blocked { ref domain, .. } if domain == "ads.doubleclick.net"
    ));
    assert_eq!(decisions[3], FilterDecision::Allowed);

    let stats = load_privacy_stats(&storage).expect("load stats");
    assert_eq!(stats.blocked_total, 2);
    assert_eq!(stats.recent_blocked.len(), 2);
    assert_eq!(stats.recent_blocked[0].domain, "ads.doubleclick.net");
    assert_eq!(stats.recent_blocked[1].domain, "sub.tracker.custom.invalid");
}

#[test]
fn test_privacy_stats_recovers_from_corrupt_persisted_row() {
    let storage = Storage::open_in_memory().expect("in-memory db");
    let settings = PrivacyFilterSettings::default();

    for corrupt in [serde_json::Value::Null, serde_json::json!("bad")] {
        storage
            .set_setting(PRIVACY_STATS_KEY, &corrupt)
            .expect("seed corrupt privacy_block_stats");
        let stats = load_privacy_stats(&storage).expect("load recovers from corrupt row");
        assert_eq!(stats.blocked_total, 0);
        assert!(stats.recent_blocked.is_empty());
    }

    let decision = check_and_record_url(
        &storage,
        &settings,
        "https://ads.doubleclick.net/px",
        1_700_000_600,
    )
    .expect("check_and_record_url heals corrupt privacy_block_stats");
    assert!(matches!(decision, FilterDecision::Blocked { .. }));

    let healed = load_privacy_stats(&storage).expect("load healed stats");
    assert_eq!(healed.blocked_total, 1);
    assert_eq!(healed.recent_blocked.len(), 1);
    assert_eq!(healed.recent_blocked[0].domain, "ads.doubleclick.net");
}

#[test]
fn test_privacy_filter_evaluates_udp_and_wss_tracker_urls() {
    let settings = PrivacyFilterSettings {
        enabled: true,
        custom_blocked_domains: vec![
            "tracker.blocked.example".to_owned(),
            "bücher.example".to_owned(),
        ],
    }
    .normalize();

    assert!(matches!(
        PrivacyFilter::evaluate_url(&settings, "udp://ads.doubleclick.net:1337/announce"),
        FilterDecision::Blocked { ref domain, .. } if domain == "ads.doubleclick.net"
    ));
    assert!(matches!(
        PrivacyFilter::evaluate_url(&settings, "wss://sub.tracker.blocked.example:443/announce"),
        FilterDecision::Blocked { ref domain, ref reason }
            if domain == "sub.tracker.blocked.example" && reason == "Custom blocklist"
    ));
    assert!(matches!(
        PrivacyFilter::evaluate_url(&settings, "udp://sub.bücher.example:6969/announce"),
        FilterDecision::Blocked { ref domain, .. } if domain == "sub.xn--bcher-kva.example"
    ));

    assert_eq!(
        PrivacyFilter::evaluate_url(&settings, "udp://tracker.opentrackr.org:1337/announce"),
        FilterDecision::Allowed
    );
    assert_eq!(
        PrivacyFilter::evaluate_url(
            &settings,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce"
        ),
        FilterDecision::Allowed
    );
}
