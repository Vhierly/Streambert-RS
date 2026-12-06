use std::collections::HashMap;
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use librqbit::ManagedTorrent;
use serde::{Deserialize, Serialize};
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::error::{MediaError, Result};
use crate::ffmpeg::{
    filename_suggests_hevc, spawn_remux_process, spawn_subtitle_extract_process, AudioTrackInfo,
    EmbeddedSubtitleInfo,
};

const ALLOWED_MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "m4v", "avi", "ts", "m2ts", "m3u8",
];
const MAX_REQUEST_HEADER_BYTES: usize = 16 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const REMUX_CHUNK_BYTES: usize = 16 * 1024;

/// Registered local video asset served on `127.0.0.1` via opaque token.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegisteredMedia {
    pub token: String,
    pub url: String,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub remux_url: Option<String>,
    #[serde(default)]
    pub duration_secs: f64,
    #[serde(default)]
    pub needs_audio_remux: bool,
    #[serde(default)]
    pub needs_video_transcode: bool,
    #[serde(default)]
    pub audio_tracks: Vec<AudioTrackInfo>,
    #[serde(default)]
    pub embedded_subs: Vec<EmbeddedSubtitleInfo>,
}

/// Registered in-memory WebVTT track served on `127.0.0.1` via opaque token.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegisteredSubtitle {
    pub token: String,
    pub url: String,
}

#[derive(Clone)]
struct RegisteredTorrentStream {
    handle: Arc<ManagedTorrent>,
    file_id: usize,
    file_name: String,
    mime_type: String,
    size_bytes: u64,
}

#[derive(Default)]
struct ServerRegistry {
    port: RwLock<u16>,
    media_files: RwLock<HashMap<String, PathBuf>>,
    subtitles: RwLock<HashMap<String, String>>,
    torrent_streams: RwLock<HashMap<String, RegisteredTorrentStream>>,
    video_codecs: RwLock<HashMap<String, String>>,
    ffmpeg_bin: RwLock<Option<PathBuf>>,
}

/// Ephemeral loopback HTTP/1.1 Range (`206 Partial Content`) server for local media and WebVTT.
pub struct LocalMediaServer {
    addr: SocketAddr,
    registry: Arc<ServerRegistry>,
    task: JoinHandle<()>,
}

impl Drop for LocalMediaServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LocalMediaServer {
    /// Starts the local media server bound to an ephemeral `127.0.0.1:0` port.
    pub async fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let registry = Arc::new(ServerRegistry::default());
        *registry.port.write().unwrap_or_else(|e| e.into_inner()) = addr.port();
        let task_registry = Arc::clone(&registry);

        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _peer)) = listener.accept().await else {
                    break;
                };
                let conn_registry = Arc::clone(&task_registry);
                tokio::spawn(async move {
                    let _ = handle_connection(stream, conn_registry).await;
                });
            }
        });

        Ok(Self {
            addr,
            registry,
            task,
        })
    }

    /// Returns the base origin URL (`http://127.0.0.1:<port>`).
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    /// Configures the host FFmpeg executable path used for live AAC audio remuxing.
    pub fn set_ffmpeg_bin(&self, path: PathBuf) {
        *self
            .registry
            .ffmpeg_bin
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(path);
    }

    /// Returns the currently configured host FFmpeg executable path, if any.
    pub fn ffmpeg_bin(&self) -> Option<PathBuf> {
        self.registry
            .ffmpeg_bin
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Resolves the loopback raw stream URL for a registered media or torrent token.
    pub fn resolve_token_loopback_url(&self, token: &str) -> Option<String> {
        resolve_source_url_for_token(&self.registry, token)
    }

    /// Stores the probed video codec for a registered stream token.
    pub fn set_token_video_codec(&self, token: &str, codec: &str) {
        if codec.trim().is_empty() {
            return;
        }
        self.registry
            .video_codecs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.to_owned(), codec.to_ascii_lowercase());
    }

    /// Validates an existing local media file and issues a token URL (`/media/{token}`).
    pub fn register_media_file(&self, path: &Path) -> Result<RegisteredMedia> {
        if !path.is_file() {
            return Err(MediaError::NotFound(format!(
                "local media file not found: {}",
                path.display()
            )));
        }
        let mime_type = mime_for_media_path(path)?;
        let metadata = std::fs::metadata(path)?;
        let size_bytes = metadata.len();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("media")
            .to_owned();
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let token = Uuid::new_v4().simple().to_string();

        self.registry
            .media_files
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.clone(), canonical);

        let url = format!("{}/media/{token}", self.base_url());
        let remux_url = Some(format!("{}/remux/{token}", self.base_url()));
        Ok(RegisteredMedia {
            token,
            url,
            file_name,
            mime_type: mime_type.to_owned(),
            size_bytes,
            remux_url,
            duration_secs: 0.0,
            needs_audio_remux: false,
            needs_video_transcode: false,
            audio_tracks: Vec::new(),
            embedded_subs: Vec::new(),
        })
    }

    /// Registers a converted WebVTT payload and returns a token URL (`/subtitles/{token}.vtt`).
    pub fn register_subtitle_content(&self, vtt: String) -> RegisteredSubtitle {
        let token = Uuid::new_v4().simple().to_string();
        self.registry
            .subtitles
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.clone(), vtt);
        RegisteredSubtitle {
            url: format!("{}/subtitles/{token}.vtt", self.base_url()),
            token,
        }
    }

    /// Registers a sequential P2P torrent file stream and returns a token URL (`/torrent/{token}`).
    pub fn register_torrent_stream(
        &self,
        handle: Arc<ManagedTorrent>,
        file_id: usize,
        file_name: String,
        mime_type: String,
        size_bytes: u64,
    ) -> RegisteredMedia {
        let token = Uuid::new_v4().simple().to_string();
        self.registry
            .torrent_streams
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                token.clone(),
                RegisteredTorrentStream {
                    handle,
                    file_id,
                    file_name: file_name.clone(),
                    mime_type: mime_type.clone(),
                    size_bytes,
                },
            );

        RegisteredMedia {
            url: format!("{}/torrent/{token}", self.base_url()),
            remux_url: Some(format!("{}/remux/{token}", self.base_url())),
            token,
            file_name,
            mime_type,
            size_bytes,
            duration_secs: 0.0,
            needs_audio_remux: false,
            needs_video_transcode: false,
            audio_tracks: Vec::new(),
            embedded_subs: Vec::new(),
        }
    }

    /// Unregisters a sequential P2P torrent file stream token.
    pub fn unregister_torrent_stream(&self, token: &str) {
        self.registry
            .torrent_streams
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
        self.registry
            .video_codecs
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
    }
}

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
        "m3u8" => "application/vnd.apple.mpegurl",
        _ => "application/octet-stream",
    })
}

async fn handle_connection(mut stream: TcpStream, registry: Arc<ServerRegistry>) -> Result<()> {
    let mut header_buf = Vec::with_capacity(1024);
    let mut temp = [0u8; 1024];

    let header_end = loop {
        let read = stream.read(&mut temp).await?;
        if read == 0 {
            return Ok(());
        }
        header_buf.extend_from_slice(&temp[..read]);
        if let Some(pos) = find_header_end(&header_buf) {
            break pos;
        }
        if header_buf.len() > MAX_REQUEST_HEADER_BYTES {
            write_simple_response(&mut stream, 431, "Request Header Fields Too Large", b"").await?;
            return Ok(());
        }
    };

    let raw_head = String::from_utf8_lossy(&header_buf[..header_end]);
    let mut lines = raw_head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = raw_target
        .split_once('?')
        .map_or((raw_target, ""), |(p, q)| (p, q));

    if method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, HEAD, OPTIONS\r\nAccess-Control-Allow-Headers: Range\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    if method != "GET" && method != "HEAD" {
        write_simple_response(
            &mut stream,
            405,
            "Method Not Allowed",
            b"Method Not Allowed",
        )
        .await?;
        return Ok(());
    }

    let mut range_header: Option<String> = None;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("range") {
                range_header = Some(val.trim().to_owned());
            }
        }
    }

    if let Some(token) = path.strip_prefix("/media/") {
        serve_media(
            &mut stream,
            &registry,
            token,
            method == "HEAD",
            range_header.as_deref(),
        )
        .await?;
        return Ok(());
    }

    if let Some(token) = path.strip_prefix("/torrent/") {
        serve_torrent(
            &mut stream,
            &registry,
            token,
            method == "HEAD",
            range_header.as_deref(),
        )
        .await?;
        return Ok(());
    }

    if let Some(token) = path.strip_prefix("/remux/") {
        serve_remux(&mut stream, &registry, token, query, method == "HEAD").await?;
        return Ok(());
    }

    if let Some(sub_path) = path.strip_prefix("/extract-sub/") {
        if let Some((token, idx_str)) = sub_path.split_once('/') {
            if let Ok(sub_idx) = idx_str.trim_end_matches(".vtt").parse::<usize>() {
                serve_extracted_subtitle(
                    &mut stream,
                    &registry,
                    token,
                    sub_idx,
                    query,
                    method == "HEAD",
                )
                .await?;
                return Ok(());
            }
        }
    }

    if let Some(sub_rest) = path.strip_prefix("/subtitles/") {
        if let Some(token) = sub_rest.strip_suffix(".vtt") {
            serve_subtitle(&mut stream, &registry, token, method == "HEAD").await?;
            return Ok(());
        }
    }

    write_simple_response(&mut stream, 404, "Not Found", b"Not Found").await?;
    Ok(())
}

async fn serve_media(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
    range_header: Option<&str>,
) -> Result<()> {
    let path_opt = registry
        .media_files
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(token)
        .cloned();

    let Some(file_path) = path_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found").await?;
        return Ok(());
    };

    let Ok(mime) = mime_for_media_path(&file_path) else {
        write_simple_response(stream, 415, "Unsupported Media Type", b"").await?;
        return Ok(());
    };

    let mut file = match File::open(&file_path).await {
        Ok(f) => f,
        Err(_) => {
            write_simple_response(stream, 404, "Not Found", b"Not Found").await?;
            return Ok(());
        }
    };
    let size = file.metadata().await?.len();

    serve_seekable_response(stream, &mut file, size, mime, head_only, range_header).await
}

async fn serve_torrent(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
    range_header: Option<&str>,
) -> Result<()> {
    let entry_opt = registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(token)
        .cloned();

    let Some(entry) = entry_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found").await?;
        return Ok(());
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
        )
        .await;
    }

    let mut file_stream = match entry.handle.stream(entry.file_id).await {
        Ok(s) => s,
        Err(_) => {
            write_simple_response(stream, 503, "Service Unavailable", b"Stream unavailable")
                .await?;
            return Ok(());
        }
    };

    serve_seekable_response(
        stream,
        &mut file_stream,
        entry.size_bytes,
        &entry.mime_type,
        false,
        range_header,
    )
    .await
}

async fn serve_seekable_response<R>(
    stream: &mut TcpStream,
    reader: &mut R,
    size: u64,
    mime: &str,
    head_only: bool,
    range_header: Option<&str>,
) -> Result<()>
where
    R: AsyncRead + AsyncSeek + Unpin,
{
    if size == 0 {
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: 0\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await?;
        return Ok(());
    }

    if let Some(raw_range) = range_header {
        let Some((start, end)) = parse_byte_range(raw_range, size) else {
            let headers = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nContent-Length: 0\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(headers.as_bytes()).await?;
            return Ok(());
        };
        let chunk_len = end - start + 1;
        let headers = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nContent-Length: {chunk_len}\r\nContent-Range: bytes {start}-{end}/{size}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await?;
        if !head_only {
            reader.seek(SeekFrom::Start(start)).await?;
            stream_file_range(stream, reader, chunk_len).await?;
        }
        return Ok(());
    }

    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(headers.as_bytes()).await?;
    if !head_only {
        stream_file_range(stream, reader, size).await?;
    }
    Ok(())
}

async fn serve_subtitle(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    head_only: bool,
) -> Result<()> {
    let vtt_opt = registry
        .subtitles
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(token)
        .cloned();
    let Some(vtt) = vtt_opt else {
        write_simple_response(stream, 404, "Not Found", b"Not Found").await?;
        return Ok(());
    };
    let body = vtt.into_bytes();
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    if !head_only {
        stream.write_all(&body).await?;
    }
    Ok(())
}

async fn serve_remux(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    query: &str,
    head_only: bool,
) -> Result<()> {
    let Some(ffmpeg_bin) = registry
        .ffmpeg_bin
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        write_simple_response(stream, 503, "Service Unavailable", b"FFmpeg not configured").await?;
        return Ok(());
    };

    let Some(source_url) = resolve_ffmpeg_input_for_token(registry, token) else {
        write_simple_response(stream, 404, "Not Found", b"Stream token not found").await?;
        return Ok(());
    };

    if head_only {
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
        stream.write_all(headers.as_bytes()).await?;
        return Ok(());
    }

    let mut start_secs = 0.0_f64;
    let mut audio_idx = 0_usize;
    let mut vtranscode = false;
    let mut hevc_hint = false;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "start" => start_secs = v.parse::<f64>().unwrap_or(0.0).max(0.0),
                "audio" => audio_idx = v.parse::<usize>().unwrap_or(0),
                "vtranscode" => vtranscode = v == "1" || v.eq_ignore_ascii_case("true"),
                "hevc" => hevc_hint = v == "1" || v.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }

    let is_hevc = hevc_hint
        || registry
            .video_codecs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(token)
            .is_some_and(|c| c == "hevc")
        || registry
            .torrent_streams
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(token)
            .is_some_and(|ts| filename_suggests_hevc(&ts.file_name))
        || registry
            .media_files
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(token)
            .is_some_and(|p| filename_suggests_hevc(&p.to_string_lossy()));

    let mut child = match spawn_remux_process(
        &ffmpeg_bin,
        &source_url,
        start_secs,
        audio_idx,
        vtranscode,
        is_hevc,
    ) {
        Ok(c) => c,
        Err(err) => {
            write_simple_response(
                stream,
                500,
                "Internal Server Error",
                err.to_string().as_bytes(),
            )
            .await?;
            return Ok(());
        }
    };

    let Some(mut stdout) = child.stdout.take() else {
        write_simple_response(stream, 500, "Internal Server Error", b"No FFmpeg stdout").await?;
        return Ok(());
    };

    let headers = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    stream.write_all(headers.as_bytes()).await?;

    let mut buf = vec![0u8; REMUX_CHUNK_BYTES];
    loop {
        let read = stdout.read(&mut buf).await?;
        if read == 0 {
            break;
        }
        let chunk_header = format!("{read:X}\r\n");
        if stream.write_all(chunk_header.as_bytes()).await.is_err()
            || stream.write_all(&buf[..read]).await.is_err()
            || stream.write_all(b"\r\n").await.is_err()
        {
            let _ = child.kill().await;
            return Ok(());
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n").await;
    let _ = child.wait().await;
    Ok(())
}

async fn serve_extracted_subtitle(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    sub_idx: usize,
    query: &str,
    head_only: bool,
) -> Result<()> {
    let Some(ffmpeg_bin) = registry
        .ffmpeg_bin
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        write_simple_response(stream, 503, "Service Unavailable", b"FFmpeg not configured").await?;
        return Ok(());
    };

    let Some(source_input) = resolve_ffmpeg_input_for_token(registry, token) else {
        write_simple_response(stream, 404, "Not Found", b"Stream token not found").await?;
        return Ok(());
    };

    if head_only {
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
        stream.write_all(headers.as_bytes()).await?;
        return Ok(());
    }

    let mut start_secs = 0.0_f64;
    for pair in query.split('&') {
        if let Some(("start", v)) = pair.split_once('=') {
            start_secs = v.parse::<f64>().unwrap_or(0.0).max(0.0);
        }
    }

    let mut child =
        match spawn_subtitle_extract_process(&ffmpeg_bin, &source_input, sub_idx, start_secs) {
            Ok(c) => c,
            Err(err) => {
                write_simple_response(
                    stream,
                    500,
                    "Internal Server Error",
                    err.to_string().as_bytes(),
                )
                .await?;
                return Ok(());
            }
        };

    let Some(mut stdout) = child.stdout.take() else {
        write_simple_response(stream, 500, "Internal Server Error", b"No FFmpeg stdout").await?;
        return Ok(());
    };

    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\nTransfer-Encoding: chunked\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    stream.write_all(headers.as_bytes()).await?;

    let mut buf = vec![0u8; 4096];
    loop {
        let read = stdout.read(&mut buf).await?;
        if read == 0 {
            break;
        }
        let chunk_header = format!("{read:X}\r\n");
        if stream.write_all(chunk_header.as_bytes()).await.is_err()
            || stream.write_all(&buf[..read]).await.is_err()
            || stream.write_all(b"\r\n").await.is_err()
        {
            let _ = child.kill().await;
            return Ok(());
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n").await;
    let _ = child.wait().await;
    Ok(())
}

fn resolve_ffmpeg_input_for_token(registry: &ServerRegistry, token: &str) -> Option<String> {
    if let Some(path) = registry
        .media_files
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(token)
    {
        return Some(path.to_string_lossy().into_owned());
    }
    resolve_source_url_for_token(registry, token)
}

fn resolve_source_url_for_token(registry: &ServerRegistry, token: &str) -> Option<String> {
    let port = *registry.port.read().unwrap_or_else(|e| e.into_inner());
    if port == 0 {
        return None;
    }
    if registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(token)
    {
        return Some(format!("http://127.0.0.1:{port}/torrent/{token}"));
    }
    if registry
        .media_files
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(token)
    {
        return Some(format!("http://127.0.0.1:{port}/media/{token}"));
    }
    None
}

async fn stream_file_range<R>(
    stream: &mut TcpStream,
    reader: &mut R,
    mut remaining: u64,
) -> Result<()>
where
    R: AsyncRead + Unpin,
{
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    while remaining > 0 {
        let to_read = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        let read = reader.read(&mut buf[..to_read]).await?;
        if read == 0 {
            break;
        }
        stream.write_all(&buf[..read]).await?;
        remaining -= read as u64;
    }
    Ok(())
}

async fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &[u8],
) -> Result<()> {
    let headers = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    Ok(())
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn parse_byte_range(header: &str, total_size: u64) -> Option<(u64, u64)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    let first_range = spec.split(',').next()?.trim();
    let (start_str, end_str) = first_range.split_once('-')?;

    if start_str.is_empty() {
        let suffix: u64 = end_str.trim().parse().ok()?;
        if suffix == 0 || total_size == 0 {
            return None;
        }
        let start = total_size.saturating_sub(suffix);
        return Some((start, total_size - 1));
    }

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

    Some((start, end))
}
