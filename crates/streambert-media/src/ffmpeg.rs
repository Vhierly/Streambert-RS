use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use uuid::Uuid;

use crate::error::{MediaError, Result};

/// Verified standalone Windows x64 FFmpeg binary release URL.
pub const FFMPEG_STATIC_WIN64_URL: &str =
    "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-win32-x64";

/// Verified SHA-256 hex digest of `ffmpeg-win32-x64` from `eugeneware/ffmpeg-static` tag `b6.1.1`.
pub const FFMPEG_STATIC_WIN64_SHA256: &str =
    "04e1307997530f9cf2fe35cba2ca7e8875ca91da02f89d6c7243df819c94ad00";

const FFMPEG_LOCAL_PROTOCOL_WHITELIST: &str = "file,pipe";
const FFMPEG_LOOPBACK_PROTOCOL_WHITELIST: &str = "http,tcp,pipe";
const FFMPEG_FORMAT_WHITELIST: &str =
    "matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,avi,mpegts,ogg,flv,asf,mpeg";
const BROWSER_SAFE_AUDIO: &[&str] = &["aac", "mp3", "vorbis", "opus"];
const ATTACHED_IMAGE_CODECS: &[&str] = &["mjpeg", "png", "webp", "bmp", "gif", "tiff"];
const TEXT_SUB_CODECS: &[&str] = &["subrip", "srt", "ass", "ssa", "webvtt", "mov_text"];
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const SUB_EXTRACT_TIMEOUT: Duration = Duration::from_secs(60);
const HW_ENCODER_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HW_PROBE_STDERR_BYTES: u64 = 8 * 1024;
const VAAPI_RENDER_DEVICE: &str = "/dev/dri/renderD128";
const MAX_HTTP_ERROR_BYTES: usize = 16 * 1024;
const MAX_FFMPEG_BINARY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PROBE_STDERR_BYTES: u64 = 64 * 1024;
const MAX_SUBTITLE_STDERR_BYTES: u64 = 16 * 1024;
const MAX_SUBTITLE_BYTES: usize = 8 * 1024 * 1024;

static FFMPEG_DOWNLOAD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static HW_H264_ENCODER_CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<HwH264Encoder>>>> =
    OnceLock::new();

/// Supported platform hardware H.264 encoders for FFmpeg video transcoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwH264Encoder {
    Nvenc,
    Qsv,
    Amf,
    VideoToolbox,
    Vaapi,
}

impl HwH264Encoder {
    /// Returns the FFmpeg encoder name for `-c:v`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nvenc => "h264_nvenc",
            Self::Qsv => "h264_qsv",
            Self::Amf => "h264_amf",
            Self::VideoToolbox => "h264_videotoolbox",
            Self::Vaapi => "h264_vaapi",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "h264_nvenc" => Some(Self::Nvenc),
            "h264_qsv" => Some(Self::Qsv),
            "h264_amf" => Some(Self::Amf),
            "h264_videotoolbox" => Some(Self::VideoToolbox),
            "h264_vaapi" => Some(Self::Vaapi),
            _ => None,
        }
    }
}

/// Optional remux audio-copy and hardware video encoder overrides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemuxOptions {
    pub copy_audio: bool,
    pub needs_aac_adtstoasc: bool,
    pub hw_encoder: Option<HwH264Encoder>,
}

/// Detected audio track metadata from FFmpeg stream probing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioTrackInfo {
    pub audio_idx: usize,
    pub lang: String,
    pub codec: String,
    pub channels: String,
    pub label: String,
    pub needs_remux: bool,
}

/// Detected embedded text subtitle track inside MKV/MP4 media.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmbeddedSubtitleInfo {
    pub sub_idx: usize,
    pub lang: String,
    pub codec: String,
    pub label: String,
}

/// Aggregated media stream probe summary used to decide AAC audio remuxing.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MediaProbeResult {
    pub duration_secs: f64,
    pub video_codec: String,
    pub needs_audio_remux: bool,
    pub needs_video_transcode: bool,
    pub audio_tracks: Vec<AudioTrackInfo>,
    pub embedded_subs: Vec<EmbeddedSubtitleInfo>,
}

/// Availability status of the local FFmpeg engine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FfmpegStatus {
    pub available: bool,
    pub executable_path: Option<String>,
}

/// Searches app data `bin/`, `PATH`, and common install folders for FFmpeg.
pub fn resolve_ffmpeg_path(app_data_dir: &Path) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH");
    let fallbacks = fallback_ffmpeg_paths();
    resolve_ffmpeg_path_with(app_data_dir, path_var.as_deref(), &fallbacks)
}

fn ffmpeg_exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn resolve_ffmpeg_path_with(
    app_data_dir: &Path,
    path_var: Option<&std::ffi::OsStr>,
    fallbacks: &[PathBuf],
) -> Option<PathBuf> {
    let exe_name = ffmpeg_exe_name();

    let managed = app_data_dir.join("bin").join(exe_name);
    if is_executable_file(&managed) {
        return Some(managed);
    }

    if let Some(raw_path) = path_var {
        for dir in std::env::split_paths(raw_path) {
            let candidate = dir.join(exe_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    fallbacks
        .iter()
        .find(|candidate| is_executable_file(candidate))
        .cloned()
}

/// Returns existing FFmpeg binary path or downloads the standalone static binary on Windows.
pub async fn ensure_ffmpeg(http: &reqwest::Client, app_data_dir: &Path) -> Result<PathBuf> {
    if let Some(existing) = resolve_ffmpeg_path(app_data_dir) {
        return Ok(existing);
    }

    if !cfg!(target_os = "windows") {
        return Err(MediaError::Process(
            "FFmpeg executable was not found on PATH or app storage".to_owned(),
        ));
    }

    ensure_ffmpeg_from_url(
        http,
        app_data_dir,
        FFMPEG_STATIC_WIN64_URL,
        FFMPEG_STATIC_WIN64_SHA256,
    )
    .await
}

/// Downloads an FFmpeg binary to `app_data_dir/bin/`, verifying `Content-Length` and SHA-256.
pub async fn ensure_ffmpeg_from_url(
    http: &reqwest::Client,
    app_data_dir: &Path,
    download_url: &str,
    expected_sha256: &str,
) -> Result<PathBuf> {
    ensure_ffmpeg_from_url_with_limit(
        http,
        app_data_dir,
        download_url,
        expected_sha256,
        MAX_FFMPEG_BINARY_BYTES,
    )
    .await
}

async fn ensure_ffmpeg_from_url_with_limit(
    http: &reqwest::Client,
    app_data_dir: &Path,
    download_url: &str,
    expected_sha256: &str,
    max_bytes: u64,
) -> Result<PathBuf> {
    let _guard = FFMPEG_DOWNLOAD_LOCK.lock().await;
    if let Some(existing) = resolve_ffmpeg_path(app_data_dir) {
        return Ok(existing);
    }

    let expected_hex = expected_sha256.trim().to_ascii_lowercase();
    if expected_hex.len() != 64 || !expected_hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(MediaError::Process(
            "Invalid expected SHA-256 digest for FFmpeg download".to_owned(),
        ));
    }

    let exe_name = if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let bin_dir = app_data_dir.join("bin");
    tokio::fs::create_dir_all(&bin_dir).await?;
    let target = bin_dir.join(exe_name);
    let temp_target = bin_dir.join(format!("{exe_name}.{}.tmp", Uuid::new_v4().simple()));

    let download_result: Result<()> = async {
        let mut response = http
            .get(download_url)
            .header(
                reqwest::header::USER_AGENT,
                concat!("Streambert-RS/", env!("CARGO_PKG_VERSION")),
            )
            .timeout(Duration::from_secs(180))
            .send()
            .await
            .map_err(|err| MediaError::Network(err.to_string()))?;

        let status = response.status().as_u16();
        if !response.status().is_success() {
            let body =
                streambert_core::url_guard::read_bounded_text(response, MAX_HTTP_ERROR_BYTES)
                    .await
                    .unwrap_or_default();
            return Err(MediaError::HttpStatus { status, body });
        }

        let expected_len = response.content_length();
        if let Some(expected) = expected_len {
            if expected > max_bytes {
                return Err(MediaError::Process(format!(
                    "FFmpeg download size ({expected} bytes) exceeds limit of {max_bytes} bytes"
                )));
            }
        }
        let mut downloaded_len: u64 = 0;
        let mut hasher = Sha256::new();
        let mut header_prefix = [0u8; 2];
        let mut prefix_len = 0usize;

        let mut file = tokio::fs::File::create(&temp_target).await?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|err| MediaError::Network(err.to_string()))?
        {
            if prefix_len < 2 {
                let take = (2 - prefix_len).min(chunk.len());
                header_prefix[prefix_len..prefix_len + take].copy_from_slice(&chunk[..take]);
                prefix_len += take;
            }
            downloaded_len = downloaded_len
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| MediaError::Process("FFmpeg download size overflow".to_owned()))?;
            if downloaded_len > max_bytes {
                drop(file);
                return Err(MediaError::Process(format!(
                    "FFmpeg download exceeded limit of {max_bytes} bytes"
                )));
            }
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        drop(file);

        if downloaded_len == 0 {
            return Err(MediaError::Process(
                "Downloaded FFmpeg binary was empty".to_owned(),
            ));
        }
        if let Some(expected) = expected_len {
            if downloaded_len != expected {
                return Err(MediaError::Network(format!(
                    "FFmpeg download truncated: expected {expected} bytes, received {downloaded_len}"
                )));
            }
        }
        if cfg!(target_os = "windows") && (prefix_len < 2 || &header_prefix != b"MZ") {
            return Err(MediaError::Process(
                "Downloaded FFmpeg binary is not a valid Windows PE executable".to_owned(),
            ));
        }

        let digest = hasher.finalize();
        let actual_hex = digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if actual_hex != expected_hex {
            return Err(MediaError::Process(format!(
                "FFmpeg SHA-256 verification failed (expected {expected_hex}, got {actual_hex})"
            )));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&temp_target, std::fs::Permissions::from_mode(0o755))
                .await?;
        }

        if target.exists() {
            let _ = tokio::fs::remove_file(&target).await;
        }
        tokio::fs::rename(&temp_target, &target).await?;
        Ok(())
    }
    .await;

    if let Err(err) = download_result {
        tracing::error!(error = %err, "FFmpeg download or verification failed");
        let _ = tokio::fs::remove_file(&temp_target).await;
        return Err(err);
    }

    Ok(target)
}

/// Returns true when the media filename uses a container HTML5 `<video>` cannot demux natively.
pub fn container_requires_remux(file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    [".mkv", ".ts", ".m2ts", ".avi"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Returns true when the release filename indicates MKV, TS/M2TS/AVI, multi-audio, or non-AAC surround codecs.
pub fn filename_suggests_audio_remux(file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    container_requires_remux(&lower)
        || [
            "multi", "dual", "ddp", "dd+", "eac3", "ac3", "dts", "truehd", "atmos", "5.1", "7.1",
            "flac",
        ]
        .iter()
        .any(|pat| lower.contains(pat))
}

/// Returns true when the release filename indicates an HEVC / H.265 video stream.
pub fn filename_suggests_hevc(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    ["h.265", "h265", "x265", "hevc"]
        .iter()
        .any(|pat| lower.contains(pat))
}

/// Builds FFmpeg probe arguments with scoped protocol and format whitelists.
pub fn build_probe_args(input_url: &str, prefer_sequential: bool) -> Result<Vec<String>> {
    let protocol_whitelist = resolve_ffmpeg_protocol_whitelist(input_url)?;
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-protocol_whitelist".to_owned(),
        protocol_whitelist.to_owned(),
        "-format_whitelist".to_owned(),
        FFMPEG_FORMAT_WHITELIST.to_owned(),
    ];
    if is_http_input(input_url) {
        if prefer_sequential {
            args.extend(["-seekable".to_owned(), "0".to_owned()]);
        } else {
            args.extend([
                "-seekable".to_owned(),
                "1".to_owned(),
                "-multiple_requests".to_owned(),
                "1".to_owned(),
            ]);
        }
    }
    args.extend([
        "-analyzeduration".to_owned(),
        "5000000".to_owned(),
        "-probesize".to_owned(),
        "5000000".to_owned(),
        "-i".to_owned(),
        input_url.to_owned(),
    ]);
    Ok(args)
}

/// Probes duration, video codec, audio tracks, and embedded text subtitles from `ffmpeg -i` stderr.
pub async fn probe_media(ffmpeg_bin: &Path, input_url: &str) -> MediaProbeResult {
    probe_media_with_hint(ffmpeg_bin, input_url, false).await
}

/// Probes stream metadata with an optional sequential-read hint for uncached P2P MKV streams.
pub async fn probe_media_with_hint(
    ffmpeg_bin: &Path,
    input_url: &str,
    prefer_sequential: bool,
) -> MediaProbeResult {
    let args = match build_probe_args(input_url, prefer_sequential) {
        Ok(args) => args,
        Err(err) => {
            tracing::warn!(error = %err, "Rejected FFmpeg probe input");
            return MediaProbeResult::default();
        }
    };
    let mut cmd = Command::new(ffmpeg_bin);
    configure_hidden_window(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!(
                ffmpeg_bin = %ffmpeg_bin.display(),
                error = %err,
                "Failed to spawn FFmpeg probe process"
            );
            return MediaProbeResult::default();
        }
    };
    let Some(stderr_pipe) = child.stderr.take() else {
        let _ = child.kill().await;
        return MediaProbeResult::default();
    };

    let mut stderr_bytes = Vec::new();
    let probe_fut = async {
        let mut limited = stderr_pipe.take(MAX_PROBE_STDERR_BYTES);
        let _ = limited.read_to_end(&mut stderr_bytes).await;
        let mut remainder = limited.into_inner();
        let _ = tokio::io::copy(&mut remainder, &mut tokio::io::sink()).await;
        let _ = child.wait().await;
    };
    if tokio::time::timeout(PROBE_TIMEOUT, probe_fut)
        .await
        .is_err()
    {
        tracing::warn!(
            prefer_sequential = prefer_sequential,
            "FFmpeg media probe timed out"
        );
        let _ = child.kill().await;
        return MediaProbeResult::default();
    }

    let stderr = String::from_utf8_lossy(&stderr_bytes);
    parse_ffmpeg_probe_output(&stderr)
}

/// Parses FFmpeg `-i` stderr output into structured duration, audio track, and subtitle lists.
pub fn parse_ffmpeg_probe_output(stderr: &str) -> MediaProbeResult {
    enum LastStream {
        Audio(usize),
        Sub(usize),
    }

    let mut result = MediaProbeResult::default();
    let mut last_stream: Option<LastStream> = None;
    let mut total_sub_streams: usize = 0;

    for line in stderr.lines() {
        let trimmed = line.trim();

        if let Some(after) = trimmed.strip_prefix("Duration:") {
            last_stream = None;
            if let Some(dur_tok) = after.trim_start().split(',').next() {
                if let Some(secs) = parse_hms_duration(dur_tok.trim()) {
                    result.duration_secs = secs;
                }
            }
            continue;
        }

        if let Some(stream_ref) = last_stream.as_ref() {
            if !trimmed.starts_with("Stream #0:") {
                if let Some((key, val)) = trimmed.split_once(':') {
                    if key.trim().eq_ignore_ascii_case("title") {
                        let stream_title = val.trim();
                        if !stream_title.is_empty() {
                            match *stream_ref {
                                LastStream::Audio(idx) => {
                                    if let Some(tr) = result.audio_tracks.get_mut(idx) {
                                        if !stream_title.eq_ignore_ascii_case(&tr.lang) {
                                            tr.label = format!(
                                                "{} • {} ({}{})",
                                                tr.lang.to_ascii_uppercase(),
                                                stream_title,
                                                tr.codec.to_ascii_uppercase(),
                                                if tr.channels != "Stereo" {
                                                    format!(" {}", tr.channels)
                                                } else {
                                                    String::new()
                                                }
                                            );
                                        }
                                    }
                                }
                                LastStream::Sub(idx) => {
                                    if let Some(sub) = result.embedded_subs.get_mut(idx) {
                                        if !stream_title.eq_ignore_ascii_case(&sub.lang) {
                                            let suffix = if sub.label.contains("(Forced)") {
                                                " (Forced)"
                                            } else {
                                                ""
                                            };
                                            sub.label = format!(
                                                "Embedded • {} • {}{}",
                                                sub.lang.to_ascii_uppercase(),
                                                stream_title,
                                                suffix
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if trimmed.starts_with("Chapter ") || trimmed.starts_with("Output ") {
                    last_stream = None;
                }
                continue;
            }
        }

        if !trimmed.starts_with("Stream #0:") {
            continue;
        }
        last_stream = None;

        if let Some((_, video_rest)) = trimmed.split_once(": Video:") {
            let lower_video = video_rest.to_ascii_lowercase();
            let codec_tok = video_rest
                .trim_start()
                .split([' ', ','])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_attached_pic = lower_video.contains("attached pic")
                || ATTACHED_IMAGE_CODECS.contains(&codec_tok.as_str());
            if !is_attached_pic && result.video_codec.is_empty() {
                result.video_codec = codec_tok.clone();
                let browser_video = matches!(codec_tok.as_str(), "h264" | "hevc" | "vp9" | "av1");
                result.needs_video_transcode = !codec_tok.is_empty() && !browser_video;
            }
            continue;
        }

        if let Some((prefix, audio_rest)) = trimmed.split_once(": Audio:") {
            let lang = extract_stream_lang(prefix)
                .unwrap_or_else(|| format!("Track {}", result.audio_tracks.len() + 1));
            let clean_rest = audio_rest.trim();
            let codec = clean_rest
                .split([' ', ','])
                .next()
                .unwrap_or("unknown")
                .to_ascii_lowercase();
            let lower = clean_rest.to_ascii_lowercase();
            let is_multichannel = lower.contains("5.1")
                || lower.contains("7.1")
                || lower.contains("6 channels")
                || lower.contains("8 channels");
            let channels = if lower.contains("7.1") {
                "7.1"
            } else if is_multichannel {
                "5.1"
            } else {
                "Stereo"
            }
            .to_owned();
            let needs_remux = !BROWSER_SAFE_AUDIO.contains(&codec.as_str()) || is_multichannel;
            if needs_remux {
                result.needs_audio_remux = true;
            }
            let audio_idx = result.audio_tracks.len();
            let label = format!(
                "{} ({}{})",
                lang.to_ascii_uppercase(),
                codec.to_ascii_uppercase(),
                if is_multichannel {
                    format!(" {channels}")
                } else {
                    String::new()
                }
            );
            result.audio_tracks.push(AudioTrackInfo {
                audio_idx,
                lang,
                codec,
                channels,
                label,
                needs_remux,
            });
            last_stream = Some(LastStream::Audio(audio_idx));
            continue;
        }

        if let Some((prefix, sub_rest)) = trimmed.split_once(": Subtitle:") {
            let lang = extract_stream_lang(prefix)
                .unwrap_or_else(|| format!("Sub {}", result.embedded_subs.len() + 1));
            let codec = sub_rest
                .trim_start()
                .split([' ', ','])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let sub_idx = total_sub_streams;
            total_sub_streams += 1;
            if TEXT_SUB_CODECS.contains(&codec.as_str()) {
                let forced = sub_rest.to_ascii_lowercase().contains("forced");
                let label = format!(
                    "Embedded • {}{}",
                    lang.to_ascii_uppercase(),
                    if forced { " (Forced)" } else { "" }
                );
                result.embedded_subs.push(EmbeddedSubtitleInfo {
                    sub_idx,
                    lang,
                    codec,
                    label,
                });
                last_stream = Some(LastStream::Sub(result.embedded_subs.len() - 1));
            }
        }
    }

    if result.audio_tracks.len() > 1 {
        result.needs_audio_remux = true;
    }

    result
}

/// Extracts an embedded text subtitle track into WebVTT via FFmpeg.
pub async fn extract_embedded_subtitle_vtt(
    ffmpeg_bin: &Path,
    input_url: &str,
    sub_idx: usize,
) -> Result<String> {
    extract_embedded_subtitle_vtt_with_limits(
        ffmpeg_bin,
        input_url,
        sub_idx,
        MAX_SUBTITLE_BYTES,
        MAX_SUBTITLE_STDERR_BYTES,
    )
    .await
}

async fn extract_embedded_subtitle_vtt_with_limits(
    ffmpeg_bin: &Path,
    input_url: &str,
    sub_idx: usize,
    max_stdout_bytes: usize,
    max_stderr_bytes: u64,
) -> Result<String> {
    let protocol_whitelist = resolve_ffmpeg_protocol_whitelist(input_url)?;
    let mut cmd = Command::new(ffmpeg_bin);
    configure_hidden_window(&mut cmd);
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-protocol_whitelist".to_owned(),
        protocol_whitelist.to_owned(),
        "-format_whitelist".to_owned(),
        FFMPEG_FORMAT_WHITELIST.to_owned(),
    ];
    if is_http_input(input_url) {
        args.extend([
            "-seekable".to_owned(),
            "1".to_owned(),
            "-multiple_requests".to_owned(),
            "1".to_owned(),
        ]);
    }
    args.extend([
        "-i".to_owned(),
        input_url.to_owned(),
        "-vn".to_owned(),
        "-an".to_owned(),
        "-dn".to_owned(),
        "-map".to_owned(),
        format!("0:s:{sub_idx}"),
        "-f".to_owned(),
        "webvtt".to_owned(),
        "pipe:1".to_owned(),
    ]);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!(sub_idx = sub_idx, error = %err, "Failed to spawn FFmpeg subtitle extractor");
            return Err(MediaError::Process(err.to_string()));
        }
    };
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| MediaError::Process("Missing FFmpeg stdout pipe".to_owned()))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| MediaError::Process("Missing FFmpeg stderr pipe".to_owned()))?;

    let mut stderr_bytes = Vec::new();
    let extract_fut = async {
        let out_fut = async {
            let mut buf = Vec::new();
            let mut limited = stdout_pipe.take((max_stdout_bytes + 1) as u64);
            limited.read_to_end(&mut buf).await?;
            std::io::Result::Ok(buf)
        };
        let err_fut = async {
            let mut limited = stderr_pipe.take(max_stderr_bytes);
            let res = limited.read_to_end(&mut stderr_bytes).await?;
            let mut remainder = limited.into_inner();
            let _ = tokio::io::copy(&mut remainder, &mut tokio::io::sink()).await;
            std::io::Result::Ok(res)
        };
        tokio::pin!(out_fut);
        tokio::pin!(err_fut);

        let mut stdout_bytes = Vec::new();
        let mut out_done = false;
        let mut err_done = false;
        while !out_done || !err_done {
            tokio::select! {
                res = &mut out_fut, if !out_done => {
                    stdout_bytes = res?;
                    if stdout_bytes.len() > max_stdout_bytes {
                        tracing::warn!(
                            sub_idx = sub_idx,
                            max_stdout_bytes = max_stdout_bytes,
                            "Embedded subtitle output exceeded size limit"
                        );
                        let _ = child.kill().await;
                        return Err(MediaError::Process(format!(
                            "Embedded subtitle output exceeded limit of {max_stdout_bytes} bytes"
                        )));
                    }
                    out_done = true;
                }
                res = &mut err_fut, if !err_done => {
                    res?;
                    err_done = true;
                }
            }
        }
        let status = child.wait().await?;
        Ok((status, stdout_bytes))
    };

    let (status, stdout_bytes) = match tokio::time::timeout(SUB_EXTRACT_TIMEOUT, extract_fut).await
    {
        Ok(res) => res?,
        Err(_) => {
            tracing::warn!(sub_idx = sub_idx, "Timed out extracting embedded subtitle");
            let _ = child.kill().await;
            return Err(MediaError::Process(
                "Timed out extracting embedded subtitle".to_owned(),
            ));
        }
    };

    if !status.success() {
        let err = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
        tracing::warn!(
            sub_idx = sub_idx,
            exit_code = ?status.code(),
            stderr = %err,
            "FFmpeg embedded subtitle extraction failed"
        );
        return Err(MediaError::Process(if err.is_empty() {
            "Failed to extract embedded subtitle track".to_owned()
        } else {
            err
        }));
    }

    let vtt = String::from_utf8_lossy(&stdout_bytes).into_owned();
    if vtt.trim().is_empty() {
        return Err(MediaError::NotFound(
            "Selected subtitle track produced empty WebVTT output".to_owned(),
        ));
    }
    Ok(vtt)
}

/// Builds FFmpeg arguments for incremental WebVTT subtitle extraction.
pub fn build_subtitle_extract_args(
    input_url: &str,
    sub_idx: usize,
    start_secs: f64,
    prefer_sequential: bool,
) -> Result<Vec<String>> {
    let protocol_whitelist = resolve_ffmpeg_protocol_whitelist(input_url)?;
    let has_seek = start_secs.is_finite() && start_secs > 0.5;
    let use_sequential = prefer_sequential && !has_seek;

    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-protocol_whitelist".to_owned(),
        protocol_whitelist.to_owned(),
        "-format_whitelist".to_owned(),
        FFMPEG_FORMAT_WHITELIST.to_owned(),
    ];
    if has_seek {
        args.push("-ss".to_owned());
        args.push(format!("{start_secs:.3}"));
    }
    if is_http_input(input_url) {
        if use_sequential {
            args.extend(["-seekable".to_owned(), "0".to_owned()]);
        } else {
            args.extend([
                "-seekable".to_owned(),
                "1".to_owned(),
                "-multiple_requests".to_owned(),
                "1".to_owned(),
            ]);
        }
    }
    args.extend(["-i".to_owned(), input_url.to_owned()]);
    if has_seek {
        args.push("-copyts".to_owned());
    }
    args.extend([
        "-vn".to_owned(),
        "-an".to_owned(),
        "-dn".to_owned(),
        "-map".to_owned(),
        format!("0:s:{sub_idx}"),
        "-c:s".to_owned(),
        "webvtt".to_owned(),
        "-f".to_owned(),
        "webvtt".to_owned(),
        "-flush_packets".to_owned(),
        "1".to_owned(),
        "pipe:1".to_owned(),
    ]);
    Ok(args)
}

/// Spawns FFmpeg writing an embedded subtitle track incrementally as WebVTT to `stdout`.
pub fn spawn_subtitle_extract_process(
    ffmpeg_bin: &Path,
    input_url: &str,
    sub_idx: usize,
    start_secs: f64,
) -> Result<Child> {
    spawn_subtitle_extract_process_with_hint(ffmpeg_bin, input_url, sub_idx, start_secs, false)
}

/// Spawns FFmpeg writing an embedded subtitle track as WebVTT with optional sequential HTTP hint.
pub fn spawn_subtitle_extract_process_with_hint(
    ffmpeg_bin: &Path,
    input_url: &str,
    sub_idx: usize,
    start_secs: f64,
    prefer_sequential: bool,
) -> Result<Child> {
    let args = build_subtitle_extract_args(input_url, sub_idx, start_secs, prefer_sequential)?;
    let mut cmd = Command::new(ffmpeg_bin);
    configure_hidden_window(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    cmd.spawn()
        .map_err(|err| MediaError::Process(err.to_string()))
}

/// Returns true when the audio track is already MP4-compatible AAC and needs no re-encoding.
pub fn can_copy_audio_track(track: &AudioTrackInfo) -> bool {
    !track.needs_remux && track.codec.eq_ignore_ascii_case("aac")
}

/// Returns true when copying AAC from an ADTS/MPEG-TS container into MP4 requires `aac_adtstoasc`.
pub fn container_needs_aac_adtstoasc(file_name_or_url: &str) -> bool {
    let path_part = file_name_or_url
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    [".ts", ".m2ts", ".mts", ".aac", ".adts"]
        .iter()
        .any(|ext| path_part.ends_with(ext))
}

/// Returns the ordered platform hardware H.264 encoder preference list for the current OS.
pub const fn os_hw_h264_encoder_candidates() -> &'static [HwH264Encoder] {
    if cfg!(target_os = "windows") {
        &[HwH264Encoder::Nvenc, HwH264Encoder::Qsv, HwH264Encoder::Amf]
    } else if cfg!(target_os = "macos") {
        &[HwH264Encoder::VideoToolbox]
    } else {
        &[
            HwH264Encoder::Nvenc,
            HwH264Encoder::Vaapi,
            HwH264Encoder::Qsv,
        ]
    }
}

/// Parses `ffmpeg -hide_banner -encoders` stdout and returns all matching encoders in `candidates` priority order.
pub fn parse_hw_h264_encoder_candidates_for(
    encoders_stdout: &str,
    candidates: &[HwH264Encoder],
) -> Vec<HwH264Encoder> {
    let mut found = Vec::new();
    for line in encoders_stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(flags) = parts.next() else {
            continue;
        };
        if !flags.starts_with('V') || flags.len() < 6 {
            continue;
        }
        let Some(name) = parts.next() else {
            continue;
        };
        if let Some(enc) = HwH264Encoder::from_name(name) {
            if !found.contains(&enc) {
                found.push(enc);
            }
        }
    }
    let mut ordered = Vec::new();
    for &candidate in candidates {
        if found.contains(&candidate) && !ordered.contains(&candidate) {
            ordered.push(candidate);
        }
    }
    ordered
}

/// Parses `ffmpeg -hide_banner -encoders` stdout for all current OS hardware H.264 encoders in priority order.
pub fn parse_hw_h264_encoder_candidates(encoders_stdout: &str) -> Vec<HwH264Encoder> {
    parse_hw_h264_encoder_candidates_for(encoders_stdout, os_hw_h264_encoder_candidates())
}

/// Parses `ffmpeg -hide_banner -encoders` stdout and picks the highest-priority encoder in `candidates`.
pub fn parse_hw_h264_encoder_output_for(
    encoders_stdout: &str,
    candidates: &[HwH264Encoder],
) -> Option<HwH264Encoder> {
    parse_hw_h264_encoder_candidates_for(encoders_stdout, candidates)
        .into_iter()
        .next()
}

/// Parses `ffmpeg -hide_banner -encoders` stdout for the current OS's hardware H.264 encoders.
pub fn parse_hw_h264_encoder_output(encoders_stdout: &str) -> Option<HwH264Encoder> {
    parse_hw_h264_encoder_output_for(encoders_stdout, os_hw_h264_encoder_candidates())
}

fn append_hw_encoder_output_args(args: &mut Vec<String>, encoder: HwH264Encoder) {
    match encoder {
        HwH264Encoder::Nvenc => args.extend([
            "-c:v".to_owned(),
            "h264_nvenc".to_owned(),
            "-preset".to_owned(),
            "fast".to_owned(),
            "-cq".to_owned(),
            "23".to_owned(),
            "-pix_fmt".to_owned(),
            "yuv420p".to_owned(),
        ]),
        HwH264Encoder::Qsv => args.extend([
            "-c:v".to_owned(),
            "h264_qsv".to_owned(),
            "-preset".to_owned(),
            "veryfast".to_owned(),
            "-global_quality".to_owned(),
            "23".to_owned(),
            "-pix_fmt".to_owned(),
            "nv12".to_owned(),
        ]),
        HwH264Encoder::Amf => args.extend([
            "-c:v".to_owned(),
            "h264_amf".to_owned(),
            "-quality".to_owned(),
            "speed".to_owned(),
            "-rc".to_owned(),
            "cqp".to_owned(),
            "-qp_i".to_owned(),
            "23".to_owned(),
            "-qp_p".to_owned(),
            "23".to_owned(),
            "-pix_fmt".to_owned(),
            "yuv420p".to_owned(),
        ]),
        HwH264Encoder::VideoToolbox => args.extend([
            "-c:v".to_owned(),
            "h264_videotoolbox".to_owned(),
            "-realtime".to_owned(),
            "true".to_owned(),
            "-q:v".to_owned(),
            "65".to_owned(),
            "-pix_fmt".to_owned(),
            "yuv420p".to_owned(),
        ]),
        HwH264Encoder::Vaapi => args.extend([
            "-vf".to_owned(),
            "format=nv12,hwupload".to_owned(),
            "-c:v".to_owned(),
            "h264_vaapi".to_owned(),
            "-qp".to_owned(),
            "23".to_owned(),
        ]),
    }
}

/// Builds FFmpeg arguments for a fast 1-frame null self-test of a hardware H.264 encoder.
pub fn build_hw_encoder_probe_args(encoder: HwH264Encoder) -> Vec<String> {
    build_hw_encoder_probe_args_with_vaapi_device(encoder, VAAPI_RENDER_DEVICE)
}

fn build_hw_encoder_probe_args_with_vaapi_device(
    encoder: HwH264Encoder,
    vaapi_device: &str,
) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
    ];
    if encoder == HwH264Encoder::Vaapi {
        args.extend(["-vaapi_device".to_owned(), vaapi_device.to_owned()]);
    }
    args.extend([
        "-f".to_owned(),
        "lavfi".to_owned(),
        "-i".to_owned(),
        "color=c=black:s=256x256:d=0.04:r=25".to_owned(),
        "-frames:v".to_owned(),
        "1".to_owned(),
    ]);
    append_hw_encoder_output_args(&mut args, encoder);
    args.extend(["-f".to_owned(), "null".to_owned(), "-".to_owned()]);
    args
}

fn cached_hw_h264_encoder(ffmpeg_bin: &Path) -> Option<Option<HwH264Encoder>> {
    HW_H264_ENCODER_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(ffmpeg_bin)
        .copied()
}

/// Demotes a cached hardware encoder entry to software `libx264` (`None`) if it matches `failed_encoder`.
pub fn invalidate_hw_h264_encoder(ffmpeg_bin: &Path, failed_encoder: HwH264Encoder) {
    let mut cache = HW_H264_ENCODER_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cache.get(ffmpeg_bin).copied().flatten() == Some(failed_encoder) {
        cache.insert(ffmpeg_bin.to_path_buf(), None);
    }
}

async fn verify_hw_h264_encoder_runtime(
    ffmpeg_bin: &Path,
    encoder: HwH264Encoder,
    vaapi_device: &Path,
) -> bool {
    if encoder == HwH264Encoder::Vaapi && !vaapi_device.exists() {
        tracing::debug!(
            encoder = encoder.as_str(),
            vaapi_device = %vaapi_device.display(),
            "Skipping VAAPI hardware encoder because render device is missing"
        );
        return false;
    }

    let args =
        build_hw_encoder_probe_args_with_vaapi_device(encoder, &vaapi_device.to_string_lossy());
    let mut cmd = Command::new(ffmpeg_bin);
    configure_hidden_window(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::debug!(
                ffmpeg_bin = %ffmpeg_bin.display(),
                encoder = encoder.as_str(),
                error = %err,
                "Failed to spawn FFmpeg hardware encoder runtime self-test"
            );
            return false;
        }
    };
    let Some(stderr_pipe) = child.stderr.take() else {
        let _ = child.kill().await;
        return false;
    };

    let mut stderr_bytes = Vec::new();
    let probe_fut = async {
        let mut limited = stderr_pipe.take(MAX_HW_PROBE_STDERR_BYTES);
        let _ = limited.read_to_end(&mut stderr_bytes).await;
        let mut remainder = limited.into_inner();
        let _ = tokio::io::copy(&mut remainder, &mut tokio::io::sink()).await;
        child.wait().await
    };

    let status = match tokio::time::timeout(HW_ENCODER_PROBE_TIMEOUT, probe_fut).await {
        Ok(Ok(status)) => status,
        Ok(Err(err)) => {
            tracing::debug!(
                encoder = encoder.as_str(),
                error = %err,
                "FFmpeg hardware encoder runtime self-test wait failed"
            );
            return false;
        }
        Err(_) => {
            tracing::warn!(
                encoder = encoder.as_str(),
                "FFmpeg hardware H.264 encoder runtime self-test timed out"
            );
            let _ = child.kill().await;
            return false;
        }
    };

    if status.success() {
        return true;
    }

    let stderr = String::from_utf8_lossy(&stderr_bytes);
    tracing::debug!(
        encoder = encoder.as_str(),
        exit_code = ?status.code(),
        stderr = %stderr.trim(),
        "Hardware H.264 encoder failed runtime self-test"
    );
    false
}

/// Probes available platform hardware H.264 encoders via `ffmpeg -hide_banner -encoders` and runtime self-test, cached by path.
pub async fn probe_hw_h264_encoder(ffmpeg_bin: &Path) -> Option<HwH264Encoder> {
    probe_hw_h264_encoder_with(
        ffmpeg_bin,
        os_hw_h264_encoder_candidates(),
        Path::new(VAAPI_RENDER_DEVICE),
    )
    .await
}

async fn probe_hw_h264_encoder_with(
    ffmpeg_bin: &Path,
    candidates: &[HwH264Encoder],
    vaapi_device: &Path,
) -> Option<HwH264Encoder> {
    if let Some(cached) = cached_hw_h264_encoder(ffmpeg_bin) {
        return cached;
    }

    let mut cmd = Command::new(ffmpeg_bin);
    configure_hidden_window(&mut cmd);
    cmd.args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!(
                ffmpeg_bin = %ffmpeg_bin.display(),
                error = %err,
                "Failed to spawn FFmpeg hardware encoder probe; using software libx264"
            );
            return None;
        }
    };
    let Some(mut stdout_pipe) = child.stdout.take() else {
        let _ = child.kill().await;
        return None;
    };

    let mut stdout_bytes = Vec::new();
    let probe_fut = async {
        let out_res = stdout_pipe.read_to_end(&mut stdout_bytes).await;
        let wait_res = child.wait().await;
        (out_res, wait_res)
    };

    let Ok((out_res, Ok(status))) = tokio::time::timeout(HW_ENCODER_PROBE_TIMEOUT, probe_fut).await
    else {
        tracing::warn!("FFmpeg hardware H.264 encoder probe timed out; using software libx264");
        let _ = child.kill().await;
        return None;
    };
    if out_res.is_err() || !status.success() {
        tracing::warn!(
            exit_code = ?status.code(),
            "FFmpeg hardware H.264 encoder probe failed; using software libx264"
        );
        return None;
    }

    let compiled_candidates =
        parse_hw_h264_encoder_candidates_for(&String::from_utf8_lossy(&stdout_bytes), candidates);
    let mut selected = None;
    for candidate in &compiled_candidates {
        if verify_hw_h264_encoder_runtime(ffmpeg_bin, *candidate, vaapi_device).await {
            selected = Some(*candidate);
            break;
        }
    }

    if let Some(enc) = selected {
        tracing::debug!(
            encoder = enc.as_str(),
            "Verified hardware H.264 encoder at runtime"
        );
    } else if !compiled_candidates.is_empty() {
        tracing::info!(
            "No compiled hardware H.264 encoder passed runtime verification; using software libx264"
        );
    }

    HW_H264_ENCODER_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ffmpeg_bin.to_path_buf(), selected);
    selected
}

/// Builds FFmpeg arguments for fragmented MP4 remuxing with scoped whitelists and seek policy.
pub fn build_remux_args(
    input_url: &str,
    start_secs: f64,
    audio_idx: usize,
    vtranscode: bool,
    is_hevc: bool,
    prefer_sequential: bool,
) -> Result<Vec<String>> {
    build_remux_args_with_options(
        input_url,
        start_secs,
        audio_idx,
        vtranscode,
        is_hevc,
        prefer_sequential,
        RemuxOptions::default(),
    )
}

/// Builds FFmpeg arguments for fragmented MP4 remuxing with optional audio stream copy and HW H.264 encoding.
pub fn build_remux_args_with_options(
    input_url: &str,
    start_secs: f64,
    audio_idx: usize,
    vtranscode: bool,
    is_hevc: bool,
    prefer_sequential: bool,
    options: RemuxOptions,
) -> Result<Vec<String>> {
    let protocol_whitelist = resolve_ffmpeg_protocol_whitelist(input_url)?;
    let has_seek = start_secs.is_finite() && start_secs > 0.5;
    let use_sequential = prefer_sequential && !has_seek;

    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-protocol_whitelist".to_owned(),
        protocol_whitelist.to_owned(),
        "-format_whitelist".to_owned(),
        FFMPEG_FORMAT_WHITELIST.to_owned(),
        "-fflags".to_owned(),
        "+genpts".to_owned(),
    ];
    if has_seek {
        args.push("-ss".to_owned());
        args.push(format!("{start_secs:.3}"));
    }
    if is_http_input(input_url) {
        if use_sequential {
            args.extend(["-seekable".to_owned(), "0".to_owned()]);
        } else {
            args.extend([
                "-seekable".to_owned(),
                "1".to_owned(),
                "-multiple_requests".to_owned(),
                "1".to_owned(),
            ]);
        }
    }
    if vtranscode && options.hw_encoder == Some(HwH264Encoder::Vaapi) {
        args.extend(["-vaapi_device".to_owned(), VAAPI_RENDER_DEVICE.to_owned()]);
    }
    args.extend([
        "-i".to_owned(),
        input_url.to_owned(),
        "-map".to_owned(),
        "0:v:0".to_owned(),
        "-map".to_owned(),
        format!("0:a:{audio_idx}?"),
        "-sn".to_owned(),
        "-dn".to_owned(),
    ]);

    if vtranscode {
        if let Some(hw_encoder) = options.hw_encoder {
            append_hw_encoder_output_args(&mut args, hw_encoder);
        } else {
            args.extend([
                "-c:v".to_owned(),
                "libx264".to_owned(),
                "-preset".to_owned(),
                "ultrafast".to_owned(),
                "-crf".to_owned(),
                "23".to_owned(),
                "-pix_fmt".to_owned(),
                "yuv420p".to_owned(),
            ]);
        }
    } else {
        args.extend(["-c:v".to_owned(), "copy".to_owned()]);
        if is_hevc {
            args.extend(["-tag:v".to_owned(), "hvc1".to_owned()]);
        }
    }

    if options.copy_audio {
        args.extend(["-c:a".to_owned(), "copy".to_owned()]);
        if options.needs_aac_adtstoasc || container_needs_aac_adtstoasc(input_url) {
            args.extend(["-bsf:a".to_owned(), "aac_adtstoasc".to_owned()]);
        }
    } else {
        args.extend([
            "-c:a".to_owned(),
            "aac".to_owned(),
            "-ac".to_owned(),
            "2".to_owned(),
            "-b:a".to_owned(),
            "192k".to_owned(),
        ]);
    }

    args.extend([
        "-max_muxing_queue_size".to_owned(),
        "1024".to_owned(),
        "-avoid_negative_ts".to_owned(),
        "make_zero".to_owned(),
        "-movflags".to_owned(),
        "frag_keyframe+empty_moov+default_base_moof".to_owned(),
        "-f".to_owned(),
        "mp4".to_owned(),
        "pipe:1".to_owned(),
    ]);

    Ok(args)
}

/// Spawns FFmpeg writing fragmented MP4 with Stereo AAC audio cleanly to `stdout`.
pub fn spawn_remux_process(
    ffmpeg_bin: &Path,
    input_url: &str,
    start_secs: f64,
    audio_idx: usize,
    vtranscode: bool,
    is_hevc: bool,
) -> Result<Child> {
    spawn_remux_process_with_hint(
        ffmpeg_bin, input_url, start_secs, audio_idx, vtranscode, is_hevc, false,
    )
}

/// Spawns FFmpeg writing fragmented MP4 with an optional sequential-read hint for P2P MKV streams.
pub fn spawn_remux_process_with_hint(
    ffmpeg_bin: &Path,
    input_url: &str,
    start_secs: f64,
    audio_idx: usize,
    vtranscode: bool,
    is_hevc: bool,
    prefer_sequential: bool,
) -> Result<Child> {
    let hw_encoder = if vtranscode {
        cached_hw_h264_encoder(ffmpeg_bin).flatten()
    } else {
        None
    };
    spawn_remux_process_with_options(
        ffmpeg_bin,
        input_url,
        start_secs,
        audio_idx,
        vtranscode,
        is_hevc,
        prefer_sequential,
        RemuxOptions {
            hw_encoder,
            ..RemuxOptions::default()
        },
    )
}

/// Spawns FFmpeg writing fragmented MP4 with explicit audio-copy and hardware video encoder options.
#[allow(clippy::too_many_arguments)]
pub fn spawn_remux_process_with_options(
    ffmpeg_bin: &Path,
    input_url: &str,
    start_secs: f64,
    audio_idx: usize,
    vtranscode: bool,
    is_hevc: bool,
    prefer_sequential: bool,
    options: RemuxOptions,
) -> Result<Child> {
    let args = build_remux_args_with_options(
        input_url,
        start_secs,
        audio_idx,
        vtranscode,
        is_hevc,
        prefer_sequential,
        options,
    )?;
    let mut cmd = Command::new(ffmpeg_bin);
    configure_hidden_window(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    cmd.spawn().map_err(|err| {
        tracing::warn!(
            audio_idx = audio_idx,
            vtranscode = vtranscode,
            error = %err,
            "Failed to spawn FFmpeg remux process"
        );
        MediaError::Process(err.to_string())
    })
}

fn is_http_input(input_url: &str) -> bool {
    let lower = input_url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn resolve_ffmpeg_protocol_whitelist(input_url: &str) -> Result<&'static str> {
    let trimmed = input_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(MediaError::InvalidUrl(
            "FFmpeg input must be non-empty without control characters".to_owned(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(MediaError::InvalidUrl(
            "FFmpeg input cannot start with '-'".to_owned(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    for forbidden in [
        "concat:",
        "subfile:",
        "crypto:",
        "data:",
        "pipe:",
        "gopher:",
        "ftp:",
        "rtmp:",
        "rtsp:",
        "file:",
        "hls:",
        "mmsh:",
        "mmst:",
        "tcp:",
        "udp:",
        "tls:",
        "httpproxy:",
        "async:",
        "cache:",
        "tee:",
    ] {
        if lower.starts_with(forbidden) {
            return Err(MediaError::InvalidUrl(format!(
                "Disallowed FFmpeg input protocol: {forbidden}"
            )));
        }
    }

    if lower.starts_with("http://") || lower.starts_with("https://") {
        let parsed = url::Url::parse(trimmed).map_err(|err| {
            MediaError::InvalidUrl(format!("Invalid FFmpeg HTTP input URL: {err}"))
        })?;
        if parsed.scheme() != "http" {
            return Err(MediaError::InvalidUrl(
                "FFmpeg only permits loopback http:// inputs".to_owned(),
            ));
        }
        let is_loopback = match parsed.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            None => false,
        };
        if !is_loopback {
            return Err(MediaError::InvalidUrl(
                "FFmpeg HTTP input must target loopback 127.0.0.1/localhost".to_owned(),
            ));
        }
        return Ok(FFMPEG_LOOPBACK_PROTOCOL_WHITELIST);
    }

    if trimmed.contains("://") {
        return Err(MediaError::InvalidUrl(
            "Disallowed URL scheme in local FFmpeg input".to_owned(),
        ));
    }
    if let Some(colon_idx) = trimmed.find(':') {
        let prefix = &trimmed[..colon_idx];
        let has_sep_before = prefix.contains('/') || prefix.contains('\\');
        let is_win_drive = prefix.len() == 1 && prefix.chars().all(|c| c.is_ascii_alphabetic());
        if !has_sep_before && !is_win_drive {
            return Err(MediaError::InvalidUrl(format!(
                "Disallowed FFmpeg input protocol: {prefix}:"
            )));
        }
    }

    Ok(FFMPEG_LOCAL_PROTOCOL_WHITELIST)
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

fn extract_stream_lang(prefix: &str) -> Option<String> {
    let start = prefix.rfind('(')?;
    let end = prefix[start + 1..].find(')')?;
    let lang = prefix[start + 1..start + 1 + end].trim();
    if lang.is_empty() {
        None
    } else {
        Some(lang.to_owned())
    }
}

fn parse_hms_duration(raw: &str) -> Option<f64> {
    let parts: Vec<&str> = raw.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: f64 = parts[0].parse().ok()?;
    let m: f64 = parts[1].parse().ok()?;
    let s: f64 = parts[2].parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

fn fallback_ffmpeg_paths() -> Vec<PathBuf> {
    if cfg!(target_os = "windows") {
        let mut paths = vec![PathBuf::from(r"C:\Program Files\ffmpeg\bin\ffmpeg.exe")];
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            paths.push(PathBuf::from(profile).join(r"scoop\shims\ffmpeg.exe"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            paths.push(PathBuf::from(local).join(r"Microsoft\WinGet\Links\ffmpeg.exe"));
        }
        paths.push(PathBuf::from(r"C:\ffmpeg\bin\ffmpeg.exe"));
        paths
    } else if cfg!(target_os = "macos") {
        vec![
            PathBuf::from("/opt/homebrew/bin/ffmpeg"),
            PathBuf::from("/usr/local/bin/ffmpeg"),
        ]
    } else {
        vec![
            PathBuf::from("/usr/bin/ffmpeg"),
            PathBuf::from("/usr/local/bin/ffmpeg"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_ffmpeg_path_prefers_managed_bin_over_path_and_fallbacks() {
        let dir = tempfile::tempdir().unwrap();
        let app_data_dir = dir.path().join("appdata");
        let managed_dir = app_data_dir.join("bin");
        let path_dir = dir.path().join("path-bin");
        let fallback_dir = dir.path().join("fallback-bin");
        std::fs::create_dir_all(&managed_dir).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::create_dir_all(&fallback_dir).unwrap();

        let exe_name = ffmpeg_exe_name();
        let managed_bin = managed_dir.join(exe_name);
        let path_bin = path_dir.join(exe_name);
        let fallback_bin = fallback_dir.join(exe_name);
        std::fs::write(&managed_bin, b"managed").unwrap();
        std::fs::write(&path_bin, b"path").unwrap();
        std::fs::write(&fallback_bin, b"fallback").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for bin_path in [&managed_bin, &path_bin, &fallback_bin] {
                std::fs::set_permissions(bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        let path_var = std::env::join_paths([&path_dir]).unwrap();
        let fallbacks = [fallback_bin.clone()];

        assert_eq!(
            resolve_ffmpeg_path_with(&app_data_dir, Some(path_var.as_os_str()), &fallbacks),
            Some(managed_bin.clone())
        );

        std::fs::remove_file(&managed_bin).unwrap();
        assert_eq!(
            resolve_ffmpeg_path_with(&app_data_dir, Some(path_var.as_os_str()), &fallbacks),
            Some(path_bin.clone())
        );

        std::fs::remove_file(&path_bin).unwrap();
        assert_eq!(
            resolve_ffmpeg_path_with(&app_data_dir, Some(path_var.as_os_str()), &fallbacks),
            Some(fallback_bin)
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_windows_fallback_ffmpeg_paths_prioritize_program_files() {
        let fallbacks = fallback_ffmpeg_paths();
        let pf_idx = fallbacks
            .iter()
            .position(|p| p == Path::new(r"C:\Program Files\ffmpeg\bin\ffmpeg.exe"))
            .expect("Program Files fallback should exist");
        let root_idx = fallbacks
            .iter()
            .position(|p| p == Path::new(r"C:\ffmpeg\bin\ffmpeg.exe"))
            .expect("C:\\ffmpeg fallback should exist");
        assert!(pf_idx < root_idx);
    }

    #[tokio::test]
    async fn test_ensure_ffmpeg_streaming_chunk_overflow_rejects_before_eof_and_cleans_tmp() {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut req_buf).await;

            // Chunked response with no Content-Length, sending 2x 600-byte chunks (> 1024 limit)
            // and deliberately never sending the terminating 0-length chunk (never reaching EOF).
            let mut body = Vec::new();
            body.extend_from_slice(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
            let chunk = vec![b'M'; 600];
            let chunk_hdr = format!("{:x}\r\n", chunk.len());
            for _ in 0..2 {
                body.extend_from_slice(chunk_hdr.as_bytes());
                body.extend_from_slice(&chunk);
                body.extend_from_slice(b"\r\n");
            }
            let _ = stream.write_all(&body).await;
            let _ = stream.flush().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let http = reqwest::Client::new();
        let url = format!("http://{addr}/ffmpeg");
        let res = tokio::time::timeout(
            Duration::from_secs(2),
            ensure_ffmpeg_from_url_with_limit(&http, dir.path(), &url, &"a".repeat(64), 1024),
        )
        .await
        .expect("oversized chunked download must fail before EOF");

        let err = res.expect_err("download exceeding limit must return error");
        assert!(
            err.to_string().contains("exceeded limit"),
            "unexpected error: {err}"
        );

        let bin_dir = dir.path().join("bin");
        let leftover_tmps: Vec<_> = std::fs::read_dir(&bin_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "temporary download file must be removed on overflow"
        );

        server_task.abort();
    }

    #[tokio::test]
    async fn test_extract_embedded_subtitle_bounds_stdout_and_drains_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let dummy_input = dir.path().join("movie.mkv");
        std::fs::write(&dummy_input, b"mkv").unwrap();

        let noisy_script = if cfg!(target_os = "windows") {
            let p = dir.path().join("fake_ffmpeg_sub.cmd");
            // Writes >256 bytes to stderr, then valid WebVTT (~70 bytes) to stdout.
            std::fs::write(
                &p,
                "@echo off\r\nfor /L %%i in (1,1,20) do echo noisy-stderr-line-0123456789abcdef 1>&2\r\necho WEBVTT\r\necho.\r\necho 00:00:01.000 --^> 00:00:02.000\r\necho Hello\r\n",
            )
            .unwrap();
            p
        } else {
            let p = dir.path().join("fake_ffmpeg_sub.sh");
            std::fs::write(
                &p,
                "#!/bin/sh\nfor i in $(seq 1 20); do echo noisy-stderr-line-0123456789abcdef >&2; done\nprintf 'WEBVTT\\n\\n00:00:01.000 --> 00:00:02.000\\nHello\\n'\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        };

        // 1. Noisy stderr exceeding max_stderr_bytes does not deadlock and succeeds when stdout fits.
        let ok_vtt = extract_embedded_subtitle_vtt_with_limits(
            &noisy_script,
            dummy_input.to_str().unwrap(),
            0,
            1024,
            128,
        )
        .await
        .expect("bounded stderr should drain without deadlock");
        assert!(ok_vtt.contains("WEBVTT"));

        // 2. Oversized stdout exceeding max_stdout_bytes returns clean error.
        let err = extract_embedded_subtitle_vtt_with_limits(
            &noisy_script,
            dummy_input.to_str().unwrap(),
            0,
            16,
            128,
        )
        .await
        .expect_err("oversized subtitle stdout must be rejected");
        assert!(
            err.to_string().contains("exceeded limit"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_parse_hw_h264_encoder_candidates_preserves_priority_order() {
        let encoders = r#"
Encoders:
 V..... = Video
 ------
 V....D libx264              libx264 H.264 / AVC (codec h264)
 V..... h264_amf             AMD AMF H.264 encoder (codec h264)
 V..... h264_qsv             Intel QSV H.264 encoder (codec h264)
 V..... h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V..... h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V..... h264_videotoolbox    VideoToolbox H.264 Encoder (codec h264)
"#;

        assert_eq!(
            parse_hw_h264_encoder_candidates_for(
                encoders,
                &[HwH264Encoder::Nvenc, HwH264Encoder::Qsv, HwH264Encoder::Amf],
            ),
            vec![HwH264Encoder::Nvenc, HwH264Encoder::Qsv, HwH264Encoder::Amf]
        );
        assert_eq!(
            parse_hw_h264_encoder_candidates_for(
                encoders,
                &[
                    HwH264Encoder::Nvenc,
                    HwH264Encoder::Vaapi,
                    HwH264Encoder::Qsv
                ],
            ),
            vec![
                HwH264Encoder::Nvenc,
                HwH264Encoder::Vaapi,
                HwH264Encoder::Qsv
            ]
        );
        assert_eq!(
            parse_hw_h264_encoder_candidates_for(encoders, &[HwH264Encoder::VideoToolbox]),
            vec![HwH264Encoder::VideoToolbox]
        );
        assert_eq!(
            parse_hw_h264_encoder_candidates_for(
                " V....D libx264   libx264 (not h264_nvenc)\n A..... aac       AAC\n",
                &[HwH264Encoder::Nvenc, HwH264Encoder::Qsv, HwH264Encoder::Amf],
            ),
            Vec::<HwH264Encoder>::new()
        );
    }

    #[test]
    fn test_build_hw_encoder_probe_args_for_all_backends() {
        for (enc, expected_codec) in [
            (HwH264Encoder::Nvenc, "h264_nvenc"),
            (HwH264Encoder::Qsv, "h264_qsv"),
            (HwH264Encoder::Amf, "h264_amf"),
            (HwH264Encoder::VideoToolbox, "h264_videotoolbox"),
            (HwH264Encoder::Vaapi, "h264_vaapi"),
        ] {
            let args = build_hw_encoder_probe_args(enc);
            assert!(args.windows(2).any(|w| w == ["-f", "lavfi"]));
            assert!(args
                .windows(2)
                .any(|w| w == ["-i", "color=c=black:s=256x256:d=0.04:r=25"]));
            assert!(args.windows(2).any(|w| w == ["-frames:v", "1"]));
            assert!(args.windows(2).any(|w| w == ["-c:v", expected_codec]));
            assert!(args.windows(2).any(|w| w == ["-f", "null"]));
            assert_eq!(args.last().map(String::as_str), Some("-"));

            if enc == HwH264Encoder::Vaapi {
                let dev_pos = args
                    .iter()
                    .position(|a| a == "-vaapi_device")
                    .expect("vaapi probe args must include -vaapi_device");
                let input_pos = args
                    .iter()
                    .position(|a| a == "-i")
                    .expect("probe args must include -i");
                assert!(dev_pos < input_pos, "-vaapi_device must precede -i");
                assert!(args
                    .windows(2)
                    .any(|w| w == ["-vf", "format=nv12,hwupload"]));
            }
        }
    }

    /// On Unix, a concurrent `fork` in the parallel test process can inherit the
    /// write descriptor for a freshly written script and hold it open until the
    /// child execs, causing an immediate exec of that script to fail with
    /// `ETXTBSY`. Warm up once with bounded retries so the probe itself sees a
    /// stable executable.
    #[cfg(unix)]
    async fn wait_until_fake_ffmpeg_executes(path: &Path) {
        const MAX_ATTEMPTS: usize = 100;
        for attempt in 1..=MAX_ATTEMPTS {
            let result = Command::new(path)
                .args(["-hide_banner", "-encoders"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
            match result {
                Ok(_) => return,
                Err(err)
                    if err.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && attempt < MAX_ATTEMPTS =>
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(err) => {
                    panic!(
                        "fake FFmpeg script {} could not be executed: {err}",
                        path.display()
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn test_probe_hw_h264_encoder_falls_back_to_next_working_candidate_and_caches() {
        let dir = tempfile::tempdir().unwrap();
        let probe_count = dir.path().join("probe_count.txt");
        let selftest_log = dir.path().join("selftest_log.txt");
        let missing_vaapi_dev = dir.path().join("missing_renderD128");

        let fake_ffmpeg = if cfg!(target_os = "windows") {
            let p = dir.path().join("fake_ffmpeg_fallback.cmd");
            std::fs::write(
                &p,
                format!(
                    "@echo off\r\necho %* | findstr /C:\"-encoders\" >nul\r\nif not errorlevel 1 (\r\n  echo x>>\"{}\"\r\n  echo  V..... h264_nvenc           NVENC\r\n  echo  V..... h264_qsv             QSV\r\n  echo  V..... h264_amf             AMF\r\n  exit /b 0\r\n)\r\necho %*>>\"{}\"\r\necho %* | findstr /C:\"h264_qsv\" >nul\r\nif not errorlevel 1 (\r\n  exit /b 0\r\n)\r\necho Cannot initialize encoder 1>&2\r\nexit /b 1\r\n",
                    probe_count.display(),
                    selftest_log.display(),
                ),
            )
            .unwrap();
            p
        } else {
            let p = dir.path().join("fake_ffmpeg_fallback.sh");
            std::fs::write(
                &p,
                format!(
                    "#!/bin/sh\ncase \" $* \" in\n  *\" -encoders \"*)\n    printf 'x' >> \"{}\"\n    printf ' V..... h264_nvenc           NVENC\\n V..... h264_qsv             QSV\\n V..... h264_amf             AMF\\n'\n    exit 0\n    ;;\nesac\nprintf '%s\\n' \"$*\" >> \"{}\"\ncase \" $* \" in\n  *\" h264_qsv \"*) exit 0 ;;\nesac\necho 'Cannot initialize encoder' >&2\nexit 1\n",
                    probe_count.display(),
                    selftest_log.display(),
                ),
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        };

        #[cfg(unix)]
        {
            wait_until_fake_ffmpeg_executes(&fake_ffmpeg).await;
            let _ = std::fs::remove_file(&probe_count);
        }

        let candidates = [HwH264Encoder::Nvenc, HwH264Encoder::Qsv, HwH264Encoder::Amf];
        assert_eq!(
            probe_hw_h264_encoder_with(&fake_ffmpeg, &candidates, &missing_vaapi_dev).await,
            Some(HwH264Encoder::Qsv)
        );
        // Second probe hits cache without re-running `-encoders` or self-tests.
        assert_eq!(
            probe_hw_h264_encoder_with(&fake_ffmpeg, &candidates, &missing_vaapi_dev).await,
            Some(HwH264Encoder::Qsv)
        );
        assert_eq!(
            std::fs::read_to_string(&probe_count).unwrap().trim().len(),
            1
        );
        let log = std::fs::read_to_string(&selftest_log).unwrap();
        assert!(log.contains("h264_nvenc"));
        assert!(log.contains("h264_qsv"));
        assert!(!log.contains("h264_amf"));

        // Demoting a non-matching encoder leaves the cached encoder intact; demoting Qsv sets None.
        invalidate_hw_h264_encoder(&fake_ffmpeg, HwH264Encoder::Nvenc);
        assert_eq!(
            cached_hw_h264_encoder(&fake_ffmpeg),
            Some(Some(HwH264Encoder::Qsv))
        );
        invalidate_hw_h264_encoder(&fake_ffmpeg, HwH264Encoder::Qsv);
        assert_eq!(cached_hw_h264_encoder(&fake_ffmpeg), Some(None));
    }

    #[tokio::test]
    async fn test_probe_hw_h264_encoder_skips_vaapi_when_render_device_missing_and_returns_none_when_all_fail(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let invocations_missing = dir.path().join("invocations_missing.txt");
        let invocations_present = dir.path().join("invocations_present.txt");
        let missing_dev = dir.path().join("nonexistent_renderD128");
        let existing_dev = dir.path().join("renderD128");
        std::fs::write(&existing_dev, b"").unwrap();

        let write_fake = |name: &str, log_path: &Path| -> PathBuf {
            if cfg!(target_os = "windows") {
                let p = dir.path().join(format!("{name}.cmd"));
                std::fs::write(
                    &p,
                    format!(
                        "@echo off\r\necho %* | findstr /C:\"-encoders\" >nul\r\nif not errorlevel 1 (\r\n  echo  V..... h264_nvenc           NVENC\r\n  echo  V..... h264_vaapi           VAAPI\r\n  echo  V..... h264_qsv             QSV\r\n  exit /b 0\r\n)\r\necho %*>>\"{}\"\r\necho %* | findstr /C:\"h264_vaapi\" >nul\r\nif not errorlevel 1 (\r\n  exit /b 0\r\n)\r\necho device unavailable 1>&2\r\nexit /b 1\r\n",
                        log_path.display(),
                    ),
                )
                .unwrap();
                p
            } else {
                let p = dir.path().join(format!("{name}.sh"));
                std::fs::write(
                    &p,
                    format!(
                        "#!/bin/sh\ncase \" $* \" in\n  *\" -encoders \"*)\n    printf ' V..... h264_nvenc           NVENC\\n V..... h264_vaapi           VAAPI\\n V..... h264_qsv             QSV\\n'\n    exit 0\n    ;;\nesac\nprintf '%s\\n' \"$*\" >> \"{}\"\ncase \" $* \" in\n  *\" h264_vaapi \"*) exit 0 ;;\nesac\necho 'device unavailable' >&2\nexit 1\n",
                        log_path.display(),
                    ),
                )
                .unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
                }
                p
            }
        };

        let candidates = [
            HwH264Encoder::Nvenc,
            HwH264Encoder::Vaapi,
            HwH264Encoder::Qsv,
        ];

        let ffmpeg_missing_dev = write_fake("fake_vaapi_missing", &invocations_missing);
        assert_eq!(
            probe_hw_h264_encoder_with(&ffmpeg_missing_dev, &candidates, &missing_dev).await,
            None
        );
        let log_missing = std::fs::read_to_string(&invocations_missing).unwrap();
        assert!(log_missing.contains("h264_nvenc"));
        assert!(log_missing.contains("h264_qsv"));
        assert!(!log_missing.contains("h264_vaapi"));

        let ffmpeg_existing_dev = write_fake("fake_vaapi_present", &invocations_present);
        assert_eq!(
            probe_hw_h264_encoder_with(&ffmpeg_existing_dev, &candidates, &existing_dev).await,
            Some(HwH264Encoder::Vaapi)
        );
        let log_present = std::fs::read_to_string(&invocations_present).unwrap();
        assert!(log_present.contains("h264_vaapi"));
    }
}
