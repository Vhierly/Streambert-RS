use std::sync::Arc;

use serde_json::json;
use streambert_core::discover::{DiscoverMode, DiscoverSort, ExploreFilters, MediaKind, SearchTab};
use streambert_core::doh::{DohProvider, DohSettings};
use streambert_core::error::CoreError;
use streambert_core::privacy::PrivacyFilterSettings;
use streambert_core::secrets::{MemorySecretStore, SecretStorageBackend};
use streambert_core::storage::Storage;
use streambert_desktop_lib::state::{AppState, AutoBackupSettings};
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn test_bootstrap_and_token_lifecycle_never_exposes_secret() {
    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        secrets,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    let initial = state.bootstrap().unwrap();
    assert!(!initial.has_tmdb_token);
    assert_eq!(initial.tmdb_language, "en-US");
    assert_eq!(initial.doh, DohSettings::default());
    assert_eq!(initial.app_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(initial.secret_storage_backend, SecretStorageBackend::Memory);

    let empty_err = state.set_tmdb_token("   ").unwrap_err();
    assert!(matches!(empty_err, CoreError::InvalidConfig(_)));

    let secret_value = "my-secret-tmdb-v4";
    let updated = state.set_tmdb_token(secret_value).unwrap();
    assert!(updated.has_tmdb_token);

    let state_dbg = format!("{state:?}");
    let status_dbg = format!("{updated:?}");
    let status_json = serde_json::to_string(&updated).unwrap();
    assert!(!state_dbg.contains(secret_value));
    assert!(!status_dbg.contains(secret_value));
    assert!(!status_json.contains(secret_value));

    let lang = state.set_tmdb_language("ja-JP").unwrap();
    assert_eq!(lang, "ja-JP");
    assert_eq!(state.bootstrap().unwrap().tmdb_language, "ja-JP");
    assert!(matches!(
        state.set_tmdb_language("  "),
        Err(CoreError::InvalidConfig(_))
    ));

    let cleared = state.clear_tmdb_token().unwrap();
    assert!(!cleared.has_tmdb_token);

    let trending_err = state.fetch_home_trending().await.unwrap_err();
    assert!(matches!(trending_err, CoreError::Unauthorized(401)));
}

#[tokio::test]
async fn test_doh_settings_rebuilds_clients_and_rejects_invalid_url() {
    let probe_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/cdn-cgi/trace"))
        .respond_with(ResponseTemplate::new(200).set_body_string("fl=test\n"))
        .expect(1)
        .mount(&probe_server)
        .await;

    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/trending/all/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 1, "media_type": "movie", "backdrop_path": "/b.jpg" }]
        })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trending/movie/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": [] })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trending/tv/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": [] })))
        .mount(&tmdb_server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        secrets,
        tmdb_server.uri(),
        "http://127.0.0.1:9",
        format!("{}/cdn-cgi/trace", probe_server.uri()),
    )
    .unwrap();
    state.set_tmdb_token("valid-token").unwrap();

    let invalid = DohSettings {
        enabled: true,
        provider: DohProvider::Custom,
        custom_url: "http://bad.example".to_owned(),
    };
    let err = state.set_doh_settings(invalid).unwrap_err();
    assert!(matches!(err, CoreError::InvalidConfig(_)));
    assert_eq!(state.get_doh_settings().unwrap(), DohSettings::default());

    let valid = DohSettings {
        enabled: true,
        provider: DohProvider::Quad9,
        custom_url: String::new(),
    };
    let applied = state.set_doh_settings(valid.clone()).unwrap();
    assert!(applied.ok);
    assert_eq!(
        applied.active_server.as_deref(),
        Some("https://9.9.9.9:5053/dns-query")
    );
    assert_eq!(applied.settings, valid);
    assert_eq!(state.get_doh_settings().unwrap(), valid);

    let probe = state.test_doh_connection().await;
    assert!(probe.ok, "probe failed: {:?}", probe.error);
    assert_eq!(
        probe.active_server.as_deref(),
        Some("https://9.9.9.9:5053/dns-query")
    );

    let home = state.fetch_home_trending().await.unwrap();
    assert_eq!(home.trending_all.len(), 1);
}

#[tokio::test]
async fn test_home_discover_search_and_anime_detail_via_wiremock() {
    let tmdb_server = MockServer::start().await;
    let anilist_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/trending/all/day"))
        .and(header("authorization", "Bearer tmdb-tok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "id": 10, "media_type": "movie", "title": "No Backdrop" },
                { "id": 11, "media_type": "tv", "name": "Hero Show", "backdrop_path": "/hero.jpg" }
            ]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/trending/movie/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 20, "title": "Movie One", "backdrop_path": "/m1.jpg" }]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/trending/tv/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 30, "name": "TV One", "backdrop_path": "/t1.jpg" }]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/discover/tv"))
        .and(query_param("with_origin_country", "JP"))
        .and(query_param("with_genres", "16"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "page": 1,
            "total_pages": 3,
            "results": [{ "id": 1429, "name": "Attack on Titan", "genre_ids": [16, 10759] }]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search/multi"))
        .and(query_param("query", "titan"))
        .and(query_param("page", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "page": 1,
            "total_pages": 2,
            "results": [
                {
                    "id": 1429,
                    "media_type": "tv",
                    "name": "Attack on Titan",
                    "genre_ids": [16, 10759],
                    "original_language": "ja",
                    "origin_country": ["JP"],
                    "poster_path": "/aot.jpg"
                },
                {
                    "id": 555,
                    "media_type": "movie",
                    "title": "Remember the Titans",
                    "genre_ids": [18],
                    "original_language": "en",
                    "origin_country": ["US"]
                },
                {
                    "id": 777,
                    "media_type": "person",
                    "name": "Titan Actor"
                }
            ]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/tv/1429"))
        .and(query_param(
            "append_to_response",
            "credits,recommendations,videos,episode_groups,external_ids",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1429,
            "name": "Attack on Titan",
            "genres": [{ "id": 16, "name": "Animation" }, { "id": 10759, "name": "Action & Adventure" }],
            "original_language": "ja",
            "origin_country": ["JP"],
            "seasons": [{ "season_number": 1, "episode_count": 25 }]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 16498,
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
                            }
                        ]
                    }
                }
            }
        })))
        .mount(&anilist_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/tv/1429/season/1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 3624,
            "season_number": 1,
            "episodes": [{ "episode_number": 1, "name": "To You, in 2000 Years" }]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/person/99"))
        .and(query_param("append_to_response", "combined_credits"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 99,
            "name": "Yuki Kaji",
            "combined_credits": { "cast": [{ "id": 1429, "name": "Attack on Titan" }] }
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/movie/555"))
        .and(query_param(
            "append_to_response",
            "credits,recommendations,videos,external_ids",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 555,
            "title": "Remember the Titans",
            "genres": [{ "id": 18, "name": "Drama" }],
            "original_language": "en",
            "production_countries": [{ "iso_3166_1": "US" }]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/tv/2000"))
        .and(query_param(
            "append_to_response",
            "credits,recommendations,videos,episode_groups,external_ids",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2000,
            "name": "Fallback Anime Show",
            "genres": [{ "id": 16, "name": "Animation" }],
            "original_language": "ja",
            "origin_country": ["JP"]
        })))
        .mount(&tmdb_server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        secrets,
        tmdb_server.uri(),
        anilist_server.uri(),
        "http://127.0.0.1:9",
    )
    .unwrap();
    state.set_tmdb_token("tmdb-tok").unwrap();

    let home = state.fetch_home_trending().await.unwrap();
    assert_eq!(home.hero.as_ref().unwrap()["id"], 11);
    assert_eq!(home.trending_all.len(), 2);
    assert_eq!(home.trending_movies.len(), 1);
    assert_eq!(home.trending_tv.len(), 1);

    let filters = ExploreFilters {
        mode: DiscoverMode::AnimeTv,
        sort_by: DiscoverSort::PopularityDesc,
        ..Default::default()
    };
    let discover = state
        .discover_catalog(&filters, 1, "US", "2026-12-06")
        .await
        .unwrap();
    assert_eq!(discover.media_kind, MediaKind::Tv);
    assert_eq!(discover.page, 1);
    assert_eq!(discover.total_pages, 3);
    assert_eq!(discover.results[0]["id"], 1429);

    let empty_search = state.smart_search("   ", 1, SearchTab::All).await.unwrap();
    assert!(empty_search.results.is_empty());

    let anime_search = state
        .smart_search("titan", 1, SearchTab::Anime)
        .await
        .unwrap();
    assert_eq!(anime_search.results.len(), 1);
    assert_eq!(anime_search.results[0]["id"], 1429);
    assert_eq!(anime_search.results[0]["poster_path"], "/aot.jpg");

    let person_search = state
        .smart_search("titan", 1, SearchTab::Person)
        .await
        .unwrap();
    assert_eq!(person_search.results.len(), 1);
    assert_eq!(person_search.results[0]["id"], 777);

    let movie_detail = state
        .fetch_media_detail(MediaKind::Movie, 555, 1_700_000_000)
        .await
        .unwrap();
    assert_eq!(movie_detail["is_anime"], false);
    assert!(movie_detail.get("anilist_seasons").is_none());

    let detail = state
        .fetch_media_detail(MediaKind::Tv, 1429, 1_700_000_000)
        .await
        .unwrap();
    assert_eq!(detail["is_anime"], true);
    let seasons = detail["anilist_seasons"].as_array().unwrap();
    assert_eq!(seasons.len(), 2);
    assert_eq!(seasons[0]["season_num"], 1);
    assert_eq!(seasons[0]["title"], "Attack on Titan");
    assert_eq!(seasons[1]["season_num"], 2);
    assert_eq!(seasons[1]["episodes"], 12);

    // Graceful AniList failure: reset AniList mocks to 500 and confirm TMDB detail still succeeds.
    anilist_server.reset().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&anilist_server)
        .await;
    let fallback_detail = state
        .fetch_media_detail(MediaKind::Tv, 2000, 1_700_000_000)
        .await
        .unwrap();
    assert_eq!(fallback_detail["is_anime"], true);
    assert!(fallback_detail.get("anilist_seasons").is_none());

    let season = state.fetch_tv_season(1429, 1).await.unwrap();
    assert_eq!(season["season_number"], 1);
    assert_eq!(season["episodes"][0]["episode_number"], 1);

    let person = state.fetch_person_credits(99).await.unwrap();
    assert_eq!(person["name"], "Yuki Kaji");
}

#[tokio::test]
async fn test_media_player_state_addons_local_server_and_progress() {
    let addon_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "org.streambert.testaddon",
            "name": "Test Direct Addon",
            "version": "1.0.0",
            "resources": ["stream"],
            "types": ["movie", "series"]
        })))
        .mount(&addon_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/stream/movie/tt15239678.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "streams": [
                {
                    "name": "Direct",
                    "title": "Dune Part Two 1080p",
                    "url": "https://cdn.example.invalid/dune.m3u8"
                }
            ]
        })))
        .mount(&addon_server)
        .await;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::default()),
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
    )
    .unwrap();

    let addons = state.add_stremio_addon(&addon_server.uri()).await.unwrap();
    assert_eq!(addons.len(), 1);
    assert_eq!(state.list_stremio_addons().unwrap().len(), 1);

    let streams = state
        .fetch_stremio_streams(MediaKind::Movie, "tt15239678", None, None)
        .await
        .unwrap();
    assert_eq!(streams.len(), 1);
    assert!(streams[0].is_hls);

    let ping = state
        .ping_stremio_addon("org.streambert.testaddon")
        .await
        .unwrap();
    assert!(ping.ok);

    let vtt = state.convert_subtitle_text("1\n00:00:01,000 --> 00:00:02,000\nLine\n");
    assert!(vtt.contains("00:00:01.000 --> 00:00:02.000"));

    let dir = tempfile::tempdir().unwrap();
    let sample_mp4 = dir.path().join("clip.mp4");
    std::fs::write(&sample_mp4, b"0123456789").unwrap();
    let reg = state
        .register_local_media(&sample_mp4.to_string_lossy())
        .await
        .unwrap();
    let resp = reqwest::get(&reg.url).await.unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(resp.text().await.unwrap(), "0123456789");

    state
        .save_watch_progress(
            MediaKind::Movie,
            693134,
            None,
            None,
            315.0,
            9960.0,
            Some("Dune: Part Two".to_owned()),
            Some("/dune.jpg".to_owned()),
            Some("/dune-bg.jpg".to_owned()),
            None,
        )
        .unwrap();
    let loaded = state
        .get_watch_progress(MediaKind::Movie, 693134, None, None)
        .unwrap()
        .unwrap();
    assert!((loaded.position_secs - 315.0).abs() < 0.01);
    assert_eq!(state.list_watch_progress().unwrap().len(), 1);
    assert!(state
        .remove_watch_progress("movie:693134")
        .unwrap()
        .is_empty());

    assert!(
        !state
            .toggle_stremio_addon("org.streambert.testaddon", false)
            .unwrap()[0]
            .enabled
    );
    assert!(state
        .remove_stremio_addon("org.streambert.testaddon")
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn app_state_manages_offline_downloads_and_settings() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/offline_clip.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"OFFLINE_VIDEO_BYTES".to_vec()))
        .mount(&server)
        .await;

    let dl_root = tempfile::tempdir().unwrap();
    let dl_dir = dl_root.path().join("downloads");
    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::default()),
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
    )
    .unwrap();

    let updated_settings = state
        .update_download_settings(streambert_downloads::DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 9,
            disk_quota_mb: 50,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .unwrap();
    assert_eq!(updated_settings.max_concurrent, 4);

    let snap = state.get_downloads_snapshot().unwrap();
    assert_eq!(snap.settings.max_concurrent, 4);
    assert_eq!(snap.disk_quota_bytes, Some(50 * 1024 * 1024));

    let queued = state
        .enqueue_download(streambert_downloads::EnqueueDownloadRequest {
            title: "Offline Clip".to_owned(),
            url: format!("{}/offline_clip.mp4", server.uri()),
            referer: None,
            filename: Some("clip.mp4".to_owned()),
            media_kind: Some(MediaKind::Movie),
            tmdb_id: Some(123),
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .unwrap();

    let final_path = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let snapshot = state.get_downloads_snapshot().unwrap();
            if let Some(job) = snapshot.jobs.into_iter().find(|j| j.id == queued.id) {
                if job.status == streambert_downloads::DownloadStatus::Completed {
                    break job.output_path;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("download job did not complete before timeout");
    assert_eq!(std::fs::read(&final_path).unwrap(), b"OFFLINE_VIDEO_BYTES");
}

#[tokio::test]
async fn app_state_manages_library_collections_import_and_sync() {
    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::default()),
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
    )
    .unwrap();

    let entry = state
        .upsert_library_entry(streambert_library::UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(209867),
            external_id: None,
            title: "Frieren: Beyond Journey's End".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: streambert_library::LibraryStatus::Watching,
            rating: Some(10),
            episodes_watched: 8,
            total_episodes: Some(28),
            runtime_mins: Some(24),
            genres: vec!["Animation".to_owned(), "Adventure".to_owned()],
            next_air_date: Some("2026-12-10".to_owned()),
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();

    assert_eq!(state.list_library_entries(None).unwrap().len(), 1);

    let col = state
        .create_custom_collection("Must Watch", Some("Top picks"))
        .unwrap();
    state.add_entry_to_collection(&col.id, &entry.id).unwrap();
    assert_eq!(
        state.list_custom_collections().unwrap()[0].entry_ids.len(),
        1
    );

    let imdb_csv = "Const,Your Rating,Title,Title Type,Runtime (mins),Genres\n\
        tt15239678,9,\"Dune: Part Two\",movie,166,\"Action, Adventure, Sci-Fi\"\n";
    let import_res = state
        .import_library_file(streambert_library::ImportFormat::ImdbCsv, imdb_csv)
        .unwrap();
    assert_eq!(import_res.imported, 1);

    let stats = state.get_library_stats().unwrap();
    assert_eq!(stats.total_entries, 2);
    assert_eq!(stats.movies_count, 1);
    assert_eq!(stats.tv_count, 1);

    let calendar = state
        .get_airing_calendar(Some("2026-12-09"), Some("2026-12-12"))
        .unwrap();
    assert_eq!(calendar.len(), 1);
    assert_eq!(calendar[0].entry_id, entry.id);

    let statuses = state.get_sync_statuses().unwrap();
    assert_eq!(statuses.len(), 2);
    assert!(statuses.iter().all(|s| !s.connected));
}

#[test]
fn test_privacy_filter_and_discord_rpc_state() {
    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
    )
    .unwrap();

    assert!(state
        .check_privacy_url("https://pagead2.googlesyndication.com/pagead/js")
        .unwrap());
    assert!(!state
        .check_privacy_url("https://cdn.example.com/movie.mp4")
        .unwrap());

    let stats = state
        .set_privacy_settings(streambert_core::privacy::PrivacyFilterSettings {
            enabled: true,
            custom_blocked_domains: vec!["tracker.custom.invalid".to_owned()],
        })
        .unwrap();
    assert_eq!(stats.blocked_total, 1);
    assert_eq!(
        stats.custom_domains,
        vec!["tracker.custom.invalid".to_owned()]
    );
    assert!(state
        .check_privacy_url("https://sub.tracker.custom.invalid/ping")
        .unwrap());
    assert_eq!(state.get_privacy_stats().unwrap().blocked_total, 2);

    let reset = state.reset_privacy_stats().unwrap();
    assert_eq!(reset.blocked_total, 0);

    let rpc = state
        .set_discord_rpc_settings(streambert_core::discord_rpc::DiscordRpcSettings {
            enabled: true,
            client_id: "1234567890".to_owned(),
            show_timestamps: true,
        })
        .unwrap();
    assert!(rpc.enabled);

    let updated = state.update_discord_activity(streambert_core::discord_rpc::DiscordActivity {
        details: "Frieren".to_owned(),
        state: Some("Watching Series".to_owned()),
        large_text: Some("Streambert-RS".to_owned()),
        large_image: None,
        small_image: None,
        small_text: None,
        start_timestamp: Some(1_700_000_000),
        end_timestamp: None,
    });
    assert!(updated.enabled);
    let cleared = state.clear_discord_activity();
    assert!(cleared.current_activity.is_none());
}

#[tokio::test]
async fn test_wave3b_url_policy_local_media_privacy_atomicity_trending_and_shutdown() {
    use streambert_core::error::Result as CoreResult;
    use streambert_core::secrets::{SecretStore, SecretString};
    use streambert_core::url_guard::UrlPolicy;
    use streambert_downloads::EnqueueDownloadRequest;

    // 1. PublicOnly in for_app_data_dir blocks SSRF while AppState::new uses AllowLoopbackForTests.
    let app_dir = tempfile::tempdir().unwrap();
    let prod_state = AppState::for_app_data_dir(app_dir.path()).unwrap();
    assert_eq!(prod_state.url_policy(), UrlPolicy::PublicOnly);

    assert!(prod_state
        .add_stremio_addon("http://127.0.0.1:9999/manifest.json")
        .await
        .is_err());
    assert!(prod_state
        .fetch_subtitle_vtt("http://169.254.169.254/latest/meta-data/")
        .await
        .is_err());
    assert!(prod_state
        .enqueue_download(EnqueueDownloadRequest {
            title: "SSRF".to_owned(),
            url: "http://127.0.0.1:8080/video.mp4".to_owned(),
            referer: None,
            filename: None,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .is_err());

    // 2. register_local_media rejects relative, .., internal data_dir files; allows data_dir/downloads/*.mp4.
    assert!(prod_state
        .register_local_media("relative/video.mp4")
        .await
        .is_err());
    assert!(prod_state
        .register_local_media(&format!("{}/../clip.mp4", app_dir.path().display()))
        .await
        .is_err());
    let internal_file = app_dir.path().join("internal.mp4");
    std::fs::write(&internal_file, b"INTERNAL").unwrap();
    assert!(prod_state
        .register_local_media(&internal_file.to_string_lossy())
        .await
        .is_err());

    let dl_dir = app_dir.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).unwrap();
    let dl_file = dl_dir.join("offline.mp4");
    std::fs::write(&dl_file, b"OFFLINE_OK").unwrap();
    let reg = prod_state
        .register_local_media(&dl_file.to_string_lossy())
        .await
        .unwrap();
    assert!(reg.url.starts_with("http://127.0.0.1:"));

    // 3. Privacy filter blocks tracker URLs on download enqueue and batch enqueue.
    assert!(prod_state
        .enqueue_download(EnqueueDownloadRequest {
            title: "Blocked".to_owned(),
            url: "https://ads.doubleclick.net/video.mp4".to_owned(),
            referer: None,
            filename: None,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .is_err());

    // 4. Shutdown cleanly closes media server and stops serving registered tokens.
    prod_state.shutdown().await;
    assert!(reqwest::get(&reg.url).await.is_err());

    // 5. set_doh_settings atomicity: SecretStore failure on rebuild does not save DohSettings.
    struct FailAfterInitSecretStore(std::sync::atomic::AtomicUsize);
    impl SecretStore for FailAfterInitSecretStore {
        fn get(&self, _key: &str) -> CoreResult<Option<SecretString>> {
            let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                Ok(None)
            } else {
                Err(CoreError::SecretStore("keyring locked".to_owned()))
            }
        }
        fn set(&self, _key: &str, _value: &str) -> CoreResult<()> {
            Ok(())
        }
        fn delete(&self, _key: &str) -> CoreResult<()> {
            Ok(())
        }
    }
    let atomic_state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(FailAfterInitSecretStore(
            std::sync::atomic::AtomicUsize::new(0),
        )),
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
    )
    .unwrap();
    let doh_err = atomic_state.set_doh_settings(DohSettings {
        enabled: true,
        provider: DohProvider::Cloudflare,
        custom_url: String::new(),
    });
    assert!(doh_err.is_err());
    assert_eq!(
        atomic_state.get_doh_settings().unwrap(),
        DohSettings::default()
    );

    // 6. fetch_home_trending partial resilience (one 500 preserves other feeds, 401 propagates).
    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/trending/all/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 101, "media_type": "movie", "backdrop_path": "/ok.jpg" }]
        })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trending/movie/day"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream boom"))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trending/tv/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 202, "name": "TV OK" }]
        })))
        .mount(&tmdb_server)
        .await;

    let partial_state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        tmdb_server.uri(),
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
    )
    .unwrap();
    partial_state.set_tmdb_token("tok").unwrap();

    let home = partial_state.fetch_home_trending().await.unwrap();
    assert_eq!(home.trending_all.len(), 1);
    assert!(home.trending_movies.is_empty());
    assert_eq!(home.trending_tv.len(), 1);

    tmdb_server.reset().await;
    partial_state.set_tmdb_token("tok-invalid").unwrap();
    Mock::given(method("GET"))
        .and(path("/trending/all/day"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trending/movie/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": [] })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trending/tv/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": [] })))
        .mount(&tmdb_server)
        .await;
    let auth_err = partial_state.fetch_home_trending().await.unwrap_err();
    assert!(matches!(auth_err, CoreError::Unauthorized(401)));
    partial_state.shutdown().await;
}

#[tokio::test]
async fn test_round2_backup_restore_and_app_state_clone_concurrency() {
    use tokio::task::JoinSet;

    let dir_a = tempfile::tempdir().unwrap();
    let state_a = AppState::for_app_data_dir(dir_a.path()).unwrap();

    state_a.set_tmdb_language("ja-JP").unwrap();
    state_a
        .set_doh_settings(DohSettings {
            enabled: true,
            provider: DohProvider::Quad9,
            custom_url: String::new(),
        })
        .unwrap();
    let entry = state_a
        .upsert_library_entry(streambert_library::UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(693134),
            external_id: Some("tt15239678".to_owned()),
            title: "Dune: Part Two".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: streambert_library::LibraryStatus::Completed,
            rating: Some(9),
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: Some(166),
            genres: vec!["Sci-Fi".to_owned()],
            next_air_date: None,
            notes: Some("IMAX".to_owned()),
            source: Some("manual".to_owned()),
        })
        .unwrap();
    let col = state_a
        .create_custom_collection("Favorites", Some("Sci-Fi picks"))
        .unwrap();
    state_a.add_entry_to_collection(&col.id, &entry.id).unwrap();

    // 1. Export backup and verify no secrets leak + valid SHA-256 preview
    let exported = state_a.export_app_backup().await.unwrap();
    assert!(!exported.backup_json.contains("tmdb_read_token"));
    assert_eq!(exported.library_entries_count, 1);
    assert_eq!(exported.collections_count, 1);
    assert!(exported.settings_count >= 2);
    assert!(std::path::Path::new(&exported.saved_path).exists());

    let preview = state_a
        .preview_app_backup(&exported.backup_json)
        .await
        .unwrap();
    assert_eq!(preview.version, 2);
    assert!(preview.sha256_verified);
    assert_eq!(preview.library_entries_count, 1);
    assert_eq!(preview.collections_count, 1);
    assert!(preview.has_download_settings);
    assert!(preview.download_dir_available);

    // 2. Tampered SHA-256 must fail preview and restore
    let mut tampered: serde_json::Value = serde_json::from_str(&exported.backup_json).unwrap();
    tampered["data"]["settings"]["tmdb_language"] = json!("fr-FR");
    let tampered_str = serde_json::to_string(&tampered).unwrap();
    assert!(state_a.preview_app_backup(&tampered_str).await.is_err());
    assert!(state_a
        .restore_app_backup(&tampered_str, false)
        .await
        .is_err());

    // 3. Merge restore into a fresh AppState with pre-existing items preserves existing items
    let dir_b = tempfile::tempdir().unwrap();
    let state_b = AppState::for_app_data_dir(dir_b.path()).unwrap();
    state_b
        .upsert_library_entry(streambert_library::UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(209867),
            external_id: None,
            title: "Frieren".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: streambert_library::LibraryStatus::Watching,
            rating: Some(10),
            episodes_watched: 12,
            total_episodes: Some(28),
            runtime_mins: Some(24),
            genres: vec!["Animation".to_owned()],
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();

    let merge_res = state_b
        .restore_app_backup(&exported.backup_json, false)
        .await
        .unwrap();
    assert_eq!(merge_res.library_entries_restored, 1);
    assert_eq!(merge_res.collections_restored, 1);
    assert!(std::path::Path::new(&merge_res.safety_backup_path).exists());
    assert_eq!(state_b.bootstrap().unwrap().tmdb_language, "ja-JP");
    assert_eq!(
        state_b.get_doh_settings().unwrap().provider,
        DohProvider::Quad9
    );
    assert_eq!(state_b.list_library_entries(None).unwrap().len(), 2);

    // 4. Full replace restore clears pre-existing entries & reloads live settings
    let replace_res = state_b
        .restore_app_backup(&exported.backup_json, true)
        .await
        .unwrap();
    assert_eq!(replace_res.library_entries_restored, 1);
    let entries_after = state_b.list_library_entries(None).unwrap();
    assert_eq!(entries_after.len(), 1);
    assert_eq!(entries_after[0].id, entry.id);

    // 5. list_local_backups & restore_local_backup path-traversal validation
    let local_list = state_b.list_local_backups().await.unwrap();
    assert!(!local_list.is_empty());
    for bad_name in [
        "../outside.json",
        "..\\outside.json",
        "sub/file.json",
        ".hidden.json",
        "not_json.txt",
        "missing.json",
    ] {
        assert!(
            state_b.restore_local_backup(bad_name, false).await.is_err(),
            "expected rejection for {bad_name:?}"
        );
    }
    // The newest local backup is the pre-replace safety backup containing both entries.
    let restored_local = state_b
        .restore_local_backup(&local_list[0].file_name, false)
        .await
        .unwrap();
    assert_eq!(restored_local.library_entries_restored, 2);
    assert_eq!(state_b.list_library_entries(None).unwrap().len(), 2);

    // 6. Concurrent AppState::clone() spawn_blocking stress test (no deadlocks)
    let mut set = JoinSet::new();
    for idx in 0..12_u32 {
        let s = state_b.clone();
        set.spawn_blocking(move || {
            let _ = s.bootstrap().unwrap();
            let _ = s
                .check_privacy_url(&format!("https://ads-{idx}.doubleclick.net/px"))
                .unwrap();
            let _ = s.list_library_entries(None).unwrap();
            let _ = s.get_downloads_snapshot().unwrap();
        });
    }
    while let Some(res) = set.join_next().await {
        res.unwrap();
    }

    state_a.shutdown().await;
    state_b.shutdown().await;
}

#[test]
fn test_nsis_postuninstall_hook_preserves_user_data_dir() {
    let hook = include_str!("../windows/installer-hooks.nsh");
    let active_lines: Vec<&str> = hook
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(';'))
        .collect();
    let active = active_lines.join("\n");
    assert!(
        active.contains("!macro NSIS_HOOK_POSTUNINSTALL"),
        "NSIS post-uninstall macro must remain defined"
    );
    assert!(
        active.contains("$UpdateMode <> 1"),
        "upgrade guard must remain intact"
    );
    assert!(
        active.contains(r#"RmDir /r "$TEMP\streambert-rs-p2p""#),
        "only disposable P2P temp cache should be cleaned up"
    );
    for forbidden in [
        "$APPDATA",
        "$LOCALAPPDATA",
        "com.streambert.rs",
        "downloads",
        "backups",
        ".db",
    ] {
        assert!(
            !active
                .to_ascii_lowercase()
                .contains(&forbidden.to_ascii_lowercase()),
            "NSIS post-uninstall hook must not reference or delete {forbidden:?}"
        );
    }
}

#[tokio::test]
async fn test_backup_preview_flags_unavailable_download_dir_and_restore_rolls_back() {
    use streambert_core::storage::sha256_hex;

    fn sign_v2(data: serde_json::Value) -> String {
        let canonical = serde_json::to_vec(&data).unwrap();
        let sha256 = sha256_hex(&canonical);
        serde_json::to_string(&json!({
            "version": 2,
            "exportedAt": "2026-12-09T00:00:00Z",
            "sha256": sha256,
            "data": data,
        }))
        .unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let state = AppState::for_app_data_dir(dir.path()).unwrap();
    state.set_tmdb_language("en-US").unwrap();
    let before_dl_settings = state.get_downloads_snapshot().unwrap().settings;

    let blocker_file = dir.path().join("not-a-download-dir.txt");
    std::fs::write(&blocker_file, b"file").unwrap();
    let invalid_dir = blocker_file.to_string_lossy().into_owned();

    let backup = sign_v2(json!({
        "settings": {
            "tmdb_language": "fr-FR"
        },
        "download_settings": {
            "download_dir": invalid_dir,
            "max_concurrent": 3,
            "disk_quota_mb": 500,
            "speed_limit_kbps": 100,
            "auto_resume_on_startup": true
        }
    }));

    let preview = state.preview_app_backup(&backup).await.unwrap();
    assert!(preview.has_download_settings);
    assert!(
        !preview.download_dir_available,
        "preview must flag an unavailable backup download_dir"
    );

    let err = state
        .restore_app_backup(&backup, true)
        .await
        .expect_err("restore must fail and roll back when download_dir is unavailable");
    let err_text = err.to_string();
    assert!(
        err_text.contains("download settings restore failed"),
        "unexpected error: {err_text}"
    );
    assert!(
        err_text.contains(&invalid_dir),
        "error should identify the unavailable download_dir: {err_text}"
    );
    assert_eq!(
        state.bootstrap().unwrap().tmdb_language,
        "en-US",
        "settings must roll back when download settings restore fails"
    );
    let mut expected_dl_settings = before_dl_settings;
    expected_dl_settings.download_dir = std::fs::canonicalize(&expected_dl_settings.download_dir)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut restored_dl_settings = state.get_downloads_snapshot().unwrap().settings;
    restored_dl_settings.download_dir = std::fs::canonicalize(&restored_dl_settings.download_dir)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        restored_dl_settings, expected_dl_settings,
        "download settings must remain unchanged after rollback"
    );

    state.shutdown().await;
}

#[tokio::test]
async fn test_backup_restore_rolls_back_settings_when_watch_progress_restore_fails() {
    use streambert_core::storage::sha256_hex;

    fn sign_v2(data: serde_json::Value) -> String {
        let canonical = serde_json::to_vec(&data).unwrap();
        let sha256 = sha256_hex(&canonical);
        serde_json::to_string(&json!({
            "version": 2,
            "exportedAt": "2026-12-09T00:00:00Z",
            "sha256": sha256,
            "data": data,
        }))
        .unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let state = AppState::for_app_data_dir(dir.path()).unwrap();
    state.set_tmdb_language("en-US").unwrap();

    let raw = rusqlite::Connection::open(dir.path().join("streambert.db")).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER block_watch_progress
         BEFORE INSERT ON watch_progress
         BEGIN
             SELECT RAISE(ABORT, 'watch progress blocked');
         END;",
    )
    .unwrap();

    let backup = sign_v2(json!({
        "settings": {
            "tmdb_language": "fr-FR",
            "watch_progress_v1": [{
                "key": "movie:999",
                "media_kind": "Movie",
                "tmdb_id": 999,
                "season": null,
                "episode": null,
                "position_secs": 12.0,
                "duration_secs": 120.0,
                "updated_at": 1700000000
            }]
        }
    }));

    let err = state
        .restore_app_backup(&backup, true)
        .await
        .expect_err("watch progress restore failure must fail the restore");
    let err_text = err.to_string();
    assert!(
        err_text.contains("watch progress restore failed"),
        "unexpected error: {err_text}"
    );
    assert_eq!(
        state.bootstrap().unwrap().tmdb_language,
        "en-US",
        "settings must roll back when watch progress restore fails"
    );
    assert!(
        err_text.contains("state rolled back"),
        "rollback completed, so message should report it: {err_text}"
    );
    assert_eq!(
        state.list_watch_progress().unwrap().len(),
        0,
        "failed watch progress restore must leave existing progress unchanged"
    );

    state.shutdown().await;
}

#[tokio::test]
async fn test_backup_restore_reports_incomplete_rollback_instead_of_claiming_success() {
    use streambert_core::storage::sha256_hex;

    fn sign_v2(data: serde_json::Value) -> String {
        let canonical = serde_json::to_vec(&data).unwrap();
        let sha256 = sha256_hex(&canonical);
        serde_json::to_string(&json!({
            "version": 2,
            "exportedAt": "2026-12-09T00:00:00Z",
            "sha256": sha256,
            "data": data,
        }))
        .unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let state = AppState::for_app_data_dir(dir.path()).unwrap();
    state.set_tmdb_language("en-US").unwrap();
    let before_dl_settings = state.get_downloads_snapshot().unwrap().settings;

    let raw = rusqlite::Connection::open(dir.path().join("streambert.db")).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER block_settings_rollback
         BEFORE INSERT ON settings
         WHEN NEW.value = '\"en-US\"'
         BEGIN
             SELECT RAISE(ABORT, 'settings rollback blocked');
         END;",
    )
    .unwrap();

    // Library failure occurs after settings are restored, forcing a rollback.
    let broken_lib_backup = sign_v2(json!({
        "settings": {
            "tmdb_language": "fr-FR"
        },
        "library": {
            "version": 1,
            "exported_at": "2026-12-07T00:00:00Z",
            "entries": [],
            "collections": [{
                "id": "col-broken",
                "name": "Broken Collection",
                "description": null,
                "entry_ids": ["tmdb:movie:99999999"],
                "created_at": 1700000000,
                "updated_at": 1700000000
            }],
            "sync_states": []
        }
    }));
    let err = state
        .restore_app_backup(&broken_lib_backup, true)
        .await
        .expect_err("broken library must fail the restore");
    let err_text = err.to_string();
    assert!(
        err_text.contains("rollback incomplete"),
        "rollback failure must be reported explicitly: {err_text}"
    );
    assert!(
        !err_text.contains("state rolled back"),
        "must not claim state rolled back when rollback failed: {err_text}"
    );
    assert_eq!(
        state.bootstrap().unwrap().tmdb_language,
        "fr-FR",
        "blocked rollback leaves restored value, matching the incomplete-rollback report"
    );

    // Download failure also reports rollback errors rather than claiming success.
    raw.execute_batch(
        "CREATE TRIGGER block_settings_rollback_fr
         BEFORE INSERT ON settings
         WHEN NEW.value = '\"fr-FR\"'
         BEGIN
             SELECT RAISE(ABORT, 'settings rollback blocked');
         END;",
    )
    .unwrap();
    let blocker_file = dir.path().join("not-a-download-dir.txt");
    std::fs::write(&blocker_file, b"file").unwrap();
    let invalid_dir = blocker_file.to_string_lossy().into_owned();
    let bad_dl_backup = sign_v2(json!({
        "settings": {
            "tmdb_language": "de-DE"
        },
        "download_settings": {
            "download_dir": invalid_dir,
            "max_concurrent": 3,
            "disk_quota_mb": 500,
            "speed_limit_kbps": 100,
            "auto_resume_on_startup": true
        }
    }));
    let dl_err = state
        .restore_app_backup(&bad_dl_backup, true)
        .await
        .expect_err("unavailable download_dir must fail restore");
    let dl_text = dl_err.to_string();
    assert!(dl_text.contains("download settings restore failed"));
    assert!(
        dl_text.contains("rollback incomplete"),
        "download rollback failure must be reported: {dl_text}"
    );
    assert!(
        !dl_text.contains("state rolled back"),
        "must not claim state rolled back when rollback failed: {dl_text}"
    );
    let _ = before_dl_settings;

    state.shutdown().await;
}

#[tokio::test]
async fn test_backup_preview_blank_download_dir_matches_restore_normalization() {
    use streambert_core::storage::sha256_hex;

    let dir = tempfile::tempdir().unwrap();
    let state = AppState::for_app_data_dir(dir.path()).unwrap();
    let data = json!({
        "settings": {
            "tmdb_language": "de-DE"
        },
        "download_settings": {
            "download_dir": "   ",
            "max_concurrent": 2,
            "disk_quota_mb": 0,
            "speed_limit_kbps": 0,
            "auto_resume_on_startup": false
        }
    });
    let canonical = serde_json::to_vec(&data).unwrap();
    let backup = serde_json::to_string(&json!({
        "version": 2,
        "exportedAt": "2026-12-09T00:00:00Z",
        "sha256": sha256_hex(&canonical),
        "data": data,
    }))
    .unwrap();

    let preview = state.preview_app_backup(&backup).await.unwrap();
    assert!(preview.has_download_settings);
    assert!(
        preview.download_dir_available,
        "blank download_dir normalizes to the default dir and must preview available"
    );
    state.restore_app_backup(&backup, true).await.unwrap();
    assert_eq!(state.bootstrap().unwrap().tmdb_language, "de-DE");
    let restored_dir = state
        .get_downloads_snapshot()
        .unwrap()
        .settings
        .download_dir;
    assert!(restored_dir.ends_with("downloads"));
    assert!(std::path::Path::new(&restored_dir).is_dir());

    state.shutdown().await;
}

#[tokio::test]
async fn test_backup_restore_validates_doh_preserves_merge_mode_and_survives_corrupt_doh_db() {
    use streambert_core::storage::{sha256_hex, Storage};

    let dir = tempfile::tempdir().unwrap();
    let state = AppState::for_app_data_dir(dir.path()).unwrap();
    state.set_tmdb_language("en-US").unwrap();
    let existing_entry = state
        .upsert_library_entry(streambert_library::UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(693134),
            external_id: None,
            title: "Dune: Part Two".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: streambert_library::LibraryStatus::PlanToWatch,
            rating: Some(9),
            episodes_watched: 0,
            total_episodes: Some(1),
            runtime_mins: Some(166),
            genres: vec!["Sci-Fi".to_owned()],
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();

    // Helper to sign valid v2 backup envelopes
    fn sign_v2(data: serde_json::Value) -> String {
        let canonical = serde_json::to_vec(&data).unwrap();
        let sha256 = sha256_hex(&canonical);
        serde_json::to_string(&json!({
            "version": 2,
            "exportedAt": "2026-12-07T00:00:00Z",
            "sha256": sha256,
            "data": data,
        }))
        .unwrap()
    }

    // 1. Valid-SHA256 backup with invalid doh_settings (http loopback) is rejected cleanly.
    let bad_doh_backup = sign_v2(json!({
        "settings": {
            "tmdb_language": "fr-FR",
            "doh_settings": {
                "enabled": true,
                "provider": "custom",
                "custom_url": "http://127.0.0.1/dns-query"
            }
        }
    }));
    assert!(state.preview_app_backup(&bad_doh_backup).await.is_err());
    assert!(state
        .restore_app_backup(&bad_doh_backup, true)
        .await
        .is_err());
    assert_eq!(state.bootstrap().unwrap().tmdb_language, "en-US");

    // 2. Library failure rolls back settings cleanly (dangling entry_id in replace_existing=true).
    let broken_lib_backup = sign_v2(json!({
        "settings": {
            "tmdb_language": "de-DE"
        },
        "library": {
            "version": 1,
            "exported_at": "2026-12-07T00:00:00Z",
            "entries": [],
            "collections": [{
                "id": "col-broken",
                "name": "Broken Collection",
                "description": null,
                "entry_ids": ["tmdb:movie:99999999"],
                "created_at": 1700000000,
                "updated_at": 1700000000
            }],
            "sync_states": []
        }
    }));
    assert!(state
        .restore_app_backup(&broken_lib_backup, true)
        .await
        .is_err());
    assert_eq!(state.bootstrap().unwrap().tmdb_language, "en-US");
    assert_eq!(state.list_library_entries(None).unwrap().len(), 1);

    // 3. Merge-mode collection referencing pre-existing DB entry (omitted from backup entries) MUST SUCCEED.
    let merge_col_backup = sign_v2(json!({
        "settings": {},
        "library": {
            "version": 1,
            "exported_at": "2026-12-07T00:00:00Z",
            "entries": [],
            "collections": [{
                "id": "col-existing-ref",
                "name": "Refs Existing DB Entry",
                "description": null,
                "entry_ids": [existing_entry.id.clone()],
                "created_at": 1700000000,
                "updated_at": 1700000000
            }],
            "sync_states": []
        }
    }));
    assert!(state.preview_app_backup(&merge_col_backup).await.is_ok());
    let merged = state
        .restore_app_backup(&merge_col_backup, false)
        .await
        .expect("merge-mode restore referencing existing DB entries must succeed");
    assert_eq!(merged.collections_restored, 1);
    state.shutdown().await;

    // 4. Startup recovers gracefully if corrupted doh_settings exists in SQLite.
    let corrupt_dir = tempfile::tempdir().unwrap();
    {
        let storage = Storage::open(corrupt_dir.path().join("streambert.db")).unwrap();
        storage
            .set_setting(
                "doh_settings",
                &DohSettings {
                    enabled: true,
                    provider: DohProvider::Custom,
                    custom_url: "http://127.0.0.1/dns-query".to_owned(),
                },
            )
            .unwrap();
    }
    let recovered_state = AppState::for_app_data_dir(corrupt_dir.path()).expect(
        "startup must fall back gracefully instead of bricking on invalid persisted doh_settings",
    );
    assert_eq!(recovered_state.list_library_entries(None).unwrap().len(), 0);
    recovered_state.shutdown().await;
}

#[tokio::test]
async fn test_detail_localized_anime_fallback_and_movie_tv_cache_separation() {
    let tmdb_server = MockServer::start().await;
    let anilist_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/tv/1429"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1429,
            "name": "Ataque a los Titanes",
            "original_name": "進撃の巨人",
            "genres": [{ "id": 16, "name": "Animación" }],
            "original_language": "ja",
            "origin_country": ["JP"],
            "seasons": [{ "season_number": 1, "episode_count": 25 }]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/movie/1429"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 1429,
            "title": "Suzume Movie",
            "original_title": "すずめの戸締まり",
            "genres": [{ "id": 16, "name": "Animation" }],
            "original_language": "ja",
            "production_countries": [{ "iso_3166_1": "JP" }]
        })))
        .mount(&tmdb_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Ataque a los Titanes"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "data": { "Media": null },
            "errors": [{ "message": "Not Found.", "status": 404 }]
        })))
        .expect(1)
        .mount(&anilist_server)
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
        .mount(&anilist_server)
        .await;

    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("Suzume Movie"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {
                "Media": {
                    "id": 142777,
                    "idMal": 50594,
                    "status": "FINISHED",
                    "title": {
                        "romaji": "Suzume no Tojimari",
                        "english": "Suzume Movie",
                        "native": "すずめの戸締まり"
                    },
                    "episodes": 1,
                    "startDate": { "year": 2022, "month": 11 },
                    "seasonYear": 2022,
                    "relations": { "edges": [] }
                }
            }
        })))
        .expect(1)
        .mount(&anilist_server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        secrets,
        tmdb_server.uri(),
        anilist_server.uri(),
        "http://127.0.0.1:9",
    )
    .unwrap();
    state.set_tmdb_token("tmdb-tok").unwrap();

    let tv_detail = state
        .fetch_media_detail(MediaKind::Tv, 1429, 1_700_000_000)
        .await
        .unwrap();
    assert_eq!(tv_detail["is_anime"], true);
    assert_eq!(tv_detail["anilist_seasons"][0]["id"], 16498);
    assert_eq!(tv_detail["anilist_seasons"][0]["mal_id"], 16498);

    // Same TMDB numeric ID for an anime Movie caches separately without clobbering the TV cache entry.
    let movie_detail = state
        .fetch_media_detail(MediaKind::Movie, 1429, 1_700_000_010)
        .await
        .unwrap();
    assert_eq!(movie_detail["is_anime"], true);
    assert_eq!(movie_detail["anilist_seasons"][0]["id"], 142777);

    // Repeating both calls hits SQLite cache for both entries without extra AniList calls.
    let tv_cached = state
        .fetch_media_detail(MediaKind::Tv, 1429, 1_700_000_020)
        .await
        .unwrap();
    let movie_cached = state
        .fetch_media_detail(MediaKind::Movie, 1429, 1_700_000_030)
        .await
        .unwrap();
    assert_eq!(tv_cached["anilist_seasons"][0]["id"], 16498);
    assert_eq!(movie_cached["anilist_seasons"][0]["id"], 142777);

    anilist_server.verify().await;
    state.shutdown().await;
}

#[tokio::test]
async fn test_add_stremio_addon_blocks_stremio_scheme_and_schemeless_privacy_domains() {
    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        secrets,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    state
        .set_privacy_settings(PrivacyFilterSettings {
            enabled: true,
            custom_blocked_domains: vec!["blocked.example".to_owned()],
        })
        .unwrap();
    let initial_blocked = state.get_privacy_stats().unwrap().blocked_total;

    let stremio_err = state
        .add_stremio_addon("stremio://doubleclick.net/manifest.json")
        .await
        .expect_err("stremio:// link to blocked built-in domain must be rejected");
    assert!(
        stremio_err.to_string().to_lowercase().contains("blocked"),
        "expected privacy-blocked error for stremio:// URL, got: {stremio_err}"
    );

    let schemeless_err = state
        .add_stremio_addon("blocked.example/manifest.json")
        .await
        .expect_err("scheme-less host in custom blocklist must be rejected");
    assert!(
        schemeless_err
            .to_string()
            .to_lowercase()
            .contains("blocked"),
        "expected privacy-blocked error for scheme-less URL, got: {schemeless_err}"
    );

    let final_blocked = state.get_privacy_stats().unwrap().blocked_total;
    assert_eq!(final_blocked, initial_blocked + 2);

    state.shutdown().await;
}

#[tokio::test]
async fn test_backup_rejects_null_and_wrong_typed_settings_and_startup_recovers() {
    use streambert_core::storage::sha256_hex;

    fn sign_v2(data: serde_json::Value) -> String {
        let canonical = serde_json::to_vec(&data).unwrap();
        let sha256 = sha256_hex(&canonical);
        serde_json::to_string(&json!({
            "version": 2,
            "exportedAt": "2026-12-08T00:00:00Z",
            "sha256": sha256,
            "data": data,
        }))
        .unwrap()
    }

    let app_dir = tempfile::tempdir().unwrap();
    let state = AppState::for_app_data_dir(app_dir.path()).unwrap();

    let invalid_settings_cases = vec![
        ("doh_settings null", json!({ "doh_settings": null })),
        (
            "discord_rpc_settings null",
            json!({ "discord_rpc_settings": null }),
        ),
        ("tmdb_language null", json!({ "tmdb_language": null })),
        ("tmdb_language int", json!({ "tmdb_language": 123 })),
        ("tmdb_language blank", json!({ "tmdb_language": "   " })),
        (
            "privacy_filter_settings null",
            json!({ "privacy_filter_settings": null }),
        ),
        (
            "privacy_filter_settings string",
            json!({ "privacy_filter_settings": "bad" }),
        ),
        ("stremio_addons null", json!({ "stremio_addons": null })),
        ("stremio_addons object", json!({ "stremio_addons": {} })),
        (
            "watch_progress_v1 null",
            json!({ "watch_progress_v1": null }),
        ),
        (
            "watch_progress_v1 string",
            json!({ "watch_progress_v1": "bad" }),
        ),
        (
            "privacy_block_stats null",
            json!({ "privacy_block_stats": null }),
        ),
        (
            "privacy_block_stats string",
            json!({ "privacy_block_stats": "bad" }),
        ),
        (
            "privacy_block_stats blocked_total string",
            json!({ "privacy_block_stats": { "blocked_total": "bad" } }),
        ),
        (
            "privacy_block_stats recent_blocked number",
            json!({ "privacy_block_stats": { "recent_blocked": [123] } }),
        ),
        (
            "privacy_block_stats blocked_total null",
            json!({ "privacy_block_stats": { "blocked_total": null } }),
        ),
        (
            "auto_backup_settings null",
            json!({ "auto_backup_settings": null }),
        ),
        (
            "auto_backup_settings garbage",
            json!({ "auto_backup_settings": "garbage" }),
        ),
        (
            "auto_backup_settings interval_hours zero",
            json!({
                "auto_backup_settings": {
                    "enabled": true,
                    "interval_hours": 0,
                    "max_retained": 5
                }
            }),
        ),
        (
            "auto_backup_settings interval_hours too large",
            json!({
                "auto_backup_settings": {
                    "enabled": true,
                    "interval_hours": 721,
                    "max_retained": 5
                }
            }),
        ),
        (
            "auto_backup_settings max_retained zero",
            json!({
                "auto_backup_settings": {
                    "enabled": true,
                    "interval_hours": 24,
                    "max_retained": 0
                }
            }),
        ),
        (
            "auto_backup_settings max_retained too large",
            json!({
                "auto_backup_settings": {
                    "enabled": true,
                    "interval_hours": 24,
                    "max_retained": 51
                }
            }),
        ),
        (
            "auto_backup_settings missing field",
            json!({
                "auto_backup_settings": {
                    "enabled": true,
                    "interval_hours": 24
                }
            }),
        ),
    ];

    for (label, settings_val) in invalid_settings_cases {
        let bad_backup = sign_v2(json!({ "settings": settings_val }));
        assert!(
            state.preview_app_backup(&bad_backup).await.is_err(),
            "preview_app_backup must reject {label}"
        );
        assert!(
            state.restore_app_backup(&bad_backup, false).await.is_err(),
            "restore_app_backup must reject {label}"
        );
    }
    assert_eq!(state.bootstrap().unwrap().tmdb_language, "en-US");

    let valid_stats_backup = sign_v2(json!({
        "settings": {
            "privacy_block_stats": {
                "blocked_total": 42,
                "recent_blocked": [{
                    "domain": "ads.doubleclick.net",
                    "reason": "Built-in ad/tracker filter",
                    "blocked_at": 1_700_000_000
                }]
            }
        }
    }));
    assert!(state.preview_app_backup(&valid_stats_backup).await.is_ok());
    state
        .restore_app_backup(&valid_stats_backup, false)
        .await
        .expect("valid privacy_block_stats backup must restore cleanly");
    let restored_stats = state.get_privacy_stats().unwrap();
    assert_eq!(restored_stats.blocked_total, 42);
    assert_eq!(restored_stats.recent_blocked.len(), 1);
    assert_eq!(
        restored_stats.recent_blocked[0].domain,
        "ads.doubleclick.net"
    );

    let valid_auto_backup = sign_v2(json!({
        "settings": {
            "auto_backup_settings": {
                "enabled": true,
                "interval_hours": 6,
                "max_retained": 3
            }
        }
    }));
    assert!(state.preview_app_backup(&valid_auto_backup).await.is_ok());
    state
        .restore_app_backup(&valid_auto_backup, false)
        .await
        .expect("valid auto_backup_settings backup must restore cleanly");
    assert_eq!(
        state.get_auto_backup_settings().await.unwrap(),
        AutoBackupSettings {
            enabled: true,
            interval_hours: 6,
            max_retained: 3,
        }
    );

    state.shutdown().await;

    // Pre-seeded corrupt rows in streambert.db must not brick AppState startup.
    let corrupt_dir = tempfile::tempdir().unwrap();
    {
        let storage = Storage::open(corrupt_dir.path().join("streambert.db")).unwrap();
        storage
            .set_setting("discord_rpc_settings", &serde_json::Value::Null)
            .unwrap();
        storage
            .set_setting("tmdb_language", &serde_json::Value::Null)
            .unwrap();
        storage
            .set_setting("privacy_block_stats", &serde_json::Value::Null)
            .unwrap();
    }
    let recovered = AppState::for_app_data_dir(corrupt_dir.path())
        .expect("AppState startup must recover from null discord_rpc_settings / tmdb_language");
    assert_eq!(recovered.bootstrap().unwrap().tmdb_language, "en-US");
    assert!(!recovered.get_discord_rpc_status().enabled);
    assert_eq!(recovered.get_privacy_stats().unwrap().blocked_total, 0);
    assert!(recovered
        .check_privacy_url("https://ads.doubleclick.net/px")
        .unwrap());
    assert_eq!(recovered.get_privacy_stats().unwrap().blocked_total, 1);
    recovered.shutdown().await;
}

#[tokio::test]
async fn test_concurrent_backup_export_and_restore_never_produces_torn_snapshot() {
    use streambert_library::types::{LibraryStatus, UpsertLibraryEntryRequest};

    let app_dir = tempfile::tempdir().unwrap();
    let state = Arc::new(AppState::for_app_data_dir(app_dir.path()).unwrap());

    // State A: en-US + Movie A
    state.set_tmdb_language("en-US").unwrap();
    state
        .upsert_library_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(1001),
            external_id: None,
            title: "Movie A".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Completed,
            rating: None,
            episodes_watched: 1,
            total_episodes: Some(1),
            runtime_mins: Some(100),
            genres: vec![],
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();
    let backup_a = state.export_app_backup().await.unwrap().backup_json;

    // State B: ja-JP + Movie B
    state.set_tmdb_language("ja-JP").unwrap();
    state.delete_library_entry("tmdb:movie:1001").unwrap();
    state
        .upsert_library_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(2002),
            external_id: None,
            title: "Movie B".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: None,
            episodes_watched: 0,
            total_episodes: Some(1),
            runtime_mins: Some(95),
            genres: vec![],
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();
    let backup_b = state.export_app_backup().await.unwrap().backup_json;

    // Race concurrent export_app_backup and restore_app_backup calls.
    let mut handles = Vec::new();
    for i in 0..8 {
        let s = Arc::clone(&state);
        let b = if i % 2 == 0 {
            backup_a.clone()
        } else {
            backup_b.clone()
        };
        handles.push(tokio::spawn(async move {
            s.restore_app_backup(&b, true).await.expect("restore ok");
        }));
        let s_exp = Arc::clone(&state);
        handles.push(tokio::spawn(async move {
            let exported = s_exp.export_app_backup().await.expect("export ok");
            let env: serde_json::Value = serde_json::from_str(&exported.backup_json).unwrap();
            let lang = env
                .pointer("/data/settings/tmdb_language")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let entries = env
                .pointer("/data/library/entries")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let titles: Vec<&str> = entries
                .iter()
                .filter_map(|e| e.get("title").and_then(|t| t.as_str()))
                .collect();
            if lang == "en-US" {
                assert_eq!(
                    titles,
                    vec!["Movie A"],
                    "torn snapshot for en-US: {titles:?}"
                );
            } else if lang == "ja-JP" {
                assert_eq!(
                    titles,
                    vec!["Movie B"],
                    "torn snapshot for ja-JP: {titles:?}"
                );
            } else {
                panic!("unexpected tmdb_language in exported snapshot: {lang}");
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    state.shutdown().await;
}

#[tokio::test]
async fn test_register_local_media_forces_remux_and_enforces_ts_and_external_player_guards() {
    let app_dir = tempfile::tempdir().unwrap();
    let media_dir = app_dir.path().join("downloads");
    let bin_dir = app_dir.path().join("bin");
    let backups_dir = app_dir.path().join("backups");
    let p2p_dir = media_dir.join(".p2p");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&backups_dir).unwrap();
    std::fs::create_dir_all(&p2p_dir).unwrap();

    // Seed a managed FFmpeg binary placeholder so register_local_media finds it locally without network.
    let ffmpeg_name = if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let ffmpeg_placeholder = bin_dir.join(ffmpeg_name);
    std::fs::write(&ffmpeg_placeholder, b"not-executed-placeholder").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ffmpeg_placeholder, std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }

    // Valid 188-byte MPEG-TS (.ts), 192-byte BDAV M2TS (.m2ts), and .avi files.
    let mut ts_bytes = vec![0u8; 376];
    ts_bytes[0] = 0x47;
    ts_bytes[188] = 0x47;
    let ts_path = media_dir.join("offline_hls.ts");
    std::fs::write(&ts_path, &ts_bytes).unwrap();

    let mut m2ts_bytes = vec![0u8; 384];
    m2ts_bytes[4] = 0x47;
    m2ts_bytes[196] = 0x47;
    let m2ts_path = media_dir.join("bluray_clip.m2ts");
    std::fs::write(&m2ts_path, &m2ts_bytes).unwrap();

    let avi_path = media_dir.join("archive.avi");
    std::fs::write(&avi_path, b"RIFF\x00\x00\x00\x00AVI ").unwrap();

    // TypeScript source disguised with .ts extension outside MPEG-TS magic bytes.
    let typescript_path = media_dir.join("source.ts");
    std::fs::write(&typescript_path, b"export const secretToken = 'abc';\n").unwrap();

    let state = AppState::for_app_data_dir(app_dir.path()).unwrap();

    for path in [&ts_path, &m2ts_path, &avi_path] {
        let reg = state
            .register_local_media(path.to_str().unwrap())
            .await
            .expect("valid media container should register");
        assert!(
            reg.needs_audio_remux,
            "{} should force needs_audio_remux",
            path.display()
        );
        assert!(
            reg.remux_url.is_some(),
            "{} should expose remux_url",
            path.display()
        );
    }

    let ts_err = state
        .register_local_media(typescript_path.to_str().unwrap())
        .await
        .expect_err("TypeScript .ts source file must be rejected");
    assert!(
        ts_err.to_string().contains("MPEG-TS sync bytes"),
        "unexpected error: {ts_err}"
    );

    // launch_external_player must reject local paths in protected app_data_dir locations (#27).
    for forbidden_file in [
        app_dir.path().join("internal.mp4"),
        backups_dir.join("dump.mp4"),
        p2p_dir.join("staging.mp4"),
    ] {
        std::fs::write(&forbidden_file, b"mp4").unwrap();
        let err = state
            .launch_external_player(
                streambert_media::external::ExternalPlayerKind::Mpv,
                forbidden_file.to_str().unwrap(),
                None,
                None,
                None,
            )
            .expect_err("external player must reject protected data_dir files");
        assert!(
            err.to_string().contains("not permitted"),
            "unexpected external player error for {}: {err}",
            forbidden_file.display()
        );
    }

    state.shutdown().await;
}

#[tokio::test]
async fn test_register_local_media_rejects_remux_file_when_ffmpeg_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let ts_path = dir.path().join("needs_remux.ts");
    let mut ts_bytes = vec![0u8; 376];
    ts_bytes[0] = 0x47;
    ts_bytes[188] = 0x47;
    std::fs::write(&ts_path, &ts_bytes).unwrap();

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    state.set_ffmpeg_resolver_for_tests(None);
    assert!(
        !state.get_ffmpeg_status().available,
        "test requires no host/managed FFmpeg"
    );

    let err = state
        .register_local_media(&ts_path.to_string_lossy())
        .await
        .expect_err("remux-required media must fail when FFmpeg setup is unavailable");
    let text = err.to_string();
    assert!(
        text.contains("FFmpeg"),
        "error must identify FFmpeg setup failure: {text}"
    );

    // Plain MP4 still registers offline without FFmpeg because no remux/subtitle work is promised.
    let mp4_path = dir.path().join("plain.mp4");
    std::fs::write(&mp4_path, b"plain-mp4").unwrap();
    let reg = state
        .register_local_media(&mp4_path.to_string_lossy())
        .await
        .expect("plain MP4 should register without FFmpeg");
    assert!(!reg.needs_audio_remux);
    assert!(reg.remux_url.is_none());

    state.shutdown().await;
}

#[tokio::test]
async fn test_register_local_media_accepts_remux_file_with_injected_ffmpeg() {
    let dir = tempfile::tempdir().unwrap();
    let ts_path = dir.path().join("needs_remux.ts");
    let mut ts_bytes = vec![0u8; 376];
    ts_bytes[0] = 0x47;
    ts_bytes[188] = 0x47;
    std::fs::write(&ts_path, &ts_bytes).unwrap();

    let ffmpeg_placeholder = dir.path().join(if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    });
    std::fs::write(&ffmpeg_placeholder, b"not-executed-placeholder").unwrap();

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    state.set_ffmpeg_resolver_for_tests(Some(ffmpeg_placeholder.clone()));
    let expected_path = ffmpeg_placeholder.to_string_lossy().into_owned();
    let status = state.get_ffmpeg_status();
    assert!(
        status.available,
        "injected FFmpeg must be reported available"
    );
    assert_eq!(
        status.executable_path.as_deref(),
        Some(expected_path.as_str())
    );

    let reg = state
        .register_local_media(&ts_path.to_string_lossy())
        .await
        .expect("remux-required media should register when FFmpeg is available");
    assert!(reg.needs_audio_remux);
    assert!(reg.remux_url.is_some());

    state.shutdown().await;
}

#[tokio::test]
async fn test_app_state_startup_prunes_expired_cache_entries() {
    let app_dir = tempfile::tempdir().unwrap();
    let db_path = app_dir.path().join("streambert.db");
    {
        let seed_storage = Storage::open(&db_path).unwrap();
        seed_storage.set_cache("expired_key", "old", 100).unwrap();
        seed_storage
            .set_cache("live_key", "fresh", chrono::Utc::now().timestamp() + 3600)
            .unwrap();
    }

    let state = AppState::for_app_data_dir(app_dir.path()).unwrap();

    // Wait until the startup spawn_blocking cache prune finishes.
    let check_storage = Storage::open(&db_path).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            if check_storage.get_cache("expired_key", 0).unwrap().is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("expired cache entry must be pruned on startup");
    assert_eq!(
        check_storage.get_cache("live_key", 0).unwrap().as_deref(),
        Some("fresh")
    );

    state.shutdown().await;
}

#[test]
fn test_tauri_conf_csp_restricts_wildcard_image_and_localhost_origins() {
    let conf_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json");
    let raw = std::fs::read_to_string(&conf_path).expect("read tauri.conf.json");
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("parse tauri.conf.json");
    let csp = parsed["app"]["security"]["csp"]
        .as_str()
        .expect("app.security.csp must be a string");

    let find_directive = |name: &str| -> String {
        csp.split(';')
            .map(str::trim)
            .find(|dir| dir.starts_with(name))
            .unwrap_or("")
            .to_owned()
    };

    let img_src = find_directive("img-src");
    assert!(
        !img_src.split_whitespace().any(|tok| tok == "https:"),
        "img-src must not permit arbitrary https: hosts: {img_src}"
    );
    assert!(img_src.contains("https://image.tmdb.org"));
    assert!(img_src.contains("https://s4.anilist.co"));

    for directive_name in ["media-src", "connect-src"] {
        let directive = find_directive(directive_name);
        assert!(
            !directive.contains("http://localhost:*"),
            "{directive_name} should not allow http://localhost:*: {directive}"
        );
        assert!(directive.contains("http://127.0.0.1:*"));
    }
}

#[tokio::test]
async fn test_validate_local_media_path_ensure_ffmpeg_and_oauth_pkce_guards() {
    use streambert_library::SyncProvider;

    let app_dir = tempfile::tempdir().unwrap();
    let p2p_dir = app_dir.path().join("downloads").join(".p2p");
    let bin_dir = app_dir.path().join("bin");
    std::fs::create_dir_all(&p2p_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    let p2p_file = p2p_dir.join("staging.mkv");
    std::fs::write(&p2p_file, b"matroska").unwrap();

    let exe_name = if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let managed_ffmpeg = bin_dir.join(exe_name);
    std::fs::write(&managed_ffmpeg, b"stub-ffmpeg").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&managed_ffmpeg, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let state = AppState::for_app_data_dir(app_dir.path()).unwrap();

    let p2p_err = state
        .register_local_media(p2p_file.to_str().unwrap())
        .await
        .expect_err("register_local_media must reject downloads/.p2p staging files");
    assert!(
        p2p_err.to_string().contains("not permitted"),
        "unexpected error for .p2p file: {p2p_err}"
    );

    let custom_dl_dir = tempfile::tempdir().unwrap();
    state
        .update_download_settings(streambert_downloads::DownloadSettings {
            download_dir: custom_dl_dir.path().to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .unwrap();
    let custom_p2p_dir = custom_dl_dir.path().join(".p2p");
    std::fs::create_dir_all(&custom_p2p_dir).unwrap();
    let custom_p2p_file = custom_p2p_dir.join("staging.mkv");
    std::fs::write(&custom_p2p_file, b"matroska").unwrap();
    let custom_p2p_err = state
        .register_local_media(custom_p2p_file.to_str().unwrap())
        .await
        .expect_err("register_local_media must reject custom download_dir/.p2p staging files");
    assert!(
        custom_p2p_err.to_string().contains("not permitted"),
        "unexpected error for custom .p2p file: {custom_p2p_err}"
    );

    if cfg!(target_os = "windows") {
        let win_hosts = std::path::Path::new(r"C:\Windows\System32\drivers\etc\hosts");
        if win_hosts.exists() {
            let sys_err = state
                .register_local_media(win_hosts.to_str().unwrap())
                .await
                .expect_err("register_local_media must reject Windows system directories");
            assert!(sys_err.to_string().contains("not permitted"));
        }
    }

    let ffmpeg_status = state
        .ensure_ffmpeg()
        .await
        .expect("ensure_ffmpeg should resolve existing managed binary offline");
    assert!(ffmpeg_status.available);
    assert_eq!(
        ffmpeg_status.executable_path.as_deref(),
        Some(managed_ffmpeg.to_string_lossy().as_ref())
    );

    let oauth_err = state
        .start_oauth_pkce(SyncProvider::Trakt, "   ", None)
        .await
        .expect_err("empty OAuth client_id must be rejected cleanly");
    assert!(
        !oauth_err.to_string().is_empty(),
        "expected non-empty error for empty OAuth client_id"
    );

    state.shutdown().await;
}

#[test]
fn test_tauri_conf_and_capabilities_configure_github_updater() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let conf_raw = std::fs::read_to_string(manifest_dir.join("tauri.conf.json"))
        .expect("read tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&conf_raw).expect("parse tauri.conf.json");

    assert_eq!(conf["bundle"]["createUpdaterArtifacts"], true);
    let pubkey = conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .expect("plugins.updater.pubkey must be a string");
    assert!(
        !pubkey.trim().is_empty(),
        "plugins.updater.pubkey must contain a Minisign public key"
    );
    assert_eq!(
        conf["plugins"]["updater"]["windows"]["installMode"],
        "passive"
    );
    let endpoints = conf["plugins"]["updater"]["endpoints"]
        .as_array()
        .expect("plugins.updater.endpoints must be an array");
    assert!(endpoints.iter().any(|ep| {
        ep.as_str()
            == Some("https://github.com/Vhierly/Streambert-RS/releases/latest/download/latest.json")
    }));

    let cap_raw = std::fs::read_to_string(manifest_dir.join("capabilities").join("default.json"))
        .expect("read capabilities/default.json");
    let cap: serde_json::Value =
        serde_json::from_str(&cap_raw).expect("parse capabilities/default.json");
    let perms = cap["permissions"]
        .as_array()
        .expect("capabilities permissions must be an array");
    assert!(perms.iter().any(|p| p.as_str() == Some("updater:default")));
    assert!(perms
        .iter()
        .any(|p| p.as_str() == Some("process:allow-restart")));
}

#[test]
fn test_updater_pubkey_has_single_authoritative_source() {
    fn decode_base64(input: &str) -> Vec<u8> {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        let mut buffer = 0u32;
        let mut bits = 0u32;
        for byte in input.bytes() {
            if byte == b'=' || byte.is_ascii_whitespace() {
                continue;
            }
            let value = ALPHABET
                .iter()
                .position(|&candidate| candidate == byte)
                .expect("valid base64 character") as u32;
            buffer = (buffer << 6) | value;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buffer >> bits) as u8);
                buffer &= (1u32 << bits).saturating_sub(1);
            }
        }
        out
    }

    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let conf_raw = std::fs::read_to_string(manifest_dir.join("tauri.conf.json"))
        .expect("read tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&conf_raw).expect("parse tauri.conf.json");
    let pubkey = conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .expect("plugins.updater.pubkey must be a string");

    let decoded_text = String::from_utf8(decode_base64(pubkey)).expect("pubkey is UTF-8");
    let lines: Vec<&str> = decoded_text.trim().lines().collect();
    assert_eq!(lines.len(), 2, "pubkey must contain two Minisign lines");
    assert!(lines[0].starts_with("untrusted comment:"));
    let raw_key = decode_base64(lines[1]);
    assert_eq!(raw_key.len(), 42, "Minisign Ed25519 public key is 42 bytes");
    assert_eq!(&raw_key[..2], b"Ed", "Minisign public key must use Ed25519");
    let expected_key_id: String = raw_key[2..10]
        .iter()
        .rev()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    assert!(
        lines[0].contains(&expected_key_id),
        "Minisign comment must name the key id embedded in the key body"
    );

    let lib_rs =
        std::fs::read_to_string(manifest_dir.join("src").join("lib.rs")).expect("read lib.rs");
    assert!(
        !lib_rs.contains("TAURI_UPDATER_PUBKEY"),
        "lib.rs must not override the configured updater pubkey from an env variable"
    );
    assert!(
        !lib_rs.contains(".pubkey("),
        "lib.rs must let tauri.conf.json supply the updater pubkey"
    );
    assert!(
        lib_rs.contains("tauri_plugin_updater::Builder::new().build()"),
        "updater plugin must be registered with its default config from tauri.conf.json"
    );

    let repo_root = manifest_dir
        .parent()
        .and_then(|desktop| desktop.parent())
        .and_then(|apps| apps.parent())
        .expect("desktop crate lives under apps/desktop/src-tauri");
    let release_yml = std::fs::read_to_string(
        repo_root
            .join(".github")
            .join("workflows")
            .join("release.yml"),
    )
    .expect("read release.yml");
    assert!(
        !release_yml.contains("TAURI_UPDATER_PUBKEY:"),
        "release build must not pass an updater pubkey override env variable"
    );
    assert!(
        release_yml.contains("node scripts/verify-updater-pubkey.mjs"),
        "release preflight must validate updater pubkey parity"
    );
    assert!(
        release_yml.contains("node scripts/verify-updater-pubkey.mjs --check-signing-key"),
        "release build must validate the signing key matches tauri.conf.json"
    );

    let verifier =
        std::fs::read_to_string(repo_root.join("scripts").join("verify-updater-pubkey.mjs"))
            .expect("read verify-updater-pubkey.mjs");
    assert!(
        verifier.contains("REPO_UPDATER_PUBKEY") && verifier.contains("TAURI_SIGNING_PRIVATE_KEY"),
        "verifier must compare repo variable and signing identity against the configured pubkey"
    );
}

#[tokio::test]
async fn test_oauth_pkce_forwards_client_secret_for_loopback_and_manual_completion() {
    use streambert_core::secrets::SecretStore;
    use streambert_library::oauth::secret_key_for_provider;
    use streambert_library::{OAuthEndpoints, SyncProvider};

    let token_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"client_secret\":\"loopback-secret-42\"",
        ))
        .and(body_string_contains("\"client_id\":\"62623\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "loopback-secret-token",
            "expires_in": 3600
        })))
        .mount(&token_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "\"client_secret\":\"manual-secret-99\"",
        ))
        .and(body_string_contains("\"code\":\"manual-code\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "manual-secret-token",
            "expires_in": 3600
        })))
        .mount(&token_server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        Arc::clone(&secrets) as Arc<dyn SecretStore>,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", token_server.uri()),
        token_url: format!("{}/oauth/token", token_server.uri()),
        api_url: token_server.uri(),
    };
    let client = reqwest::Client::new();

    let started = state
        .start_oauth_pkce_with_options(
            SyncProvider::AniList,
            "62623",
            Some("loopback-secret-42"),
            endpoints.clone(),
            0,
        )
        .await
        .unwrap();
    assert!(started.redirect_uri.starts_with("http://127.0.0.1:"));
    assert!(started.redirect_uri.ends_with("/callback"));

    let callback = client
        .get(format!(
            "{}?code=loopback-code&state={}",
            started.redirect_uri, started.state
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(callback.status(), reqwest::StatusCode::OK);

    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let stored = secrets
                .get(secret_key_for_provider(SyncProvider::AniList))
                .unwrap();
            if stored.is_some() && !state.has_pending_oauth_session(SyncProvider::AniList) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("loopback OAuth with client secret must complete");
    assert_eq!(
        secrets
            .get(secret_key_for_provider(SyncProvider::AniList))
            .unwrap()
            .expect("token stored")
            .expose(),
        "loopback-secret-token"
    );

    // Manual completion path reuses the secret held in the pending session.
    state
        .start_oauth_pkce_with_options(
            SyncProvider::AniList,
            "62623",
            Some("manual-secret-99"),
            endpoints,
            0,
        )
        .await
        .unwrap();
    state
        .complete_oauth_code(SyncProvider::AniList, "manual-code")
        .await
        .expect("manual completion with client secret");
    assert_eq!(
        secrets
            .get(secret_key_for_provider(SyncProvider::AniList))
            .unwrap()
            .expect("manual token stored")
            .expose(),
        "manual-secret-token"
    );

    state.shutdown().await;
}

#[tokio::test]
async fn test_disconnect_cloud_provider_aborts_inflight_oauth_session_and_stops_listener() {
    use std::time::Duration;
    use streambert_core::secrets::SecretStore;
    use streambert_library::oauth::secret_key_for_provider;
    use streambert_library::{OAuthEndpoints, SyncProvider};

    let token_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "should-never-be-stored",
            "expires_in": 3600
        })))
        .expect(0)
        .mount(&token_server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        Arc::clone(&secrets) as Arc<dyn SecretStore>,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", token_server.uri()),
        token_url: format!("{}/oauth/token", token_server.uri()),
        api_url: token_server.uri(),
    };
    let started = state
        .start_oauth_pkce_with_endpoints(SyncProvider::AniList, "client-id", endpoints)
        .await
        .unwrap();
    assert!(state.has_pending_oauth_session(SyncProvider::AniList));

    state
        .disconnect_cloud_provider(SyncProvider::AniList)
        .unwrap();
    assert!(!state.has_pending_oauth_session(SyncProvider::AniList));

    let manual_err = state
        .complete_oauth_code(SyncProvider::AniList, "manual-code")
        .await
        .expect_err("disconnected provider must not keep a pending OAuth session");
    assert!(
        manual_err
            .to_string()
            .contains("no active OAuth PKCE session"),
        "unexpected error after disconnect: {manual_err}"
    );

    let client = reqwest::Client::new();
    let callback_url = format!(
        "{}?code=late-code&state={}",
        started.redirect_uri, started.state
    );
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            tokio::task::yield_now().await;
            if client.get(&callback_url).send().await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("loopback listener must stop accepting callbacks after disconnect");

    assert!(secrets
        .get(secret_key_for_provider(SyncProvider::AniList))
        .unwrap()
        .is_none());
    let statuses = state.get_sync_statuses().unwrap();
    assert!(statuses
        .iter()
        .find(|s| s.provider == SyncProvider::AniList)
        .is_some_and(|s| !s.connected));

    state.shutdown().await;
}

#[tokio::test]
async fn test_start_oauth_pkce_fast_completion_does_not_strand_session() {
    use std::time::Duration;
    use streambert_core::secrets::SecretStore;
    use streambert_library::oauth::secret_key_for_provider;
    use streambert_library::{OAuthEndpoints, SyncProvider};

    let token_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "fast-complete-token",
            "expires_in": 3600
        })))
        .expect(5)
        .mount(&token_server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        Arc::clone(&secrets) as Arc<dyn SecretStore>,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", token_server.uri()),
        token_url: format!("{}/oauth/token", token_server.uri()),
        api_url: token_server.uri(),
    };
    let client = reqwest::Client::new();

    for _ in 0..5 {
        let started = state
            .start_oauth_pkce_with_endpoints(SyncProvider::AniList, "client-id", endpoints.clone())
            .await
            .unwrap();

        let callback_url = format!(
            "{}?code=fast-code&state={}",
            started.redirect_uri, started.state
        );
        let resp = client.get(&callback_url).send().await.unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);

        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let stored = secrets
                    .get(secret_key_for_provider(SyncProvider::AniList))
                    .unwrap();
                if stored.is_some() && !state.has_pending_oauth_session(SyncProvider::AniList) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("completed OAuth session must be removed from oauth_sessions");

        let stored = secrets
            .get(secret_key_for_provider(SyncProvider::AniList))
            .unwrap()
            .expect("access token should be stored");
        assert_eq!(stored.expose(), "fast-complete-token");

        let manual_err = state
            .complete_oauth_code(SyncProvider::AniList, "manual-code")
            .await
            .expect_err("completed OAuth session must not remain active");
        assert!(
            manual_err
                .to_string()
                .contains("no active OAuth PKCE session"),
            "unexpected error after completion: {manual_err}"
        );

        secrets
            .delete(secret_key_for_provider(SyncProvider::AniList))
            .unwrap();
    }

    state.shutdown().await;
}

#[tokio::test]
async fn test_new_episodes_cache_invalidated_on_library_and_watch_progress_mutations() {
    use streambert_library::{ImportFormat, LibraryStatus, UpsertLibraryEntryRequest};

    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tv/101"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 101,
            "name": "Watch Progress Show",
            "number_of_episodes": 4,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 2,
                "name": "Episode Two",
                "air_date": "2026-12-01"
            }
        })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/201"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 201,
            "name": "Library Show",
            "number_of_episodes": 5,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 3,
                "name": "Episode Three",
                "air_date": "2026-12-01"
            }
        })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/301"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/301"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 301,
            "name": "Import Cache Check Show",
            "number_of_episodes": 5,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 3,
                "name": "Episode Three",
                "air_date": "2026-12-01"
            }
        })))
        .mount(&tmdb_server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::open(dir.path().join("streambert.db")).unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        secrets,
        tmdb_server.uri(),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    state.set_tmdb_token("tok-1").unwrap();

    // 1. save_watch_progress invalidates cache.
    state
        .save_watch_progress(
            MediaKind::Tv,
            101,
            Some(1),
            Some(1),
            120.0,
            1800.0,
            Some("Watch Progress Show".to_owned()),
            None,
            None,
            None,
        )
        .unwrap();
    let alerts = state
        .check_new_episodes_on_date(true, "2026-12-07", 1_796_550_000)
        .await
        .unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(tmdb_server.received_requests().await.unwrap().len(), 1);

    // Within TTL: hits cache (no new HTTP request).
    let cached = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_010)
        .await
        .unwrap();
    assert_eq!(cached.len(), 1);
    assert_eq!(tmdb_server.received_requests().await.unwrap().len(), 1);

    // Catching up via save_watch_progress invalidates cache within TTL.
    state
        .save_watch_progress(
            MediaKind::Tv,
            101,
            Some(1),
            Some(2),
            120.0,
            1800.0,
            Some("Watch Progress Show".to_owned()),
            None,
            None,
            None,
        )
        .unwrap();
    let after_catchup = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_020)
        .await
        .unwrap();
    assert!(after_catchup.is_empty());

    // 2. remove_watch_progress invalidates cache.
    state.remove_watch_progress("tv:101:s1e2").unwrap();
    let after_remove = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_030)
        .await
        .unwrap();
    assert_eq!(after_remove.len(), 1);

    // 3. clear_watch_progress invalidates cache.
    state.clear_watch_progress().unwrap();
    let after_clear = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_040)
        .await
        .unwrap();
    assert!(after_clear.is_empty());

    // 4. upsert_library_entry and delete_library_entry invalidate cache.
    state
        .upsert_library_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(201),
            external_id: None,
            title: "Library Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: None,
            episodes_watched: 1,
            total_episodes: Some(5),
            runtime_mins: Some(24),
            genres: vec![],
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();
    let after_upsert = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_050)
        .await
        .unwrap();
    assert_eq!(after_upsert.len(), 1);
    assert_eq!(after_upsert[0].tmdb_id, 201);

    // Deleting library entry invalidates cache.
    state.delete_library_entry("tmdb:tv:201").unwrap();
    let after_delete = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_060)
        .await
        .unwrap();
    assert!(after_delete.is_empty());

    // 5. transient TMDB failure is not cached; import_library_file still refreshes cached alerts.
    state
        .upsert_library_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(301),
            external_id: None,
            title: "Import Cache Check Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: None,
            episodes_watched: 1,
            total_episodes: Some(5),
            runtime_mins: Some(24),
            genres: vec![],
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();
    let transient_empty = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_070)
        .await
        .unwrap();
    assert!(transient_empty.is_empty());
    // Transient 500 must not poison the cache: the next call retries within TTL.
    let retried = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_080)
        .await
        .unwrap();
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].tmdb_id, 301);

    let imdb_csv = "Const,Your Rating,Title,Title Type,Runtime (mins),Genres\n\
        tt15239678,9,\"Dune: Part Two\",movie,166,\"Action\"\n";
    state
        .import_library_file(ImportFormat::ImdbCsv, imdb_csv)
        .unwrap();
    let after_import = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_090)
        .await
        .unwrap();
    assert_eq!(after_import.len(), 1);
    assert_eq!(after_import[0].tmdb_id, 301);

    state.shutdown().await;
}

#[tokio::test]
async fn test_new_episodes_cache_invalidated_on_tmdb_token_language_and_backup_restore() {
    use streambert_library::{LibraryStatus, UpsertLibraryEntryRequest};

    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tv/201"))
        .and(header("authorization", "Bearer tok-1"))
        .and(query_param("language", "en-US"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 201,
            "name": "English Show",
            "number_of_episodes": 5,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 2,
                "name": "English Ep",
                "air_date": "2026-12-01"
            }
        })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/201"))
        .and(header("authorization", "Bearer tok-1"))
        .and(query_param("language", "ja-JP"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 201,
            "name": "Japanese Show",
            "number_of_episodes": 5,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 2,
                "name": "Japanese Ep",
                "air_date": "2026-12-01"
            }
        })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/201"))
        .and(header("authorization", "Bearer tok-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 201,
            "name": "Token Two Show",
            "number_of_episodes": 5,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 2,
                "name": "Token Two Ep",
                "air_date": "2026-12-01"
            }
        })))
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/201"))
        .and(header("authorization", "Bearer tok-3"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 201,
            "name": "Token Three Show",
            "number_of_episodes": 5,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 2,
                "name": "Token Three Ep",
                "air_date": "2026-12-01"
            }
        })))
        .mount(&tmdb_server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::open(dir.path().join("streambert.db")).unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        secrets,
        tmdb_server.uri(),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    state.set_tmdb_token("tok-1").unwrap();
    state
        .upsert_library_entry(UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Tv,
            tmdb_id: Some(201),
            external_id: None,
            title: "Library Show".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::Watching,
            rating: None,
            episodes_watched: 1,
            total_episodes: Some(5),
            runtime_mins: Some(24),
            genres: vec![],
            next_air_date: None,
            notes: None,
            source: Some("manual".to_owned()),
        })
        .unwrap();

    // Populate cache under en-US + tok-1.
    let en_alerts = state
        .check_new_episodes_on_date(true, "2026-12-07", 1_796_550_000)
        .await
        .unwrap();
    assert_eq!(en_alerts.len(), 1);
    assert_eq!(en_alerts[0].title, "English Show");

    // 1. set_tmdb_language invalidates cache within TTL.
    state.set_tmdb_language("ja-JP").unwrap();
    let ja_alerts = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_010)
        .await
        .unwrap();
    assert_eq!(ja_alerts.len(), 1);
    assert_eq!(ja_alerts[0].title, "Japanese Show");

    // 2. clear_tmdb_token + set_tmdb_token invalidate cache within TTL.
    state.clear_tmdb_token().unwrap();
    assert!(state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_020)
        .await
        .unwrap()
        .is_empty());

    state.set_tmdb_token("tok-2").unwrap();
    let tok2_alerts = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_030)
        .await
        .unwrap();
    assert_eq!(tok2_alerts.len(), 1);
    assert_eq!(tok2_alerts[0].title, "Token Two Show");

    // 3. Direct set_tmdb_token overwrite invalidates cache within TTL.
    state.set_tmdb_token("tok-3").unwrap();
    let tok3_alerts = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_040)
        .await
        .unwrap();
    assert_eq!(tok3_alerts.len(), 1);
    assert_eq!(tok3_alerts[0].title, "Token Three Show");

    // 4. restore_app_backup invalidates cache within TTL.
    let backup = state.export_app_backup().await.unwrap();
    state.delete_library_entry("tmdb:tv:201").unwrap();
    let empty_cached = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_050)
        .await
        .unwrap();
    assert!(empty_cached.is_empty());

    state
        .restore_app_backup(&backup.backup_json, true)
        .await
        .unwrap();
    let restored_alerts = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_060)
        .await
        .unwrap();
    assert_eq!(restored_alerts.len(), 1);
    assert_eq!(restored_alerts[0].tmdb_id, 201);

    state.shutdown().await;
}

#[tokio::test]
async fn test_backup_and_restore_preserves_watch_progress_table_across_merge_and_replace() {
    let dir_a = tempfile::tempdir().unwrap();
    let state_a = AppState::for_app_data_dir(dir_a.path()).unwrap();
    state_a
        .save_watch_progress(
            MediaKind::Movie,
            693134,
            None,
            None,
            500.0,
            9000.0,
            Some("Dune: Part Two".to_owned()),
            None,
            None,
            None,
        )
        .unwrap();

    let exported = state_a.export_app_backup().await.unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let state_b = AppState::for_app_data_dir(dir_b.path()).unwrap();
    state_b
        .save_watch_progress(
            MediaKind::Tv,
            209867,
            Some(1),
            Some(1),
            120.0,
            1440.0,
            Some("Frieren".to_owned()),
            None,
            None,
            None,
        )
        .unwrap();

    state_b
        .restore_app_backup(&exported.backup_json, false)
        .await
        .unwrap();
    let merged = state_b.list_watch_progress().unwrap();
    assert_eq!(merged.len(), 2);
    assert!(merged[0].updated_at >= merged[1].updated_at);
    let mut merged_keys: Vec<&str> = merged.iter().map(|entry| entry.key.as_str()).collect();
    merged_keys.sort_unstable();
    assert_eq!(merged_keys, vec!["movie:693134", "tv:209867:s1e1"]);

    state_b
        .restore_app_backup(&exported.backup_json, true)
        .await
        .unwrap();
    let replaced = state_b.list_watch_progress().unwrap();
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].key, "movie:693134");
}

#[tokio::test]
async fn test_app_state_shared_doh_resolver_rebuilds_and_tmdb_sqlite_cache_persists() {
    let tmdb_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/trending/all/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 101, "media_type": "movie", "backdrop_path": "/hero.jpg" }]
        })))
        .expect(1)
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trending/movie/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": [] })))
        .expect(1)
        .mount(&tmdb_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/trending/tv/day"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": [] })))
        .expect(1)
        .mount(&tmdb_server)
        .await;

    let app_dir = tempfile::tempdir().unwrap();
    let db_path = app_dir.path().join("streambert.db");
    let secrets = Arc::new(MemorySecretStore::new());

    let state = AppState::new(
        Storage::open(&db_path).unwrap(),
        Arc::clone(&secrets) as Arc<dyn streambert_core::secrets::SecretStore>,
        tmdb_server.uri(),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    // DoH disabled initially -> no shared DohResolver active.
    assert!(state.doh_resolver().is_none());

    // Enabling DoH creates a shared DohResolver.
    state
        .set_doh_settings(DohSettings {
            enabled: true,
            provider: DohProvider::Cloudflare,
            custom_url: String::new(),
        })
        .unwrap();
    let resolver_1 = state.doh_resolver().expect("DoH resolver should exist");

    // Populate TMDB SQLite cache.
    state.set_tmdb_token("tmdb-shared-tok").unwrap();
    let home_1 = state.fetch_home_trending().await.unwrap();
    assert_eq!(home_1.trending_all.len(), 1);

    // Changing DoH settings rebuilds the shared DohResolver and TmdbClient while preserving SQLite cache.
    state
        .set_doh_settings(DohSettings {
            enabled: true,
            provider: DohProvider::Quad9,
            custom_url: String::new(),
        })
        .unwrap();
    let resolver_2 = state
        .doh_resolver()
        .expect("rebuilt DoH resolver should exist");
    assert!(!Arc::ptr_eq(&resolver_1, &resolver_2));

    let home_2 = state.fetch_home_trending().await.unwrap();
    assert_eq!(home_2.trending_all.len(), 1);

    // A fresh AppState opening the same SQLite DB & token reuses the persisted TMDB cache.
    let restarted = AppState::new(
        Storage::open(&db_path).unwrap(),
        secrets,
        tmdb_server.uri(),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    let home_3 = restarted.fetch_home_trending().await.unwrap();
    assert_eq!(home_3.trending_all.len(), 1);

    // Disabling DoH clears the active shared DohResolver.
    state.set_doh_settings(DohSettings::default()).unwrap();
    assert!(state.doh_resolver().is_none());

    tmdb_server.verify().await;
    restarted.shutdown().await;
    state.shutdown().await;
}

#[tokio::test]
async fn test_diagnostic_logs_export_redacts_secrets_and_writes_snapshot() {
    let app_dir = tempfile::tempdir().unwrap();
    let logs_dir = app_dir.path().join("logs");
    std::fs::create_dir_all(&logs_dir).unwrap();
    std::fs::write(
        logs_dir.join("streambert.log"),
        "2026-12-09T12:00:00Z WARN streambert_desktop_lib::state: failed auth Bearer super_secret_jwt api_key=tmdb_secret_key\n",
    )
    .unwrap();

    let state = AppState::for_app_data_dir(app_dir.path()).unwrap();
    let exported = state.export_diagnostic_logs().await.unwrap();

    assert!(exported.file_count >= 1);
    assert!(exported.line_count >= 1);
    assert!(exported.file_name.starts_with("streambert-diagnostics-"));
    assert!(std::path::Path::new(&exported.saved_path).is_file());
    assert!(!exported.logs_text.contains("super_secret_jwt"));
    assert!(!exported.logs_text.contains("tmdb_secret_key"));
    assert!(exported.logs_text.contains("[REDACTED]"));

    state.shutdown().await;
}

#[tokio::test]
async fn test_event_emitter_emits_downloads_snapshot_and_oauth_completed() {
    use std::sync::Mutex;
    use streambert_core::secrets::MemorySecretStore;
    use streambert_desktop_lib::state::OAuthCompletedEvent;
    use streambert_downloads::{DownloadSettings, DownloadStatus, EnqueueDownloadRequest};
    use streambert_library::{OAuthEndpoints, SyncProvider};

    let download_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/event-test.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"EVENT_VIDEO".to_vec()))
        .mount(&download_server)
        .await;

    let oauth_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "mock-anilist-token",
            "token_type": "Bearer",
            "expires_in": 3600
        })))
        .mount(&oauth_server)
        .await;

    let app_dir = tempfile::tempdir().unwrap();
    let dl_dir = app_dir.path().join("downloads");
    let bin_dir = app_dir.path().join("bin");
    std::fs::create_dir_all(&dl_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();
    let ffmpeg_exe = bin_dir.join(if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    });
    std::fs::write(&ffmpeg_exe, b"stub-ffmpeg").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ffmpeg_exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let state = AppState::for_app_data_dir(app_dir.path()).unwrap();

    let events: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    state.set_event_emitter(Arc::new(move |name, payload| {
        events_cb.lock().unwrap().push((name.to_owned(), payload));
    }));

    state.ensure_ffmpeg().await.unwrap();
    {
        let guard = events.lock().unwrap();
        assert!(
            guard.iter().any(|(name, payload)| {
                name == "downloads://snapshot"
                    && payload["tools"]["ffmpeg_available"].as_bool() == Some(true)
            }),
            "expected ensure_ffmpeg to emit downloads://snapshot with ffmpeg_available=true"
        );
    }
    state.shutdown().await;

    let loopback_state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    let loopback_events: Arc<Mutex<Vec<(String, serde_json::Value)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let loopback_events_cb = Arc::clone(&loopback_events);
    loopback_state.set_event_emitter(Arc::new(move |name, payload| {
        loopback_events_cb
            .lock()
            .unwrap()
            .push((name.to_owned(), payload));
    }));

    let dl_dir_2 = app_dir.path().join("loopback-dl");
    std::fs::create_dir_all(&dl_dir_2).unwrap();
    loopback_state
        .update_download_settings(DownloadSettings {
            download_dir: dl_dir_2.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .unwrap();

    let job = loopback_state
        .enqueue_download(EnqueueDownloadRequest {
            title: "Event Download".to_owned(),
            url: format!("{}/event-test.mp4", download_server.uri()),
            referer: None,
            filename: Some("event_test.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let saw_completed_event = {
                let guard = loopback_events.lock().unwrap();
                guard.iter().any(|(name, payload)| {
                    name == "downloads://snapshot"
                        && payload["jobs"].as_array().is_some_and(|jobs| {
                            jobs.iter().any(|j| {
                                j["id"].as_str() == Some(job.id.as_str())
                                    && j["status"].as_str()
                                        == Some(DownloadStatus::Completed.as_str())
                            })
                        })
                })
            };
            if saw_completed_event {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("expected downloads://snapshot event for completed job");

    // Successful loopback OAuth emits oauth://completed { ok: true }.
    let started_ok = loopback_state
        .start_oauth_pkce_with_endpoints(
            SyncProvider::AniList,
            "client-1",
            OAuthEndpoints {
                authorize_url: format!("{}/oauth/authorize", oauth_server.uri()),
                token_url: format!("{}/oauth/token", oauth_server.uri()),
                api_url: oauth_server.uri(),
            },
        )
        .await
        .unwrap();
    let http_client = reqwest::Client::new();
    let cb_resp = http_client
        .get(format!(
            "{}?code=auth_ok_123&state={}",
            started_ok.redirect_uri, started_ok.state
        ))
        .send()
        .await
        .unwrap();
    assert!(cb_resp.status().is_success());

    let oauth_ok_event = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            {
                let guard = loopback_events.lock().unwrap();
                if let Some(event) = guard
                    .iter()
                    .filter(|(name, _)| name == "oauth://completed")
                    .filter_map(|(_, val)| {
                        serde_json::from_value::<OAuthCompletedEvent>(val.clone()).ok()
                    })
                    .find(|ev| ev.provider == SyncProvider::AniList)
                {
                    break event;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("expected oauth://completed success event");
    assert_eq!(
        oauth_ok_event,
        OAuthCompletedEvent {
            provider: SyncProvider::AniList,
            ok: true,
            error: None,
        }
    );

    // Failed loopback OAuth emits oauth://completed { ok: false, error: Some(...) }.
    let started_err = loopback_state
        .start_oauth_pkce(SyncProvider::Trakt, "client-2", None)
        .await
        .unwrap();
    let _ = http_client
        .get(format!(
            "{}?error=access_denied&state={}",
            started_err.redirect_uri, started_err.state
        ))
        .send()
        .await;

    let oauth_err_event = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            {
                let guard = loopback_events.lock().unwrap();
                if let Some(event) = guard
                    .iter()
                    .filter(|(name, _)| name == "oauth://completed")
                    .filter_map(|(_, val)| {
                        serde_json::from_value::<OAuthCompletedEvent>(val.clone()).ok()
                    })
                    .find(|ev| ev.provider == SyncProvider::Trakt)
                {
                    break event;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("expected Trakt oauth://completed failure event");
    assert!(!oauth_err_event.ok);
    assert!(oauth_err_event.error.is_some());

    loopback_state.shutdown().await;
}

#[tokio::test]
async fn test_bootstrap_reports_encrypted_file_fallback_when_keyring_unavailable() {
    use streambert_core::secrets::{
        FallbackSecretStore, FileSecretStore, SecretStore, SecretString,
    };

    struct UnavailableKeyring;
    impl SecretStore for UnavailableKeyring {
        fn get(&self, _key: &str) -> streambert_core::error::Result<Option<SecretString>> {
            Err(CoreError::SecretStore("os keyring locked".to_owned()))
        }
        fn set(&self, _key: &str, _value: &str) -> streambert_core::error::Result<()> {
            Err(CoreError::SecretStore("os keyring locked".to_owned()))
        }
        fn delete(&self, _key: &str) -> streambert_core::error::Result<()> {
            Err(CoreError::SecretStore("os keyring locked".to_owned()))
        }
    }

    let dir = tempfile::TempDir::new().unwrap();
    let secrets = Arc::new(FallbackSecretStore::new(
        UnavailableKeyring,
        FileSecretStore::new(dir.path().join(".secrets.json")),
    ));
    let storage = Storage::open_in_memory().unwrap();
    let state = AppState::new(
        storage,
        secrets,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    let boot = state.bootstrap().unwrap();
    assert_eq!(
        boot.secret_storage_backend,
        SecretStorageBackend::EncryptedFileFallback
    );

    let secret_value = "fallback-tmdb-token-secret";
    let updated = state.set_tmdb_token(secret_value).unwrap();
    assert!(updated.has_tmdb_token);
    assert_eq!(
        updated.secret_storage_backend,
        SecretStorageBackend::EncryptedFileFallback
    );
    assert!(!serde_json::to_string(&updated)
        .unwrap()
        .contains(secret_value));
}

#[tokio::test]
async fn test_stremio_streams_and_magnet_downloads_enforce_url_policy_and_privacy_filter() {
    use streambert_downloads::EnqueueDownloadRequest;

    let addon_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "org.streambert.magnetguard",
            "name": "Magnet Guard Addon",
            "version": "1.0.0",
            "resources": ["stream"],
            "types": ["movie"]
        })))
        .mount(&addon_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/stream/movie/tt15239678.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "streams": [
                {
                    "name": "P2P",
                    "title": "Dune Part Two 1080p\n🌱 80",
                    "infoHash": "0123456789abcdef0123456789abcdef01234567",
                    "sources": [
                        "tracker:http://127.0.0.1:8080/announce",
                        "tracker:http://169.254.169.254/latest/meta-data/",
                        "tracker:http://192.168.1.1/announce",
                        "tracker:udp://ads.doubleclick.net:1337/announce",
                        "tracker:https://sub.blocked.tracker.invalid/announce",
                        "tracker:udp://tracker.clean.example:1337/announce"
                    ]
                }
            ]
        })))
        .mount(&addon_server)
        .await;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
    )
    .unwrap();

    state
        .set_privacy_settings(PrivacyFilterSettings {
            enabled: true,
            custom_blocked_domains: vec![
                "blocked.tracker.invalid".to_owned(),
                "open.stealth.si".to_owned(),
            ],
        })
        .unwrap();

    state.add_stremio_addon(&addon_server.uri()).await.unwrap();
    let streams = state
        .fetch_stremio_streams(MediaKind::Movie, "tt15239678", None, None)
        .await
        .unwrap();
    assert_eq!(streams.len(), 1);
    let magnet = streams[0]
        .magnet_uri
        .as_deref()
        .expect("magnet URI must remain playable");
    assert!(magnet.contains("tracker.clean.example"));
    for stripped in [
        "127.0.0.1",
        "169.254.169.254",
        "192.168.1.1",
        "doubleclick.net",
        "blocked.tracker.invalid",
    ] {
        assert!(
            !magnet.contains(stripped),
            "Stremio magnet leaked {stripped}: {magnet}"
        );
    }

    let stats_after_stremio = state.get_privacy_stats().unwrap();
    assert_eq!(stats_after_stremio.blocked_total, 2);

    let dl_root = tempfile::tempdir().unwrap();
    state
        .update_download_settings(streambert_downloads::DownloadSettings {
            download_dir: dl_root.path().to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .unwrap();

    let queued = state
        .enqueue_download(EnqueueDownloadRequest {
            title: "Safe Magnet".to_owned(),
            url: concat!(
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
                "&tr=http%3A%2F%2F127.0.0.1%3A8080%2Fannounce",
                "&tr=http%3A%2F%2F169.254.169.254%2Flatest",
                "&tr=udp%3A%2F%2Fsub.blocked.tracker.invalid%3A1337%2Fannounce",
                "&tr=udp%3A%2F%2Ftracker.clean.example%3A1337%2Fannounce",
                "&ws=http%3A%2F%2F10.0.0.1%2Fseed.mkv",
                "&x.pe=127.0.0.1%3A6881"
            )
            .to_owned(),
            referer: None,
            filename: Some("safe-magnet.mkv".to_owned()),
            media_kind: Some(MediaKind::Movie),
            tmdb_id: Some(15239678),
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .unwrap();

    assert!(queued.url.contains("tracker.clean.example"));
    assert!(queued.url.contains("tracker.opentrackr.org"));
    for blocked in [
        "127.0.0.1",
        "169.254.169.254",
        "blocked.tracker.invalid",
        "open.stealth.si",
        "10.0.0.1",
        "x.pe",
    ] {
        assert!(
            !queued.url.contains(blocked),
            "queued magnet job kept {blocked}: {}",
            queued.url
        );
    }

    let stats_after_enqueue = state.get_privacy_stats().unwrap();
    assert_eq!(stats_after_enqueue.blocked_total, 3);

    state.shutdown().await;
}

#[tokio::test]
async fn test_open_download_folder_validates_completed_path_and_backup_preserves_new_settings() {
    use streambert_downloads::{DownloadStatus, EnqueueDownloadRequest};

    let app_dir = tempfile::tempdir().unwrap();
    let dl_dir = tempfile::tempdir().unwrap();
    let state = AppState::for_app_data_dir(app_dir.path()).unwrap();

    let updated = state
        .update_download_settings(streambert_downloads::DownloadSettings {
            download_dir: dl_dir.path().to_string_lossy().into_owned(),
            max_concurrent: 3,
            disk_quota_mb: 1024,
            speed_limit_kbps: 2048,
            auto_resume_on_startup: true,
        })
        .unwrap();
    assert_eq!(updated.speed_limit_kbps, 2048);
    assert!(updated.auto_resume_on_startup);

    // Enqueue a mock HTTP job and verify reveal rejects non-completed jobs, then accepts completed file.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/reveal.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"REVEAL_OK".to_vec()))
        .mount(&server)
        .await;

    let loopback_storage = Storage::open_in_memory().unwrap();
    let loopback_secrets = Arc::new(MemorySecretStore::new());
    let loopback_state = AppState::new(
        loopback_storage,
        loopback_secrets,
        server.uri(),
        server.uri(),
        server.uri(),
    )
    .unwrap();
    loopback_state
        .update_download_settings(streambert_downloads::DownloadSettings {
            download_dir: dl_dir.path().to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 512,
            auto_resume_on_startup: true,
        })
        .unwrap();

    let job = loopback_state
        .enqueue_download(EnqueueDownloadRequest {
            title: "Reveal Test".to_owned(),
            url: format!("{}/reveal.mp4", server.uri()),
            referer: None,
            filename: Some("reveal.mp4".to_owned()),
            media_kind: Some(MediaKind::Movie),
            tmdb_id: Some(1),
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .unwrap();

    // Missing job must fail.
    assert!(loopback_state
        .resolve_completed_download_path_for_reveal("missing-id")
        .is_err());

    // Wait for completion.
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let snap = loopback_state.get_downloads_snapshot().unwrap();
            if snap
                .jobs
                .iter()
                .any(|j| j.id == job.id && j.status == DownloadStatus::Completed)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("reveal test job did not complete");

    let resolved = loopback_state
        .resolve_completed_download_path_for_reveal(&job.id)
        .expect("completed job must resolve");
    assert!(resolved.is_file());
    #[cfg(target_os = "windows")]
    assert!(
        !resolved.to_string_lossy().starts_with(r"\\?\"),
        "verbatim prefix must be stripped: {:?}",
        resolved
    );

    // Export and restore backup in fresh state preserves speed_limit_kbps and auto_resume_on_startup.
    let exported = state.export_app_backup().await.unwrap();
    let app_dir_2 = tempfile::tempdir().unwrap();
    let state_2 = AppState::for_app_data_dir(app_dir_2.path()).unwrap();
    state_2
        .restore_app_backup(&exported.backup_json, true)
        .await
        .unwrap();
    let restored_dl = state_2.get_downloads_snapshot().unwrap().settings;
    assert_eq!(restored_dl.speed_limit_kbps, 2048);
    assert!(restored_dl.auto_resume_on_startup);

    loopback_state.shutdown().await;
    state.shutdown().await;
    state_2.shutdown().await;
}

#[tokio::test]
async fn test_active_download_count_tracks_queue_pause_and_resume() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/slow.mp4"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(vec![b'A'; 4096])
                .set_delay(std::time::Duration::from_secs(2)),
        )
        .mount(&server)
        .await;

    let app_dir = tempfile::tempdir().unwrap();
    let dl_dir = app_dir.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).unwrap();

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(storage, secrets, server.uri(), server.uri(), server.uri()).unwrap();
    state
        .update_download_settings(streambert_downloads::DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .unwrap();

    assert_eq!(state.active_download_count().unwrap(), 0);

    let job = state
        .enqueue_download(streambert_downloads::EnqueueDownloadRequest {
            title: "Active Count Test".to_owned(),
            url: format!("{}/slow.mp4", server.uri()),
            referer: None,
            filename: Some("slow.mp4".to_owned()),
            media_kind: Some(MediaKind::Movie),
            tmdb_id: Some(42),
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .unwrap();
    assert_eq!(state.active_download_count().unwrap(), 1);

    state.pause_download(&job.id).unwrap();
    assert_eq!(state.active_download_count().unwrap(), 0);

    state.resume_download(&job.id).unwrap();
    assert_eq!(state.active_download_count().unwrap(), 1);

    state.pause_all_downloads().unwrap();
    assert_eq!(state.active_download_count().unwrap(), 0);

    state.shutdown().await;
}

#[tokio::test]
async fn test_watch_completion_auto_updates_library_and_flushes_scrobbles() {
    use streambert_core::secrets::{SecretStore, ANILIST_TOKEN_KEY, TRAKT_TOKEN_KEY};
    use streambert_library::{LibraryStatus, ScrobbleSettings, SyncProvider};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ani-tok"))
        .and(body_string_contains("SaveMediaListEntry"))
        .and(body_string_contains("\"mediaId\":154587"))
        .and(body_string_contains("\"progress\":1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": { "SaveMediaListEntry": { "id": 1, "status": "CURRENT", "progress": 1, "score": 0 } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/sync/history"))
        .and(header("authorization", "Bearer trakt-tok"))
        .and(header("trakt-api-key", "trakt-cid"))
        .and(body_string_contains("\"tmdb\":209867"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "added": { "episodes": 1 }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    secrets.set(ANILIST_TOKEN_KEY, "ani-tok").unwrap();
    secrets.set(TRAKT_TOKEN_KEY, "trakt-tok").unwrap();
    secrets
        .set(
            &format!("{TRAKT_TOKEN_KEY}_meta"),
            &serde_json::json!({ "client_id": "trakt-cid" }).to_string(),
        )
        .unwrap();

    let state = AppState::new(storage, secrets, server.uri(), server.uri(), server.uri()).unwrap();
    let saved_settings = state
        .update_scrobble_settings(ScrobbleSettings {
            completion_threshold_pct: 85,
            auto_update_library: true,
            auto_scrobble_anilist: true,
            auto_scrobble_trakt: true,
        })
        .unwrap();
    assert_eq!(saved_settings.completion_threshold_pct, 85);

    // Below threshold (50%) -> does NOT create Library 2.0 entry or queue scrobbles.
    state
        .save_watch_progress_with_meta(
            MediaKind::Tv,
            209867,
            Some(1),
            Some(1),
            700.0,
            1400.0,
            Some("Frieren".to_owned()),
            Some("/frieren.jpg".to_owned()),
            None,
            Some("Ep 1".to_owned()),
            streambert_desktop_lib::state::WatchProgressSyncMeta {
                imdb_id: Some("tt22248376".to_owned()),
                anilist_id: Some(154587),
                is_anime: true,
                total_episodes: Some(28),
            },
        )
        .unwrap();
    assert!(state.get_library_entry("tmdb:tv:209867").unwrap().is_none());
    assert!(!state.has_pending_scrobbles());

    // Crossing threshold (90%) -> creates Library 2.0 entry and queues both AniList & Trakt.
    state
        .save_watch_progress_with_meta(
            MediaKind::Tv,
            209867,
            Some(1),
            Some(1),
            1260.0,
            1400.0,
            Some("Frieren".to_owned()),
            Some("/frieren.jpg".to_owned()),
            None,
            Some("Ep 1".to_owned()),
            streambert_desktop_lib::state::WatchProgressSyncMeta {
                imdb_id: Some("tt22248376".to_owned()),
                anilist_id: Some(154587),
                is_anime: true,
                total_episodes: Some(28),
            },
        )
        .unwrap();

    let lib_entry = state
        .get_library_entry("tmdb:tv:209867")
        .unwrap()
        .expect("Library 2.0 entry should be auto-created");
    assert_eq!(lib_entry.status, LibraryStatus::Watching);
    assert_eq!(lib_entry.episodes_watched, 1);
    assert!(state.has_pending_scrobbles());

    let ani_res = state
        .flush_scrobble_queue_with_endpoints(
            SyncProvider::AniList,
            "ani-cid",
            &format!("{}/graphql", server.uri()),
        )
        .await
        .unwrap();
    assert_eq!(ani_res.pushed, 1);

    let trakt_res = state
        .flush_scrobble_queue_with_endpoints(SyncProvider::Trakt, "trakt-cid", &server.uri())
        .await
        .unwrap();
    assert_eq!(trakt_res.pushed, 1);
    assert!(!state.has_pending_scrobbles());

    // Backup export & restore preserves ScrobbleSettings.
    let backup = state.export_app_backup().await.unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let state_b = AppState::for_app_data_dir(dir_b.path()).unwrap();
    state_b
        .restore_app_backup(&backup.backup_json, true)
        .await
        .unwrap();
    assert_eq!(state_b.get_scrobble_settings().unwrap(), saved_settings);

    server.verify().await;
    state.shutdown().await;
    state_b.shutdown().await;
}

#[tokio::test]
async fn test_auto_backup_schedule_gating_pruning_local_preview_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::for_app_data_dir(dir.path()).unwrap();

    let defaults = state.get_auto_backup_settings().await.unwrap();
    assert!(!defaults.enabled);
    assert_eq!(defaults.interval_hours, 24);
    assert_eq!(defaults.max_retained, 5);

    assert!(state
        .set_auto_backup_settings(AutoBackupSettings {
            enabled: true,
            interval_hours: 0,
            max_retained: 2,
        })
        .await
        .is_err());
    assert!(state
        .set_auto_backup_settings(AutoBackupSettings {
            enabled: true,
            interval_hours: 24,
            max_retained: 0,
        })
        .await
        .is_err());

    // Disabled by default: scheduled check must not create any snapshot.
    assert!(state.run_due_auto_backup().await.unwrap().is_none());

    // Seed old auto backups to verify pruning keeps only the newest `max_retained`.
    let backups_dir = dir.path().join("backups");
    std::fs::create_dir_all(&backups_dir).unwrap();
    for stale in [
        "streambert-auto-backup-2020-01-01T00-00-00_000.json",
        "streambert-auto-backup-2020-01-02T00-00-00_000.json",
        "streambert-auto-backup-2020-01-03T00-00-00_000.json",
    ] {
        std::fs::write(backups_dir.join(stale), "{}").unwrap();
    }
    let saved = state
        .set_auto_backup_settings(AutoBackupSettings {
            enabled: true,
            interval_hours: 24,
            max_retained: 2,
        })
        .await
        .unwrap();
    assert_eq!(saved.max_retained, 2);

    let created = state
        .run_due_auto_backup()
        .await
        .unwrap()
        .expect("first scheduled backup should be due");
    assert!(created.file_name.starts_with("streambert-auto-backup-"));
    assert!(std::path::Path::new(&created.saved_path).exists());
    let auto_files: Vec<String> = state
        .list_local_backups()
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.file_name)
        .filter(|n| n.starts_with("streambert-auto-backup-"))
        .collect();
    assert_eq!(
        auto_files.len(),
        2,
        "retention cap should prune old auto backups"
    );
    assert!(auto_files.contains(&created.file_name));
    assert!(!auto_files.contains(&"streambert-auto-backup-2020-01-01T00-00-00_000.json".to_owned()));

    // Same interval has not elapsed yet: second check is a no-op.
    assert!(state.run_due_auto_backup().await.unwrap().is_none());

    // Local preview validates the same v2 SHA-256 envelope before restore.
    let preview = state
        .preview_local_backup(&created.file_name)
        .await
        .unwrap();
    assert_eq!(preview.version, 2);
    assert!(preview.sha256_verified);
    assert_eq!(preview.library_entries_count, created.library_entries_count);
    assert_eq!(preview.collections_count, created.collections_count);
    assert_eq!(preview.settings_count, created.settings_count);
    assert_eq!(preview.watch_progress_count, 0);

    // Traversal/suspicious filenames are rejected for both preview and delete.
    for bad_name in [
        "../outside.json",
        "..\\outside.json",
        "sub/file.json",
        ".hidden.json",
        "not_json.txt",
        "missing.json",
    ] {
        assert!(
            state.preview_local_backup(bad_name).await.is_err(),
            "expected preview rejection for {bad_name:?}"
        );
        assert!(
            state.delete_local_backup(bad_name).await.is_err(),
            "expected delete rejection for {bad_name:?}"
        );
    }

    // Preview rejects tampered local payloads (checksum verification).
    let tampered_name = "streambert-full-backup-tampered.json";
    let mut tampered: serde_json::Value = serde_json::from_str(&created.backup_json).unwrap();
    tampered["data"]["settings"]["tmdb_language"] = json!("fr-FR");
    std::fs::write(
        backups_dir.join(tampered_name),
        serde_json::to_string(&tampered).unwrap(),
    )
    .unwrap();
    assert!(state.preview_local_backup(tampered_name).await.is_err());
    state.delete_local_backup(tampered_name).await.unwrap();

    // Delete removes the selected backup and rejects repeat deletion.
    state.delete_local_backup(&created.file_name).await.unwrap();
    assert!(!std::path::Path::new(&created.saved_path).exists());
    assert!(state.delete_local_backup(&created.file_name).await.is_err());

    state.shutdown().await;
}

#[tokio::test]
async fn test_tmdb_token_validation_accepts_v4_rejects_unauthorized_malformed_and_v3() {
    let valid_token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJlLWFkYWpkc2E";
    let unauthorized_token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI5OTk5In0.dW5hdXRob3JpemVkLXNpZw";

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/authentication"))
        .and(header("authorization", format!("Bearer {valid_token}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "success": true,
            "status_code": 25
        })))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/authentication"))
        .and(header(
            "authorization",
            format!("Bearer {unauthorized_token}"),
        ))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "success": false,
            "status_message": "Invalid API key: You must be granted a valid key."
        })))
        .expect(1)
        .mount(&server)
        .await;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        server.uri(),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    state.test_tmdb_token(Some(valid_token)).await.unwrap();
    assert!(
        !state.bootstrap().unwrap().has_tmdb_token,
        "explicit token validation must not persist the token"
    );

    let unauthorized = state
        .test_tmdb_token(Some(unauthorized_token))
        .await
        .unwrap_err();
    assert!(matches!(unauthorized, CoreError::Unauthorized(401)));

    let malformed = state.test_tmdb_token(Some("not-a-jwt")).await.unwrap_err();
    assert!(
        matches!(&malformed, CoreError::InvalidConfig(msg) if msg.contains("malformed")),
        "unexpected malformed error: {malformed:?}"
    );

    let v3_key = "0123456789abcdef0123456789abcdef";
    let v3 = state.test_tmdb_token(Some(v3_key)).await.unwrap_err();
    assert!(
        matches!(&v3, CoreError::InvalidConfig(msg) if msg.contains("v3") && msg.contains("v4")),
        "unexpected v3 error: {v3:?}"
    );

    let empty_err = state.test_tmdb_token(Some("   ")).await.unwrap_err();
    assert!(matches!(empty_err, CoreError::InvalidConfig(_)));

    // Omitted token falls back to the stored secret.
    state.set_tmdb_token(valid_token).unwrap();
    state.test_tmdb_token(None).await.unwrap();
    state.clear_tmdb_token().unwrap();

    server.verify().await;
}

#[tokio::test]
async fn test_oauth_session_health_metadata_and_backup_redaction() {
    use streambert_core::secrets::SecretStore;
    use streambert_library::{OAuthEndpoints, SyncProvider};

    let access_token = "secret-oauth-access-token-145";
    let refresh_token = "secret-oauth-refresh-token-145";

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": access_token,
            "refresh_token": refresh_token,
            "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/users/settings"))
        .and(header("trakt-api-key", "cid-health"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "user": { "username": "killywilly", "name": "killywilly" }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let storage = Storage::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let state = AppState::new(
        storage,
        Arc::clone(&secrets) as Arc<dyn SecretStore>,
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", server.uri()),
        token_url: format!("{}/oauth/token", server.uri()),
        api_url: server.uri(),
    };
    state
        .start_oauth_pkce_with_endpoints(SyncProvider::Trakt, "cid-health", endpoints)
        .await
        .unwrap();
    state
        .complete_oauth_code(SyncProvider::Trakt, "auth-code-health")
        .await
        .unwrap();

    let statuses = state.get_sync_statuses().unwrap();
    let trakt = statuses
        .iter()
        .find(|s| s.provider == SyncProvider::Trakt)
        .expect("trakt status");
    assert!(trakt.connected);
    assert_eq!(trakt.account_name.as_deref(), Some("killywilly"));
    assert!(trakt.has_refresh_token);
    assert!(!trakt.needs_reauth);
    assert!(trakt.expires_at.is_some_and(|exp| exp > 0));

    let statuses_json = serde_json::to_string(&statuses).unwrap();
    assert!(statuses_json.contains("killywilly"));
    assert!(!statuses_json.contains(access_token));
    assert!(!statuses_json.contains(refresh_token));

    let exported = state.export_app_backup().await.unwrap();
    assert!(!exported.backup_json.contains(access_token));
    assert!(!exported.backup_json.contains(refresh_token));
    assert!(!format!("{state:?}").contains(access_token));
    assert!(!format!("{state:?}").contains(refresh_token));

    state.shutdown().await;
    server.verify().await;
}
