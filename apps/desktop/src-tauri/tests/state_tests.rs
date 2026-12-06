use std::sync::Arc;

use serde_json::json;
use streambert_core::discover::{DiscoverMode, DiscoverSort, ExploreFilters, MediaKind, SearchTab};
use streambert_core::doh::{DohProvider, DohSettings};
use streambert_core::error::CoreError;
use streambert_core::secrets::MemorySecretStore;
use streambert_core::storage::Storage;
use streambert_desktop_lib::state::AppState;
use wiremock::matchers::{header, method, path, query_param};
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

    let mut final_status = queued.status;
    let mut final_path = queued.output_path.clone();
    for _ in 0..80 {
        let s = state.get_downloads_snapshot().unwrap();
        if let Some(job) = s.jobs.into_iter().find(|j| j.id == queued.id) {
            final_status = job.status;
            final_path = job.output_path;
            if final_status == streambert_downloads::DownloadStatus::Completed {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(final_status, streambert_downloads::DownloadStatus::Completed);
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
    state
        .add_entry_to_collection(&col.id, &entry.id)
        .unwrap();
    assert_eq!(state.list_custom_collections().unwrap()[0].entry_ids.len(), 1);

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
    assert_eq!(stats.custom_domains, vec!["tracker.custom.invalid".to_owned()]);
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
