use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use streambert_core::catalog::anilist::{
    build_anilist_seasons, AniListClient, AniListDate, AniListMedia, AniListTitle,
    ANILIST_CACHE_TTL_SECS, ANILIST_RELEASING_CACHE_TTL_SECS,
};
use streambert_core::catalog::tmdb::{
    img_url, TmdbClient, EPISODE_GROUP_TTL_SECS, TMDB_CACHE_KEY_PREFIX, TMDB_IMG_BASE,
    TMDB_MAX_INFLIGHT,
};
use streambert_core::discover::{DiscoverMode, ExploreFilters, MediaKind};
use streambert_core::error::CoreError;
use streambert_core::secrets::SecretString;
use streambert_core::storage::Storage;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

struct RecordingDelayedResponder {
    arrivals: Arc<Mutex<Vec<Instant>>>,
    delay: Duration,
}

impl Respond for RecordingDelayedResponder {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        self.arrivals.lock().unwrap().push(Instant::now());
        ResponseTemplate::new(200)
            .set_body_json(json!({ "ok": true }))
            .set_delay(self.delay)
    }
}

#[tokio::test]
async fn test_tmdb_auth_error_and_concurrency_cap() {
    let server = MockServer::start().await;
    let secret = SecretString::from("super-secret-tmdb-token-xyz");
    let client = TmdbClient::new(
        reqwest::Client::new(),
        format!("{}/", server.uri()),
        secret,
        "en-US",
    );

    // Token must never leak in Debug output.
    let debug_str = format!("{client:?}");
    assert!(!debug_str.contains("super-secret-tmdb-token-xyz"));

    // 401 -> CoreError::Unauthorized(401)
    Mock::given(method("GET"))
        .and(path("/movie/unauthorized"))
        .respond_with(ResponseTemplate::new(401).set_body_string("bad token"))
        .expect(1)
        .mount(&server)
        .await;

    let err_401 = client
        .fetch_value("/movie/unauthorized")
        .await
        .expect_err("401 should fail");
    assert!(matches!(err_401, CoreError::Unauthorized(401)));
    assert!(!err_401.to_string().contains("super-secret-tmdb-token-xyz"));

    // 403 -> CoreError::Unauthorized(403)
    Mock::given(method("GET"))
        .and(path("/movie/forbidden"))
        .respond_with(ResponseTemplate::new(403).set_body_string("forbidden"))
        .expect(1)
        .mount(&server)
        .await;

    let err_403 = client
        .fetch_value("/movie/forbidden")
        .await
        .expect_err("403 should fail");
    assert!(matches!(err_403, CoreError::Unauthorized(403)));

    // 500 -> CoreError::HttpStatus
    Mock::given(method("GET"))
        .and(path("/movie/boom"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream error"))
        .expect(1)
        .mount(&server)
        .await;

    let err_500 = client
        .fetch_value("/movie/boom")
        .await
        .expect_err("500 should fail");
    assert!(matches!(
        err_500,
        CoreError::HttpStatus { status: 500, ref body } if body == "upstream error"
    ));

    // Concurrency cap: TMDB_MAX_INFLIGHT (4) permits max across 8 concurrent requests.
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let delay = Duration::from_secs(1);
    for idx in 0..(TMDB_MAX_INFLIGHT * 2) {
        Mock::given(method("GET"))
            .and(path(format!("/movie/{idx}")))
            .respond_with(RecordingDelayedResponder {
                arrivals: Arc::clone(&arrivals),
                delay,
            })
            .expect(1)
            .mount(&server)
            .await;
    }

    let client = Arc::new(client);
    let mut set = JoinSet::new();
    for idx in 0..(TMDB_MAX_INFLIGHT * 2) {
        let c = Arc::clone(&client);
        set.spawn(async move { c.fetch_value(&format!("/movie/{idx}")).await });
    }
    while let Some(res) = set.join_next().await {
        let val = res.unwrap().unwrap();
        assert_eq!(val["ok"], true);
    }

    let recorded = arrivals.lock().unwrap();
    assert_eq!(recorded.len(), TMDB_MAX_INFLIGHT * 2);
    // The 5th request could not start until at least one of the first 4 received its response.
    let delta = recorded[TMDB_MAX_INFLIGHT].duration_since(recorded[0]);
    assert!(
        delta >= Duration::from_millis(500),
        "expected semaphore gating between first and second wave, got {delta:?}"
    );
}

#[tokio::test]
async fn test_tmdb_discover_and_episode_group_sqlite_cache() {
    assert_eq!(
        img_url(Some("/abc.jpg"), "w500").as_deref(),
        Some(format!("{TMDB_IMG_BASE}/w500/abc.jpg").as_str())
    );
    assert_eq!(img_url(Some(""), "w500"), None);
    assert_eq!(img_url(None, "w500"), None);

    let server = MockServer::start().await;
    let client = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-read-token"),
        "en-US",
    );

    // Discover (en-US) - expect(1) proves second call hits in-memory cache.
    Mock::given(method("GET"))
        .and(path("/discover/movie"))
        .and(header("authorization", "Bearer tmdb-read-token"))
        .and(query_param("language", "en-US"))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "page": 2,
            "results": [{ "id": 101 }]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let filters = ExploreFilters {
        mode: DiscoverMode::Movie,
        ..Default::default()
    };
    let first = client
        .discover(&filters, 2, "US", "2026-01-01")
        .await
        .unwrap();
    assert_eq!(first["results"][0]["id"], 101);

    let cached = client
        .discover(&filters, 2, "US", "2026-01-01")
        .await
        .unwrap();
    assert_eq!(cached, first);

    // Changing language clears in-memory cache and sends new language query param.
    client.set_language("ja-JP");
    Mock::given(method("GET"))
        .and(path("/discover/movie"))
        .and(query_param("language", "ja-JP"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "page": 2,
            "results": [{ "id": 202 }]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let ja_res = client
        .discover(&filters, 2, "US", "2026-01-01")
        .await
        .unwrap();
    assert_eq!(ja_res["results"][0]["id"], 202);

    // search_multi encodes query and clamps page >= 1.
    Mock::given(method("GET"))
        .and(path("/search/multi"))
        .and(query_param("query", "cowboy bebop"))
        .and(query_param("page", "1"))
        .and(query_param("language", "ja-JP"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 303 }]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let search_res = client.search_multi("cowboy bebop", 0).await.unwrap();
    assert_eq!(search_res["results"][0]["id"], 303);

    // Episode group SQLite persistent cache is isolated per active language.
    let storage = Storage::open_in_memory().unwrap();
    Mock::given(method("GET"))
        .and(path("/tv/episode_group/grp-99"))
        .and(query_param("language", "ja-JP"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "grp-99",
            "name": "Japanese Arcs"
        })))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/episode_group/grp-99"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "grp-99",
            "name": "English Arcs"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let base_now = 1_700_000_000_i64;
    let eg1 = client
        .fetch_episode_group("grp-99", &storage, base_now)
        .await
        .unwrap();
    assert_eq!(eg1["name"], "Japanese Arcs");

    // A fresh client with the same language and empty in-memory cache hits the SQLite entry.
    let fresh_client = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-read-token"),
        "ja-JP",
    );
    let eg2 = fresh_client
        .fetch_episode_group("grp-99", &storage, base_now + 60)
        .await
        .unwrap();
    assert_eq!(eg2, eg1);

    // A different language must not reuse the ja-JP cache entry.
    let en_client = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-read-token"),
        "en-US",
    );
    let en_eg = en_client
        .fetch_episode_group("grp-99", &storage, base_now + 60)
        .await
        .unwrap();
    assert_eq!(en_eg["name"], "English Arcs");

    // A fresh same-language client hits the isolated en-US SQLite entry before TTL.
    let en_fresh_client = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-read-token"),
        "en-US",
    );
    let en_cached = en_fresh_client
        .fetch_episode_group("grp-99", &storage, base_now + 120)
        .await
        .unwrap();
    assert_eq!(en_cached, en_eg);

    // After EPISODE_GROUP_TTL_SECS, the same-language entry expires and refetches.
    let eg3 = fresh_client
        .fetch_episode_group("grp-99", &storage, base_now + EPISODE_GROUP_TTL_SECS)
        .await
        .unwrap();
    assert_eq!(eg3["id"], "grp-99");
    assert_eq!(eg3["name"], "Japanese Arcs");
}

#[tokio::test]
async fn test_anilist_mismatch_eviction_and_sequel_seasons() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    // Seed SQLite cache with a mismatched title under the tmdb_42 key.
    let wrong_media = AniListMedia {
        id: 999,
        id_mal: None,
        status: Some("FINISHED".to_owned()),
        next_airing_episode: None,
        title: AniListTitle {
            romaji: Some("Totally Wrong Anime".to_owned()),
            english: Some("Wrong Show".to_owned()),
            native: None,
        },
        episodes: Some(12),
        start_date: Some(AniListDate {
            year: Some(2020),
            month: Some(1),
        }),
        season_year: Some(2020),
        relations: Vec::new(),
    };
    storage
        .set_cache(
            "anilist_v2:ANIME:tmdb_42",
            &serde_json::to_string(&wrong_media).unwrap(),
            now + ANILIST_CACHE_TTL_SECS,
        )
        .unwrap();

    // Mock GraphQL endpoint returning the real media with GraphQL edges wrapper.
    let graphql_payload = json!({
        "data": {
            "Media": {
                "id": 16498,
                "idMal": 16498,
                "status": "FINISHED",
                "nextAiringEpisode": null,
                "title": {
                    "romaji": "Shingeki no Kyojin",
                    "english": "Attack on Titan",
                    "native": "進撃の巨人"
                },
                "episodes": 25,
                "startDate": { "year": 2013, "month": 4 },
                "seasonYear": 2013,
                "relations": {
                    "edges": [
                        {
                            "relationType": "SEQUEL",
                            "node": {
                                "id": 20958,
                                "idMal": 25777,
                                "type": "ANIME",
                                "format": "TV",
                                "title": {
                                    "romaji": "Shingeki no Kyojin Season 2",
                                    "english": "Attack on Titan Season 2",
                                    "native": null
                                },
                                "episodes": 12,
                                "startDate": { "year": 2017, "month": 4 },
                                "seasonYear": 2017
                            }
                        },
                        {
                            "relationType": "SEQUEL",
                            "node": {
                                "id": 99147,
                                "type": "ANIME",
                                "format": "TV_SHORT",
                                "title": {
                                    "romaji": "Shingeki no Kyojin Season 3",
                                    "english": null,
                                    "native": null
                                },
                                "episodes": 12,
                                "startDate": null,
                                "seasonYear": 2018
                            }
                        },
                        {
                            "relationType": "SEQUEL",
                            "node": {
                                "id": 50001,
                                "type": "ANIME",
                                "format": "OVA",
                                "title": {
                                    "romaji": "Excluded OVA",
                                    "english": null,
                                    "native": null
                                },
                                "episodes": 3,
                                "startDate": { "year": 2014, "month": 12 },
                                "seasonYear": 2014
                            }
                        },
                        {
                            "relationType": "PREQUEL",
                            "node": {
                                "id": 50002,
                                "type": "ANIME",
                                "format": "TV",
                                "title": {
                                    "romaji": "Excluded Prequel",
                                    "english": null,
                                    "native": null
                                },
                                "episodes": 1,
                                "startDate": { "year": 2012, "month": 1 },
                                "seasonYear": 2012
                            }
                        },
                        {
                            "relationType": "SEQUEL",
                            "node": {
                                "id": 50003,
                                "type": "MANGA",
                                "format": "MANGA",
                                "title": {
                                    "romaji": "Excluded Manga",
                                    "english": null,
                                    "native": null
                                },
                                "episodes": null,
                                "startDate": { "year": 2013, "month": 1 },
                                "seasonYear": 2013
                            }
                        }
                    ]
                }
            }
        }
    });

    Mock::given(method("POST"))
        .and(path("/"))
        .and(header("accept", "application/json"))
        .and(body_string_contains("Media(search:"))
        .respond_with(ResponseTemplate::new(200).set_body_json(graphql_payload))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(header("accept", "application/json"))
        .and(body_string_contains("id_in"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Page": {
                    "media": [
                        { "id": 20958, "relations": { "edges": [] } },
                        { "id": 99147, "relations": { "edges": [] } }
                    ]
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());

    // Mismatch causes eviction and refetch.
    let fetched = client
        .fetch_media("Attack on Titan", "ANIME", Some(42), &storage, now)
        .await
        .unwrap()
        .expect("media should be returned");
    assert_eq!(fetched.id, 16498);

    // Second fetch hits SQLite cache (which stores relations as a JSON array) without hitting server.
    let cached = client
        .fetch_media("attack on titan", "ANIME", Some(42), &storage, now + 120)
        .await
        .unwrap()
        .expect("cached media should be returned");
    assert_eq!(cached, fetched);

    // Build seasons: main + TV/TV_SHORT ANIME SEQUELs sorted ascending by (year, month).
    let seasons = build_anilist_seasons(&fetched);
    assert_eq!(seasons.len(), 3);

    assert_eq!(seasons[0].season_num, 1);
    assert_eq!(seasons[0].id, 16498);
    assert_eq!(seasons[0].mal_id, Some(16498));
    assert_eq!(seasons[0].title, "Attack on Titan");
    assert_eq!(seasons[0].episodes, Some(25));
    assert_eq!(seasons[0].year, 2013);
    assert_eq!(seasons[0].month, 4);

    assert_eq!(seasons[1].season_num, 2);
    assert_eq!(seasons[1].id, 20958);
    assert_eq!(seasons[1].mal_id, Some(25777));
    assert_eq!(seasons[1].title, "Attack on Titan Season 2");
    assert_eq!(seasons[1].year, 2017);
    assert_eq!(seasons[1].month, 4);

    assert_eq!(seasons[2].season_num, 3);
    assert_eq!(seasons[2].id, 99147);
    assert_eq!(seasons[2].mal_id, None);
    assert_eq!(seasons[2].title, "Shingeki no Kyojin Season 3");
    assert_eq!(seasons[2].year, 2018);
    assert_eq!(seasons[2].month, 0);

    // Null Media returns Ok(None) and uses title-based cache key when tmdb_id is None.
    let null_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(header("accept", "application/json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "Media": null }
        })))
        .expect(1)
        .mount(&null_server)
        .await;

    let null_client = AniListClient::new(reqwest::Client::new(), null_server.uri());
    let missing = null_client
        .fetch_media("No Such Anime", "ANIME", None, &storage, now)
        .await
        .unwrap();
    assert_eq!(missing, None);
    assert_eq!(
        storage
            .get_cache("anilist_v2:ANIME:no such anime", now)
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn test_anilist_stale_cache_fallback_and_mismatch_rejection_on_network_error() {
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    // Bind and immediately drop a loopback TCP listener so connection deterministically fails.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = listener.local_addr().unwrap().port();
    drop(listener);

    let client = AniListClient::new(
        reqwest::Client::new(),
        format!("http://127.0.0.1:{closed_port}"),
    );

    // 1. Seed a valid stale entry (expires_at <= now) for "Frieren".
    let frieren_media = AniListMedia {
        id: 154587,
        id_mal: Some(52991),
        status: Some("FINISHED".to_owned()),
        next_airing_episode: None,
        title: AniListTitle {
            romaji: Some("Sousou no Frieren".to_owned()),
            english: Some("Frieren: Beyond Journey's End".to_owned()),
            native: Some("葬送のフリーレン".to_owned()),
        },
        episodes: Some(28),
        start_date: Some(AniListDate {
            year: Some(2023),
            month: Some(9),
        }),
        season_year: Some(2023),
        relations: Vec::new(),
    };
    storage
        .set_cache(
            "anilist_v2:ANIME:frieren",
            &serde_json::to_string(&frieren_media).unwrap(),
            now - 60,
        )
        .unwrap();

    let fallback = client
        .fetch_media("Frieren", "ANIME", None, &storage, now)
        .await
        .expect("network failure should fall back to valid stale cache")
        .expect("stale media should be returned");
    assert_eq!(fallback, frieren_media);

    // Empty/whitespace search_title must not spuriously match cached title.
    storage
        .set_cache(
            "anilist_v2:ANIME:tmdb_505",
            &serde_json::to_string(&frieren_media).unwrap(),
            now + 600,
        )
        .unwrap();
    let empty_err = client
        .fetch_media("   ", "ANIME", Some(505), &storage, now)
        .await
        .expect_err("whitespace query must reject cached mismatch and hit failing network");
    assert!(matches!(empty_err, CoreError::Network(_)));
    assert_eq!(
        storage
            .get_cache_entry("anilist_v2:ANIME:tmdb_505")
            .unwrap(),
        None
    );

    // 2. Seed a mismatched stale entry ("Wrong Show" with expires_at <= now) for "Frieren".
    let wrong_media = AniListMedia {
        id: 999,
        id_mal: None,
        status: Some("FINISHED".to_owned()),
        next_airing_episode: None,
        title: AniListTitle {
            romaji: Some("Wrong Show".to_owned()),
            english: Some("Wrong Show".to_owned()),
            native: None,
        },
        episodes: Some(12),
        start_date: Some(AniListDate {
            year: Some(2020),
            month: Some(1),
        }),
        season_year: Some(2020),
        relations: Vec::new(),
    };
    storage
        .set_cache(
            "anilist_v2:ANIME:frieren",
            &serde_json::to_string(&wrong_media).unwrap(),
            now - 10,
        )
        .unwrap();

    let err = client
        .fetch_media("Frieren", "ANIME", None, &storage, now)
        .await
        .expect_err("mismatched stale entry must be deleted and network error returned");
    assert!(matches!(err, CoreError::Network(_)));
    assert_eq!(
        storage.get_cache_entry("anilist_v2:ANIME:frieren").unwrap(),
        None
    );
}

#[tokio::test]
async fn test_anilist_malformed_live_media_falls_back_to_stale_cache() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    let stale_media = AniListMedia {
        id: 4002,
        id_mal: None,
        status: Some("FINISHED".to_owned()),
        next_airing_episode: None,
        title: AniListTitle {
            romaji: Some("Fallback Show".to_owned()),
            english: Some("Fallback Show".to_owned()),
            native: None,
        },
        episodes: Some(12),
        start_date: Some(AniListDate {
            year: Some(2022),
            month: Some(4),
        }),
        season_year: Some(2022),
        relations: Vec::new(),
    };
    storage
        .set_cache(
            "anilist_v2:ANIME:tmdb_4002",
            &serde_json::to_string(&stale_media).unwrap(),
            now - 60,
        )
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "Media": { "id": 4002 } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Fallback Show", "ANIME", Some(4002), &storage, now)
        .await
        .expect("malformed live Media should fall back to stale cache")
        .expect("stale cached media should be returned");
    assert_eq!(media, stale_media);
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_malformed_live_media_without_cache_returns_parse_error() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "Media": { "id": 4010 } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let err = client
        .fetch_media("No Cache Show", "ANIME", Some(4010), &storage, now)
        .await
        .expect_err("malformed live Media without stale cache must fail");
    assert!(matches!(err, CoreError::Parse(_)), "unexpected: {err}");
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_malformed_first_candidate_tries_fallback_title() {
    struct MalformedFirstResponder;

    impl Respond for MalformedFirstResponder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let search = body["variables"]["search"].as_str().unwrap_or_default();
            if search == "Bad Title" {
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "data": { "Media": { "id": "bad" } } }))
            } else {
                ResponseTemplate::new(200).set_body_json(json!({
                    "data": {
                        "Media": {
                            "id": 4500,
                            "status": "FINISHED",
                            "title": {
                                "romaji": "Good Title",
                                "english": "Good Title",
                                "native": null
                            },
                            "episodes": 12,
                            "startDate": { "year": 2021, "month": 1 },
                            "seasonYear": 2021,
                            "relations": { "edges": [] }
                        }
                    }
                }))
            }
        }
    }

    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(MalformedFirstResponder)
        .expect(2)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media_for_kind(
            "Bad Title",
            &["Good Title"],
            "ANIME",
            None,
            None,
            &storage,
            now,
        )
        .await
        .expect("malformed first candidate should try fallback title")
        .expect("fallback title should match");
    assert_eq!(media.id, 4500);
    assert_eq!(media.title.romaji.as_deref(), Some("Good Title"));
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_releasing_schedule_ttl_and_legacy_cache_refresh() {
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_796_620_000_i64;

    // 1. Seed a legacy cached entry (status: None) with a far-future expiry; it should refresh live.
    let legacy_media = AniListMedia {
        id: 212888,
        id_mal: Some(64340),
        status: None,
        next_airing_episode: None,
        title: AniListTitle {
            romaji: Some("Tempal: Item no Chikara".to_owned()),
            english: Some("Overgeared".to_owned()),
            native: None,
        },
        episodes: Some(12),
        start_date: Some(AniListDate {
            year: Some(2026),
            month: Some(10),
        }),
        season_year: Some(2026),
        relations: Vec::new(),
    };
    storage
        .set_cache(
            "anilist_v2:ANIME:tmdb_9001",
            &serde_json::to_string(&legacy_media).unwrap(),
            now + ANILIST_CACHE_TTL_SECS,
        )
        .unwrap();

    let server = MockServer::start().await;
    let soon_airing_at = now + 900;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 212888,
                    "idMal": 64340,
                    "status": "RELEASING",
                    "nextAiringEpisode": {
                        "episode": 12,
                        "airingAt": soon_airing_at
                    },
                    "title": {
                        "romaji": "Tempal: Item no Chikara",
                        "english": "Overgeared",
                        "native": null
                    },
                    "episodes": 12,
                    "startDate": { "year": 2026, "month": 10 },
                    "seasonYear": 2026,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let refreshed = client
        .fetch_media("Overgeared", "ANIME", Some(9001), &storage, now)
        .await
        .unwrap()
        .expect("refreshed media should be returned");
    assert_eq!(refreshed.status.as_deref(), Some("RELEASING"));

    let seasons = build_anilist_seasons(&refreshed);
    assert_eq!(seasons.len(), 1);
    assert_eq!(seasons[0].status.as_deref(), Some("RELEASING"));
    assert_eq!(seasons[0].next_airing_episode, Some(12));
    assert_eq!(seasons[0].next_airing_at, Some(soon_airing_at));

    // Cache expiry is capped to airingAt + 60 (< now + ANILIST_RELEASING_CACHE_TTL_SECS).
    let (_, expires_at) = storage
        .get_cache_entry("anilist_v2:ANIME:tmdb_9001")
        .unwrap()
        .expect("cache entry should exist");
    assert_eq!(expires_at, soon_airing_at + 60);
    assert!(expires_at <= now + ANILIST_RELEASING_CACHE_TTL_SECS);
}

#[tokio::test]
async fn test_tmdb_429_retry_cache_cap_and_anilist_graphql_errors() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    assert_eq!(
        img_url(Some("no-slash.jpg"), "w500").as_deref(),
        Some(format!("{TMDB_IMG_BASE}/w500/no-slash.jpg").as_str())
    );

    struct Retry429Responder {
        hits: AtomicUsize,
    }
    impl Respond for Retry429Responder {
        fn respond(&self, _request: &Request) -> ResponseTemplate {
            let n = self.hits.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                ResponseTemplate::new(429).insert_header("retry-after", "0")
            } else {
                ResponseTemplate::new(200).set_body_json(json!({ "ok": true }))
            }
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/movie/retry"))
        .respond_with(Retry429Responder {
            hits: AtomicUsize::new(0),
        })
        .expect(2)
        .mount(&server)
        .await;

    let tmdb = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tok"),
        "en-US",
    );
    let val = tmdb.fetch_value("/movie/retry").await.unwrap();
    assert_eq!(val["ok"], true);
    server.verify().await;

    // AniList GraphQL error payload returns CoreError::Parse rather than silent Ok(None).
    let gql_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "errors": [{ "message": "Too Many Requests" }],
            "data": { "Media": null }
        })))
        .mount(&gql_server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let anilist = AniListClient::new(reqwest::Client::new(), gql_server.uri());
    let gql_err = anilist
        .fetch_media("Frieren", "ANIME", None, &storage, 1_700_000_000)
        .await
        .expect_err("GraphQL errors must surface");
    assert!(matches!(gql_err, CoreError::Parse(_)));
}

#[tokio::test]
async fn test_anilist_multihop_sequels_live_mismatch_and_movie_tv_cache_separation() {
    // 1. 3-season chain: S1 -> S2 -> S3 (RELEASING + nextAiringEpisode), cached with S3 TTL.
    let chain_server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;
    let s3_airing_at = now + 900;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .and(body_string_contains("Chain Anime"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 1001,
                    "idMal": 55001,
                    "status": "FINISHED",
                    "nextAiringEpisode": null,
                    "title": {
                        "romaji": "Chain Anime",
                        "english": "Chain Anime",
                        "native": "チェーンアニメ"
                    },
                    "episodes": 12,
                    "startDate": { "year": 2022, "month": 1 },
                    "seasonYear": 2022,
                    "relations": {
                        "edges": [
                            {
                                "relationType": "SEQUEL",
                                "node": {
                                    "id": 1002,
                                    "idMal": 55002,
                                    "type": "ANIME",
                                    "format": "TV",
                                    "status": "FINISHED",
                                    "nextAiringEpisode": null,
                                    "title": {
                                        "romaji": "Chain Anime 2nd Season",
                                        "english": "Chain Anime Season 2",
                                        "native": null
                                    },
                                    "episodes": 12,
                                    "startDate": { "year": 2023, "month": 4 },
                                    "seasonYear": 2023
                                }
                            }
                        ]
                    }
                }
            }
        })))
        .expect(1)
        .mount(&chain_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("id_in"))
        .and(body_string_contains("1002"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Page": {
                    "media": [
                        {
                            "id": 1002,
                            "relations": {
                                "edges": [
                                    {
                                        "relationType": "SEQUEL",
                                        "node": {
                                            "id": 1003,
                                            "idMal": 55003,
                                            "type": "ANIME",
                                            "format": "TV",
                                            "status": "RELEASING",
                                            "nextAiringEpisode": {
                                                "episode": 7,
                                                "airingAt": s3_airing_at
                                            },
                                            "title": {
                                                "romaji": "Chain Anime 3rd Season",
                                                "english": "Chain Anime Season 3",
                                                "native": null
                                            },
                                            "episodes": 12,
                                            "startDate": { "year": 2024, "month": 10 },
                                            "seasonYear": 2024
                                        }
                                    }
                                ]
                            }
                        }
                    ]
                }
            }
        })))
        .expect(1)
        .mount(&chain_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("id_in"))
        .and(body_string_contains("1003"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Page": {
                    "media": [
                        {
                            "id": 1003,
                            "relations": { "edges": [] }
                        }
                    ]
                }
            }
        })))
        .expect(1)
        .mount(&chain_server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), chain_server.uri());
    let media = client
        .fetch_media_for_kind(
            "Chain Anime",
            &[],
            "ANIME",
            Some(MediaKind::Tv),
            Some(3001),
            &storage,
            now,
        )
        .await
        .unwrap()
        .expect("3-season chain should resolve");
    let seasons = build_anilist_seasons(&media);
    assert_eq!(seasons.len(), 3);
    assert_eq!(seasons[2].season_num, 3);
    assert_eq!(seasons[2].id, 1003);
    assert_eq!(seasons[2].mal_id, Some(55003));
    assert_eq!(seasons[2].status.as_deref(), Some("RELEASING"));
    assert_eq!(seasons[2].next_airing_episode, Some(7));
    assert_eq!(seasons[2].next_airing_at, Some(s3_airing_at));

    let (_, expires_at) = storage
        .get_cache_entry("anilist_v2:ANIME:tv:tmdb_3001")
        .unwrap()
        .expect("tv cache entry should exist");
    assert_eq!(expires_at, s3_airing_at + 60);
    assert!(expires_at <= now + ANILIST_RELEASING_CACHE_TTL_SECS);

    // Second fetch hits SQLite cache with 0 extra network calls.
    let cached = client
        .fetch_media_for_kind(
            "Chain Anime",
            &[],
            "ANIME",
            Some(MediaKind::Tv),
            Some(3001),
            &storage,
            now + 60,
        )
        .await
        .unwrap()
        .expect("cached 3-season chain should be returned");
    assert_eq!(build_anilist_seasons(&cached).len(), 3);
    chain_server.verify().await;

    // 2. Live title mismatch is never cached (prevents write/evict thrashing) and falls back to valid stale entry.
    let mismatch_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 9999,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Completely Unrelated Anime",
                        "english": "Completely Unrelated Anime",
                        "native": null
                    },
                    "episodes": 12,
                    "relations": { "edges": [] }
                }
            }
        })))
        .mount(&mismatch_server)
        .await;

    let mismatch_client = AniListClient::new(reqwest::Client::new(), mismatch_server.uri());
    let no_match = mismatch_client
        .fetch_media("Frieren", "ANIME", Some(4001), &storage, now)
        .await
        .unwrap();
    assert_eq!(no_match, None);
    assert_eq!(
        storage
            .get_cache_entry("anilist_v2:ANIME:tmdb_4001")
            .unwrap(),
        None
    );

    let stale_valid = AniListMedia {
        id: 154587,
        id_mal: Some(52991),
        status: Some("FINISHED".to_owned()),
        next_airing_episode: None,
        title: AniListTitle {
            romaji: Some("Sousou no Frieren".to_owned()),
            english: Some("Frieren: Beyond Journey's End".to_owned()),
            native: Some("葬送のフリーレン".to_owned()),
        },
        episodes: Some(28),
        start_date: Some(AniListDate {
            year: Some(2023),
            month: Some(9),
        }),
        season_year: Some(2023),
        relations: Vec::new(),
    };
    storage
        .set_cache(
            "anilist_v2:ANIME:tv:tmdb_4002",
            &serde_json::to_string(&stale_valid).unwrap(),
            now - 10,
        )
        .unwrap();
    let fallback = mismatch_client
        .fetch_media_for_kind(
            "Frieren",
            &[],
            "ANIME",
            Some(MediaKind::Tv),
            Some(4002),
            &storage,
            now,
        )
        .await
        .unwrap()
        .expect("stale valid cache should be preserved when live returns mismatch");
    assert_eq!(fallback.id, 154587);

    // 3. Localized title with original_name fallback caches cleanly and avoids repeat network calls.
    let loc_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Ataque a los Titanes"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "data": { "Media": null },
            "errors": [{ "message": "Not Found.", "status": 404 }]
        })))
        .expect(1)
        .mount(&loc_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("進撃の巨人"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 16498,
                    "idMal": 16498,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Shingeki no Kyojin",
                        "english": "Attack on Titan",
                        "native": "進撃の巨人"
                    },
                    "episodes": 25,
                    "startDate": { "year": 2013, "month": 4 },
                    "seasonYear": 2013,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&loc_server)
        .await;

    let loc_client = AniListClient::new(reqwest::Client::new(), loc_server.uri());
    let loc_first = loc_client
        .fetch_media_for_kind(
            "Ataque a los Titanes",
            &["進撃の巨人"],
            "ANIME",
            Some(MediaKind::Tv),
            Some(1429),
            &storage,
            now,
        )
        .await
        .unwrap()
        .expect("fallback native title should resolve");
    assert_eq!(loc_first.id, 16498);
    let loc_second = loc_client
        .fetch_media_for_kind(
            "Ataque a los Titanes",
            &["進撃の巨人"],
            "ANIME",
            Some(MediaKind::Tv),
            Some(1429),
            &storage,
            now + 30,
        )
        .await
        .unwrap()
        .expect("second localized lookup must hit SQLite cache");
    assert_eq!(loc_second, loc_first);
    loc_server.verify().await;

    // 4. Movie vs TV entries with identical numeric TMDB ID keep separate cache entries.
    let split_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Shared Title Movie"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 8001,
                    "status": "FINISHED",
                    "title": { "romaji": "Shared Title Movie", "english": "Shared Title Movie", "native": null },
                    "episodes": 1,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&split_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Shared Title Series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 8002,
                    "status": "FINISHED",
                    "title": { "romaji": "Shared Title Series", "english": "Shared Title Series", "native": null },
                    "episodes": 12,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&split_server)
        .await;

    let split_client = AniListClient::new(reqwest::Client::new(), split_server.uri());
    let movie_entry = split_client
        .fetch_media_for_kind(
            "Shared Title Movie",
            &[],
            "ANIME",
            Some(MediaKind::Movie),
            Some(777),
            &storage,
            now,
        )
        .await
        .unwrap()
        .unwrap();
    let tv_entry = split_client
        .fetch_media_for_kind(
            "Shared Title Series",
            &[],
            "ANIME",
            Some(MediaKind::Tv),
            Some(777),
            &storage,
            now,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(movie_entry.id, 8001);
    assert_eq!(tv_entry.id, 8002);

    assert!(storage
        .get_cache_entry("anilist_v2:ANIME:movie:tmdb_777")
        .unwrap()
        .is_some());
    assert!(storage
        .get_cache_entry("anilist_v2:ANIME:tv:tmdb_777")
        .unwrap()
        .is_some());

    // Subsequent reads hit distinct cache keys with 0 network calls.
    assert_eq!(
        split_client
            .fetch_media_for_kind(
                "Shared Title Movie",
                &[],
                "ANIME",
                Some(MediaKind::Movie),
                Some(777),
                &storage,
                now + 60,
            )
            .await
            .unwrap()
            .unwrap()
            .id,
        8001
    );
    assert_eq!(
        split_client
            .fetch_media_for_kind(
                "Shared Title Series",
                &[],
                "ANIME",
                Some(MediaKind::Tv),
                Some(777),
                &storage,
                now + 60,
            )
            .await
            .unwrap()
            .unwrap()
            .id,
        8002
    );
    split_server.verify().await;
}

#[tokio::test]
async fn test_anilist_fallback_continues_on_http_404_and_graphql_not_found() {
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    // 1. HTTP 404 with AniList JSON "Not Found." falls through to fallback_titles.
    let server_404 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Ataque a los Titanes"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "data": { "Media": null },
            "errors": [{ "message": "Not Found.", "status": 404 }]
        })))
        .expect(1)
        .mount(&server_404)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("進撃の巨人"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 16498,
                    "idMal": 16498,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Shingeki no Kyojin",
                        "english": "Attack on Titan",
                        "native": "進撃の巨人"
                    },
                    "episodes": 25,
                    "startDate": { "year": 2013, "month": 4 },
                    "seasonYear": 2013,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&server_404)
        .await;

    let client_404 = AniListClient::new(reqwest::Client::new(), server_404.uri());
    let resolved_404 = client_404
        .fetch_media_for_kind(
            "Ataque a los Titanes",
            &["進撃の巨人"],
            "ANIME",
            Some(MediaKind::Tv),
            Some(9101),
            &storage,
            now,
        )
        .await
        .expect("HTTP 404 Not Found should continue to fallback_titles")
        .expect("fallback title should resolve");
    assert_eq!(resolved_404.id, 16498);
    server_404.verify().await;

    // 2. HTTP 200 with GraphQL errors "Not Found." falls through to fallback_titles.
    let server_gql = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Der Angriff der Titanen"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "Media": null },
            "errors": [{ "message": "Not Found.", "status": 404 }]
        })))
        .expect(1)
        .mount(&server_gql)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("進撃の巨人"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 16498,
                    "idMal": 16498,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Shingeki no Kyojin",
                        "english": "Attack on Titan",
                        "native": "進撃の巨人"
                    },
                    "episodes": 25,
                    "startDate": { "year": 2013, "month": 4 },
                    "seasonYear": 2013,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&server_gql)
        .await;

    let client_gql = AniListClient::new(reqwest::Client::new(), server_gql.uri());
    let resolved_gql = client_gql
        .fetch_media_for_kind(
            "Der Angriff der Titanen",
            &["進撃の巨人"],
            "ANIME",
            Some(MediaKind::Tv),
            Some(9102),
            &storage,
            now,
        )
        .await
        .expect("GraphQL Not Found should continue to fallback_titles")
        .expect("fallback title should resolve");
    assert_eq!(resolved_gql.id, 16498);
    server_gql.verify().await;

    // 3. Blank primary title is skipped; all-blank returns Ok(None) with 0 HTTP calls.
    let server_blank = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("進撃の巨人"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 16498,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Shingeki no Kyojin",
                        "english": "Attack on Titan",
                        "native": "進撃の巨人"
                    },
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&server_blank)
        .await;
    let client_blank = AniListClient::new(reqwest::Client::new(), server_blank.uri());
    let some_blank = client_blank
        .fetch_media_for_kind(
            "   ",
            &["進撃の巨人"],
            "ANIME",
            Some(MediaKind::Tv),
            Some(9104),
            &storage,
            now,
        )
        .await
        .expect("blank primary title should fall back to non-blank title")
        .expect("fallback should match");
    assert_eq!(some_blank.id, 16498);
    server_blank.verify().await;

    // 4. Non-JSON 404 HTML error and 500 server error still return Err.
    let server_err = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("HtmlMiss"))
        .respond_with(ResponseTemplate::new(404).set_body_string("<html>404 Not Found</html>"))
        .expect(1)
        .mount(&server_err)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("ServerErr"))
        .respond_with(ResponseTemplate::new(500).set_body_string("Internal error"))
        .expect(1)
        .mount(&server_err)
        .await;
    let client_err = AniListClient::new(reqwest::Client::new(), server_err.uri());
    assert!(client_err
        .fetch_media_for_kind(
            "HtmlMiss",
            &["Fallback"],
            "ANIME",
            Some(MediaKind::Tv),
            Some(9105),
            &storage,
            now,
        )
        .await
        .is_err());
    assert!(client_err
        .fetch_media_for_kind(
            "ServerErr",
            &["Fallback"],
            "ANIME",
            Some(MediaKind::Tv),
            Some(9106),
            &storage,
            now,
        )
        .await
        .is_err());
    server_err.verify().await;
}

#[tokio::test]
async fn test_tmdb_singleflight_coalesces_concurrent_requests() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/movie/550"))
        .and(query_param("language", "en-US"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "id": 550, "title": "Fight Club" }))
                .set_delay(Duration::from_millis(80)),
        )
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/movie/401"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(401).set_delay(Duration::from_millis(60)))
        .expect(1)
        .mount(&server)
        .await;

    let client = Arc::new(TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-tok"),
        "en-US",
    ));

    let mut set = JoinSet::new();
    for _ in 0..8 {
        let c = Arc::clone(&client);
        set.spawn(async move { c.fetch_value("/movie/550").await });
    }
    while let Some(res) = set.join_next().await {
        let val = res.unwrap().unwrap();
        assert_eq!(val["id"], 550);
    }

    let mut err_set = JoinSet::new();
    for _ in 0..4 {
        let c = Arc::clone(&client);
        err_set.spawn(async move { c.fetch_value("/movie/401").await });
    }
    while let Some(res) = err_set.join_next().await {
        assert!(matches!(res.unwrap(), Err(CoreError::Unauthorized(401))));
    }

    server.verify().await;
}

#[tokio::test]
async fn test_tmdb_transient_transport_retry_and_bounded_failure() {
    let server = MockServer::start().await;

    // First attempt times out; second attempt succeeds immediately.
    Mock::given(method("GET"))
        .and(path("/movie/timeout-recover"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "ok": "slow" }))
                .set_delay(Duration::from_millis(200)),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/movie/timeout-recover"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ok": "recovered" })))
        .expect(1)
        .mount(&server)
        .await;

    // Always times out -> bounded to 3 attempts (1 initial + 2 retries).
    Mock::given(method("GET"))
        .and(path("/movie/timeout-fail"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "ok": false }))
                .set_delay(Duration::from_millis(200)),
        )
        .expect(3)
        .mount(&server)
        .await;

    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(75))
        .build()
        .unwrap();
    let client = TmdbClient::new(http, server.uri(), SecretString::from("tmdb-tok"), "en-US");

    let recovered = client.fetch_value("/movie/timeout-recover").await.unwrap();
    assert_eq!(recovered["ok"], "recovered");

    let failed = client
        .fetch_value("/movie/timeout-fail")
        .await
        .expect_err("persistent timeout must fail after bounded retries");
    assert!(matches!(failed, CoreError::Network(_)));

    server.verify().await;
}

#[tokio::test]
async fn test_tmdb_sqlite_persistent_cache_survives_rebuild_and_expires() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();

    Mock::given(method("GET"))
        .and(path("/movie/777"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 777, "lang": "en" })))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/movie/777"))
        .and(query_param("language", "ja-JP"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 777, "lang": "ja" })))
        .expect(1)
        .mount(&server)
        .await;

    let client1 = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-tok"),
        "en-US",
    )
    .with_storage(storage.clone());
    let first = client1.fetch_value("/movie/777").await.unwrap();
    assert_eq!(first["lang"], "en");

    // Fresh TmdbClient with empty in-memory cache reads from SQLite Storage without HTTP.
    let client2 = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-tok"),
        "en-US",
    )
    .with_storage(storage.clone());
    let second = client2.fetch_value("/movie/777").await.unwrap();
    assert_eq!(second, first);

    // Different language uses a distinct SQLite cache key.
    client2.set_language("ja-JP");
    let ja = client2.fetch_value("/movie/777").await.unwrap();
    assert_eq!(ja["lang"], "ja");

    // Expire en-US SQLite entry and verify a new TmdbClient refetches from upstream.
    let en_key = format!("{TMDB_CACHE_KEY_PREFIX}/movie/777?language=en-US");
    let (raw, _) = storage
        .get_cache_entry(&en_key)
        .unwrap()
        .expect("en-US entry should be persisted in SQLite");
    storage
        .set_cache(&en_key, &raw, chrono::Utc::now().timestamp() - 5)
        .unwrap();

    let client3 = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-tok"),
        "en-US",
    )
    .with_storage(storage);
    let refreshed = client3.fetch_value("/movie/777").await.unwrap();
    assert_eq!(refreshed["lang"], "en");

    server.verify().await;
}

#[tokio::test]
async fn test_tmdb_singleflight_leader_cancellation_recovers_followers() {
    struct LeaderAbortResponder {
        calls: Arc<AtomicUsize>,
        first_arrived: Arc<Notify>,
    }

    impl Respond for LeaderAbortResponder {
        fn respond(&self, _request: &Request) -> ResponseTemplate {
            let call_idx = self.calls.fetch_add(1, Ordering::SeqCst);
            if call_idx == 0 {
                self.first_arrived.notify_waiters();
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": 118, "attempt": 1 }))
                    .set_delay(Duration::from_secs(5))
            } else {
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": 118, "attempt": 2 }))
                    .set_delay(Duration::from_millis(60))
            }
        }
    }

    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let first_arrived = Arc::new(Notify::new());

    Mock::given(method("GET"))
        .and(path("/movie/cancel-recover"))
        .and(query_param("language", "en-US"))
        .respond_with(LeaderAbortResponder {
            calls: Arc::clone(&calls),
            first_arrived: Arc::clone(&first_arrived),
        })
        .mount(&server)
        .await;

    let client = Arc::new(TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-tok"),
        "en-US",
    ));

    let leader = tokio::spawn({
        let c = Arc::clone(&client);
        async move { c.fetch_value("/movie/cancel-recover").await }
    });

    tokio::time::timeout(Duration::from_secs(2), first_arrived.notified())
        .await
        .expect("leader request should reach server");

    let follower1 = tokio::spawn({
        let c = Arc::clone(&client);
        async move { c.fetch_value("/movie/cancel-recover").await }
    });
    let follower2 = tokio::spawn({
        let c = Arc::clone(&client);
        async move { c.fetch_value("/movie/cancel-recover").await }
    });

    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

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

    assert_eq!(res1["id"], 118);
    assert_eq!(res1["attempt"], 2);
    assert_eq!(res2["id"], 118);
    assert_eq!(res2["attempt"], 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn test_tmdb_corrupted_episode_group_cache_refetches_and_trims_token() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let base_now = 1_700_000_000_i64;
    let cache_key = "tmdb:episode_group:/tv/episode_group/grp-corrupt?language=en-US";
    storage
        .set_cache(cache_key, "not-valid-json", base_now + 3_600)
        .unwrap();

    Mock::given(method("GET"))
        .and(path("/tv/episode_group/grp-corrupt"))
        .and(header("authorization", "Bearer tmdb-clean-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "grp-corrupt",
            "name": "Recovered"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("  tmdb-clean-token  "),
        "en-US",
    );

    let recovered = client
        .fetch_episode_group("grp-corrupt", &storage, base_now)
        .await
        .unwrap();
    assert_eq!(recovered["name"], "Recovered");

    // The corrupted entry was replaced by the fresh response and serves the next call from SQLite.
    let cached = client
        .fetch_episode_group("grp-corrupt", &storage, base_now + 60)
        .await
        .unwrap();
    assert_eq!(cached["name"], "Recovered");
    server.verify().await;
}

#[tokio::test]
async fn test_tmdb_cache_unavailable_still_returns_fetched_value() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("streambert.db");
    let storage = Storage::open(&db_path).unwrap();

    // Remove the cache table out from under the open Storage so both read and write fail.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("DROP TABLE cache_entries;").unwrap();
    }

    Mock::given(method("GET"))
        .and(path("/movie/cache-unavailable"))
        .and(query_param("language", "en-US"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "id": 1901, "title": "Fetched" })),
        )
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/tv/episode_group/grp-cache-unavailable"))
        .and(query_param("language", "en-US"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "id": "grp-cache-unavailable" })),
        )
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/movie/cache-unavailable-error"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({ "status_message": "nope" })))
        .expect(1)
        .mount(&server)
        .await;

    let client = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-tok"),
        "en-US",
    )
    .with_storage(storage.clone());

    let value = client
        .fetch_value("/movie/cache-unavailable")
        .await
        .expect("cache read/write failure must not fail a successful TMDB fetch");
    assert_eq!(value["id"], 1901);

    let episode_group = client
        .fetch_episode_group("grp-cache-unavailable", &storage, 1_700_000_000)
        .await
        .expect("episode group cache failure must not fail a successful TMDB fetch");
    assert_eq!(episode_group["id"], "grp-cache-unavailable");

    let err = client
        .fetch_value("/movie/cache-unavailable-error")
        .await
        .expect_err("genuine TMDB HTTP errors must still propagate");
    assert!(matches!(err, CoreError::HttpStatus { status: 404, .. }));

    server.verify().await;
}

#[tokio::test]
async fn test_tmdb_cache_write_failure_returns_fetched_value() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("streambert.db");
    let storage = Storage::open(&db_path).unwrap();

    // Simulate a read-only cache: reads succeed, writes are rejected by SQLite.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER block_cache_insert BEFORE INSERT ON cache_entries
             BEGIN SELECT RAISE(ABORT, 'cache read-only'); END;
             CREATE TRIGGER block_cache_update BEFORE UPDATE ON cache_entries
             BEGIN SELECT RAISE(ABORT, 'cache read-only'); END;",
        )
        .unwrap();
    }

    Mock::given(method("GET"))
        .and(path("/movie/cache-write-fail"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 1902 })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search/multi"))
        .and(query_param("query", "cache write fail"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 1903 }]
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/tv/episode_group/grp-write-fail"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "grp-write-fail" })))
        .expect(1)
        .mount(&server)
        .await;

    let client = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-tok"),
        "en-US",
    )
    .with_storage(storage.clone());

    let value = client
        .fetch_value("/movie/cache-write-fail")
        .await
        .expect("cache write failure must not fail a successful TMDB fetch");
    assert_eq!(value["id"], 1902);

    let search = client
        .search_multi("cache write fail", 1)
        .await
        .expect("search must succeed when cache write fails");
    assert_eq!(search["results"][0]["id"], 1903);

    let episode_group = client
        .fetch_episode_group("grp-write-fail", &storage, 1_700_000_000)
        .await
        .expect("episode group fetch must succeed when cache write fails");
    assert_eq!(episode_group["id"], "grp-write-fail");

    server.verify().await;
}

#[tokio::test]
async fn test_anilist_cache_read_failure_falls_back_to_network() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("streambert.db");
    let storage = Storage::open(&db_path).unwrap();

    // Remove the cache table out from under the open Storage so the read and write fail.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("DROP TABLE cache_entries;").unwrap();
    }

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 8001,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Cache Read Failure Anime",
                        "english": "Cache Read Failure Anime",
                        "native": null
                    },
                    "episodes": 12,
                    "startDate": { "year": 2024, "month": 1 },
                    "seasonYear": 2024,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media(
            "Cache Read Failure Anime",
            "ANIME",
            Some(8001),
            &storage,
            1_700_000_000,
        )
        .await
        .expect("cache read/write failure must not abort a successful AniList lookup")
        .expect("response should contain media");
    assert_eq!(media.id, 8001);
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_cache_write_failure_returns_fetched_media() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("streambert.db");
    let storage = Storage::open(&db_path).unwrap();

    // Reads succeed, but writes are rejected by SQLite.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER block_cache_insert BEFORE INSERT ON cache_entries
             BEGIN SELECT RAISE(ABORT, 'cache read-only'); END;
             CREATE TRIGGER block_cache_update BEFORE UPDATE ON cache_entries
             BEGIN SELECT RAISE(ABORT, 'cache read-only'); END;",
        )
        .unwrap();
    }

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 8002,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Cache Write Failure Anime",
                        "english": "Cache Write Failure Anime",
                        "native": null
                    },
                    "episodes": 12,
                    "startDate": { "year": 2024, "month": 4 },
                    "seasonYear": 2024,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media(
            "Cache Write Failure Anime",
            "ANIME",
            Some(8002),
            &storage,
            1_700_000_000,
        )
        .await
        .expect("cache write failure must not fail a successful AniList lookup")
        .expect("response should contain media");
    assert_eq!(media.id, 8002);
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_cache_delete_failure_falls_back_to_network() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("streambert.db");
    let storage = Storage::open(&db_path).unwrap();
    let now = 1_700_000_000_i64;

    // Seed a mismatched cached entry, then make eviction fail.
    let wrong_media = json!({
        "id": 999,
        "status": "FINISHED",
        "title": {
            "romaji": "Wrong Cached Anime",
            "english": "Wrong Cached Anime",
            "native": null
        },
        "episodes": 12,
        "startDate": { "year": 2020, "month": 1 },
        "seasonYear": 2020,
        "relations": []
    });
    storage
        .set_cache(
            "anilist_v2:ANIME:tmdb_42",
            &wrong_media.to_string(),
            now + ANILIST_CACHE_TTL_SECS,
        )
        .unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER block_cache_delete BEFORE DELETE ON cache_entries
             BEGIN SELECT RAISE(ABORT, 'cache delete blocked'); END;",
        )
        .unwrap();
    }

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 8003,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Delete Failure Anime",
                        "english": "Delete Failure Anime",
                        "native": null
                    },
                    "episodes": 12,
                    "startDate": { "year": 2024, "month": 7 },
                    "seasonYear": 2024,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Delete Failure Anime", "ANIME", Some(42), &storage, now)
        .await
        .expect("cache eviction failure must not abort a successful AniList lookup")
        .expect("response should contain media");
    assert_eq!(media.id, 8003);
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_sequel_batch_missing_data_uses_partial_ttl() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 9100,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Partial Expansion Anime",
                        "english": "Partial Expansion Anime",
                        "native": null
                    },
                    "episodes": 12,
                    "startDate": { "year": 2024, "month": 1 },
                    "seasonYear": 2024,
                    "relations": {
                        "edges": [{
                            "relationType": "SEQUEL",
                            "node": {
                                "id": 9101,
                                "type": "ANIME",
                                "format": "TV",
                                "title": {
                                    "romaji": "Partial Expansion Anime 2",
                                    "english": null,
                                    "native": null
                                },
                                "episodes": 12,
                                "startDate": { "year": 2025, "month": 1 },
                                "seasonYear": 2025
                            }
                        }]
                    }
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    // Sequel batch returns GraphQL errors with data:null — expansion is incomplete.
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("id_in"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": null,
            "errors": [{ "message": "Too many requests", "status": 500 }]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Partial Expansion Anime", "ANIME", Some(77), &storage, now)
        .await
        .expect("sequel batch errors must not abort the main lookup")
        .expect("response should contain media");
    assert_eq!(media.id, 9100);
    assert_eq!(media.relations.len(), 1);

    let (_, expires_at) = storage
        .get_cache_entry("anilist_v2:ANIME:tmdb_77")
        .unwrap()
        .expect("media should still be cached");
    assert_eq!(
        expires_at,
        now + 300,
        "incomplete sequel expansion must use the partial TTL"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_sequel_frontier_over_batch_limit_is_not_lost() {
    struct BatchRecorder {
        batches: Arc<Mutex<Vec<Vec<u64>>>>,
    }

    impl Respond for BatchRecorder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let ids: Vec<u64> = body["variables"]["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            self.batches.lock().unwrap().push(ids.clone());

            let media: Vec<serde_json::Value> = ids
                .iter()
                .map(|&id| {
                    let edges = if id == 2026 {
                        json!([{
                            "relationType": "SEQUEL",
                            "node": {
                                "id": 3001,
                                "type": "ANIME",
                                "format": "TV",
                                "title": {
                                    "romaji": "Frontier Overflow Sequel",
                                    "english": null,
                                    "native": null
                                },
                                "episodes": 12,
                                "startDate": { "year": 2026, "month": 1 },
                                "seasonYear": 2026
                            }
                        }])
                    } else {
                        json!([])
                    };
                    json!({ "id": id, "relations": { "edges": edges } })
                })
                .collect();
            ResponseTemplate::new(200)
                .set_body_json(json!({ "data": { "Page": { "media": media } } }))
        }
    }

    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    let initial_edges: Vec<serde_json::Value> = (2001_u64..=2026)
        .map(|id| {
            json!({
                "relationType": "SEQUEL",
                "node": {
                    "id": id,
                    "type": "ANIME",
                    "format": "TV",
                    "title": {
                        "romaji": format!("Frontier Anime {id}"),
                        "english": null,
                        "native": null
                    },
                    "episodes": 12,
                    "startDate": { "year": 2020, "month": 1 },
                    "seasonYear": 2020
                }
            })
        })
        .collect();

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 9100,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Frontier Overflow Anime",
                        "english": "Frontier Overflow Anime",
                        "native": null
                    },
                    "episodes": 12,
                    "startDate": { "year": 2019, "month": 1 },
                    "seasonYear": 2019,
                    "relations": { "edges": initial_edges }
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let batches = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("id_in"))
        .respond_with(BatchRecorder {
            batches: batches.clone(),
        })
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Frontier Overflow Anime", "ANIME", Some(88), &storage, now)
        .await
        .unwrap()
        .expect("media should be returned");

    let recorded = batches.lock().unwrap().clone();
    let expected_first: Vec<u64> = (2001_u64..=2025).collect();
    assert_eq!(recorded.len(), 3, "recorded batches: {recorded:?}");
    assert_eq!(recorded[0], expected_first);
    assert_eq!(recorded[1], vec![2026]);
    assert_eq!(recorded[2], vec![3001]);
    assert!(
        media.relations.iter().any(|edge| edge.node.id == 3001),
        "sequel discovered via overflowed frontier entry must be present"
    );
    server.verify().await;
}

fn anilist_sequel_edge_json(id: u64, title: &str) -> serde_json::Value {
    json!({
        "relationType": "SEQUEL",
        "node": {
            "id": id,
            "idMal": null,
            "type": "ANIME",
            "format": "TV",
            "status": "FINISHED",
            "nextAiringEpisode": null,
            "title": {
                "romaji": title,
                "english": title,
                "native": null
            },
            "episodes": 12,
            "startDate": { "year": 2024, "month": 1 },
            "seasonYear": 2024
        }
    })
}

fn anilist_main_media_response(
    id: u64,
    title: &str,
    sequel_edges: Vec<serde_json::Value>,
) -> serde_json::Value {
    json!({
        "data": {
            "Media": {
                "id": id,
                "status": "FINISHED",
                "title": {
                    "romaji": title,
                    "english": title,
                    "native": null
                },
                "episodes": 12,
                "startDate": { "year": 2024, "month": 1 },
                "seasonYear": 2024,
                "relations": { "edges": sequel_edges }
            }
        }
    })
}

#[tokio::test]
async fn test_anilist_sequel_batch_empty_media_uses_partial_ttl() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(anilist_main_media_response(
                9200,
                "Empty Batch Anime",
                vec![anilist_sequel_edge_json(9201, "Empty Batch Anime 2")],
            )),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("id_in"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "Page": { "media": [] } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Empty Batch Anime", "ANIME", Some(91), &storage, now)
        .await
        .expect("empty batch must not abort lookup")
        .expect("main media should return");
    assert_eq!(media.id, 9200);
    assert_eq!(media.relations.len(), 1);

    let (_, expires_at) = storage
        .get_cache_entry("anilist_v2:ANIME:tmdb_91")
        .unwrap()
        .expect("media should still be cached");
    assert_eq!(
        expires_at,
        now + 300,
        "empty sequel batch must use the partial TTL"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_sequel_batch_malformed_item_uses_partial_ttl() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(anilist_main_media_response(
                9210,
                "Malformed Batch Anime",
                vec![anilist_sequel_edge_json(9211, "Malformed Batch Anime 2")],
            )),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("id_in"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": { "Page": { "media": [{ "id": "not-a-number" }] } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Malformed Batch Anime", "ANIME", Some(92), &storage, now)
        .await
        .expect("malformed batch item must not abort lookup")
        .expect("main media should return");
    assert_eq!(media.id, 9210);

    let (_, expires_at) = storage
        .get_cache_entry("anilist_v2:ANIME:tmdb_92")
        .unwrap()
        .expect("media should still be cached");
    assert_eq!(
        expires_at,
        now + 300,
        "malformed sequel batch item must use the partial TTL"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_sequel_chain_over_hop_limit_uses_partial_ttl() {
    struct SequelChainResponder {
        last_id: u64,
    }

    impl Respond for SequelChainResponder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let ids = body["variables"]["ids"].as_array().unwrap();
            let media: Vec<serde_json::Value> = ids
                .iter()
                .map(|value| {
                    let id = value.as_u64().unwrap();
                    let edges = if id < self.last_id {
                        vec![anilist_sequel_edge_json(
                            id + 1,
                            &format!("Hop Limit Anime {id}"),
                        )]
                    } else {
                        Vec::new()
                    };
                    json!({ "id": id, "relations": { "edges": edges } })
                })
                .collect();
            ResponseTemplate::new(200)
                .set_body_json(json!({ "data": { "Page": { "media": media } } }))
        }
    }

    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(anilist_main_media_response(
                9300,
                "Hop Limit Anime",
                vec![anilist_sequel_edge_json(9301, "Hop Limit Anime 2")],
            )),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("id_in"))
        .respond_with(SequelChainResponder { last_id: 9307 })
        .expect(6)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Hop Limit Anime", "ANIME", Some(93), &storage, now)
        .await
        .unwrap()
        .expect("main media should return");
    assert_eq!(media.id, 9300);
    assert_eq!(media.relations.len(), 7);

    let (_, expires_at) = storage
        .get_cache_entry("anilist_v2:ANIME:tmdb_93")
        .unwrap()
        .expect("media should still be cached");
    assert_eq!(
        expires_at,
        now + 300,
        "sequel chain truncated by the hop limit must use the partial TTL"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_sequel_chain_at_total_cap_uses_partial_ttl() {
    let server = MockServer::start().await;
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    let edges: Vec<serde_json::Value> = (9401_u64..=9432)
        .map(|id| anilist_sequel_edge_json(id, &format!("Total Cap Anime {id}")))
        .collect();

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(anilist_main_media_response(
                9400,
                "Total Cap Anime",
                edges,
            )),
        )
        .expect(1)
        .mount(&server)
        .await;

    let client = AniListClient::new(reqwest::Client::new(), server.uri());
    let media = client
        .fetch_media("Total Cap Anime", "ANIME", Some(94), &storage, now)
        .await
        .unwrap()
        .expect("main media should return");
    assert_eq!(media.id, 9400);

    let (_, expires_at) = storage
        .get_cache_entry("anilist_v2:ANIME:tmdb_94")
        .unwrap()
        .expect("media should still be cached");
    assert_eq!(
        expires_at,
        now + 300,
        "sequel chain truncated by the total sequel cap must use the partial TTL"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_transient_transport_retry_and_bounded_failure() {
    let media_body = |id: u64, title: &str| {
        json!({
            "data": {
                "Media": {
                    "id": id,
                    "status": "FINISHED",
                    "title": {
                        "romaji": title,
                        "english": title,
                        "native": null
                    },
                    "episodes": 12,
                    "startDate": { "year": 2024, "month": 1 },
                    "seasonYear": 2024,
                    "relations": { "edges": [] }
                }
            }
        })
    };

    let server = MockServer::start().await;

    // First attempt times out; second attempt succeeds immediately.
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .and(body_string_contains("Transport Recover Anime"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(media_body(8201, "Transport Recover Anime"))
                .set_delay(Duration::from_millis(200)),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .and(body_string_contains("Transport Recover Anime"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(media_body(8201, "Transport Recover Anime")),
        )
        .expect(1)
        .mount(&server)
        .await;

    // Always times out -> bounded to 3 attempts (1 initial + 2 retries).
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Media(search:"))
        .and(body_string_contains("Transport Fail Anime"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(media_body(8202, "Transport Fail Anime"))
                .set_delay(Duration::from_millis(200)),
        )
        .expect(3)
        .mount(&server)
        .await;

    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(75))
        .build()
        .unwrap();
    let client = AniListClient::new(http, server.uri());
    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    let recovered = client
        .fetch_media("Transport Recover Anime", "ANIME", None, &storage, now)
        .await
        .expect("transient transport error should be retried")
        .expect("retry should return media");
    assert_eq!(recovered.id, 8201);

    let failed = client
        .fetch_media("Transport Fail Anime", "ANIME", None, &storage, now)
        .await
        .expect_err("persistent timeout must fail after bounded retries");
    assert!(
        matches!(failed, CoreError::Network(_)),
        "unexpected: {failed}"
    );

    server.verify().await;
}

#[tokio::test]
async fn test_tmdb_fetch_episode_group_rejects_invalid_group_id_before_cache_or_http() {
    struct CountingResponder {
        hits: Arc<AtomicUsize>,
    }

    impl Respond for CountingResponder {
        fn respond(&self, _request: &Request) -> ResponseTemplate {
            self.hits.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({ "id": "unexpected" }))
        }
    }

    let server = MockServer::start().await;
    let hits = Arc::new(AtomicUsize::new(0));
    Mock::given(method("GET"))
        .respond_with(CountingResponder {
            hits: Arc::clone(&hits),
        })
        .mount(&server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let now = 1_700_000_000_i64;

    // Seed a cache entry under the key an unvalidated id would have produced.
    storage
        .set_cache(
            "tmdb:episode_group:/tv/episode_group/evil?language=fr&language=en-US",
            r#"{"id":"poisoned"}"#,
            now + 3_600,
        )
        .unwrap();

    let client = TmdbClient::new(
        reqwest::Client::new(),
        server.uri(),
        SecretString::from("tmdb-token"),
        "en-US",
    );

    let long_id = "a".repeat(65);
    let invalid_ids = [
        "",
        " ",
        "grp 1",
        "../x",
        "grp/1",
        "grp?language=fr",
        "evil?language=fr",
        "grp#frag",
        "grp%2F1",
        long_id.as_str(),
    ];
    for group_id in invalid_ids {
        let err = client
            .fetch_episode_group(group_id, &storage, now)
            .await
            .expect_err("invalid group_id must be rejected");
        assert!(
            matches!(err, CoreError::InvalidConfig(_)),
            "unexpected error for {group_id:?}: {err}"
        );
    }

    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "invalid group_id must be rejected before any HTTP request"
    );
}
