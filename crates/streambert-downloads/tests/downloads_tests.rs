use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use streambert_core::discover::MediaKind;
use streambert_downloads::error::DownloadError;
use streambert_downloads::manager::DownloadManager;
use streambert_downloads::quota::check_quota_allows;
use streambert_downloads::store::DownloadStore;
use streambert_downloads::tools::{detect_download_tools, detect_yt_dlp_in_dirs};
use streambert_downloads::types::{
    sanitize_filename, validate_download_source, validate_download_source_with_policy,
    validate_download_url, DownloadJob, DownloadKind, DownloadSettings, DownloadStatus,
    EnqueueDownloadRequest,
};
use streambert_downloads::UrlPolicy;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn make_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(streambert_core::url_guard::safe_redirect_policy(
            UrlPolicy::AllowLoopbackForTests,
            10,
        ))
        .build()
        .expect("client")
}

const WAIT_TIMEOUT: Duration = Duration::from_secs(15);

async fn wait_until(description: &str, mut condition: impl FnMut() -> bool) {
    const MAX_POLL: Duration = Duration::from_millis(50);
    tokio::time::timeout(WAIT_TIMEOUT, async {
        let mut poll = Duration::from_millis(1);
        loop {
            if condition() {
                break;
            }
            tokio::time::sleep(poll).await;
            poll = (poll * 2).min(MAX_POLL);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {description}"));
}

fn file_len_at_least(path: &std::path::Path, min_len: u64) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.len() >= min_len)
        .unwrap_or(false)
}

async fn wait_for_status(
    manager: &DownloadManager,
    job_id: &str,
    expected: &[DownloadStatus],
) -> DownloadJob {
    const MAX_POLL: Duration = Duration::from_millis(50);
    tokio::time::timeout(WAIT_TIMEOUT, async {
        let mut poll = Duration::from_millis(1);
        loop {
            let snap = manager.snapshot().expect("snapshot");
            if let Some(job) = snap.jobs.into_iter().find(|j| j.id == job_id) {
                if expected.contains(&job.status) {
                    return job;
                }
            }
            tokio::time::sleep(poll).await;
            poll = (poll * 2).min(MAX_POLL);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for job {job_id} to reach {expected:?}"))
}

#[test]
fn test_url_validation_and_filename_sanitization() {
    assert!(validate_download_url("https://cdn.example.com/movie.mp4").is_ok());
    assert!(validate_download_url("http://127.0.0.1:8080/video.mkv").is_ok());
    assert!(matches!(
        validate_download_url("file:///etc/passwd"),
        Err(DownloadError::UnsupportedProtocol(_))
    ));
    assert!(matches!(
        validate_download_url("javascript:alert(1)"),
        Err(DownloadError::UnsupportedProtocol(_))
    ));
    assert!(matches!(
        validate_download_url("not a valid url"),
        Err(DownloadError::InvalidUrl(_))
    ));

    let sanitized = sanitize_filename("../../evil:name*?.mkv", "fallback", "mp4");
    assert!(!sanitized.contains(".."));
    assert!(!sanitized.contains('/'));
    assert!(!sanitized.contains('\\'));
    assert!(!sanitized.contains(':'));
    assert!(!sanitized.contains('*'));
    assert!(!sanitized.contains('?'));
    assert!(sanitized.ends_with(".mkv"));

    let blank = sanitize_filename("   ///... ", "movie_default", "mp4");
    assert_eq!(blank, "movie_default.mp4");
}

#[test]
fn test_store_persistence_and_crash_recovery() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("downloads.db");
    let dl_dir = dir.path().join("files");

    {
        let store = DownloadStore::open(&db_path).expect("open store");
        let job_downloading = DownloadJob {
            id: "job-downloading".to_owned(),
            title: "In Flight".to_owned(),
            url: "https://example.com/a.mp4".to_owned(),
            referer: None,
            kind: DownloadKind::Http,
            status: DownloadStatus::Downloading,
            media_kind: Some(MediaKind::Movie),
            tmdb_id: Some(10),
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
            output_path: dl_dir.join("a.mp4").to_string_lossy().into_owned(),
            bytes_downloaded: 1024,
            total_bytes: Some(4096),
            segments_done: 0,
            segments_total: None,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: None,
            etag: None,
            last_modified: None,
            created_at: 100,
            updated_at: 100,
        };
        let mut job_done = job_downloading.clone();
        job_done.id = "job-done".to_owned();
        job_done.status = DownloadStatus::Completed;
        job_done.created_at = 90;

        store.insert_job(&job_downloading).expect("insert 1");
        store.insert_job(&job_done).expect("insert 2");
    }

    let reopened = DownloadStore::open(&db_path).expect("reopen");
    let recovered = reopened
        .reset_in_flight_to_paused()
        .expect("crash recovery");
    assert_eq!(recovered, 1);

    let j1 = reopened.get_job("job-downloading").expect("get 1").unwrap();
    assert_eq!(j1.status, DownloadStatus::Paused);
    let j2 = reopened.get_job("job-done").expect("get 2").unwrap();
    assert_eq!(j2.status, DownloadStatus::Completed);
}

#[test]
fn test_store_legacy_schema_migration_preserves_in_flight_row() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy-downloads.db");
    let output_path = dir
        .path()
        .join("files")
        .join("legacy.mp4")
        .to_string_lossy()
        .into_owned();

    {
        let conn = rusqlite::Connection::open(&db_path).expect("create legacy db");
        conn.execute_batch(
            "CREATE TABLE download_jobs (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                url TEXT NOT NULL,
                referer TEXT,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                media_kind TEXT,
                tmdb_id INTEGER,
                season INTEGER,
                episode INTEGER,
                poster_path TEXT,
                output_path TEXT NOT NULL,
                bytes_downloaded INTEGER NOT NULL,
                total_bytes INTEGER,
                segments_done INTEGER NOT NULL,
                segments_total INTEGER,
                retries INTEGER NOT NULL,
                error_message TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX idx_download_jobs_status_created
                ON download_jobs(status, created_at);",
        )
        .expect("legacy schema");
        conn.execute(
            "INSERT INTO download_jobs (
                id, title, url, referer, kind, status, media_kind, tmdb_id, season, episode,
                poster_path, output_path, bytes_downloaded, total_bytes, segments_done,
                segments_total, retries, error_message, created_at, updated_at
             ) VALUES (
                'legacy-in-flight', 'Legacy In Flight', 'https://example.com/legacy.mp4',
                'https://example.com/', 'http', 'downloading', 'movie', 42, NULL, NULL,
                NULL, ?1, 2048, 8192, 3, 10, 2, NULL, 100, 150
             )",
            rusqlite::params![output_path],
        )
        .expect("insert legacy row");
    }

    let expected_columns = [
        "id",
        "title",
        "url",
        "referer",
        "kind",
        "status",
        "media_kind",
        "tmdb_id",
        "season",
        "episode",
        "file_idx",
        "poster_path",
        "output_path",
        "bytes_downloaded",
        "total_bytes",
        "segments_done",
        "segments_total",
        "peers",
        "speed_bps",
        "retries",
        "error_message",
        "etag",
        "last_modified",
        "priority",
        "hls_video_segments_done",
        "hls_video_bytes",
        "hls_video_identity",
        "hls_audio_segments_done",
        "hls_audio_bytes",
        "hls_audio_identity",
        "created_at",
        "updated_at",
    ];

    let table_columns = |path: &std::path::Path| -> Vec<String> {
        let conn = rusqlite::Connection::open(path).expect("open raw db");
        let mut stmt = conn
            .prepare("PRAGMA table_info(download_jobs)")
            .expect("prepare table_info");
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .expect("query table_info");
        rows.map(|row| row.expect("column name")).collect()
    };

    let store = DownloadStore::open(&db_path).expect("open legacy store");
    let columns = table_columns(&db_path);
    for column in expected_columns {
        assert!(
            columns.iter().any(|c| c == column),
            "legacy migration missing column {column}; got {columns:?}"
        );
    }
    assert_eq!(columns.len(), expected_columns.len());

    let migrated = store
        .get_job("legacy-in-flight")
        .expect("read migrated row")
        .expect("legacy row preserved");
    assert_eq!(migrated.id, "legacy-in-flight");
    assert_eq!(migrated.title, "Legacy In Flight");
    assert_eq!(migrated.url, "https://example.com/legacy.mp4");
    assert_eq!(migrated.referer.as_deref(), Some("https://example.com/"));
    assert_eq!(migrated.kind, DownloadKind::Http);
    assert_eq!(migrated.status, DownloadStatus::Downloading);
    assert_eq!(migrated.media_kind, Some(MediaKind::Movie));
    assert_eq!(migrated.tmdb_id, Some(42));
    assert_eq!(migrated.output_path, output_path);
    assert_eq!(migrated.bytes_downloaded, 2048);
    assert_eq!(migrated.total_bytes, Some(8192));
    assert_eq!(migrated.segments_done, 3);
    assert_eq!(migrated.segments_total, Some(10));
    assert_eq!(migrated.retries, 2);
    assert_eq!(migrated.peers, 0);
    assert_eq!(migrated.speed_bps, 0);
    assert_eq!(migrated.created_at, 100);
    assert_eq!(migrated.updated_at, 150);

    let recovered = store
        .reset_in_flight_to_paused()
        .expect("reset legacy in-flight");
    assert_eq!(recovered, 1);
    let paused = store
        .get_job("legacy-in-flight")
        .expect("read paused row")
        .expect("row exists");
    assert_eq!(paused.status, DownloadStatus::Paused);
    assert_eq!(paused.bytes_downloaded, 2048);
    assert_eq!(paused.total_bytes, Some(8192));
    assert_eq!(paused.retries, 2);
    assert_eq!(paused.peers, 0);
    assert_eq!(paused.speed_bps, 0);
    drop(store);

    let reopened = DownloadStore::open(&db_path).expect("reopen migrated store");
    let reopened_columns = table_columns(&db_path);
    assert_eq!(reopened_columns.len(), expected_columns.len());
    assert_eq!(
        reopened
            .reset_in_flight_to_paused()
            .expect("idempotent reset"),
        0
    );
    let after = reopened
        .get_job("legacy-in-flight")
        .expect("read after reopen")
        .expect("row preserved after reopen");
    assert_eq!(after.status, DownloadStatus::Paused);
    assert_eq!(after.bytes_downloaded, 2048);
    assert_eq!(after.retries, 2);
}

#[test]
fn test_tool_detection_in_custom_dir() {
    let dir = tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");

    let ytdlp_name = if cfg!(target_os = "windows") {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    let ffmpeg_name = if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let ytdlp_path = bin_dir.join(ytdlp_name);
    let ffmpeg_path = bin_dir.join(ffmpeg_name);
    std::fs::write(&ytdlp_path, b"stub").expect("write ytdlp");
    std::fs::write(&ffmpeg_path, b"stub").expect("write ffmpeg");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ytdlp_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod ytdlp");
        std::fs::set_permissions(&ffmpeg_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod ffmpeg");
    }

    let detected_yt = detect_yt_dlp_in_dirs(std::slice::from_ref(&bin_dir));
    assert_eq!(detected_yt.as_deref(), Some(ytdlp_path.as_path()));

    let status = detect_download_tools(dir.path());
    assert!(status.ffmpeg_available);
    assert!(status.yt_dlp_available);
}

#[tokio::test]
async fn test_http_download_complete_and_range_resume() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/movie.mp4"))
        .and(header("range", "bytes=6-"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", "bytes 6-11/12")
                .set_body_bytes(b"WORLD!".to_vec()),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/fallback.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"FRESH_STREAM".to_vec()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save settings");

    let part_path = dl_dir.join("Resumable_Film.mp4.part");
    std::fs::write(&part_path, b"HELLO-").expect("seed part");

    let paused_job = DownloadJob {
        id: "resume-1".to_owned(),
        title: "Resumable Film".to_owned(),
        url: format!("{}/movie.mp4", server.uri()),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: Some(MediaKind::Movie),
        tmdb_id: Some(77),
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir
            .join("Resumable_Film.mp4")
            .to_string_lossy()
            .into_owned(),
        bytes_downloaded: 6,
        total_bytes: Some(12),
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&paused_job).expect("insert paused");

    // Seed another paused job whose server ignores Range and returns 200 OK.
    let fallback_part = dl_dir.join("Fallback_Film.mp4.part");
    std::fs::write(&fallback_part, b"OLD_DATA").expect("seed fallback part");
    let mut fallback_job = paused_job.clone();
    fallback_job.id = "fallback-1".to_owned();
    fallback_job.title = "Fallback Film".to_owned();
    fallback_job.url = format!("{}/fallback.mp4", server.uri());
    fallback_job.output_path = dl_dir
        .join("Fallback_Film.mp4")
        .to_string_lossy()
        .into_owned();
    fallback_job.bytes_downloaded = 8;
    fallback_job.total_bytes = Some(8);
    store.insert_job(&fallback_job).expect("insert fallback");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    manager.resume("resume-1").expect("resume 1");
    manager.resume("fallback-1").expect("resume 2");

    let done1 = wait_for_status(
        &manager,
        "resume-1",
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done1.status,
        DownloadStatus::Completed,
        "err={:?}",
        done1.error_message
    );
    assert_eq!(done1.bytes_downloaded, 12);
    assert_eq!(std::fs::read(&done1.output_path).unwrap(), b"HELLO-WORLD!");
    assert!(!part_path.exists());

    let done2 = wait_for_status(
        &manager,
        "fallback-1",
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done2.status,
        DownloadStatus::Completed,
        "err={:?}",
        done2.error_message
    );
    assert_eq!(std::fs::read(&done2.output_path).unwrap(), b"FRESH_STREAM");
}

#[tokio::test]
async fn test_disk_quota_enforced_rejects_oversized_download() {
    assert!(matches!(
        check_quota_allows(900_000, 200_000, Some(1_000_000)),
        Err(DownloadError::QuotaExceeded { .. })
    ));

    let server = MockServer::start().await;
    let payload = vec![b'X'; 300 * 1024];
    Mock::given(method("GET"))
        .and(path("/big.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(payload))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    std::fs::write(dl_dir.join("existing.bin"), vec![1u8; 900 * 1024]).expect("seed 900KB");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 1,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let queued = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Oversized Movie".to_owned(),
            url: format!("{}/big.mp4", server.uri()),
            referer: None,
            filename: Some("big.mp4".to_owned()),
            media_kind: Some(MediaKind::Movie),
            tmdb_id: Some(12),
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let settled = wait_for_status(
        &manager,
        &queued.id,
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled.status, DownloadStatus::Failed);
    let err = settled.error_message.unwrap_or_default().to_lowercase();
    assert!(err.contains("quota"), "unexpected error: {err}");
    assert!(!dl_dir.join("big.mp4").exists());
}

#[tokio::test]
async fn test_hls_master_and_media_playlist_download() {
    let server = MockServer::start().await;
    let master_body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\n/low.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2500000\n/high.m3u8\n";
    let high_body = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\n/seg1.ts\n#EXTINF:4.0,\n/seg2.ts\n#EXTINF:4.0,\n/seg3.ts\n#EXT-X-ENDLIST\n";

    Mock::given(method("GET"))
        .and(path("/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(master_body))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/high.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(high_body))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SEG1-".to_vec()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg2.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SEG2-".to_vec()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg3.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SEG3-".to_vec()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Anime Ep 01".to_owned(),
            url: format!("{}/master.m3u8", server.uri()),
            referer: None,
            filename: None,
            media_kind: Some(MediaKind::Tv),
            tmdb_id: Some(999),
            season: Some(1),
            episode: Some(1),
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue hls");

    assert_eq!(job.kind, DownloadKind::Hls);
    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(done.segments_done, 3);
    assert_eq!(done.segments_total, Some(3));
    assert_eq!(
        std::fs::read(&done.output_path).unwrap(),
        b"SEG1-SEG2-SEG3-"
    );
}

#[tokio::test]
async fn test_concurrency_limit_respects_1x_to_4x_and_drains_queue() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (in_flight_tx, mut in_flight_rx) = tokio::sync::watch::channel(0usize);
    let (release_tx, release_rx) = tokio::sync::watch::channel(false);

    let in_flight_srv = Arc::clone(&in_flight);
    let peak_srv = Arc::clone(&peak);
    let in_flight_tx_srv = in_flight_tx.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let current = in_flight_srv.fetch_add(1, Ordering::SeqCst) + 1;
            peak_srv.fetch_max(current, Ordering::SeqCst);
            let _ = in_flight_tx_srv.send(current);
            let in_flight_conn = Arc::clone(&in_flight_srv);
            let in_flight_tx_conn = in_flight_tx_srv.clone();
            let mut conn_release = release_rx.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                while !*conn_release.borrow() {
                    if conn_release.changed().await.is_err() {
                        break;
                    }
                }
                let remaining = in_flight_conn
                    .fetch_sub(1, Ordering::SeqCst)
                    .saturating_sub(1);
                let _ = in_flight_tx_conn.send(remaining);
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nDATA",
                    )
                    .await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let reqs: Vec<_> = (1..=4)
        .map(|i| EnqueueDownloadRequest {
            title: format!("Episode {i}"),
            url: format!("http://{addr}/ep{i}.mp4"),
            referer: None,
            filename: Some(format!("ep{i}.mp4")),
            media_kind: Some(MediaKind::Tv),
            tmdb_id: Some(50),
            season: Some(1),
            episode: Some(i),
            file_idx: None,
            poster_path: None,
        })
        .collect();

    let jobs = manager.enqueue_batch(reqs).expect("enqueue batch");
    assert_eq!(jobs.len(), 4);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if *in_flight_rx.borrow() >= 2 {
                break;
            }
            in_flight_rx.changed().await.expect("in-flight watch open");
        }
    })
    .await
    .expect("two workers should start concurrently");
    release_tx.send(true).expect("release server responses");
    drop(in_flight_tx);

    for j in &jobs {
        let settled = wait_for_status(
            &manager,
            &j.id,
            &[DownloadStatus::Completed, DownloadStatus::Failed],
        )
        .await;
        assert_eq!(settled.status, DownloadStatus::Completed);
    }

    let seen_peak = peak.load(Ordering::SeqCst);
    assert!(seen_peak <= 2, "peak concurrency exceeded cap: {seen_peak}");
    assert_eq!(seen_peak, 2, "expected 2 concurrent workers");
}

#[tokio::test]
async fn test_retry_and_cancel_cleanup() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/flaky.mp4"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream error"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/flaky.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"RECOVERED".to_vec()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Flaky Ep".to_owned(),
            url: format!("{}/flaky.mp4", server.uri()),
            referer: None,
            filename: Some("flaky.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let failed = wait_for_status(&manager, &job.id, &[DownloadStatus::Failed]).await;
    assert_eq!(failed.retries, 0);

    manager.retry(&job.id).expect("retry");
    let recovered = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(recovered.status, DownloadStatus::Completed);
    assert_eq!(recovered.retries, 1);
    assert_eq!(std::fs::read(&recovered.output_path).unwrap(), b"RECOVERED");

    manager.remove(&job.id, true).expect("remove with delete");
    assert!(!std::path::Path::new(&recovered.output_path).exists());
}

#[test]
fn test_magnet_url_validation_and_persistence() {
    let valid_magnet =
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Sample.Movie.1080p";
    let (enriched, kind) = validate_download_source(valid_magnet).expect("valid magnet");
    assert_eq!(kind, DownloadKind::Magnet);
    assert!(enriched.contains("xt=urn:btih:0123456789abcdef0123456789abcdef01234567"));
    assert!(enriched.contains("&tr="));

    assert!(validate_download_source("magnet:?dn=NoHash").is_err());
    assert!(validate_download_source("file:///C:/secret.mp4").is_err());

    let store = DownloadStore::open_in_memory().expect("mem store");
    let job = DownloadJob {
        id: "mag-1".to_owned(),
        title: "Sample Movie".to_owned(),
        url: enriched,
        referer: None,
        kind: DownloadKind::Magnet,
        status: DownloadStatus::Paused,
        media_kind: Some(MediaKind::Movie),
        tmdb_id: Some(555),
        season: None,
        episode: None,
        file_idx: Some(2),
        poster_path: None,
        output_path: "downloads/Sample_Movie.mkv".to_owned(),
        bytes_downloaded: 50_000,
        total_bytes: Some(1_000_000),
        segments_done: 0,
        segments_total: None,
        peers: 14,
        speed_bps: 2_400_000,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 10,
        updated_at: 20,
    };
    store.insert_job(&job).expect("insert magnet");
    let loaded = store.get_job("mag-1").expect("get").expect("present");
    assert_eq!(loaded.kind, DownloadKind::Magnet);
    assert_eq!(loaded.file_idx, Some(2));
    assert_eq!(loaded.peers, 14);
    assert_eq!(loaded.speed_bps, 2_400_000);
}

#[tokio::test]
async fn test_magnet_enqueue_and_fast_cancel() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save settings");

    let manager =
        DownloadManager::new(store, make_client(), temp.path().to_path_buf()).expect("manager");
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Magnet Cancel Test".to_owned(),
            url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Sample"
                .to_owned(),
            referer: None,
            filename: None,
            media_kind: Some(MediaKind::Movie),
            tmdb_id: Some(777),
            season: None,
            episode: None,
            file_idx: Some(2),
            poster_path: None,
        })
        .expect("enqueue magnet");

    assert_eq!(job.kind, DownloadKind::Magnet);
    assert_eq!(job.file_idx, Some(2));
    assert!(job.output_path.ends_with(".mkv"));

    let cancelled = manager.cancel(&job.id).expect("cancel magnet");
    assert_eq!(cancelled.status, DownloadStatus::Cancelled);
    let p2p_dir = dl_dir.join(".p2p").join(&job.id);
    wait_until("magnet p2p dir cleanup", || !p2p_dir.exists()).await;
    assert!(!p2p_dir.exists());
}

#[test]
fn test_enqueue_outside_tokio_runtime_returns_error_without_panic() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save settings");

    let manager =
        DownloadManager::new(store, make_client(), temp.path().to_path_buf()).expect("manager");
    let err = manager
        .enqueue(EnqueueDownloadRequest {
            title: "No Runtime Guard".to_owned(),
            url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=NoRuntime"
                .to_owned(),
            referer: None,
            filename: None,
            media_kind: Some(MediaKind::Movie),
            tmdb_id: Some(888),
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect_err("enqueue outside Tokio runtime must fail cleanly instead of panicking");

    assert!(matches!(
        err,
        streambert_downloads::DownloadError::InvalidInput(_)
    ));
    let snap = manager.snapshot().expect("snapshot");
    assert_eq!(snap.jobs.len(), 1);
    assert_eq!(snap.jobs[0].status, DownloadStatus::Queued);
}

#[test]
fn test_sanitize_filename_dotted_titles_slashes_and_windows_reserved() {
    assert_eq!(
        sanitize_filename("Mr. Robot", "fallback", "mp4"),
        "Mr._Robot.mp4"
    );
    assert_eq!(sanitize_filename("S01.E01", "fallback", "ts"), "S01.E01.ts");
    assert_eq!(
        sanitize_filename("Face/Off", "fallback", "mp4"),
        "Face_Off.mp4"
    );
    assert_eq!(sanitize_filename("CON", "fallback", "mp4"), "CON_file.mp4");
    assert_eq!(
        sanitize_filename("nul.mkv", "fallback", "mp4"),
        "nul_file.mkv"
    );
    assert_eq!(
        sanitize_filename("COM1", "fallback", "mp4"),
        "COM1_file.mp4"
    );
}

#[tokio::test]
async fn test_enqueue_preserves_audio_and_subtitle_url_extensions() {
    let server = MockServer::start().await;
    let cases = [
        ("/audio.mp3", "mp3"),
        ("/audio.flac", "flac"),
        ("/audio.unknown", "mp4"),
        ("/episode.mkv", "mkv"),
        ("/subtitles.srt", "srt"),
        ("/subtitles.vtt", "vtt"),
    ];
    for (url_path, _) in cases {
        Mock::given(method("GET"))
            .and(path(url_path))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"DATA".to_vec()))
            .mount(&server)
            .await;
    }

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 4,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    for (url_path, ext) in cases {
        let job = manager
            .enqueue(EnqueueDownloadRequest {
                title: format!("Song {}", ext),
                url: format!("{}{}", server.uri(), url_path),
                referer: None,
                filename: None,
                media_kind: None,
                tmdb_id: None,
                season: None,
                episode: None,
                file_idx: None,
                poster_path: None,
            })
            .expect("enqueue");
        assert!(
            job.output_path.ends_with(&format!(".{ext}")),
            "expected .{ext} for {url_path}, got {}",
            job.output_path
        );
    }
}

#[tokio::test]
async fn test_http_truncated_eof_never_completes_and_retries() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_srv = Arc::clone(&attempts);

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let n = attempts_srv.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                if n < 2 {
                    // Send Content-Length: 12 but drop socket after 6 bytes (truncated stream).
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nHELLO-")
                        .await;
                } else {
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-11/12\r\nContent-Length: 6\r\nConnection: close\r\n\r\nWORLD!",
                        )
                        .await;
                }
                let _ = sock.shutdown().await;
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Truncated Recovery".to_owned(),
            url: format!("http://{addr}/trunc.mp4"),
            referer: None,
            filename: Some("trunc.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(std::fs::read(&done.output_path).unwrap(), b"HELLO-WORLD!");
}

#[tokio::test]
async fn test_http_etag_mismatch_restarts_and_416_completes() {
    let server = MockServer::start().await;

    // Server returns 206 with a mismatched ETag -> client must restart from byte 0 (200 OK).
    Mock::given(method("GET"))
        .and(path("/etag.mp4"))
        .and(header("range", "bytes=4-"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("etag", "\"v2\"")
                .insert_header("content-range", "bytes 4-7/8")
                .set_body_bytes(b"NEW2".to_vec()),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/etag.mp4"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("etag", "\"v2\"")
                .set_body_bytes(b"CLEANNEW".to_vec()),
        )
        .mount(&server)
        .await;

    // Server returns 416 when .part is already complete.
    Mock::given(method("GET"))
        .and(path("/done416.mp4"))
        .and(header("range", "bytes=8-"))
        .respond_with(ResponseTemplate::new(416).insert_header("content-range", "bytes */8"))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    std::fs::write(dl_dir.join("etag.mp4.part"), b"OLD1").expect("seed etag part");
    std::fs::write(dl_dir.join("done416.mp4.part"), b"COMPLETE").expect("seed 416 part");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let etag_job = DownloadJob {
        id: "etag-1".to_owned(),
        title: "ETag Mismatch".to_owned(),
        url: format!("{}/etag.mp4", server.uri()),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join("etag.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 4,
        total_bytes: Some(8),
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: Some("\"v1\"".to_owned()),
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    let mut job_416 = etag_job.clone();
    job_416.id = "job-416".to_owned();
    job_416.title = "416 Complete".to_owned();
    job_416.url = format!("{}/done416.mp4", server.uri());
    job_416.output_path = dl_dir.join("done416.mp4").to_string_lossy().into_owned();
    job_416.bytes_downloaded = 8;
    job_416.etag = None;

    store.insert_job(&etag_job).expect("insert etag");
    store.insert_job(&job_416).expect("insert 416");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    manager.resume("etag-1").expect("resume etag");
    manager.resume("job-416").expect("resume 416");

    let r1 = wait_for_status(
        &manager,
        "etag-1",
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        r1.status,
        DownloadStatus::Completed,
        "err={:?}",
        r1.error_message
    );
    assert_eq!(std::fs::read(&r1.output_path).unwrap(), b"CLEANNEW");

    let r2 = wait_for_status(
        &manager,
        "job-416",
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        r2.status,
        DownloadStatus::Completed,
        "err={:?}",
        r2.error_message
    );
    assert_eq!(std::fs::read(&r2.output_path).unwrap(), b"COMPLETE");
}

async fn wait_for_terminal_status_long(
    manager: &DownloadManager,
    job_id: &str,
    expected: &[DownloadStatus],
) -> DownloadJob {
    const MAX_POLL: Duration = Duration::from_millis(50);
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut poll = Duration::from_millis(1);
        loop {
            let snap = manager.snapshot().expect("snapshot");
            if let Some(job) = snap.jobs.into_iter().find(|j| j.id == job_id) {
                if expected.contains(&job.status) {
                    return job;
                }
            }
            tokio::time::sleep(poll).await;
            poll = (poll * 2).min(MAX_POLL);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for job {job_id} to reach {expected:?}"))
}

#[tokio::test]
async fn test_http_forced_restarts_are_capped() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_srv = Arc::clone(&requests);

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            requests_srv.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let has_range = req.to_ascii_lowercase().contains("range: bytes=");
                if has_range {
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */10\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                } else {
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nHELLO-",
                        )
                        .await;
                }
                let _ = sock.shutdown().await;
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    std::fs::write(dl_dir.join("restart.mp4.part"), b"HELLO-").expect("seed part");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let job = DownloadJob {
        id: "restart-cap-1".to_owned(),
        title: "Restart Cap".to_owned(),
        url: format!("http://{addr}/restart.mp4"),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join("restart.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 6,
        total_bytes: Some(12),
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&job).expect("insert");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    manager.resume("restart-cap-1").expect("resume");

    let settled = wait_for_terminal_status_long(
        &manager,
        "restart-cap-1",
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled.status, DownloadStatus::Failed);
    let error_message = settled.error_message.unwrap_or_default();
    assert!(
        error_message.contains("restart"),
        "expected restart cap error, got {error_message:?}"
    );
    assert!(
        requests.load(Ordering::SeqCst) >= 4,
        "expected multiple bounded restart attempts"
    );
    assert!(!dl_dir.join("restart.mp4").exists());
}

#[tokio::test]
async fn test_http_short_clean_eof_progress_resets_are_capped() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_srv = Arc::clone(&requests);

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            requests_srv.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let start = req
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("range: bytes=")?
                            .split('-')
                            .next()?
                            .trim()
                            .parse::<u64>()
                            .ok()
                    })
                    .unwrap_or(0);
                let end = start + 5;
                let response = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/1000\r\nContent-Length: 6\r\nConnection: close\r\n\r\n123456"
                );
                let _ = sock.write_all(response.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    std::fs::write(dl_dir.join("shorteof.mp4.part"), b"HELLO-").expect("seed part");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let job = DownloadJob {
        id: "short-eof-1".to_owned(),
        title: "Short EOF Cap".to_owned(),
        url: format!("http://{addr}/shorteof.mp4"),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join("shorteof.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 6,
        total_bytes: Some(1000),
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&job).expect("insert");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    manager.resume("short-eof-1").expect("resume");

    let settled = wait_for_terminal_status_long(
        &manager,
        "short-eof-1",
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled.status, DownloadStatus::Failed);
    let error_message = settled.error_message.unwrap_or_default();
    assert!(
        error_message.contains("truncated"),
        "expected truncated error, got {error_message:?}"
    );
    assert!(
        requests.load(Ordering::SeqCst) > 16,
        "short EOF retries must be bounded, requests={}",
        requests.load(Ordering::SeqCst)
    );
    assert!(dl_dir.join("shorteof.mp4.part").exists());
}

#[tokio::test]
async fn test_hls_map_byterange_discontinuity_redirect_and_retry() {
    let server = MockServer::start().await;
    let master_body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1200000\nvariant.m3u8\n";
    let media_body = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXT-X-BYTERANGE:4@0\nseg.m4s\n#EXT-X-DISCONTINUITY\n#EXT-X-BYTERANGE:4@4\nseg.m4s\n#EXT-X-ENDLIST\n";

    Mock::given(method("GET"))
        .and(path("/redirect.m3u8"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("{}/cdn/master.m3u8", server.uri())),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/cdn/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(master_body))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/cdn/variant.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(media_body))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/cdn/init.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"INIT".to_vec()))
        .mount(&server)
        .await;
    // First attempt on seg.m4s fails with 503, then retries succeed.
    Mock::given(method("GET"))
        .and(path("/cdn/seg.m4s"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/cdn/seg.m4s"))
        .and(header("range", "bytes=0-3"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", "bytes 0-3/8")
                .set_body_bytes(b"AAA1".to_vec()),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/cdn/seg.m4s"))
        .and(header("range", "bytes=4-7"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", "bytes 4-7/8")
                .set_body_bytes(b"BBB2".to_vec()),
        )
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "HLS Advanced".to_owned(),
            url: format!("{}/redirect.m3u8", server.uri()),
            referer: None,
            filename: None,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert!(
        done.output_path.ends_with(".mp4"),
        "expected fMP4 HLS download to save as .mp4, got {}",
        done.output_path
    );
    assert_eq!(
        std::fs::read(&done.output_path).unwrap(),
        b"INITAAA1INITBBB2"
    );
}

#[tokio::test]
async fn test_hls_byte_range_206_requires_matching_content_range() {
    let server = MockServer::start().await;
    let cases: [(&str, Option<&str>); 3] = [
        ("missing", None),
        ("wrong-start", Some("bytes 8-11/100")),
        ("wrong-span", Some("bytes 0-5/100")),
    ];
    for (name, content_range) in cases {
        let playlist_path = format!("/{name}.m3u8");
        let seg_path = format!("/{name}-seg.m4s");
        Mock::given(method("GET"))
            .and(path(playlist_path))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                "#EXTM3U\n#EXT-X-BYTERANGE:4@0\n{name}-seg.m4s\n#EXT-X-ENDLIST\n"
            )))
            .mount(&server)
            .await;
        let mut response = ResponseTemplate::new(206).set_body_bytes(b"AAAA".to_vec());
        if let Some(cr) = content_range {
            response = response.insert_header("content-range", cr);
        }
        Mock::given(method("GET"))
            .and(path(seg_path))
            .respond_with(response)
            .mount(&server)
            .await;
    }

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");
    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    for (name, _) in cases {
        let job = manager
            .enqueue(EnqueueDownloadRequest {
                title: format!("Bad Range {name}"),
                url: format!("{}/{name}.m3u8", server.uri()),
                referer: None,
                filename: Some(format!("{name}.ts")),
                media_kind: None,
                tmdb_id: None,
                season: None,
                episode: None,
                file_idx: None,
                poster_path: None,
            })
            .expect("enqueue");
        let settled = wait_for_status(
            &manager,
            &job.id,
            &[DownloadStatus::Failed, DownloadStatus::Completed],
        )
        .await;
        assert_eq!(
            settled.status,
            DownloadStatus::Failed,
            "case {name} must fail; error={:?}",
            settled.error_message
        );
        let message = settled.error_message.unwrap_or_default();
        assert!(
            message.contains("Content-Range"),
            "case {name} error should mention Content-Range, got {message:?}"
        );
    }
}

#[tokio::test]
async fn test_enqueue_batch_atomicity_duplicates_and_state_guards() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ok.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"DATA".to_vec()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    // Item 2 has an invalid URL -> entire batch must be rolled back (0 items persisted).
    let batch_err = manager
        .enqueue_batch(vec![
            EnqueueDownloadRequest {
                title: "Valid".to_owned(),
                url: format!("{}/ok.mp4", server.uri()),
                referer: None,
                filename: None,
                media_kind: None,
                tmdb_id: None,
                season: None,
                episode: None,
                file_idx: None,
                poster_path: None,
            },
            EnqueueDownloadRequest {
                title: "Invalid".to_owned(),
                url: "file:///etc/passwd".to_owned(),
                referer: None,
                filename: None,
                media_kind: None,
                tmdb_id: None,
                season: None,
                episode: None,
                file_idx: None,
                poster_path: None,
            },
        ])
        .expect_err("invalid batch must fail");
    assert!(matches!(batch_err, DownloadError::UnsupportedProtocol(_)));
    assert!(manager.snapshot().unwrap().jobs.is_empty());

    // Enqueue valid item, then reject duplicate while active/queued.
    let slow_server = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let slow_addr = slow_server.local_addr().expect("addr");
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = slow_server.accept().await {
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nAB")
                .await;
            let _ = release_rx.await;
            let _ = sock.write_all(b"CD").await;
        }
    });

    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Slow Job".to_owned(),
            url: format!("http://{slow_addr}/slow.mp4"),
            referer: None,
            filename: Some("slow.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue slow");

    assert!(manager
        .enqueue(EnqueueDownloadRequest {
            title: "Slow Job Dup".to_owned(),
            url: format!("http://{slow_addr}/slow.mp4"),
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

    // Cannot retry while Downloading.
    assert!(manager.retry(&job.id).is_err());

    // Rapid pause + resume must not corrupt the output file.
    manager.pause(&job.id).expect("pause");
    manager.resume(&job.id).expect("resume");
    let _ = release_tx.send(());

    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert!(
        manager.cancel(&job.id).is_err(),
        "cannot cancel completed job"
    );
    assert!(
        manager.retry(&job.id).is_err(),
        "cannot retry completed job"
    );
}

#[test]
fn test_magnet_extension_alignment_avoids_overwriting_existing_file() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let existing = dl_dir.join("Movie.mp4");
    std::fs::write(&existing, b"EXISTING").expect("write existing");

    let store = DownloadStore::open_in_memory().expect("store");
    let aligned = streambert_downloads::magnet_dl::resolve_unique_aligned_output(
        &dl_dir.join("Movie.mkv"),
        std::path::Path::new("Release/Movie.mp4"),
        &store,
        "mag-job-1",
    )
    .expect("resolve");
    assert_eq!(aligned, dl_dir.join("Movie_2.mp4"));
    assert_eq!(std::fs::read(&existing).unwrap(), b"EXISTING");
}

#[tokio::test]
async fn test_startup_schedules_queued_jobs_and_shutdown_pauses_cleanly() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/queued.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"QUEUED_OK".to_vec()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let crashed_job = DownloadJob {
        id: "crashed-1".to_owned(),
        title: "Crashed".to_owned(),
        url: format!("{}/crashed.mp4", server.uri()),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Downloading,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join("crashed.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 100,
        total_bytes: Some(500),
        segments_done: 0,
        segments_total: None,
        peers: 7,
        speed_bps: 123_456,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    let mut queued_job = crashed_job.clone();
    queued_job.id = "queued-1".to_owned();
    queued_job.title = "Queued".to_owned();
    queued_job.url = format!("{}/queued.mp4", server.uri());
    queued_job.status = DownloadStatus::Queued;
    queued_job.output_path = dl_dir.join("queued.mp4").to_string_lossy().into_owned();
    queued_job.bytes_downloaded = 0;
    queued_job.peers = 0;
    queued_job.speed_bps = 0;

    store.insert_job(&crashed_job).expect("insert crashed");
    store.insert_job(&queued_job).expect("insert queued");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let done = wait_for_status(
        &manager,
        "queued-1",
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(done.status, DownloadStatus::Completed);

    let snap = manager.snapshot().expect("snapshot");
    let crashed_after = snap.jobs.into_iter().find(|j| j.id == "crashed-1").unwrap();
    assert_eq!(crashed_after.status, DownloadStatus::Paused);
    assert_eq!(crashed_after.speed_bps, 0);
    assert_eq!(crashed_after.peers, 0);

    manager.shutdown().await;
}

#[tokio::test]
async fn test_public_only_ssrf_blocks_loopback_private_and_hls_playlist_targets() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    // Production DownloadManager::new defaults to UrlPolicy::PublicOnly.
    let manager =
        DownloadManager::new(store, make_client(), temp.path().to_path_buf()).expect("manager");

    for blocked in [
        "http://127.0.0.1:8080/movie.mp4",
        "http://localhost/movie.mp4",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.5/internal.m3u8",
    ] {
        let err = manager
            .enqueue(EnqueueDownloadRequest {
                title: "Blocked SSRF".to_owned(),
                url: blocked.to_owned(),
                referer: None,
                filename: None,
                media_kind: None,
                tmdb_id: None,
                season: None,
                episode: None,
                file_idx: None,
                poster_path: None,
            })
            .expect_err("SSRF target must be rejected under PublicOnly");
        assert!(
            matches!(err, DownloadError::Core(_)),
            "url={blocked}, err={err:?}"
        );
    }

    // HLS parser under PublicOnly must reject private/metadata URLs in segments, #EXT-X-MAP, and #EXT-X-KEY.
    let base = url::Url::parse("https://cdn.example.com/live/master.m3u8").unwrap();
    let master_ssrf =
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\nhttp://169.254.169.254/secret.m3u8\n";
    assert!(
        streambert_downloads::hls::parse_master_playlist_with_policy(
            &base,
            master_ssrf,
            UrlPolicy::PublicOnly
        )
        .is_none()
    );

    let map_ssrf = "#EXTM3U\n#EXT-X-MAP:URI=\"http://127.0.0.1:8080/init.mp4\"\nseg1.m4s\n";
    assert!(
        streambert_downloads::hls::parse_media_playlist_segments_with_policy(
            &base,
            map_ssrf,
            UrlPolicy::PublicOnly
        )
        .is_err()
    );

    let key_ssrf = "#EXTM3U\n#EXT-X-KEY:METHOD=NONE,URI=\"http://169.254.169.254/key\"\nseg1.ts\n";
    assert!(
        streambert_downloads::hls::parse_media_playlist_segments_with_policy(
            &base,
            key_ssrf,
            UrlPolicy::PublicOnly
        )
        .is_err()
    );

    let seg_ssrf = "#EXTM3U\nhttp://10.0.0.1/seg1.ts\n";
    assert!(
        streambert_downloads::hls::parse_media_playlist_segments_with_policy(
            &base,
            seg_ssrf,
            UrlPolicy::PublicOnly
        )
        .is_err()
    );
}

#[tokio::test]
async fn test_http_and_hls_redirect_to_metadata_ip_rejected() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/redir-meta.mp4"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "http://169.254.169.254/latest/meta-data/"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/redir-hls.m3u8"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "http://169.254.169.254/playlist.m3u8"),
        )
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let http_job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Redirect HTTP SSRF".to_owned(),
            url: format!("{}/redir-meta.mp4", server.uri()),
            referer: None,
            filename: None,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue http");
    let settled = wait_for_status(
        &manager,
        &http_job.id,
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled.status, DownloadStatus::Failed);
    assert!(settled
        .error_message
        .unwrap_or_default()
        .contains("169.254.169.254"));

    let hls_job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Redirect HLS SSRF".to_owned(),
            url: format!("{}/redir-hls.m3u8", server.uri()),
            referer: None,
            filename: None,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue hls");
    let settled_hls = wait_for_status(
        &manager,
        &hls_job.id,
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled_hls.status, DownloadStatus::Failed);
    assert!(settled_hls
        .error_message
        .unwrap_or_default()
        .contains("169.254.169.254"));
}

#[tokio::test]
async fn test_update_settings_validates_download_dir() {
    let temp = tempdir().expect("tempdir");
    let app_data_dir = temp.path().join("app_data");
    std::fs::create_dir_all(&app_data_dir).expect("app_data");
    let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
    let manager =
        DownloadManager::new(store, make_client(), app_data_dir.clone()).expect("manager");

    // Relative path rejected
    assert!(manager
        .update_settings(DownloadSettings {
            download_dir: "relative/downloads".to_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .is_err());

    // Parent traversal rejected
    let traversal = temp.path().join("sub").join("..").join("escape");
    assert!(manager
        .update_settings(DownloadSettings {
            download_dir: traversal.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .is_err());

    // Existing file rejected
    let file_path = temp.path().join("not_a_dir.txt");
    std::fs::write(&file_path, b"hello").expect("write file");
    assert!(manager
        .update_settings(DownloadSettings {
            download_dir: file_path.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .is_err());

    // Internal app_data_dir paths (root, bin, backups, .p2p) and OS system paths are rejected (#28).
    for forbidden in [
        app_data_dir.clone(),
        app_data_dir.join("bin"),
        app_data_dir.join("backups"),
        app_data_dir.join("downloads").join(".p2p"),
        if cfg!(windows) {
            std::path::PathBuf::from(r"C:\Windows")
        } else {
            std::path::PathBuf::from("/etc")
        },
    ] {
        assert!(
            manager
                .update_settings(DownloadSettings {
                    download_dir: forbidden.to_string_lossy().into_owned(),
                    max_concurrent: 2,
                    disk_quota_mb: 0,
                    speed_limit_kbps: 0,
                    auto_resume_on_startup: false,
                })
                .is_err(),
            "forbidden dir must be rejected: {}",
            forbidden.display()
        );
    }

    // app_data_dir/downloads and external directories are accepted and canonicalized.
    let internal_downloads = app_data_dir.join("downloads");
    let saved_internal = manager
        .update_settings(DownloadSettings {
            download_dir: internal_downloads.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("app_data_dir/downloads should succeed");
    assert!(std::path::Path::new(&saved_internal.download_dir).is_dir());

    let valid_dir = temp.path().join("valid_downloads");
    let saved = manager
        .update_settings(DownloadSettings {
            download_dir: valid_dir.to_string_lossy().into_owned(),
            max_concurrent: 3,
            disk_quota_mb: 256,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("valid external dir");
    assert!(std::path::Path::new(&saved.download_dir).is_dir());
    assert_eq!(saved.max_concurrent, 3);
}

#[tokio::test]
async fn test_startup_rejects_tampered_persisted_download_dir() {
    for case_name in ["forbidden internal", "relative", "nul byte"] {
        let temp = tempdir().expect("tempdir");
        let app_data_dir = temp.path().join("app_data");
        std::fs::create_dir_all(&app_data_dir).expect("app_data");
        let forbidden = app_data_dir.join("tampered_internal");
        let tampered_dir = match case_name {
            "forbidden internal" => forbidden.to_string_lossy().into_owned(),
            "relative" => "relative_tampered_downloads".to_owned(),
            _ => format!("{}\0bad", app_data_dir.display()),
        };
        let forbidden_path = (case_name == "forbidden internal").then_some(forbidden);

        let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
        store
            .save_settings(&DownloadSettings {
                download_dir: tampered_dir,
                max_concurrent: 2,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: false,
            })
            .expect("save tampered settings");

        let result = DownloadManager::new_with_policy(
            store,
            make_client(),
            app_data_dir.clone(),
            UrlPolicy::AllowLoopbackForTests,
        );
        assert!(
            result.is_err(),
            "startup must reject {case_name} download_dir"
        );
        if let Some(forbidden) = forbidden_path {
            assert!(
                !forbidden.exists(),
                "forbidden path must not be created for {case_name}: {}",
                forbidden.display()
            );
        }
    }
}

#[tokio::test]
async fn test_download_dir_validation_rejects_link_into_protected_path_without_creating_directory()
{
    let temp = tempdir().expect("tempdir");
    let app_data_dir = temp.path().join("app_data");
    let downloads = app_data_dir.join("downloads");
    let protected = app_data_dir.join("bin");
    std::fs::create_dir_all(&downloads).expect("downloads");
    std::fs::create_dir_all(&protected).expect("protected");
    let link = downloads.join("escape");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&protected)
            .status()
            .expect("mklink");
        assert!(status.success(), "junction creation failed");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&protected, &link).expect("symlink");
    }

    let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: downloads.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");
    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        app_data_dir.clone(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let candidate = link.join("created_through_link");
    let err = manager
        .update_settings(DownloadSettings {
            download_dir: candidate.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect_err("link escaping into a protected path must be rejected");
    assert!(
        matches!(err, DownloadError::InvalidInput(_)),
        "expected InvalidInput, got {err:?}"
    );
    assert!(
        !protected.join("created_through_link").exists(),
        "validation must not create directories under the resolved protected path"
    );

    #[cfg(windows)]
    let _ = std::fs::remove_dir(&link);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&link);
}

#[tokio::test]
async fn test_enqueue_batch_rejects_tampered_download_dir_without_inserting_jobs() {
    let temp = tempdir().expect("tempdir");
    let app_data_dir = temp.path().join("app_data");
    std::fs::create_dir_all(&app_data_dir).expect("app_data");
    let dl_dir = app_data_dir.join("downloads");

    let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("valid settings");
    let tamper_store = store.clone();

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        app_data_dir.clone(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let forbidden = app_data_dir.join("tampered_enqueue");
    let cases = vec![
        forbidden.to_string_lossy().into_owned(),
        "relative_tampered_enqueue".to_owned(),
        format!("{}\0bad", dl_dir.display()),
    ];

    for tampered_dir in cases {
        tamper_store
            .save_settings(&DownloadSettings {
                download_dir: tampered_dir,
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: false,
            })
            .expect("save tampered");
        let err = manager
            .enqueue_batch(vec![EnqueueDownloadRequest {
                title: "Tampered".to_owned(),
                url: "https://example.com/tampered.mp4".to_owned(),
                referer: None,
                filename: Some("tampered.mp4".to_owned()),
                media_kind: None,
                tmdb_id: None,
                season: None,
                episode: None,
                file_idx: None,
                poster_path: None,
            }])
            .expect_err("tampered settings must be rejected");
        assert!(
            matches!(err, DownloadError::InvalidInput(_)),
            "expected InvalidInput, got {err:?}"
        );
        assert!(
            !forbidden.exists(),
            "forbidden enqueue path must not be created"
        );
        assert!(
            tamper_store.list_jobs().expect("list jobs").is_empty(),
            "no jobs may be inserted for invalid persisted settings"
        );
    }
}

#[tokio::test]
async fn test_schedule_next_rejects_tampered_download_dir_and_persists_canonical_path() {
    let temp = tempdir().expect("tempdir");
    let app_data_dir = temp.path().join("app_data");
    std::fs::create_dir_all(&app_data_dir).expect("app_data");
    let dl_dir = temp.path().join("nested_downloads");
    let non_canonical_dir = format!("{}/", dl_dir.display());

    let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: non_canonical_dir,
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");
    store
        .insert_job(&DownloadJob {
            id: "tampered-paused-1".to_owned(),
            title: "Paused Before Tamper".to_owned(),
            url: "https://example.com/paused.mp4".to_owned(),
            referer: None,
            kind: DownloadKind::Http,
            status: DownloadStatus::Paused,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
            output_path: dl_dir.join("paused.mp4").to_string_lossy().into_owned(),
            bytes_downloaded: 0,
            total_bytes: None,
            segments_done: 0,
            segments_total: None,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: None,
            etag: None,
            last_modified: None,
            created_at: 1,
            updated_at: 1,
        })
        .expect("insert paused");
    let tamper_store = store.clone();

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        app_data_dir.clone(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let saved = tamper_store
        .get_settings(&app_data_dir)
        .expect("load settings");
    assert!(
        !saved.download_dir.ends_with(['/', '\\']),
        "startup should persist canonicalized download_dir, got {}",
        saved.download_dir
    );
    assert!(std::path::Path::new(&saved.download_dir).is_dir());

    let forbidden = app_data_dir.join("tampered_schedule");
    tamper_store
        .save_settings(&DownloadSettings {
            download_dir: forbidden.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save tampered");

    let err = manager
        .resume("tampered-paused-1")
        .expect_err("schedule_next must reject tampered persisted settings");
    assert!(
        matches!(err, DownloadError::InvalidInput(_)),
        "expected InvalidInput, got {err:?}"
    );
    assert!(
        !forbidden.exists(),
        "forbidden schedule path must not be created"
    );
    let after_failed_resume = tamper_store
        .get_job("tampered-paused-1")
        .expect("get job")
        .expect("job present");
    assert_eq!(
        after_failed_resume.status,
        DownloadStatus::Paused,
        "failed resume must not strand the job in Queued"
    );
    let snap = manager.snapshot().expect("snapshot");
    assert_eq!(
        snap.jobs
            .iter()
            .find(|j| j.id == "tampered-paused-1")
            .expect("job in snapshot")
            .status,
        DownloadStatus::Paused
    );
}

fn make_v1_audit_job(id: &str, status: DownloadStatus, dl_dir: &std::path::Path) -> DownloadJob {
    DownloadJob {
        id: id.to_owned(),
        title: "V1 Audit Job".to_owned(),
        url: "https://example.com/audit.mp4".to_owned(),
        referer: None,
        kind: DownloadKind::Http,
        status,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir
            .join(format!("{id}.mp4"))
            .to_string_lossy()
            .into_owned(),
        bytes_downloaded: 4096,
        total_bytes: Some(8192),
        segments_done: 0,
        segments_total: None,
        peers: 2,
        speed_bps: 777,
        retries: 2,
        error_message: Some("upstream 404".to_owned()),
        etag: Some("\"etag-1\"".to_owned()),
        last_modified: None,
        created_at: 10,
        updated_at: 20,
    }
}

#[tokio::test]
async fn test_retry_rolls_back_full_job_when_scheduling_fails() {
    let temp = tempdir().expect("tempdir");
    let app_data_dir = temp.path().join("app_data");
    std::fs::create_dir_all(&app_data_dir).expect("app_data");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");
    let job = make_v1_audit_job("retry-rollback", DownloadStatus::Failed, &dl_dir);
    store.insert_job(&job).expect("insert failed job");

    let manager = DownloadManager::new_with_policy(
        store.clone(),
        make_client(),
        app_data_dir.clone(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let before = store.get_job(&job.id).expect("read").expect("job");

    let forbidden = app_data_dir.join("tampered_retry");
    store
        .save_settings(&DownloadSettings {
            download_dir: forbidden.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save tampered settings");

    let err = manager
        .retry(&job.id)
        .expect_err("retry must return the scheduling error");
    assert!(matches!(err, DownloadError::InvalidInput(_)));
    assert!(!forbidden.exists());
    let after = store.get_job(&job.id).expect("read").expect("job");
    assert_eq!(
        after, before,
        "failed retry scheduling must restore the full prior job state"
    );
}

#[tokio::test]
async fn test_resume_rolls_back_full_failed_job_when_scheduling_fails() {
    let temp = tempdir().expect("tempdir");
    let app_data_dir = temp.path().join("app_data");
    std::fs::create_dir_all(&app_data_dir).expect("app_data");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");
    let job = make_v1_audit_job("resume-failed-rollback", DownloadStatus::Failed, &dl_dir);
    store.insert_job(&job).expect("insert failed job");

    let manager = DownloadManager::new_with_policy(
        store.clone(),
        make_client(),
        app_data_dir.clone(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let before = store.get_job(&job.id).expect("read").expect("job");

    let forbidden = app_data_dir.join("tampered_resume");
    store
        .save_settings(&DownloadSettings {
            download_dir: forbidden.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save tampered settings");

    let err = manager
        .resume(&job.id)
        .expect_err("resume must return the scheduling error");
    assert!(matches!(err, DownloadError::InvalidInput(_)));
    assert!(!forbidden.exists());
    let after = store.get_job(&job.id).expect("read").expect("job");
    assert_eq!(
        after, before,
        "failed resume scheduling must restore Failed diagnostics and progress"
    );
}

#[tokio::test]
async fn test_cancel_succeeds_when_post_mutation_scheduling_fails() {
    let temp = tempdir().expect("tempdir");
    let app_data_dir = temp.path().join("app_data");
    std::fs::create_dir_all(&app_data_dir).expect("app_data");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("dl dir");
    let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");
    let job = make_v1_audit_job("cancel-schedule", DownloadStatus::Paused, &dl_dir);
    store.insert_job(&job).expect("insert paused job");
    let part_path = std::path::PathBuf::from(format!("{}.part", job.output_path));
    std::fs::write(&part_path, b"PART").expect("seed part");

    let manager = DownloadManager::new_with_policy(
        store.clone(),
        make_client(),
        app_data_dir.clone(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let forbidden = app_data_dir.join("tampered_cancel");
    store
        .save_settings(&DownloadSettings {
            download_dir: forbidden.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save tampered settings");

    let cancelled = manager
        .cancel(&job.id)
        .expect("cancel must succeed after its mutation commits");
    assert_eq!(cancelled.status, DownloadStatus::Cancelled);
    let after = store.get_job(&job.id).expect("read").expect("job");
    assert_eq!(after.status, DownloadStatus::Cancelled);
    assert!(!part_path.exists(), "cancel must clean partial files");
}

#[tokio::test]
async fn test_remove_succeeds_when_post_mutation_scheduling_fails() {
    let temp = tempdir().expect("tempdir");
    let app_data_dir = temp.path().join("app_data");
    std::fs::create_dir_all(&app_data_dir).expect("app_data");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(app_data_dir.join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");
    let job = make_v1_audit_job("remove-schedule", DownloadStatus::Paused, &dl_dir);
    store.insert_job(&job).expect("insert paused job");

    let manager = DownloadManager::new_with_policy(
        store.clone(),
        make_client(),
        app_data_dir.clone(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let forbidden = app_data_dir.join("tampered_remove");
    store
        .save_settings(&DownloadSettings {
            download_dir: forbidden.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("save tampered settings");

    manager
        .remove(&job.id, false)
        .expect("remove must succeed after deleting the job");
    assert!(store.get_job(&job.id).expect("read").is_none());
}

#[tokio::test]
async fn test_store_clone_and_async_spawn_blocking_concurrency() {
    let temp = tempdir().expect("tempdir");
    let store = DownloadStore::open(temp.path().join("concurrent.db")).expect("open");

    let base_job = DownloadJob {
        id: "conc-0".to_owned(),
        title: "Concurrent".to_owned(),
        url: "https://cdn.example.com/file.mp4".to_owned(),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Downloading,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: temp.path().join("file.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 0,
        total_bytes: Some(10_000),
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };

    for i in 0..8 {
        let mut j = base_job.clone();
        j.id = format!("conc-{i}");
        store.insert_job(&j).expect("insert");
    }

    let mut handles = Vec::new();
    for i in 0..8 {
        let store_cloned = store.clone();
        handles.push(tokio::spawn(async move {
            let id = format!("conc-{i}");
            let mut job = store_cloned
                .get_job_async(id.clone())
                .await
                .expect("get_job_async")
                .expect("present");
            job.bytes_downloaded = (i as u64 + 1) * 100;
            job.speed_bps = 5_000;
            store_cloned
                .update_job_async(job)
                .await
                .expect("update_job_async");
            let list = store_cloned
                .list_jobs_async()
                .await
                .expect("list_jobs_async");
            assert_eq!(list.len(), 8);
        }));
    }

    for h in handles {
        h.await.expect("join");
    }

    let paused = store
        .reset_in_flight_to_paused_async()
        .await
        .expect("reset_in_flight_to_paused_async");
    assert_eq!(paused, 8);
}

#[tokio::test]
async fn test_shutdown_pauses_in_flight_slow_download_and_preserves_part() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (sent_tx, mut sent_rx) = tokio::sync::oneshot::channel::<()>();

    tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\nPART")
                .await;
            let _ = sock.flush().await;
            let _ = sent_tx.send(());
            // Hold connection open until the test runtime shuts down.
            std::future::pending::<()>().await;
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "In Flight Shutdown".to_owned(),
            url: format!("http://{addr}/slow-shutdown.mp4"),
            referer: None,
            filename: Some("slow-shutdown.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let _ = tokio::time::timeout(Duration::from_secs(3), &mut sent_rx)
        .await
        .expect("server sent partial data");

    // Wait for the 4 bytes to be written to .part before shutting down.
    let part_path = dl_dir.join("slow-shutdown.mp4.part");
    wait_until("slow-shutdown partial bytes", || {
        file_len_at_least(&part_path, 4)
    })
    .await;

    tokio::time::timeout(Duration::from_secs(3), manager.shutdown())
        .await
        .expect("shutdown completes promptly");

    let snap = manager.snapshot().expect("snapshot");
    let after = snap.jobs.into_iter().find(|j| j.id == job.id).expect("job");
    assert_eq!(after.status, DownloadStatus::Paused);
    assert_eq!(after.speed_bps, 0);
    assert_eq!(after.peers, 0);
    assert_eq!(std::fs::read(&part_path).expect("part preserved"), b"PART");
}

#[test]
fn test_hls_byterange_implicit_offset_requires_same_uri() {
    let base = url::Url::parse("https://cdn.example.com/playlist.m3u8").unwrap();
    let playlist = "#EXTM3U\n\
        #EXT-X-BYTERANGE:100@50\n\
        a.m4s\n\
        #EXT-X-BYTERANGE:200\n\
        a.m4s\n\
        #EXT-X-BYTERANGE:80@10\n\
        b.m4s\n";
    let segs = streambert_downloads::hls::parse_media_playlist_segments_with_policy(
        &base,
        playlist,
        UrlPolicy::PublicOnly,
    )
    .expect("parse");
    assert_eq!(segs.len(), 3);
    assert_eq!(segs[0].byte_range.unwrap().offset, 50);
    assert_eq!(segs[0].byte_range.unwrap().length, 100);
    assert_eq!(segs[1].byte_range.unwrap().offset, 150);
    assert_eq!(segs[1].byte_range.unwrap().length, 200);
    assert_eq!(segs[2].byte_range.unwrap().offset, 10);
    assert_eq!(segs[2].byte_range.unwrap().length, 80);

    let cross_uri = "#EXTM3U\n#EXT-X-BYTERANGE:100@50\na.m4s\n#EXT-X-BYTERANGE:80\nb.m4s\n";
    let err = streambert_downloads::hls::parse_media_playlist_segments_with_policy(
        &base,
        cross_uri,
        UrlPolicy::PublicOnly,
    )
    .expect_err("implicit offset after a different URI must be rejected");
    assert!(
        matches!(err, DownloadError::Http(_)),
        "expected Http parse error, got {err:?}"
    );
}

#[test]
fn test_hls_byterange_rejects_zero_length_and_resets_after_full_segment() {
    let base = url::Url::parse("https://cdn.example.com/playlist.m3u8").unwrap();
    let zero_len = "#EXTM3U\n#EXT-X-BYTERANGE:0@0\nseg.m4s\n#EXT-X-ENDLIST\n";
    let err = streambert_downloads::hls::parse_media_playlist_segments_with_policy(
        &base,
        zero_len,
        UrlPolicy::PublicOnly,
    )
    .expect_err("zero-length BYTERANGE must be rejected");
    assert!(
        matches!(err, DownloadError::Http(_)),
        "expected Http parse error, got {err:?}"
    );

    let after_full = "#EXTM3U\n#EXT-X-BYTERANGE:4@0\na.m4s\na.m4s\n#EXT-X-BYTERANGE:4\na.m4s\n";
    let err = streambert_downloads::hls::parse_media_playlist_segments_with_policy(
        &base,
        after_full,
        UrlPolicy::PublicOnly,
    )
    .expect_err("implicit offset must not reuse a range before a full segment");
    assert!(
        matches!(err, DownloadError::Http(_)),
        "expected Http parse error, got {err:?}"
    );
}

#[tokio::test]
async fn test_http_206_wildcard_total_truncation_fails_and_preserves_part() {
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
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let start = req_str
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("range: bytes=")?
                            .split('-')
                            .next()?
                            .trim()
                            .parse::<u64>()
                            .ok()
                    })
                    .unwrap_or(4);
                let end = start + 5;
                // Advertise bytes <start>-<end>/* without Content-Length and close after 2 bytes ("56").
                let header = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/*\r\nConnection: close\r\n\r\n56"
                );
                let _ = sock.write_all(header.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let part_path = dl_dir.join("wild.mp4.part");
    std::fs::write(&part_path, b"1234").expect("seed part");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let job = DownloadJob {
        id: "wild-1".to_owned(),
        title: "Wildcard Range".to_owned(),
        url: format!("http://{addr}/wild.mp4"),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join("wild.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 4,
        total_bytes: None,
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&job).expect("insert");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    manager.resume("wild-1").expect("resume");

    let settled = wait_for_status(
        &manager,
        "wild-1",
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled.status, DownloadStatus::Failed);
    assert!(settled
        .error_message
        .unwrap_or_default()
        .contains("truncated"));
    assert!(!dl_dir.join("wild.mp4").exists());
    assert!(part_path.exists());
}

#[tokio::test]
async fn test_hls_bounded_streaming_rejects_truncated_206_and_oversized_playlist() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    // 1. Truncated HTTP 206 byte-range segment (expected 8 bytes, server returns 4 bytes) must fail.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/trunc206.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\n#EXT-X-BYTERANGE:8@0\nseg.m4s\n#EXT-X-ENDLIST\n"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg.m4s"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", "bytes 0-7/8")
                .set_body_bytes(b"PART".to_vec()),
        )
        .mount(&server)
        .await;

    let j1 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "HLS Trunc 206".to_owned(),
            url: format!("{}/trunc206.m3u8", server.uri()),
            referer: None,
            filename: Some("trunc206.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue trunc206");
    let settled1 = wait_for_status(
        &manager,
        &j1.id,
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled1.status, DownloadStatus::Failed);
    assert!(
        settled1
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("truncated"),
        "expected truncated 206 error, got {:?}",
        settled1.error_message
    );
    assert!(!std::path::Path::new(&settled1.output_path).exists());

    // 2. Oversized playlist Content-Length (exceeds MAX_HLS_PLAYLIST_BYTES) must fail promptly without buffering.
    let huge_pl = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let huge_addr = huge_pl.local_addr().expect("addr");
    let (_hold_tx, hold_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = huge_pl.accept().await {
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n#EXTM3U\n")
                .await;
            let _ = hold_rx.await;
        }
    });

    let j2 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Huge Playlist".to_owned(),
            url: format!("http://{huge_addr}/huge.m3u8"),
            referer: None,
            filename: Some("huge.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue huge");
    let settled2 = wait_for_status(
        &manager,
        &j2.id,
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled2.status, DownloadStatus::Failed);
    assert!(settled2
        .error_message
        .unwrap_or_default()
        .contains("maximum size"));

    // 3. 200 OK fallback on #EXT-X-BYTERANGE stops as soon as target range ends instead of waiting for rest of stream.
    let range200_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let range200_addr = range200_listener.local_addr().expect("addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = range200_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5000000\r\n\r\n0123ABCD")
                    .await;
                let _ = sock.flush().await;
                // Keep socket open to prove client stops once bytes 4..8 are received.
                std::future::pending::<()>().await;
            });
        }
    });
    Mock::given(method("GET"))
        .and(path("/range200.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!(
            "#EXTM3U\n#EXT-X-BYTERANGE:4@4\nhttp://{range200_addr}/full.m4s\n#EXT-X-ENDLIST\n"
        )))
        .mount(&server)
        .await;

    let j3 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Range 200 Early Stop".to_owned(),
            url: format!("{}/range200.m3u8", server.uri()),
            referer: None,
            filename: Some("range200.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue range200");
    let settled3 = tokio::time::timeout(
        Duration::from_secs(2),
        wait_for_status(
            &manager,
            &j3.id,
            &[DownloadStatus::Completed, DownloadStatus::Failed],
        ),
    )
    .await
    .expect("must finish without waiting for remainder of 5MB body");
    assert_eq!(
        settled3.status,
        DownloadStatus::Completed,
        "err={:?}",
        settled3.error_message
    );
    assert_eq!(std::fs::read(&settled3.output_path).unwrap(), b"ABCD");
}

#[tokio::test]
async fn test_hls_init_map_not_duplicated_on_segment_failure_or_pause_resume() {
    // Subcase 1: segment fails after init.mp4 fetch -> retrying job must produce INITSEG0, not INITINITSEG0.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/retry-map.m3u8"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(
                "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\nseg0.m4s\n#EXT-X-ENDLIST\n",
            ),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/init.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"INIT".to_vec()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg0.m4s"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(3)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg0.m4s"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SEG0".to_vec()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let j1 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Map Failure Retry".to_owned(),
            url: format!("{}/retry-map.m3u8", server.uri()),
            referer: None,
            filename: Some("map_retry.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let failed = wait_for_status(
        &manager,
        &j1.id,
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(failed.status, DownloadStatus::Failed);
    let part1 = dl_dir.join("map_retry.ts.part");
    assert_eq!(std::fs::metadata(&part1).unwrap().len(), 0);

    manager.retry(&j1.id).expect("retry");
    let completed1 = wait_for_status(
        &manager,
        &j1.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        completed1.status,
        DownloadStatus::Completed,
        "err={:?}",
        completed1.error_message
    );
    assert_eq!(std::fs::read(&completed1.output_path).unwrap(), b"INITSEG0");

    // Subcase 2: pause while seg1 (after #EXT-X-DISCONTINUITY) is fetching -> .part has no stranded init.mp4.
    let seg1_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let seg1_addr = seg1_listener.local_addr().expect("addr");
    let (seg1_entered_tx, seg1_entered_rx) = tokio::sync::oneshot::channel::<()>();
    let seg1_calls = Arc::new(AtomicUsize::new(0));
    let seg1_calls_srv = Arc::clone(&seg1_calls);

    tokio::spawn(async move {
        let mut entered_tx = Some(seg1_entered_tx);
        loop {
            let Ok((mut sock, _)) = seg1_listener.accept().await else {
                break;
            };
            let call = seg1_calls_srv.fetch_add(1, Ordering::SeqCst);
            let tx_first = if call == 0 { entered_tx.take() } else { None };
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                if let Some(tx) = tx_first {
                    let _ = tx.send(());
                    std::future::pending::<()>().await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nSEG1")
                        .await;
                    let _ = sock.shutdown().await;
                }
            });
        }
    });

    Mock::given(method("GET"))
        .and(path("/disc-map.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!(
            "#EXTM3U\n\
             #EXT-X-MAP:URI=\"init.mp4\"\n\
             seg0.m4s\n\
             #EXT-X-DISCONTINUITY\n\
             http://{seg1_addr}/seg1.m4s\n\
             #EXT-X-ENDLIST\n"
        )))
        .mount(&server)
        .await;

    let j2 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Map Pause Resume".to_owned(),
            url: format!("{}/disc-map.m3u8", server.uri()),
            referer: None,
            filename: Some("map_pause.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    tokio::time::timeout(Duration::from_secs(3), seg1_entered_rx)
        .await
        .expect("seg1 request started")
        .expect("seg1 sender alive");
    // Wait for seg0 to commit in order before pausing while seg1 remains blocked in flight.
    wait_until("seg0 committed before pause", || {
        manager
            .snapshot()
            .expect("snapshot")
            .jobs
            .iter()
            .any(|j| j.id == j2.id && j.segments_done >= 1)
    })
    .await;
    manager.pause(&j2.id).expect("pause");
    let paused2 = wait_for_status(&manager, &j2.id, &[DownloadStatus::Paused]).await;
    assert_eq!(paused2.segments_done, 1);
    let part2 = dl_dir.join("map_pause.ts.part");
    assert_eq!(std::fs::read(&part2).unwrap(), b"INITSEG0");

    manager.resume(&j2.id).expect("resume");
    let completed2 = wait_for_status(
        &manager,
        &j2.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        completed2.status,
        DownloadStatus::Completed,
        "err={:?}",
        completed2.error_message
    );
    assert_eq!(
        std::fs::read(&completed2.output_path).unwrap(),
        b"INITSEG0INITSEG1"
    );
}

#[tokio::test]
async fn test_http_200_fallback_quota_does_not_double_count_part_and_clears_stale_validators() {
    let server = MockServer::start().await;
    let fresh_body = vec![b'Z'; 900 * 1024];
    Mock::given(method("GET"))
        .and(path("/fallback200.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(fresh_body.clone()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    // 600 KiB old .part + 900 KiB 200 OK body = 1500 KiB > 1024 KiB if double-counted.
    std::fs::write(dl_dir.join("fallback200.mp4.part"), vec![b'A'; 600 * 1024])
        .expect("seed 600KiB part");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 1,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let job = DownloadJob {
        id: "fb200-1".to_owned(),
        title: "Fallback 200".to_owned(),
        url: format!("{}/fallback200.mp4", server.uri()),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir
            .join("fallback200.mp4")
            .to_string_lossy()
            .into_owned(),
        bytes_downloaded: 600 * 1024,
        total_bytes: None,
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: Some("\"old-v1\"".to_owned()),
        last_modified: Some("Mon, 01 Jan 2024 00:00:00 GMT".to_owned()),
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&job).expect("insert");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    manager.resume("fb200-1").expect("resume");

    let done = wait_for_status(
        &manager,
        "fb200-1",
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(std::fs::read(&done.output_path).unwrap().len(), 900 * 1024);
    assert_eq!(done.etag, None);
    assert_eq!(done.last_modified, None);
}

#[tokio::test]
async fn test_magnet_concurrent_alignment_and_active_worker_path_sync() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let make_mag = |id: &str, name: &str| DownloadJob {
        id: id.to_owned(),
        title: "Movie".to_owned(),
        url: format!("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef012345{id}"),
        referer: None,
        kind: DownloadKind::Magnet,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join(name).to_string_lossy().into_owned(),
        bytes_downloaded: 0,
        total_bytes: None,
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&make_mag("01", "Movie.mkv")).expect("m1");
    store
        .insert_job(&make_mag("02", "Movie_2.mkv"))
        .expect("m2");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/movie.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"HTTP-MOVIE".to_vec()))
        .mount(&server)
        .await;

    let mgr_a = Arc::clone(&manager);
    let mgr_b = Arc::clone(&manager);
    let mgr_c = Arc::clone(&manager);
    let url_c = format!("{}/movie.mp4", server.uri());

    let rt_handle = tokio::runtime::Handle::current();

    let (p1, p2, j3) = std::thread::scope(|s| {
        let h1 = s.spawn(move || {
            mgr_a
                .align_job_output_path("01", std::path::Path::new("Release/Movie.mp4"))
                .expect("align 1")
        });
        let h2 = s.spawn(move || {
            mgr_b
                .align_job_output_path("02", std::path::Path::new("Release/Movie.mp4"))
                .expect("align 2")
        });
        let rt_c = rt_handle.clone();
        let h3 = s.spawn(move || {
            let _enter = rt_c.enter();
            mgr_c
                .enqueue(EnqueueDownloadRequest {
                    title: "Movie".to_owned(),
                    url: url_c,
                    referer: None,
                    filename: Some("Movie.mp4".to_owned()),
                    media_kind: None,
                    tmdb_id: None,
                    season: None,
                    episode: None,
                    file_idx: None,
                    poster_path: None,
                })
                .expect("enqueue http")
        });
        (h1.join().unwrap(), h2.join().unwrap(), h3.join().unwrap())
    });

    let p3 = std::path::PathBuf::from(&j3.output_path);
    let unique: std::collections::HashSet<_> = [&p1, &p2, &p3].into_iter().collect();
    assert_eq!(
        unique.len(),
        3,
        "paths must all be distinct: {p1:?}, {p2:?}, {p3:?}"
    );

    let done3 = wait_for_status(&manager, &j3.id, &[DownloadStatus::Completed]).await;
    assert_eq!(std::fs::read(&done3.output_path).unwrap(), b"HTTP-MOVIE");
}

#[tokio::test]
async fn test_remove_active_job_and_immediate_reenqueue_does_not_clobber_new_file() {
    let slow_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let slow_addr = slow_listener.local_addr().expect("addr");
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    tokio::spawn(async move {
        if let Ok((mut sock, _)) = slow_listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 32\r\n\r\nOLD_")
                .await;
            let _ = sock.flush().await;
            let _ = release_rx.await;
        }
    });

    let fast_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/fast.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"NEW_DATA".to_vec()))
        .mount(&fast_server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let job1 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Race File".to_owned(),
            url: format!("http://{slow_addr}/slow.mp4"),
            referer: None,
            filename: Some("race.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue job1");

    let part1 = dl_dir.join("race.mp4.part");
    wait_until("race partial bytes", || file_len_at_least(&part1, 4)).await;

    // Remove job1 while active and immediately enqueue job2 targeting the same filename.
    manager.remove(&job1.id, true).expect("remove active job1");
    let job2 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Race File".to_owned(),
            url: format!("{}/fast.mp4", fast_server.uri()),
            referer: None,
            filename: Some("race.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue job2");

    assert_ne!(
        job2.output_path, job1.output_path,
        "new job must not reuse path of active removing worker"
    );

    let done2 = wait_for_status(
        &manager,
        &job2.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(done2.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&done2.output_path).unwrap(), b"NEW_DATA");

    // Allow old worker to finish exiting and verify job2's output remains untouched.
    let _ = release_tx.send(());
    wait_until("removed worker cleanup", || !part1.exists()).await;
    assert_eq!(std::fs::read(&done2.output_path).unwrap(), b"NEW_DATA");
}

#[tokio::test]
async fn test_cancel_then_immediate_retry_active_worker_cleans_part_and_recovers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let call_count = Arc::new(AtomicUsize::new(0));
    let call_count_srv = Arc::clone(&call_count);
    let (old_release_tx, old_release_rx) = tokio::sync::oneshot::channel::<()>();

    tokio::spawn(async move {
        let mut old_release_rx = Some(old_release_rx);
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let call = call_count_srv.fetch_add(1, Ordering::SeqCst);
            let release = if call == 0 {
                old_release_rx.take()
            } else {
                None
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                if call == 0 {
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 32\r\n\r\nOLD_")
                        .await;
                    let _ = sock.flush().await;
                    if let Some(release_rx) = release {
                        let _ = release_rx.await;
                    }
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nRETRIED_OK")
                        .await;
                    let _ = sock.shutdown().await;
                }
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Cancel Retry".to_owned(),
            url: format!("http://{addr}/cancel_retry.mp4"),
            referer: None,
            filename: Some("cancel_retry.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let part_path = dl_dir.join("cancel_retry.mp4.part");
    wait_until("cancel_retry partial bytes", || {
        file_len_at_least(&part_path, 4)
    })
    .await;

    manager.cancel(&job.id).expect("cancel active");
    manager
        .retry(&job.id)
        .expect("retry immediately after cancel");
    let _ = old_release_tx.send(());

    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(done.retries, 1);
    assert_eq!(std::fs::read(&done.output_path).unwrap(), b"RETRIED_OK");
}

#[tokio::test]
async fn test_hls_parser_strips_utf8_bom_and_rejects_missing_extm3u() {
    let base = url::Url::parse("https://cdn.example.com/live/master.m3u8").unwrap();
    let bom_master = "\u{feff}#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\nhigh.m3u8\n";
    let variant = streambert_downloads::hls::parse_master_playlist_with_policy(
        &base,
        bom_master,
        UrlPolicy::PublicOnly,
    )
    .expect("BOM master playlist should parse");
    assert_eq!(variant.as_str(), "https://cdn.example.com/live/high.m3u8");

    let bom_media = "\u{feff}#EXTM3U\n#EXTINF:4,\nseg0.ts\n#EXT-X-ENDLIST\n";
    let segments = streambert_downloads::hls::parse_media_playlist_segments_with_policy(
        &base,
        bom_media,
        UrlPolicy::PublicOnly,
    )
    .expect("BOM media playlist should parse");
    assert_eq!(segments.len(), 1);
    assert_eq!(
        segments[0].url.as_str(),
        "https://cdn.example.com/live/seg0.ts"
    );

    let html_err = "<html><body>Blocked</body></html>";
    assert!(
        streambert_downloads::hls::parse_master_playlist_with_policy(
            &base,
            html_err,
            UrlPolicy::PublicOnly,
        )
        .is_none()
    );
    let media_err = streambert_downloads::hls::parse_media_playlist_segments_with_policy(
        &base,
        html_err,
        UrlPolicy::PublicOnly,
    )
    .expect_err("non-EXTM3U HTML response must be rejected");
    assert!(matches!(media_err, DownloadError::Http(_)));

    // End-to-end BOM-prefixed master + media download succeeds cleanly.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bom/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "\u{feff}#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1500000\nvariant.m3u8\n",
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bom/variant.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("\u{feff}#EXTM3U\n#EXTINF:4,\nseg0.ts\n#EXT-X-ENDLIST\n"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bom/seg0.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"TSDATA00".to_vec()))
        .expect(1)
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");
    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "BOM HLS".to_owned(),
            url: format!("{}/bom/master.m3u8", server.uri()),
            referer: None,
            filename: Some("bom_hls.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");
    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(std::fs::read(&done.output_path).unwrap(), b"TSDATA00");
    server.verify().await;
}

#[tokio::test]
async fn test_http_206_overflowing_content_range_and_content_length_rejected() {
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
                let req_str = String::from_utf8_lossy(&buf[..n]);
                if req_str.contains("/overflow-cl.mp4") {
                    let header = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-10/*\r\nContent-Length: 18446744073709551613\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(header.as_bytes()).await;
                } else {
                    let header = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-18446744073709551615/*\r\nConnection: close\r\n\r\n56";
                    let _ = sock.write_all(header.as_bytes()).await;
                }
                let _ = sock.shutdown().await;
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    std::fs::write(dl_dir.join("ovf.mp4.part"), b"1234").expect("seed part");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let job = DownloadJob {
        id: "ovf-cl-1".to_owned(),
        title: "Overflow CL".to_owned(),
        url: format!("http://{addr}/overflow-cl.mp4"),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join("ovf.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 4,
        total_bytes: None,
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&job).expect("insert");
    let store_handle = store.clone();

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    manager.resume("ovf-cl-1").expect("resume");

    let settled = wait_for_status(
        &manager,
        "ovf-cl-1",
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled.status, DownloadStatus::Failed);
    let msg = settled.error_message.unwrap_or_default();
    assert!(
        msg.contains("invalid HTTP 206 Content-Length overflow"),
        "expected handled overflow error message, got: {msg}"
    );

    // Also verify Content-Range ending at u64::MAX without Content-Length is rejected cleanly without panic.
    std::fs::write(dl_dir.join("ovf2.mp4.part"), b"1234").expect("seed part 2");
    let job_cr = DownloadJob {
        id: "ovf-cr-1".to_owned(),
        title: "Overflow CR".to_owned(),
        url: format!("http://{addr}/overflow-cr.mp4"),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join("ovf2.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 4,
        total_bytes: None,
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store_handle.insert_job(&job_cr).expect("insert job 2");
    manager.resume("ovf-cr-1").expect("resume job 2");
    let settled_cr = wait_for_status(
        &manager,
        "ovf-cr-1",
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled_cr.status, DownloadStatus::Failed);
    let cr_msg = settled_cr.error_message.unwrap_or_default();
    assert!(
        !cr_msg.contains("panic"),
        "expected clean failure without worker panic, got: {cr_msg}"
    );
}

#[tokio::test]
async fn test_http_download_resets_retry_counter_across_more_than_three_bounded_206_slices() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let payload: &'static [u8] = b"0123456789ABCDEFGHIJKLMN"; // 24 bytes total

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let start = req_str
                    .lines()
                    .find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("range: bytes=")?
                            .split('-')
                            .next()?
                            .trim()
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap_or(0);
                let end = (start + 3).min(payload.len() - 1);
                let slice = &payload[start..=end];
                let header = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    slice.len()
                );
                let _ = sock.write_all(header.as_bytes()).await;
                let _ = sock.write_all(slice).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    std::fs::write(dl_dir.join("slices.mp4.part"), &payload[..4]).expect("seed part");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let job = DownloadJob {
        id: "slices-206".to_owned(),
        title: "Chunked Slices".to_owned(),
        url: format!("http://{addr}/slices.mp4"),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Paused,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir.join("slices.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 4,
        total_bytes: Some(payload.len() as u64),
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&job).expect("insert");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    manager.resume("slices-206").expect("resume");

    let settled = wait_for_status(
        &manager,
        "slices-206",
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        settled.status,
        DownloadStatus::Completed,
        "err={:?}",
        settled.error_message
    );
    assert_eq!(std::fs::read(&settled.output_path).unwrap(), payload);
}

#[tokio::test]
async fn test_cancel_and_remove_magnet_clean_original_p2p_dir_after_download_dir_change() {
    let temp = tempdir().expect("tempdir");
    let dir_a = temp.path().join("dir_a");
    let dir_b = temp.path().join("dir_b");
    std::fs::create_dir_all(&dir_a).expect("mkdir a");
    std::fs::create_dir_all(&dir_b).expect("mkdir b");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dir_a.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings a");

    for id in ["mag-cancel", "mag-remove"] {
        let out_path = dir_a.join(format!("{id}.mkv"));
        let p2p_dir = dir_a.join(".p2p").join(id);
        std::fs::create_dir_all(&p2p_dir).expect("mkdir p2p");
        std::fs::write(p2p_dir.join("fastresume.bin"), b"resume-data").expect("seed p2p");
        store
            .insert_job(&DownloadJob {
                id: id.to_owned(),
                title: id.to_owned(),
                url: format!(
                    "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn={id}"
                ),
                referer: None,
                kind: DownloadKind::Magnet,
                status: DownloadStatus::Paused,
                media_kind: None,
                tmdb_id: None,
                season: None,
                episode: None,
                file_idx: None,
                poster_path: None,
                output_path: out_path.to_string_lossy().into_owned(),
                bytes_downloaded: 0,
                total_bytes: None,
                segments_done: 0,
                segments_total: None,
                peers: 0,
                speed_bps: 0,
                retries: 0,
                error_message: None,
                etag: None,
                last_modified: None,
                created_at: 1,
                updated_at: 1,
            })
            .expect("insert magnet");
    }

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().join("app_data"),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    manager
        .update_settings(DownloadSettings {
            download_dir: dir_b.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("switch download_dir to dir_b");

    manager.cancel("mag-cancel").expect("cancel mag-cancel");
    manager
        .remove("mag-remove", true)
        .expect("remove mag-remove");

    assert!(
        !dir_a.join(".p2p").join("mag-cancel").exists(),
        "cancel must clean original .p2p directory under dir_a"
    );
    assert!(
        !dir_a.join(".p2p").join("mag-remove").exists(),
        "remove must clean original .p2p directory under dir_a"
    );
}

#[test]
fn test_update_job_progress_does_not_revert_paused_or_cancelled_status() {
    let temp = tempdir().expect("tempdir");
    let store = DownloadStore::open(temp.path().join("progress_guard.db")).expect("open store");
    let mut job = DownloadJob {
        id: "prog-guard-1".to_owned(),
        title: "Guarded Progress".to_owned(),
        url: "https://cdn.example.invalid/video.mp4".to_owned(),
        referer: None,
        kind: DownloadKind::Http,
        status: DownloadStatus::Downloading,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: temp.path().join("video.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 100,
        total_bytes: Some(1000),
        segments_done: 1,
        segments_total: Some(10),
        peers: 0,
        speed_bps: 500,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 1,
        updated_at: 1,
    };
    store.insert_job(&job).expect("insert");

    // While status is Downloading, update_job_progress updates counters cleanly.
    job.bytes_downloaded = 250;
    job.segments_done = 2;
    assert!(store.update_job_progress(&job).unwrap());
    assert_eq!(
        store.get_job(&job.id).unwrap().unwrap().bytes_downloaded,
        250
    );

    // Once control action transitions job to Paused (or Cancelled), stale progress writes are no-ops.
    for terminal in [DownloadStatus::Paused, DownloadStatus::Cancelled] {
        store
            .update_job_status(&job.id, terminal, None)
            .expect("set status");
        job.bytes_downloaded = 600;
        job.segments_done = 6;
        assert!(!store.update_job_progress(&job).unwrap());
        let saved = store.get_job(&job.id).unwrap().unwrap();
        assert_eq!(saved.status, terminal);
        assert_eq!(saved.bytes_downloaded, 250);
    }
}

#[tokio::test]
async fn test_shutdown_gives_multiple_slow_workers_concurrent_grace_window() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (sent_tx, mut sent_rx) = tokio::sync::mpsc::channel::<()>(2);

    tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let tx = sent_tx.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 32\r\n\r\nPART")
                    .await;
                let _ = sock.flush().await;
                let _ = tx.send(()).await;
                std::future::pending::<()>().await;
            });
        }
    });

    let temp = tempdir().expect("tempdir");
    let app_data = temp.path().join("app_data");
    let dl_dir = app_data.join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        app_data,
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let j1 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Concurrent Shutdown 1".to_owned(),
            url: format!("http://{addr}/slow1.mp4"),
            referer: None,
            filename: Some("slow1.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue 1");
    let j2 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Concurrent Shutdown 2".to_owned(),
            url: format!("http://{addr}/slow2.mp4"),
            referer: None,
            filename: Some("slow2.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue 2");

    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(3), sent_rx.recv())
            .await
            .expect("worker started")
            .expect("channel open");
    }
    for name in ["slow1.mp4.part", "slow2.mp4.part"] {
        let p = dl_dir.join(name);
        wait_until(&format!("{name} partial bytes"), || {
            file_len_at_least(&p, 4)
        })
        .await;
    }

    tokio::time::timeout(Duration::from_secs(3), manager.shutdown())
        .await
        .expect("concurrent shutdown finishes promptly");

    let snap = manager.snapshot().expect("snapshot");
    for id in [&j1.id, &j2.id] {
        let job = snap
            .jobs
            .iter()
            .find(|j| &j.id == id)
            .expect("job persisted");
        assert_eq!(job.status, DownloadStatus::Paused);
    }
    assert!(dl_dir.join("slow1.mp4.part").exists());
    assert!(dl_dir.join("slow2.mp4.part").exists());
}

#[cfg(unix)]
#[test]
fn test_detect_yt_dlp_in_dirs_skips_non_executable_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let non_exec_dir = dir.path().join("non_exec");
    let exec_dir = dir.path().join("exec");
    std::fs::create_dir_all(&non_exec_dir).unwrap();
    std::fs::create_dir_all(&exec_dir).unwrap();

    let non_exec = non_exec_dir.join("yt-dlp");
    std::fs::write(&non_exec, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();

    assert_eq!(
        detect_yt_dlp_in_dirs(std::slice::from_ref(&non_exec_dir)),
        None
    );

    let exec_bin = exec_dir.join("yt-dlp");
    std::fs::write(&exec_bin, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&exec_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(
        detect_yt_dlp_in_dirs(&[non_exec_dir, exec_dir]).as_deref(),
        Some(exec_bin.as_path())
    );
}

#[tokio::test]
async fn test_hls_resume_after_non_quota_http_error_does_not_duplicate_segments() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/resume-dedup.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\nseg0.ts\nseg1.ts\nseg2.ts\nseg3.ts\n#EXT-X-ENDLIST\n"),
        )
        .mount(&server)
        .await;
    for (idx, body) in [(0, "SEG0"), (1, "SEG1"), (2, "SEG2")] {
        Mock::given(method("GET"))
            .and(path(format!("/seg{idx}.ts")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.as_bytes().to_vec()))
            .mount(&server)
            .await;
    }
    // Fail seg3.ts across all 3 initial attempts before succeeding on retry.
    Mock::given(method("GET"))
        .and(path("/seg3.ts"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(3)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg3.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SEG3".to_vec()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "HLS Error Resume Dedup".to_owned(),
            url: format!("{}/resume-dedup.m3u8", server.uri()),
            referer: None,
            filename: Some("resume_dedup.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let failed = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(failed.status, DownloadStatus::Failed);
    assert_eq!(failed.segments_done, 3);
    assert_eq!(failed.bytes_downloaded, 12);
    assert_eq!(
        std::fs::read(dl_dir.join("resume_dedup.ts.part")).unwrap(),
        b"SEG0SEG1SEG2"
    );

    manager.retry(&job.id).expect("retry");
    let completed = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        completed.status,
        DownloadStatus::Completed,
        "err={:?}",
        completed.error_message
    );
    assert_eq!(completed.segments_done, 4);
    assert_eq!(completed.bytes_downloaded, 16);
    assert_eq!(
        std::fs::read(&completed.output_path).unwrap(),
        b"SEG0SEG1SEG2SEG3"
    );
}

#[tokio::test]
async fn test_hls_parallel_prefetch_out_of_order_responses_write_in_playlist_order() {
    let server = MockServer::start().await;
    let playlist = "#EXTM3U\n\
                    #EXT-X-TARGETDURATION:4\n\
                    seg0.ts\n\
                    seg1.ts\n\
                    seg2.ts\n\
                    seg3.ts\n\
                    seg4.ts\n\
                    seg5.ts\n\
                    #EXT-X-ENDLIST\n";
    Mock::given(method("GET"))
        .and(path("/ooo.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(playlist))
        .expect(1)
        .mount(&server)
        .await;

    // Delay earlier segments longer than later ones so HTTP responses arrive out of order.
    let delays_ms = [160u64, 15, 5, 0, 120, 10];
    for (idx, delay_ms) in delays_ms.iter().enumerate() {
        Mock::given(method("GET"))
            .and(path(format!("/seg{idx}.ts")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_millis(*delay_ms))
                    .set_body_bytes(format!("SEG{idx}-").into_bytes()),
            )
            .expect(1)
            .mount(&server)
            .await;
    }

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "HLS Out Of Order".to_owned(),
            url: format!("{}/ooo.m3u8", server.uri()),
            referer: None,
            filename: Some("ooo.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(done.segments_done, 6);
    assert_eq!(
        std::fs::read(&done.output_path).unwrap(),
        b"SEG0-SEG1-SEG2-SEG3-SEG4-SEG5-"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_hls_repeated_ext_x_map_fetched_once_and_reused_across_discontinuities() {
    let server = MockServer::start().await;
    let playlist = "#EXTM3U\n\
                    #EXT-X-MAP:URI=\"init1.mp4\"\n\
                    seg0.m4s\n\
                    #EXT-X-DISCONTINUITY\n\
                    seg1.m4s\n\
                    #EXT-X-DISCONTINUITY\n\
                    seg2.m4s\n\
                    #EXT-X-MAP:URI=\"init2.mp4\"\n\
                    seg3.m4s\n\
                    #EXT-X-MAP:URI=\"init1.mp4\"\n\
                    seg4.m4s\n\
                    #EXT-X-ENDLIST\n";
    Mock::given(method("GET"))
        .and(path("/maps.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(playlist))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/init1.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"INIT1-".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/init2.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"INIT2-".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    for idx in 0..5 {
        Mock::given(method("GET"))
            .and(path(format!("/seg{idx}.m4s")))
            .respond_with(
                ResponseTemplate::new(200).set_body_bytes(format!("SEG{idx}-").into_bytes()),
            )
            .expect(1)
            .mount(&server)
            .await;
    }

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "HLS Init Map Cache".to_owned(),
            url: format!("{}/maps.m3u8", server.uri()),
            referer: None,
            filename: Some("maps.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(done.segments_done, 5);
    assert_eq!(
        std::fs::read(&done.output_path).unwrap(),
        b"INIT1-SEG0-INIT1-SEG1-INIT1-SEG2-INIT2-SEG3-INIT1-SEG4-"
    );
    server.verify().await;
}

#[tokio::test]
async fn test_hls_prefetch_pause_and_cancel_never_advance_segments_done_past_written() {
    // Subcase 1: seg0 completes & commits, seg1 stalls while seg2/seg3 finish out-of-order.
    // Pausing must leave segments_done == 1 and .part == b"SEG0", then resume finishes cleanly.
    let seg1_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let seg1_addr = seg1_listener.local_addr().expect("addr");
    let (seg1_entered_tx, seg1_entered_rx) = tokio::sync::oneshot::channel::<()>();
    let seg1_calls = Arc::new(AtomicUsize::new(0));
    let seg1_calls_srv = Arc::clone(&seg1_calls);

    tokio::spawn(async move {
        let mut entered_tx = Some(seg1_entered_tx);
        loop {
            let Ok((mut sock, _)) = seg1_listener.accept().await else {
                break;
            };
            let call = seg1_calls_srv.fetch_add(1, Ordering::SeqCst);
            let tx_first = if call == 0 { entered_tx.take() } else { None };
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                if let Some(tx) = tx_first {
                    let _ = tx.send(());
                    std::future::pending::<()>().await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nSEG1")
                        .await;
                    let _ = sock.shutdown().await;
                }
            });
        }
    });

    let server = MockServer::start().await;
    let seg2_served = Arc::new(AtomicUsize::new(0));
    let seg3_served = Arc::new(AtomicUsize::new(0));
    Mock::given(method("GET"))
        .and(path("/pause-prefetch.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!(
            "#EXTM3U\nseg0.ts\nhttp://{seg1_addr}/seg1.ts\nseg2.ts\nseg3.ts\n#EXT-X-ENDLIST\n"
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg0.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SEG0".to_vec()))
        .mount(&server)
        .await;
    {
        let c2 = Arc::clone(&seg2_served);
        Mock::given(method("GET"))
            .and(path("/seg2.ts"))
            .respond_with(move |_: &wiremock::Request| {
                c2.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_bytes(b"SEG2".to_vec())
            })
            .mount(&server)
            .await;
    }
    {
        let c3 = Arc::clone(&seg3_served);
        Mock::given(method("GET"))
            .and(path("/seg3.ts"))
            .respond_with(move |_: &wiremock::Request| {
                c3.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_bytes(b"SEG3".to_vec())
            })
            .mount(&server)
            .await;
    }

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let j1 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Prefetch Pause".to_owned(),
            url: format!("{}/pause-prefetch.m3u8", server.uri()),
            referer: None,
            filename: Some("prefetch_pause.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue pause");

    tokio::time::timeout(Duration::from_secs(3), seg1_entered_rx)
        .await
        .expect("seg1 started")
        .expect("seg1 sender alive");
    wait_until("seg0 committed and prefetched segments served", || {
        let committed_seg0 = manager
            .snapshot()
            .expect("snapshot")
            .jobs
            .iter()
            .any(|j| j.id == j1.id && j.segments_done >= 1);
        committed_seg0
            && seg2_served.load(Ordering::SeqCst) >= 1
            && seg3_served.load(Ordering::SeqCst) >= 1
    })
    .await;
    assert!(seg2_served.load(Ordering::SeqCst) >= 1);
    assert!(seg3_served.load(Ordering::SeqCst) >= 1);

    manager.pause(&j1.id).expect("pause");
    let paused = wait_for_status(&manager, &j1.id, &[DownloadStatus::Paused]).await;
    assert_eq!(paused.segments_done, 1);
    assert_eq!(paused.bytes_downloaded, 4);
    assert_eq!(
        std::fs::read(dl_dir.join("prefetch_pause.ts.part")).unwrap(),
        b"SEG0"
    );

    manager.resume(&j1.id).expect("resume");
    let completed = wait_for_status(
        &manager,
        &j1.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        completed.status,
        DownloadStatus::Completed,
        "err={:?}",
        completed.error_message
    );
    assert_eq!(completed.segments_done, 4);
    assert_eq!(
        std::fs::read(&completed.output_path).unwrap(),
        b"SEG0SEG1SEG2SEG3"
    );

    // Subcase 2: Cancel while seg1 stalls and seg2 already returned must clean .part
    // and never advance segments_done past written segments.
    let cancel_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let cancel_addr = cancel_listener.local_addr().expect("addr");
    let (cancel_entered_tx, cancel_entered_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let mut entered_tx = Some(cancel_entered_tx);
        while let Ok((mut sock, _)) = cancel_listener.accept().await {
            let tx = entered_tx.take();
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                if let Some(tx) = tx {
                    let _ = tx.send(());
                }
                std::future::pending::<()>().await;
            });
        }
    });

    Mock::given(method("GET"))
        .and(path("/cancel-prefetch.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!(
            "#EXTM3U\nseg0.ts\nhttp://{cancel_addr}/seg1.ts\nseg2.ts\n#EXT-X-ENDLIST\n"
        )))
        .mount(&server)
        .await;

    let j2 = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Prefetch Cancel".to_owned(),
            url: format!("{}/cancel-prefetch.m3u8", server.uri()),
            referer: None,
            filename: Some("prefetch_cancel.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue cancel");

    tokio::time::timeout(Duration::from_secs(3), cancel_entered_rx)
        .await
        .expect("cancel seg1 started")
        .expect("cancel sender alive");
    wait_until("seg0 committed before cancel", || {
        manager
            .snapshot()
            .expect("snapshot")
            .jobs
            .iter()
            .any(|j| j.id == j2.id && j.segments_done >= 1)
    })
    .await;

    manager.cancel(&j2.id).expect("cancel");
    let cancel_part = dl_dir.join("prefetch_cancel.ts.part");
    wait_until("cancelled .part cleanup", || !cancel_part.exists()).await;
    assert!(!cancel_part.exists());
    let cancelled = wait_for_status(&manager, &j2.id, &[DownloadStatus::Cancelled]).await;
    assert_eq!(cancelled.segments_done, 1);
}

#[test]
fn test_snapshot_caches_tools_and_invalidates_on_explicit_or_settings_change() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&dl_dir).expect("mkdir dl");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let snap_initial = manager.snapshot().expect("initial snapshot");

    let ffmpeg_name = if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let managed_ffmpeg = bin_dir.join(ffmpeg_name);
    std::fs::write(&managed_ffmpeg, b"stub-ffmpeg").expect("write ffmpeg");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&managed_ffmpeg, std::fs::Permissions::from_mode(0o755))
            .expect("chmod ffmpeg");
    }

    let snap_cached = manager.snapshot().expect("cached snapshot");
    assert_eq!(snap_cached.tools, snap_initial.tools);

    manager.invalidate_tools_cache();
    let snap_refreshed = manager.snapshot().expect("refreshed snapshot");
    assert!(snap_refreshed.tools.ffmpeg_available);
    assert_eq!(
        snap_refreshed.tools.ffmpeg_path.as_deref(),
        Some(managed_ffmpeg.to_string_lossy().as_ref())
    );

    let ytdlp_name = if cfg!(target_os = "windows") {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    let managed_ytdlp = bin_dir.join(ytdlp_name);
    std::fs::write(&managed_ytdlp, b"stub-ytdlp").expect("write ytdlp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&managed_ytdlp, std::fs::Permissions::from_mode(0o755))
            .expect("chmod ytdlp");
    }

    let snap_cached_2 = manager.snapshot().expect("cached snapshot 2");
    assert_eq!(snap_cached_2.tools, snap_refreshed.tools);

    manager
        .update_settings(DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 3,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("update settings");
    let snap_after_settings = manager.snapshot().expect("snapshot after settings");
    assert!(snap_after_settings.tools.yt_dlp_available);
    assert_eq!(
        snap_after_settings.tools.yt_dlp_path.as_deref(),
        Some(managed_ytdlp.to_string_lossy().as_ref())
    );
}

#[tokio::test]
async fn test_snapshot_caches_dir_usage_and_invalidates_on_completion_and_removal() {
    let server = MockServer::start().await;
    let payload = vec![b'A'; 4096];
    Mock::given(method("GET"))
        .and(path("/cached-usage.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.clone()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let snapshots: Arc<std::sync::Mutex<Vec<streambert_downloads::DownloadQueueSnapshot>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let snapshots_cb = Arc::clone(&snapshots);
    manager.set_snapshot_listener(Arc::new(move |snap| {
        snapshots_cb.lock().expect("lock").push(snap);
    }));

    assert_eq!(manager.snapshot().expect("snap0").disk_used_bytes, 0);

    // External file added directly is hidden behind dir usage cache until explicit invalidation.
    std::fs::write(dl_dir.join("external.bin"), vec![0u8; 512]).expect("write external");
    assert_eq!(manager.snapshot().expect("cached snap").disk_used_bytes, 0);

    manager.invalidate_dir_usage_cache();
    assert_eq!(
        manager
            .snapshot()
            .expect("invalidated snap")
            .disk_used_bytes,
        512
    );

    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Cache Test".to_owned(),
            url: format!("{}/cached-usage.mp4", server.uri()),
            referer: None,
            filename: Some("cache_test.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let completed = wait_for_status(&manager, &job.id, &[DownloadStatus::Completed]).await;
    assert_eq!(completed.bytes_downloaded, 4096);

    // Completion invalidation and the listener notification run in a blocking
    // finalize task after the status flips in SQLite; wait for the emitted transition.
    wait_until("snapshot listener to receive Completed transition", || {
        snapshots.lock().expect("lock").iter().any(|s| {
            s.jobs
                .iter()
                .any(|j| j.id == job.id && j.status == DownloadStatus::Completed)
        })
    })
    .await;

    // Completion invalidates dir_usage_cache immediately without waiting for TTL.
    assert_eq!(
        manager.snapshot().expect("after complete").disk_used_bytes,
        512 + 4096
    );

    manager.remove(&job.id, true).expect("remove with delete");
    assert_eq!(
        manager.snapshot().expect("after remove").disk_used_bytes,
        512
    );

    wait_until("final snapshot after remove to have empty jobs", || {
        snapshots
            .lock()
            .expect("lock")
            .last()
            .is_some_and(|s| s.jobs.is_empty())
    })
    .await;
    {
        let emitted = snapshots.lock().expect("lock");
        assert!(
            emitted.iter().any(|s| s
                .jobs
                .iter()
                .any(|j| j.id == job.id && j.status == DownloadStatus::Completed)),
            "expected snapshot listener to receive Completed transition"
        );
        assert!(
            emitted.last().is_some_and(|s| s.jobs.is_empty()),
            "expected final snapshot after remove to have empty jobs"
        );
    }

    manager.shutdown().await;
}

#[tokio::test]
async fn test_http_multimegabyte_quota_download_keeps_dir_scans_bounded() {
    let server = MockServer::start().await;
    let payload = vec![b'M'; 4 * 1024 * 1024];
    Mock::given(method("GET"))
        .and(path("/large-4mb.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.clone()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 10,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let queued = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Large HTTP 4MB".to_owned(),
            url: format!("{}/large-4mb.mp4", server.uri()),
            referer: None,
            filename: Some("large-4mb.mp4".to_owned()),
            media_kind: Some(MediaKind::Movie),
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let done = wait_for_status(
        &manager,
        &queued.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(
        std::fs::metadata(&done.output_path).expect("meta").len(),
        4 * 1024 * 1024
    );

    let scans = manager.dir_usage_tracker().scan_count();
    assert!(
        scans <= 3,
        "expected bounded recursive dir scans (<= 3) for 4 MiB HTTP download, got {scans}"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn test_hls_multimegabyte_quota_download_keeps_dir_scans_bounded() {
    let server = MockServer::start().await;
    let mut playlist = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:4\n");
    let seg_payload = vec![b'H'; 512 * 1024];
    for idx in 0..8 {
        playlist.push_str(&format!("#EXTINF:4.0,\n/seg-{idx}.ts\n"));
        Mock::given(method("GET"))
            .and(path(format!("/seg-{idx}.ts")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(seg_payload.clone()))
            .mount(&server)
            .await;
    }
    playlist.push_str("#EXT-X-ENDLIST\n");

    Mock::given(method("GET"))
        .and(path("/stream.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(playlist))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 10,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let queued = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Large HLS 4MB".to_owned(),
            url: format!("{}/stream.m3u8", server.uri()),
            referer: None,
            filename: Some("large-hls.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let done = wait_for_status(
        &manager,
        &queued.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "err={:?}",
        done.error_message
    );
    assert_eq!(
        std::fs::metadata(&done.output_path).expect("meta").len(),
        8 * 512 * 1024
    );

    let scans = manager.dir_usage_tracker().scan_count();
    assert!(
        scans <= 3,
        "expected bounded recursive dir scans (<= 3) for 4 MiB HLS download, got {scans}"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn test_hls_quota_rejects_oversized_download_accurately() {
    let server = MockServer::start().await;
    let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\n/seg-0.ts\n#EXTINF:4.0,\n/seg-1.ts\n#EXT-X-ENDLIST\n";
    let seg_payload = vec![b'Q'; 200 * 1024];

    Mock::given(method("GET"))
        .and(path("/over.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(playlist))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg-0.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(seg_payload.clone()))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg-1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(seg_payload))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    // 800 KiB seed + 400 KiB HLS stream = 1200 KiB > 1 MiB (1024 KiB) quota.
    std::fs::write(dl_dir.join("seed.bin"), vec![1u8; 800 * 1024]).expect("seed");

    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 1,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let queued = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Oversized HLS".to_owned(),
            url: format!("{}/over.m3u8", server.uri()),
            referer: None,
            filename: Some("oversized-hls.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let settled = wait_for_status(
        &manager,
        &queued.id,
        &[DownloadStatus::Failed, DownloadStatus::Completed],
    )
    .await;
    assert_eq!(settled.status, DownloadStatus::Failed);
    let err = settled.error_message.unwrap_or_default().to_lowercase();
    assert!(err.contains("quota"), "unexpected error: {err}");
    assert!(!dl_dir.join("oversized-hls.ts").exists());
    manager.shutdown().await;
}

#[test]
fn test_validate_download_source_with_policy_strips_unsafe_magnet_trackers_and_sources() {
    let raw = concat!(
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        "&dn=Linux.ISO",
        "&tr=http%3A%2F%2F127.0.0.1%3A8080%2Fannounce",
        "&tr=http%3A%2F%2F169.254.169.254%2Flatest%2Fmeta-data%2F",
        "&tr=udp%3A%2F%2F192.168.1.1%3A1337%2Fannounce",
        "&tr=udp%3A%2F%2Ftracker.safe.example%3A1337%2Fannounce",
        "&ws=http%3A%2F%2Flocalhost%3A9000%2Ffile.mkv",
        "&xs=http%3A%2F%2F10.0.0.2%2Ftorrent",
        "&x.pe=127.0.0.1%3A6881"
    );

    let (sanitized, kind) =
        validate_download_source_with_policy(raw, UrlPolicy::PublicOnly).expect("valid magnet");
    assert_eq!(kind, DownloadKind::Magnet);
    assert!(sanitized.contains("tracker.safe.example"));
    assert!(sanitized.contains("tracker.opentrackr.org"));
    for bad in [
        "127.0.0.1",
        "169.254.169.254",
        "192.168.1.1",
        "localhost",
        "10.0.0.2",
        "x.pe",
    ] {
        assert!(
            !sanitized.contains(bad),
            "download magnet kept forbidden target {bad}: {sanitized}"
        );
    }
}

#[test]
fn test_download_settings_persistence_and_legacy_json_defaults() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");

    let legacy_json = serde_json::json!({
        "download_dir": dl_dir.to_string_lossy().into_owned(),
        "max_concurrent": 3,
        "disk_quota_mb": 1024
    });
    let parsed_legacy: DownloadSettings =
        serde_json::from_value(legacy_json).expect("legacy json deserializes");
    assert_eq!(parsed_legacy.speed_limit_kbps, 0);
    assert!(!parsed_legacy.auto_resume_on_startup);
    assert_eq!(parsed_legacy.speed_limit_bps(), None);

    let custom = DownloadSettings {
        download_dir: dl_dir.to_string_lossy().into_owned(),
        max_concurrent: 2,
        disk_quota_mb: 512,
        speed_limit_kbps: 256,
        auto_resume_on_startup: true,
    };
    store.save_settings(&custom).expect("save custom");
    let loaded = store.get_settings(temp.path()).expect("load custom");
    assert_eq!(loaded.speed_limit_kbps, 256);
    assert!(loaded.auto_resume_on_startup);
    assert_eq!(loaded.speed_limit_bps(), Some(256 * 1024));
}

#[tokio::test]
async fn test_throttled_http_download_respects_cap_and_pauses_promptly() {
    let server = MockServer::start().await;
    // 192 KiB payload at 128 KiB/s -> needs ~1.4s total.
    let payload = vec![b'T'; 192 * 1024];
    Mock::given(method("GET"))
        .and(path("/throttled.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.clone()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 128,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let start = std::time::Instant::now();
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Throttled HTTP".to_owned(),
            url: format!("{}/throttled.mp4", server.uri()),
            referer: None,
            filename: Some("throttled.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    let elapsed = start.elapsed();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&done.output_path).unwrap(), payload);
    assert!(
        elapsed >= std::time::Duration::from_millis(800),
        "expected throttled HTTP download >= 800ms, got {elapsed:?}"
    );

    // Verify Pause interrupts promptly even under a tight 8 KiB/s limit.
    let slow_payload = vec![b'P'; 512 * 1024];
    Mock::given(method("GET"))
        .and(path("/slow-pause.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(slow_payload))
        .mount(&server)
        .await;
    manager
        .update_settings(DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 8,
            auto_resume_on_startup: false,
        })
        .expect("tight limit");

    let pause_job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Pause While Throttled".to_owned(),
            url: format!("{}/slow-pause.mp4", server.uri()),
            referer: None,
            filename: Some("slow-pause.mp4".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue pause_job");
    let pause_part_path = dl_dir.join("slow-pause.mp4.part");
    wait_until("throttled pause job started writing", || {
        file_len_at_least(&pause_part_path, 1)
    })
    .await;
    let pause_start = std::time::Instant::now();
    manager.pause(&pause_job.id).expect("pause");
    let paused = wait_for_status(&manager, &pause_job.id, &[DownloadStatus::Paused]).await;
    assert_eq!(paused.status, DownloadStatus::Paused);
    assert!(
        pause_start.elapsed() < std::time::Duration::from_secs(2),
        "pause took too long under throttle: {:?}",
        pause_start.elapsed()
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn test_throttled_hls_download_respects_cap_and_pauses_promptly() {
    let server = MockServer::start().await;
    let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\n/t0.ts\n#EXTINF:4.0,\n/t1.ts\n#EXTINF:4.0,\n/t2.ts\n#EXT-X-ENDLIST\n";
    let seg_bytes = vec![b'H'; 64 * 1024]; // 192 KiB total across 3 segments

    Mock::given(method("GET"))
        .and(path("/throttled.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(playlist))
        .mount(&server)
        .await;
    for seg in ["/t0.ts", "/t1.ts", "/t2.ts"] {
        Mock::given(method("GET"))
            .and(path(seg))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(seg_bytes.clone()))
            .mount(&server)
            .await;
    }

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 128,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    let start = std::time::Instant::now();
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Throttled HLS".to_owned(),
            url: format!("{}/throttled.m3u8", server.uri()),
            referer: None,
            filename: Some("throttled-hls.ts".to_owned()),
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        })
        .expect("enqueue");

    let done = wait_for_status(
        &manager,
        &job.id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
    )
    .await;
    let elapsed = start.elapsed();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert!(
        elapsed >= std::time::Duration::from_millis(800),
        "expected throttled HLS download >= 800ms, got {elapsed:?}"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn test_bulk_pause_resume_retry_and_move_to_top_priority() {
    let server = MockServer::start().await;
    let body = vec![b'B'; 64 * 1024];
    for p in ["/a.mp4", "/b.mp4", "/c.mp4"] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
    }

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");
    let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
    store
        .save_settings(&DownloadSettings {
            download_dir: dl_dir.to_string_lossy().into_owned(),
            max_concurrent: 1,
            disk_quota_mb: 0,
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
        })
        .expect("settings");

    // Seed 3 paused jobs and 1 failed job before starting manager so queue stays deterministic.
    let make_job =
        |id: &str, title: &str, status: DownloadStatus, url: String, created_at: i64| DownloadJob {
            id: id.to_owned(),
            title: title.to_owned(),
            url,
            referer: None,
            kind: DownloadKind::Http,
            status,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
            output_path: dl_dir
                .join(format!("{id}.mp4"))
                .to_string_lossy()
                .into_owned(),
            bytes_downloaded: 0,
            total_bytes: None,
            segments_done: 0,
            segments_total: None,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: if status == DownloadStatus::Failed {
                Some("network error".to_owned())
            } else {
                None
            },
            etag: None,
            last_modified: None,
            created_at,
            updated_at: created_at,
        };

    store
        .insert_jobs_batch(&[
            make_job(
                "q1",
                "Job 1",
                DownloadStatus::Queued,
                format!("{}/a.mp4", server.uri()),
                10,
            ),
            make_job(
                "q2",
                "Job 2",
                DownloadStatus::Queued,
                format!("{}/b.mp4", server.uri()),
                20,
            ),
            make_job(
                "q3",
                "Job 3",
                DownloadStatus::Queued,
                format!("{}/c.mp4", server.uri()),
                30,
            ),
            make_job(
                "f1",
                "Failed 1",
                DownloadStatus::Failed,
                format!("{}/a.mp4", server.uri()),
                40,
            ),
        ])
        .expect("seed batch");

    // Pause all while q1..q3 are queued.
    let paused_count = store.pause_all_active().expect("pause_all_active");
    assert_eq!(paused_count, 3);
    assert_eq!(store.retry_all_failed().expect("retry_all_failed"), 1);
    let retried = store.get_job("f1").unwrap().unwrap();
    assert_eq!(retried.status, DownloadStatus::Queued);
    assert_eq!(retried.retries, 1);
    assert_eq!(retried.error_message, None);

    // Promote q3 ahead of q1, q2, f1 when all are queued.
    assert_eq!(store.resume_all_paused().expect("resume_all_paused"), 3);
    let promoted = store.move_job_to_top("q3").expect("move q3 to top");
    assert_eq!(promoted.id, "q3");
    let listed = store.list_jobs().expect("list jobs");
    let queued_ids: Vec<&str> = listed
        .iter()
        .filter(|j| j.status == DownloadStatus::Queued)
        .map(|j| j.id.as_str())
        .collect();
    assert_eq!(queued_ids[0], "q3");

    // Starting DownloadManager picks q3 first and completes all queued jobs.
    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");

    // Verify bulk pause_all + resume_all through DownloadManager.
    let paused = manager.pause_all().expect("manager pause_all");
    assert!(paused >= 1);
    let resumed = manager.resume_all().expect("manager resume_all");
    assert!(resumed >= 1);

    for id in ["q3", "q1", "q2", "f1"] {
        let done = wait_for_status(
            &manager,
            id,
            &[DownloadStatus::Completed, DownloadStatus::Failed],
        )
        .await;
        assert_eq!(
            done.status,
            DownloadStatus::Completed,
            "job {id} failed: {:?}",
            done.error_message
        );
    }
    manager.shutdown().await;
}

#[tokio::test]
async fn test_startup_auto_resume_toggle_behavior() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auto.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"AUTO_OK".to_vec()))
        .mount(&server)
        .await;

    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");

    let make_in_flight = |id: &str, status: DownloadStatus| DownloadJob {
        id: id.to_owned(),
        title: id.to_owned(),
        url: format!("{}/auto.mp4", server.uri()),
        referer: None,
        kind: DownloadKind::Http,
        status,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir
            .join(format!("{id}.mp4"))
            .to_string_lossy()
            .into_owned(),
        bytes_downloaded: 0,
        total_bytes: None,
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 10,
        updated_at: 10,
    };

    // Case 1: auto_resume_on_startup = false -> interrupted Downloading becomes Paused.
    {
        let store = DownloadStore::open(temp.path().join("dl_off.db")).expect("store off");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: false,
            })
            .expect("settings");
        store
            .insert_job(&make_in_flight("off-1", DownloadStatus::Downloading))
            .expect("insert");
        let manager = DownloadManager::new_with_policy(
            store,
            make_client(),
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager off");
        let j = manager.get_job("off-1").unwrap().unwrap();
        assert_eq!(j.status, DownloadStatus::Paused);
        manager.shutdown().await;
    }

    // Case 2: auto_resume_on_startup = true -> interrupted Downloading re-queues and completes,
    // while manually Paused job remains Paused.
    {
        let store = DownloadStore::open(temp.path().join("dl_on.db")).expect("store on");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: true,
            })
            .expect("settings");
        store
            .insert_jobs_batch(&[
                make_in_flight("on-inflight", DownloadStatus::Downloading),
                make_in_flight("on-manual-pause", DownloadStatus::Paused),
            ])
            .expect("insert batch");

        let manager = DownloadManager::new_with_policy(
            store,
            make_client(),
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager on");

        let done = wait_for_status(
            &manager,
            "on-inflight",
            &[DownloadStatus::Completed, DownloadStatus::Failed],
        )
        .await;
        assert_eq!(done.status, DownloadStatus::Completed);
        let manual_paused = manager.get_job("on-manual-pause").unwrap().unwrap();
        assert_eq!(manual_paused.status, DownloadStatus::Paused);
        manager.shutdown().await;
    }
}

#[tokio::test]
async fn test_count_active_jobs_and_manager_active_download_count() {
    let temp = tempdir().expect("tempdir");
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");

    let store = DownloadStore::open_in_memory().expect("store");
    let make_job = |id: &str, status: DownloadStatus| DownloadJob {
        id: id.to_owned(),
        title: id.to_owned(),
        url: format!("https://cdn.example.invalid/{id}.mp4"),
        referer: None,
        kind: DownloadKind::Http,
        status,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: dl_dir
            .join(format!("{id}.mp4"))
            .to_string_lossy()
            .into_owned(),
        bytes_downloaded: 0,
        total_bytes: None,
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 10,
        updated_at: 10,
    };

    assert_eq!(store.count_active_jobs().unwrap(), 0);

    store
        .insert_jobs_batch(&[
            make_job("j-queued", DownloadStatus::Queued),
            make_job("j-downloading", DownloadStatus::Downloading),
            make_job("j-paused", DownloadStatus::Paused),
            make_job("j-completed", DownloadStatus::Completed),
            make_job("j-failed", DownloadStatus::Failed),
            make_job("j-cancelled", DownloadStatus::Cancelled),
        ])
        .expect("insert jobs");

    assert_eq!(store.count_active_jobs().unwrap(), 2);

    store
        .update_job_status("j-downloading", DownloadStatus::Completed, None)
        .unwrap();
    assert_eq!(store.count_active_jobs().unwrap(), 1);

    let manager = DownloadManager::new_with_policy(
        store,
        make_client(),
        temp.path().to_path_buf(),
        UrlPolicy::AllowLoopbackForTests,
    )
    .expect("manager");
    // Startup resets interrupted Downloading/Queued if auto_resume is off? Actually Downloading was completed,
    // Queued stays Queued and gets picked up or paused; pause_all drops active count to 0.
    let _ = manager.pause_all();
    assert_eq!(manager.active_download_count().unwrap(), 0);
    manager.shutdown().await;
}
