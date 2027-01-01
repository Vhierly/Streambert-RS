use super::{write_hls_segment_atomic, HlsPartSink};

struct FailingSink {
    data: Vec<u8>,
    fail_after_bytes: usize,
    flushed: bool,
}

impl FailingSink {
    fn new(initial: &[u8], fail_after_bytes: usize) -> Self {
        Self {
            data: initial.to_vec(),
            fail_after_bytes,
            flushed: false,
        }
    }
}

impl HlsPartSink for FailingSink {
    async fn write_all_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if self.data.len() + bytes.len() > self.fail_after_bytes {
            let partial = self.fail_after_bytes.saturating_sub(self.data.len());
            self.data.extend_from_slice(&bytes[..partial]);
            return Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "simulated partial write error",
            ));
        }
        self.data.extend_from_slice(bytes);
        Ok(())
    }

    async fn truncate_len(&mut self, len: u64) -> std::io::Result<()> {
        self.data.truncate(len as usize);
        Ok(())
    }

    async fn flush_bytes(&mut self) -> std::io::Result<()> {
        self.flushed = true;
        Ok(())
    }
}

#[tokio::test]
async fn test_write_hls_segment_rolls_back_on_partial_init_or_segment_write_error() {
    // 1. Failure mid-init_bytes truncates back to prev_written and flushes.
    let mut init_fail = FailingSink::new(b"PREV", 7);
    let err1 = write_hls_segment_atomic(&mut init_fail, 4, Some(b"INITMAP"), b"SEGMENT")
        .await
        .unwrap_err();
    assert_eq!(err1.kind(), std::io::ErrorKind::StorageFull);
    assert_eq!(init_fail.data, b"PREV");
    assert!(init_fail.flushed);

    // 2. Failure mid-segment_bytes when init_bytes is None truncates back to prev_written and flushes.
    let mut seg_only_fail = FailingSink::new(b"PREV", 6);
    let err2 = write_hls_segment_atomic(&mut seg_only_fail, 4, None, b"SEGMENT")
        .await
        .unwrap_err();
    assert_eq!(err2.kind(), std::io::ErrorKind::StorageFull);
    assert_eq!(seg_only_fail.data, b"PREV");
    assert!(seg_only_fail.flushed);

    // 3. Failure mid-segment_bytes when init_bytes is Some truncates back to prev_written and flushes.
    let mut seg_after_init_fail = FailingSink::new(b"PREV", 13);
    let err3 = write_hls_segment_atomic(&mut seg_after_init_fail, 4, Some(b"INITMAP"), b"SEGMENT")
        .await
        .unwrap_err();
    assert_eq!(err3.kind(), std::io::ErrorKind::StorageFull);
    assert_eq!(seg_after_init_fail.data, b"PREV");
    assert!(seg_after_init_fail.flushed);
}

#[tokio::test]
async fn test_persist_hls_error_checkpoint_flushes_progress_and_preserves_non_downloading_status() {
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;

    use super::persist_hls_error_checkpoint;
    use crate::store::DownloadStore;
    use crate::types::{DownloadJob, DownloadKind, DownloadStatus};

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DownloadStore::open(dir.path().join("dl.db")).unwrap());
    let part_path = dir.path().join("video.ts.part");
    let output_path = dir.path().join("video.ts");

    let mut job = DownloadJob {
        id: "hls-checkpoint-job".to_owned(),
        title: "Checkpoint Test".to_owned(),
        url: "https://example.com/playlist.m3u8".to_owned(),
        referer: None,
        kind: DownloadKind::Hls,
        status: DownloadStatus::Downloading,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: output_path.to_string_lossy().into_owned(),
        bytes_downloaded: 0,
        total_bytes: None,
        segments_done: 0,
        segments_total: Some(5),
        peers: 0,
        speed_bps: 1024,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 100,
        updated_at: 100,
    };
    store.insert_job(&job).unwrap();

    let mut file = tokio::fs::File::create(&part_path).await.unwrap();
    file.write_all(b"SEG0SEG1SEG2").await.unwrap();
    job.segments_done = 3;

    persist_hls_error_checkpoint(file, &part_path, &store, &mut job, 12, false)
        .await
        .expect("checkpoint baseline");

    let saved = store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(saved.status, DownloadStatus::Downloading);
    assert_eq!(saved.segments_done, 3);
    assert_eq!(saved.bytes_downloaded, 12);
    assert_eq!(saved.speed_bps, 0);
    assert_eq!(std::fs::read(&part_path).unwrap(), b"SEG0SEG1SEG2");

    // Concurrent non-downloading transition (e.g. Paused) must not be clobbered.
    store
        .update_job_status(&job.id, DownloadStatus::Paused, None)
        .unwrap();
    let empty_keep = tokio::fs::File::create(&part_path).await.unwrap();
    job.segments_done = 4;
    persist_hls_error_checkpoint(empty_keep, &part_path, &store, &mut job, 0, false)
        .await
        .expect("checkpoint paused fallback");
    let paused = store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(paused.status, DownloadStatus::Paused);
    assert_eq!(paused.segments_done, 3);
    assert!(part_path.exists());

    // Quota-style cleanup removes 0-byte .part when remove_empty_part is true.
    let empty_remove = tokio::fs::File::create(&part_path).await.unwrap();
    persist_hls_error_checkpoint(empty_remove, &part_path, &store, &mut job, 0, true)
        .await
        .expect("checkpoint empty remove");
    assert!(!part_path.exists());
}

#[tokio::test]
async fn test_persist_hls_error_checkpoint_surfaces_checkpoint_write_failure() {
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;

    use super::persist_hls_error_checkpoint;
    use crate::store::DownloadStore;
    use crate::types::{DownloadJob, DownloadKind, DownloadStatus};

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DownloadStore::open(dir.path().join("dl.db")).unwrap());
    let part_path = dir.path().join("video.ts.part");
    let output_path = dir.path().join("video.ts");
    let mut job = DownloadJob {
        id: "hls-checkpoint-write-failure".to_owned(),
        title: "Checkpoint Write Failure".to_owned(),
        url: "https://example.com/playlist.m3u8".to_owned(),
        referer: None,
        kind: DownloadKind::Hls,
        status: DownloadStatus::Downloading,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: output_path.to_string_lossy().into_owned(),
        bytes_downloaded: 0,
        total_bytes: None,
        segments_done: 0,
        segments_total: Some(5),
        peers: 0,
        speed_bps: 1024,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 100,
        updated_at: 100,
    };
    store.insert_job(&job).unwrap();

    let mut file = tokio::fs::File::create(&part_path).await.unwrap();
    file.write_all(b"SEG0SEG1SEG2").await.unwrap();
    job.segments_done = 3;

    store.inject_hls_checkpoint_write_failures(3);
    let result = persist_hls_error_checkpoint(file, &part_path, &store, &mut job, 12, false).await;
    assert!(
        result.is_err(),
        "checkpoint persistence failure must be surfaced"
    );

    let saved = store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(saved.status, DownloadStatus::Downloading);
    assert_eq!(saved.bytes_downloaded, 12);
    assert_eq!(saved.segments_done, 3);
    let checkpoint = store.get_hls_checkpoint(&job.id).unwrap();
    assert!(
        checkpoint.video.is_none(),
        "failed checkpoint save must not fabricate checkpoint state"
    );
}

#[tokio::test]
async fn test_persist_hls_error_checkpoint_surfaces_progress_and_fallback_failure() {
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;

    use super::persist_hls_error_checkpoint;
    use crate::store::DownloadStore;
    use crate::types::{DownloadJob, DownloadKind, DownloadStatus};

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DownloadStore::open(dir.path().join("dl.db")).unwrap());
    let part_path = dir.path().join("video.ts.part");
    let output_path = dir.path().join("video.ts");
    let mut job = DownloadJob {
        id: "hls-checkpoint-fallback-failure".to_owned(),
        title: "Checkpoint Fallback Failure".to_owned(),
        url: "https://example.com/playlist.m3u8".to_owned(),
        referer: None,
        kind: DownloadKind::Hls,
        status: DownloadStatus::Downloading,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: output_path.to_string_lossy().into_owned(),
        bytes_downloaded: 0,
        total_bytes: None,
        segments_done: 0,
        segments_total: Some(5),
        peers: 0,
        speed_bps: 1024,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 100,
        updated_at: 100,
    };
    store.insert_job(&job).unwrap();

    let mut file = tokio::fs::File::create(&part_path).await.unwrap();
    file.write_all(b"SEG0SEG1SEG2").await.unwrap();
    job.segments_done = 3;

    // Three retries for progress plus three for the full-job fallback.
    store.inject_job_write_failures(6);
    let result = persist_hls_error_checkpoint(file, &part_path, &store, &mut job, 12, false).await;
    assert!(
        result.is_err(),
        "progress and fallback persistence failures must be surfaced"
    );

    let saved = store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(saved.status, DownloadStatus::Downloading);
    assert_eq!(saved.bytes_downloaded, 0);
    assert_eq!(saved.segments_done, 0);
    let checkpoint = store.get_hls_checkpoint(&job.id).unwrap();
    assert!(
        checkpoint.video.is_none(),
        "checkpoint must not advance after progress persistence failed"
    );
}

#[tokio::test]
async fn test_hls_resume_truncates_unflushed_segment_write_before_append() {
    use std::sync::Arc;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::sync::watch;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::download_hls_job_inner;
    use crate::http_dl::{part_path_for, ControlSignal};
    use crate::store::{DownloadStore, HlsCheckpointSlot};
    use crate::types::DownloadStatus;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/playlist.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "#EXTM3U\n#EXTINF:4,\n/seg0.ts\n#EXTINF:4,\n/seg1.ts\n#EXTINF:4,\n/seg2.ts\n#EXT-X-ENDLIST\n",
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg0.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"S0".to_vec()))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"S1".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/seg2.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"S2".to_vec()))
        .expect(1)
        .mount(&server)
        .await;

    let temp = tempfile::tempdir().unwrap();
    let dl_dir = temp.path().join("downloads");
    let store = Arc::new(DownloadStore::open(temp.path().join("dl.db")).unwrap());
    let output_path = dl_dir.join("movie.ts");
    let mut job = make_test_hls_job(
        "hls-crash-unflushed-muxed",
        format!("{}/playlist.m3u8", server.uri()),
        &output_path,
    );
    job.segments_done = 1;
    job.bytes_downloaded = 2;
    store.insert_job(&job).unwrap();

    // Persisted checkpoint covers S0 only; S1 was written to .part before the crash and never flushed.
    let playlist_url = url::Url::parse(&format!("{}/playlist.m3u8", server.uri())).unwrap();
    let playlist = "#EXTM3U\n#EXTINF:4,\n/seg0.ts\n#EXTINF:4,\n/seg1.ts\n#EXTINF:4,\n/seg2.ts\n#EXT-X-ENDLIST\n";
    let segments = crate::hls::parse_media_playlist_segments_with_policy(
        &playlist_url,
        playlist,
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    let identity = super::playlist_identity(&playlist_url, &segments);
    store
        .save_hls_checkpoint(&job.id, HlsCheckpointSlot::Video, 1, 2, &identity)
        .unwrap();
    std::fs::create_dir_all(&dl_dir).unwrap();
    std::fs::write(part_path_for(&output_path), b"S0S1").unwrap();

    let (_tx, rx) = watch::channel(ControlSignal::Run);
    let status = download_hls_job_inner::<super::mux::FfmpegMuxer>(
        &reqwest::Client::new(),
        &store,
        job.clone(),
        &dl_dir,
        None,
        rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();

    assert_eq!(status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&output_path).unwrap(), b"S0S1S2");
    let saved = store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(saved.status, DownloadStatus::Completed);
    assert_eq!(saved.bytes_downloaded, 6);
    assert!(!part_path_for(&output_path).exists());
}

#[tokio::test]
async fn test_hls_demuxed_resume_truncates_unflushed_audio_segment_before_append() {
    use std::sync::Arc;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::sync::watch;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::{download_hls_job_inner, hls_audio_part_path, hls_mux_part_path};
    use crate::http_dl::{part_path_for, ControlSignal};
    use crate::store::{DownloadStore, HlsCheckpointSlot};
    use crate::types::DownloadStatus;

    let server = MockServer::start().await;
    let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"EN\",DEFAULT=YES,URI=\"/audio.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=3000000,AUDIO=\"aud\"
/video.m3u8
";
    let video_pl = "#EXTM3U\n#EXTINF:4,\n/v0.ts\n#EXTINF:4,\n/v1.ts\n#EXT-X-ENDLIST\n";
    let audio_pl = "#EXTM3U\n#EXTINF:4,\n/a0.ts\n#EXTINF:4,\n/a1.ts\n#EXT-X-ENDLIST\n";
    for (route, body, expect) in [
        ("/master.m3u8", master, 1u64),
        ("/video.m3u8", video_pl, 1),
        ("/audio.m3u8", audio_pl, 1),
    ] {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .expect(expect)
            .mount(&server)
            .await;
    }
    for route in ["/v0.ts", "/v1.ts", "/a0.ts"] {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(Vec::new()))
            .expect(0)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/a1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"A1".to_vec()))
        .expect(1)
        .mount(&server)
        .await;

    let temp = tempfile::tempdir().unwrap();
    let dl_dir = temp.path().join("downloads");
    let store = Arc::new(DownloadStore::open(temp.path().join("dl.db")).unwrap());
    let output_path = dl_dir.join("movie.mp4");
    let mut job = make_test_hls_job(
        "hls-crash-unflushed-demuxed",
        format!("{}/master.m3u8", server.uri()),
        &output_path,
    );
    job.segments_done = 3;
    job.bytes_downloaded = 7;
    store.insert_job(&job).unwrap();

    // Video is complete; audio checkpoint covers A0 only, while A0A1 sits in .part unflushed.
    let video_url = url::Url::parse(&format!("{}/video.m3u8", server.uri())).unwrap();
    let audio_url = url::Url::parse(&format!("{}/audio.m3u8", server.uri())).unwrap();
    let video_segments = crate::hls::parse_media_playlist_segments_with_policy(
        &video_url,
        video_pl,
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    let audio_segments = crate::hls::parse_media_playlist_segments_with_policy(
        &audio_url,
        audio_pl,
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    let video_identity = super::playlist_identity(&video_url, &video_segments);
    let audio_identity = super::playlist_identity(&audio_url, &audio_segments);
    store
        .save_hls_checkpoint(&job.id, HlsCheckpointSlot::Video, 2, 4, &video_identity)
        .unwrap();
    store
        .save_hls_checkpoint(&job.id, HlsCheckpointSlot::Audio, 1, 2, &audio_identity)
        .unwrap();
    std::fs::create_dir_all(&dl_dir).unwrap();
    std::fs::write(part_path_for(&output_path), b"V0V1").unwrap();
    std::fs::write(hls_audio_part_path(&output_path), b"A0A1").unwrap();

    let muxer = MockMuxer {
        expected_ext: "mp4",
        fail_with: None,
    };
    let (_tx, rx) = watch::channel(ControlSignal::Run);
    let status = download_hls_job_inner(
        &reqwest::Client::new(),
        &store,
        job.clone(),
        &dl_dir,
        None,
        rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        Some(&muxer),
        None,
    )
    .await
    .unwrap();

    assert_eq!(status, DownloadStatus::Completed);
    assert_eq!(
        std::fs::read(&output_path).unwrap(),
        b"MUXED[V:V0V1|A:A0A1]"
    );
    assert!(!part_path_for(&output_path).exists());
    assert!(!hls_audio_part_path(&output_path).exists());
    assert!(!hls_mux_part_path(&output_path).exists());
}

#[tokio::test]
async fn test_hls_resume_invalidates_mismatched_playlist_identity() {
    use std::sync::Arc;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::sync::watch;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::download_hls_job_inner;
    use crate::http_dl::{part_path_for, ControlSignal};
    use crate::store::{DownloadStore, HlsCheckpointSlot};
    use crate::types::DownloadStatus;

    let server = MockServer::start().await;
    let new_playlist = "#EXTM3U\n#EXTINF:4,\n/segB0.ts\n#EXTINF:4,\n/segB1.ts\n#EXTINF:4,\n/segB2.ts\n#EXT-X-ENDLIST\n";
    Mock::given(method("GET"))
        .and(path("/playlist.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(new_playlist))
        .expect(1)
        .mount(&server)
        .await;
    for (route, body) in [
        ("/segB0.ts", b"B0".as_slice()),
        ("/segB1.ts", b"B1".as_slice()),
        ("/segB2.ts", b"B2".as_slice()),
    ] {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .expect(1)
            .mount(&server)
            .await;
    }

    let temp = tempfile::tempdir().unwrap();
    let dl_dir = temp.path().join("downloads");
    let store = Arc::new(DownloadStore::open(temp.path().join("dl.db")).unwrap());
    let output_path = dl_dir.join("movie.ts");
    let playlist_url = format!("{}/playlist.m3u8", server.uri());
    let mut job = make_test_hls_job("hls-playlist-mutation", playlist_url.clone(), &output_path);
    job.segments_done = 2;
    job.bytes_downloaded = 4;
    store.insert_job(&job).unwrap();

    // Checkpoint + .part were produced against an older playlist with different segment URIs.
    let base = url::Url::parse(&playlist_url).unwrap();
    let old_playlist = "#EXTM3U\n#EXTINF:4,\n/segA0.ts\n#EXTINF:4,\n/segA1.ts\n#EXTINF:4,\n/segA2.ts\n#EXT-X-ENDLIST\n";
    let old_segments = crate::hls::parse_media_playlist_segments_with_policy(
        &base,
        old_playlist,
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    let old_identity = super::playlist_identity(&base, &old_segments);
    let new_segments = crate::hls::parse_media_playlist_segments_with_policy(
        &base,
        new_playlist,
        UrlPolicy::AllowLoopbackForTests,
    )
    .unwrap();
    let new_identity = super::playlist_identity(&base, &new_segments);
    assert_ne!(old_identity, new_identity);
    store
        .save_hls_checkpoint(&job.id, HlsCheckpointSlot::Video, 2, 4, &old_identity)
        .unwrap();
    std::fs::create_dir_all(&dl_dir).unwrap();
    std::fs::write(part_path_for(&output_path), b"A0A1").unwrap();

    let (_tx, rx) = watch::channel(ControlSignal::Run);
    let status = download_hls_job_inner::<super::mux::FfmpegMuxer>(
        &reqwest::Client::new(),
        &store,
        job.clone(),
        &dl_dir,
        None,
        rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();

    assert_eq!(status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&output_path).unwrap(), b"B0B1B2");
}

#[tokio::test]
async fn test_hls_finalize_failure_preserves_existing_output() {
    use std::sync::Arc;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::sync::watch;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::download_hls_job_inner;
    use crate::http_dl::part_path_for;
    use crate::http_dl::ControlSignal;
    use crate::store::DownloadStore;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/empty.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string("#EXTM3U\n#EXT-X-ENDLIST\n"))
        .expect(1)
        .mount(&server)
        .await;

    let temp = tempfile::tempdir().unwrap();
    let dl_dir = temp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).unwrap();
    let store = Arc::new(DownloadStore::open(temp.path().join("dl.db")).unwrap());
    let output_path = dl_dir.join("movie.ts");
    // Existing complete output; the empty playlist leaves no .part, so finalization rename fails.
    std::fs::write(&output_path, b"OLD").unwrap();
    let job = make_test_hls_job(
        "hls-finalize-failure",
        format!("{}/empty.m3u8", server.uri()),
        &output_path,
    );
    store.insert_job(&job).unwrap();

    let (_tx, rx) = watch::channel(ControlSignal::Run);
    let result = download_hls_job_inner::<super::mux::FfmpegMuxer>(
        &reqwest::Client::new(),
        &store,
        job,
        &dl_dir,
        None,
        rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        None,
        None,
    )
    .await;
    assert!(result.is_err(), "finalize must fail when .part is missing");
    assert_eq!(std::fs::read(&output_path).unwrap(), b"OLD");
    assert!(!part_path_for(&output_path).exists());
    assert!(!std::path::PathBuf::from(format!("{}.twbak", output_path.display())).exists());
}

#[tokio::test]
async fn test_fmp4_hls_playlist_aligns_ts_output_to_mp4_without_collision() {
    use std::path::PathBuf;
    use std::sync::Arc;
    use url::Url;

    use super::{should_align_hls_to_mp4, HlsInitMap, HlsSegment};
    use crate::magnet_dl::align_output_for_job;
    use crate::store::DownloadStore;
    use crate::types::{DownloadJob, DownloadKind, DownloadStatus};

    let fmp4_segments = vec![HlsSegment {
        url: Url::parse("https://cdn.example.com/seg0.m4s").unwrap(),
        byte_range: None,
        init_map: Some(HlsInitMap {
            url: Url::parse("https://cdn.example.com/init.mp4").unwrap(),
            byte_range: None,
        }),
        discontinuity_before: false,
    }];
    let ts_segments = vec![HlsSegment {
        url: Url::parse("https://cdn.example.com/seg0.ts").unwrap(),
        byte_range: None,
        init_map: None,
        discontinuity_before: false,
    }];

    assert!(should_align_hls_to_mp4(
        &fmp4_segments,
        &PathBuf::from("show.ts")
    ));
    assert!(!should_align_hls_to_mp4(
        &fmp4_segments,
        &PathBuf::from("show.mp4")
    ));
    assert!(!should_align_hls_to_mp4(
        &ts_segments,
        &PathBuf::from("show.ts")
    ));

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(DownloadStore::open(dir.path().join("dl.db")).unwrap());
    let existing_mp4 = dir.path().join("show.mp4");
    std::fs::write(&existing_mp4, b"EXISTING").unwrap();
    let initial_ts = dir.path().join("show.ts");

    let job = DownloadJob {
        id: "hls-fmp4-align".to_owned(),
        title: "Show".to_owned(),
        url: "https://cdn.example.com/master.m3u8".to_owned(),
        referer: None,
        kind: DownloadKind::Hls,
        status: DownloadStatus::Downloading,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: initial_ts.to_string_lossy().into_owned(),
        bytes_downloaded: 0,
        total_bytes: None,
        segments_done: 1,
        segments_total: Some(1),
        peers: 0,
        speed_bps: 0,
        retries: 0,
        error_message: None,
        etag: None,
        last_modified: None,
        created_at: 100,
        updated_at: 100,
    };
    store.insert_job(&job).unwrap();

    let aligned = align_output_for_job(
        None,
        initial_ts,
        PathBuf::from("segment.mp4"),
        store,
        job.id,
    )
    .await
    .unwrap();
    assert_eq!(aligned, dir.path().join("show_2.mp4"));
    assert_eq!(std::fs::read(&existing_mp4).unwrap(), b"EXISTING");
}

#[test]
fn test_init_map_cache_respects_lru_and_byte_limits() {
    use std::sync::Arc;
    use url::Url;

    use super::init_map::InitMapCacheState;
    use super::HlsByteRange;

    let mut cache = InitMapCacheState::new();
    let k1 = (
        Url::parse("https://cdn.example.com/init1.mp4").unwrap(),
        None,
    );
    let k2 = (
        Url::parse("https://cdn.example.com/init1.mp4").unwrap(),
        Some(HlsByteRange {
            offset: 0,
            length: 4,
        }),
    );
    let k3 = (
        Url::parse("https://cdn.example.com/init2.mp4").unwrap(),
        None,
    );

    cache.insert_bounded(k1.clone(), Arc::new(vec![1, 2, 3, 4]), 2, 10);
    cache.insert_bounded(k2.clone(), Arc::new(vec![5, 6, 7, 8]), 2, 10);
    // Touch k1 so k2 becomes least-recently used.
    assert!(cache.get_lru(&k1).is_some());
    // Inserting k3 (4 bytes) exceeds 10-byte limit if both k1 and k2 stay, so k2 is evicted.
    cache.insert_bounded(k3.clone(), Arc::new(vec![9, 10, 11, 12]), 2, 10);

    assert!(cache.get_lru(&k1).is_some());
    assert!(cache.get_lru(&k2).is_none());
    assert!(cache.get_lru(&k3).is_some());
    assert_eq!(cache.total_bytes, 8);
}

#[test]
fn test_master_playlist_parser_handles_demuxed_mixed_and_muxed_variants() {
    use streambert_core::url_guard::UrlPolicy;
    use url::Url;

    use super::{
        parse_master_playlist_selection_with_policy, parse_master_playlist_variants_with_policy,
        parse_master_playlist_with_policy,
    };
    use crate::error::DownloadError;

    let base = Url::parse("https://cdn.example.com/hls/master.m3u8").unwrap();

    // 1. Mixed muxed + demuxed playlist.
    let mixed = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio/en.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=800000,CODECS=\"avc1.4d401f,mp4a.40.2\"
muxed_480.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4500000,CODECS=\"avc1.640028,mp4a.40.2\",AUDIO=\"aac\"
video_1080.m3u8
";
    let variants =
        parse_master_playlist_variants_with_policy(&base, mixed, UrlPolicy::PublicOnly).unwrap();
    assert_eq!(variants.len(), 2);
    assert_eq!(variants[0].audio_url, None);
    assert_eq!(
        variants[1].audio_url.as_ref().map(Url::as_str),
        Some("https://cdn.example.com/hls/audio/en.m3u8")
    );

    // Without demuxed support, mixed playlist falls back to highest-bandwidth muxed variant.
    let muxed_sel =
        parse_master_playlist_selection_with_policy(&base, mixed, UrlPolicy::PublicOnly, false)
            .unwrap();
    assert_eq!(
        muxed_sel.video_url.as_str(),
        "https://cdn.example.com/hls/muxed_480.m3u8"
    );
    assert_eq!(muxed_sel.audio_url, None);
    assert_eq!(
        parse_master_playlist_with_policy(&base, mixed, UrlPolicy::PublicOnly)
            .unwrap()
            .as_str(),
        "https://cdn.example.com/hls/muxed_480.m3u8"
    );

    // With demuxed support, mixed playlist selects highest-bandwidth variant + external audio URI.
    let demuxed_sel =
        parse_master_playlist_selection_with_policy(&base, mixed, UrlPolicy::PublicOnly, true)
            .unwrap();
    assert_eq!(
        demuxed_sel.video_url.as_str(),
        "https://cdn.example.com/hls/video_1080.m3u8"
    );
    assert_eq!(
        demuxed_sel.audio_url.as_ref().map(Url::as_str),
        Some("https://cdn.example.com/hls/audio/en.m3u8")
    );

    // 2. Demuxed-only playlist: errors with ToolMissing when allow_demuxed == false, and legacy returns None.
    let demuxed_only = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=3000000,AUDIO=\"audio-hi\"
video_720.m3u8
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"English\",URI=\"subs/en.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-hi\",NAME=\"Japanese\",URI=\"audio/jp.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-hi\",NAME=\"English\",AUTOSELECT=YES,URI=\"audio/en_auto.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-hi\",NAME=\"Director\",DEFAULT=YES,URI=\"audio/dir.m3u8\"
";
    let missing_err = parse_master_playlist_selection_with_policy(
        &base,
        demuxed_only,
        UrlPolicy::PublicOnly,
        false,
    )
    .unwrap_err();
    assert!(matches!(missing_err, DownloadError::ToolMissing(_)));
    assert!(
        parse_master_playlist_with_policy(&base, demuxed_only, UrlPolicy::PublicOnly).is_none()
    );

    // #EXT-X-MEDIA after #EXT-X-STREAM-INF still resolves, preferring DEFAULT=YES over AUTOSELECT/first.
    let post_media_sel = parse_master_playlist_selection_with_policy(
        &base,
        demuxed_only,
        UrlPolicy::PublicOnly,
        true,
    )
    .unwrap();
    assert_eq!(
        post_media_sel.video_url.as_str(),
        "https://cdn.example.com/hls/video_720.m3u8"
    );
    assert_eq!(
        post_media_sel.audio_url.as_ref().map(Url::as_str),
        Some("https://cdn.example.com/hls/audio/dir.m3u8")
    );

    // AUTOSELECT=YES wins when no DEFAULT=YES exists.
    let autoselect_only = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"First\",URI=\"audio/first.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Second\",AUTOSELECT=YES,URI=\"audio/auto.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=2000000,AUDIO=\"a\"
vid.m3u8
";
    let auto_sel = parse_master_playlist_selection_with_policy(
        &base,
        autoselect_only,
        UrlPolicy::PublicOnly,
        true,
    )
    .unwrap();
    assert_eq!(
        auto_sel.audio_url.as_ref().map(Url::as_str),
        Some("https://cdn.example.com/hls/audio/auto.m3u8")
    );

    // 3. #EXT-X-MEDIA:TYPE=AUDIO without URI indicates in-band muxed audio per RFC 8216.
    let in_band_audio = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"muxed\",NAME=\"Main\",DEFAULT=YES
#EXT-X-STREAM-INF:BANDWIDTH=2500000,AUDIO=\"muxed\"
muxed_main.m3u8
";
    let in_band_sel = parse_master_playlist_selection_with_policy(
        &base,
        in_band_audio,
        UrlPolicy::PublicOnly,
        false,
    )
    .unwrap();
    assert_eq!(
        in_band_sel.video_url.as_str(),
        "https://cdn.example.com/hls/muxed_main.m3u8"
    );
    assert_eq!(in_band_sel.audio_url, None);

    // 4. Exact bandwidth tie prefers muxed over demuxed even when allow_demuxed == true.
    let tied = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"EN\",DEFAULT=YES,URI=\"audio/en.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=2000000
muxed_2m.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2000000,AUDIO=\"aud\"
demuxed_2m.m3u8
";
    let tied_sel =
        parse_master_playlist_selection_with_policy(&base, tied, UrlPolicy::PublicOnly, true)
            .unwrap();
    assert_eq!(
        tied_sel.video_url.as_str(),
        "https://cdn.example.com/hls/muxed_2m.m3u8"
    );
    assert_eq!(tied_sel.audio_url, None);

    // 5. SSRF-blocked audio URI never downgrades the variant to muxed.
    let ssrf_demuxed_only = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"EN\",DEFAULT=YES,URI=\"http://169.254.169.254/audio.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=3000000,AUDIO=\"aud\"
video.m3u8
";
    let ssrf_err = parse_master_playlist_selection_with_policy(
        &base,
        ssrf_demuxed_only,
        UrlPolicy::PublicOnly,
        true,
    )
    .unwrap_err();
    assert!(matches!(ssrf_err, DownloadError::Core(_)));

    let ssrf_with_muxed = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"EN\",DEFAULT=YES,URI=\"http://169.254.169.254/audio.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=1000000
safe_muxed.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,AUDIO=\"aud\"
blocked_demuxed.m3u8
";
    let safe_sel = parse_master_playlist_selection_with_policy(
        &base,
        ssrf_with_muxed,
        UrlPolicy::PublicOnly,
        true,
    )
    .unwrap();
    assert_eq!(
        safe_sel.video_url.as_str(),
        "https://cdn.example.com/hls/safe_muxed.m3u8"
    );
    assert_eq!(safe_sel.audio_url, None);
}

#[test]
fn test_hls_mux_args_and_path_validation() {
    use std::path::Path;

    use super::mux::{build_hls_mux_args, validate_local_ffmpeg_path};

    assert!(validate_local_ffmpeg_path(Path::new("-evil.ts")).is_err());
    assert!(validate_local_ffmpeg_path(Path::new("concat:a.ts|b.ts")).is_err());
    assert!(validate_local_ffmpeg_path(Path::new("http://127.0.0.1/a.ts")).is_err());
    assert!(validate_local_ffmpeg_path(Path::new("bad\npath.ts")).is_err());
    assert!(validate_local_ffmpeg_path(Path::new(r"C:\Downloads\video.ts.part")).is_ok());
    assert!(validate_local_ffmpeg_path(Path::new("/tmp/downloads/video.ts.part")).is_ok());

    let args_mp4 = build_hls_mux_args(
        Path::new("video.ts.part"),
        Path::new("video.ts.audio.part"),
        Path::new("video.ts.mux.part"),
        Path::new("episode.mp4"),
    )
    .unwrap();
    let input_positions: Vec<usize> = args_mp4
        .iter()
        .enumerate()
        .filter_map(|(idx, a)| (a == "-i").then_some(idx))
        .collect();
    assert_eq!(input_positions.len(), 2);
    // Both -i inputs must have preceding -protocol_whitelist and -format_whitelist.
    assert_eq!(args_mp4[input_positions[0] - 4], "-protocol_whitelist");
    assert_eq!(args_mp4[input_positions[0] - 3], "file,pipe");
    assert_eq!(args_mp4[input_positions[0] - 2], "-format_whitelist");
    assert!(!args_mp4[input_positions[0] - 1].contains("hls"));
    assert_eq!(args_mp4[input_positions[1] - 4], "-protocol_whitelist");
    assert_eq!(args_mp4[input_positions[1] - 3], "file,pipe");
    assert_eq!(args_mp4[input_positions[1] - 2], "-format_whitelist");
    assert!(args_mp4.windows(2).any(|w| w == ["-f", "mp4"]));
    assert!(args_mp4
        .windows(2)
        .any(|w| w == ["-movflags", "+faststart"]));
    assert!(args_mp4.windows(2).any(|w| w == ["-c", "copy"]));

    let args_ts = build_hls_mux_args(
        Path::new("video.ts.part"),
        Path::new("video.ts.audio.part"),
        Path::new("video.ts.mux.part"),
        Path::new("episode.ts"),
    )
    .unwrap();
    assert!(args_ts.windows(2).any(|w| w == ["-f", "mpegts"]));

    let args_mkv = build_hls_mux_args(
        Path::new("video.ts.part"),
        Path::new("video.ts.audio.part"),
        Path::new("video.ts.mux.part"),
        Path::new("episode.mkv"),
    )
    .unwrap();
    assert!(args_mkv.windows(2).any(|w| w == ["-f", "matroska"]));
}

fn make_test_hls_job(
    id: &str,
    url: String,
    output_path: &std::path::Path,
) -> crate::types::DownloadJob {
    use crate::types::{DownloadJob, DownloadKind, DownloadStatus};

    DownloadJob {
        id: id.to_owned(),
        title: "Demuxed HLS Test".to_owned(),
        url,
        referer: None,
        kind: DownloadKind::Hls,
        status: DownloadStatus::Downloading,
        media_kind: None,
        tmdb_id: None,
        season: None,
        episode: None,
        file_idx: None,
        poster_path: None,
        output_path: output_path.to_string_lossy().into_owned(),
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
        created_at: 100,
        updated_at: 100,
    }
}

struct MockMuxer {
    expected_ext: &'static str,
    fail_with: Option<&'static str>,
}

impl super::mux::HlsMuxer for MockMuxer {
    async fn mux(
        &self,
        video_path: &std::path::Path,
        audio_path: &std::path::Path,
        mux_output_path: &std::path::Path,
        final_output_path: &std::path::Path,
        _signal_rx: &mut tokio::sync::watch::Receiver<crate::http_dl::ControlSignal>,
    ) -> crate::error::Result<super::mux::MuxOutcome> {
        if let Some(msg) = self.fail_with {
            let _ = tokio::fs::write(mux_output_path, b"PARTIAL").await;
            let _ = tokio::fs::remove_file(mux_output_path).await;
            return Err(crate::error::DownloadError::Io(std::io::Error::other(msg)));
        }
        assert_eq!(
            final_output_path.extension().and_then(|e| e.to_str()),
            Some(self.expected_ext)
        );
        let video = tokio::fs::read(video_path).await?;
        let audio = tokio::fs::read(audio_path).await?;
        let mut combined = Vec::new();
        combined.extend_from_slice(b"MUXED[V:");
        combined.extend_from_slice(&video);
        combined.extend_from_slice(b"|A:");
        combined.extend_from_slice(&audio);
        combined.push(b']');
        tokio::fs::write(mux_output_path, &combined).await?;
        Ok(super::mux::MuxOutcome::Completed(combined.len() as u64))
    }
}

#[tokio::test]
async fn test_hls_mixed_and_demuxed_without_muxer_never_completes_mute() {
    use std::sync::Arc;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::sync::watch;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::download_hls_job_inner;
    use super::mux::FfmpegMuxer;
    use crate::error::DownloadError;
    use crate::http_dl::ControlSignal;
    use crate::store::DownloadStore;
    use crate::types::DownloadStatus;

    let server = MockServer::start().await;
    let mixed_master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",DEFAULT=YES,URI=\"/audio.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=800000
/muxed.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3500000,AUDIO=\"aac\"
/video_only.m3u8
";
    let demuxed_only_master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",DEFAULT=YES,URI=\"/audio.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=3500000,AUDIO=\"aac\"
/video_only.m3u8
";

    Mock::given(method("GET"))
        .and(path("/mixed.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(mixed_master))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/demuxed.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(demuxed_only_master))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/muxed.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\n#EXTINF:4,\n/muxed_seg1.ts\n#EXT-X-ENDLIST\n"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/muxed_seg1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"MUXED_AV".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video_only.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string("#EXTM3U\n"))
        .expect(0)
        .mount(&server)
        .await;

    let temp = tempfile::tempdir().unwrap();
    let dl_dir = temp.path().join("downloads");
    let store = Arc::new(DownloadStore::open(temp.path().join("dl.db")).unwrap());
    let client = reqwest::Client::new();
    let (_tx, rx) = watch::channel(ControlSignal::Run);

    // Mixed playlist without muxer falls back to muxed variant and completes cleanly.
    let mixed_out = dl_dir.join("mixed.ts");
    let mixed_job = make_test_hls_job(
        "hls-mixed-nomux",
        format!("{}/mixed.m3u8", server.uri()),
        &mixed_out,
    );
    store.insert_job(&mixed_job).unwrap();
    let status = download_hls_job_inner::<FfmpegMuxer>(
        &client,
        &store,
        mixed_job.clone(),
        &dl_dir,
        None,
        rx.clone(),
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&mixed_out).unwrap(), b"MUXED_AV");

    // Demuxed-only playlist without muxer fails with ToolMissing and creates no output file.
    let demuxed_out = dl_dir.join("demuxed.ts");
    let demuxed_job = make_test_hls_job(
        "hls-demuxed-nomux",
        format!("{}/demuxed.m3u8", server.uri()),
        &demuxed_out,
    );
    store.insert_job(&demuxed_job).unwrap();
    let err = download_hls_job_inner::<FfmpegMuxer>(
        &client,
        &store,
        demuxed_job.clone(),
        &dl_dir,
        None,
        rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, DownloadError::ToolMissing(_)));
    assert!(!demuxed_out.exists());
    let saved = store.get_job(&demuxed_job.id).unwrap().unwrap();
    assert_ne!(saved.status, DownloadStatus::Completed);
}

#[tokio::test]
async fn test_hls_demuxed_download_and_mux_with_fmp4_alignment() {
    use std::sync::Arc;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::sync::watch;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::{download_hls_job_inner, hls_audio_part_path, hls_mux_part_path};
    use crate::http_dl::{part_path_for, ControlSignal};
    use crate::store::DownloadStore;
    use crate::types::DownloadStatus;

    let server = MockServer::start().await;
    let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",DEFAULT=YES,URI=\"/audio/en.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=4000000,AUDIO=\"aud\"
/video/1080.m3u8
";
    let video_pl = "\
#EXTM3U
#EXT-X-MAP:URI=\"/video/init.mp4\"
#EXTINF:4,
/video/seg1.m4s
#EXTINF:4,
/video/seg2.m4s
#EXT-X-ENDLIST
";
    let audio_pl = "\
#EXTM3U
#EXT-X-MAP:URI=\"/audio/init.mp4\"
#EXTINF:4,
/audio/seg1.m4s
#EXT-X-ENDLIST
";

    Mock::given(method("GET"))
        .and(path("/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(master))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video/1080.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(video_pl))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/audio/en.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(audio_pl))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video/init.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"VINIT-".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video/seg1.m4s"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"V1-".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video/seg2.m4s"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"V2".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/audio/init.mp4"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"AINIT-".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/audio/seg1.m4s"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"A1".to_vec()))
        .expect(1)
        .mount(&server)
        .await;

    let temp = tempfile::tempdir().unwrap();
    let dl_dir = temp.path().join("downloads");
    let store = Arc::new(DownloadStore::open(temp.path().join("dl.db")).unwrap());
    let initial_ts = dl_dir.join("movie.ts");
    let job = make_test_hls_job(
        "hls-demuxed-ok",
        format!("{}/master.m3u8", server.uri()),
        &initial_ts,
    );
    store.insert_job(&job).unwrap();

    let muxer = MockMuxer {
        expected_ext: "mp4",
        fail_with: None,
    };
    let (_tx, rx) = watch::channel(ControlSignal::Run);
    let status = download_hls_job_inner(
        &reqwest::Client::new(),
        &store,
        job.clone(),
        &dl_dir,
        None,
        rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        Some(&muxer),
        None,
    )
    .await
    .unwrap();

    assert_eq!(status, DownloadStatus::Completed);
    let saved = store.get_job(&job.id).unwrap().unwrap();
    let aligned_mp4 = dl_dir.join("movie.mp4");
    assert_eq!(saved.status, DownloadStatus::Completed);
    assert_eq!(saved.output_path, aligned_mp4.to_string_lossy());
    assert_eq!(saved.segments_done, 3);
    assert_eq!(saved.segments_total, Some(3));
    let expected = b"MUXED[V:VINIT-V1-V2|A:AINIT-A1]";
    assert_eq!(saved.bytes_downloaded, expected.len() as u64);
    assert_eq!(saved.total_bytes, Some(expected.len() as u64));
    assert_eq!(std::fs::read(&aligned_mp4).unwrap(), expected);
    assert!(!initial_ts.exists());
    assert!(!part_path_for(&initial_ts).exists());
    assert!(!hls_audio_part_path(&initial_ts).exists());
    assert!(!hls_mux_part_path(&initial_ts).exists());
}

#[tokio::test]
async fn test_hls_demuxed_pause_resume_cancel_and_failures() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::sync::watch;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    use super::{download_hls_job_inner, hls_audio_part_path, hls_mux_part_path};
    use crate::error::DownloadError;
    use crate::http_dl::{part_path_for, ControlSignal};
    use crate::store::DownloadStore;
    use crate::types::DownloadStatus;

    struct PauseMidAudioResponder {
        calls: AtomicUsize,
        store: Arc<DownloadStore>,
        job_id: String,
        signal_tx: watch::Sender<ControlSignal>,
    }

    impl Respond for PauseMidAudioResponder {
        fn respond(&self, _req: &Request) -> ResponseTemplate {
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            if idx == 0 {
                // Wait until audio segment 1 (segment 3 overall) has flushed to store.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                while std::time::Instant::now() < deadline {
                    if let Ok(Some(j)) = self.store.get_job(&self.job_id) {
                        if j.segments_done >= 3 {
                            break;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                // The pause signal is sent before this response returns; the HLS loop
                // checks the watch before writing any completed segment payload.
                let _ = self.signal_tx.send(ControlSignal::Pause);
            }
            ResponseTemplate::new(200).set_body_bytes(b"A2".to_vec())
        }
    }

    // 1. Pause & resume mid-audio without re-downloading video or duplicating audio segments.
    let server = MockServer::start().await;
    let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"EN\",DEFAULT=YES,URI=\"/audio.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=3000000,AUDIO=\"aud\"
/video.m3u8
";
    let video_pl = "#EXTM3U\n#EXTINF:4,\n/v1.ts\n#EXTINF:4,\n/v2.ts\n#EXT-X-ENDLIST\n";
    let audio_pl = "#EXTM3U\n#EXTINF:4,\n/a1.ts\n#EXTINF:4,\n/a2.ts\n#EXT-X-ENDLIST\n";

    Mock::given(method("GET"))
        .and(path("/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(master))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(video_pl))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/audio.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(audio_pl))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"V1".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"V2".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/a1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"A1".to_vec()))
        .expect(1)
        .mount(&server)
        .await;

    let temp = tempfile::tempdir().unwrap();
    let dl_dir = temp.path().join("downloads");
    let store = Arc::new(DownloadStore::open(temp.path().join("dl.db")).unwrap());
    let out_mp4 = dl_dir.join("resume.mp4");
    let job = make_test_hls_job(
        "hls-demux-resume",
        format!("{}/master.m3u8", server.uri()),
        &out_mp4,
    );
    store.insert_job(&job).unwrap();

    let (tx, rx) = watch::channel(ControlSignal::Run);
    Mock::given(method("GET"))
        .and(path("/a2.ts"))
        .respond_with(PauseMidAudioResponder {
            calls: AtomicUsize::new(0),
            store: Arc::clone(&store),
            job_id: job.id.clone(),
            signal_tx: tx.clone(),
        })
        .mount(&server)
        .await;

    let muxer = MockMuxer {
        expected_ext: "mp4",
        fail_with: None,
    };
    let client = reqwest::Client::new();
    let paused_status = download_hls_job_inner(
        &client,
        &store,
        job.clone(),
        &dl_dir,
        None,
        rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        Some(&muxer),
        None,
    )
    .await
    .unwrap();
    assert_eq!(paused_status, DownloadStatus::Paused);
    let paused_job = store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(paused_job.segments_done, 3);
    assert_eq!(std::fs::read(part_path_for(&out_mp4)).unwrap(), b"V1V2");
    assert_eq!(std::fs::read(hls_audio_part_path(&out_mp4)).unwrap(), b"A1");

    // Resume to completion.
    store
        .update_job_status(&job.id, DownloadStatus::Downloading, None)
        .unwrap();
    let resumed_job = store.get_job(&job.id).unwrap().unwrap();
    let (_tx2, rx2) = watch::channel(ControlSignal::Run);
    let done_status = download_hls_job_inner(
        &client,
        &store,
        resumed_job,
        &dl_dir,
        None,
        rx2,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        Some(&muxer),
        None,
    )
    .await
    .unwrap();
    assert_eq!(done_status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(&out_mp4).unwrap(), b"MUXED[V:V1V2|A:A1A2]");
    assert!(!part_path_for(&out_mp4).exists());
    assert!(!hls_audio_part_path(&out_mp4).exists());
    assert!(!hls_mux_part_path(&out_mp4).exists());

    // 2. Cancel during audio download deletes all temp files.
    let cancel_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(master))
        .mount(&cancel_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\n#EXTINF:4,\n/v1.ts\n#EXT-X-ENDLIST\n"),
        )
        .mount(&cancel_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/audio.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\n#EXTINF:4,\n/a1.ts\n#EXT-X-ENDLIST\n"),
        )
        .mount(&cancel_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"V1".to_vec()))
        .mount(&cancel_server)
        .await;

    let cancel_out = dl_dir.join("cancel.mp4");
    let cancel_job = make_test_hls_job(
        "hls-demux-cancel",
        format!("{}/master.m3u8", cancel_server.uri()),
        &cancel_out,
    );
    store.insert_job(&cancel_job).unwrap();
    let (cancel_tx, cancel_rx) = watch::channel(ControlSignal::Run);
    Mock::given(method("GET"))
        .and(path("/a1.ts"))
        .respond_with(move |_req: &Request| {
            let _ = cancel_tx.send(ControlSignal::Cancel);
            ResponseTemplate::new(200).set_body_bytes(b"A1".to_vec())
        })
        .mount(&cancel_server)
        .await;

    let cancel_status = download_hls_job_inner(
        &client,
        &store,
        cancel_job.clone(),
        &dl_dir,
        None,
        cancel_rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        Some(&muxer),
        None,
    )
    .await
    .unwrap();
    assert_eq!(cancel_status, DownloadStatus::Cancelled);
    assert!(!cancel_out.exists());
    assert!(!part_path_for(&cancel_out).exists());
    assert!(!hls_audio_part_path(&cancel_out).exists());
    assert!(!hls_mux_part_path(&cancel_out).exists());

    // 3. Mux failure never marks job Completed.
    let fail_out = dl_dir.join("mux_fail.mp4");
    let err_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(master))
        .mount(&err_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\n#EXTINF:4,\n/v1.ts\n#EXT-X-ENDLIST\n"),
        )
        .mount(&err_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/audio.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\n#EXTINF:4,\n/a1.ts\n#EXT-X-ENDLIST\n"),
        )
        .mount(&err_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"V1".to_vec()))
        .mount(&err_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/a1.ts"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"A1".to_vec()))
        .mount(&err_server)
        .await;

    let fail_job = make_test_hls_job(
        "hls-demux-muxfail2",
        format!("{}/master.m3u8", err_server.uri()),
        &fail_out,
    );
    store.insert_job(&fail_job).unwrap();
    let failing_muxer = MockMuxer {
        expected_ext: "mp4",
        fail_with: Some("simulated mux failure"),
    };
    let (_tx3, rx3) = watch::channel(ControlSignal::Run);
    let mux_err = download_hls_job_inner(
        &client,
        &store,
        fail_job.clone(),
        &dl_dir,
        None,
        rx3.clone(),
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        Some(&failing_muxer),
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(mux_err, DownloadError::Io(_)));
    assert!(!fail_out.exists());
    assert!(!hls_mux_part_path(&fail_out).exists());
    assert_ne!(
        store.get_job(&fail_job.id).unwrap().unwrap().status,
        DownloadStatus::Completed
    );

    // 4. Encrypted audio playlist fails with UnsupportedProtocol instead of completing mute.
    let enc_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/master.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(master))
        .mount(&enc_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/video.m3u8"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("#EXTM3U\n#EXTINF:4,\n/v1.ts\n#EXT-X-ENDLIST\n"),
        )
        .mount(&enc_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/audio.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"/key.bin\"\n#EXTINF:4,\n/a1.ts\n#EXT-X-ENDLIST\n",
        ))
        .mount(&enc_server)
        .await;

    let enc_out = dl_dir.join("enc.mp4");
    let enc_job = make_test_hls_job(
        "hls-demux-enc-audio",
        format!("{}/master.m3u8", enc_server.uri()),
        &enc_out,
    );
    store.insert_job(&enc_job).unwrap();
    let enc_err = download_hls_job_inner(
        &client,
        &store,
        enc_job.clone(),
        &dl_dir,
        None,
        rx3,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        Some(&muxer),
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(enc_err, DownloadError::UnsupportedProtocol(_)));
    assert!(!enc_out.exists());
    assert_ne!(
        store.get_job(&enc_job.id).unwrap().unwrap().status,
        DownloadStatus::Completed
    );
}

#[tokio::test]
async fn test_hls_prefetch_reservations_never_exceed_quota_below_window_demand() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use streambert_core::url_guard::UrlPolicy;
    use tokio::sync::watch;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::download_hls_job_inner;
    use crate::error::DownloadError;
    use crate::http_dl::ControlSignal;
    use crate::store::DownloadStore;

    const SEGMENT_BYTES: u64 = 4 * 1024;
    const QUOTA_BYTES: u64 = 10 * 1024;

    let server = MockServer::start().await;
    let mut playlist = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:4\n");
    for idx in 0..super::HLS_PREFETCH_WINDOW {
        playlist.push_str(&format!(
            "#EXT-X-BYTERANGE:{SEGMENT_BYTES}@0\n/seg-{idx}.ts\n"
        ));
    }
    playlist.push_str("#EXT-X-ENDLIST\n");

    Mock::given(method("GET"))
        .and(path("/prefetch-quota.m3u8"))
        .respond_with(ResponseTemplate::new(200).set_body_string(playlist))
        .mount(&server)
        .await;

    let requests = Arc::new(AtomicUsize::new(0));
    for idx in 0..super::HLS_PREFETCH_WINDOW {
        let requests = Arc::clone(&requests);
        Mock::given(method("GET"))
            .and(path(format!("/seg-{idx}.ts")))
            .respond_with(move |_req: &wiremock::Request| {
                requests.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(206)
                    .insert_header(
                        "content-range",
                        format!("bytes 0-{}/{}", SEGMENT_BYTES - 1, SEGMENT_BYTES),
                    )
                    .set_body_bytes(vec![b'R'; SEGMENT_BYTES as usize])
            })
            .mount(&server)
            .await;
    }

    let temp = tempfile::tempdir().unwrap();
    let dl_dir = temp.path().join("downloads");
    let store = Arc::new(DownloadStore::open(temp.path().join("dl.db")).unwrap());
    let output = dl_dir.join("prefetch-quota.ts");
    let job = make_test_hls_job(
        "hls-prefetch-quota",
        format!("{}/prefetch-quota.m3u8", server.uri()),
        &output,
    );
    store.insert_job(&job).unwrap();

    let (_tx, rx) = watch::channel(ControlSignal::Run);
    let err = download_hls_job_inner::<super::mux::FfmpegMuxer>(
        &reqwest::Client::new(),
        &store,
        job.clone(),
        &dl_dir,
        Some(QUOTA_BYTES),
        rx,
        UrlPolicy::AllowLoopbackForTests,
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap_err();

    assert!(
        matches!(err, DownloadError::QuotaExceeded { .. }),
        "expected quota error, got {err:?}"
    );
    let served = requests.load(Ordering::SeqCst) as u64;
    assert!(
        served * SEGMENT_BYTES <= QUOTA_BYTES,
        "prefetch reservations exceeded quota: {served} segments of {SEGMENT_BYTES} bytes served under {QUOTA_BYTES} bytes"
    );
    assert!(!output.exists());
}

#[test]
fn test_quota_reservation_releases_on_drop_and_commits_on_write() {
    use std::sync::Arc;

    use super::{QuotaPool, QuotaReservation};
    use crate::error::DownloadError;

    let pool = Arc::new(QuotaPool::new(10, 0));
    let mut first = QuotaReservation::new(Some(&pool));
    first.reserve(6).unwrap();
    assert_eq!(pool.available(), 4);
    assert_eq!(pool.reserved(), 6);

    let mut second = QuotaReservation::new(Some(&pool));
    let err = second.reserve(5).unwrap_err();
    assert!(matches!(
        err,
        DownloadError::QuotaExceeded {
            required_bytes: 5,
            available_bytes: 4
        }
    ));
    second.reserve(4).unwrap();
    assert_eq!(pool.available(), 0);

    drop(first);
    assert_eq!(pool.available(), 6);
    assert_eq!(pool.reserved(), 4);

    second.commit();
    assert_eq!(pool.available(), 6);
    assert_eq!(pool.reserved(), 0);

    pool.reconcile(4);
    assert_eq!(pool.available(), 6);
}

#[tokio::test]
async fn test_quota_reservation_released_when_task_cancelled() {
    use std::sync::Arc;
    use tokio::sync::oneshot;

    use super::{QuotaPool, QuotaReservation};

    let pool = Arc::new(QuotaPool::new(8, 0));
    let (tx, rx) = oneshot::channel();
    let task_pool = Arc::clone(&pool);
    let handle = tokio::spawn(async move {
        let mut reservation = QuotaReservation::new(Some(&task_pool));
        reservation.reserve(8).unwrap();
        let _ = tx.send(());
        std::future::pending::<()>().await;
    });

    rx.await.unwrap();
    assert_eq!(pool.available(), 0);

    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
    assert_eq!(pool.available(), 8);
    assert_eq!(pool.reserved(), 0);
}
