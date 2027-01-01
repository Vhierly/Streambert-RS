use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Child;
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::sync::{mpsc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use url::Url;

use crate::error::{MediaError, Result};
use crate::server::mime_for_media_path;

/// Supported external desktop media players.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExternalPlayerKind {
    Mpv,
    Vlc,
}

/// Detected external player installation available on the host system.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExternalPlayerInfo {
    pub kind: ExternalPlayerKind,
    pub name: String,
    pub executable_path: String,
}

/// Scans `PATH` and common OS directories for installed MPV or VLC executables.
pub fn detect_external_players() -> Vec<ExternalPlayerInfo> {
    let mut found = Vec::new();
    if let Some(mpv) = find_executable(ExternalPlayerKind::Mpv) {
        found.push(ExternalPlayerInfo {
            kind: ExternalPlayerKind::Mpv,
            name: "MPV".to_owned(),
            executable_path: mpv.to_string_lossy().into_owned(),
        });
    }
    if let Some(vlc) = find_executable(ExternalPlayerKind::Vlc) {
        found.push(ExternalPlayerInfo {
            kind: ExternalPlayerKind::Vlc,
            name: "VLC media player".to_owned(),
            executable_path: vlc.to_string_lossy().into_owned(),
        });
    }
    found
}

/// Validates playback target and constructs safe CLI arguments for MPV or VLC.
pub fn build_launch_args(
    kind: ExternalPlayerKind,
    target: &str,
    start_secs: Option<f64>,
    title: Option<&str>,
    referer: Option<&str>,
) -> Result<Vec<String>> {
    build_launch_args_with_allowed_origin(kind, target, start_secs, title, referer, None)
}

/// Validates playback target (optionally allowing one local loopback server origin) and builds CLI args.
pub fn build_launch_args_with_allowed_origin(
    kind: ExternalPlayerKind,
    target: &str,
    start_secs: Option<f64>,
    title: Option<&str>,
    referer: Option<&str>,
    allowed_local_origin: Option<&str>,
) -> Result<Vec<String>> {
    let validated_target = validate_playback_target(target, allowed_local_origin)?;
    let start = start_secs
        .filter(|s| s.is_finite() && *s > 1.0)
        .map(|s| s.floor() as u64);
    let clean_title = title.map(strip_control_chars).filter(|t| !t.is_empty());
    let clean_referer = referer
        .map(strip_control_chars)
        .filter(|r| validate_http_url(r, false, UrlPolicy::PublicOnly).is_ok());

    let mut args = Vec::new();
    match kind {
        ExternalPlayerKind::Mpv => {
            if let Some(sec) = start {
                args.push(format!("--start={sec}"));
            }
            if let Some(t) = clean_title {
                args.push(format!("--force-media-title={t}"));
            }
            if let Some(r) = clean_referer {
                args.push(format!("--referrer={r}"));
            }
            args.push("--".to_owned());
            args.push(validated_target);
        }
        ExternalPlayerKind::Vlc => {
            if let Some(sec) = start {
                args.push(format!("--start-time={sec}"));
            }
            if let Some(t) = clean_title {
                args.push(format!("--meta-title={t}"));
            }
            if let Some(r) = clean_referer {
                args.push(format!("--http-referrer={r}"));
            }
            args.push("--".to_owned());
            args.push(validated_target);
        }
    }

    Ok(args)
}

/// Spawns MPV or VLC cleanly in the background for the given URL or local file.
pub fn launch_external_player(
    kind: ExternalPlayerKind,
    target: &str,
    start_secs: Option<f64>,
    title: Option<&str>,
    referer: Option<&str>,
) -> Result<()> {
    launch_external_player_with_allowed_origin(kind, target, start_secs, title, referer, None)
}

/// Spawns MPV or VLC cleanly in the background, optionally permitting one loopback server origin.
pub fn launch_external_player_with_allowed_origin(
    kind: ExternalPlayerKind,
    target: &str,
    start_secs: Option<f64>,
    title: Option<&str>,
    referer: Option<&str>,
    allowed_local_origin: Option<&str>,
) -> Result<()> {
    let executable = find_executable(kind).ok_or_else(|| {
        let label = match kind {
            ExternalPlayerKind::Mpv => "mpv",
            ExternalPlayerKind::Vlc => "vlc",
        };
        MediaError::Process(format!("{label} executable was not found on this system"))
    })?;

    let args = build_launch_args_with_allowed_origin(
        kind,
        target,
        start_secs,
        title,
        referer,
        allowed_local_origin,
    )?;
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    spawn_and_reap(command).map_err(|err| MediaError::Process(err.to_string()))?;

    Ok(())
}

/// Spawns the child without blocking the caller. On Unix the returned `Child`
/// is handed to a persistent reaper thread so the exited player cannot linger
/// as a zombie; on Windows closing the process handle is sufficient.
fn spawn_and_reap(mut command: Command) -> std::io::Result<()> {
    #[cfg(unix)]
    let reaper = player_reaper_sender()?;
    let child = command.spawn()?;
    #[cfg(unix)]
    {
        hand_off_or_reap(child, &reaper)?;
    }
    #[cfg(not(unix))]
    {
        drop(child);
    }
    Ok(())
}

#[cfg(unix)]
fn player_reaper_sender() -> std::io::Result<mpsc::Sender<Child>> {
    static REAPER_TX: OnceLock<Mutex<Option<mpsc::Sender<Child>>>> = OnceLock::new();
    let mut slot = REAPER_TX
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(tx) = slot.as_ref() {
        return Ok(tx.clone());
    }
    let (tx, rx) = mpsc::channel::<Child>();
    let _ = std::thread::Builder::new()
        .name("streambert-player-reaper".to_owned())
        .spawn(move || {
            for mut child in rx {
                let _ = child.wait();
            }
        })
        .map_err(|err| {
            std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                format!("failed to start external player reaper thread: {err}"),
            )
        })?;
    *slot = Some(tx.clone());
    Ok(tx)
}

#[cfg(unix)]
fn hand_off_or_reap(child: Child, sender: &mpsc::Sender<Child>) -> std::io::Result<()> {
    match sender.send(child) {
        Ok(()) => Ok(()),
        Err(mpsc::SendError(mut child)) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "external player reaper thread is unavailable",
            ))
        }
    }
}

#[cfg(unix)]
fn reap_on_exit(child: Child) -> std::io::Result<()> {
    let sender = player_reaper_sender()?;
    hand_off_or_reap(child, &sender)
}

fn matches_allowed_local_origin(parsed: &Url, allowed_local_origin: &str) -> bool {
    let Ok(origin_url) = Url::parse(allowed_local_origin.trim()) else {
        return false;
    };
    if origin_url.scheme() != "http"
        || origin_url.host_str() != Some("127.0.0.1")
        || origin_url.port().is_none()
    {
        return false;
    }
    if parsed.scheme() != "http"
        || parsed.host_str() != Some("127.0.0.1")
        || parsed.port() != origin_url.port()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    let path = parsed.path();
    path.starts_with("/stream/")
        || path.starts_with("/remux/")
        || path.starts_with("/torrent/")
        || path.starts_with("/media/")
}

/// Returns true when `raw` is an HTTP URL served by the app's loopback media
/// server (same host, port, no userinfo, and a media-serving path prefix).
pub fn is_allowed_local_media_url(raw: &str, allowed_local_origin: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    matches_allowed_local_origin(&parsed, allowed_local_origin)
}

fn validate_playback_target(raw: &str, allowed_local_origin: Option<&str>) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MediaError::InvalidUrl(
            "playback target cannot be empty".to_owned(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(MediaError::InvalidUrl(
            "playback target contains control characters".to_owned(),
        ));
    }

    let is_http_url = trimmed.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    });
    if is_http_url {
        let parsed = Url::parse(trimmed).map_err(|err| MediaError::InvalidUrl(err.to_string()))?;
        if let Some(origin) = allowed_local_origin {
            if matches_allowed_local_origin(&parsed, origin) {
                return Ok(parsed.to_string());
            }
        }
        let public = validate_http_url(trimmed, false, UrlPolicy::PublicOnly)
            .map_err(|err| MediaError::InvalidUrl(err.to_string()))?;
        return Ok(public.to_string());
    }

    let path = Path::new(trimmed);
    if !path.is_file() {
        return Err(MediaError::NotFound(format!(
            "media file does not exist: {trimmed}"
        )));
    }
    let canonical = std::fs::canonicalize(path)?;
    if !canonical.is_file() {
        return Err(MediaError::NotFound(format!(
            "media file does not exist: {trimmed}"
        )));
    }
    let _ = mime_for_media_path(&canonical)?;
    Ok(normalize_local_player_path(&canonical))
}

#[cfg(any(target_os = "windows", test))]
fn strip_windows_verbatim_prefix_str(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if let Some(unc_tail) = rest
            .strip_prefix(r"UNC\")
            .or_else(|| rest.strip_prefix(r"unc\"))
        {
            return format!(r"\\{unc_tail}");
        }
        return rest.to_owned();
    }
    raw.to_owned()
}

#[cfg(target_os = "windows")]
fn normalize_local_player_path(path: &Path) -> String {
    strip_windows_verbatim_prefix_str(&path.to_string_lossy())
}

#[cfg(not(target_os = "windows"))]
fn normalize_local_player_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn strip_control_chars(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn find_executable(kind: ExternalPlayerKind) -> Option<PathBuf> {
    let names: &[&str] = match (kind, cfg!(target_os = "windows")) {
        (ExternalPlayerKind::Mpv, true) => &["mpv.exe", "mpv.com"],
        (ExternalPlayerKind::Mpv, false) => &["mpv"],
        (ExternalPlayerKind::Vlc, true) => &["vlc.exe"],
        (ExternalPlayerKind::Vlc, false) => &["vlc"],
    };

    if let Some(path_var) = std::env::var_os("PATH") {
        if let Some(found) = find_executable_in_paths(std::env::split_paths(&path_var), names) {
            return Some(found);
        }
    }

    platform_fallback_paths(kind)
        .into_iter()
        .find(|candidate| is_executable_file(candidate))
}

fn find_executable_in_paths<I>(dirs: I, names: &[&str]) -> Option<PathBuf>
where
    I: IntoIterator<Item = PathBuf>,
{
    for dir in dirs {
        for name in names {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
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

fn platform_fallback_paths(kind: ExternalPlayerKind) -> Vec<PathBuf> {
    if cfg!(target_os = "windows") {
        let mut paths = Vec::new();
        match kind {
            ExternalPlayerKind::Mpv => {
                paths.push(PathBuf::from(r"C:\Program Files\mpv\mpv.exe"));
                if let Some(profile) = std::env::var_os("USERPROFILE") {
                    paths.push(PathBuf::from(profile).join(r"scoop\shims\mpv.exe"));
                }
            }
            ExternalPlayerKind::Vlc => {
                paths.push(PathBuf::from(r"C:\Program Files\VideoLAN\VLC\vlc.exe"));
                paths.push(PathBuf::from(
                    r"C:\Program Files (x86)\VideoLAN\VLC\vlc.exe",
                ));
            }
        }
        paths
    } else if cfg!(target_os = "macos") {
        match kind {
            ExternalPlayerKind::Mpv => vec![
                PathBuf::from("/opt/homebrew/bin/mpv"),
                PathBuf::from("/usr/local/bin/mpv"),
                PathBuf::from("/Applications/mpv.app/Contents/MacOS/mpv"),
            ],
            ExternalPlayerKind::Vlc => {
                vec![PathBuf::from("/Applications/VLC.app/Contents/MacOS/VLC")]
            }
        }
    } else {
        match kind {
            ExternalPlayerKind::Mpv => vec![
                PathBuf::from("/usr/bin/mpv"),
                PathBuf::from("/usr/local/bin/mpv"),
            ],
            ExternalPlayerKind::Vlc => vec![
                PathBuf::from("/usr/bin/vlc"),
                PathBuf::from("/usr/local/bin/vlc"),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_launch_args, is_allowed_local_media_url, strip_windows_verbatim_prefix_str,
        ExternalPlayerKind,
    };
    use crate::error::MediaError;

    #[test]
    fn strips_windows_verbatim_drive_and_unc_prefixes() {
        assert_eq!(
            strip_windows_verbatim_prefix_str(r"\\?\C:\Videos\episode 01.mkv"),
            r"C:\Videos\episode 01.mkv"
        );
        assert_eq!(
            strip_windows_verbatim_prefix_str(r"\\?\UNC\nas\media\episode 01.mkv"),
            r"\\nas\media\episode 01.mkv"
        );
        assert_eq!(
            strip_windows_verbatim_prefix_str(r"\\?\unc\nas\media\episode 01.mkv"),
            r"\\nas\media\episode 01.mkv"
        );
        assert_eq!(
            strip_windows_verbatim_prefix_str(r"C:\Videos\episode 01.mkv"),
            r"C:\Videos\episode 01.mkv"
        );
        assert_eq!(
            strip_windows_verbatim_prefix_str("/tmp/episode.mkv"),
            "/tmp/episode.mkv"
        );
    }

    #[test]
    fn accepts_mixed_case_http_schemes_as_urls() {
        for (input, expected) in [
            (
                "HTTPS://example.com/movie.mp4",
                "https://example.com/movie.mp4",
            ),
            (
                "Http://example.com/movie.mp4",
                "http://example.com/movie.mp4",
            ),
            (
                "hTtPs://example.com/movie.mp4",
                "https://example.com/movie.mp4",
            ),
        ] {
            let args = build_launch_args(ExternalPlayerKind::Mpv, input, None, None, None)
                .unwrap_or_else(|err| panic!("{input} should be treated as URL: {err}"));
            assert_eq!(args.last().map(String::as_str), Some(expected));
        }
    }

    #[test]
    fn keeps_local_path_handling_intact() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("episode.mp4");
        std::fs::write(&video, b"not-a-real-video").unwrap();

        let args = build_launch_args(
            ExternalPlayerKind::Mpv,
            &video.to_string_lossy(),
            None,
            None,
            None,
        )
        .expect("local file should launch");
        let target = args.last().unwrap();
        assert!(target.ends_with("episode.mp4"));
        assert!(!target.contains("://"));

        let missing = build_launch_args(
            ExternalPlayerKind::Mpv,
            "/definitely/missing/episode.mp4",
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(matches!(missing, MediaError::NotFound(_)));
    }

    #[cfg(unix)]
    #[test]
    fn find_executable_in_paths_skips_non_executable_candidates() {
        use super::find_executable_in_paths;
        use std::os::unix::fs::PermissionsExt;

        let non_exec_dir = tempfile::tempdir().unwrap();
        let non_exec = non_exec_dir.path().join("mpv");
        std::fs::write(&non_exec, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();

        let exec_dir = tempfile::tempdir().unwrap();
        let executable = exec_dir.path().join("mpv");
        std::fs::write(&executable, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(
            find_executable_in_paths(
                vec![
                    non_exec_dir.path().to_path_buf(),
                    exec_dir.path().to_path_buf(),
                ],
                &["mpv"],
            )
            .as_deref(),
            Some(executable.as_path())
        );
        assert_eq!(
            find_executable_in_paths(vec![non_exec_dir.path().to_path_buf()], &["mpv"]),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reaps_exited_child_process() {
        use super::reap_on_exit;
        use std::process::Command;
        use std::time::{Duration, Instant};

        let child = Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn sh");
        let pid = child.id();
        reap_on_exit(child).expect("reaper handoff should succeed");

        let deadline = Instant::now() + Duration::from_secs(5);
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            assert!(
                Instant::now() < deadline,
                "child {pid} still present in /proc after exit"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn kills_and_reaps_child_when_reaper_channel_is_unavailable() {
        use super::hand_off_or_reap;
        use std::process::Command;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let (tx, rx) = mpsc::channel();
        drop(rx);
        let child = Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .spawn()
            .expect("spawn sh");
        let pid = child.id();

        let err =
            hand_off_or_reap(child, &tx).expect_err("closed reaper channel must fail the handoff");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);

        let deadline = Instant::now() + Duration::from_secs(5);
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            assert!(
                Instant::now() < deadline,
                "child {pid} still present in /proc after failed reaper handoff"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn allowed_local_media_url_requires_matching_origin_host_and_media_path() {
        let origin = "http://127.0.0.1:45678";
        assert!(is_allowed_local_media_url(
            "http://127.0.0.1:45678/stream/token",
            origin
        ));
        assert!(is_allowed_local_media_url(
            "http://127.0.0.1:45678/media/1",
            origin
        ));
        assert!(!is_allowed_local_media_url(
            "http://127.0.0.1:45678@doubleclick.net/stream/token",
            origin
        ));
        assert!(!is_allowed_local_media_url(
            "http://127.0.0.1:45679/stream/token",
            origin
        ));
        assert!(!is_allowed_local_media_url(
            "http://127.0.0.1:45678/admin",
            origin
        ));
    }
}
