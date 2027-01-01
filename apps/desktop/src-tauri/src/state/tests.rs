use std::sync::Arc;

use serde_json::json;
use streambert_core::catalog::anilist::DEFAULT_ANILIST_URL;
use streambert_core::catalog::tmdb::DEFAULT_TMDB_BASE;
use streambert_core::discover::MediaKind;
use streambert_core::doh::resolver::DEFAULT_PROBE_URL;
use streambert_core::secrets::{FileSecretStore, SecretStore};
use streambert_core::storage::Storage;
use streambert_downloads::DownloadSettings;
use tempfile::TempDir;

use super::AppState;

#[test]
fn test_tmdb_token_persists_locally_across_app_state_restarts_and_history_clears() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("streambert.db");
    let secrets_path = dir.path().join(".secrets.json");

    {
        let storage = Storage::open(&db_path).unwrap();
        let secrets: Arc<dyn SecretStore> = Arc::new(FileSecretStore::new(&secrets_path));
        let state = AppState::new(
            storage,
            secrets,
            DEFAULT_TMDB_BASE,
            DEFAULT_ANILIST_URL,
            DEFAULT_PROBE_URL,
        )
        .unwrap();
        assert!(!state.bootstrap().unwrap().has_tmdb_token);
        let updated = state.set_tmdb_token("local-persist-token").unwrap();
        assert!(updated.has_tmdb_token);

        state
            .save_watch_progress(
                MediaKind::Movie,
                693134,
                None,
                None,
                120.0,
                3600.0,
                Some("Dune: Part Two".to_owned()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(state.list_watch_progress().unwrap().len(), 1);
        assert!(state.clear_watch_progress().unwrap().is_empty());
    }

    let reopened_storage = Storage::open(&db_path).unwrap();
    let reopened_secrets: Arc<dyn SecretStore> = Arc::new(FileSecretStore::new(&secrets_path));
    let reopened = AppState::new(
        reopened_storage,
        reopened_secrets,
        DEFAULT_TMDB_BASE,
        DEFAULT_ANILIST_URL,
        DEFAULT_PROBE_URL,
    )
    .unwrap();
    assert!(
        reopened.bootstrap().unwrap().has_tmdb_token,
        "TMDB token should persist after AppState restart"
    );
    assert!(
        reopened.list_watch_progress().unwrap().is_empty(),
        "cleared watch history should stay empty"
    );
}

#[tokio::test]
async fn test_check_new_episodes_detects_only_newly_aired_unwatched_episodes() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    // Show 101: user watched S1 E1; last_episode_to_air is S1 E2 on 2026-12-01 (aired!) -> alerted.
    Mock::given(method("GET"))
        .and(path("/tv/101"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 101,
            "name": "Severance",
            "poster_path": "/sev.jpg",
            "backdrop_path": "/sev-bg.jpg",
            "number_of_episodes": 10,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 2,
                "name": "Half Loop",
                "air_date": "2026-12-01"
            },
            "next_episode_to_air": {
                "air_date": "2026-12-10"
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    // Show 102: user already watched S2 E5 == last_episode_to_air -> not alerted.
    Mock::given(method("GET"))
        .and(path("/tv/102"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 102,
            "name": "Caught Up Show",
            "number_of_episodes": 15,
            "last_episode_to_air": {
                "season_number": 2,
                "episode_number": 5,
                "name": "Finale",
                "air_date": "2026-11-20"
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let dir = TempDir::new().unwrap();
    let storage = Storage::open(dir.path().join("streambert.db")).unwrap();
    let secrets: Arc<dyn SecretStore> =
        Arc::new(FileSecretStore::new(dir.path().join(".secrets.json")));
    let state = AppState::new(
        storage,
        secrets,
        server.uri(),
        DEFAULT_ANILIST_URL,
        DEFAULT_PROBE_URL,
    )
    .unwrap();
    state.set_tmdb_token("test-token").unwrap();

    state
        .save_watch_progress(
            MediaKind::Tv,
            101,
            Some(1),
            Some(1),
            600.0,
            3000.0,
            Some("Severance".to_owned()),
            None,
            None,
            Some("Good News About Hell".to_owned()),
        )
        .unwrap();
    state
        .save_watch_progress(
            MediaKind::Tv,
            102,
            Some(2),
            Some(5),
            1000.0,
            2500.0,
            Some("Caught Up Show".to_owned()),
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
    assert_eq!(alerts[0].tmdb_id, 101);
    assert_eq!(alerts[0].season_number, 1);
    assert_eq!(alerts[0].episode_number, 2);
    assert_eq!(alerts[0].episode_name, "Half Loop");
    assert_eq!(alerts[0].next_air_date.as_deref(), Some("2026-12-10"));

    // Second call within TTL hits in-memory cache (expect(1) on mocks).
    let cached = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_060)
        .await
        .unwrap();
    assert_eq!(cached, alerts);
}

#[tokio::test]
async fn test_validate_local_media_path_blocks_custom_download_dir_p2p_and_allows_downloads() {
    let app_dir = TempDir::new().unwrap();
    let custom_dl_dir = TempDir::new().unwrap();

    let state = AppState::for_app_data_dir(app_dir.path()).unwrap();
    state
        .update_download_settings(DownloadSettings {
            download_dir: custom_dl_dir.path().to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .unwrap();

    let custom_p2p_dir = custom_dl_dir.path().join(".p2p").join("job-1");
    std::fs::create_dir_all(&custom_p2p_dir).unwrap();
    let custom_p2p_file = custom_p2p_dir.join("staging.mkv");
    std::fs::write(&custom_p2p_file, b"matroska").unwrap();

    let custom_ok_file = custom_dl_dir.path().join("episode.mp4");
    std::fs::write(&custom_ok_file, b"mp4").unwrap();

    let custom_nested_p2p_dir = custom_dl_dir
        .path()
        .join("subfolder")
        .join(".p2p")
        .join("job-3");
    std::fs::create_dir_all(&custom_nested_p2p_dir).unwrap();
    let custom_nested_p2p_file = custom_nested_p2p_dir.join("staging.mkv");
    std::fs::write(&custom_nested_p2p_file, b"matroska").unwrap();

    let default_nested_sub = app_dir.path().join("downloads").join("subfolder");
    let default_nested_p2p_dir = default_nested_sub.join(".p2p").join("job-nested");
    std::fs::create_dir_all(&default_nested_p2p_dir).unwrap();
    let default_nested_p2p_file = default_nested_p2p_dir.join("staging.mkv");
    let default_dotted_ok_file = default_nested_sub.join("show.p2p.mp4");
    std::fs::write(&default_nested_p2p_file, b"matroska").unwrap();
    std::fs::write(&default_dotted_ok_file, b"mp4").unwrap();

    let custom_p2p_err = state
        .validate_local_media_path(custom_p2p_file.to_str().unwrap())
        .expect_err("custom download_dir/.p2p file must be rejected");
    assert!(custom_p2p_err.to_string().contains("not permitted"));
    assert!(state
        .validate_local_media_path(custom_nested_p2p_file.to_str().unwrap())
        .expect_err("nested custom download_dir/subfolder/.p2p must be rejected")
        .to_string()
        .contains("not permitted"));
    assert!(state
        .validate_local_media_path(default_nested_p2p_file.to_str().unwrap())
        .expect_err("nested data_dir/downloads/subfolder/.p2p must be rejected")
        .to_string()
        .contains("not permitted"));
    assert!(state
        .validate_local_media_path(custom_ok_file.to_str().unwrap())
        .is_ok());
    assert!(state
        .validate_local_media_path(default_dotted_ok_file.to_str().unwrap())
        .is_ok());

    let db_file = app_dir.path().join("streambert.db");
    assert!(db_file.exists());
    let db_err = state
        .validate_local_media_path(db_file.to_str().unwrap())
        .expect_err("internal streambert.db must be rejected");
    assert!(db_err.to_string().contains("not permitted"));

    #[cfg(windows)]
    {
        let mixed_dl_dir = app_dir.path().join("Downloads");
        let mixed_p2p_dir = mixed_dl_dir.join(".P2P").join("job-2");
        std::fs::create_dir_all(&mixed_p2p_dir).unwrap();
        let mixed_ok_file = mixed_dl_dir.join("movie.mp4");
        let mixed_p2p_file = mixed_p2p_dir.join("staging.mkv");
        std::fs::write(&mixed_ok_file, b"mp4").unwrap();
        std::fs::write(&mixed_p2p_file, b"matroska").unwrap();

        let upper_app_dir =
            std::path::PathBuf::from(app_dir.path().to_string_lossy().to_ascii_uppercase());
        let case_state = AppState::for_app_data_dir(&upper_app_dir).unwrap();
        assert!(case_state
            .validate_local_media_path(mixed_ok_file.to_str().unwrap())
            .is_ok());
        assert!(case_state
            .validate_local_media_path(mixed_p2p_file.to_str().unwrap())
            .expect_err("case-mismatched .P2P under Downloads must be rejected")
            .to_string()
            .contains("not permitted"));
        assert!(case_state
            .validate_local_media_path(db_file.to_str().unwrap())
            .expect_err("case-mismatched internal streambert.db must be rejected")
            .to_string()
            .contains("not permitted"));
        case_state.shutdown().await;
    }

    #[cfg(not(windows))]
    {
        let default_dl_dir = app_dir.path().join("downloads");
        let default_p2p_dir = default_dl_dir.join(".p2p").join("job-2");
        std::fs::create_dir_all(&default_p2p_dir).unwrap();
        let default_ok_file = default_dl_dir.join("movie.mp4");
        let default_p2p_file = default_p2p_dir.join("staging.mkv");
        std::fs::write(&default_ok_file, b"mp4").unwrap();
        std::fs::write(&default_p2p_file, b"matroska").unwrap();

        assert!(state
            .validate_local_media_path(default_ok_file.to_str().unwrap())
            .is_ok());
        assert!(state
            .validate_local_media_path(default_p2p_file.to_str().unwrap())
            .expect_err("default downloads/.p2p must be rejected")
            .to_string()
            .contains("not permitted"));
    }

    state.shutdown().await;
}

#[tokio::test]
async fn register_local_media_registers_probed_audio_tracks_for_remux_copy() {
    let dir = TempDir::new().unwrap();
    let dl_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).unwrap();
    let ts_path = dl_dir.join("sample.ts");
    let mut ts_bytes = vec![0u8; 376];
    ts_bytes[0] = 0x47;
    ts_bytes[188] = 0x47;
    std::fs::write(&ts_path, &ts_bytes).unwrap();

    let fake_ffmpeg = if cfg!(target_os = "windows") {
        let p = dir.path().join("ffmpeg_mock.cmd");
        std::fs::write(
            &p,
            "@echo off\r\necho %* | findstr /C:\"-analyzeduration\" >nul\r\nif %errorlevel%==0 (\r\n  1>&2 echo Duration: 00:10:00.00, start: 0.000000, bitrate: 1500 kb/s\r\n  1>&2 echo Stream #0:0: Video: h264, yuv420p, 1920x1080\r\n  1>&2 echo Stream #0:1^(eng^): Audio: aac, 48000 Hz, stereo, fltp\r\n  1>&2 echo Stream #0:2^(jpn^): Audio: eac3, 48000 Hz, 5.1, fltp\r\n  exit /b 1\r\n)\r\necho %*\r\n",
        )
        .unwrap();
        p
    } else {
        let p = dir.path().join("ffmpeg_mock.sh");
        std::fs::write(
            &p,
            "#!/bin/sh\ncase \"$*\" in\n  *-analyzeduration*)\n    printf 'Duration: 00:10:00.00, start: 0.000000, bitrate: 1500 kb/s\\nStream #0:0: Video: h264, yuv420p, 1920x1080\\nStream #0:1(eng): Audio: aac, 48000 Hz, stereo, fltp\\nStream #0:2(jpn): Audio: eac3, 48000 Hz, 5.1, fltp\\n' 1>&2\n    exit 1\n    ;;\nesac\nprintf '%s\\n' \"$*\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    };

    let state = AppState::for_app_data_dir(dir.path()).unwrap();
    let server = state.ensure_media_server().await.unwrap();
    server.set_ffmpeg_bin(fake_ffmpeg);

    let reg = state
        .register_local_media(ts_path.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(reg.audio_tracks.len(), 2);
    assert_eq!(reg.audio_tracks[0].codec, "aac");
    assert_eq!(reg.audio_tracks[1].codec, "eac3");

    let remux_base = reg.remux_url.as_deref().unwrap();
    let client = reqwest::Client::new();

    let copy_resp = client
        .get(format!("{remux_base}?audio=0"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(copy_resp.contains("-c:a copy"), "got: {copy_resp}");
    assert!(
        copy_resp.contains("-bsf:a aac_adtstoasc"),
        "got: {copy_resp}"
    );

    let transcode_resp = client
        .get(format!("{remux_base}?audio=1"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        transcode_resp.contains("-c:a aac -ac 2 -b:a 192k"),
        "got: {transcode_resp}"
    );
    assert!(
        !transcode_resp.contains("-bsf:a aac_adtstoasc"),
        "got: {transcode_resp}"
    );

    state.shutdown().await;
}

#[tokio::test]
async fn test_launch_external_player_does_not_skip_privacy_filter_for_spoofed_local_origin() {
    let dir = TempDir::new().unwrap();
    let state = AppState::for_app_data_dir(dir.path()).unwrap();
    let server = state.ensure_media_server().await.unwrap();
    let origin = server.base_url();
    // String starts with the loopback media origin, but the parsed host is a
    // built-in blocked tracker domain. It must still go through the privacy filter.
    let spoofed = format!("{origin}@doubleclick.net/stream/example\t.mp4");
    let err = state
        .launch_external_player(
            streambert_media::external::ExternalPlayerKind::Mpv,
            &spoofed,
            None,
            None,
            None,
        )
        .expect_err("spoofed local-origin URL targeting a blocked domain must be rejected");
    assert!(
        err.to_string().contains("privacy filter"),
        "unexpected error: {err}"
    );
    state.shutdown().await;
}

#[tokio::test]
async fn shutdown_cancels_and_joins_tracked_background_tasks() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use streambert_core::secrets::MemorySecretStore;
    use tokio::sync::Notify;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    let started = Arc::new(Notify::new());
    let stopped = Arc::new(AtomicBool::new(false));
    let task_state = state.clone();
    let started_task = Arc::clone(&started);
    let stopped_task = Arc::clone(&stopped);
    let spawned = state.spawn_background_task(async move {
        let mut shutdown_rx = task_state.background_shutdown.subscribe();
        started_task.notify_one();
        tokio::select! {
            _ = shutdown_rx.changed() => {}
            _ = std::future::pending::<()>() => {}
        }
        stopped_task.store(true, Ordering::SeqCst);
    });
    assert!(
        spawned,
        "background task should be registered before shutdown"
    );

    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("background task should start");
    assert_eq!(state.background_tasks.lock().unwrap().len(), 1);

    tokio::time::timeout(Duration::from_secs(2), state.shutdown())
        .await
        .expect("shutdown must join tracked background tasks promptly");
    assert!(stopped.load(Ordering::SeqCst));
    assert!(state.background_tasks.lock().unwrap().is_empty());
}

#[tokio::test]
async fn startup_scrobble_flush_is_tracked_by_shutdown() {
    use crate::state::WatchProgressSyncMeta;
    use std::sync::Arc;
    use std::time::Duration;
    use streambert_core::secrets::MemorySecretStore;
    use streambert_library::ScrobbleSettings;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    state
        .update_scrobble_settings(ScrobbleSettings {
            completion_threshold_pct: 85,
            auto_update_library: true,
            auto_scrobble_anilist: true,
            auto_scrobble_trakt: true,
        })
        .unwrap();
    state
        .save_watch_progress_with_meta(
            MediaKind::Tv,
            209867,
            Some(1),
            Some(1),
            1260.0,
            1400.0,
            Some("Frieren".to_owned()),
            None,
            None,
            Some("Ep 1".to_owned()),
            WatchProgressSyncMeta::default(),
        )
        .unwrap();
    assert!(state.has_pending_scrobbles());

    state.spawn_startup_scrobble_flush();
    assert_eq!(
        state.background_tasks.lock().unwrap().len(),
        1,
        "startup scrobble flush must be registered as a background task"
    );
    tokio::time::timeout(Duration::from_secs(2), state.shutdown())
        .await
        .expect("shutdown must join startup scrobble flush");
    assert!(state.background_tasks.lock().unwrap().is_empty());
}

#[tokio::test]
async fn oauth_completion_watcher_is_tracked_and_gated_by_shutdown_signal() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use streambert_core::secrets::MemorySecretStore;
    use streambert_library::{OAuthEndpoints, SyncProvider};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(250))
                .set_body_json(json!({
                    "access_token": "late-oauth-token",
                    "expires_in": 3600
                })),
        )
        .mount(&server)
        .await;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    state.set_event_emitter(Arc::new(move |name, _| {
        events_cb.lock().unwrap().push(name.to_owned());
    }));

    let endpoints = OAuthEndpoints {
        authorize_url: format!("{}/oauth/authorize", server.uri()),
        token_url: format!("{}/oauth/token", server.uri()),
        api_url: server.uri(),
    };
    let started = state
        .start_oauth_pkce_with_endpoints(SyncProvider::AniList, "client-id", endpoints)
        .await
        .unwrap();
    assert_eq!(
        state.background_tasks.lock().unwrap().len(),
        1,
        "OAuth completion watcher must be registered as a background task"
    );

    let callback = reqwest::Client::new()
        .get(format!(
            "{}?code=late-code&state={}",
            started.redirect_uri, started.state
        ))
        .send()
        .await
        .unwrap();
    assert!(callback.status().is_success());

    // Signal shutdown while the token exchange is still in flight. The watcher
    // must observe the shutdown signal instead of emitting oauth://completed.
    let _ = state.background_shutdown.send_replace(true);
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(
        !events
            .lock()
            .unwrap()
            .iter()
            .any(|name| name == "oauth://completed"),
        "OAuth watcher must not emit after shutdown starts"
    );

    tokio::time::timeout(Duration::from_secs(2), state.shutdown())
        .await
        .expect("shutdown must join OAuth watcher promptly");
    assert!(state.background_tasks.lock().unwrap().is_empty());
}

#[tokio::test]
async fn magnet_watcher_is_tracked_joined_on_shutdown_and_rejected_after_shutdown() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use streambert_core::secrets::MemorySecretStore;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    let emitted = Arc::new(AtomicUsize::new(0));
    let emitted_cb = Arc::clone(&emitted);
    state.set_event_emitter(Arc::new(move |_, _| {
        emitted_cb.fetch_add(1, Ordering::SeqCst);
    }));

    state.spawn_magnet_watcher("token-before-shutdown".to_owned());
    assert_eq!(
        state.magnet_watchers.lock().unwrap().len(),
        1,
        "magnet watcher must be tracked with a joinable handle"
    );

    tokio::time::timeout(Duration::from_secs(2), state.shutdown())
        .await
        .expect("shutdown must join magnet watcher promptly");
    assert!(
        state.magnet_watchers.lock().unwrap().is_empty(),
        "shutdown must drain magnet watchers"
    );
    assert_eq!(
        emitted.load(Ordering::SeqCst),
        0,
        "watcher must not emit magnet status after shutdown"
    );

    state.spawn_magnet_watcher("token-after-shutdown".to_owned());
    assert!(
        state.magnet_watchers.lock().unwrap().is_empty(),
        "magnet watcher must be rejected once shutdown has begun"
    );
}

#[tokio::test]
async fn emit_event_allows_pre_shutdown_and_suppresses_post_shutdown_events() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use streambert_core::secrets::MemorySecretStore;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    let emitted = Arc::new(AtomicUsize::new(0));
    let emitted_cb = Arc::clone(&emitted);
    state.set_event_emitter(Arc::new(move |_, _| {
        emitted_cb.fetch_add(1, Ordering::SeqCst);
    }));

    state.emit_event("test://before-shutdown", json!({"ok": true}));
    assert_eq!(
        emitted.load(Ordering::SeqCst),
        1,
        "emit_event must deliver events before shutdown"
    );

    state.shutdown().await;
    state.emit_event("test://after-shutdown", json!({"ok": false}));
    assert_eq!(
        emitted.load(Ordering::SeqCst),
        1,
        "emit_event must suppress events after shutdown begins"
    );
}

#[tokio::test]
async fn downloads_snapshot_bridge_respects_shutdown_guard() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use streambert_core::secrets::MemorySecretStore;

    let state = AppState::new(
        Storage::open_in_memory().unwrap(),
        Arc::new(MemorySecretStore::new()),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();
    let emitted = Arc::new(AtomicUsize::new(0));
    let emitted_cb = Arc::clone(&emitted);
    state.set_event_emitter(Arc::new(move |_, _| {
        emitted_cb.fetch_add(1, Ordering::SeqCst);
    }));

    state.downloads.notify_snapshot();
    assert_eq!(
        emitted.load(Ordering::SeqCst),
        1,
        "download snapshot bridge must emit before shutdown"
    );

    state.shutdown().await;
    assert_eq!(
        emitted.load(Ordering::SeqCst),
        1,
        "download snapshot bridge must not emit while shutdown tears down"
    );
    state.downloads.notify_snapshot();
    assert_eq!(
        emitted.load(Ordering::SeqCst),
        1,
        "download snapshot bridge must suppress snapshots after shutdown"
    );
}

#[test]
fn tmdb_token_mutations_preserve_secret_and_cache_when_cache_delete_fails() {
    use super::TMDB_TOKEN_KEY;
    use chrono::Utc;
    use streambert_core::catalog::tmdb::TMDB_CACHE_KEY_PREFIX;

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("streambert.db");
    let storage = Storage::open(&db_path).unwrap();
    let secrets: Arc<dyn SecretStore> =
        Arc::new(streambert_core::secrets::MemorySecretStore::new());
    let state = AppState::new(
        storage.clone(),
        Arc::clone(&secrets),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
    )
    .unwrap();

    state.set_tmdb_token("old-token-1234567890").unwrap();
    let cache_key = format!("{TMDB_CACHE_KEY_PREFIX}trending");
    storage
        .set_cache(
            &cache_key,
            "{\"cached\":true}",
            Utc::now().timestamp() + 3600,
        )
        .unwrap();

    let raw = rusqlite::Connection::open(&db_path).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER block_cache_delete
         BEFORE DELETE ON cache_entries
         BEGIN
             SELECT RAISE(ABORT, 'cache delete blocked');
         END;",
    )
    .unwrap();

    assert!(
        state.set_tmdb_token("new-token-abcdefghij").is_err(),
        "cache deletion failure must fail the token update"
    );
    assert_eq!(
        secrets
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(|s| s.expose().to_owned()),
        Some("old-token-1234567890".to_owned()),
        "stored token must remain unchanged when cache deletion fails"
    );
    assert!(
        storage.get_cache_entry(&cache_key).unwrap().is_some(),
        "cache entry must remain when deletion failed"
    );
    assert!(
        state.require_tmdb().is_ok(),
        "active TMDB client must remain usable after failed token update"
    );

    assert!(
        state.clear_tmdb_token().is_err(),
        "cache deletion failure must fail token clearing"
    );
    assert_eq!(
        secrets
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(|s| s.expose().to_owned()),
        Some("old-token-1234567890".to_owned()),
        "stored token must not be deleted when cache deletion fails"
    );
    assert!(
        state.bootstrap().unwrap().has_tmdb_token,
        "bootstrap must still report the stored token"
    );
    assert!(
        state.require_tmdb().is_ok(),
        "active TMDB client must remain available after failed clear"
    );

    raw.execute_batch("DROP TRIGGER block_cache_delete;")
        .unwrap();
    state.set_tmdb_token("new-token-abcdefghij").unwrap();
    assert!(
        storage.get_cache_entry(&cache_key).unwrap().is_none(),
        "successful token update must clear cached TMDB responses"
    );
    assert_eq!(
        secrets
            .get(TMDB_TOKEN_KEY)
            .unwrap()
            .as_ref()
            .map(|s| s.expose().to_owned()),
        Some("new-token-abcdefghij".to_owned())
    );
    state.clear_tmdb_token().unwrap();
    assert!(secrets.get(TMDB_TOKEN_KEY).unwrap().is_none());
    assert!(!state.bootstrap().unwrap().has_tmdb_token);
    assert!(state.require_tmdb().is_err());
}

#[tokio::test]
async fn new_episodes_storage_read_error_is_propagated_and_not_cached() {
    use streambert_core::secrets::MemorySecretStore;
    use streambert_core::url_guard::UrlPolicy;
    use streambert_downloads::DownloadStore;
    use streambert_library::{LibraryStatus, LibraryStore, UpsertLibraryEntryRequest};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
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
        .mount(&server)
        .await;

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("streambert.db");
    let library_db_path = dir.path().join("library.db");
    let storage = Storage::open(&db_path).unwrap();
    let library_store = LibraryStore::open(&library_db_path).unwrap();
    let state = AppState::init_with_data_dir(
        storage,
        Arc::new(MemorySecretStore::new()),
        server.uri(),
        "http://127.0.0.1:9",
        "http://127.0.0.1:9",
        DownloadStore::open_in_memory().unwrap(),
        library_store,
        dir.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    state.set_tmdb_token("test-token").unwrap();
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

    let raw_library = rusqlite::Connection::open(&library_db_path).unwrap();
    raw_library
        .execute_batch("ALTER TABLE library_entries RENAME TO library_entries_offline;")
        .unwrap();
    let library_err = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_000)
        .await
        .expect_err("library storage read failure must be propagated");
    assert!(
        library_err.to_string().contains("storage"),
        "unexpected library read error: {library_err}"
    );
    assert!(
        state.new_episodes_cache.try_read().unwrap().is_none(),
        "library read failure must not cache an empty alert list"
    );
    raw_library
        .execute_batch("ALTER TABLE library_entries_offline RENAME TO library_entries;")
        .unwrap();

    let raw_storage = rusqlite::Connection::open(&db_path).unwrap();
    raw_storage
        .execute_batch("ALTER TABLE watch_progress RENAME TO watch_progress_offline;")
        .unwrap();
    let progress_err = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_010)
        .await
        .expect_err("watch-progress storage read failure must be propagated");
    assert!(
        progress_err.to_string().contains("storage"),
        "unexpected watch-progress read error: {progress_err}"
    );
    assert!(
        state.new_episodes_cache.try_read().unwrap().is_none(),
        "watch-progress read failure must not cache an empty alert list"
    );
    raw_storage
        .execute_batch("ALTER TABLE watch_progress_offline RENAME TO watch_progress;")
        .unwrap();

    let alerts = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_020)
        .await
        .unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].tmdb_id, 201);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    state.shutdown().await;
}

#[tokio::test]
async fn new_episodes_partial_tmdb_failure_is_not_cached() {
    use streambert_core::secrets::MemorySecretStore;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tv/101"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/101"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 101,
            "name": "Flaky Show",
            "number_of_episodes": 10,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 2,
                "name": "Half Loop",
                "air_date": "2026-12-01"
            }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tv/201"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 201,
            "name": "Healthy Show",
            "number_of_episodes": 5,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 3,
                "name": "Episode Three",
                "air_date": "2026-12-01"
            }
        })))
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
    state.set_tmdb_token("test-token").unwrap();
    state
        .save_watch_progress(
            MediaKind::Tv,
            101,
            Some(1),
            Some(1),
            120.0,
            1800.0,
            Some("Flaky Show".to_owned()),
            None,
            None,
            None,
        )
        .unwrap();
    state
        .save_watch_progress(
            MediaKind::Tv,
            201,
            Some(1),
            Some(1),
            120.0,
            1800.0,
            Some("Healthy Show".to_owned()),
            None,
            None,
            None,
        )
        .unwrap();

    let partial = state
        .check_new_episodes_on_date(true, "2026-12-07", 1_796_550_000)
        .await
        .unwrap();
    assert_eq!(partial.len(), 1);
    assert_eq!(partial[0].tmdb_id, 201);
    assert!(
        state.new_episodes_cache.try_read().unwrap().is_none(),
        "partial TMDB failure must not populate the new-episodes cache"
    );

    let retried = state
        .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_010)
        .await
        .unwrap();
    let ids: Vec<u64> = retried.iter().map(|alert| alert.tmdb_id).collect();
    assert!(ids.contains(&101), "failed show must be retried: {ids:?}");
    assert!(ids.contains(&201), "healthy show must remain: {ids:?}");
    assert_eq!(retried.len(), 2);
    assert_eq!(
        server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|req| req.url.path() == "/tv/101")
            .count(),
        2,
        "failed TMDB fetch must be retried instead of serving a cached partial list"
    );
    state.shutdown().await;
}

#[tokio::test]
async fn new_episodes_import_invalidates_cached_alerts() {
    use streambert_core::secrets::MemorySecretStore;
    use streambert_library::ImportFormat;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tv/301"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 301,
            "name": "Import Show",
            "number_of_episodes": 5,
            "last_episode_to_air": {
                "season_number": 1,
                "episode_number": 3,
                "name": "Episode Three",
                "air_date": "2026-12-01"
            }
        })))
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
    state.set_tmdb_token("test-token").unwrap();
    state
        .save_watch_progress(
            MediaKind::Tv,
            301,
            Some(1),
            Some(1),
            120.0,
            1800.0,
            Some("Import Show".to_owned()),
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
    assert!(state.new_episodes_cache.try_read().unwrap().is_some());

    let imdb_csv = "Const,Your Rating,Title,Title Type,Runtime (mins),Genres\n\
        tt15239678,9,\"Dune: Part Two\",movie,166,\"Action\"\n";
    state
        .import_library_file(ImportFormat::ImdbCsv, imdb_csv)
        .unwrap();
    assert!(
        state.new_episodes_cache.try_read().unwrap().is_none(),
        "import_library_file must invalidate cached new-episode alerts"
    );
    state.shutdown().await;
}
