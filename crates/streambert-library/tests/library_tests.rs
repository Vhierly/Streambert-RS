use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};
use streambert_core::discover::MediaKind;
use streambert_core::secrets::{
    MemorySecretStore, SecretStore, ANILIST_TOKEN_KEY, TRAKT_TOKEN_KEY,
};
use streambert_core::url_guard::{safe_redirect_policy, UrlPolicy};
use streambert_library::error::LibraryError;
use streambert_library::importers::import_into_store;
use streambert_library::oauth::{
    disconnect_provider, exchange_authorization_code_with_arc,
    exchange_authorization_code_with_policy, flush_scrobble_queue_for_provider_with_arc,
    flush_scrobble_queue_for_provider_with_policy, flush_scrobble_queue_from_endpoints,
    generate_pkce_pair, get_sync_statuses, refresh_access_token, start_loopback_oauth,
    start_loopback_oauth_on_port, start_loopback_oauth_with_policy, sync_provider_from_endpoints,
    sync_provider_from_endpoints_with_arc, sync_provider_from_endpoints_with_policy,
    OAuthEndpoints,
};
use streambert_library::stats::{build_airing_calendar, compute_library_stats};
use streambert_library::store::LibraryStore;
use streambert_library::types::{
    EnqueueScrobbleRequest, ImportFormat, LibraryBackupSnapshot, LibraryStatus, ScrobbleSettings,
    ScrobbleSyncKind, SyncProvider, UpsertLibraryEntryRequest, WatchCompletionInput,
};
use tempfile::tempdir;
use wiremock::matchers::{
    body_partial_json, body_string_contains, header, method, path, query_param,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn make_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("client")
}

fn manual_canonical_id(kind: &str, title: &str) -> String {
    let trimmed = title.trim();
    let lower = trimmed.to_lowercase();
    let mut slug = String::new();
    let mut last_dash = false;
    for c in lower.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    let digest = Sha256::digest(format!("{kind}:{lower}").as_bytes());
    let hash_hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    if slug.is_empty() {
        format!("custom:{kind}:h-{hash_hex}")
    } else {
        format!("custom:{kind}:{slug}-{hash_hex}")
    }
}

#[test]
fn test_library_entries_crud_status_and_collections_cascade() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("library.db");

    {
        let store = LibraryStore::open(&db_path).expect("open WAL db");
        let e1 = store
            .upsert_entry(UpsertLibraryEntryRequest {
                id: None,
                media_kind: MediaKind::Movie,
                tmdb_id: Some(693134),
                external_id: None,
                title: "Dune: Part Two".to_owned(),
                poster_path: Some("/dune.jpg".to_owned()),
                backdrop_path: None,
                status: LibraryStatus::Completed,
                rating: Some(9),
                episodes_watched: 1,
                total_episodes: Some(1),
                runtime_mins: Some(166),
                genres: vec!["Science Fiction".to_owned(), "Adventure".to_owned()],
                next_air_date: None,
                notes: Some("IMAX masterpiece".to_owned()),
                source: Some("manual".to_owned()),
            })
            .expect("insert e1");

        assert_eq!(e1.id, "tmdb:movie:693134");

        let e2 = store
            .upsert_entry(UpsertLibraryEntryRequest {
                id: None,
                media_kind: MediaKind::Tv,
                tmdb_id: Some(209867),
                external_id: None,
                title: "Frieren".to_owned(),
                poster_path: None,
                backdrop_path: None,
                status: LibraryStatus::Watching,
                rating: Some(10),
                episodes_watched: 12,
                total_episodes: Some(28),
                runtime_mins: Some(24),
                genres: vec!["Animation".to_owned(), "Adventure".to_owned()],
                next_air_date: Some("2026-12-10".to_owned()),
                notes: None,
                source: None,
            })
            .expect("insert e2");

        // All 5 statuses supported.
        for status in [
            LibraryStatus::Watching,
            LibraryStatus::PlanToWatch,
            LibraryStatus::Completed,
            LibraryStatus::OnHold,
            LibraryStatus::Dropped,
        ] {
            let mut upd = UpsertLibraryEntryRequest::from_entry(&e2);
            upd.status = status;
            let saved = store.upsert_entry(upd).expect("status transition");
            assert_eq!(saved.status, status);
        }

        let col = store
            .create_collection("Sci-Fi Favorites", Some("Weekend rewatch"))
            .expect("create collection");
        store
            .add_to_collection(&col.id, &e1.id)
            .expect("add e1 to col");
        store
            .add_to_collection(&col.id, &e2.id)
            .expect("add e2 to col");

        let cols = store.list_collections().expect("list cols");
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0].entry_ids.len(), 2);

        // Removing e1 cascades cleanly out of collection_items.
        store.delete_entry(&e1.id).expect("delete e1");
        let cols_after = store.list_collections().expect("list cols after");
        assert_eq!(cols_after[0].entry_ids, vec![e2.id.clone()]);

        // Deleting collection preserves remaining entry e2.
        store.delete_collection(&col.id).expect("delete col");
        assert!(store.list_collections().unwrap().is_empty());
        assert!(store.get_entry(&e2.id).unwrap().is_some());
    }

    // Reopen from disk confirms WAL persistence.
    let reopened = LibraryStore::open(&db_path).expect("reopen");
    let all = reopened.list_entries(None).expect("list");
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].title, "Frieren");
}

#[test]
fn test_library_stats_and_airing_calendar() {
    let store = LibraryStore::open_in_memory().expect("mem");
    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(1),
            external_id: None,
            title: "Movie A".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: Some(8),
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: Some(120),
            genres: vec!["Sci-Fi".to_owned(), "Drama".to_owned()],
            next_air_date: None,
            notes: None,
            source: None,
        })
        .unwrap();

    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(2),
            external_id: None,
            title: "Series B".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: Some(10),
            episodes_watched: 10,
            total_episodes: Some(24),
            runtime_mins: Some(30),
            genres: vec!["Sci-Fi".to_owned(), "Action".to_owned()],
            next_air_date: Some("2026-12-08".to_owned()),
            notes: None,
            source: None,
        })
        .unwrap();

    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(3),
            external_id: None,
            title: "Series C".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::PlanToWatch,
            rating: None,
            episodes_watched: 0,
            total_episodes: Some(12),
            runtime_mins: Some(24),
            genres: vec!["Comedy".to_owned()],
            next_air_date: Some("2026-12-07".to_owned()),
            notes: None,
            source: None,
        })
        .unwrap();

    let entries = store.list_entries(None).unwrap();
    let stats = compute_library_stats(&entries);
    assert_eq!(stats.total_entries, 3);
    assert_eq!(stats.movies_count, 1);
    assert_eq!(stats.tv_count, 2);
    assert_eq!(stats.status_counts.completed, 1);
    assert_eq!(stats.status_counts.watching, 1);
    assert_eq!(stats.status_counts.plan_to_watch, 1);
    assert_eq!(stats.total_episodes_watched, 11);
    // Movie: 120m (2h) + Series B: 10 * 30m (5h) = 7.0 hours.
    assert!((stats.estimated_watch_hours - 7.0).abs() < 0.01);
    assert_eq!(stats.average_rating, Some(9.0));
    assert_eq!(stats.top_genres[0].genre, "Sci-Fi");
    assert_eq!(stats.top_genres[0].count, 2);

    let calendar = build_airing_calendar(&entries, Some("2026-12-07"), Some("2026-12-09"));
    assert_eq!(calendar.len(), 2);
    assert_eq!(calendar[0].title, "Series C");
    assert_eq!(calendar[1].title, "Series B");
}

#[test]
fn test_import_imdb_csv_letterboxd_csv_and_mal_xml() {
    let store = LibraryStore::open_in_memory().expect("mem");

    // UTF-8 BOM + quoted commas + escaped quotes in IMDb export.
    let imdb_csv = "\u{feff}Const,Your Rating,Date Rated,Title,URL,Title Type,IMDb Rating,Runtime (mins),Year,Genres,Num Votes,Release Date,Directors\n\
        tt1375666,9,2024-01-10,\"Inception, The \"\"Dream\"\" Cut\",https://www.imdb.com/title/tt1375666/,movie,8.8,148,2010,\"Action, Adventure, Sci-Fi\",2500000,2010-07-16,Christopher Nolan\n\
        tt0944947,8,2024-02-01,Game of Thrones,https://www.imdb.com/title/tt0944947/,tvSeries,9.2,57,2011,\"Action, Drama\",2200000,2011-04-17,\n";
    let sum_imdb = import_into_store(&store, ImportFormat::ImdbCsv, imdb_csv).expect("imdb import");
    assert_eq!(sum_imdb.imported, 2);
    assert_eq!(sum_imdb.updated, 0);

    // Re-importing updates instead of duplicating.
    let sum_imdb2 =
        import_into_store(&store, ImportFormat::ImdbCsv, imdb_csv).expect("imdb reimport");
    assert_eq!(sum_imdb2.imported, 0);
    assert_eq!(sum_imdb2.updated, 2);

    // Letterboxd 0.5-5.0 star ratings convert cleanly to 1-10 scale.
    let lb_csv = "Date,Name,Year,Letterboxd URI,Rating\n\
        2024-03-01,\"Portrait of a Lady on Fire, Part 1\",2019,https://boxd.it/abc,4.5\n\
        2024-03-02,Parasite,2019,https://boxd.it/def,\n";
    let sum_lb = import_into_store(&store, ImportFormat::LetterboxdCsv, lb_csv).expect("lb import");
    assert_eq!(sum_lb.imported, 2);

    // MyAnimeList XML with CDATA and XML entities.
    let mal_xml = r#"<?xml version="1.0" encoding="UTF-8" ?>
    <myanimelist>
      <anime>
        <series_animedb_id>52991</series_animedb_id>
        <series_title><![CDATA[Frieren: Beyond Journey's End & More]]></series_title>
        <series_episodes>28</series_episodes>
        <my_watched_episodes>20</my_watched_episodes>
        <my_score>10</my_score>
        <my_status>Watching</my_status>
      </anime>
      <anime>
        <series_animedb_id>9253</series_animedb_id>
        <series_title>Steins;Gate &amp; Zero</series_title>
        <series_episodes>24</series_episodes>
        <my_watched_episodes>24</my_watched_episodes>
        <my_score>9</my_score>
        <my_status>On-Hold</my_status>
      </anime>
    </myanimelist>"#;
    let sum_mal = import_into_store(&store, ImportFormat::MalXml, mal_xml).expect("mal import");
    assert_eq!(sum_mal.imported, 2);

    let entries = store.list_entries(None).unwrap();
    assert_eq!(entries.len(), 6);

    let inception = entries
        .iter()
        .find(|e| e.external_id.as_deref() == Some("tt1375666"))
        .unwrap();
    assert_eq!(inception.title, "Inception, The \"Dream\" Cut");
    assert_eq!(inception.rating, Some(9));

    let portrait = entries
        .iter()
        .find(|e| e.title.starts_with("Portrait"))
        .unwrap();
    assert_eq!(portrait.rating, Some(9)); // 4.5 * 2 = 9

    let frieren = entries
        .iter()
        .find(|e| e.external_id.as_deref() == Some("mal:52991"))
        .unwrap();
    assert_eq!(frieren.title, "Frieren: Beyond Journey's End & More");
    assert_eq!(frieren.status, LibraryStatus::Watching);
    assert_eq!(frieren.episodes_watched, 20);

    let steins = entries
        .iter()
        .find(|e| e.external_id.as_deref() == Some("mal:9253"))
        .unwrap();
    assert_eq!(steins.title, "Steins;Gate & Zero");
    assert_eq!(steins.status, LibraryStatus::OnHold);
}

#[tokio::test]
async fn test_oauth_pkce_s256_challenge_and_loopback_exchange() {
    let (verifier, challenge) = generate_pkce_pair();
    let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    assert_eq!(challenge, expected);
    assert!(verifier.len() >= 43);

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "secret-access-token-123",
            "token_type": "Bearer",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", server.uri()),
        token_url: format!("{}/oauth/token", server.uri()),
        api_url: server.uri(),
    };

    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let http = make_client();
    let started = start_loopback_oauth(
        SyncProvider::AniList,
        "client-id-abc",
        endpoints,
        http.clone(),
        Arc::clone(&secrets),
    )
    .await
    .expect("start oauth");

    assert!(started
        .result
        .authorize_url
        .contains("code_challenge_method=S256"));
    assert!(started
        .result
        .authorize_url
        .contains("client_id=client-id-abc"));

    // CSRF protection: wrong state returns 400 and does NOT store token.
    let bad_resp = http
        .get(format!(
            "{}?code=auth123&state=wrong-state",
            started.result.redirect_uri
        ))
        .send()
        .await
        .expect("send bad state");
    assert_eq!(bad_resp.status().as_u16(), 400);
    assert!(secrets.get(ANILIST_TOKEN_KEY).unwrap().is_none());

    // Valid callback triggers token exchange and writes token strictly to SecretStore.
    let good_resp = http
        .get(format!(
            "{}?code=auth123&state={}",
            started.result.redirect_uri, started.result.state
        ))
        .send()
        .await
        .expect("send valid callback");
    assert_eq!(good_resp.status().as_u16(), 200);

    started
        .completion
        .await
        .expect("completion join")
        .expect("oauth ok");

    let stored = secrets
        .get(ANILIST_TOKEN_KEY)
        .unwrap()
        .expect("token saved");
    assert_eq!(stored.expose(), "secret-access-token-123");
    // Debug redaction invariant.
    assert!(!format!("{stored:?}").contains("secret-access-token-123"));

    let store = LibraryStore::open_in_memory().unwrap();
    let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    assert!(
        statuses
            .iter()
            .find(|s| s.provider == SyncProvider::AniList)
            .unwrap()
            .connected
    );

    disconnect_provider(SyncProvider::AniList, &store, secrets.as_ref()).unwrap();
    assert!(secrets.get(ANILIST_TOKEN_KEY).unwrap().is_none());
}

#[tokio::test]
async fn test_loopback_oauth_on_fixed_port_sends_client_secret() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("\"client_id\":\"62623\""))
        .and(body_string_contains(
            "\"client_secret\":\"anilist-secret-xyz\"",
        ))
        .and(body_string_contains(
            "\"grant_type\":\"authorization_code\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "anilist-secret-token",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;

    // Reserve a free loopback port, then release it for the OAuth listener.
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", server.uri()),
        token_url: format!("{}/oauth/token", server.uri()),
        api_url: server.uri(),
    };
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let http = make_client();
    let started = start_loopback_oauth_on_port(
        SyncProvider::AniList,
        "62623",
        Some("anilist-secret-xyz"),
        endpoints,
        http.clone(),
        Arc::clone(&secrets),
        UrlPolicy::AllowLoopbackForTests,
        port,
    )
    .await
    .expect("start fixed-port oauth");

    assert_eq!(
        started.result.redirect_uri,
        format!("http://127.0.0.1:{port}/callback")
    );
    assert_eq!(
        started.session.client_secret.as_ref().map(|s| s.expose()),
        Some("anilist-secret-xyz")
    );
    let dbg = format!("{:?}", started.session);
    assert!(!dbg.contains("anilist-secret-xyz"));
    assert!(!dbg.contains(started.session.verifier.expose()));
    assert!(!dbg.contains(&started.session.state));

    let callback = http
        .get(format!(
            "{}?code=auth-code-fixed&state={}",
            started.result.redirect_uri, started.result.state
        ))
        .send()
        .await
        .expect("send callback");
    assert_eq!(callback.status().as_u16(), 200);
    started
        .completion
        .await
        .expect("completion join")
        .expect("secret-bearing token exchange must succeed");

    let stored = secrets
        .get(ANILIST_TOKEN_KEY)
        .unwrap()
        .expect("token saved");
    assert_eq!(stored.expose(), "anilist-secret-token");

    let bodies: Vec<String> = server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|req| req.url.path() == "/oauth/token")
        .map(|req| String::from_utf8_lossy(&req.body).into_owned())
        .collect();
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].contains("\"client_secret\":\"anilist-secret-xyz\""));
}

#[tokio::test]
async fn test_exchange_authorization_code_omits_client_secret_when_absent() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "public-client-token",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;

    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let http = make_client();
    exchange_authorization_code_with_arc(
        SyncProvider::Trakt,
        "public-client-id",
        "code-no-secret",
        "verifier",
        "http://127.0.0.1:53682/callback",
        &format!("{}/oauth/token", server.uri()),
        &http,
        Arc::clone(&secrets),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("public client token exchange");

    let bodies: Vec<String> = server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|req| req.url.path() == "/oauth/token")
        .map(|req| String::from_utf8_lossy(&req.body).into_owned())
        .collect();
    assert_eq!(bodies.len(), 1);
    assert!(!bodies[0].contains("client_secret"));
    assert!(bodies[0].contains("\"client_id\":\"public-client-id\""));
}

#[tokio::test]
async fn test_sync_provider_anilist_and_trakt_via_wiremock() {
    let server = MockServer::start().await;

    // AniList GraphQL mock
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "Viewer": { "id": 42 } }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("MediaListCollection"))
        .and(body_string_contains("\"userId\":42"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "MediaListCollection": {
                    "lists": [
                        {
                            "entries": [
                                {
                                    "status": "CURRENT",
                                    "score": 9.5,
                                    "progress": 14,
                                    "media": {
                                        "id": 154587,
                                        "episodes": 28,
                                        "duration": 24,
                                        "genres": ["Adventure", "Fantasy"],
                                        "title": { "english": "Frieren: Beyond Journey's End", "romaji": "Sousou no Frieren" }
                                    }
                                }
                            ]
                        }
                    ]
                }
            }
        })))
        .mount(&server)
        .await;

    // Trakt watched movies mock
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "plays": 1,
                "movie": {
                    "title": "Dune: Part Two",
                    "year": 2024,
                    "ids": { "tmdb": 693134, "imdb": "tt15239678" }
                }
            }
        ])))
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();

    // Missing token returns AuthRequired.
    let err = sync_provider_from_endpoints(
        SyncProvider::AniList,
        "cid",
        &format!("{}/graphql", server.uri()),
        &store,
        &secrets,
        &make_client(),
    )
    .await;
    assert!(matches!(err, Err(LibraryError::AuthRequired(_))));

    secrets.set(ANILIST_TOKEN_KEY, "anilist-tok").unwrap();
    secrets.set(TRAKT_TOKEN_KEY, "trakt-tok").unwrap();

    let ani_res = sync_provider_from_endpoints(
        SyncProvider::AniList,
        "cid",
        &format!("{}/graphql", server.uri()),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("anilist sync");
    assert_eq!(ani_res.imported, 1);

    let trakt_res = sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("trakt sync");
    assert_eq!(trakt_res.imported, 1);

    let entries = store.list_entries(None).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries
        .iter()
        .any(|e| e.tmdb_id == Some(693134) && e.status == LibraryStatus::Completed));
    assert!(entries
        .iter()
        .any(|e| e.external_id.as_deref() == Some("anilist:154587") && e.episodes_watched == 14));
}

#[tokio::test]
async fn test_trakt_sync_paginates_all_pages_and_dedupes_preserving_order() {
    let server = MockServer::start().await;
    let page1 = serde_json::json!([
        {
            "plays": 1,
            "movie": {
                "title": "Page One A",
                "ids": { "tmdb": 101, "imdb": "tt0000101" }
            }
        },
        {
            "plays": 1,
            "movie": {
                "title": "Page One B",
                "ids": { "tmdb": 102, "imdb": "tt0000102" }
            }
        }
    ]);
    let page2 = serde_json::json!([
        {
            "plays": 1,
            "movie": {
                "title": "Page One A",
                "ids": { "tmdb": 101, "imdb": "tt0000101" }
            }
        },
        {
            "plays": 1,
            "movie": {
                "title": "Page Two C",
                "ids": { "tmdb": 103, "imdb": "tt0000103" }
            }
        }
    ]);
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .and(query_param("page", "1"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Pagination-Page-Count", "2")
                .set_body_json(page1),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .and(query_param("page", "2"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Pagination-Page-Count", "2")
                .set_body_json(page2),
        )
        .expect(1)
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();
    secrets.set(TRAKT_TOKEN_KEY, "trakt-tok").unwrap();
    let res = sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("paginated trakt sync");
    assert_eq!(res.imported, 3);
    assert_eq!(res.updated, 0);
    let entries = store.list_entries(None).unwrap();
    assert_eq!(entries.len(), 3);
    for tmdb in [101, 102, 103] {
        assert!(
            entries.iter().any(|e| e.tmdb_id == Some(tmdb)),
            "missing tmdb {tmdb}"
        );
    }
    server.verify().await;
}

#[tokio::test]
async fn test_trakt_sync_handles_malformed_pagination_header() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .and(query_param("page", "1"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Pagination-Page-Count", "not-a-number")
                .set_body_json(serde_json::json!([{
                    "plays": 1,
                    "movie": {
                        "title": "Only Movie",
                        "ids": { "tmdb": 201, "imdb": "tt0000201" }
                    }
                }])),
        )
        .expect(1)
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();
    secrets.set(TRAKT_TOKEN_KEY, "trakt-tok").unwrap();
    let res = sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("trakt sync with malformed header");
    assert_eq!(res.imported, 1);
    server.verify().await;
}

#[tokio::test]
async fn test_trakt_sync_follows_link_next_header_pagination() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .and(query_param("page", "1"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Link", "</sync/watched/movies?page=2>; rel=\"next\"")
                .set_body_json(serde_json::json!([{
                    "plays": 1,
                    "movie": {
                        "title": "Link Page One",
                        "ids": { "tmdb": 301, "imdb": "tt0000301" }
                    }
                }])),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .and(query_param("page", "2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                "plays": 1,
                "movie": {
                    "title": "Link Page Two",
                    "ids": { "tmdb": 302, "imdb": "tt0000302" }
                }
            }])),
        )
        .expect(1)
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();
    secrets.set(TRAKT_TOKEN_KEY, "trakt-tok").unwrap();
    let res = sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("trakt sync with Link pagination");
    assert_eq!(res.imported, 2);
    let entries = store.list_entries(None).unwrap();
    assert!(entries.iter().any(|e| e.tmdb_id == Some(301)));
    assert!(entries.iter().any(|e| e.tmdb_id == Some(302)));
    server.verify().await;
}

#[tokio::test]
async fn test_trakt_sync_derives_completed_and_total_episodes_for_watched_shows() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/shows"))
        .and(query_param("extended", "progress"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "show": {
                    "title": "Fully Watched",
                    "ids": { "tmdb": 401 },
                    "aired_episodes": 4
                },
                "seasons": [{
                    "number": 1,
                    "episodes": [{ "number": 1 }, { "number": 2 }, { "number": 3 }, { "number": 4 }]
                }]
            },
            {
                "show": {
                    "title": "Partially Watched",
                    "ids": { "tmdb": 402 },
                    "aired_episodes": 10
                },
                "seasons": [{
                    "number": 1,
                    "episodes": [{ "number": 1 }, { "number": 2 }]
                }]
            }
        ])))
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();
    secrets.set(TRAKT_TOKEN_KEY, "trakt-tok").unwrap();
    let res = sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("trakt sync with watched shows");
    assert_eq!(res.imported, 2);

    let full = store.get_entry("tmdb:tv:401").unwrap().unwrap();
    assert_eq!(full.status, LibraryStatus::Completed);
    assert_eq!(full.episodes_watched, 4);
    assert_eq!(full.total_episodes, Some(4));

    let partial = store.get_entry("tmdb:tv:402").unwrap().unwrap();
    assert_eq!(partial.status, LibraryStatus::Watching);
    assert_eq!(partial.episodes_watched, 2);
    assert_eq!(partial.total_episodes, Some(10));
    server.verify().await;
}

#[test]
fn test_sqlite_pragmas_migrations_upgrade_and_strict_row_decoding() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy_library.db");

    // Simulate a legacy v0 database created without schema_migrations or indexes.
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open raw");
        conn.execute_batch(
            "CREATE TABLE library_entries (
                id TEXT PRIMARY KEY,
                media_kind TEXT NOT NULL,
                tmdb_id INTEGER,
                external_id TEXT,
                title TEXT NOT NULL,
                poster_path TEXT,
                backdrop_path TEXT,
                status TEXT NOT NULL,
                rating INTEGER,
                episodes_watched INTEGER NOT NULL DEFAULT 0,
                total_episodes INTEGER,
                runtime_mins INTEGER,
                genres_json TEXT NOT NULL DEFAULT '[]',
                next_air_date TEXT,
                notes TEXT,
                source TEXT NOT NULL DEFAULT 'manual',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            INSERT INTO library_entries (id, media_kind, title, status, episodes_watched, genres_json, source, created_at, updated_at)
            VALUES ('tmdb:movie:1', 'movie', 'Legacy Film', 'completed', 1, '[\"Drama\"]', 'manual', 100, 100);",
        )
        .expect("seed legacy");
    }

    let store = LibraryStore::open(&db_path).expect("upgrade legacy db");
    assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");
    assert_eq!(store.schema_version().unwrap(), 5);
    assert!(store.integrity_check().unwrap());
    store.checkpoint_wal().unwrap();

    let entries = store.list_entries(None).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].title, "Legacy Film");
    drop(store);

    // Inject a corrupt status into the legacy un-CHECKed table and verify strict rejection.
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open raw2");
        conn.execute(
            "UPDATE library_entries SET status = 'corrupt_state' WHERE id = 'tmdb:movie:1'",
            [],
        )
        .unwrap();
    }
    let store2 = LibraryStore::open(&db_path).expect("reopen");
    assert!(matches!(
        store2.get_entry("tmdb:movie:1"),
        Err(LibraryError::Sqlite(_))
    ));
}

#[test]
fn test_upsert_clears_nullable_fields_and_preserves_existing_metadata() {
    let store = LibraryStore::open_in_memory().expect("mem");
    let created = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(99),
            external_id: Some("tt0000099".to_owned()),
            title: "Show X".to_owned(),
            poster_path: Some("/p.jpg".to_owned()),
            backdrop_path: Some("/b.jpg".to_owned()),
            status: LibraryStatus::Watching,
            rating: Some(9),
            episodes_watched: 5,
            total_episodes: Some(12),
            runtime_mins: Some(24),
            genres: vec!["Drama".to_owned()],
            next_air_date: Some("2026-12-20".to_owned()),
            notes: Some("Great pilot".to_owned()),
            source: Some("manual".to_owned()),
        })
        .unwrap();

    let mut cleared_req = UpsertLibraryEntryRequest::from_entry(&created);
    cleared_req.tmdb_id = None;
    cleared_req.external_id = None;
    cleared_req.poster_path = None;
    cleared_req.backdrop_path = None;
    cleared_req.total_episodes = None;
    cleared_req.runtime_mins = None;
    cleared_req.rating = None;
    cleared_req.notes = None;
    cleared_req.next_air_date = None;
    cleared_req.genres = Vec::new();
    let cleared = store.upsert_entry(cleared_req).unwrap();

    // Nullable fields are replaced, so None/empty clears them.
    assert_eq!(cleared.rating, None);
    assert_eq!(cleared.notes, None);
    assert_eq!(cleared.next_air_date, None);
    assert!(cleared.genres.is_empty());
    // Optional metadata fields use COALESCE, so None preserves existing values.
    assert_eq!(cleared.tmdb_id, Some(99));
    assert_eq!(cleared.external_id.as_deref(), Some("tt0000099"));
    assert_eq!(cleared.poster_path.as_deref(), Some("/p.jpg"));
    assert_eq!(cleared.backdrop_path.as_deref(), Some("/b.jpg"));
    assert_eq!(cleared.total_episodes, Some(12));
    assert_eq!(cleared.runtime_mins, Some(24));

    assert!(matches!(
        store.remove_from_collection("missing-col", &created.id),
        Err(LibraryError::NotFound(_))
    ));
}

#[test]
fn test_canonical_ids_include_media_kind_and_migrate_legacy_rows() {
    let store = LibraryStore::open_in_memory().expect("mem");
    let movie = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: None,
            external_id: None,
            title: "Fargo".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: Some(9),
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: Some(98),
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();
    let tv = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: None,
            external_id: None,
            title: "Fargo".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: Some(8),
            episodes_watched: 3,
            total_episodes: Some(10),
            runtime_mins: Some(50),
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();
    assert_eq!(movie.id, manual_canonical_id("movie", "Fargo"));
    assert_eq!(tv.id, manual_canonical_id("tv", "Fargo"));
    assert_eq!(store.list_entries(None).unwrap().len(), 2);
    let movie_after = store.get_entry(&movie.id).unwrap().unwrap();
    assert_eq!(movie_after.media_kind, MediaKind::Movie);
    assert_eq!(movie_after.status, LibraryStatus::Completed);
    assert_eq!(movie_after.rating, Some(9));

    let ext_movie = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: None,
            external_id: Some("shared-id".to_owned()),
            title: "Shared Movie".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: Some(7),
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("imdb".to_owned()),
        })
        .unwrap();
    let ext_tv = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: None,
            external_id: Some("shared-id".to_owned()),
            title: "Shared Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: Some(6),
            episodes_watched: 2,
            total_episodes: Some(8),
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("imdb".to_owned()),
        })
        .unwrap();
    assert_eq!(ext_movie.id, "ext:movie:shared-id");
    assert_eq!(ext_tv.id, "ext:tv:shared-id");
    assert_eq!(store.list_entries(None).unwrap().len(), 4);

    // Explicit id reuse cannot flip media_kind on an existing row.
    let mut cross_kind = UpsertLibraryEntryRequest::from_entry(&movie_after);
    cross_kind.media_kind = MediaKind::Tv;
    assert!(matches!(
        store.upsert_entry(cross_kind),
        Err(LibraryError::InvalidInput(_))
    ));

    // Legacy v3 IDs migrate to kind-qualified IDs and keep collection links.
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("migrate_ids.db");
    drop(store);
    {
        let store = LibraryStore::open(&db_path).expect("create v4 db");
        store
            .create_collection("Legacy", None)
            .expect("create collection");
        drop(store);
    }
    {
        let conn = rusqlite::Connection::open(&db_path).expect("raw");
        conn.execute_batch(
            "DELETE FROM schema_migrations WHERE version IN (4, 5);
             PRAGMA user_version = 3;
             INSERT INTO library_entries (
                 id, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
                 status, rating, episodes_watched, total_episodes, runtime_mins,
                 genres_json, next_air_date, notes, source, created_at, updated_at
             ) VALUES
                 ('custom:legacy-film', 'movie', NULL, NULL, 'Legacy Film', NULL, NULL,
                  'completed', 8, 1, 1, 100, '[]', NULL, NULL, 'manual', 100, 100),
                 ('ext:tt0944947', 'tv', NULL, 'tt0944947', 'Legacy Show', NULL, NULL,
                  'watching', 9, 14, NULL, NULL, '[]', NULL, NULL, 'imdb', 100, 100);
             INSERT INTO collection_items (collection_id, entry_id, added_at)
             SELECT id, 'custom:legacy-film', 100 FROM custom_collections LIMIT 1;
             INSERT INTO collection_items (collection_id, entry_id, added_at)
             SELECT id, 'ext:tt0944947', 100 FROM custom_collections LIMIT 1;",
        )
        .expect("seed legacy v3 rows");
    }
    let migrated = LibraryStore::open(&db_path).expect("migrate");
    assert_eq!(migrated.schema_version().unwrap(), 5);
    let legacy_movie_id = manual_canonical_id("movie", "Legacy Film");
    assert!(migrated.get_entry("custom:legacy-film").unwrap().is_none());
    assert!(migrated.get_entry("ext:tt0944947").unwrap().is_none());
    assert_eq!(
        migrated.get_entry(&legacy_movie_id).unwrap().unwrap().title,
        "Legacy Film"
    );
    assert_eq!(
        migrated
            .get_entry("ext:tv:tt0944947")
            .unwrap()
            .unwrap()
            .episodes_watched,
        14
    );
    let cols = migrated.list_collections().unwrap();
    assert_eq!(
        cols[0].entry_ids,
        vec![legacy_movie_id, "ext:tv:tt0944947".to_owned()]
    );
}

#[test]
fn test_canonical_id_non_ascii_and_ext_to_tmdb_promotion() {
    let store = LibraryStore::open_in_memory().expect("mem");

    // Non-ASCII titles must not collide on `custom:`.
    let jp1 = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: None,
            external_id: None,
            title: "進撃の巨人".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: None,
            episodes_watched: 1,
            total_episodes: None,
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: None,
        })
        .unwrap();
    let jp2 = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: None,
            external_id: None,
            title: "君の名は。".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: None,
            episodes_watched: 1,
            total_episodes: None,
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: None,
        })
        .unwrap();
    assert_ne!(jp1.id, jp2.id);
    assert_eq!(store.list_entries(None).unwrap().len(), 2);

    // Import via external IMDb ID, link to collection, then promote when TMDB ID arrives.
    let ext_entry = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: None,
            external_id: Some("tt15239678".to_owned()),
            title: "Dune: Part Two".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: Some(9),
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: Some(166),
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("imdb".to_owned()),
        })
        .unwrap();
    assert_eq!(ext_entry.id, "ext:movie:tt15239678");

    let col = store.create_collection("Sci-Fi", None).unwrap();
    store.add_to_collection(&col.id, &ext_entry.id).unwrap();

    let promoted = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(693134),
            external_id: Some("tt15239678".to_owned()),
            title: "Dune: Part Two".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: Some(9),
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: Some(166),
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("trakt".to_owned()),
        })
        .unwrap();
    assert_eq!(promoted.id, "tmdb:movie:693134");
    assert!(store.get_entry("ext:movie:tt15239678").unwrap().is_none());
    let cols = store.list_collections().unwrap();
    assert_eq!(cols[0].entry_ids, vec!["tmdb:movie:693134".to_owned()]);

    // Re-importing by external_id alone updates the promoted TMDB entry without creating a duplicate.
    let imdb_reimport = "Const,Your Rating,Title,Title Type\ntt15239678,10,Dune: Part Two,movie\n";
    let sum = import_into_store(&store, ImportFormat::ImdbCsv, imdb_reimport).unwrap();
    assert_eq!(sum.imported, 0);
    assert_eq!(sum.updated, 1);
    assert!(store.get_entry("ext:movie:tt15239678").unwrap().is_none());
}

#[test]
fn test_importers_edge_cases_atomic_rollback_and_progress_preservation() {
    let store = LibraryStore::open_in_memory().expect("mem");

    // Pre-existing TV show with user progress should NOT be overwritten by IMDb re-import.
    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: None,
            external_id: Some("tt0944947".to_owned()),
            title: "Game of Thrones".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: None,
            episodes_watched: 14,
            total_episodes: Some(73),
            runtime_mins: Some(57),
            genres: Vec::new(),
            next_air_date: None,
            notes: Some("Season 2".to_owned()),
            source: Some("manual".to_owned()),
        })
        .unwrap();

    let imdb_csv = "Const,Your Rating,Date Rated,Title,Title Type,Runtime (mins),Genres\n\
        tt0944947,8,2024-02-01,Game of Thrones,tvSeries,57,Drama\n\
        tt9990001,inf,2024-02-02,TV Film Example,tvMovie,95,Thriller\n\
        tt9990002,,,Watchlist Show,tvMiniSeries,45,Mystery\n";
    let res = import_into_store(&store, ImportFormat::ImdbCsv, imdb_csv).unwrap();
    assert_eq!(res.imported, 2);
    assert_eq!(res.updated, 1);

    let got = store.get_entry("ext:tv:tt0944947").unwrap().unwrap();
    assert_eq!(got.status, LibraryStatus::Watching);
    assert_eq!(got.episodes_watched, 14);
    assert_eq!(got.notes.as_deref(), Some("Season 2"));
    assert_eq!(got.rating, Some(8));

    let tv_movie = store.get_entry("ext:movie:tt9990001").unwrap().unwrap();
    assert_eq!(tv_movie.media_kind, MediaKind::Movie);
    assert_eq!(tv_movie.rating, None);

    let watchlist = store.get_entry("ext:tv:tt9990002").unwrap().unwrap();
    assert_eq!(watchlist.status, LibraryStatus::PlanToWatch);
    assert_eq!(watchlist.media_kind, MediaKind::Tv);

    // Letterboxd watchlist.csv (no Rating/Watched Date column) -> PlanToWatch.
    let lb_watchlist =
        "Date,Name,Year,Letterboxd URI\n2024-05-01,Arrival,2016,https://boxd.it/wl1\n";
    import_into_store(&store, ImportFormat::LetterboxdCsv, lb_watchlist).unwrap();
    let arrival = store
        .get_entry("ext:movie:https://boxd.it/wl1")
        .unwrap()
        .unwrap();
    assert_eq!(arrival.status, LibraryStatus::PlanToWatch);
    assert_eq!(arrival.episodes_watched, 0);

    // Unclosed CSV quote fails cleanly with zero writes.
    let count_before = store.list_entries(None).unwrap().len();
    let bad_csv = "Const,Title\ntt1,Valid\ntt2,\"Unclosed quote";
    assert!(matches!(
        import_into_store(&store, ImportFormat::ImdbCsv, bad_csv),
        Err(LibraryError::Import(_))
    ));
    assert_eq!(store.list_entries(None).unwrap().len(), count_before);

    // MAL XML with attributes, comments, CDATA containing closing tags, double-unescape guard, and Movie type.
    let mal_xml = r#"<?xml version="1.0"?>
    <myanimelist>
      <!-- <anime><series_title>Commented Out</series_title></anime> -->
      <anime attr="1">
        <series_animedb_id>32281</series_animedb_id>
        <series_title lang="en"><![CDATA[Your Name </series_title> &amp;lt;Test]]></series_title>
        <series_type>Movie</series_type>
        <series_episodes>1</series_episodes>
        <my_watched_episodes>1</my_watched_episodes>
        <my_score>10</my_score>
        <my_status>Completed</my_status>
      </anime>
      <anime>
        <series_animedb_id>1</series_animedb_id>
        <series_title>Escaped &amp;lt;Title&amp;gt; &#039;One&#x27;</series_title>
        <series_type>TV</series_type>
        <series_episodes/>
        <my_watched_episodes>3</my_watched_episodes>
        <my_score>0</my_score>
        <my_status>Watching</my_status>
      </anime>
    </myanimelist>"#;
    let mal_res = import_into_store(&store, ImportFormat::MalXml, mal_xml).unwrap();
    assert_eq!(mal_res.imported, 2);

    let your_name = store.get_entry("ext:movie:mal:32281").unwrap().unwrap();
    assert_eq!(your_name.media_kind, MediaKind::Movie);
    assert_eq!(your_name.runtime_mins, None);
    assert_eq!(your_name.title, "Your Name </series_title> &amp;lt;Test");

    let escaped = store.get_entry("ext:tv:mal:1").unwrap().unwrap();
    assert_eq!(escaped.title, "Escaped &lt;Title&gt; 'One'");
    assert_eq!(escaped.rating, None);

    // Unclosed <anime> aborts without committing earlier block.
    let bad_mal = "<myanimelist><anime><series_animedb_id>777</series_animedb_id><series_title>Partial</series_title></anime><anime><series_title>Broken";
    assert!(matches!(
        import_into_store(&store, ImportFormat::MalXml, bad_mal),
        Err(LibraryError::Import(_))
    ));
    assert!(store.get_entry("ext:tv:mal:777").unwrap().is_none());

    // Oversized import payload rejected.
    let huge = "a".repeat(16 * 1024 * 1024 + 1);
    assert!(matches!(
        import_into_store(&store, ImportFormat::ImdbCsv, &huge),
        Err(LibraryError::InvalidInput(_))
    ));
}

#[test]
fn test_stats_genre_dedup_and_calendar_iso_dates() {
    let store = LibraryStore::open_in_memory().expect("mem");
    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(10),
            external_id: None,
            title: "Iso Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: Some(8),
            episodes_watched: 2,
            total_episodes: Some(12),
            runtime_mins: Some(0),
            genres: vec![
                "Sci-Fi".to_owned(),
                "sci-fi".to_owned(),
                "Action".to_owned(),
            ],
            next_air_date: Some("2026-12-10T18:00:00Z".to_owned()),
            notes: None,
            source: None,
        })
        .unwrap();
    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(11),
            external_id: None,
            title: "Dropped Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Dropped,
            rating: None,
            episodes_watched: 0,
            total_episodes: None,
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: Some("2026-12-10".to_owned()),
            notes: None,
            source: None,
        })
        .unwrap();
    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(12),
            external_id: None,
            title: "TBD Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::PlanToWatch,
            rating: None,
            episodes_watched: 0,
            total_episodes: None,
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: Some("TBD".to_owned()),
            notes: None,
            source: None,
        })
        .unwrap();

    let entries = store.list_entries(None).unwrap();
    let stats = compute_library_stats(&entries);
    // runtime_mins Some(0) falls back to 24 mins/ep -> 2 * 24 = 48 mins = 0.8 hours.
    assert!((stats.estimated_watch_hours - 0.8).abs() < 0.01);
    // Duplicate case-variant genres on same entry counted once.
    assert_eq!(
        stats
            .top_genres
            .iter()
            .find(|g| g.genre.eq_ignore_ascii_case("sci-fi"))
            .unwrap()
            .count,
        1
    );

    let cal = build_airing_calendar(&entries, Some("2026-12-09"), Some("2026-12-10"));
    assert_eq!(cal.len(), 1);
    assert_eq!(cal[0].title, "Iso Show");
    assert_eq!(cal[0].air_date, "2026-12-10");
}

#[tokio::test]
async fn test_oauth_redaction_probe_resilience_refresh_and_rate_limit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "initial-tok",
            "refresh_token": "refresh-tok-1",
            "expires_in": 1
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", server.uri()),
        token_url: format!("{}/oauth/token", server.uri()),
        api_url: server.uri(),
    };

    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let http = make_client();
    let started = start_loopback_oauth(
        SyncProvider::Trakt,
        "cid-trakt",
        endpoints,
        http.clone(),
        Arc::clone(&secrets),
    )
    .await
    .expect("start oauth");

    // PendingOAuthSession Debug must redact verifier and state.
    let dbg = format!("{:?}", started.session);
    assert!(!dbg.contains(started.session.verifier.expose()));
    assert!(!dbg.contains(&started.session.state));

    // Probe /favicon.ico and POST; neither should kill the listener.
    let base_callback = started
        .result
        .redirect_uri
        .trim_end_matches("/callback")
        .to_owned();
    let fav = http
        .get(format!("{base_callback}/favicon.ico"))
        .send()
        .await
        .unwrap();
    assert_eq!(fav.status().as_u16(), 404);
    let post_resp = http
        .post(&started.result.redirect_uri)
        .send()
        .await
        .unwrap();
    assert_eq!(post_resp.status().as_u16(), 405);

    // Valid callback still succeeds afterwards.
    let ok_resp = http
        .get(format!(
            "{}?code=code-abc&state={}",
            started.result.redirect_uri, started.result.state
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status().as_u16(), 200);
    started.completion.await.unwrap().unwrap();

    // Since expires_in was 1s (< TOKEN_EXPIRY_SKEW_SECS = 60s), sync triggers refresh_token flow.
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "refreshed-tok-2",
            "refresh_token": "refresh-tok-2",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;
    // First GET hits 429 rate limit, retry succeeds.
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/shows"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "show": { "title": "Severance", "ids": { "tmdb": 95396, "imdb": "tt11280740" } },
                "seasons": [{ "number": 1, "episodes": [{ "number": 1 }, { "number": 2 }] }]
            }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/ratings/shows"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "rating": 9, "show": { "title": "Severance", "ids": { "tmdb": 95396 } } }
        ])))
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let sync_res = sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "cid-trakt",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &http,
    )
    .await
    .expect("trakt refresh + sync");
    assert_eq!(sync_res.imported, 1);
    assert_eq!(
        secrets.get(TRAKT_TOKEN_KEY).unwrap().unwrap().expose(),
        "refreshed-tok-2"
    );

    let show = store.get_entry("tmdb:tv:95396").unwrap().unwrap();
    assert_eq!(show.episodes_watched, 2);
    assert_eq!(show.rating, Some(9));

    // AniList GraphQL error payload returns Err instead of silent 0-entry success.
    Mock::given(method("POST"))
        .and(path("/graphql-err"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "MediaListCollection": null },
            "errors": [{ "message": "Invalid token" }]
        })))
        .mount(&server)
        .await;
    secrets.set(ANILIST_TOKEN_KEY, "ani-tok").unwrap();
    let gql_err = sync_provider_from_endpoints(
        SyncProvider::AniList,
        "cid",
        &format!("{}/graphql-err", server.uri()),
        &store,
        secrets.as_ref(),
        &http,
    )
    .await;
    assert!(matches!(gql_err, Err(LibraryError::OAuth(_))));

    // AniList pagination + 100-pt score scaling + MOVIE format.
    Mock::given(method("POST"))
        .and(path("/graphql-paged"))
        .and(body_string_contains("Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "Viewer": { "id": 77 } }
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql-paged"))
        .and(body_string_contains("MediaListCollection"))
        .and(body_string_contains("\"userId\":77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "MediaListCollection": {
                    "hasNextChunk": false,
                    "lists": [{
                        "entries": [{
                            "status": "COMPLETED",
                            "score": 85,
                            "progress": 1,
                            "media": {
                                "id": 100,
                                "format": "MOVIE",
                                "episodes": 1,
                                "duration": 106,
                                "genres": ["Drama"],
                                "title": { "english": "Your Name", "romaji": "Kimi no Na wa." }
                            }
                        }]
                    }]
                }
            }
        })))
        .mount(&server)
        .await;
    let ani_ok = sync_provider_from_endpoints(
        SyncProvider::AniList,
        "cid",
        &format!("{}/graphql-paged", server.uri()),
        &store,
        secrets.as_ref(),
        &http,
    )
    .await
    .expect("anilist movie + 100pt score");
    assert_eq!(ani_ok.imported, 1);
    let movie = store.get_entry("ext:movie:anilist:100").unwrap().unwrap();
    assert_eq!(movie.media_kind, MediaKind::Movie);
    assert_eq!(movie.rating, Some(9));

    disconnect_provider(SyncProvider::Trakt, &store, secrets.as_ref()).unwrap();
    let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    assert!(
        !statuses
            .iter()
            .find(|s| s.provider == SyncProvider::Trakt)
            .unwrap()
            .connected
    );
}

#[tokio::test]
async fn test_oauth_url_guard_redirect_policy_and_bounded_responses() {
    // Production endpoints pass strict PublicOnly + HTTPS validation.
    OAuthEndpoints::production(SyncProvider::AniList)
        .validate(true, UrlPolicy::PublicOnly)
        .expect("AniList production endpoints valid");
    OAuthEndpoints::production(SyncProvider::Trakt)
        .validate(true, UrlPolicy::PublicOnly)
        .expect("Trakt production endpoints valid");

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(ANILIST_TOKEN_KEY, "tok").unwrap();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(safe_redirect_policy(UrlPolicy::AllowLoopbackForTests, 5))
        .build()
        .expect("client");

    // SSRF targets rejected even under AllowLoopbackForTests.
    for bad_url in [
        "http://169.254.169.254/latest/meta-data",
        "http://10.0.0.1/graphql",
        "https://user:pass@graphql.anilist.co/",
        "file:///etc/passwd",
    ] {
        let res = sync_provider_from_endpoints(
            SyncProvider::AniList,
            "cid",
            bad_url,
            &store,
            secrets.as_ref(),
            &http,
        )
        .await;
        assert!(res.is_err(), "expected SSRF rejection for {bad_url}");
    }

    // Loopback rejected under PublicOnly.
    let res_public = sync_provider_from_endpoints_with_policy(
        SyncProvider::AniList,
        "cid",
        "http://127.0.0.1:9999/graphql",
        &store,
        secrets.as_ref(),
        &http,
        UrlPolicy::PublicOnly,
    )
    .await;
    assert!(res_public.is_err());

    let start_public = start_loopback_oauth_with_policy(
        SyncProvider::AniList,
        "cid",
        OAuthEndpoints {
            authorize_url: "http://127.0.0.1:9999/auth".to_owned(),
            token_url: "http://127.0.0.1:9999/token".to_owned(),
            api_url: "http://127.0.0.1:9999/api".to_owned(),
        },
        http.clone(),
        Arc::clone(&secrets),
        UrlPolicy::PublicOnly,
    )
    .await;
    assert!(start_public.is_err());

    // Redirect to metadata IP blocked by safe_redirect_policy.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", "http://169.254.169.254/latest/meta-data"),
        )
        .mount(&server)
        .await;
    secrets.set(TRAKT_TOKEN_KEY, "trakt-tok").unwrap();
    let redir_err = sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &http,
    )
    .await;
    assert!(matches!(redir_err, Err(LibraryError::Network(_))));

    // Oversized token response rejected by bounded reader (512 KiB cap).
    let oversized_body = "x".repeat(600 * 1024);
    Mock::given(method("POST"))
        .and(path("/oauth/token-big"))
        .respond_with(ResponseTemplate::new(200).set_body_string(oversized_body))
        .mount(&server)
        .await;
    let bounded_err = exchange_authorization_code_with_policy(
        SyncProvider::AniList,
        "cid",
        "code",
        "verifier",
        "http://127.0.0.1:1234/callback",
        &format!("{}/oauth/token-big", server.uri()),
        &http,
        secrets.as_ref(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await;
    assert!(matches!(bounded_err, Err(LibraryError::Core(_))));
}

#[test]
fn test_snapshot_export_restore_merge_replace_and_validation_rollback() {
    let store = LibraryStore::open_in_memory().expect("mem");
    let e1 = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(101),
            external_id: None,
            title: "Original Movie".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: Some(9),
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: Some(120),
            genres: vec!["Drama".to_owned()],
            next_air_date: None,
            notes: Some("Keep this note".to_owned()),
            source: Some("manual".to_owned()),
        })
        .unwrap();
    let e2 = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(202),
            external_id: None,
            title: "Original Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: None,
            episodes_watched: 4,
            total_episodes: Some(10),
            runtime_mins: Some(30),
            genres: vec!["Sci-Fi".to_owned()],
            next_air_date: Some("2026-12-12".to_owned()),
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();

    let col1 = store.create_collection("Favorites", Some("Top 2")).unwrap();
    store.add_to_collection(&col1.id, &e1.id).unwrap();
    store.add_to_collection(&col1.id, &e2.id).unwrap();
    store
        .set_sync_metadata(SyncProvider::AniList, 1700000000, "2 imported, 0 updated")
        .unwrap();

    let snapshot = store.export_snapshot().unwrap();
    assert_eq!(snapshot.entries.len(), 2);
    assert_eq!(snapshot.collections.len(), 1);
    assert_eq!(
        snapshot.collections[0].entry_ids,
        vec![e1.id.clone(), e2.id.clone()]
    );
    assert_eq!(snapshot.sync_states.len(), 1);
    let snapshot_json = serde_json::to_string(&snapshot).unwrap();
    assert!(!snapshot_json.contains("access_token"));

    // Mutate DB after snapshot: modify e1, add e3 and col2.
    let mut modified_e1 = UpsertLibraryEntryRequest::from_entry(&e1);
    modified_e1.rating = Some(4);
    modified_e1.notes = Some("Overwritten".to_owned());
    store.upsert_entry(modified_e1).unwrap();
    let e3 = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(303),
            external_id: None,
            title: "New Movie After Backup".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::PlanToWatch,
            rating: None,
            episodes_watched: 0,
            total_episodes: Some(1),
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();
    let col2 = store.create_collection("Later", None).unwrap();
    store.add_to_collection(&col2.id, &e3.id).unwrap();

    // Invalid snapshot with dangling collection entry reference must roll back cleanly.
    let mut dangling = snapshot.clone();
    dangling.collections[0]
        .entry_ids
        .push("tmdb:movie:999999".to_owned());
    assert!(matches!(
        store.restore_snapshot(&dangling, true),
        Err(LibraryError::InvalidInput(_))
    ));
    assert_eq!(store.list_entries(None).unwrap().len(), 3);
    assert_eq!(store.list_collections().unwrap().len(), 2);

    // Invalid snapshot with out-of-range rating must fail before modifying any row.
    let mut bad_rating = snapshot.clone();
    bad_rating.entries[0].rating = Some(11);
    assert!(matches!(
        store.restore_snapshot(&bad_rating, true),
        Err(LibraryError::InvalidInput(_))
    ));
    assert_eq!(store.get_entry(&e1.id).unwrap().unwrap().rating, Some(4));

    // Merge restore restores e1 and preserves e3 & col2.
    let merge_stats = store.restore_snapshot(&snapshot, false).unwrap();
    assert_eq!(merge_stats.entries_restored, 2);
    assert_eq!(merge_stats.collections_restored, 1);
    assert_eq!(store.list_entries(None).unwrap().len(), 3);
    assert_eq!(store.list_collections().unwrap().len(), 2);
    let restored_e1 = store.get_entry(&e1.id).unwrap().unwrap();
    assert_eq!(restored_e1.rating, Some(9));
    assert_eq!(restored_e1.notes.as_deref(), Some("Keep this note"));

    // Replace restore wipes e3 & col2 and restores exact snapshot state.
    let replace_stats = store.restore_snapshot(&snapshot, true).unwrap();
    assert_eq!(replace_stats.entries_restored, 2);
    assert_eq!(replace_stats.collections_restored, 1);
    assert_eq!(store.list_entries(None).unwrap().len(), 2);
    assert!(store.get_entry(&e3.id).unwrap().is_none());
    let cols_after = store.list_collections().unwrap();
    assert_eq!(cols_after.len(), 1);
    assert_eq!(cols_after[0].entry_ids, vec![e1.id, e2.id]);
    assert_eq!(
        store.get_sync_metadata(SyncProvider::AniList).unwrap(),
        Some((1700000000, "2 imported, 0 updated".to_owned()))
    );

    // Empty snapshot in replace mode clears everything cleanly.
    let empty = LibraryBackupSnapshot {
        entries: Vec::new(),
        collections: Vec::new(),
        sync_states: Vec::new(),
        scrobble_settings: None,
    };
    let empty_stats = store.restore_snapshot(&empty, true).unwrap();
    assert_eq!(empty_stats.entries_restored, 0);
    assert!(store.list_entries(None).unwrap().is_empty());
    assert!(store.list_collections().unwrap().is_empty());
}

#[test]
fn test_restore_snapshot_canonicalizes_legacy_v4_v5_ids_and_collection_refs() {
    let source = LibraryStore::open_in_memory().unwrap();
    let ext_tv = source
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: None,
            external_id: Some("tt0944947".to_owned()),
            title: "Legacy Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: Some(8),
            episodes_watched: 3,
            total_episodes: Some(10),
            runtime_mins: None,
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: Some("imdb".to_owned()),
        })
        .unwrap();
    let manual_movie = source
        .upsert_entry(movie_manual_request("Legacy Film"))
        .unwrap();
    let v4_tv = source
        .upsert_entry(UpsertLibraryEntryRequest {
            media_kind: MediaKind::Tv,
            title: "Spider-Man".to_owned(),
            ..movie_manual_request("Spider-Man")
        })
        .unwrap();
    let non_ascii_tv = source
        .upsert_entry(UpsertLibraryEntryRequest {
            media_kind: MediaKind::Tv,
            title: "進撃の巨人".to_owned(),
            ..movie_manual_request("進撃の巨人")
        })
        .unwrap();
    assert_eq!(ext_tv.id, "ext:tv:tt0944947");
    assert!(manual_movie.id.starts_with("custom:movie:legacy-film-"));
    assert!(v4_tv.id.starts_with("custom:tv:spider-man-"));
    let non_ascii_suffix = non_ascii_tv
        .id
        .strip_prefix("custom:tv:")
        .expect("v5 non-ascii id");

    let col = source.create_collection("Legacy Favorites", None).unwrap();
    for entry in [&ext_tv, &manual_movie, &v4_tv, &non_ascii_tv] {
        source.add_to_collection(&col.id, &entry.id).unwrap();
    }

    let mut legacy = source.export_snapshot().unwrap();
    let to_legacy = |canonical: &str| -> String {
        if canonical == ext_tv.id {
            "ext:tt0944947".to_owned()
        } else if canonical == manual_movie.id {
            "custom:legacy-film".to_owned()
        } else if canonical == v4_tv.id {
            "custom:tv:spider-man".to_owned()
        } else if canonical == non_ascii_tv.id {
            format!("custom:{non_ascii_suffix}")
        } else {
            canonical.to_owned()
        }
    };
    for entry in &mut legacy.entries {
        entry.id = to_legacy(&entry.id);
    }
    for collection in &mut legacy.collections {
        collection.entry_ids = collection
            .entry_ids
            .iter()
            .map(|id| to_legacy(id))
            .collect();
        // Canonical and legacy references to the same entry must collapse to one link.
        collection.entry_ids.push(manual_movie.id.clone());
    }

    let target = LibraryStore::open_in_memory().unwrap();
    let stats = target.restore_snapshot(&legacy, true).unwrap();
    assert_eq!(stats.entries_restored, 4);
    assert_eq!(stats.collections_restored, 1);

    assert!(target.get_entry("ext:tt0944947").unwrap().is_none());
    assert!(target.get_entry("custom:legacy-film").unwrap().is_none());
    assert!(target.get_entry("custom:tv:spider-man").unwrap().is_none());
    assert_eq!(
        target.get_entry("ext:tv:tt0944947").unwrap().unwrap().title,
        "Legacy Show"
    );
    assert_eq!(
        target.get_entry(&manual_movie.id).unwrap().unwrap().title,
        "Legacy Film"
    );
    assert_eq!(
        target.get_entry(&v4_tv.id).unwrap().unwrap().title,
        "Spider-Man"
    );
    assert_eq!(
        target.get_entry(&non_ascii_tv.id).unwrap().unwrap().title,
        "進撃の巨人"
    );

    let cols = target.list_collections().unwrap();
    assert_eq!(cols.len(), 1);
    let mut restored_ids = cols[0].entry_ids.clone();
    restored_ids.sort();
    let mut expected = vec![
        ext_tv.id.clone(),
        manual_movie.id.clone(),
        v4_tv.id.clone(),
        non_ascii_tv.id.clone(),
    ];
    expected.sort();
    assert_eq!(restored_ids, expected);
}

#[test]
fn test_restore_snapshot_canonical_collision_is_atomic_in_merge_and_replace() {
    let source = LibraryStore::open_in_memory().unwrap();
    let movie = source
        .upsert_entry(movie_manual_request("Legacy Film"))
        .unwrap();
    let col = source.create_collection("Legacy Favorites", None).unwrap();
    source.add_to_collection(&col.id, &movie.id).unwrap();

    let mut collision = source.export_snapshot().unwrap();
    let mut legacy_entry = collision.entries[0].clone();
    legacy_entry.id = "custom:legacy-film".to_owned();
    collision.entries.push(legacy_entry);
    collision.collections[0].entry_ids = vec!["custom:legacy-film".to_owned(), movie.id.clone()];

    let store = LibraryStore::open_in_memory().unwrap();
    let existing = store
        .upsert_entry(movie_manual_request("Existing Film"))
        .unwrap();
    let existing_col = store.create_collection("Existing", None).unwrap();
    store
        .add_to_collection(&existing_col.id, &existing.id)
        .unwrap();

    for replace in [false, true] {
        let err = store
            .restore_snapshot(&collision, replace)
            .expect_err("canonical duplicate entries must be rejected");
        assert!(
            matches!(err, LibraryError::InvalidInput(_)),
            "unexpected error: {err}"
        );
        assert_eq!(store.list_entries(None).unwrap().len(), 1);
        assert_eq!(
            store.get_entry(&existing.id).unwrap().unwrap().title,
            "Existing Film"
        );
        assert_eq!(store.list_collections().unwrap().len(), 1);
    }
}

#[test]
fn test_restore_snapshot_merge_updates_existing_canonical_row_from_legacy_id() {
    let source = LibraryStore::open_in_memory().unwrap();
    let mut created = source
        .upsert_entry(movie_manual_request("Legacy Film"))
        .unwrap();
    let mut update = UpsertLibraryEntryRequest::from_entry(&created);
    update.status = LibraryStatus::Completed;
    update.rating = Some(8);
    created = source.upsert_entry(update).unwrap();
    let col = source.create_collection("Legacy Favorites", None).unwrap();
    source.add_to_collection(&col.id, &created.id).unwrap();

    let mut legacy = source.export_snapshot().unwrap();
    legacy.entries[0].id = "custom:legacy-film".to_owned();
    legacy.collections[0].entry_ids = vec!["custom:legacy-film".to_owned()];

    let store = LibraryStore::open_in_memory().unwrap();
    store
        .upsert_entry(movie_manual_request("Legacy Film"))
        .unwrap();
    let stats = store.restore_snapshot(&legacy, false).unwrap();
    assert_eq!(stats.entries_restored, 1);
    assert_eq!(stats.collections_restored, 1);
    assert_eq!(store.list_entries(None).unwrap().len(), 1);
    assert!(store.get_entry("custom:legacy-film").unwrap().is_none());
    let restored = store.get_entry(&created.id).unwrap().unwrap();
    assert_eq!(restored.status, LibraryStatus::Completed);
    assert_eq!(restored.rating, Some(8));
    let cols = store.list_collections().unwrap();
    assert_eq!(cols.len(), 1);
    assert_eq!(cols[0].entry_ids, vec![created.id]);
}

#[test]
fn test_restore_snapshot_merge_rejects_canonical_kind_collision() {
    let store = LibraryStore::open_in_memory().unwrap();
    let existing = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: Some("ext:movie:shared-id".to_owned()),
            media_kind: MediaKind::Tv,
            title: "Existing Show".to_owned(),
            ..movie_manual_request("Existing Show")
        })
        .unwrap();
    assert_eq!(existing.id, "ext:movie:shared-id");

    let source = LibraryStore::open_in_memory().unwrap();
    let movie = source
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: None,
            external_id: Some("shared-id".to_owned()),
            title: "Backup Movie".to_owned(),
            ..movie_manual_request("Backup Movie")
        })
        .unwrap();
    assert_eq!(movie.id, "ext:movie:shared-id");
    let mut legacy = source.export_snapshot().unwrap();
    legacy.entries[0].id = "ext:shared-id".to_owned();

    let err = store
        .restore_snapshot(&legacy, false)
        .expect_err("merge restore must not overwrite a different-kind existing row");
    assert!(
        matches!(err, LibraryError::InvalidInput(_)),
        "unexpected error: {err}"
    );
    assert_eq!(store.list_entries(None).unwrap().len(), 1);
    let unchanged = store.get_entry("ext:movie:shared-id").unwrap().unwrap();
    assert_eq!(unchanged.media_kind, MediaKind::Tv);
    assert_eq!(unchanged.title, "Existing Show");

    // Replace mode clears the existing row first, so the canonicalized backup entry is safe.
    let stats = store.restore_snapshot(&legacy, true).unwrap();
    assert_eq!(stats.entries_restored, 1);
    assert_eq!(store.list_entries(None).unwrap().len(), 1);
    let replaced = store.get_entry("ext:movie:shared-id").unwrap().unwrap();
    assert_eq!(replaced.media_kind, MediaKind::Movie);
    assert_eq!(replaced.title, "Backup Movie");
}

#[tokio::test]
async fn test_library_store_clone_spawn_blocking_and_oauth_arc() {
    let dir = tempdir().expect("tempdir");
    let store = LibraryStore::open(dir.path().join("concurrent.db")).expect("open WAL");

    let mut handles = Vec::new();
    for i in 0..8u64 {
        let s = store.clone();
        handles.push(tokio::task::spawn_blocking(move || {
            s.upsert_entry(UpsertLibraryEntryRequest {
                id: None,
                media_kind: MediaKind::Movie,
                tmdb_id: Some(1000 + i),
                external_id: None,
                title: format!("Concurrent Film {i}"),
                poster_path: None,
                backdrop_path: None,
                status: LibraryStatus::Completed,
                rating: Some(8),
                episodes_watched: 1,
                total_episodes: Some(1),
                runtime_mins: Some(100),
                genres: vec!["Action".to_owned()],
                next_air_date: None,
                notes: None,
                source: Some("manual".to_owned()),
            })
        }));
    }
    for h in handles {
        h.await.unwrap().unwrap();
    }
    assert_eq!(store.list_entries(None).unwrap().len(), 8);

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "arc-tok-123",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "movie": { "title": "Arc Movie", "ids": { "tmdb": 55555 } }
            }
        ])))
        .mount(&server)
        .await;

    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let http = make_client();
    exchange_authorization_code_with_arc(
        SyncProvider::Trakt,
        "cid",
        "auth-code",
        "verifier",
        "http://127.0.0.1:9999/callback",
        &format!("{}/oauth/token", server.uri()),
        &http,
        Arc::clone(&secrets),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("arc token exchange");

    let run = sync_provider_from_endpoints_with_arc(
        SyncProvider::Trakt,
        "cid",
        &server.uri(),
        &store,
        Arc::clone(&secrets),
        &http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("arc sync");
    assert_eq!(run.imported, 1);
    assert!(store.get_entry("tmdb:movie:55555").unwrap().is_some());
}

#[test]
fn test_library_status_maps_all_anilist_statuses() {
    assert_eq!(
        LibraryStatus::from_str_strict("CURRENT"),
        Some(LibraryStatus::Watching)
    );
    assert_eq!(
        LibraryStatus::from_str_strict("REPEATING"),
        Some(LibraryStatus::Watching)
    );
    assert_eq!(
        LibraryStatus::from_str_strict("rewatching"),
        Some(LibraryStatus::Watching)
    );
    assert_eq!(
        LibraryStatus::from_str_strict("PLANNING"),
        Some(LibraryStatus::PlanToWatch)
    );
    assert_eq!(
        LibraryStatus::from_str_strict("COMPLETED"),
        Some(LibraryStatus::Completed)
    );
    assert_eq!(
        LibraryStatus::from_str_strict("PAUSED"),
        Some(LibraryStatus::OnHold)
    );
    assert_eq!(
        LibraryStatus::from_str_strict("DROPPED"),
        Some(LibraryStatus::Dropped)
    );
}

#[tokio::test]
async fn test_anilist_sync_queries_viewer_id_and_maps_repeating_status() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/graphql-strict"))
        .and(body_string_contains("Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "Viewer": { "id": 9001 } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/graphql-strict"))
        .and(body_string_contains("MediaListCollection"))
        .and(body_string_contains("\"userId\":9001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "MediaListCollection": {
                    "hasNextChunk": false,
                    "lists": [{
                        "entries": [{
                            "status": "REPEATING",
                            "score": 10,
                            "progress": 5,
                            "media": {
                                "id": 2001,
                                "format": "TV",
                                "episodes": 12,
                                "duration": 24,
                                "genres": ["Drama"],
                                "title": { "english": "Ping Pong the Animation", "romaji": "Ping Pong" }
                            }
                        }]
                    }]
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();
    secrets.set(ANILIST_TOKEN_KEY, "ani-strict-tok").unwrap();

    let res = sync_provider_from_endpoints(
        SyncProvider::AniList,
        "cid",
        &format!("{}/graphql-strict", server.uri()),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("AniList sync with Viewer -> userId should succeed");
    assert_eq!(res.imported, 1);

    let entry = store
        .get_entry("ext:tv:anilist:2001")
        .unwrap()
        .expect("synced entry should exist");
    assert_eq!(entry.status, LibraryStatus::Watching);
    server.verify().await;
}

#[tokio::test]
async fn test_sync_policy_does_not_double_refresh_when_access_missing_and_expired() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "single-refreshed-tok",
            "refresh_token": "single-refresh-next",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "movie": { "title": "Single Refresh Film", "ids": { "tmdb": 88801 } }
            }
        ])))
        .expect(1)
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();
    secrets
        .set(&format!("{TRAKT_TOKEN_KEY}_refresh"), "seed-refresh")
        .unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "expires_at": 100,
                "token_url": format!("{}/oauth/token", server.uri()),
            })
            .to_string(),
        )
        .unwrap();

    let res = sync_provider_from_endpoints_with_policy(
        SyncProvider::Trakt,
        "cid",
        &server.uri(),
        &store,
        &secrets,
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("sync should refresh once and succeed");
    assert_eq!(res.imported, 1);
    assert_eq!(
        secrets.get(TRAKT_TOKEN_KEY).unwrap().unwrap().expose(),
        "single-refreshed-tok"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_oauth_callback_slow_idle_socket_does_not_block_valid_callback() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "fast-callback-tok",
            "refresh_token": "fast-callback-refresh",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", server.uri()),
        token_url: format!("{}/oauth/token", server.uri()),
        api_url: server.uri(),
    };

    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let http = make_client();
    let started = start_loopback_oauth(
        SyncProvider::Trakt,
        "cid-trakt",
        endpoints,
        http.clone(),
        Arc::clone(&secrets),
    )
    .await
    .expect("start oauth");

    // Hold an idle TCP connection open without writing any HTTP request bytes.
    let parsed_redirect = url::Url::parse(&started.result.redirect_uri).unwrap();
    let port = parsed_redirect.port().unwrap();
    let _stalled_socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("idle connection should connect");

    // A concurrent valid callback must finish promptly without waiting 10s for the idle socket.
    let ok_resp = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        http.get(format!(
            "{}?code=fast-code&state={}",
            started.result.redirect_uri, started.result.state
        ))
        .send(),
    )
    .await
    .expect("valid OAuth callback must not stall behind idle socket")
    .expect("valid callback HTTP request should succeed");
    assert_eq!(ok_resp.status().as_u16(), 200);

    tokio::time::timeout(std::time::Duration::from_secs(2), started.completion)
        .await
        .expect("OAuth completion must finish promptly")
        .expect("join should succeed")
        .expect("OAuth code exchange should succeed");

    assert_eq!(
        secrets.get(TRAKT_TOKEN_KEY).unwrap().unwrap().expose(),
        "fast-callback-tok"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_oauth_persists_client_id_and_reuses_on_sync_and_refresh() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"grant_type\":\"authorization_code\"",
        ))
        .and(body_string_contains("\"client_id\":\"persisted-trakt-id\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "tok-initial",
            "refresh_token": "ref-1",
            "expires_in": 1
        })))
        .expect(1)
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let http = make_client();

    exchange_authorization_code_with_arc(
        SyncProvider::Trakt,
        "persisted-trakt-id",
        "code-1",
        "verifier-1",
        "http://127.0.0.1:9999/callback",
        &format!("{}/oauth/token", server.uri()),
        &http,
        Arc::clone(&secrets),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("exchange should succeed");

    let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    let trakt_status = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::Trakt)
        .unwrap();
    assert_eq!(
        trakt_status.client_id.as_deref(),
        Some("persisted-trakt-id")
    );
    let anilist_status = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::AniList)
        .unwrap();
    assert_eq!(anilist_status.client_id, None);

    // Next sync has expired access token (expires_in=1 < 60s skew) and caller passes empty client_id.
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("\"grant_type\":\"refresh_token\""))
        .and(body_string_contains("\"client_id\":\"persisted-trakt-id\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "tok-refreshed-arc",
            "refresh_token": "ref-2",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .and(header("trakt-api-key", "persisted-trakt-id"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "movie": { "title": "Persisted Client Film", "ids": { "tmdb": 77112 } }
            }
        ])))
        .expect(2)
        .mount(&server)
        .await;

    let arc_res = sync_provider_from_endpoints_with_arc(
        SyncProvider::Trakt,
        "",
        &server.uri(),
        &store,
        Arc::clone(&secrets),
        &http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("arc sync should reuse persisted client_id on refresh and fetch");
    assert_eq!(arc_res.imported, 1);

    // Client ID must still be preserved after refresh.
    let statuses_after_refresh = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    assert_eq!(
        statuses_after_refresh
            .iter()
            .find(|s| s.provider == SyncProvider::Trakt)
            .unwrap()
            .client_id
            .as_deref(),
        Some("persisted-trakt-id")
    );

    // Policy sync with empty caller client_id also reuses persisted client_id.
    let policy_res = sync_provider_from_endpoints_with_policy(
        SyncProvider::Trakt,
        "   ",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("policy sync should reuse persisted client_id");
    assert_eq!(policy_res.imported + policy_res.updated, 1);

    disconnect_provider(SyncProvider::Trakt, &store, secrets.as_ref()).unwrap();
    let after_disconnect = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    assert_eq!(
        after_disconnect
            .iter()
            .find(|s| s.provider == SyncProvider::Trakt)
            .unwrap()
            .client_id,
        None
    );
    server.verify().await;
}

#[tokio::test]
async fn test_sync_errors_when_client_id_missing_everywhere() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets
        .set(TRAKT_TOKEN_KEY, "legacy-token-no-meta")
        .unwrap();
    let http = make_client();

    let policy_err = sync_provider_from_endpoints_with_policy(
        SyncProvider::Trakt,
        "",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await;
    assert!(matches!(policy_err, Err(LibraryError::InvalidInput(_))));

    let arc_err = sync_provider_from_endpoints_with_arc(
        SyncProvider::Trakt,
        "  ",
        &server.uri(),
        &store,
        Arc::clone(&secrets),
        &http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await;
    assert!(matches!(arc_err, Err(LibraryError::InvalidInput(_))));
}

#[test]
fn test_scrobble_settings_and_record_watch_completion_lifecycle() {
    let store = LibraryStore::open_in_memory().unwrap();
    assert_eq!(store.schema_version().unwrap(), 5);

    // Default settings + threshold normalization.
    let defaults = store.get_scrobble_settings().unwrap();
    assert_eq!(defaults.completion_threshold_pct, 85);
    assert!(defaults.auto_update_library);
    assert!(!defaults.auto_scrobble_anilist);
    assert!(!defaults.auto_scrobble_trakt);

    let updated = store
        .set_scrobble_settings(ScrobbleSettings {
            completion_threshold_pct: 120,
            auto_update_library: true,
            auto_scrobble_anilist: true,
            auto_scrobble_trakt: true,
        })
        .unwrap();
    assert_eq!(updated.completion_threshold_pct, 99);

    // 1. Movie watch completion creates Completed Library 2.0 entry and queues Trakt only (not anime).
    let movie_out = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Movie,
            tmdb_id: 693134,
            season: None,
            episode: None,
            title: Some("Dune: Part Two".to_owned()),
            poster_path: Some("/dune.jpg".to_owned()),
            backdrop_path: None,
            imdb_id: Some("tt15239678".to_owned()),
            anilist_id: None,
            is_anime: false,
            total_episodes: Some(1),
            runtime_mins: Some(166),
            watched_at: 1_700_000_100,
        })
        .unwrap();
    assert!(!movie_out.already_completed);
    let movie_entry = movie_out.library_entry.expect("movie entry created");
    assert_eq!(movie_entry.status, LibraryStatus::Completed);
    assert_eq!(movie_entry.episodes_watched, 1);
    assert_eq!(movie_out.queued_providers, vec![SyncProvider::Trakt]);

    // Duplicate completion for same movie is idempotent.
    let movie_dup = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Movie,
            tmdb_id: 693134,
            season: None,
            episode: None,
            title: Some("Dune: Part Two".to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: Some("tt15239678".to_owned()),
            anilist_id: None,
            is_anime: false,
            total_episodes: Some(1),
            runtime_mins: None,
            watched_at: 1_700_000_200,
        })
        .unwrap();
    assert!(movie_dup.already_completed);
    assert!(movie_dup.queued_providers.is_empty());

    // 2. Existing PlanToWatch anime series transitions to Watching then Completed at final episode.
    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(209867),
            external_id: Some("anilist:154587".to_owned()),
            title: "Frieren".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::PlanToWatch,
            rating: Some(10),
            episodes_watched: 0,
            total_episodes: Some(2),
            runtime_mins: Some(24),
            genres: vec!["Animation".to_owned()],
            next_air_date: None,
            notes: Some("Keep notes".to_owned()),
            source: Some("manual".to_owned()),
        })
        .unwrap();

    let ep1 = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Tv,
            tmdb_id: 209867,
            season: Some(1),
            episode: Some(1),
            title: Some("Frieren".to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: Some("tt22248376".to_owned()),
            anilist_id: Some(154587),
            is_anime: true,
            total_episodes: Some(2),
            runtime_mins: Some(24),
            watched_at: 1_700_000_300,
        })
        .unwrap();
    let ep1_entry = ep1.library_entry.unwrap();
    assert_eq!(ep1_entry.status, LibraryStatus::Watching);
    assert_eq!(ep1_entry.episodes_watched, 1);
    assert_eq!(ep1_entry.notes.as_deref(), Some("Keep notes"));
    assert_eq!(
        ep1.queued_providers,
        vec![SyncProvider::AniList, SyncProvider::Trakt]
    );

    let ep2 = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Tv,
            tmdb_id: 209867,
            season: Some(1),
            episode: Some(2),
            title: Some("Frieren".to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: Some("tt22248376".to_owned()),
            anilist_id: Some(154587),
            is_anime: true,
            total_episodes: Some(2),
            runtime_mins: Some(24),
            watched_at: 1_700_000_400,
        })
        .unwrap();
    let ep2_entry = ep2.library_entry.unwrap();
    assert_eq!(ep2_entry.status, LibraryStatus::Completed);
    assert_eq!(ep2_entry.episodes_watched, 2);

    // 3. Unknown title with empty title never creates a corrupt blank-title entry.
    let blank_out = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Movie,
            tmdb_id: 999_999,
            season: None,
            episode: None,
            title: Some("   ".to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: None,
            anilist_id: None,
            is_anime: false,
            total_episodes: None,
            runtime_mins: None,
            watched_at: 1_700_000_500,
        })
        .unwrap();
    assert!(blank_out.library_entry.is_none());

    // 4. Backup snapshot exports & restores scrobble_settings cleanly.
    let snap = store.export_snapshot().unwrap();
    assert_eq!(snap.scrobble_settings, Some(updated));
    let restored_store = LibraryStore::open_in_memory().unwrap();
    restored_store.restore_snapshot(&snap, true).unwrap();
    assert_eq!(restored_store.get_scrobble_settings().unwrap(), updated);
}

#[test]
fn test_replace_restore_clears_stale_scrobble_state_and_allows_recompletion() {
    let store = LibraryStore::open_in_memory().unwrap();
    store
        .set_scrobble_settings(ScrobbleSettings {
            completion_threshold_pct: 85,
            auto_update_library: true,
            auto_scrobble_anilist: false,
            auto_scrobble_trakt: true,
        })
        .unwrap();
    let empty_snapshot = store.export_snapshot().unwrap();

    let completion = |watched_at: i64| WatchCompletionInput {
        media_kind: MediaKind::Movie,
        tmdb_id: 693134,
        season: None,
        episode: None,
        title: Some("Dune: Part Two".to_owned()),
        poster_path: Some("/dune.jpg".to_owned()),
        backdrop_path: None,
        imdb_id: Some("tt15239678".to_owned()),
        anilist_id: None,
        is_anime: false,
        total_episodes: Some(1),
        runtime_mins: Some(166),
        watched_at,
    };

    let first = store
        .record_watch_completion(completion(1_700_000_100))
        .unwrap();
    assert!(!first.already_completed);
    assert!(first.library_entry.is_some());
    assert_eq!(first.queued_providers, vec![SyncProvider::Trakt]);
    assert_eq!(
        store
            .list_pending_scrobbles(Some(SyncProvider::Trakt))
            .unwrap()
            .len(),
        1
    );
    store
        .set_scrobble_provider_state(
            SyncProvider::Trakt,
            Some(1_700_000_101),
            Some("stale provider error"),
        )
        .unwrap();
    assert_eq!(
        store
            .get_scrobble_provider_state(SyncProvider::Trakt)
            .unwrap(),
        (Some(1_700_000_101), Some("stale provider error".to_owned()))
    );

    let restore_stats = store.restore_snapshot(&empty_snapshot, true).unwrap();
    assert_eq!(restore_stats.entries_restored, 0);
    assert!(store.get_entry("tmdb:movie:693134").unwrap().is_none());
    assert!(store.list_pending_scrobbles(None).unwrap().is_empty());
    assert_eq!(
        store
            .get_scrobble_provider_state(SyncProvider::Trakt)
            .unwrap(),
        (None, None)
    );
    assert_eq!(
        store
            .get_scrobble_provider_state(SyncProvider::AniList)
            .unwrap(),
        (None, None)
    );

    let second = store
        .record_watch_completion(completion(1_700_000_200))
        .unwrap();
    assert!(!second.already_completed);
    assert!(second.library_entry.is_some());
    assert_eq!(second.queued_providers, vec![SyncProvider::Trakt]);
    assert_eq!(
        store
            .list_pending_scrobbles(Some(SyncProvider::Trakt))
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn test_outbound_scrobble_anilist_and_trakt_wiremock_and_two_way_sync() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(ANILIST_TOKEN_KEY, "ani-access").unwrap();
    secrets.set(TRAKT_TOKEN_KEY, "trakt-access").unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "trakt-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
            })
            .to_string(),
        )
        .unwrap();
    secrets
        .set(
            &format!("{ANILIST_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "ani-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
            })
            .to_string(),
        )
        .unwrap();

    // AniList: search title fallback + SaveMediaListEntry mutation (first hits 429, retries and succeeds).
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access"))
        .and(body_string_contains("Media(search: $search, type: ANIME)"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "Media": { "id": 154587 } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access"))
        .and(body_string_contains("SaveMediaListEntry"))
        .and(body_string_contains("\"mediaId\":154587"))
        .and(body_string_contains("\"progress\":3"))
        .and(body_string_contains("\"status\":\"CURRENT\""))
        .and(body_string_contains("\"score\":9.0"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "0")
                .set_body_string("rate limited"),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access"))
        .and(body_string_contains("SaveMediaListEntry"))
        .and(body_string_contains("\"mediaId\":154587"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "SaveMediaListEntry": { "id": 1, "status": "CURRENT", "progress": 3, "score": 9.0 }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    // Trakt: /sync/history and /sync/ratings assertions.
    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-access"))
        .and(header("trakt-api-version", "2"))
        .and(header("trakt-api-key", "trakt-cid"))
        .and(body_string_contains("\"tmdb\":693134"))
        .and(body_string_contains("\"imdb\":\"tt15239678\""))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "movies": 1, "episodes": 0 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/sync/ratings"))
        .and(header("authorization", "Bearer trakt-access"))
        .and(header("trakt-api-key", "trakt-cid"))
        .and(body_string_contains("\"rating\":9"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "movies": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    // Trakt pull endpoints for two-way sync.
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/shows"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watchlist/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watchlist/shows"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/ratings/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/ratings/shows"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;

    store
        .enqueue_scrobble(EnqueueScrobbleRequest {
            provider: SyncProvider::AniList,
            dedup_key: "anime:tmdb:209867:s1".to_owned(),
            sync_kind: ScrobbleSyncKind::Watch,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(209867),
            imdb_id: None,
            anilist_id: None,
            title: "Frieren".to_owned(),
            season: Some(1),
            episode: Some(3),
            episodes_watched: 3,
            status: LibraryStatus::Watching,
            rating: Some(9),
            watched_at: 1_700_000_000,
        })
        .unwrap();

    // Enqueue watch then rating for same Trakt movie -> coalesces into single LibraryUpdate item.
    store
        .enqueue_scrobble(EnqueueScrobbleRequest {
            provider: SyncProvider::Trakt,
            dedup_key: "movie:tmdb:693134".to_owned(),
            sync_kind: ScrobbleSyncKind::Watch,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(693134),
            imdb_id: Some("tt15239678".to_owned()),
            anilist_id: None,
            title: "Dune: Part Two".to_owned(),
            season: None,
            episode: None,
            episodes_watched: 1,
            status: LibraryStatus::Completed,
            rating: None,
            watched_at: 1_700_000_100,
        })
        .unwrap();
    let coalesced = store
        .enqueue_scrobble(EnqueueScrobbleRequest {
            provider: SyncProvider::Trakt,
            dedup_key: "movie:tmdb:693134".to_owned(),
            sync_kind: ScrobbleSyncKind::Rating,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(693134),
            imdb_id: Some("tt15239678".to_owned()),
            anilist_id: None,
            title: "Dune: Part Two".to_owned(),
            season: None,
            episode: None,
            episodes_watched: 1,
            status: LibraryStatus::Completed,
            rating: Some(9),
            watched_at: 1_700_000_200,
        })
        .unwrap();
    assert_eq!(coalesced.sync_kind, ScrobbleSyncKind::LibraryUpdate);
    assert_eq!(
        store.count_pending_scrobbles(SyncProvider::Trakt).unwrap(),
        1
    );

    let http = make_client();
    let ani_flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::AniList,
        "ani-cid",
        &format!("{}/graphql", server.uri()),
        &store,
        secrets.as_ref(),
        &http,
    )
    .await
    .unwrap();
    assert_eq!(ani_flush.pushed, 1);
    assert_eq!(ani_flush.remaining, 0);

    // Trakt sync flushes pending outbound scrobble and pulls remote lists in one pass.
    let trakt_sync = sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &http,
    )
    .await
    .unwrap();
    assert_eq!(trakt_sync.pushed, 1);
    assert_eq!(trakt_sync.push_failed, 0);
    assert_eq!(
        store.count_pending_scrobbles(SyncProvider::Trakt).unwrap(),
        0
    );

    // PublicOnly rejects loopback scrobble endpoint.
    store
        .enqueue_scrobble(EnqueueScrobbleRequest {
            provider: SyncProvider::Trakt,
            dedup_key: "movie:tmdb:1".to_owned(),
            sync_kind: ScrobbleSyncKind::Watch,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(1),
            imdb_id: None,
            anilist_id: None,
            title: "Test".to_owned(),
            season: None,
            episode: None,
            episodes_watched: 1,
            status: LibraryStatus::Completed,
            rating: None,
            watched_at: 1_700_000_300,
        })
        .unwrap();
    let policy_err = flush_scrobble_queue_for_provider_with_policy(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &http,
        UrlPolicy::PublicOnly,
    )
    .await;
    assert!(matches!(policy_err, Err(LibraryError::Core(_))));

    server.verify().await;
}

#[tokio::test]
async fn test_offline_scrobble_retry_and_401_token_refresh() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(TRAKT_TOKEN_KEY, "expired-trakt-token").unwrap();
    secrets
        .set(&format!("{TRAKT_TOKEN_KEY}_refresh"), "trakt-refresh-ok")
        .unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "trakt-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
            })
            .to_string(),
        )
        .unwrap();

    // First flush hits unreachable closed port -> keeps item queued with attempts == 1.
    store
        .enqueue_scrobble(EnqueueScrobbleRequest {
            provider: SyncProvider::Trakt,
            dedup_key: "tv:tmdb:101:s1e2".to_owned(),
            sync_kind: ScrobbleSyncKind::Watch,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(101),
            imdb_id: None,
            anilist_id: None,
            title: "Severance".to_owned(),
            season: Some(1),
            episode: Some(2),
            episodes_watched: 2,
            status: LibraryStatus::Watching,
            rating: None,
            watched_at: 1_700_001_000,
        })
        .unwrap();

    let http = make_client();
    let offline_res = flush_scrobble_queue_for_provider_with_arc(
        SyncProvider::Trakt,
        "trakt-cid",
        "http://127.0.0.1:1",
        &store,
        Arc::clone(&secrets),
        &http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .unwrap();
    assert_eq!(offline_res.pushed, 0);
    assert_eq!(offline_res.failed, 1);
    assert_eq!(offline_res.remaining, 1);

    let queued = store
        .list_pending_scrobbles(Some(SyncProvider::Trakt))
        .unwrap();
    assert_eq!(queued[0].attempts, 1);
    assert!(queued[0].last_error.is_some());

    // Next flush hits 401 -> refreshes token -> retries with fresh token and clears queue.
    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer expired-trakt-token"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "fresh-trakt-token",
            "refresh_token": "trakt-refresh-2",
            "expires_in": 7200
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer fresh-trakt-token"))
        .and(body_string_contains("\"number\":2"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "episodes": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let online_res = flush_scrobble_queue_for_provider_with_arc(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        Arc::clone(&secrets),
        &http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .unwrap();
    assert_eq!(online_res.pushed, 1);
    assert_eq!(online_res.failed, 0);
    assert_eq!(online_res.remaining, 0);

    let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    let trakt_status = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::Trakt)
        .unwrap();
    assert_eq!(trakt_status.pending_scrobbles, 0);
    assert!(trakt_status.last_scrobble_at.is_some());
    assert_eq!(trakt_status.last_scrobble_error, None);

    server.verify().await;
}

#[tokio::test]
async fn test_arc_sync_uses_rotated_refresh_token_on_401_retry_trakt() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(TRAKT_TOKEN_KEY, "trakt-access-1").unwrap();
    secrets
        .set(&format!("{TRAKT_TOKEN_KEY}_refresh"), "trakt-refresh-1")
        .unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "trakt-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
                "expires_at": 100,
            })
            .to_string(),
        )
        .unwrap();

    // Initial refresh rotates refresh-1 -> refresh-2.
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"refresh_token\":\"trakt-refresh-1\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "trakt-access-2",
            "refresh_token": "trakt-refresh-2",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    // The 401 retry must use the rotated refresh-2 token, not refresh-1 again.
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"refresh_token\":\"trakt-refresh-2\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "trakt-access-3",
            "refresh_token": "trakt-refresh-3",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .and(header("authorization", "Bearer trakt-access-2"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .and(header("authorization", "Bearer trakt-access-3"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "movie": { "title": "Rotated Film", "ids": { "tmdb": 5150 } }
            }
        ])))
        .expect(1)
        .mount(&server)
        .await;
    for endpoint in [
        "/sync/watched/shows",
        "/sync/watchlist/movies",
        "/sync/watchlist/shows",
        "/sync/ratings/movies",
        "/sync/ratings/shows",
    ] {
        Mock::given(method("GET"))
            .and(path(endpoint))
            .and(header("authorization", "Bearer trakt-access-3"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .expect(1)
            .mount(&server)
            .await;
    }

    let res = sync_provider_from_endpoints_with_arc(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        Arc::clone(&secrets),
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("trakt sync should retry with rotated refresh token");
    assert_eq!(res.imported, 1);
    assert_eq!(
        secrets.get(TRAKT_TOKEN_KEY).unwrap().unwrap().expose(),
        "trakt-access-3"
    );
    assert_eq!(
        secrets
            .get(&format!("{TRAKT_TOKEN_KEY}_refresh"))
            .unwrap()
            .unwrap()
            .expose(),
        "trakt-refresh-3"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_arc_sync_uses_rotated_refresh_token_on_401_retry_anilist() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(ANILIST_TOKEN_KEY, "ani-access-1").unwrap();
    secrets
        .set(&format!("{ANILIST_TOKEN_KEY}_refresh"), "ani-refresh-1")
        .unwrap();
    secrets
        .set(
            &format!("{ANILIST_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "ani-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
                "expires_at": 100,
            })
            .to_string(),
        )
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("\"refresh_token\":\"ani-refresh-1\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "ani-access-2",
            "refresh_token": "ani-refresh-2",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("\"refresh_token\":\"ani-refresh-2\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "ani-access-3",
            "refresh_token": "ani-refresh-3",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-2"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-3"))
        .and(body_string_contains("Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "Viewer": { "id": 42, "name": "rotation_tester" } }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-3"))
        .and(body_string_contains("MediaListCollection"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "MediaListCollection": {
                    "hasNextChunk": false,
                    "lists": [{
                        "entries": [{
                            "status": "CURRENT",
                            "score": 8,
                            "progress": 3,
                            "media": {
                                "id": 7001,
                                "format": "TV",
                                "episodes": 12,
                                "duration": 24,
                                "genres": ["Drama"],
                                "title": { "english": "Rotation Show", "romaji": "Rotation Show" }
                            }
                        }]
                    }]
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let res = sync_provider_from_endpoints_with_arc(
        SyncProvider::AniList,
        "ani-cid",
        &format!("{}/graphql", server.uri()),
        &store,
        Arc::clone(&secrets),
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("anilist sync should retry with rotated refresh token");
    assert_eq!(res.imported, 1);
    assert_eq!(
        secrets.get(ANILIST_TOKEN_KEY).unwrap().unwrap().expose(),
        "ani-access-3"
    );
    assert_eq!(
        secrets
            .get(&format!("{ANILIST_TOKEN_KEY}_refresh"))
            .unwrap()
            .unwrap()
            .expose(),
        "ani-refresh-3"
    );
    let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    let anilist = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::AniList)
        .unwrap();
    assert_eq!(anilist.account_name.as_deref(), Some("rotation_tester"));
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_sync_401_refresh_retry_records_account_name() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();
    secrets.set(ANILIST_TOKEN_KEY, "ani-access-1").unwrap();
    secrets
        .set(&format!("{ANILIST_TOKEN_KEY}_refresh"), "ani-refresh-1")
        .unwrap();
    secrets
        .set(
            &format!("{ANILIST_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "ani-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
                "expires_at": 4_102_444_800i64,
            })
            .to_string(),
        )
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("\"refresh_token\":\"ani-refresh-1\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "ani-access-2",
            "refresh_token": "ani-refresh-2",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-1"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-2"))
        .and(body_string_contains("Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "Viewer": { "id": 42, "name": "retry_tester" } }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-2"))
        .and(body_string_contains("MediaListCollection"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "MediaListCollection": {
                    "hasNextChunk": false,
                    "lists": [{
                        "entries": [{
                            "status": "CURRENT",
                            "score": 8,
                            "progress": 3,
                            "media": {
                                "id": 7002,
                                "format": "TV",
                                "episodes": 12,
                                "duration": 24,
                                "genres": ["Drama"],
                                "title": { "english": "Retry Show", "romaji": "Retry Show" }
                            }
                        }]
                    }]
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let res = sync_provider_from_endpoints(
        SyncProvider::AniList,
        "ani-cid",
        &format!("{}/graphql", server.uri()),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("anilist sync should retry after 401 refresh");
    assert_eq!(res.imported, 1);
    assert_eq!(
        secrets.get(ANILIST_TOKEN_KEY).unwrap().unwrap().expose(),
        "ani-access-2"
    );
    let statuses = get_sync_statuses(&store, &secrets).unwrap();
    let anilist = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::AniList)
        .unwrap();
    assert_eq!(anilist.account_name.as_deref(), Some("retry_tester"));
    server.verify().await;
}

#[tokio::test]
async fn test_arc_scrobble_multi_item_uses_rotated_refresh_token_trakt() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(TRAKT_TOKEN_KEY, "trakt-access-1").unwrap();
    secrets
        .set(&format!("{TRAKT_TOKEN_KEY}_refresh"), "trakt-refresh-1")
        .unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "trakt-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
            })
            .to_string(),
        )
        .unwrap();

    for (tmdb_id, title, watched_at) in [
        (501u64, "Rotation Film A", 1_700_010_501i64),
        (502u64, "Rotation Film B", 1_700_010_502i64),
    ] {
        store
            .enqueue_scrobble(EnqueueScrobbleRequest {
                provider: SyncProvider::Trakt,
                dedup_key: format!("movie:tmdb:{tmdb_id}"),
                sync_kind: ScrobbleSyncKind::Watch,
                media_kind: MediaKind::Movie,
                tmdb_id: Some(tmdb_id),
                imdb_id: None,
                anilist_id: None,
                title: title.to_owned(),
                season: None,
                episode: None,
                episodes_watched: 1,
                status: LibraryStatus::Completed,
                rating: None,
                watched_at,
            })
            .unwrap();
    }
    let pending = store
        .list_pending_scrobbles(Some(SyncProvider::Trakt))
        .unwrap();
    assert_eq!(pending.len(), 2);
    let first_tmdb = pending[0].tmdb_id.unwrap();
    let second_tmdb = pending[1].tmdb_id.unwrap();

    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-access-1"))
        .and(body_string_contains(format!("\"tmdb\":{first_tmdb}")))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"refresh_token\":\"trakt-refresh-1\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "trakt-access-2",
            "refresh_token": "trakt-refresh-2",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-access-2"))
        .and(body_string_contains(format!("\"tmdb\":{first_tmdb}")))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "movies": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-access-2"))
        .and(body_string_contains(format!("\"tmdb\":{second_tmdb}")))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"refresh_token\":\"trakt-refresh-2\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "trakt-access-3",
            "refresh_token": "trakt-refresh-3",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-access-3"))
        .and(body_string_contains(format!("\"tmdb\":{second_tmdb}")))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "movies": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_for_provider_with_arc(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        Arc::clone(&secrets),
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("trakt multi-item flush should follow rotated refresh tokens");
    assert_eq!(flush.pushed, 2);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    assert_eq!(
        secrets.get(TRAKT_TOKEN_KEY).unwrap().unwrap().expose(),
        "trakt-access-3"
    );
    assert_eq!(
        secrets
            .get(&format!("{TRAKT_TOKEN_KEY}_refresh"))
            .unwrap()
            .unwrap()
            .expose(),
        "trakt-refresh-3"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_arc_scrobble_multi_item_uses_rotated_refresh_token_anilist() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(ANILIST_TOKEN_KEY, "ani-access-1").unwrap();
    secrets
        .set(&format!("{ANILIST_TOKEN_KEY}_refresh"), "ani-refresh-1")
        .unwrap();
    secrets
        .set(
            &format!("{ANILIST_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "ani-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
            })
            .to_string(),
        )
        .unwrap();

    for (anilist_id, title, watched_at) in [
        (601u64, "Rotation Anime A", 1_700_020_601i64),
        (602u64, "Rotation Anime B", 1_700_020_602i64),
    ] {
        store
            .enqueue_scrobble(EnqueueScrobbleRequest {
                provider: SyncProvider::AniList,
                dedup_key: format!("anime:anilist:{anilist_id}:s1"),
                sync_kind: ScrobbleSyncKind::Watch,
                media_kind: MediaKind::Tv,
                tmdb_id: None,
                imdb_id: None,
                anilist_id: Some(anilist_id),
                title: title.to_owned(),
                season: Some(1),
                episode: Some(2),
                episodes_watched: 2,
                status: LibraryStatus::Watching,
                rating: None,
                watched_at,
            })
            .unwrap();
    }
    let pending = store
        .list_pending_scrobbles(Some(SyncProvider::AniList))
        .unwrap();
    assert_eq!(pending.len(), 2);
    let first_anilist = pending[0].anilist_id.unwrap();
    let second_anilist = pending[1].anilist_id.unwrap();

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-1"))
        .and(body_string_contains(format!("\"mediaId\":{first_anilist}")))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("\"refresh_token\":\"ani-refresh-1\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "ani-access-2",
            "refresh_token": "ani-refresh-2",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-2"))
        .and(body_string_contains(format!("\"mediaId\":{first_anilist}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "SaveMediaListEntry": { "id": 1, "status": "CURRENT", "progress": 2 }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-2"))
        .and(body_string_contains(format!(
            "\"mediaId\":{second_anilist}"
        )))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("\"refresh_token\":\"ani-refresh-2\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "ani-access-3",
            "refresh_token": "ani-refresh-3",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-access-3"))
        .and(body_string_contains(format!(
            "\"mediaId\":{second_anilist}"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "SaveMediaListEntry": { "id": 2, "status": "CURRENT", "progress": 2 }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_for_provider_with_arc(
        SyncProvider::AniList,
        "ani-cid",
        &format!("{}/graphql", server.uri()),
        &store,
        Arc::clone(&secrets),
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("anilist multi-item flush should follow rotated refresh tokens");
    assert_eq!(flush.pushed, 2);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    assert_eq!(
        secrets.get(ANILIST_TOKEN_KEY).unwrap().unwrap().expose(),
        "ani-access-3"
    );
    assert_eq!(
        secrets
            .get(&format!("{ANILIST_TOKEN_KEY}_refresh"))
            .unwrap()
            .unwrap()
            .expose(),
        "ani-refresh-3"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_arc_scrobble_missing_refresh_token_response_keeps_existing_token() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(TRAKT_TOKEN_KEY, "trakt-access-1").unwrap();
    secrets
        .set(&format!("{TRAKT_TOKEN_KEY}_refresh"), "trakt-refresh-1")
        .unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "trakt-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
            })
            .to_string(),
        )
        .unwrap();
    store
        .enqueue_scrobble(EnqueueScrobbleRequest {
            provider: SyncProvider::Trakt,
            dedup_key: "movie:tmdb:777".to_owned(),
            sync_kind: ScrobbleSyncKind::Watch,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(777),
            imdb_id: None,
            anilist_id: None,
            title: "No Rotation Film".to_owned(),
            season: None,
            episode: None,
            episodes_watched: 1,
            status: LibraryStatus::Completed,
            rating: None,
            watched_at: 1_700_030_777,
        })
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-access-1"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"refresh_token\":\"trakt-refresh-1\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "trakt-access-2",
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-access-2"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "movies": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_for_provider_with_arc(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        Arc::clone(&secrets),
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("flush should succeed when refresh response omits refresh_token");
    assert_eq!(flush.pushed, 1);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    assert_eq!(
        secrets.get(TRAKT_TOKEN_KEY).unwrap().unwrap().expose(),
        "trakt-access-2"
    );
    assert_eq!(
        secrets
            .get(&format!("{TRAKT_TOKEN_KEY}_refresh"))
            .unwrap()
            .unwrap()
            .expose(),
        "trakt-refresh-1"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_sync_records_account_name_without_exposing_token() {
    let server = MockServer::start().await;
    let access_token = "ani-secret-token-145";

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("Viewer"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "Viewer": { "id": 77, "name": "ani_killy" } }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("MediaListCollection"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "MediaListCollection": {
                    "lists": [{
                        "entries": [{
                            "status": "CURRENT",
                            "score": 8,
                            "progress": 3,
                            "media": {
                                "id": 4001,
                                "format": "TV",
                                "episodes": 12,
                                "duration": 24,
                                "genres": ["Drama"],
                                "title": { "english": "Health Show", "romaji": "Health Show" }
                            }
                        }]
                    }]
                }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();
    secrets.set(ANILIST_TOKEN_KEY, access_token).unwrap();

    let res = sync_provider_from_endpoints(
        SyncProvider::AniList,
        "cid",
        &format!("{}/graphql", server.uri()),
        &store,
        &secrets,
        &make_client(),
    )
    .await
    .expect("anilist sync");
    assert_eq!(res.imported, 1);

    let statuses = get_sync_statuses(&store, &secrets).unwrap();
    let anilist = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::AniList)
        .unwrap();
    assert_eq!(anilist.account_name.as_deref(), Some("ani_killy"));
    assert!(anilist.connected);
    assert!(!anilist.needs_reauth);
    assert!(!anilist.has_refresh_token);

    let statuses_json = serde_json::to_string(&statuses).unwrap();
    assert!(statuses_json.contains("ani_killy"));
    assert!(!statuses_json.contains(access_token));
    let snapshot_json = serde_json::to_string(&store.export_snapshot().unwrap()).unwrap();
    assert!(!snapshot_json.contains(access_token));

    server.verify().await;
}

#[tokio::test]
async fn test_trakt_oauth_session_metadata_health_and_no_secret_in_status_or_backup() {
    let server = MockServer::start().await;
    let access_token = "trakt-access-secret-145";
    let refresh_token = "trakt-refresh-secret-145";

    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": access_token,
            "refresh_token": refresh_token,
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/users/settings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "user": { "username": "trakt_killy", "name": "Killy Willy" }
        })))
        .expect(1)
        .mount(&server)
        .await;
    for endpoint in [
        "/sync/watched/movies",
        "/sync/watched/shows",
        "/sync/watchlist/movies",
        "/sync/watchlist/shows",
        "/sync/ratings/movies",
        "/sync/ratings/shows",
    ] {
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
    }

    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let http = make_client();

    exchange_authorization_code_with_policy(
        SyncProvider::Trakt,
        "trakt-cid-145",
        "auth-code",
        "verifier",
        "http://127.0.0.1:9999/callback",
        &format!("{}/oauth/token", server.uri()),
        &http,
        secrets.as_ref(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("token exchange");

    let pre_sync = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    let trakt_pre = pre_sync
        .iter()
        .find(|s| s.provider == SyncProvider::Trakt)
        .unwrap();
    assert!(trakt_pre.connected);
    assert!(trakt_pre.expires_at.is_some());
    assert!(trakt_pre.has_refresh_token);
    assert!(!trakt_pre.needs_reauth);

    sync_provider_from_endpoints_with_policy(
        SyncProvider::Trakt,
        "trakt-cid-145",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &http,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("trakt sync");

    let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    let trakt = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::Trakt)
        .unwrap();
    assert_eq!(trakt.account_name.as_deref(), Some("trakt_killy"));
    assert!(trakt.connected);
    assert!(trakt.has_refresh_token);
    assert!(!trakt.needs_reauth);
    assert!(trakt.expires_at.is_some_and(|exp| exp > 0));

    let statuses_json = serde_json::to_string(&statuses).unwrap();
    assert!(statuses_json.contains("trakt_killy"));
    assert!(!statuses_json.contains(access_token));
    assert!(!statuses_json.contains(refresh_token));
    let snapshot_json = serde_json::to_string(&store.export_snapshot().unwrap()).unwrap();
    assert!(!snapshot_json.contains(access_token));
    assert!(!snapshot_json.contains(refresh_token));

    server.verify().await;
}

#[tokio::test]
async fn test_oauth_session_health_marks_needs_reauth_and_clears_after_success() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets = MemorySecretStore::default();

    // Expired access token with no refresh token -> needs_reauth.
    secrets.set(TRAKT_TOKEN_KEY, "expired-trakt-token").unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "expires_at": 100,
                "token_url": format!("{}/oauth/token", server.uri()),
            })
            .to_string(),
        )
        .unwrap();
    let expired_statuses = get_sync_statuses(&store, &secrets).unwrap();
    let expired = expired_statuses
        .iter()
        .find(|s| s.provider == SyncProvider::Trakt)
        .unwrap();
    assert!(!expired.connected);
    assert!(expired.needs_reauth);
    assert!(!expired.has_refresh_token);
    assert_eq!(expired.expires_at, Some(100));

    // Valid access token meta, but upstream returns 401 -> sync fails and marks needs_reauth.
    secrets.set(TRAKT_TOKEN_KEY, "revoked-trakt-token").unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "expires_at": 4_000_000_000_i64,
                "token_url": format!("{}/oauth/token", server.uri()),
                "account_name": "kept_name",
            })
            .to_string(),
        )
        .unwrap();
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": "invalid_token"
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let failed = sync_provider_from_endpoints_with_policy(
        SyncProvider::Trakt,
        "cid",
        &server.uri(),
        &store,
        &secrets,
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await;
    assert!(matches!(
        failed,
        Err(LibraryError::AuthRequired(_)) | Err(LibraryError::HttpStatus { status: 401, .. })
    ));

    let after_fail = get_sync_statuses(&store, &secrets).unwrap();
    let trakt_after_fail = after_fail
        .iter()
        .find(|s| s.provider == SyncProvider::Trakt)
        .unwrap();
    assert!(trakt_after_fail.needs_reauth);
    assert!(!trakt_after_fail.connected);
    assert_eq!(trakt_after_fail.account_name.as_deref(), Some("kept_name"));

    // Successful sync clears needs_reauth.
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    for endpoint in [
        "/sync/watched/shows",
        "/sync/watchlist/movies",
        "/sync/watchlist/shows",
        "/sync/ratings/movies",
        "/sync/ratings/shows",
    ] {
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/users/settings"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    sync_provider_from_endpoints_with_policy(
        SyncProvider::Trakt,
        "cid",
        &server.uri(),
        &store,
        &secrets,
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
    .expect("sync should succeed");
    let after_success = get_sync_statuses(&store, &secrets).unwrap();
    let trakt_after_success = after_success
        .iter()
        .find(|s| s.provider == SyncProvider::Trakt)
        .unwrap();
    assert!(!trakt_after_success.needs_reauth);
    assert!(trakt_after_success.connected);
}

fn trakt_scrobble_test_secrets(server_uri: &str) -> Arc<dyn SecretStore> {
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(TRAKT_TOKEN_KEY, "trakt-access").unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "trakt-cid",
                "token_url": format!("{server_uri}/oauth/token"),
            })
            .to_string(),
        )
        .unwrap();
    secrets
}

fn trakt_scrobble_test_store() -> LibraryStore {
    let store = LibraryStore::open_in_memory().unwrap();
    store
        .set_scrobble_settings(ScrobbleSettings {
            completion_threshold_pct: 85,
            auto_update_library: true,
            auto_scrobble_anilist: false,
            auto_scrobble_trakt: true,
        })
        .unwrap();
    store
}

fn trakt_tv_entry_request(episodes_watched: u32) -> UpsertLibraryEntryRequest {
    UpsertLibraryEntryRequest {
        id: None,
        media_kind: MediaKind::Tv,
        tmdb_id: Some(1399),
        external_id: Some("tt0944947".to_owned()),
        title: "Game of Thrones".to_owned(),
        poster_path: None,
        backdrop_path: None,
        status: LibraryStatus::Watching,
        rating: None,
        episodes_watched,
        total_episodes: Some(73),
        runtime_mins: Some(57),
        genres: vec!["Drama".to_owned()],
        next_air_date: None,
        notes: None,
        source: Some("manual".to_owned()),
    }
}

#[tokio::test]
async fn test_trakt_tv_manual_progress_update_never_posts_or_queues_fabricated_history() {
    let server = MockServer::start().await;
    let store = trakt_scrobble_test_store();
    let secrets = trakt_scrobble_test_secrets(&server.uri());

    let initial = store.upsert_entry(trakt_tv_entry_request(10)).unwrap();
    assert!(store
        .enqueue_library_entry_scrobbles(None, &initial)
        .unwrap()
        .is_empty());

    // Advancing cumulative progress from 10 to 11 has no real season/episode
    // coordinates, so nothing may be queued for Trakt `/sync/history`.
    let mut bump_req = UpsertLibraryEntryRequest::from_entry(&initial);
    bump_req.episodes_watched = 11;
    let bumped = store.upsert_entry(bump_req).unwrap();
    let queued = store
        .enqueue_library_entry_scrobbles(Some(&initial), &bumped)
        .unwrap();
    assert!(queued.is_empty());
    assert_eq!(
        store.count_pending_scrobbles(SyncProvider::Trakt).unwrap(),
        0
    );

    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/ratings"))
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 0);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    assert!(server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty());
    server.verify().await;
}

#[tokio::test]
async fn test_trakt_tv_rating_only_update_posts_ratings_and_never_fabricated_history() {
    let server = MockServer::start().await;
    let store = trakt_scrobble_test_store();
    let secrets = trakt_scrobble_test_secrets(&server.uri());

    let initial = store.upsert_entry(trakt_tv_entry_request(11)).unwrap();
    assert!(store
        .enqueue_library_entry_scrobbles(None, &initial)
        .unwrap()
        .is_empty());

    let mut rating_req = UpsertLibraryEntryRequest::from_entry(&initial);
    rating_req.rating = Some(9);
    let rated = store.upsert_entry(rating_req).unwrap();
    let queued = store
        .enqueue_library_entry_scrobbles(Some(&initial), &rated)
        .unwrap();
    assert_eq!(queued, vec![SyncProvider::Trakt]);

    let pending = store
        .list_pending_scrobbles(Some(SyncProvider::Trakt))
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].dedup_key, "tv:tmdb:1399:rating");
    assert_eq!(pending[0].sync_kind, ScrobbleSyncKind::Rating);
    assert_eq!(pending[0].season, None);
    assert_eq!(pending[0].episode, None);
    assert_eq!(pending[0].rating, Some(9));

    Mock::given(method("POST"))
        .and(path("/sync/ratings"))
        .and(header("authorization", "Bearer trakt-access"))
        .and(header("trakt-api-key", "trakt-cid"))
        .and(body_partial_json(serde_json::json!({
            "shows": [{
                "ids": { "tmdb": 1399 },
                "rating": 9
            }]
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "shows": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 1);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);

    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/sync/ratings");
    server.verify().await;
}

#[tokio::test]
async fn test_trakt_playback_completion_still_pushes_real_season_and_episode_history() {
    let server = MockServer::start().await;
    let store = trakt_scrobble_test_store();
    let secrets = trakt_scrobble_test_secrets(&server.uri());

    let completion = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Tv,
            tmdb_id: 1399,
            season: Some(2),
            episode: Some(5),
            title: Some("Game of Thrones".to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: Some("tt0944947".to_owned()),
            anilist_id: None,
            is_anime: false,
            total_episodes: Some(73),
            runtime_mins: Some(57),
            watched_at: 1_700_000_000,
        })
        .unwrap();
    assert_eq!(completion.queued_providers, vec![SyncProvider::Trakt]);

    let pending = store
        .list_pending_scrobbles(Some(SyncProvider::Trakt))
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].dedup_key, "tv:tmdb:1399:s2e5");
    assert_eq!(pending[0].sync_kind, ScrobbleSyncKind::Watch);
    assert_eq!(pending[0].season, Some(2));
    assert_eq!(pending[0].episode, Some(5));

    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-access"))
        .and(header("trakt-api-key", "trakt-cid"))
        .and(body_partial_json(serde_json::json!({
            "shows": [{
                "ids": { "tmdb": 1399, "imdb": "tt0944947" },
                "seasons": [{
                    "number": 2,
                    "episodes": [{ "number": 5 }]
                }]
            }]
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "episodes": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/ratings"))
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 1);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);

    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/sync/history");
    server.verify().await;
}

#[tokio::test]
async fn test_trakt_tv_watch_without_coordinates_is_dropped_not_fabricated() {
    let server = MockServer::start().await;
    let store = trakt_scrobble_test_store();
    let secrets = trakt_scrobble_test_secrets(&server.uri());

    store
        .enqueue_scrobble(EnqueueScrobbleRequest {
            provider: SyncProvider::Trakt,
            dedup_key: "tv:tmdb:1399:s1e11".to_owned(),
            sync_kind: ScrobbleSyncKind::Watch,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(1399),
            imdb_id: Some("tt0944947".to_owned()),
            anilist_id: None,
            title: "Game of Thrones".to_owned(),
            season: None,
            episode: None,
            episodes_watched: 11,
            status: LibraryStatus::Watching,
            rating: None,
            watched_at: 1_700_000_000,
        })
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/ratings"))
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 0);
    assert_eq!(flush.failed, 1);
    assert_eq!(flush.remaining, 0);
    assert!(server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty());
    let (_, last_error) = store
        .get_scrobble_provider_state(SyncProvider::Trakt)
        .unwrap();
    assert!(last_error
        .as_deref()
        .is_some_and(|err| err.contains("missing explicit season/episode")));
    server.verify().await;
}

#[test]
fn test_mal_xml_numeric_status_codes_map_to_library_statuses() {
    let store = LibraryStore::open_in_memory().expect("mem");
    let mal_xml = r#"<?xml version="1.0" encoding="UTF-8" ?>
<myanimelist>
  <anime>
    <series_animedb_id>101</series_animedb_id>
    <series_title>Watching Show</series_title>
    <series_type>TV</series_type>
    <series_episodes>12</series_episodes>
    <my_watched_episodes>4</my_watched_episodes>
    <my_score>8</my_score>
    <my_status>1</my_status>
  </anime>
  <anime>
    <series_animedb_id>102</series_animedb_id>
    <series_title>Completed Show</series_title>
    <series_type>TV</series_type>
    <series_episodes>24</series_episodes>
    <my_watched_episodes>24</my_watched_episodes>
    <my_score>10</my_score>
    <my_status>2</my_status>
  </anime>
  <anime>
    <series_animedb_id>103</series_animedb_id>
    <series_title>On Hold Show</series_title>
    <series_type>TV</series_type>
    <series_episodes>12</series_episodes>
    <my_watched_episodes>3</my_watched_episodes>
    <my_score>0</my_score>
    <my_status>3</my_status>
  </anime>
  <anime>
    <series_animedb_id>104</series_animedb_id>
    <series_title>Dropped Show</series_title>
    <series_type>TV</series_type>
    <series_episodes>12</series_episodes>
    <my_watched_episodes>2</my_watched_episodes>
    <my_score>0</my_score>
    <my_status>4</my_status>
  </anime>
  <anime>
    <series_animedb_id>105</series_animedb_id>
    <series_title>Planned Show</series_title>
    <series_type>TV</series_type>
    <series_episodes>12</series_episodes>
    <my_watched_episodes>0</my_watched_episodes>
    <my_score>0</my_score>
    <my_status>6</my_status>
  </anime>
</myanimelist>"#;

    let summary = import_into_store(&store, ImportFormat::MalXml, mal_xml).expect("mal import");
    assert_eq!(summary.imported, 5);

    for (id, expected) in [
        ("ext:tv:mal:101", LibraryStatus::Watching),
        ("ext:tv:mal:102", LibraryStatus::Completed),
        ("ext:tv:mal:103", LibraryStatus::OnHold),
        ("ext:tv:mal:104", LibraryStatus::Dropped),
        ("ext:tv:mal:105", LibraryStatus::PlanToWatch),
    ] {
        let entry = store
            .get_entry(id)
            .expect("query entry")
            .unwrap_or_else(|| panic!("expected entry {id}"));
        assert_eq!(entry.status, expected, "status mismatch for {id}");
    }
}

#[test]
fn test_mal_xml_entity_decoding_handles_entities_and_long_ampersand_runs() {
    let store = LibraryStore::open_in_memory().expect("mem");
    let long_title = format!("A{}B", "&".repeat(200_000));
    let mal_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" ?>
<myanimelist>
  <anime>
    <series_animedb_id>201</series_animedb_id>
    <series_title>Tom &amp; Jerry &#65;&#x42; &bogus; &lt;3</series_title>
    <series_type>TV</series_type>
    <my_status>2</my_status>
  </anime>
  <anime>
    <series_animedb_id>202</series_animedb_id>
    <series_title>{long_title}</series_title>
    <series_type>TV</series_type>
    <my_status>6</my_status>
  </anime>
</myanimelist>"#
    );

    let summary = import_into_store(&store, ImportFormat::MalXml, &mal_xml).expect("mal import");
    assert_eq!(summary.imported, 2);

    let entities = store
        .get_entry("ext:tv:mal:201")
        .expect("query entry")
        .expect("entries present");
    assert_eq!(entities.title, "Tom & Jerry AB &bogus; <3");

    let long = store
        .get_entry("ext:tv:mal:202")
        .expect("query entry")
        .expect("long entry present");
    assert_eq!(long.title, long_title);
}

#[tokio::test]
async fn test_loopback_oauth_rejects_disallowed_api_url_under_public_policy() {
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let result = start_loopback_oauth_with_policy(
        SyncProvider::AniList,
        "cid",
        OAuthEndpoints {
            authorize_url: "https://anilist.co/api/v2/oauth/authorize".to_owned(),
            token_url: "https://anilist.co/api/v2/oauth/token".to_owned(),
            api_url: "http://169.254.169.254/latest/meta-data".to_owned(),
        },
        make_client(),
        secrets,
        UrlPolicy::PublicOnly,
    )
    .await;
    assert!(
        result.is_err(),
        "public policy must reject a disallowed api_url before exposing a session"
    );
}

#[tokio::test]
async fn test_refresh_400_invalid_grant_marks_needs_reauth_and_disconnects_status() {
    for provider in [SyncProvider::Trakt, SyncProvider::AniList] {
        let server = MockServer::start().await;
        let store = LibraryStore::open_in_memory().unwrap();
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
        let token_key = match provider {
            SyncProvider::Trakt => TRAKT_TOKEN_KEY,
            SyncProvider::AniList => ANILIST_TOKEN_KEY,
        };
        secrets.set(token_key, "access-token").unwrap();
        secrets
            .set(&format!("{token_key}_refresh"), "refresh-token")
            .unwrap();
        let token_url = format!("{}/oauth/token", server.uri());
        secrets
            .set(
                &format!("{token_key}_meta"),
                &serde_json::json!({
                    "client_id": "cid",
                    "token_url": token_url,
                    "expires_at": 100,
                    "account_name": "kept_account",
                })
                .to_string(),
            )
            .unwrap();

        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(
                ResponseTemplate::new(400)
                    .set_body_json(serde_json::json!({ "error": "invalid_grant" })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let err = refresh_access_token(
            provider,
            "cid",
            &token_url,
            &make_client(),
            secrets.as_ref(),
        )
        .await
        .expect_err("invalid_grant refresh must fail");
        assert!(
            matches!(&err, LibraryError::HttpStatus { status: 400, .. }),
            "unexpected error for {provider:?}: {err}"
        );

        let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
        let status = statuses
            .iter()
            .find(|s| s.provider == provider)
            .expect("provider status");
        assert!(status.needs_reauth, "invalid_grant must require reauth");
        assert!(!status.connected, "needs_reauth must report disconnected");
        assert_eq!(status.account_name.as_deref(), Some("kept_account"));
        server.verify().await;
    }
}

#[tokio::test]
async fn test_refresh_400_non_terminal_or_malformed_does_not_mark_needs_reauth() {
    let cases = [
        ("invalid_request", r#"{"error":"invalid_request"}"#),
        (
            "unsupported_grant_type",
            r#"{"error":"unsupported_grant_type"}"#,
        ),
        (
            "temporarily_unavailable",
            r#"{"error":"temporarily_unavailable"}"#,
        ),
        ("malformed_json", "not-json"),
        ("missing_error", r#"{"message":"bad request"}"#),
    ];

    for (name, body) in cases {
        let server = MockServer::start().await;
        let store = LibraryStore::open_in_memory().unwrap();
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
        secrets.set(TRAKT_TOKEN_KEY, "access-token").unwrap();
        secrets
            .set(&format!("{TRAKT_TOKEN_KEY}_refresh"), "refresh-token")
            .unwrap();
        let token_url = format!("{}/oauth/token", server.uri());
        secrets
            .set(
                &format!("{TRAKT_TOKEN_KEY}_meta"),
                &serde_json::json!({
                    "client_id": "cid",
                    "token_url": token_url,
                    "expires_at": 4_000_000_000_i64,
                })
                .to_string(),
            )
            .unwrap();

        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(400).set_body_string(body))
            .expect(1)
            .mount(&server)
            .await;

        let err = refresh_access_token(
            SyncProvider::Trakt,
            "cid",
            &token_url,
            &make_client(),
            secrets.as_ref(),
        )
        .await
        .expect_err("400 refresh must still fail");
        assert!(
            matches!(&err, LibraryError::HttpStatus { status: 400, .. }),
            "case {name}: unexpected error: {err}"
        );

        let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
        let status = statuses
            .iter()
            .find(|s| s.provider == SyncProvider::Trakt)
            .unwrap();
        assert!(
            !status.needs_reauth,
            "case {name}: transient/malformed 400 must not require reauth"
        );
        assert!(
            status.connected,
            "case {name}: transient/malformed 400 must keep connected status"
        );
        server.verify().await;
    }
}

#[tokio::test]
async fn test_arc_sync_refresh_400_invalid_grant_marks_needs_reauth() {
    let server = MockServer::start().await;
    let store = LibraryStore::open_in_memory().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(ANILIST_TOKEN_KEY, "expired-access").unwrap();
    secrets
        .set(&format!("{ANILIST_TOKEN_KEY}_refresh"), "revoked-refresh")
        .unwrap();
    secrets
        .set(
            &format!("{ANILIST_TOKEN_KEY}_meta"),
            &serde_json::json!({
                "client_id": "ani-cid",
                "token_url": format!("{}/oauth/token", server.uri()),
                "expires_at": 100,
            })
            .to_string(),
        )
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"refresh_token\":\"revoked-refresh\"",
        ))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(serde_json::json!({ "error": "invalid_grant" })),
        )
        .expect(1)
        .mount(&server)
        .await;

    let res = sync_provider_from_endpoints_with_arc(
        SyncProvider::AniList,
        "ani-cid",
        &format!("{}/graphql", server.uri()),
        &store,
        Arc::clone(&secrets),
        &make_client(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .await;
    assert!(
        matches!(&res, Err(LibraryError::HttpStatus { status: 400, .. })),
        "unexpected sync result: {res:?}"
    );

    let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    let ani = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::AniList)
        .unwrap();
    assert!(ani.needs_reauth);
    assert!(!ani.connected);
    server.verify().await;
}

#[test]
fn test_tv_completion_without_coordinates_does_not_mark_s1e1_or_queue_trakt() {
    let store = LibraryStore::open_in_memory().unwrap();
    store
        .set_scrobble_settings(ScrobbleSettings {
            completion_threshold_pct: 85,
            auto_update_library: true,
            auto_scrobble_anilist: true,
            auto_scrobble_trakt: true,
        })
        .unwrap();

    for (idx, (tmdb_id, title, season, episode)) in [
        (9101u64, "No Coordinates Show", None, None),
        (9102u64, "Missing Episode Show", Some(1), None),
        (9103u64, "Missing Season Show", None, Some(1)),
    ]
    .into_iter()
    .enumerate()
    {
        let watched_at = 1_700_200_000 + idx as i64;
        let completion = |season, episode, watched_at| WatchCompletionInput {
            media_kind: MediaKind::Tv,
            tmdb_id,
            season,
            episode,
            title: Some(title.to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: Some(format!("tt{tmdb_id}")),
            anilist_id: None,
            is_anime: false,
            total_episodes: Some(10),
            runtime_mins: Some(30),
            watched_at,
        };

        let coordless = store
            .record_watch_completion(completion(season, episode, watched_at))
            .unwrap();
        assert!(
            !coordless.already_completed,
            "coordinate-less TV completion should be recorded"
        );
        let entry = coordless.library_entry.expect("entry created");
        assert_eq!(entry.episodes_watched, 0);
        assert_eq!(entry.status, LibraryStatus::Watching);
        assert!(
            !coordless.queued_providers.contains(&SyncProvider::Trakt),
            "coordinate-less TV completion must not queue a permanently-droppable Trakt item"
        );
        assert!(store
            .list_pending_scrobbles(Some(SyncProvider::Trakt))
            .unwrap()
            .is_empty());

        // The synthetic placeholder must not occupy the real S1E1 completion key.
        let real_ep = store
            .record_watch_completion(completion(Some(1), Some(1), watched_at + 60))
            .unwrap();
        assert!(
            !real_ep.already_completed,
            "real S1E1 completion must still record after a coordinate-less event"
        );
        let real_entry = real_ep.library_entry.expect("real episode entry");
        assert_eq!(real_entry.episodes_watched, 1);
        assert_eq!(real_entry.status, LibraryStatus::Watching);
        assert_eq!(real_ep.queued_providers, vec![SyncProvider::Trakt]);
        let pending = store
            .list_pending_scrobbles(Some(SyncProvider::Trakt))
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].dedup_key, format!("tv:tmdb:{tmdb_id}:s1e1"));
        assert_eq!(pending[0].season, Some(1));
        assert_eq!(pending[0].episode, Some(1));
        store.delete_scrobble(&pending[0].id).unwrap();

        // Repeating the real episode still deduplicates normally.
        let real_dup = store
            .record_watch_completion(completion(Some(1), Some(1), watched_at + 120))
            .unwrap();
        assert!(real_dup.already_completed);
    }
}

#[test]
fn test_tv_coordinate_less_completion_preserves_existing_progress() {
    let store = LibraryStore::open_in_memory().unwrap();
    store
        .set_scrobble_settings(ScrobbleSettings {
            completion_threshold_pct: 85,
            auto_update_library: true,
            auto_scrobble_anilist: false,
            auto_scrobble_trakt: true,
        })
        .unwrap();

    let initial = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(9201),
            external_id: Some("tt9201".to_owned()),
            title: "Progress Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: Some(8),
            episodes_watched: 4,
            total_episodes: Some(12),
            runtime_mins: Some(30),
            genres: Vec::new(),
            next_air_date: None,
            notes: None,
            source: None,
        })
        .unwrap();
    assert_eq!(initial.episodes_watched, 4);

    let coordless = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Tv,
            tmdb_id: 9201,
            season: None,
            episode: None,
            title: Some("Progress Show".to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: Some("tt9201".to_owned()),
            anilist_id: None,
            is_anime: false,
            total_episodes: Some(12),
            runtime_mins: Some(30),
            watched_at: 1_700_300_000,
        })
        .unwrap();
    assert!(!coordless.already_completed);
    let entry = coordless.library_entry.expect("existing entry updated");
    assert_eq!(entry.episodes_watched, 4);
    assert_eq!(entry.status, LibraryStatus::Watching);
    assert!(coordless.queued_providers.is_empty());
    assert!(store
        .list_pending_scrobbles(Some(SyncProvider::Trakt))
        .unwrap()
        .is_empty());
}

fn anilist_scrobble_test_store() -> LibraryStore {
    let store = LibraryStore::open_in_memory().unwrap();
    store
        .set_scrobble_settings(ScrobbleSettings {
            completion_threshold_pct: 85,
            auto_update_library: true,
            auto_scrobble_anilist: true,
            auto_scrobble_trakt: false,
        })
        .unwrap();
    store
}

fn anilist_scrobble_test_secrets() -> Arc<dyn SecretStore> {
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(ANILIST_TOKEN_KEY, "ani-access").unwrap();
    secrets
}

fn movie_manual_request(title: &str) -> UpsertLibraryEntryRequest {
    UpsertLibraryEntryRequest {
        id: None,
        media_kind: MediaKind::Movie,
        tmdb_id: None,
        external_id: None,
        title: title.to_owned(),
        poster_path: None,
        backdrop_path: None,
        status: LibraryStatus::Watching,
        rating: None,
        episodes_watched: 0,
        total_episodes: None,
        runtime_mins: None,
        genres: Vec::new(),
        next_air_date: None,
        notes: None,
        source: Some("manual".to_owned()),
    }
}

#[tokio::test]
async fn test_trakt_sync_requests_extended_progress_and_preserves_completed_status() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/movies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/sync/watched/shows"))
        .and(query_param("extended", "progress"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "show": {
                    "title": "Fully Watched",
                    "ids": { "tmdb": 401 },
                    "aired_episodes": 4
                }
            }
        ])))
        .expect(1)
        .mount(&server)
        .await;

    let store = LibraryStore::open_in_memory().unwrap();
    let existing = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(401),
            external_id: None,
            title: "Fully Watched".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: Some(9),
            episodes_watched: 4,
            total_episodes: Some(4),
            runtime_mins: Some(45),
            genres: vec!["Drama".to_owned()],
            next_air_date: None,
            notes: Some("keep".to_owned()),
            source: Some("manual".to_owned()),
        })
        .unwrap();

    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    secrets.set(TRAKT_TOKEN_KEY, "trakt-tok").unwrap();

    sync_provider_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();

    let after = store
        .get_entry(&existing.id)
        .unwrap()
        .expect("existing entry kept");
    assert_eq!(after.status, LibraryStatus::Completed);
    assert_eq!(after.episodes_watched, 4);
    assert_eq!(after.rating, Some(9));
    assert_eq!(after.notes.as_deref(), Some("keep"));
    server.verify().await;
}

#[tokio::test]
async fn test_trakt_rating_clear_posts_ratings_remove() {
    let server = MockServer::start().await;
    let store = trakt_scrobble_test_store();
    let secrets = trakt_scrobble_test_secrets(&server.uri());

    let mut rated_req = trakt_tv_entry_request(11);
    rated_req.rating = Some(9);
    let rated = store.upsert_entry(rated_req).unwrap();
    assert_eq!(
        store.enqueue_library_entry_scrobbles(None, &rated).unwrap(),
        vec![SyncProvider::Trakt]
    );
    let mut cleared_req = UpsertLibraryEntryRequest::from_entry(&rated);
    cleared_req.rating = None;
    let cleared = store.upsert_entry(cleared_req).unwrap();
    assert_eq!(cleared.rating, None);

    let queued = store
        .enqueue_library_entry_scrobbles(Some(&rated), &cleared)
        .unwrap();
    assert_eq!(queued, vec![SyncProvider::Trakt]);
    let pending = store
        .list_pending_scrobbles(Some(SyncProvider::Trakt))
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].sync_kind, ScrobbleSyncKind::Rating);
    assert_eq!(pending[0].rating, None);

    Mock::given(method("POST"))
        .and(path("/sync/ratings/remove"))
        .and(header("authorization", "Bearer trakt-access"))
        .and(body_partial_json(serde_json::json!({
            "shows": [{ "ids": { "tmdb": 1399 } }]
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "deleted": { "shows": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/ratings"))
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .respond_with(ResponseTemplate::new(201))
        .expect(0)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 1);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    let requests = server.received_requests().await.unwrap_or_default();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/sync/ratings/remove");
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_rating_clear_sends_zero_score() {
    let server = MockServer::start().await;
    let store = anilist_scrobble_test_store();
    let secrets = anilist_scrobble_test_secrets();

    let rated = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(209867),
            external_id: Some("anilist:154587".to_owned()),
            title: "Frieren".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: Some(9),
            episodes_watched: 5,
            total_episodes: Some(28),
            runtime_mins: Some(24),
            genres: vec!["Animation".to_owned()],
            next_air_date: None,
            notes: None,
            source: Some("anilist".to_owned()),
        })
        .unwrap();
    assert_eq!(
        store.enqueue_library_entry_scrobbles(None, &rated).unwrap(),
        vec![SyncProvider::AniList]
    );
    let mut cleared_req = UpsertLibraryEntryRequest::from_entry(&rated);
    cleared_req.rating = None;
    let cleared = store.upsert_entry(cleared_req).unwrap();
    assert_eq!(cleared.rating, None);

    let queued = store
        .enqueue_library_entry_scrobbles(Some(&rated), &cleared)
        .unwrap();
    assert_eq!(queued, vec![SyncProvider::AniList]);
    let pending = store
        .list_pending_scrobbles(Some(SyncProvider::AniList))
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].sync_kind, ScrobbleSyncKind::Rating);
    assert_eq!(pending[0].rating, None);

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("\"mediaId\":154587"))
        .and(body_string_contains("\"score\":0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "SaveMediaListEntry": { "id": 154587 } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::AniList,
        "ani-cid",
        &format!("{}/graphql", server.uri()),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 1);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    server.verify().await;
}

#[test]
fn test_manual_ascii_slug_collisions_keep_distinct_entries() {
    let store = LibraryStore::open_in_memory().unwrap();
    let first = store
        .upsert_entry(movie_manual_request("Spider Man"))
        .unwrap();
    let second = store
        .upsert_entry(movie_manual_request("Spider-Man"))
        .unwrap();

    assert_eq!(first.id, manual_canonical_id("movie", "Spider Man"));
    assert_eq!(second.id, manual_canonical_id("movie", "Spider-Man"));
    assert_ne!(first.id, second.id);
    let entries = store.list_entries(None).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        store.get_entry(&first.id).unwrap().unwrap().title,
        "Spider Man"
    );
    assert_eq!(
        store.get_entry(&second.id).unwrap().unwrap().title,
        "Spider-Man"
    );
}

#[test]
fn test_v4_manual_slug_ids_migrate_to_hashed_ids() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("v4_slug_collision.db");
    let store = LibraryStore::open(&db_path).unwrap();
    let entry = store
        .upsert_entry(movie_manual_request("Spider-Man"))
        .unwrap();
    let col = store.create_collection("Favorites", None).unwrap();
    store.add_to_collection(&col.id, &entry.id).unwrap();
    drop(store);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         DELETE FROM schema_migrations WHERE version = 5;
         PRAGMA user_version = 4;",
    )
    .unwrap();
    conn.execute(
        "UPDATE library_entries SET id = 'custom:movie:spider-man' WHERE id = ?1",
        rusqlite::params![&entry.id],
    )
    .unwrap();
    conn.execute(
        "UPDATE collection_items SET entry_id = 'custom:movie:spider-man' WHERE entry_id = ?1",
        rusqlite::params![&entry.id],
    )
    .unwrap();
    drop(conn);

    let migrated = LibraryStore::open(&db_path).unwrap();
    assert_eq!(migrated.schema_version().unwrap(), 5);
    let expected_id = manual_canonical_id("movie", "Spider-Man");
    assert!(migrated
        .get_entry("custom:movie:spider-man")
        .unwrap()
        .is_none());
    let migrated_entry = migrated
        .get_entry(&expected_id)
        .unwrap()
        .expect("migrated hashed id");
    assert_eq!(migrated_entry.title, "Spider-Man");
    let cols = migrated.list_collections().unwrap();
    assert_eq!(cols[0].entry_ids, vec![expected_id]);
}

#[tokio::test]
async fn test_anilist_s2_completion_uses_cumulative_progress_with_stored_id() {
    let server = MockServer::start().await;
    let store = anilist_scrobble_test_store();
    let secrets = anilist_scrobble_test_secrets();

    let existing = store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(209867),
            external_id: Some("anilist:154587".to_owned()),
            title: "Frieren".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: None,
            episodes_watched: 12,
            total_episodes: Some(28),
            runtime_mins: Some(24),
            genres: vec!["Animation".to_owned()],
            next_air_date: None,
            notes: None,
            source: Some("anilist".to_owned()),
        })
        .unwrap();
    assert_eq!(existing.episodes_watched, 12);

    let completion = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Tv,
            tmdb_id: 209867,
            season: Some(2),
            episode: Some(1),
            title: Some("Frieren".to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: None,
            anilist_id: None,
            is_anime: true,
            total_episodes: Some(28),
            runtime_mins: Some(24),
            watched_at: 1_700_400_000,
        })
        .unwrap();
    assert_eq!(completion.queued_providers, vec![SyncProvider::AniList]);
    let entry = completion.library_entry.expect("entry updated");
    assert_eq!(entry.episodes_watched, 13);

    let pending = store
        .list_pending_scrobbles(Some(SyncProvider::AniList))
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].anilist_id, Some(154587));
    assert_eq!(pending[0].season, None);
    assert_eq!(pending[0].episode, Some(1));
    assert_eq!(pending[0].episodes_watched, 13);

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("\"mediaId\":154587"))
        .and(body_string_contains("\"progress\":13"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "SaveMediaListEntry": { "id": 154587 } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::AniList,
        "ani-cid",
        &format!("{}/graphql", server.uri()),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 1);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    server.verify().await;
}

#[tokio::test]
async fn test_anilist_s2_explicit_season_id_uses_episode_progress() {
    let server = MockServer::start().await;
    let store = anilist_scrobble_test_store();
    let secrets = anilist_scrobble_test_secrets();

    let completion = store
        .record_watch_completion(WatchCompletionInput {
            media_kind: MediaKind::Tv,
            tmdb_id: 209868,
            season: Some(2),
            episode: Some(1),
            title: Some("Explicit S2 Anime".to_owned()),
            poster_path: None,
            backdrop_path: None,
            imdb_id: None,
            anilist_id: Some(999),
            is_anime: true,
            total_episodes: Some(24),
            runtime_mins: Some(24),
            watched_at: 1_700_500_000,
        })
        .unwrap();
    assert_eq!(completion.queued_providers, vec![SyncProvider::AniList]);

    let pending = store
        .list_pending_scrobbles(Some(SyncProvider::AniList))
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].anilist_id, Some(999));
    assert_eq!(pending[0].season, Some(2));
    assert_eq!(pending[0].episode, Some(1));

    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("\"mediaId\":999"))
        .and(body_string_contains("\"progress\":1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "SaveMediaListEntry": { "id": 999 } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::AniList,
        "ani-cid",
        &format!("{}/graphql", server.uri()),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 1);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    server.verify().await;
}

#[test]
fn test_preserve_existing_progress_keeps_existing_rating_and_genres() {
    let store = LibraryStore::open_in_memory().unwrap();
    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: None,
            external_id: Some("tt5550001".to_owned()),
            title: "Preserved Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: Some(9),
            episodes_watched: 10,
            total_episodes: Some(24),
            runtime_mins: Some(30),
            genres: vec!["Anime".to_owned()],
            next_air_date: None,
            notes: Some("local note".to_owned()),
            source: Some("manual".to_owned()),
        })
        .unwrap();

    let csv = "Const,Your Rating,Date Rated,Title,Title Type,Runtime (mins),Genres\n\
        tt5550001,8,2024-02-01,Preserved Show,tvSeries,45,Drama\n";
    let summary = import_into_store(&store, ImportFormat::ImdbCsv, csv).unwrap();
    assert_eq!(summary.imported, 0);
    assert_eq!(summary.updated, 1);

    let got = store.get_entry("ext:tv:tt5550001").unwrap().unwrap();
    assert_eq!(got.status, LibraryStatus::Watching);
    assert_eq!(got.episodes_watched, 10);
    assert_eq!(got.rating, Some(9));
    assert_eq!(got.genres, vec!["Anime".to_owned()]);
    assert_eq!(got.notes.as_deref(), Some("local note"));
}

#[tokio::test]
async fn test_anilist_sync_missing_media_list_collection_returns_error() {
    let server = MockServer::start().await;
    for (index, (path_str, body)) in [
        ("/graphql-missing-data", serde_json::json!({ "data": {} })),
        (
            "/graphql-null-collection",
            serde_json::json!({ "data": { "MediaListCollection": null } }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let endpoint = format!("{}{}", server.uri(), path_str);
        Mock::given(method("POST"))
            .and(path(path_str))
            .and(body_string_contains("Viewer"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": { "Viewer": { "id": 9001 + index as u64, "name": "Acct" } }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(path_str))
            .and(body_string_contains("MediaListCollection"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;

        let store = LibraryStore::open_in_memory().unwrap();
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
        secrets.set(ANILIST_TOKEN_KEY, "ani-access").unwrap();

        let res = sync_provider_from_endpoints(
            SyncProvider::AniList,
            "ani-cid",
            &endpoint,
            &store,
            secrets.as_ref(),
            &make_client(),
        )
        .await;
        assert!(
            matches!(res, Err(LibraryError::OAuth(_))),
            "expected OAuth error for {path_str}, got {res:?}"
        );
        let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
        let ani = statuses
            .iter()
            .find(|s| s.provider == SyncProvider::AniList)
            .unwrap();
        assert_eq!(ani.last_synced_at, None);
        assert_eq!(ani.last_summary, None);
    }
}

#[tokio::test]
async fn test_trakt_tv_status_only_change_queues_nothing() {
    let server = MockServer::start().await;
    let store = trakt_scrobble_test_store();
    let secrets = trakt_scrobble_test_secrets(&server.uri());

    let initial = store.upsert_entry(trakt_tv_entry_request(11)).unwrap();
    assert_eq!(initial.rating, None);
    assert!(store
        .enqueue_library_entry_scrobbles(None, &initial)
        .unwrap()
        .is_empty());
    let mut completed_req = UpsertLibraryEntryRequest::from_entry(&initial);
    completed_req.status = LibraryStatus::Completed;
    let completed = store.upsert_entry(completed_req).unwrap();
    let queued = store
        .enqueue_library_entry_scrobbles(Some(&initial), &completed)
        .unwrap();
    assert!(queued.is_empty());
    assert_eq!(
        store.count_pending_scrobbles(SyncProvider::Trakt).unwrap(),
        0
    );

    let flush = flush_scrobble_queue_from_endpoints(
        SyncProvider::Trakt,
        "trakt-cid",
        &server.uri(),
        &store,
        secrets.as_ref(),
        &make_client(),
    )
    .await
    .unwrap();
    assert_eq!(flush.pushed, 0);
    assert_eq!(flush.failed, 0);
    assert_eq!(flush.remaining, 0);
    assert!(server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty());

    // A rated TV entry whose status changes without a rating change must not re-post ratings.
    let store2 = trakt_scrobble_test_store();
    let mut rated_req = trakt_tv_entry_request(11);
    rated_req.rating = Some(8);
    let rated = store2.upsert_entry(rated_req).unwrap();
    let mut rated_completed_req = UpsertLibraryEntryRequest::from_entry(&rated);
    rated_completed_req.status = LibraryStatus::Completed;
    let rated_completed = store2.upsert_entry(rated_completed_req).unwrap();
    assert!(store2
        .enqueue_library_entry_scrobbles(Some(&rated), &rated_completed)
        .unwrap()
        .is_empty());
    assert_eq!(
        store2.count_pending_scrobbles(SyncProvider::Trakt).unwrap(),
        0
    );
    server.verify().await;
}

#[test]
fn test_airing_calendar_excludes_completed_entries_with_stale_date() {
    let store = LibraryStore::open_in_memory().unwrap();
    store
        .upsert_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(4242),
            external_id: None,
            title: "Finished With Stale Date".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: Some(9),
            episodes_watched: 10,
            total_episodes: Some(10),
            runtime_mins: Some(30),
            genres: Vec::new(),
            next_air_date: Some("2026-12-08".to_owned()),
            notes: None,
            source: None,
        })
        .unwrap();
    let entries = store.list_entries(None).unwrap();
    let calendar = build_airing_calendar(&entries, Some("2026-12-07"), Some("2026-12-09"));
    assert!(calendar.is_empty());
}
