use std::path::Path;

use crate::error::{DownloadError, Result};

/// Recursively calculates total bytes used inside `dir`, ignoring missing directories.
pub fn calculate_dir_usage(dir: &Path) -> u64 {
    if !dir.exists() {
        return 0;
    }
    let mut total: u64 = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Checks whether adding `additional_bytes` stays within `quota_bytes`.
pub fn check_quota_allows(
    disk_used_bytes: u64,
    additional_bytes: u64,
    quota_bytes: Option<u64>,
) -> Result<()> {
    if let Some(limit) = quota_bytes {
        if disk_used_bytes.saturating_add(additional_bytes) > limit {
            return Err(DownloadError::QuotaExceeded {
                required_bytes: additional_bytes,
                available_bytes: limit.saturating_sub(disk_used_bytes),
            });
        }
    }
    Ok(())
}
