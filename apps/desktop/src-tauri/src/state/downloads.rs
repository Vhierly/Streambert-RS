use chrono::Utc;
use streambert_core::privacy::{
    check_and_record_urls, FilterDecision, PrivacyFilter, PrivacyFilterSettings,
};
use streambert_downloads::{
    DownloadError, DownloadJob, DownloadQueueSnapshot, DownloadSettings, EnqueueDownloadRequest,
};
use streambert_media::torrent::{enrich_magnet_uri_with_filter, extract_magnet_network_urls};

use super::AppState;

impl AppState {
    /// Returns the offline download queue snapshot, disk usage metrics, and detected tools.
    pub fn get_downloads_snapshot(
        &self,
    ) -> std::result::Result<DownloadQueueSnapshot, DownloadError> {
        self.downloads.snapshot()
    }

    /// Queues a single HTTP or HLS download job.
    pub fn enqueue_download(
        &self,
        mut req: EnqueueDownloadRequest,
    ) -> std::result::Result<DownloadJob, DownloadError> {
        self.prepare_download_request_for_privacy(&mut req)?;
        self.downloads.enqueue(req)
    }

    /// Queues multiple episode or movie downloads in one batch.
    pub fn enqueue_batch_downloads(
        &self,
        mut reqs: Vec<EnqueueDownloadRequest>,
    ) -> std::result::Result<Vec<DownloadJob>, DownloadError> {
        for req in &mut reqs {
            self.prepare_download_request_for_privacy(req)?;
        }
        self.downloads.enqueue_batch(reqs)
    }

    fn prepare_download_request_for_privacy(
        &self,
        req: &mut EnqueueDownloadRequest,
    ) -> std::result::Result<(), DownloadError> {
        let trimmed = req.url.trim();
        if trimmed.to_ascii_lowercase().starts_with("magnet:?") {
            let privacy = PrivacyFilterSettings::load(&self.storage)?;
            let urls = extract_magnet_network_urls(trimmed);
            if !urls.is_empty() {
                let url_refs: Vec<&str> = urls.iter().map(String::as_str).collect();
                check_and_record_urls(&self.storage, &privacy, &url_refs, Utc::now().timestamp())?;
            }
            req.url = enrich_magnet_uri_with_filter(trimmed, |u| {
                matches!(
                    PrivacyFilter::evaluate_url(&privacy, u),
                    FilterDecision::Allowed
                )
            })
            .map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
            return Ok(());
        }
        self.enforce_privacy_url_download(trimmed)
    }

    /// Pauses an active or queued download while keeping partial `.part` data.
    pub fn pause_download(&self, id: &str) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.pause(id)
    }

    /// Resumes a paused or failed download job.
    pub fn resume_download(&self, id: &str) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.resume(id)
    }

    /// Retries a failed or cancelled download job and increments its retry counter.
    pub fn retry_download(&self, id: &str) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.retry(id)
    }

    /// Cancels a download job and cleans up partial files.
    pub fn cancel_download(&self, id: &str) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.cancel(id)
    }

    /// Removes a download job record and optionally deletes its output file.
    pub fn remove_download(
        &self,
        id: &str,
        delete_file: bool,
    ) -> std::result::Result<(), DownloadError> {
        self.downloads.remove(id, delete_file)
    }

    /// Clears completed and cancelled jobs from the queue list.
    pub fn clear_completed_downloads(&self) -> std::result::Result<usize, DownloadError> {
        self.downloads.clear_completed()
    }

    /// Updates offline download queue settings (folder, 1x-4x concurrency, and disk quota).
    pub fn update_download_settings(
        &self,
        settings: DownloadSettings,
    ) -> std::result::Result<DownloadSettings, DownloadError> {
        self.downloads.update_settings(settings)
    }
}
