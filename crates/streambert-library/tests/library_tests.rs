use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};
use streambert_core::discover::MediaKind;
use streambert_core::secrets::{MemorySecretStore, SecretStore, ANILIST_TOKEN_KEY, TRAKT_TOKEN_KEY};
use streambert_library::error::LibraryError;
use streambert_library::importers::import_into_store;
use streambert_library::oauth::{
    disconnect_provider, generate_pkce_pair, get_sync_statuses, start_loopback_oauth,
    sync_provider_from_endpoints, OAuthEndpoints,
};
use streambert_library::stats::{build_airing_calendar, compute_library_stats};
use streambert_library::store::LibraryStore;
use streambert_library::types::{
    ImportFormat, LibraryStatus, SyncProvider, UpsertLibraryEntryRequest,
};
use tempfile::tempdir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn make_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("client")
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
    let sum_imdb2 = import_into_store(&store, ImportFormat::ImdbCsv, imdb_csv).expect("imdb reimport");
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

    let inception = entries.iter().find(|e| e.external_id.as_deref() == Some("tt1375666")).unwrap();
    assert_eq!(inception.title, "Inception, The \"Dream\" Cut");
    assert_eq!(inception.rating, Some(9));

    let portrait = entries.iter().find(|e| e.title.starts_with("Portrait")).unwrap();
    assert_eq!(portrait.rating, Some(9)); // 4.5 * 2 = 9

    let frieren = entries.iter().find(|e| e.external_id.as_deref() == Some("mal:52991")).unwrap();
    assert_eq!(frieren.title, "Frieren: Beyond Journey's End & More");
    assert_eq!(frieren.status, LibraryStatus::Watching);
    assert_eq!(frieren.episodes_watched, 20);

    let steins = entries.iter().find(|e| e.external_id.as_deref() == Some("mal:9253")).unwrap();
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

    assert!(started.result.authorize_url.contains("code_challenge_method=S256"));
    assert!(started.result.authorize_url.contains("client_id=client-id-abc"));

    // CSRF protection: wrong state returns 400 and does NOT store token.
    let bad_resp = http
        .get(format!("{}?code=auth123&state=wrong-state", started.result.redirect_uri))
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

    started.completion.await.expect("completion join").expect("oauth ok");

    let stored = secrets.get(ANILIST_TOKEN_KEY).unwrap().expect("token saved");
    assert_eq!(stored.expose(), "secret-access-token-123");
    // Debug redaction invariant.
    assert!(!format!("{stored:?}").contains("secret-access-token-123"));

    let store = LibraryStore::open_in_memory().unwrap();
    let statuses = get_sync_statuses(&store, secrets.as_ref()).unwrap();
    assert!(statuses.iter().find(|s| s.provider == SyncProvider::AniList).unwrap().connected);

    disconnect_provider(SyncProvider::AniList, &store, secrets.as_ref()).unwrap();
    assert!(secrets.get(ANILIST_TOKEN_KEY).unwrap().is_none());
}

#[tokio::test]
async fn test_sync_provider_anilist_and_trakt_via_wiremock() {
    let server = MockServer::start().await;

    // AniList GraphQL mock
    Mock::given(method("POST"))
        .and(path("/graphql"))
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
    assert!(entries.iter().any(|e| e.tmdb_id == Some(693134) && e.status == LibraryStatus::Completed));
    assert!(entries.iter().any(|e| e.external_id.as_deref() == Some("anilist:154587") && e.episodes_watched == 14));
}
