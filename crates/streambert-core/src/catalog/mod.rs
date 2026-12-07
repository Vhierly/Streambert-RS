pub mod anilist;
pub mod tmdb;

use std::time::Duration;

pub(crate) fn parse_retry_after(headers: &reqwest::header::HeaderMap, attempt: usize) -> Duration {
    if let Some(secs) = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Duration::from_secs(secs.min(3));
    }
    Duration::from_millis(250 * (attempt as u64 + 1))
}
