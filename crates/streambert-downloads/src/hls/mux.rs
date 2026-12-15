use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::fs;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;

use super::check_signal_nonblocking;
use crate::error::{DownloadError, Result};
use crate::http_dl::ControlSignal;

const HLS_FFMPEG_PROTOCOL_WHITELIST: &str = "file,pipe";
const HLS_FFMPEG_FORMAT_WHITELIST: &str =
    "mov,mp4,m4a,3gp,3g2,mj2,mpegts,aac,ac3,eac3,mp3,flac,ogg,matroska,webm";
const HLS_MUX_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_MUX_STDERR_BYTES: usize = 16 * 1024;

/// Returns the temporary audio `.audio.part` path paired with a final destination file.
pub(crate) fn hls_audio_part_path(output_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.audio.part", output_path.display()))
}

/// Returns the temporary muxed `.mux.part` path paired with a final destination file.
pub(crate) fn hls_mux_part_path(output_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.mux.part", output_path.display()))
}

pub(super) enum MuxOutcome {
    Completed(u64),
    Signal(ControlSignal),
}

pub(super) trait HlsMuxer {
    async fn mux(
        &self,
        video_path: &Path,
        audio_path: &Path,
        mux_output_path: &Path,
        final_output_path: &Path,
        signal_rx: &mut watch::Receiver<ControlSignal>,
    ) -> Result<MuxOutcome>;
}

pub(super) struct FfmpegMuxer {
    pub(super) bin: PathBuf,
}

impl HlsMuxer for FfmpegMuxer {
    async fn mux(
        &self,
        video_path: &Path,
        audio_path: &Path,
        mux_output_path: &Path,
        final_output_path: &Path,
        signal_rx: &mut watch::Receiver<ControlSignal>,
    ) -> Result<MuxOutcome> {
        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            return Ok(MuxOutcome::Signal(sig));
        }

        let args = build_hls_mux_args(video_path, audio_path, mux_output_path, final_output_path)?;
        let mut cmd = Command::new(&self.bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        configure_hidden_window(&mut cmd);

        let mut child = cmd.spawn().map_err(|err| {
            DownloadError::Io(std::io::Error::new(
                err.kind(),
                format!("failed to spawn FFmpeg for HLS muxing: {err}"),
            ))
        })?;

        let stderr_task = child.stderr.take().map(|mut stderr| {
            tokio::spawn(async move {
                let mut captured = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    match stderr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if captured.len() < MAX_MUX_STDERR_BYTES {
                                let remaining = MAX_MUX_STDERR_BYTES - captured.len();
                                captured.extend_from_slice(&buf[..n.min(remaining)]);
                            }
                        }
                    }
                }
                String::from_utf8_lossy(&captured).trim().to_owned()
            })
        });

        let timeout = tokio::time::sleep(HLS_MUX_TIMEOUT);
        tokio::pin!(timeout);
        let mut signal_open = true;

        let status = loop {
            tokio::select! {
                biased;
                res = signal_rx.changed(), if signal_open => {
                    if res.is_err() {
                        signal_open = false;
                    }
                    if let Some(sig) = check_signal_nonblocking(signal_rx) {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        if let Some(task) = stderr_task {
                            task.abort();
                        }
                        let _ = fs::remove_file(mux_output_path).await;
                        return Ok(MuxOutcome::Signal(sig));
                    }
                }
                _ = &mut timeout => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    if let Some(task) = stderr_task {
                        task.abort();
                    }
                    let _ = fs::remove_file(mux_output_path).await;
                    return Err(DownloadError::Io(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "FFmpeg HLS audio/video muxing timed out",
                    )));
                }
                wait_res = child.wait() => {
                    match wait_res {
                        Ok(status) => break status,
                        Err(err) => {
                            if let Some(task) = stderr_task {
                                task.abort();
                            }
                            let _ = fs::remove_file(mux_output_path).await;
                            return Err(DownloadError::Io(err));
                        }
                    }
                }
            }
        };

        let stderr_summary = match stderr_task {
            Some(task) => task.await.unwrap_or_default(),
            None => String::new(),
        };

        if !status.success() {
            let _ = fs::remove_file(mux_output_path).await;
            tracing::warn!(
                target: "streambert_downloads::hls",
                status = %status,
                stderr = %stderr_summary,
                "FFmpeg failed to mux demuxed HLS video and audio"
            );
            let detail = if stderr_summary.is_empty() {
                format!("FFmpeg failed to mux demuxed HLS video and audio (exit {status})")
            } else {
                format!(
                    "FFmpeg failed to mux demuxed HLS video and audio (exit {status}): {stderr_summary}"
                )
            };
            return Err(DownloadError::Io(std::io::Error::other(detail)));
        }

        let len = match fs::metadata(mux_output_path).await {
            Ok(meta) if meta.len() > 0 => meta.len(),
            Ok(_) => {
                let _ = fs::remove_file(mux_output_path).await;
                return Err(DownloadError::Io(std::io::Error::other(
                    "FFmpeg produced an empty muxed output file",
                )));
            }
            Err(err) => {
                let _ = fs::remove_file(mux_output_path).await;
                return Err(DownloadError::Io(err));
            }
        };

        Ok(MuxOutcome::Completed(len))
    }
}

pub(super) fn validate_local_ffmpeg_path(path: &Path) -> Result<String> {
    let raw = path
        .to_str()
        .ok_or_else(|| DownloadError::InvalidInput("FFmpeg path must be valid UTF-8".to_owned()))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(DownloadError::InvalidInput(
            "FFmpeg path must be non-empty without control characters".to_owned(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(DownloadError::InvalidInput(
            "FFmpeg path cannot start with '-'".to_owned(),
        ));
    }
    if trimmed.contains("://") {
        return Err(DownloadError::InvalidInput(
            "FFmpeg mux input/output cannot use URL schemes".to_owned(),
        ));
    }
    if let Some(colon_idx) = trimmed.find(':') {
        let prefix = &trimmed[..colon_idx];
        let has_sep_before = prefix.contains('/') || prefix.contains('\\');
        let is_win_drive = prefix.len() == 1 && prefix.chars().all(|c| c.is_ascii_alphabetic());
        if !has_sep_before && !is_win_drive {
            return Err(DownloadError::InvalidInput(format!(
                "Disallowed FFmpeg protocol prefix: {prefix}:"
            )));
        }
    }
    Ok(trimmed.to_owned())
}

pub(super) fn mux_output_format_args(final_output_path: &Path) -> &'static [&'static str] {
    let ext = final_output_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("mp4" | "m4v" | "mov") => &["-f", "mp4", "-movflags", "+faststart"],
        Some("mkv") => &["-f", "matroska"],
        Some("ts" | "m2ts") => &["-f", "mpegts"],
        Some("webm") => &["-f", "webm"],
        _ => &["-f", "mp4", "-movflags", "+faststart"],
    }
}

pub(super) fn build_hls_mux_args(
    video_path: &Path,
    audio_path: &Path,
    mux_output_path: &Path,
    final_output_path: &Path,
) -> Result<Vec<String>> {
    let video_str = validate_local_ffmpeg_path(video_path)?;
    let audio_str = validate_local_ffmpeg_path(audio_path)?;
    let mux_output_str = validate_local_ffmpeg_path(mux_output_path)?;

    let mut args = vec![
        "-nostdin".to_owned(),
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-y".to_owned(),
        "-protocol_whitelist".to_owned(),
        HLS_FFMPEG_PROTOCOL_WHITELIST.to_owned(),
        "-format_whitelist".to_owned(),
        HLS_FFMPEG_FORMAT_WHITELIST.to_owned(),
        "-i".to_owned(),
        video_str,
        "-protocol_whitelist".to_owned(),
        HLS_FFMPEG_PROTOCOL_WHITELIST.to_owned(),
        "-format_whitelist".to_owned(),
        HLS_FFMPEG_FORMAT_WHITELIST.to_owned(),
        "-i".to_owned(),
        audio_str,
        "-map".to_owned(),
        "0:v:0".to_owned(),
        "-map".to_owned(),
        "1:a:0".to_owned(),
        "-c".to_owned(),
        "copy".to_owned(),
        "-sn".to_owned(),
        "-dn".to_owned(),
    ];
    for flag in mux_output_format_args(final_output_path) {
        args.push((*flag).to_owned());
    }
    args.push(mux_output_str);
    Ok(args)
}

fn configure_hidden_window(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = cmd;
}
