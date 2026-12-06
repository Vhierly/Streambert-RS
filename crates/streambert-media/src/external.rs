use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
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
    let validated_target = validate_playback_target(target)?;
    let start = start_secs
        .filter(|s| s.is_finite() && *s > 1.0)
        .map(|s| s.floor() as u64);
    let clean_title = title.map(strip_control_chars).filter(|t| !t.is_empty());
    let clean_referer = referer
        .map(strip_control_chars)
        .filter(|r| r.starts_with("https://") || r.starts_with("http://"));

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
    let executable = find_executable(kind).ok_or_else(|| {
        let label = match kind {
            ExternalPlayerKind::Mpv => "mpv",
            ExternalPlayerKind::Vlc => "vlc",
        };
        MediaError::Process(format!("{label} executable was not found on this system"))
    })?;

    let args = build_launch_args(kind, target, start_secs, title, referer)?;
    Command::new(executable)
        .args(args)
        .spawn()
        .map_err(|err| MediaError::Process(err.to_string()))?;

    Ok(())
}

fn validate_playback_target(raw: &str) -> Result<String> {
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

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = Url::parse(trimmed).map_err(|err| MediaError::InvalidUrl(err.to_string()))?;
        return Ok(parsed.to_string());
    }

    let path = Path::new(trimmed);
    if !path.is_file() {
        return Err(MediaError::NotFound(format!(
            "media file does not exist: {trimmed}"
        )));
    }
    let _ = mime_for_media_path(path)?;
    Ok(trimmed.to_owned())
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
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    platform_fallback_paths(kind)
        .into_iter()
        .find(|candidate| candidate.is_file())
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
