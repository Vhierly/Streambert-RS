use std::io::SeekFrom;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use uuid::Uuid;

use super::registry::ServerRegistry;
use super::remux::{serve_extracted_subtitle, serve_remux, wait_for_client_disconnect};
use super::{
    wait_for_shutdown, ALLOWED_MEDIA_EXTENSIONS, HEADER_READ_TIMEOUT, KEEP_ALIVE_IDLE_TIMEOUT,
    MAX_MULTI_RANGES, MAX_REQUESTS_PER_CONNECTION, MAX_REQUEST_HEADER_BYTES, STREAM_CHUNK_BYTES,
    STREAM_READ_IDLE_TIMEOUT, STREAM_WRITE_TIMEOUT,
};
use crate::error::{MediaError, Result};

/// Validates allowed media extensions and resolves MIME content-type.
pub fn mime_for_media_path(path: &Path) -> Result<&'static str> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if !ALLOWED_MEDIA_EXTENSIONS.contains(&ext.as_str()) {
        return Err(MediaError::UnsupportedFormat(format!(
            "unsupported media extension: .{ext}"
        )));
    }

    Ok(match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "ts" | "m2ts" => "video/mp2t",
        _ => "application/octet-stream",
    })
}

pub(super) async fn handle_connection(
    stream: TcpStream,
    registry: Arc<ServerRegistry>,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    handle_connection_with_limits(
        stream,
        registry,
        shutdown_rx,
        KEEP_ALIVE_IDLE_TIMEOUT,
        MAX_REQUESTS_PER_CONNECTION,
    )
    .await
}

pub(super) async fn handle_connection_with_limits(
    mut stream: TcpStream,
    registry: Arc<ServerRegistry>,
    mut shutdown_rx: watch::Receiver<bool>,
    keep_alive_idle_timeout: Duration,
    max_requests: usize,
) -> Result<()> {
    let mut header_buf = Vec::with_capacity(1024);
    let mut temp = [0u8; 1024];

    for req_idx in 0..max_requests {
        let header_end = loop {
            if let Some(pos) = find_header_end(&header_buf) {
                if pos > MAX_REQUEST_HEADER_BYTES {
                    write_simple_response(
                        &mut stream,
                        431,
                        "Request Header Fields Too Large",
                        b"",
                        None,
                    )
                    .await?;
                    return Ok(());
                }
                break pos;
            }
            if header_buf.len() > MAX_REQUEST_HEADER_BYTES {
                write_simple_response(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    b"",
                    None,
                )
                .await?;
                return Ok(());
            }

            let waiting_for_next_idle = req_idx > 0 && header_buf.is_empty();
            let timeout = if waiting_for_next_idle {
                keep_alive_idle_timeout
            } else {
                HEADER_READ_TIMEOUT
            };
            let read_res = tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    return Ok(());
                }
                res = tokio::time::timeout(timeout, stream.read(&mut temp)) => res,
            };
            let Ok(read_io) = read_res else {
                if waiting_for_next_idle {
                    return Ok(());
                }
                write_simple_response(
                    &mut stream,
                    408,
                    "Request Timeout",
                    b"Request Timeout",
                    None,
                )
                .await?;
                return Ok(());
            };
            let read = read_io?;
            if read == 0 {
                return Ok(());
            }
            header_buf.extend_from_slice(&temp[..read]);
        };

        let raw_head = String::from_utf8_lossy(&header_buf[..header_end]);
        let mut lines = raw_head.split("\r\n");
        let request_line = lines.next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_owned();
        let raw_target = parts.next().unwrap_or("/");
        let version = parts.next().unwrap_or("").to_owned();
        let extra_request_line_tokens = parts.next().is_some();
        let (path, query) = raw_target
            .split_once('?')
            .map_or((raw_target.to_owned(), String::new()), |(p, q)| {
                (p.to_owned(), q.to_owned())
            });

        let mut host_header: Option<String> = None;
        let mut origin_header: Option<String> = None;
        let mut range_header: Option<String> = None;
        let mut connection_headers: Vec<String> = Vec::new();
        let mut has_unhandled_body = false;
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                let clean_name = name.trim();
                let clean_val = val.trim();
                if clean_name.eq_ignore_ascii_case("host") {
                    host_header = Some(clean_val.to_owned());
                } else if clean_name.eq_ignore_ascii_case("origin") {
                    origin_header = Some(clean_val.to_owned());
                } else if clean_name.eq_ignore_ascii_case("range") {
                    range_header = Some(clean_val.to_owned());
                } else if clean_name.eq_ignore_ascii_case("connection") {
                    connection_headers.push(clean_val.to_owned());
                } else if clean_name.eq_ignore_ascii_case("content-length") {
                    if clean_val.parse::<u64>().ok() != Some(0) {
                        has_unhandled_body = true;
                    }
                } else if clean_name.eq_ignore_ascii_case("transfer-encoding") {
                    has_unhandled_body = true;
                }
            }
        }
        drop(raw_head);
        header_buf.drain(..header_end);

        let port = *registry.port.read().unwrap_or_else(|e| e.into_inner());
        let Some(ref host) = host_header else {
            write_simple_response(&mut stream, 403, "Forbidden", b"Forbidden", None).await?;
            return Ok(());
        };
        if !is_valid_loopback_host(host, port) {
            write_simple_response(&mut stream, 403, "Forbidden", b"Forbidden", None).await?;
            return Ok(());
        }

        let allowed_origin = match origin_header.as_deref() {
            Some(origin) => {
                if let Some(valid) = match_allowed_origin(origin, port) {
                    Some(valid)
                } else {
                    write_simple_response(&mut stream, 403, "Forbidden", b"Forbidden", None)
                        .await?;
                    return Ok(());
                }
            }
            None => None,
        };

        let is_last_allowed_request = req_idx + 1 >= max_requests;
        let keep_alive = !extra_request_line_tokens
            && parse_connection_keep_alive(
                &version,
                &connection_headers,
                has_unhandled_body,
                is_last_allowed_request,
            );

        if method == "OPTIONS" {
            let conn_val = connection_header_value(keep_alive);
            let cors = format_cors_headers(allowed_origin.as_deref(), true);
            let resp = format!(
                "HTTP/1.1 204 No Content\r\n{cors}Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\nAccess-Control-Allow-Headers: Range\r\nConnection: {conn_val}\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).await?;
            if keep_alive {
                continue;
            }
            return Ok(());
        }

        if method != "GET" && method != "HEAD" {
            write_simple_response(
                &mut stream,
                405,
                "Method Not Allowed",
                b"Method Not Allowed",
                allowed_origin.as_deref(),
            )
            .await?;
            return Ok(());
        }

        let head_only = method == "HEAD";

        if let Some(token) = path.strip_prefix("/media/") {
            let keep_open = serve_media(
                &mut stream,
                &registry,
                token,
                head_only,
                range_header.as_deref(),
                allowed_origin.as_deref(),
                keep_alive,
                &mut shutdown_rx,
            )
            .await?;
            if keep_open {
                continue;
            }
            return Ok(());
        }

        if let Some(token) = path.strip_prefix("/torrent/") {
            let keep_open = serve_torrent(
                &mut stream,
                &registry,
                token,
                head_only,
                range_header.as_deref(),
                allowed_origin.as_deref(),
                keep_alive,
                &mut shutdown_rx,
            )
            .await?;
            if keep_open {
                continue;
            }
            return Ok(());
        }

        if let Some(token) = path.strip_prefix("/remux/") {
            serve_remux(
                &mut stream,
                &registry,
                token,
                &query,
                head_only,
                allowed_origin.as_deref(),
                &mut shutdown_rx,
            )
            .await?;
            return Ok(());
        }

        if let Some(sub_path) = path.strip_prefix("/extract-sub/") {
            if let Some((token, idx_str)) = sub_path.split_once('/') {
                let clean_idx = idx_str.strip_suffix(".vtt").unwrap_or(idx_str);
                if let Ok(sub_idx) = clean_idx.parse::<usize>() {
                    serve_extracted_subtitle(
                        &mut stream,
                        &registry,
                        token,
                        sub_idx,
                        &query,
                        head_only,
                        allowed_origin.as_deref(),
                        &mut shutdown_rx,
                    )
                    .await?;
                    return Ok(());
                }
            }
        }

        if let Some(sub_rest) = path.strip_prefix("/subtitles/") {
            if let Some(token) = sub_rest.strip_suffix(".vtt") {
                let keep_open = serve_subtitle(
                    &mut stream,
                    &registry,
                    token,
                    head_only,
                    allowed_origin.as_deref(),
                    keep_alive,
                )
                .await?;
                if keep_open {
                    continue;
                }
                return Ok(());
            }
        }

        write_simple_response(
            &mut stream,
            404,
            "Not Found",
            b"Not Found",
            allowed_origin.as_deref(),
        )
        .await?;
        return Ok(());
    }

    Ok(())
}

fn connection_header_value(keep_alive: bool) -> &'static str {
    if keep_alive {
        "keep-alive"
    } else {
        "close"
    }
}

pub(super) fn parse_connection_keep_alive(
    version: &str,
    connection_headers: &[String],
    has_unhandled_body: bool,
    is_last_allowed_request: bool,
) -> bool {
    if has_unhandled_body || is_last_allowed_request {
        return false;
    }
    let mut wants_close = false;
    let mut wants_keep_alive = false;
    for header_val in connection_headers {
        for token in header_val.split(',') {
            let tok = token.trim();
            if tok.eq_ignore_ascii_case("close") {
                wants_close = true;
            } else if tok.eq_ignore_ascii_case("keep-alive") {
                wants_keep_alive = true;
            }
        }
    }
    if wants_close {
        return false;
    }
    if version.eq_ignore_ascii_case("HTTP/1.1") {
        true
    } else if version.eq_ignore_ascii_case("HTTP/1.0") {
        wants_keep_alive
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_media(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
    range_header: Option<&str>,
    allowed_origin: Option<&str>,
    keep_alive: bool,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<bool> {
    let path_opt = registry
        .media_files
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .get_cloned(token);

    let Some(file_path) = path_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found", allowed_origin).await?;
        return Ok(false);
    };

    let Ok(mime) = mime_for_media_path(&file_path) else {
        write_simple_response(stream, 415, "Unsupported Media Type", b"", allowed_origin).await?;
        return Ok(false);
    };

    let mut file = match File::open(&file_path).await {
        Ok(f) => f,
        Err(_) => {
            write_simple_response(stream, 404, "Not Found", b"Not Found", allowed_origin).await?;
            return Ok(false);
        }
    };
    let size = file.metadata().await?.len();

    serve_seekable_response(
        stream,
        &mut file,
        size,
        mime,
        head_only,
        range_header,
        allowed_origin,
        keep_alive,
        shutdown_rx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_torrent(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
    range_header: Option<&str>,
    allowed_origin: Option<&str>,
    keep_alive: bool,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<bool> {
    let entry_opt = registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(token)
        .cloned();

    let Some(entry) = entry_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found", allowed_origin).await?;
        return Ok(false);
    };

    if head_only {
        let mut empty = std::io::Cursor::new(&[][..]);
        return serve_seekable_response(
            stream,
            &mut empty,
            entry.size_bytes,
            &entry.mime_type,
            true,
            range_header,
            allowed_origin,
            keep_alive,
            shutdown_rx,
        )
        .await;
    }

    let mut file_stream = match entry.handle.stream(entry.file_id).await {
        Ok(s) => s,
        Err(_) => {
            write_simple_response(
                stream,
                503,
                "Service Unavailable",
                b"Stream unavailable",
                allowed_origin,
            )
            .await?;
            return Ok(false);
        }
    };

    serve_seekable_response(
        stream,
        &mut file_stream,
        entry.size_bytes,
        &entry.mime_type,
        false,
        range_header,
        allowed_origin,
        keep_alive,
        shutdown_rx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_seekable_response<R>(
    stream: &mut TcpStream,
    reader: &mut R,
    size: u64,
    mime: &str,
    head_only: bool,
    range_header: Option<&str>,
    allowed_origin: Option<&str>,
    keep_alive: bool,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<bool>
where
    R: AsyncRead + AsyncSeek + Unpin,
{
    let cors = format_cors_headers(allowed_origin, true);
    let conn_val = connection_header_value(keep_alive);

    if let Some(raw_range) = range_header {
        let Some(ranges) = parse_byte_ranges(raw_range, size) else {
            let headers = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nContent-Length: 0\r\n{cors}Connection: {conn_val}\r\n\r\n"
            );
            stream.write_all(headers.as_bytes()).await?;
            return Ok(keep_alive);
        };

        if ranges.len() == 1 {
            let (start, end) = ranges[0];
            let chunk_len = end - start + 1;
            let headers = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nContent-Length: {chunk_len}\r\nContent-Range: bytes {start}-{end}/{size}\r\nAccept-Ranges: bytes\r\n{cors}Cache-Control: no-store\r\nConnection: {conn_val}\r\n\r\n"
            );
            stream.write_all(headers.as_bytes()).await?;
            if !head_only {
                reader.seek(SeekFrom::Start(start)).await?;
                stream_file_range(stream, reader, chunk_len, shutdown_rx).await?;
            }
            return Ok(keep_alive);
        }

        let boundary = format!("streambert-range-{}", Uuid::new_v4().simple());
        let mut part_headers = Vec::with_capacity(ranges.len());
        let mut total_len: u64 = 0;
        for &(start, end) in &ranges {
            let hdr = format!(
                "--{boundary}\r\nContent-Type: {mime}\r\nContent-Range: bytes {start}-{end}/{size}\r\n\r\n"
            );
            total_len += hdr.len() as u64 + (end - start + 1) + 2;
            part_headers.push(hdr);
        }
        let closing = format!("--{boundary}--\r\n");
        total_len += closing.len() as u64;

        let headers = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: multipart/byteranges; boundary={boundary}\r\nContent-Length: {total_len}\r\nAccept-Ranges: bytes\r\n{cors}Cache-Control: no-store\r\nConnection: {conn_val}\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await?;
        if !head_only {
            for ((start, end), hdr) in ranges.iter().zip(part_headers.iter()) {
                write_stream_all(stream, hdr.as_bytes(), shutdown_rx).await?;
                reader.seek(SeekFrom::Start(*start)).await?;
                stream_file_range(stream, reader, end - start + 1, shutdown_rx).await?;
                write_stream_all(stream, b"\r\n", shutdown_rx).await?;
            }
            write_stream_all(stream, closing.as_bytes(), shutdown_rx).await?;
        }
        return Ok(keep_alive);
    }

    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nAccept-Ranges: bytes\r\n{cors}Cache-Control: no-store\r\nConnection: {conn_val}\r\n\r\n"
    );
    stream.write_all(headers.as_bytes()).await?;
    if !head_only && size > 0 {
        stream_file_range(stream, reader, size, shutdown_rx).await?;
    }
    Ok(keep_alive)
}

async fn serve_subtitle(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
    allowed_origin: Option<&str>,
    keep_alive: bool,
) -> Result<bool> {
    let vtt_opt = registry
        .subtitles
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .get_cloned(token);
    let Some(vtt) = vtt_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found", allowed_origin).await?;
        return Ok(false);
    };
    let body = vtt.into_bytes();
    let cors = format_cors_headers(allowed_origin, false);
    let conn_val = connection_header_value(keep_alive);
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\nContent-Length: {}\r\n{cors}Cache-Control: no-store\r\nConnection: {conn_val}\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    if !head_only {
        stream.write_all(&body).await?;
    }
    Ok(keep_alive)
}

pub(super) async fn stream_file_range<R>(
    stream: &mut TcpStream,
    reader: &mut R,
    remaining: u64,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()>
where
    R: AsyncRead + Unpin,
{
    stream_file_range_with_idle_timeout(
        stream,
        reader,
        remaining,
        shutdown_rx,
        STREAM_READ_IDLE_TIMEOUT,
    )
    .await
}

pub(super) async fn stream_file_range_with_idle_timeout<R>(
    stream: &mut TcpStream,
    reader: &mut R,
    mut remaining: u64,
    shutdown_rx: &mut watch::Receiver<bool>,
    idle_timeout: Duration,
) -> Result<()>
where
    R: AsyncRead + Unpin,
{
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    while remaining > 0 {
        let to_read = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        let read_res = tokio::select! {
            _ = wait_for_shutdown(shutdown_rx) => {
                return Err(MediaError::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "media server shutting down",
                )));
            }
            _ = wait_for_client_disconnect(stream) => {
                return Err(MediaError::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "client disconnected",
                )));
            }
            res = tokio::time::timeout(idle_timeout, reader.read(&mut buf[..to_read])) => {
                match res {
                    Ok(io_res) => io_res,
                    Err(_) => {
                        tracing::warn!(
                            remaining_bytes = remaining,
                            "Local media stream read timed out"
                        );
                        return Err(MediaError::Io(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "media stream read timed out",
                        )));
                    }
                }
            }
        };
        let read = read_res?;
        if read == 0 {
            tracing::warn!(
                remaining_bytes = remaining,
                "Underlying media stream ended before promised Content-Length"
            );
            return Err(MediaError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "underlying media stream ended before promised Content-Length",
            )));
        }
        write_stream_all(stream, &buf[..read], shutdown_rx).await?;
        remaining -= read as u64;
    }
    Ok(())
}

pub(super) async fn wait_for_read_half_disconnect(read_half: &mut tokio::net::tcp::ReadHalf<'_>) {
    loop {
        match read_half.ready(tokio::io::Interest::READABLE).await {
            // Readiness tracks FIN/RST independently of buffered bytes, so a
            // peer that closes behind pipelined bytes is still observed without
            // consuming those bytes from the connection.
            Ok(ready) if ready.is_read_closed() => return,
            Ok(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            Err(_) => return,
        }
    }
}

pub(super) async fn write_stream_all(
    stream: &mut TcpStream,
    data: &[u8],
    shutdown_rx: &mut watch::Receiver<bool>,
) -> std::io::Result<()> {
    let (mut read_half, mut write_half) = stream.split();
    tokio::select! {
        biased;
        _ = wait_for_shutdown(shutdown_rx) => {
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "media server shutting down",
            ))
        }
        _ = wait_for_read_half_disconnect(&mut read_half) => {
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "client disconnected",
            ))
        }
        res = write_half.write_all(data) => res,
    }
}

pub(super) async fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &[u8],
    allowed_origin: Option<&str>,
) -> Result<()> {
    let cors = format_cors_headers(allowed_origin, false);
    let headers = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n{cors}Connection: close\r\n\r\n",
        body.len()
    );
    let write_fut = async {
        stream.write_all(headers.as_bytes()).await?;
        if !body.is_empty() {
            stream.write_all(body).await?;
        }
        Ok::<(), std::io::Error>(())
    };
    tokio::time::timeout(STREAM_WRITE_TIMEOUT, write_fut)
        .await
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "control response write timed out",
            )
        })??;
    Ok(())
}

pub(super) fn is_valid_loopback_host(host: &str, port: u16) -> bool {
    let trimmed = host.trim();
    trimmed == format!("127.0.0.1:{port}")
        || trimmed.eq_ignore_ascii_case(&format!("localhost:{port}"))
}

pub(super) fn match_allowed_origin(origin: &str, port: u16) -> Option<String> {
    match_allowed_origin_with_dev(origin, port, cfg!(debug_assertions))
}

pub(super) fn match_allowed_origin_with_dev(
    origin: &str,
    port: u16,
    allow_dev_origins: bool,
) -> Option<String> {
    let trimmed = origin.trim();
    let release_allowed = [
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
    ];
    if release_allowed
        .iter()
        .any(|o| trimmed.eq_ignore_ascii_case(o))
    {
        return Some(trimmed.to_owned());
    }
    if allow_dev_origins {
        let dev_allowed = [
            "http://localhost:1420",
            "http://127.0.0.1:1420",
            "http://localhost:4173",
            "http://127.0.0.1:4173",
        ];
        if dev_allowed.iter().any(|o| trimmed.eq_ignore_ascii_case(o)) {
            return Some(trimmed.to_owned());
        }
    }
    let self_ip = format!("http://127.0.0.1:{port}");
    let self_local = format!("http://localhost:{port}");
    if trimmed.eq_ignore_ascii_case(&self_ip) || trimmed.eq_ignore_ascii_case(&self_local) {
        return Some(trimmed.to_owned());
    }
    None
}

pub(super) fn format_cors_headers(
    allowed_origin: Option<&str>,
    expose_range_headers: bool,
) -> String {
    let mut out = String::from("Vary: Origin\r\n");
    if let Some(origin) = allowed_origin {
        out.push_str(&format!("Access-Control-Allow-Origin: {origin}\r\n"));
    }
    if expose_range_headers {
        out.push_str(
            "Access-Control-Expose-Headers: Content-Range, Content-Length, Accept-Ranges\r\n",
        );
    }
    out
}

pub(super) fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

const MAX_ID3_TAGS: usize = 4;
const MAX_ID3_SKIP_BYTES: u64 = 16 * 1024 * 1024;

fn has_mpeg_ts_sync(slice: &[u8]) -> bool {
    let is_ts_188 = (slice.len() >= 189 && slice[0] == 0x47 && slice[188] == 0x47)
        || (slice.len() == 188 && slice[0] == 0x47);
    let is_m2ts_192 = (slice.len() >= 197 && slice[4] == 0x47 && slice[196] == 0x47)
        || (slice.len() == 192 && slice[4] == 0x47);
    is_ts_188 || is_m2ts_192
}

fn parse_id3v2_tag_len(slice: &[u8]) -> Option<u64> {
    if slice.len() < 10
        || &slice[0..3] != b"ID3"
        || slice[3] == 0xFF
        || slice[4] == 0xFF
        || !slice[6..10].iter().all(|b| (b & 0x80) == 0)
    {
        return None;
    }
    let body_len = (u64::from(slice[6] & 0x7F) << 21)
        | (u64::from(slice[7] & 0x7F) << 14)
        | (u64::from(slice[8] & 0x7F) << 7)
        | u64::from(slice[9] & 0x7F);
    let footer_len = if (slice[5] & 0x10) != 0 { 10 } else { 0 };
    Some(10 + body_len + footer_len)
}

fn has_iso_bmff_ftyp(slice: &[u8]) -> bool {
    if slice.len() < 16 || &slice[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]);
    if box_size == 1 {
        if slice.len() < 24 {
            return false;
        }
        let ext_size = u64::from_be_bytes([
            slice[8], slice[9], slice[10], slice[11], slice[12], slice[13], slice[14], slice[15],
        ]);
        return (24..=1_048_576).contains(&ext_size)
            && slice[16..20]
                .iter()
                .all(|b| b.is_ascii_graphic() || *b == b' ');
    }
    (16..=1_048_576).contains(&box_size)
        && slice[8..12]
            .iter()
            .all(|b| b.is_ascii_graphic() || *b == b' ')
}

pub(super) fn verify_mpeg_ts_magic(path: &Path) -> Result<()> {
    use std::io::{Read, Seek};

    let mut file = std::fs::File::open(path)?;
    let mut offset = 0u64;
    for _ in 0..=MAX_ID3_TAGS {
        let mut buf = [0u8; 400];
        let mut read_total = 0usize;
        while read_total < buf.len() {
            let n = file.read(&mut buf[read_total..])?;
            if n == 0 {
                break;
            }
            read_total += n;
        }
        let slice = &buf[..read_total];
        if has_mpeg_ts_sync(slice) {
            return Ok(());
        }
        if offset == 0 && has_iso_bmff_ftyp(slice) {
            return Ok(());
        }
        let Some(tag_len) = parse_id3v2_tag_len(slice) else {
            break;
        };
        let Some(next_offset) = offset
            .checked_add(tag_len)
            .filter(|&off| off <= MAX_ID3_SKIP_BYTES)
        else {
            break;
        };
        file.seek(SeekFrom::Start(next_offset))?;
        offset = next_offset;
    }
    Err(MediaError::UnsupportedFormat(
        "File does not contain valid MPEG-TS sync bytes (0x47)".to_owned(),
    ))
}

pub(super) fn parse_byte_ranges(header: &str, total_size: u64) -> Option<Vec<(u64, u64)>> {
    if total_size == 0 {
        return None;
    }
    let trimmed = header.trim();
    // Check bytes without slicing first: a non-ASCII header can split a UTF-8
    // character at byte 6 and panic on `trimmed[..6]`.
    if !trimmed
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bytes="))
    {
        return None;
    }
    let spec = &trimmed[6..];

    let mut ranges = Vec::new();
    for raw_part in spec.split(',') {
        let part = raw_part.trim();
        if part.is_empty() {
            return None;
        }
        let (start_str, end_str) = part.split_once('-')?;

        let range = if start_str.trim().is_empty() {
            let suffix: u64 = end_str.trim().parse().ok()?;
            if suffix == 0 {
                return None;
            }
            let start = total_size.saturating_sub(suffix);
            (start, total_size - 1)
        } else {
            let start: u64 = start_str.trim().parse().ok()?;
            if start >= total_size {
                return None;
            }
            let end = if end_str.trim().is_empty() {
                total_size - 1
            } else {
                let parsed_end: u64 = end_str.trim().parse().ok()?;
                if parsed_end < start {
                    return None;
                }
                parsed_end.min(total_size - 1)
            };
            (start, end)
        };
        ranges.push(range);
        if ranges.len() > MAX_MULTI_RANGES {
            return None;
        }
    }

    if ranges.is_empty() {
        None
    } else {
        Some(ranges)
    }
}
