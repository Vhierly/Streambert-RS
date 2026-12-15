use super::registry::BoundedLruMap;
use super::transport::{
    handle_connection_with_limits, match_allowed_origin_with_dev, parse_connection_keep_alive,
    serve_seekable_response, stream_file_range_with_idle_timeout, verify_mpeg_ts_magic,
};
use super::*;
use std::io::SeekFrom;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncWriteExt};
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

    tokio::time::timeout(Duration::from_secs(2), async {
        while permits.available_permits() < 8 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("disconnected range requests must release all 8 permits promptly");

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
    tokio::time::timeout(Duration::from_secs(1), async {
        while conn_sem.available_permits() < MAX_CONCURRENT_CONNECTIONS {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("permits must return");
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

    tokio::time::timeout(Duration::from_secs(5), async {
        while conn_sem.available_permits() < MAX_CONCURRENT_CONNECTIONS {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("all permits must be released after tasks complete");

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
