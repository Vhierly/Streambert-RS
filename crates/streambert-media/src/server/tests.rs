use super::registry::BoundedLruMap;
use super::remux::{
    stream_ffmpeg_chunked_response, wait_for_client_disconnect, wait_for_ffmpeg_exit,
};
use super::transport::{
    handle_connection_with_limits, match_allowed_origin_with_dev, parse_byte_ranges,
    parse_connection_keep_alive, serve_seekable_response, stream_file_range_with_idle_timeout,
    verify_mpeg_ts_magic, wait_for_read_half_disconnect,
};
use super::*;
use std::io::SeekFrom;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::OwnedSemaphorePermit;

struct BlockingPermitReader {
    _permit: OwnedSemaphorePermit,
    payload_left: Option<Vec<u8>>,
    pos: u64,
    total_len: u64,
}

impl AsyncRead for BlockingPermitReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if let Some(chunk) = self.payload_left.take() {
            let n = chunk.len().min(buf.remaining());
            buf.put_slice(&chunk[..n]);
            self.pos += n as u64;
            if n < chunk.len() {
                self.payload_left = Some(chunk[n..].to_vec());
            }
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }
}

impl AsyncSeek for BlockingPermitReader {
    fn start_seek(mut self: Pin<&mut Self>, position: SeekFrom) -> std::io::Result<()> {
        let next = match position {
            SeekFrom::Start(p) => p,
            SeekFrom::End(delta) => (self.total_len as i64 + delta).max(0) as u64,
            SeekFrom::Current(delta) => (self.pos as i64 + delta).max(0) as u64,
        };
        self.pos = next;
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<u64>> {
        Poll::Ready(Ok(self.pos))
    }
}

#[tokio::test]
async fn test_stream_file_range_client_disconnect_releases_reader_permits() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let permits = Arc::new(Semaphore::new(8));
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);

    let srv_permits = Arc::clone(&permits);
    let server_task = tokio::spawn(async move {
        for _ in 0..17 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut rx = shutdown_rx.clone();
            let p = Arc::clone(&srv_permits);
            tokio::spawn(async move {
                let permit = p.acquire_owned().await.unwrap();
                let mut req_buf = [0u8; 512];
                let _ = stream.read(&mut req_buf).await;
                let req = String::from_utf8_lossy(&req_buf);
                let want_ok = req.contains("Range: bytes=0-3");
                let mut reader = BlockingPermitReader {
                    _permit: permit,
                    payload_left: if want_ok {
                        Some(b"data".to_vec())
                    } else {
                        None
                    },
                    pos: 0,
                    total_len: 1024,
                };
                let _ = serve_seekable_response(
                    &mut stream,
                    &mut reader,
                    1024,
                    "video/mp4",
                    false,
                    Some(if want_ok {
                        "bytes=0-3"
                    } else {
                        "bytes=100-200"
                    }),
                    None,
                    false,
                    &mut rx,
                )
                .await;
            });
        }
    });

    for _ in 0..16 {
        let mut client = TcpStream::connect(addr).await.unwrap();
        client
            .write_all(
                b"GET /torrent/t HTTP/1.1\r\nHost: localhost\r\nRange: bytes=100-200\r\n\r\n",
            )
            .await
            .unwrap();
        let mut hdr_buf = [0u8; 256];
        let _ = client.read(&mut hdr_buf).await.unwrap();
        drop(client);
    }

    let all_permits = tokio::time::timeout(
        Duration::from_secs(2),
        Arc::clone(&permits).acquire_many_owned(8),
    )
    .await
    .expect("disconnected range requests must release all 8 permits promptly")
    .expect("permit semaphore should stay open");
    drop(all_permits);

    let mut ok_client = TcpStream::connect(addr).await.unwrap();
    ok_client
        .write_all(b"GET /torrent/t HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-3\r\n\r\n")
        .await
        .unwrap();
    let mut resp = Vec::new();
    ok_client.read_to_end(&mut resp).await.unwrap();
    let text = String::from_utf8_lossy(&resp);
    assert!(text.contains("HTTP/1.1 206 Partial Content"));
    assert!(text.ends_with("data"));

    server_task.await.unwrap();
}

#[tokio::test]
async fn test_stream_file_range_idle_timeout_cancels_stalled_reader() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let permits = Arc::new(Semaphore::new(1));
    let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let _client = TcpStream::connect(addr).await.unwrap();
    let (mut server_stream, _) = listener.accept().await.unwrap();
    let permit = Arc::clone(&permits).acquire_owned().await.unwrap();
    let mut reader = BlockingPermitReader {
        _permit: permit,
        payload_left: None,
        pos: 0,
        total_len: 1024,
    };

    let err = stream_file_range_with_idle_timeout(
        &mut server_stream,
        &mut reader,
        100,
        &mut shutdown_rx,
        Duration::from_millis(80),
    )
    .await
    .expect_err("stalled reader should hit idle timeout");
    drop(reader);

    assert!(matches!(
        err,
        MediaError::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::TimedOut
    ));
    assert_eq!(permits.available_permits(), 1);
}

#[test]
fn test_match_allowed_origin_blocks_dev_origins_in_release_mode() {
    assert_eq!(
        match_allowed_origin_with_dev("http://localhost:1420", 48200, false),
        None
    );
    assert_eq!(
        match_allowed_origin_with_dev("http://127.0.0.1:1420", 48200, false),
        None
    );
    assert_eq!(
        match_allowed_origin_with_dev("http://localhost:4173", 48200, false),
        None
    );
    assert_eq!(
        match_allowed_origin_with_dev("http://127.0.0.1:4173", 48200, false),
        None
    );
    assert_eq!(
        match_allowed_origin_with_dev("tauri://localhost", 48200, false).as_deref(),
        Some("tauri://localhost")
    );
    assert_eq!(
        match_allowed_origin_with_dev("http://127.0.0.1:48200", 48200, false).as_deref(),
        Some("http://127.0.0.1:48200")
    );
    assert_eq!(
        match_allowed_origin_with_dev("http://localhost:1420", 48200, true).as_deref(),
        Some("http://localhost:1420")
    );
}

#[tokio::test]
async fn test_accept_loop_survives_transient_and_backoff_errors_and_honors_shutdown() {
    use std::collections::VecDeque;

    struct MockAcceptSource {
        outcomes: VecDeque<std::io::Result<u64>>,
        emfile_notified: Option<tokio::sync::oneshot::Sender<()>>,
    }

    impl AcceptSource for MockAcceptSource {
        type Stream = u64;

        async fn accept(&mut self) -> std::io::Result<Self::Stream> {
            let next = self.outcomes.pop_front();
            if next.is_none() {
                if let Some(tx) = self.emfile_notified.take() {
                    let _ = tx.send(());
                }
            }
            match next {
                Some(res) => res,
                None => Err(std::io::Error::other("EMFILE")),
            }
        }
    }

    let registry = Arc::new(ServerRegistry::default());
    let conn_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (handled_tx, mut handled_rx) = tokio::sync::mpsc::unbounded_channel();

    let source = MockAcceptSource {
        outcomes: VecDeque::from([
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "reset",
            )),
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "aborted",
            )),
            Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "interrupted",
            )),
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "wouldblock",
            )),
            Ok(1),
            Err(std::io::Error::other("EMFILE")),
            Ok(2),
        ]),
        emfile_notified: None,
    };

    let loop_registry = Arc::clone(&registry);
    let loop_sem = Arc::clone(&conn_sem);
    let loop_handle = tokio::spawn(async move {
        run_accept_loop(
            source,
            move |item, _reg, _rx| {
                let tx = handled_tx.clone();
                async move {
                    let _ = tx.send(item);
                }
            },
            loop_registry,
            loop_sem,
            shutdown_rx,
            Duration::from_millis(15),
        )
        .await;
    });

    let first = tokio::time::timeout(Duration::from_secs(1), handled_rx.recv())
        .await
        .expect("first item timed out")
        .unwrap();
    let second = tokio::time::timeout(Duration::from_secs(1), handled_rx.recv())
        .await
        .expect("second item after backoff timed out")
        .unwrap();
    assert_eq!(vec![first, second], vec![1, 2]);

    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(1), loop_handle)
        .await
        .expect("accept loop must stop on shutdown")
        .unwrap();
    let returned_permits = tokio::time::timeout(
        Duration::from_secs(1),
        Arc::clone(&conn_sem).acquire_many_owned(MAX_CONCURRENT_CONNECTIONS as u32),
    )
    .await
    .expect("permits must return")
    .expect("connection semaphore should stay open");
    drop(returned_permits);
    assert!(registry.active_conns.lock().unwrap().is_empty());

    // Long backoff on repeated resource exhaustion must cancel promptly on shutdown.
    let (emfile_tx, emfile_rx) = tokio::sync::oneshot::channel();
    let (shutdown2_tx, shutdown2_rx) = watch::channel(false);
    let stall_source = MockAcceptSource {
        outcomes: VecDeque::new(),
        emfile_notified: Some(emfile_tx),
    };
    let stall_handle = tokio::spawn(run_accept_loop(
        stall_source,
        |_, _, _| async {},
        Arc::new(ServerRegistry::default()),
        Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS)),
        shutdown2_rx,
        Duration::from_secs(10),
    ));
    emfile_rx.await.unwrap();
    let _ = shutdown2_tx.send(true);
    tokio::time::timeout(Duration::from_millis(250), stall_handle)
        .await
        .expect("shutdown must cancel active accept backoff promptly")
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_spawn_tracked_connection_never_leaks_active_conns_under_multithreaded_race() {
    let registry = Arc::new(ServerRegistry::default());
    let conn_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));

    for _ in 0..1_000 {
        let permit = Arc::clone(&conn_sem).acquire_owned().await.unwrap();
        spawn_tracked_connection(&registry, permit, async {});
    }

    let returned_permits = tokio::time::timeout(
        Duration::from_secs(5),
        Arc::clone(&conn_sem).acquire_many_owned(MAX_CONCURRENT_CONNECTIONS as u32),
    )
    .await
    .expect("all permits must be released after tasks complete")
    .expect("connection semaphore should stay open");
    drop(returned_permits);

    assert!(registry.active_conns.lock().unwrap().is_empty());
}

#[test]
fn test_verify_mpeg_ts_magic_accepts_ts_m2ts_id3_ts_and_fmp4_and_rejects_text() {
    fn make_ts_packets(count: usize) -> Vec<u8> {
        let mut out = vec![0u8; count * 188];
        for idx in 0..count {
            out[idx * 188] = 0x47;
        }
        out
    }

    fn make_m2ts_packets(count: usize) -> Vec<u8> {
        let mut out = vec![0u8; count * 192];
        for idx in 0..count {
            out[idx * 192 + 4] = 0x47;
        }
        out
    }

    fn make_id3_tag(body_len: usize, footer: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(10 + body_len + if footer { 10 } else { 0 });
        out.extend_from_slice(b"ID3");
        out.push(0x04);
        out.push(0x00);
        out.push(if footer { 0x10 } else { 0x00 });
        let size_u32 = body_len as u32;
        out.push(((size_u32 >> 21) & 0x7F) as u8);
        out.push(((size_u32 >> 14) & 0x7F) as u8);
        out.push(((size_u32 >> 7) & 0x7F) as u8);
        out.push((size_u32 & 0x7F) as u8);
        out.extend(std::iter::repeat_n(b'T', body_len));
        if footer {
            out.extend_from_slice(b"3DI");
            out.extend_from_slice(&[0x04, 0x00, 0x10, 0, 0, 0, 0]);
        }
        out
    }

    let dir = tempfile::tempdir().unwrap();

    let ts_path = dir.path().join("plain.ts");
    std::fs::write(&ts_path, make_ts_packets(2)).unwrap();
    verify_mpeg_ts_magic(&ts_path).expect("standard 188-byte TS must pass");

    let m2ts_path = dir.path().join("bluray.m2ts");
    std::fs::write(&m2ts_path, make_m2ts_packets(2)).unwrap();
    verify_mpeg_ts_magic(&m2ts_path).expect("192-byte M2TS must pass");

    let mut id3_ts = make_id3_tag(600, false);
    id3_ts.extend_from_slice(&make_ts_packets(2));
    let id3_ts_path = dir.path().join("id3.ts");
    std::fs::write(&id3_ts_path, id3_ts).unwrap();
    verify_mpeg_ts_magic(&id3_ts_path).expect("ID3v2-prefixed TS must pass");

    let mut id3_footer_ts = make_id3_tag(128, true);
    id3_footer_ts.extend_from_slice(&make_ts_packets(2));
    let id3_footer_path = dir.path().join("id3_footer.ts");
    std::fs::write(&id3_footer_path, id3_footer_ts).unwrap();
    verify_mpeg_ts_magic(&id3_footer_path).expect("ID3v2 with footer TS must pass");

    let mut stacked_id3_ts = make_id3_tag(40, false);
    stacked_id3_ts.extend_from_slice(&make_id3_tag(60, false));
    stacked_id3_ts.extend_from_slice(&make_ts_packets(2));
    let stacked_path = dir.path().join("stacked_id3.ts");
    std::fs::write(&stacked_path, stacked_id3_ts).unwrap();
    verify_mpeg_ts_magic(&stacked_path).expect("stacked ID3v2 TS must pass");

    let fmp4_bytes = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2avc1".to_vec();
    let fmp4_path = dir.path().join("legacy_fmp4.ts");
    std::fs::write(&fmp4_path, fmp4_bytes).unwrap();
    verify_mpeg_ts_magic(&fmp4_path).expect("legacy fMP4 saved as .ts must pass");

    let text_ts = dir.path().join("source.ts");
    std::fs::write(&text_ts, b"export const answer: number = 42;\n").unwrap();
    assert!(matches!(
        verify_mpeg_ts_magic(&text_ts),
        Err(MediaError::UnsupportedFormat(_))
    ));

    let bogus_ftyp = dir.path().join("bogus_ftyp.ts");
    std::fs::write(&bogus_ftyp, b"AAAAftypisom\x00\x00\x02\x00isom").unwrap();
    assert!(matches!(
        verify_mpeg_ts_magic(&bogus_ftyp),
        Err(MediaError::UnsupportedFormat(_))
    ));

    let mut id3_text = make_id3_tag(32, false);
    id3_text.extend_from_slice(b"not valid mpeg transport packets");
    let id3_text_path = dir.path().join("id3_text.ts");
    std::fs::write(&id3_text_path, id3_text).unwrap();
    assert!(matches!(
        verify_mpeg_ts_magic(&id3_text_path),
        Err(MediaError::UnsupportedFormat(_))
    ));

    let empty_ts = dir.path().join("empty.ts");
    std::fs::write(&empty_ts, b"").unwrap();
    assert!(matches!(
        verify_mpeg_ts_magic(&empty_ts),
        Err(MediaError::UnsupportedFormat(_))
    ));
}

#[test]
fn test_bounded_lru_map_evicts_oldest_unused_and_retains_recently_accessed() {
    let mut map = BoundedLruMap::new(3);
    assert_eq!(map.insert("a".to_owned(), 1), None);
    assert_eq!(map.insert("b".to_owned(), 2), None);
    assert_eq!(map.insert("c".to_owned(), 3), None);
    assert_eq!(map.len(), 3);

    // Touch "a" so "b" becomes least recently used.
    assert_eq!(map.get_cloned("a"), Some(1));
    assert_eq!(map.insert("d".to_owned(), 4), Some("b".to_owned()));
    assert_eq!(map.len(), 3);
    assert!(!map.contains_key("b"));
    assert!(map.contains_key("a"));
    assert!(map.contains_key("c"));
    assert!(map.contains_key("d"));
}

#[test]
fn test_parse_connection_keep_alive_rules() {
    assert!(parse_connection_keep_alive("HTTP/1.1", &[], false, false));
    assert!(!parse_connection_keep_alive(
        "HTTP/1.1",
        &["close".to_owned()],
        false,
        false
    ));
    assert!(!parse_connection_keep_alive(
        "HTTP/1.1",
        &["keep-alive, close".to_owned()],
        false,
        false
    ));
    assert!(!parse_connection_keep_alive("HTTP/1.1", &[], true, false));
    assert!(!parse_connection_keep_alive("HTTP/1.1", &[], false, true));
    assert!(!parse_connection_keep_alive("HTTP/1.0", &[], false, false));
    assert!(parse_connection_keep_alive(
        "HTTP/1.0",
        &["Keep-Alive".to_owned()],
        false,
        false
    ));
}

#[tokio::test]
async fn test_handle_connection_keep_alive_idle_timeout_and_max_requests() {
    let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
    let addr = listener.local_addr().unwrap();
    let registry = Arc::new(ServerRegistry::default());
    *registry.port.write().unwrap() = addr.port();
    let sub_tok = "subtok".to_owned();
    registry.subtitles.write().unwrap().insert(
        sub_tok.clone(),
        "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHi\n".to_owned(),
    );
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);

    // 1. Idle timeout closes cleanly without sending 408.
    let reg1 = Arc::clone(&registry);
    let rx1 = shutdown_rx.clone();
    let l1 = Arc::clone(&listener);
    let srv1 = tokio::spawn(async move {
        let (stream, _) = l1.accept().await.unwrap();
        handle_connection_with_limits(stream, reg1, rx1, Duration::from_millis(60), 10)
            .await
            .unwrap();
    });
    let mut client1 = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET /subtitles/{sub_tok}.vtt HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    client1.write_all(req.as_bytes()).await.unwrap();
    let mut first = Vec::new();
    let mut tmp = [0u8; 512];
    while !String::from_utf8_lossy(&first)
        .contains("\r\n\r\nWEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHi\n")
    {
        let n = tokio::time::timeout(Duration::from_secs(2), client1.read(&mut tmp))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0);
        first.extend_from_slice(&tmp[..n]);
    }
    let first_str = String::from_utf8_lossy(&first);
    assert!(first_str.contains("Connection: keep-alive"));
    let mut rest = Vec::new();
    client1.read_to_end(&mut rest).await.unwrap();
    assert!(
        rest.is_empty(),
        "idle keep-alive should close without 408: {rest:?}"
    );
    srv1.await.unwrap();

    // 2. Max requests caps connection and emits Connection: close on final request.
    let reg2 = Arc::clone(&registry);
    let rx2 = shutdown_rx.clone();
    let l2 = Arc::clone(&listener);
    let srv2 = tokio::spawn(async move {
        let (stream, _) = l2.accept().await.unwrap();
        handle_connection_with_limits(stream, reg2, rx2, Duration::from_secs(5), 2)
            .await
            .unwrap();
    });
    let mut client2 = TcpStream::connect(addr).await.unwrap();
    let req2 = format!(
        "GET /subtitles/{sub_tok}.vtt HTTP/1.1\r\nHost: {addr}\r\n\r\nGET /subtitles/{sub_tok}.vtt HTTP/1.1\r\nHost: {addr}\r\n\r\n"
    );
    client2.write_all(req2.as_bytes()).await.unwrap();
    let mut all = Vec::new();
    client2.read_to_end(&mut all).await.unwrap();
    let all_str = String::from_utf8_lossy(&all);
    assert_eq!(all_str.matches("HTTP/1.1 200 OK").count(), 2);
    assert_eq!(all_str.matches("Connection: keep-alive").count(), 1);
    assert_eq!(all_str.matches("Connection: close").count(), 1);
    srv2.await.unwrap();
}

#[tokio::test]
async fn test_wait_for_client_disconnect_preserves_pipelined_keep_alive_bytes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(addr).await.unwrap();
    let (mut server_stream, _) = listener.accept().await.unwrap();

    client.write_all(b"PING").await.unwrap();
    let disconnected = tokio::select! {
        _ = wait_for_client_disconnect(&server_stream) => true,
        _ = tokio::time::sleep(Duration::from_millis(50)) => false,
    };
    assert!(
        !disconnected,
        "buffered pipelined bytes are not a peer disconnect"
    );

    let mut buf = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(1), server_stream.read_exact(&mut buf))
        .await
        .expect("pipelined bytes must remain readable on the connection")
        .unwrap();
    assert_eq!(&buf, b"PING");
}

#[tokio::test]
async fn test_wait_for_client_disconnect_detects_fin_behind_buffered_bytes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(addr).await.unwrap();
    let (mut server_stream, _) = listener.accept().await.unwrap();

    client.write_all(b"PING").await.unwrap();
    client.shutdown().await.unwrap();

    tokio::time::timeout(
        Duration::from_secs(1),
        wait_for_client_disconnect(&server_stream),
    )
    .await
    .expect("FIN behind buffered bytes must be reported as a disconnect");

    let mut buf = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(1), server_stream.read_exact(&mut buf))
        .await
        .expect("buffered bytes must remain readable after disconnect detection")
        .unwrap();
    assert_eq!(&buf, b"PING");
}

#[tokio::test]
async fn test_wait_for_read_half_disconnect_detects_fin_behind_buffered_bytes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(addr).await.unwrap();
    let (mut server_stream, _) = listener.accept().await.unwrap();

    client.write_all(b"PING").await.unwrap();
    client.shutdown().await.unwrap();

    let (mut read_half, _write_half) = server_stream.split();
    tokio::time::timeout(
        Duration::from_secs(1),
        wait_for_read_half_disconnect(&mut read_half),
    )
    .await
    .expect("FIN behind buffered bytes must be reported as a disconnect");

    let mut buf = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(1), read_half.read_exact(&mut buf))
        .await
        .expect("buffered bytes must remain readable after disconnect detection")
        .unwrap();
    assert_eq!(&buf, b"PING");
}

const BACKPRESSURE_PATTERN_LEN: usize = 512 * 1024;
const REMUX_CHUNK_REPEAT_COUNT: usize = 64;
const RANGE_BACKPRESSURE_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

fn build_backpressure_pattern() -> Vec<u8> {
    (0..BACKPRESSURE_PATTERN_LEN)
        .map(|i| ((i * 31 + 7) % 251) as u8)
        .collect()
}

fn create_fake_ffmpeg_producers(dir: &Path, pattern: &[u8]) -> (PathBuf, PathBuf) {
    let chunk_path = dir.join("chunk.bin");
    std::fs::write(&chunk_path, pattern).unwrap();

    if cfg!(target_os = "windows") {
        let finite = dir.join("finite_ffmpeg.cmd");
        std::fs::write(
            &finite,
            format!(
                "@echo off\r\nfor /L %%i in (1,1,{REMUX_CHUNK_REPEAT_COUNT}) do type \"%~dp0chunk.bin\"\r\n"
            ),
        )
        .unwrap();

        let infinite = dir.join("infinite_ffmpeg.cmd");
        std::fs::write(
            &infinite,
            "@echo off\r\n:loop\r\ntype \"%~dp0chunk.bin\"\r\ngoto loop\r\n",
        )
        .unwrap();
        (finite, infinite)
    } else {
        let finite = dir.join("finite_ffmpeg.sh");
        std::fs::write(
            &finite,
            format!(
                "#!/bin/sh\nfor i in $(seq 1 {REMUX_CHUNK_REPEAT_COUNT}); do cat \"$(dirname \"$0\")/chunk.bin\"; done\n"
            ),
        )
        .unwrap();

        let infinite = dir.join("infinite_ffmpeg.sh");
        std::fs::write(
            &infinite,
            "#!/bin/sh\nwhile cat \"$(dirname \"$0\")/chunk.bin\"; do :; done\n",
        )
        .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&finite, &infinite] {
                let mut perms = std::fs::metadata(p).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(p, perms).unwrap();
            }
        }
        (finite, infinite)
    }
}

fn decode_http_chunked_body(raw: &[u8]) -> (String, Vec<u8>, bool) {
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response missing header terminator")
        + 4;
    let headers = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut cursor = &raw[header_end..];
    let mut out = Vec::new();
    let mut saw_terminal = false;

    while !cursor.is_empty() {
        let line_end = cursor
            .windows(2)
            .position(|w| w == b"\r\n")
            .expect("missing chunk size CRLF");
        let size_line = std::str::from_utf8(&cursor[..line_end]).unwrap();
        let hex_size = size_line.split(';').next().unwrap().trim();
        let chunk_len = usize::from_str_radix(hex_size, 16).expect("invalid hex chunk size");
        cursor = &cursor[line_end + 2..];
        if chunk_len == 0 {
            assert!(
                cursor.starts_with(b"\r\n"),
                "missing CRLF after terminal 0-size chunk"
            );
            saw_terminal = true;
            break;
        }
        assert!(
            cursor.len() >= chunk_len + 2,
            "truncated chunk payload: need {}, got {}",
            chunk_len + 2,
            cursor.len()
        );
        out.extend_from_slice(&cursor[..chunk_len]);
        assert_eq!(
            &cursor[chunk_len..chunk_len + 2],
            b"\r\n",
            "missing CRLF after chunk payload"
        );
        cursor = &cursor[chunk_len + 2..];
    }

    (headers, out, saw_terminal)
}

async fn read_http_headers_and_initial_bytes(stream: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for HTTP headers and initial body bytes"
        );
        let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut tmp))
            .await
            .expect("client initial read timed out")
            .expect("client initial read failed");
        assert!(n > 0, "stream closed before delivering initial payload");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            if buf.len() > pos + 4 {
                return buf;
            }
        }
    }
}

struct BackpressureReader {
    pattern: Arc<Vec<u8>>,
    total_len: u64,
    pos: u64,
    bytes_read: Arc<AtomicU64>,
    progress_tx: watch::Sender<u64>,
    _permit: Option<OwnedSemaphorePermit>,
}

impl AsyncRead for BackpressureReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.pos >= self.total_len {
            return Poll::Ready(Ok(()));
        }
        let remaining = (self.total_len - self.pos) as usize;
        let to_copy = remaining.min(buf.remaining());
        let pat_len = self.pattern.len();
        let mut offset = (self.pos as usize) % pat_len;
        let mut copied = 0usize;
        while copied < to_copy {
            let chunk = (pat_len - offset).min(to_copy - copied);
            buf.put_slice(&self.pattern[offset..offset + chunk]);
            copied += chunk;
            offset = (offset + chunk) % pat_len;
        }
        self.pos += copied as u64;
        self.bytes_read.store(self.pos, Ordering::Release);
        self.progress_tx.send_modify(|seen| *seen = self.pos);
        Poll::Ready(Ok(()))
    }
}

async fn wait_until_backpressure_stalled(
    bytes_read: &AtomicU64,
    progress_rx: &mut watch::Receiver<u64>,
    total_len: u64,
) {
    // Wait for observed reader progress, then require a generous quiet window with
    // no further reads so the writer is definitively blocked on TCP backpressure.
    tokio::time::timeout(Duration::from_secs(10), async {
        progress_rx
            .changed()
            .await
            .expect("reader progress channel must stay open");
        loop {
            let cur = bytes_read.load(Ordering::Acquire);
            assert!(
                cur < total_len,
                "reader reached EOF ({cur}) before TCP backpressure stalled the writer"
            );
            match tokio::time::timeout(Duration::from_millis(300), progress_rx.changed()).await {
                Err(_) => {
                    let after = bytes_read.load(Ordering::Acquire);
                    assert!(
                        after < total_len,
                        "reader reached EOF ({after}) before TCP backpressure stalled the writer"
                    );
                    if after == cur {
                        return;
                    }
                }
                Ok(Ok(())) => {}
                Ok(Err(_)) => panic!("reader progress channel closed before stall"),
            }
        }
    })
    .await
    .expect("writer never stalled under TCP backpressure");
}

#[tokio::test]
async fn test_remux_chunked_stream_survives_paused_consumer_backpressure_past_30s() {
    let dir = tempfile::tempdir().unwrap();
    let pattern = build_backpressure_pattern();
    let (finite_ffmpeg, _) = create_fake_ffmpeg_producers(dir.path(), &pattern);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let mut cmd = Command::new(&finite_ffmpeg);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = crate::ffmpeg::spawn_ffmpeg_command(&mut cmd).unwrap();

    let server_handle = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        stream_ffmpeg_chunked_response(
            &mut stream,
            child,
            headers,
            REMUX_CHUNK_BYTES,
            FFMPEG_REMUX_IDLE_TIMEOUT,
            None,
            &mut shutdown_rx,
        )
        .await
    });

    let mut client = TcpStream::connect(addr).await.unwrap();
    let mut raw = read_http_headers_and_initial_bytes(&mut client).await;

    // Stop reading so the producer fills the loopback TCP buffers and write_chunk blocks.
    // The 32 MiB payload cannot fit in loopback buffers, so the stream must still be live.
    assert!(
        !server_handle.is_finished(),
        "server finished unexpectedly before pause check"
    );

    // Simulate >30s playback pause while socket write is backpressured.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(35)).await;
    tokio::time::resume();

    assert!(
        !server_handle.is_finished(),
        "remux stream must not abort after 30s of consumer pause/backpressure"
    );

    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), client.read_to_end(&mut rest))
        .await
        .expect("resumed client read_to_end timed out")
        .unwrap();
    raw.extend_from_slice(&rest);

    let (headers, decoded, saw_terminal) = decode_http_chunked_body(&raw);
    assert!(headers.starts_with("HTTP/1.1 200 OK"));
    assert!(
        saw_terminal,
        "resumed stream must emit terminal 0-byte chunk"
    );
    assert_eq!(
        decoded.len(),
        REMUX_CHUNK_REPEAT_COUNT * BACKPRESSURE_PATTERN_LEN
    );
    let (chunks, remainder) = decoded.as_chunks::<BACKPRESSURE_PATTERN_LEN>();
    assert!(
        remainder.is_empty(),
        "decoded length not aligned to pattern"
    );
    for (idx, chunk) in chunks.iter().enumerate() {
        assert_eq!(
            chunk.as_slice(),
            pattern.as_slice(),
            "mismatch at pattern block {idx}"
        );
    }
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_remux_chunked_stream_abrupt_disconnect_during_backpressure_kills_child_and_releases_permit(
) {
    let dir = tempfile::tempdir().unwrap();
    let video_path = dir.path().join("backpressure.mkv");
    std::fs::write(&video_path, b"dummy-mkv").unwrap();
    let pattern = build_backpressure_pattern();
    let (_, infinite_ffmpeg) = create_fake_ffmpeg_producers(dir.path(), &pattern);

    let server = LocalMediaServer::start().await.unwrap();
    server.set_ffmpeg_bin(infinite_ffmpeg);
    let media = server.register_media_file(&video_path).unwrap();
    assert_eq!(server.available_ffmpeg_permits(), MAX_FFMPEG_PROCESSES);

    let addr = server.base_url().replace("http://", "");
    let mut client = TcpStream::connect(&addr).await.unwrap();
    let req = format!(
        "GET /remux/{} HTTP/1.1\r\nHost: {addr}\r\n\r\n",
        media.token
    );
    client.write_all(req.as_bytes()).await.unwrap();

    let _initial = read_http_headers_and_initial_bytes(&mut client).await;
    assert_eq!(server.available_ffmpeg_permits(), MAX_FFMPEG_PROCESSES - 1);

    drop(client);

    tokio::time::timeout(
        Duration::from_secs(2),
        server.wait_for_all_ffmpeg_permits(),
    )
    .await
    .expect(
        "abrupt client disconnect during backpressure must kill FFmpeg and release permit promptly",
    );

    server.shutdown().await;
}

#[tokio::test]
async fn test_remux_chunked_stream_shutdown_during_backpressure_kills_child_promptly() {
    let dir = tempfile::tempdir().unwrap();
    let pattern = build_backpressure_pattern();
    let (_, infinite_ffmpeg) = create_fake_ffmpeg_producers(dir.path(), &pattern);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let mut cmd = Command::new(&infinite_ffmpeg);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = crate::ffmpeg::spawn_ffmpeg_command(&mut cmd).unwrap();

    let server_handle = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        stream_ffmpeg_chunked_response(
            &mut stream,
            child,
            headers,
            REMUX_CHUNK_BYTES,
            FFMPEG_REMUX_IDLE_TIMEOUT,
            None,
            &mut shutdown_rx,
        )
        .await
    });

    let mut client = TcpStream::connect(addr).await.unwrap();
    let _initial = read_http_headers_and_initial_bytes(&mut client).await;
    assert!(!server_handle.is_finished());

    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), server_handle)
        .await
        .expect("server shutdown must terminate backpressured remux stream promptly")
        .unwrap()
        .unwrap();
}

fn stalled_child_command() -> Command {
    if cfg!(target_os = "windows") {
        let mut cmd = Command::new("ping");
        cmd.args(["-n", "30", "127.0.0.1"]);
        cmd
    } else {
        let mut cmd = Command::new("sleep");
        cmd.arg("30");
        cmd
    }
}

fn empty_exiting_child_command() -> Command {
    if cfg!(target_os = "windows") {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "exit", "0"]);
        cmd
    } else {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exit 0"]);
        cmd
    }
}

#[tokio::test]
async fn test_remux_bounded_wait_kills_and_reaps_stalled_child() {
    let mut cmd = stalled_child_command();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = crate::ffmpeg::spawn_ffmpeg_command(&mut cmd).unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "stalled fake child exited before the bounded wait test"
    );

    let started = tokio::time::Instant::now();
    let _ = wait_for_ffmpeg_exit(&mut child, Duration::from_millis(150)).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "bounded wait took too long: {:?}",
        started.elapsed()
    );
    assert!(
        child.try_wait().unwrap().is_some(),
        "stalled child was not reaped after timeout"
    );
}

#[tokio::test]
async fn test_remux_startup_empty_child_returns_error_bounded() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let mut cmd = empty_exiting_child_command();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = crate::ffmpeg::spawn_ffmpeg_command(&mut cmd).unwrap();

    let server_handle = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        stream_ffmpeg_chunked_response(
            &mut stream,
            child,
            headers,
            REMUX_CHUNK_BYTES,
            FFMPEG_REMUX_IDLE_TIMEOUT,
            None,
            &mut shutdown_rx,
        )
        .await
    });

    let mut client = TcpStream::connect(addr).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), client.read_to_end(&mut response))
        .await
        .expect("empty startup child must not hang the remux response")
        .unwrap();
    let text = String::from_utf8_lossy(&response);
    assert!(
        text.starts_with("HTTP/1.1 500"),
        "expected startup error response, got: {}",
        text.lines().next().unwrap_or("")
    );
    server_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_stream_file_range_survives_paused_consumer_backpressure_past_30s_and_cancels_on_disconnect(
) {
    let pattern = Arc::new(build_backpressure_pattern());

    // 1. Paused consumer (>30s backpressure) resumes cleanly without data loss.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let bytes_read = Arc::new(AtomicU64::new(0));
    let (progress_tx, mut progress_rx) = watch::channel(0u64);

    let mut reader = BackpressureReader {
        pattern: Arc::clone(&pattern),
        total_len: RANGE_BACKPRESSURE_TOTAL_BYTES,
        pos: 0,
        bytes_read: Arc::clone(&bytes_read),
        progress_tx,
        _permit: None,
    };

    let server_handle = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream_file_range_with_idle_timeout(
            &mut stream,
            &mut reader,
            RANGE_BACKPRESSURE_TOTAL_BYTES,
            &mut shutdown_rx,
            STREAM_READ_IDLE_TIMEOUT,
        )
        .await
    });

    let mut client = TcpStream::connect(addr).await.unwrap();
    wait_until_backpressure_stalled(
        &bytes_read,
        &mut progress_rx,
        RANGE_BACKPRESSURE_TOTAL_BYTES,
    )
    .await;
    assert!(!server_handle.is_finished());

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(35)).await;
    tokio::time::resume();

    assert!(
        !server_handle.is_finished(),
        "range stream must not abort after 30s of consumer pause/backpressure"
    );

    let mut received = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), client.read_to_end(&mut received))
        .await
        .expect("resumed range read_to_end timed out")
        .unwrap();
    assert_eq!(received.len() as u64, RANGE_BACKPRESSURE_TOTAL_BYTES);
    let (chunks, remainder) = received.as_chunks::<BACKPRESSURE_PATTERN_LEN>();
    assert!(
        remainder.is_empty(),
        "received length not aligned to pattern"
    );
    for (idx, chunk) in chunks.iter().enumerate() {
        assert_eq!(
            chunk.as_slice(),
            pattern.as_slice(),
            "mismatch at range block {idx}"
        );
    }
    server_handle.await.unwrap().unwrap();

    // 2. Abrupt disconnect during TCP backpressure cancels write_stream_all and releases permit.
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let (_shutdown_tx2, mut shutdown_rx2) = watch::channel(false);
    let permits = Arc::new(Semaphore::new(1));
    let permit = Arc::clone(&permits).acquire_owned().await.unwrap();
    let bytes_read2 = Arc::new(AtomicU64::new(0));
    let (progress_tx2, mut progress_rx2) = watch::channel(0u64);

    let mut reader2 = BackpressureReader {
        pattern: Arc::clone(&pattern),
        total_len: RANGE_BACKPRESSURE_TOTAL_BYTES,
        pos: 0,
        bytes_read: Arc::clone(&bytes_read2),
        progress_tx: progress_tx2,
        _permit: Some(permit),
    };

    let server_handle2 = tokio::spawn(async move {
        let (mut stream, _) = listener2.accept().await.unwrap();
        stream_file_range_with_idle_timeout(
            &mut stream,
            &mut reader2,
            RANGE_BACKPRESSURE_TOTAL_BYTES,
            &mut shutdown_rx2,
            STREAM_READ_IDLE_TIMEOUT,
        )
        .await
    });

    let client2 = TcpStream::connect(addr2).await.unwrap();
    wait_until_backpressure_stalled(
        &bytes_read2,
        &mut progress_rx2,
        RANGE_BACKPRESSURE_TOTAL_BYTES,
    )
    .await;
    assert_eq!(permits.available_permits(), 0);

    drop(client2);

    let err = tokio::time::timeout(Duration::from_secs(2), server_handle2)
        .await
        .expect("abrupt client disconnect during backpressure must cancel range stream promptly")
        .unwrap()
        .expect_err("disconnected range stream should return Io error");
    assert!(matches!(err, MediaError::Io(_)));
    assert_eq!(permits.available_permits(), 1);
}

async fn test_torrent_stream_handle() -> (
    tempfile::TempDir,
    Arc<librqbit::Session>,
    Arc<ManagedTorrent>,
) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("episode.mkv");
    std::fs::write(&source, b"episode-bytes").unwrap();
    let torrent = librqbit::create_torrent(
        &source,
        librqbit::CreateTorrentOptions::default(),
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await
    .unwrap();
    let bytes = torrent.as_bytes().unwrap();
    let output = dir.path().join("output");
    std::fs::create_dir_all(&output).unwrap();
    let session = librqbit::Session::new_with_opts(
        output,
        librqbit::SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            listen: None,
            ipv4_only: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let handle = session
        .add_torrent(
            librqbit::AddTorrent::from_bytes(bytes),
            Some(librqbit::AddTorrentOptions {
                paused: true,
                overwrite: true,
                disable_trackers: true,
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .into_handle()
        .unwrap();
    (dir, session, handle)
}

#[tokio::test]
async fn test_torrent_stream_registry_enforces_lru_cap_and_clears_evicted_hints() {
    let (_dir, _session, handle) = test_torrent_stream_handle().await;
    let server = LocalMediaServer::start().await.unwrap();
    let mut tokens = Vec::with_capacity(MAX_REGISTERED_TORRENT_STREAMS);
    for i in 0..MAX_REGISTERED_TORRENT_STREAMS {
        let registered = server.register_torrent_stream(
            Arc::clone(&handle),
            0,
            format!("episode-{i}.mkv"),
            "video/x-matroska".to_owned(),
            13,
        );
        tokens.push(registered.token);
    }

    assert!(
        server
            .registry
            .torrent_streams
            .write()
            .unwrap()
            .get_cloned(&tokens[0])
            .is_some(),
        "touching first token keeps it recent"
    );
    server.set_token_video_codec(&tokens[1], "hevc");
    server.set_token_audio_tracks(&tokens[1], &[]);

    let newest = server.register_torrent_stream(
        Arc::clone(&handle),
        0,
        "newest.mkv".to_owned(),
        "video/x-matroska".to_owned(),
        13,
    );

    assert!(
        server.resolve_token_loopback_url(&tokens[0]).is_some(),
        "recently accessed token must be retained"
    );
    assert!(
        server.resolve_token_loopback_url(&tokens[1]).is_none(),
        "least recently used torrent token must be evicted at cap"
    );
    assert!(server.resolve_token_loopback_url(&newest.token).is_some());
    assert!(
        server
            .registry
            .video_codecs
            .read()
            .unwrap()
            .peek_cloned(&tokens[1])
            .is_none(),
        "evicted torrent token video codec hint must be removed"
    );
    assert!(
        server
            .registry
            .audio_tracks
            .read()
            .unwrap()
            .peek_cloned(&tokens[1])
            .is_none(),
        "evicted torrent token audio tracks hint must be removed"
    );
    server.shutdown().await;
}

#[test]
fn test_parse_byte_ranges_rejects_non_ascii_and_malformed_headers_without_panicking() {
    assert_eq!(parse_byte_ranges("bytes=0-3", 100), Some(vec![(0, 3)]));
    assert_eq!(parse_byte_ranges("bytes=90-", 100), Some(vec![(90, 99)]));
    assert_eq!(parse_byte_ranges("bytes=-10", 100), Some(vec![(90, 99)]));
    assert_eq!(
        parse_byte_ranges("BYTES=0-1, 5-6", 100),
        Some(vec![(0, 1), (5, 6)])
    );

    for malformed in [
        "",
        "bytes=",
        "bytes=0-1,",
        "bytes=5-2",
        "bytes=100-",
        "bytes=-0",
        "items=0-1",
        "😀😀",
        "bytes=é",
    ] {
        assert_eq!(
            parse_byte_ranges(malformed, 100),
            None,
            "expected malformed Range header to be rejected: {malformed:?}"
        );
    }
}
