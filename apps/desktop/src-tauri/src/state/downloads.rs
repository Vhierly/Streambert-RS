use std::path::PathBuf;

use chrono::Utc;
use streambert_core::privacy::{
    check_and_record_urls, FilterDecision, PrivacyFilter, PrivacyFilterSettings,
};
use streambert_downloads::{
    DownloadError, DownloadJob, DownloadQueueSnapshot, DownloadSettings, DownloadStatus,
    EnqueueDownloadRequest,
};
use streambert_media::torrent::{enrich_magnet_uri_with_filter, extract_magnet_network_urls};

use super::AppState;

impl AppState {
    /// Returns the count of active (`queued` or `downloading`) download jobs.
    pub fn active_download_count(&self) -> std::result::Result<usize, DownloadError> {
        self.downloads.active_download_count()
    }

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

    /// Atomically pauses all queued and downloading jobs.
    pub fn pause_all_downloads(&self) -> std::result::Result<usize, DownloadError> {
        self.downloads.pause_all()
    }

    /// Atomically resumes all paused jobs and triggers scheduling.
    pub fn resume_all_downloads(&self) -> std::result::Result<usize, DownloadError> {
        self.downloads.resume_all()
    }

    /// Atomically retries all failed jobs and triggers scheduling.
    pub fn retry_all_failed_downloads(&self) -> std::result::Result<usize, DownloadError> {
        self.downloads.retry_all_failed()
    }

    /// Promotes a queued download job to the top of the queue.
    pub fn move_download_to_top(
        &self,
        id: &str,
    ) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.move_to_top(id)
    }

    /// Resolves and validates the completed output path for revealing in the OS file manager.
    pub fn resolve_completed_download_path_for_reveal(
        &self,
        id: &str,
    ) -> std::result::Result<PathBuf, DownloadError> {
        let job = self
            .downloads
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;
        if job.status != DownloadStatus::Completed {
            return Err(DownloadError::InvalidInput(format!(
                "cannot open folder for download in '{}' state",
                job.status.as_str()
            )));
        }
        let validated = self
            .validate_local_media_path(&job.output_path)
            .map_err(|err| DownloadError::InvalidInput(err.to_string()))?;
        Ok(strip_verbatim_for_explorer(validated))
    }

    /// Opens the OS file manager highlighting the completed download file.
    pub fn open_download_folder(&self, id: &str) -> std::result::Result<(), DownloadError> {
        let clean_path = self.resolve_completed_download_path_for_reveal(id)?;
        #[cfg(target_os = "windows")]
        {
            std::process::Command::new("explorer.exe")
                .arg("/select,")
                .arg(&clean_path)
                .spawn()?;
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg("-R")
                .arg("--")
                .arg(&clean_path)
                .spawn()?;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let parent = clean_path.parent().ok_or_else(|| {
                DownloadError::InvalidInput(
                    "download output path has no parent directory".to_owned(),
                )
            })?;
            std::process::Command::new("xdg-open").arg(parent).spawn()?;
        }
        Ok(())
    }

    /// Updates offline download queue settings (folder, 1x-4x concurrency, and disk quota).
    pub fn update_download_settings(
        &self,
        settings: DownloadSettings,
    ) -> std::result::Result<DownloadSettings, DownloadError> {
        self.downloads.update_settings(settings)
    }
}

#[cfg(target_os = "windows")]
fn strip_verbatim_for_explorer(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        if let Some(unc) = stripped.strip_prefix(r"UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        return PathBuf::from(stripped);
    }
    path
}

#[cfg(not(target_os = "windows"))]
fn strip_verbatim_for_explorer(path: PathBuf) -> PathBuf {
    path
}
