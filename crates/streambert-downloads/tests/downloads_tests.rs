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
    sanitize_filename, validate_download_source, validate_download_url, DownloadJob, DownloadKind,
    DownloadSettings, DownloadStatus, EnqueueDownloadRequest,
};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn make_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("client")
}

async fn wait_for_status(
    manager: &DownloadManager,
    job_id: &str,
    expected: &[DownloadStatus],
) -> DownloadJob {
    for _ in 0..100 {
        let snap = manager.snapshot().expect("snapshot");
        if let Some(job) = snap.jobs.into_iter().find(|j| j.id == job_id) {
            if expected.contains(&job.status) {
                return job;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for job {job_id} to reach {expected:?}");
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
    std::fs::write(bin_dir.join(ytdlp_name), b"stub").expect("write ytdlp");
    std::fs::write(bin_dir.join(ffmpeg_name), b"stub").expect("write ffmpeg");

    let detected_yt = detect_yt_dlp_in_dirs(std::slice::from_ref(&bin_dir));
    assert_eq!(detected_yt.as_deref(), Some(bin_dir.join(ytdlp_name).as_path()));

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
        output_path: dl_dir.join("Resumable_Film.mp4").to_string_lossy().into_owned(),
        bytes_downloaded: 6,
        total_bytes: Some(12),
        segments_done: 0,
        segments_total: None,
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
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
    fallback_job.output_path = dl_dir.join("Fallback_Film.mp4").to_string_lossy().into_owned();
    fallback_job.bytes_downloaded = 8;
    fallback_job.total_bytes = Some(8);
    store.insert_job(&fallback_job).expect("insert fallback");

    let manager = DownloadManager::new(store, make_client(), temp.path().to_path_buf())
        .expect("manager");

    manager.resume("resume-1").expect("resume 1");
    manager.resume("fallback-1").expect("resume 2");

    let done1 = wait_for_status(&manager, "resume-1", &[DownloadStatus::Completed, DownloadStatus::Failed]).await;
    assert_eq!(done1.status, DownloadStatus::Completed, "err={:?}", done1.error_message);
    assert_eq!(done1.bytes_downloaded, 12);
    assert_eq!(std::fs::read(&done1.output_path).unwrap(), b"HELLO-WORLD!");
    assert!(!part_path.exists());

    let done2 = wait_for_status(&manager, "fallback-1", &[DownloadStatus::Completed, DownloadStatus::Failed]).await;
    assert_eq!(done2.status, DownloadStatus::Completed, "err={:?}", done2.error_message);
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
        })
        .expect("save settings");

    let manager = DownloadManager::new(store, make_client(), temp.path().to_path_buf())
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

    let settled = wait_for_status(&manager, &queued.id, &[DownloadStatus::Failed, DownloadStatus::Completed]).await;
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
        })
        .expect("save settings");

    let manager = DownloadManager::new(store, make_client(), temp.path().to_path_buf())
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
    let done = wait_for_status(&manager, &job.id, &[DownloadStatus::Completed, DownloadStatus::Failed]).await;
    assert_eq!(done.status, DownloadStatus::Completed, "err={:?}", done.error_message);
    assert_eq!(done.segments_done, 3);
    assert_eq!(done.segments_total, Some(3));
    assert_eq!(std::fs::read(&done.output_path).unwrap(), b"SEG1-SEG2-SEG3-");
}

#[tokio::test]
async fn test_concurrency_limit_respects_1x_to_4x_and_drains_queue() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let in_flight_srv = Arc::clone(&in_flight);
    let peak_srv = Arc::clone(&peak);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let current = in_flight_srv.fetch_add(1, Ordering::SeqCst) + 1;
            peak_srv.fetch_max(current, Ordering::SeqCst);
            let in_flight_conn = Arc::clone(&in_flight_srv);
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                tokio::time::sleep(Duration::from_millis(80)).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nDATA")
                    .await;
                let _ = sock.shutdown().await;
                in_flight_conn.fetch_sub(1, Ordering::SeqCst);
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
        })
        .expect("save settings");

    let manager = DownloadManager::new(store, make_client(), temp.path().to_path_buf())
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

    for j in &jobs {
        let settled = wait_for_status(&manager, &j.id, &[DownloadStatus::Completed, DownloadStatus::Failed]).await;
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
        })
        .expect("save settings");

    let manager = DownloadManager::new(store, make_client(), temp.path().to_path_buf())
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
    let recovered = wait_for_status(&manager, &job.id, &[DownloadStatus::Completed, DownloadStatus::Failed]).await;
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
        })
        .expect("save settings");

    let manager = DownloadManager::new(store, make_client(), temp.path().to_path_buf())
        .expect("manager");
    let job = manager
        .enqueue(EnqueueDownloadRequest {
            title: "Magnet Cancel Test".to_owned(),
            url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Sample".to_owned(),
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
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!dl_dir.join(".p2p").join(&job.id).exists());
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
        })
        .expect("save settings");

    let manager = DownloadManager::new(store, make_client(), temp.path().to_path_buf())
        .expect("manager");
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

    assert!(matches!(err, streambert_downloads::DownloadError::InvalidInput(_)));
    let snap = manager.snapshot().expect("snapshot");
    assert_eq!(snap.jobs.len(), 1);
    assert_eq!(snap.jobs[0].status, DownloadStatus::Queued);
}
