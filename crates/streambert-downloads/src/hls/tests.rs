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

    persist_hls_error_checkpoint(file, &part_path, &store, &mut job, 12, false).await;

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
    persist_hls_error_checkpoint(empty_keep, &part_path, &store, &mut job, 0, false).await;
    let paused = store.get_job(&job.id).unwrap().unwrap();
    assert_eq!(paused.status, DownloadStatus::Paused);
    assert_eq!(paused.segments_done, 3);
    assert!(part_path.exists());

    // Quota-style cleanup removes 0-byte .part when remove_empty_part is true.
    let empty_remove = tokio::fs::File::create(&part_path).await.unwrap();
    persist_hls_error_checkpoint(empty_remove, &part_path, &store, &mut job, 0, true).await;
    assert!(!part_path.exists());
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
