use streambert_downloads::{
    DownloadError, DownloadJob, DownloadQueueSnapshot, DownloadSettings, EnqueueDownloadRequest,
};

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
        req: EnqueueDownloadRequest,
    ) -> std::result::Result<DownloadJob, DownloadError> {
        self.enforce_privacy_url_download(&req.url)?;
        self.downloads.enqueue(req)
    }

    /// Queues multiple episode or movie downloads in one batch.
    pub fn enqueue_batch_downloads(
        &self,
        reqs: Vec<EnqueueDownloadRequest>,
    ) -> std::result::Result<Vec<DownloadJob>, DownloadError> {
        for req in &reqs {
            self.enforce_privacy_url_download(&req.url)?;
        }
        self.downloads.enqueue_batch(reqs)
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
