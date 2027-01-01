use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::registry::{resolve_ffmpeg_input_for_token, ServerRegistry};
use super::transport::{
    format_cors_headers, wait_for_read_half_disconnect, write_simple_response, write_stream_all,
};
use super::{
    wait_for_shutdown, FFMPEG_REMUX_IDLE_TIMEOUT, FFMPEG_STARTUP_TIMEOUT,
    FFMPEG_SUBTITLE_IDLE_TIMEOUT, MAX_STDERR_CAPTURE_BYTES, REMUX_CHUNK_BYTES,
    STREAM_WRITE_TIMEOUT,
};
use crate::error::{MediaError, Result};
use crate::ffmpeg::{
    can_copy_audio_track, container_needs_aac_adtstoasc, filename_suggests_hevc,
    invalidate_hw_h264_encoder, probe_hw_h264_encoder, spawn_remux_process_with_options,
    spawn_subtitle_extract_process_with_hint, RemuxOptions,
};

pub(super) async fn serve_remux(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    query: &str,
    head_only: bool,
    allowed_origin: Option<&str>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let Some(ffmpeg_bin) = registry
        .ffmpeg_bin
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        write_simple_response(
            stream,
            503,
            "Service Unavailable",
            b"FFmpeg not configured",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let Some(source_url) = resolve_ffmpeg_input_for_token(registry, token) else {
        write_simple_response(
            stream,
            404,
            "Not Found",
            b"Stream token not found",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let cors = format_cors_headers(allowed_origin, false);
    if head_only {
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await?;
        return Ok(());
    }

    let Ok(Ok(_ffmpeg_permit)) = tokio::time::timeout(
        Duration::from_secs(2),
        Arc::clone(&registry.ffmpeg_sem).acquire_owned(),
    )
    .await
    else {
        tracing::warn!("Timed out waiting for FFmpeg remux concurrency permit");
        write_simple_response(
            stream,
            503,
            "Service Unavailable",
            b"Too many concurrent FFmpeg remux processes",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let mut start_secs = 0.0_f64;
    let mut audio_idx = 0_usize;
    let mut vtranscode = false;
    let mut hevc_hint = false;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "start" => {
                    start_secs = v
                        .parse::<f64>()
                        .ok()
                        .filter(|s| s.is_finite() && *s >= 0.0)
                        .unwrap_or(0.0);
                }
                "audio" => audio_idx = v.parse::<usize>().unwrap_or(0),
                "vtranscode" => vtranscode = v == "1" || v.eq_ignore_ascii_case("true"),
                "hevc" => hevc_hint = v == "1" || v.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }

    let probed_codec = registry
        .video_codecs
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .get_cloned(token);
    let torrent_file_name = registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .peek_cloned(token)
        .map(|ts| ts.file_name);
    let registered_file_name = torrent_file_name.clone().or_else(|| {
        registry
            .media_files
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .peek_cloned(token)
            .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
    });
    let is_hevc = hevc_hint
        || match probed_codec.as_deref() {
            Some(codec) => codec == "hevc",
            None => registered_file_name
                .as_deref()
                .is_some_and(filename_suggests_hevc),
        };

    let is_torrent_mkv = torrent_file_name
        .as_deref()
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".mkv"));
    let prefer_sequential = is_torrent_mkv && !(start_secs.is_finite() && start_secs > 0.5);

    let copy_audio = registry
        .audio_tracks
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .peek_cloned(token)
        .and_then(|tracks| tracks.into_iter().find(|tr| tr.audio_idx == audio_idx))
        .is_some_and(|tr| can_copy_audio_track(&tr));
    let needs_aac_adtstoasc = copy_audio
        && registered_file_name
            .as_deref()
            .is_some_and(container_needs_aac_adtstoasc);
    let hw_encoder = if vtranscode {
        probe_hw_h264_encoder(&ffmpeg_bin).await
    } else {
        None
    };

    let child = match spawn_remux_process_with_options(
        &ffmpeg_bin,
        &source_url,
        start_secs,
        audio_idx,
        vtranscode,
        is_hevc,
        prefer_sequential,
        RemuxOptions {
            copy_audio,
            needs_aac_adtstoasc,
            hw_encoder,
        },
    ) {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to start FFmpeg remux response");
            write_simple_response(
                stream,
                500,
                "Internal Server Error",
                err.to_string().as_bytes(),
                allowed_origin,
            )
            .await?;
            return Ok(());
        }
    };

    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    match wait_for_ffmpeg_first_chunk(
        stream,
        child,
        REMUX_CHUNK_BYTES,
        allowed_origin,
        shutdown_rx,
    )
    .await?
    {
        FfmpegStartup::Ready(ready) => {
            stream_ready_ffmpeg_response(
                stream,
                *ready,
                &headers,
                FFMPEG_REMUX_IDLE_TIMEOUT,
                shutdown_rx,
            )
            .await
        }
        FfmpegStartup::Handled => Ok(()),
        FfmpegStartup::ExitedWithoutOutput {
            exit_code,
            stderr_msg,
        } => {
            if let Some(failed_hw) = hw_encoder {
                tracing::warn!(
                    encoder = failed_hw.as_str(),
                    exit_code = ?exit_code,
                    stderr = %stderr_msg,
                    "Hardware H.264 encoder exited before producing initial output; demoting cache and retrying with libx264"
                );
                invalidate_hw_h264_encoder(&ffmpeg_bin, failed_hw);
                let retry_child = match spawn_remux_process_with_options(
                    &ffmpeg_bin,
                    &source_url,
                    start_secs,
                    audio_idx,
                    vtranscode,
                    is_hevc,
                    prefer_sequential,
                    RemuxOptions {
                        copy_audio,
                        needs_aac_adtstoasc,
                        hw_encoder: None,
                    },
                ) {
                    Ok(c) => c,
                    Err(err) => {
                        tracing::warn!(error = %err, "Failed to start libx264 fallback FFmpeg remux response");
                        write_simple_response(
                            stream,
                            500,
                            "Internal Server Error",
                            err.to_string().as_bytes(),
                            allowed_origin,
                        )
                        .await?;
                        return Ok(());
                    }
                };
                return stream_ffmpeg_chunked_response(
                    stream,
                    retry_child,
                    &headers,
                    REMUX_CHUNK_BYTES,
                    FFMPEG_REMUX_IDLE_TIMEOUT,
                    allowed_origin,
                    shutdown_rx,
                )
                .await;
            }
            write_ffmpeg_empty_startup_error(stream, exit_code, &stderr_msg, allowed_origin).await
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_extracted_subtitle(
    stream: &mut TcpStream,
    registry: &ServerRegistry,
    token: &str,
    sub_idx: usize,
    query: &str,
    head_only: bool,
    allowed_origin: Option<&str>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let Some(ffmpeg_bin) = registry
        .ffmpeg_bin
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        write_simple_response(
            stream,
            503,
            "Service Unavailable",
            b"FFmpeg not configured",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let Some(source_input) = resolve_ffmpeg_input_for_token(registry, token) else {
        write_simple_response(
            stream,
            404,
            "Not Found",
            b"Stream token not found",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let cors = format_cors_headers(allowed_origin, false);
    if head_only {
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await?;
        return Ok(());
    }

    let Ok(Ok(_ffmpeg_permit)) = tokio::time::timeout(
        Duration::from_secs(2),
        Arc::clone(&registry.ffmpeg_sem).acquire_owned(),
    )
    .await
    else {
        tracing::warn!(
            sub_idx = sub_idx,
            "Timed out waiting for FFmpeg subtitle extraction concurrency permit"
        );
        write_simple_response(
            stream,
            503,
            "Service Unavailable",
            b"Too many concurrent FFmpeg processes",
            allowed_origin,
        )
        .await?;
        return Ok(());
    };

    let mut start_secs = 0.0_f64;
    for pair in query.split('&') {
        if let Some(("start", v)) = pair.split_once('=') {
            start_secs = v
                .parse::<f64>()
                .ok()
                .filter(|s| s.is_finite() && *s >= 0.0)
                .unwrap_or(0.0);
        }
    }

    let is_torrent_mkv = registry
        .torrent_streams
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .peek_cloned(token)
        .is_some_and(|ts| ts.file_name.to_ascii_lowercase().ends_with(".mkv"));
    let prefer_sequential = is_torrent_mkv && !(start_secs.is_finite() && start_secs > 0.5);

    let child = match spawn_subtitle_extract_process_with_hint(
        &ffmpeg_bin,
        &source_input,
        sub_idx,
        start_secs,
        prefer_sequential,
    ) {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(
                sub_idx = sub_idx,
                error = %err,
                "Failed to start FFmpeg subtitle extraction response"
            );
            write_simple_response(
                stream,
                500,
                "Internal Server Error",
                err.to_string().as_bytes(),
                allowed_origin,
            )
            .await?;
            return Ok(());
        }
    };

    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/vtt; charset=utf-8\r\nTransfer-Encoding: chunked\r\n{cors}Cache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    stream_ffmpeg_chunked_response(
        stream,
        child,
        &headers,
        4096,
        FFMPEG_SUBTITLE_IDLE_TIMEOUT,
        allowed_origin,
        shutdown_rx,
    )
    .await
}

const FFMPEG_EXIT_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
const FFMPEG_KILL_REAP_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) async fn wait_for_ffmpeg_exit(
    child: &mut tokio::process::Child,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => Some(status),
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "Failed waiting for FFmpeg child exit");
            None
        }
        Err(_) => {
            tracing::warn!(
                timeout_ms = timeout.as_millis(),
                "FFmpeg child did not exit within timeout; killing and reaping"
            );
            let _ = child.start_kill();
            match tokio::time::timeout(FFMPEG_KILL_REAP_TIMEOUT, child.wait()).await {
                Ok(Ok(status)) => Some(status),
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "Failed reaping killed FFmpeg child");
                    None
                }
                Err(_) => {
                    tracing::warn!("Timed out reaping killed FFmpeg child");
                    None
                }
            }
        }
    }
}

pub(super) async fn terminate_ffmpeg_child(
    child: &mut tokio::process::Child,
    stderr_handle: Option<JoinHandle<String>>,
) {
    let _ = child.kill().await;
    if let Some(h) = stderr_handle {
        let abort = h.abort_handle();
        if tokio::time::timeout(Duration::from_millis(250), h)
            .await
            .is_err()
        {
            abort.abort();
        }
    }
}

pub(super) async fn wait_for_client_disconnect(stream: &TcpStream) {
    loop {
        match stream.ready(Interest::READABLE).await {
            // `peek` keeps returning buffered bytes while a FIN may already sit
            // behind them; Tokio's readiness keeps the read-closed bit separate
            // so FIN/RST is visible without consuming pipelined keep-alive bytes.
            Ok(ready) if ready.is_read_closed() => return,
            Ok(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            Err(_) => return,
        }
    }
}

struct ReadyFfmpegStream {
    child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    stderr_handle: Option<JoinHandle<String>>,
    first_buf: Vec<u8>,
    first_len: usize,
}

enum FfmpegStartup {
    Ready(Box<ReadyFfmpegStream>),
    ExitedWithoutOutput {
        exit_code: Option<i32>,
        stderr_msg: String,
    },
    Handled,
}

async fn collect_stderr(stderr_handle: Option<JoinHandle<String>>) -> String {
    let Some(h) = stderr_handle else {
        return String::new();
    };
    let abort = h.abort_handle();
    match tokio::time::timeout(Duration::from_millis(250), h).await {
        Ok(Ok(msg)) => msg,
        Ok(Err(_)) => String::new(),
        Err(_) => {
            abort.abort();
            String::new()
        }
    }
}

async fn write_ffmpeg_empty_startup_error(
    stream: &mut TcpStream,
    exit_code: Option<i32>,
    stderr_msg: &str,
    allowed_origin: Option<&str>,
) -> Result<()> {
    tracing::error!(
        exit_code = ?exit_code,
        stderr = %stderr_msg,
        "FFmpeg exited without producing initial output"
    );
    let msg = if stderr_msg.is_empty() {
        "FFmpeg exited without producing output".to_owned()
    } else {
        format!("FFmpeg failed: {stderr_msg}")
    };
    write_simple_response(
        stream,
        500,
        "Internal Server Error",
        msg.as_bytes(),
        allowed_origin,
    )
    .await
}

async fn wait_for_ffmpeg_first_chunk(
    stream: &mut TcpStream,
    mut child: tokio::process::Child,
    chunk_size: usize,
    allowed_origin: Option<&str>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<FfmpegStartup> {
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        write_simple_response(
            stream,
            500,
            "Internal Server Error",
            b"No FFmpeg stdout",
            allowed_origin,
        )
        .await?;
        return Ok(FfmpegStartup::Handled);
    };

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move {
            let mut captured = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                match stderr.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let remaining = MAX_STDERR_CAPTURE_BYTES.saturating_sub(captured.len());
                        if remaining > 0 {
                            captured.extend_from_slice(&tmp[..n.min(remaining)]);
                        }
                    }
                }
            }
            String::from_utf8_lossy(&captured).trim().to_owned()
        })
    });

    let mut first_buf = vec![0u8; chunk_size];
    let first_read = tokio::select! {
        _ = wait_for_shutdown(shutdown_rx) => {
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            write_simple_response(stream, 503, "Service Unavailable", b"Server shutting down", allowed_origin).await?;
            return Ok(FfmpegStartup::Handled);
        }
        _ = wait_for_client_disconnect(stream) => {
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            return Ok(FfmpegStartup::Handled);
        }
        res = tokio::time::timeout(FFMPEG_STARTUP_TIMEOUT, stdout.read(&mut first_buf)) => res,
    };

    match first_read {
        Ok(Ok(n)) if n > 0 => Ok(FfmpegStartup::Ready(Box::new(ReadyFfmpegStream {
            child,
            stdout,
            stderr_handle,
            first_buf,
            first_len: n,
        }))),
        Ok(Ok(_)) => {
            let status = wait_for_ffmpeg_exit(&mut child, FFMPEG_EXIT_WAIT_TIMEOUT).await;
            let stderr_msg = collect_stderr(stderr_handle).await;
            Ok(FfmpegStartup::ExitedWithoutOutput {
                exit_code: status.and_then(|s| s.code()),
                stderr_msg,
            })
        }
        Ok(Err(err)) => {
            tracing::error!(error = %err, "FFmpeg stdout read failed during startup");
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            write_simple_response(
                stream,
                500,
                "Internal Server Error",
                err.to_string().as_bytes(),
                allowed_origin,
            )
            .await?;
            Ok(FfmpegStartup::Handled)
        }
        Err(_) => {
            tracing::warn!("FFmpeg timed out waiting for initial output");
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            write_simple_response(
                stream,
                504,
                "Gateway Timeout",
                b"FFmpeg timed out waiting for initial output",
                allowed_origin,
            )
            .await?;
            Ok(FfmpegStartup::Handled)
        }
    }
}

async fn stream_ready_ffmpeg_response(
    stream: &mut TcpStream,
    ready: ReadyFfmpegStream,
    ok_headers: &str,
    idle_timeout: Duration,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let ReadyFfmpegStream {
        mut child,
        mut stdout,
        stderr_handle,
        first_buf,
        first_len,
    } = ready;

    let header_write = tokio::select! {
        _ = wait_for_shutdown(shutdown_rx) => Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "media server shutting down",
        )),
        res = tokio::time::timeout(STREAM_WRITE_TIMEOUT, stream.write_all(ok_headers.as_bytes())) => {
            res.unwrap_or_else(|_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "response header write timed out",
                ))
            })
        }
    };
    if header_write.is_err()
        || write_chunk(stream, &first_buf[..first_len], shutdown_rx)
            .await
            .is_err()
    {
        terminate_ffmpeg_child(&mut child, stderr_handle).await;
        return Ok(());
    }

    let mut buf = first_buf;
    loop {
        let read_res = tokio::select! {
            _ = wait_for_shutdown(shutdown_rx) => {
                terminate_ffmpeg_child(&mut child, stderr_handle).await;
                return Ok(());
            }
            _ = wait_for_client_disconnect(stream) => {
                terminate_ffmpeg_child(&mut child, stderr_handle).await;
                return Ok(());
            }
            res = tokio::time::timeout(idle_timeout, stdout.read(&mut buf)) => res,
        };
        let read = match read_res {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "FFmpeg stdout read failed mid-stream");
                terminate_ffmpeg_child(&mut child, stderr_handle).await;
                return Ok(());
            }
            Err(_) => {
                tracing::warn!("FFmpeg stdout read timed out mid-stream");
                terminate_ffmpeg_child(&mut child, stderr_handle).await;
                return Ok(());
            }
        };
        if write_chunk(stream, &buf[..read], shutdown_rx)
            .await
            .is_err()
        {
            terminate_ffmpeg_child(&mut child, stderr_handle).await;
            return Ok(());
        }
    }

    let _ = write_stream_all(stream, b"0\r\n\r\n", shutdown_rx).await;
    let exit_status = wait_for_ffmpeg_exit(&mut child, FFMPEG_EXIT_WAIT_TIMEOUT).await;
    let stderr_msg = collect_stderr(stderr_handle).await;
    if let Some(status) = exit_status {
        if !status.success() {
            tracing::warn!(
                exit_code = ?status.code(),
                stderr = %stderr_msg,
                "FFmpeg exited with non-zero status"
            );
        }
    }
    Ok(())
}

pub(super) async fn stream_ffmpeg_chunked_response(
    stream: &mut TcpStream,
    child: tokio::process::Child,
    ok_headers: &str,
    chunk_size: usize,
    idle_timeout: Duration,
    allowed_origin: Option<&str>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    match wait_for_ffmpeg_first_chunk(stream, child, chunk_size, allowed_origin, shutdown_rx)
        .await?
    {
        FfmpegStartup::Ready(ready) => {
            stream_ready_ffmpeg_response(stream, *ready, ok_headers, idle_timeout, shutdown_rx)
                .await
        }
        FfmpegStartup::ExitedWithoutOutput {
            exit_code,
            stderr_msg,
        } => write_ffmpeg_empty_startup_error(stream, exit_code, &stderr_msg, allowed_origin).await,
        FfmpegStartup::Handled => Ok(()),
    }
}

pub(super) async fn write_chunk(
    stream: &mut TcpStream,
    data: &[u8],
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    let chunk_header = format!("{:X}\r\n", data.len());
    let (mut read_half, mut write_half) = stream.split();
    let write_fut = async {
        write_half.write_all(chunk_header.as_bytes()).await?;
        write_half.write_all(data).await?;
        write_half.write_all(b"\r\n").await?;
        Ok::<(), std::io::Error>(())
    };
    tokio::select! {
        biased;
        _ = wait_for_shutdown(shutdown_rx) => {
            Err(MediaError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "media server shutting down",
            )))
        }
        _ = wait_for_read_half_disconnect(&mut read_half) => {
            Err(MediaError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "client disconnected",
            )))
        }
        res = write_fut => {
            res?;
            Ok(())
        }
    }
}
