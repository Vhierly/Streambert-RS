use std::path::{Path, PathBuf};

use streambert_media::ffmpeg::resolve_ffmpeg_path;

use crate::types::DownloadToolsStatus;

/// Detects local `ffmpeg` and `yt-dlp` binaries across app data, `PATH`, and OS defaults.
pub fn detect_download_tools(app_data_dir: &Path) -> DownloadToolsStatus {
    let ffmpeg = resolve_ffmpeg_path(app_data_dir);
    let search_dirs = build_yt_dlp_search_dirs(app_data_dir);
    let yt_dlp = detect_yt_dlp_in_dirs(&search_dirs);

    DownloadToolsStatus {
        ffmpeg_available: ffmpeg.is_some(),
        ffmpeg_path: ffmpeg.map(|p| p.to_string_lossy().into_owned()),
        yt_dlp_available: yt_dlp.is_some(),
        yt_dlp_path: yt_dlp.map(|p| p.to_string_lossy().into_owned()),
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

/// Searches the provided directories in order for a `yt-dlp` binary.
pub fn detect_yt_dlp_in_dirs(dirs: &[PathBuf]) -> Option<PathBuf> {
    let exe_name = if cfg!(target_os = "windows") {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };

    for dir in dirs {
        let candidate = dir.join(exe_name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn build_yt_dlp_search_dirs(app_data_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    dirs.push(app_data_dir.join("bin"));

    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            dirs.push(PathBuf::from(&local_app_data).join("Microsoft/WinGet/Links"));
            dirs.push(PathBuf::from(&local_app_data).join("Programs/yt-dlp"));
        }
        if let Ok(user_profile) = std::env::var("USERPROFILE") {
            dirs.push(PathBuf::from(&user_profile).join("scoop/shims"));
        }
        dirs.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin"));
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join(".local/bin"));
        }
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/bin"));
    }

    dirs
}
