use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::error::{DownloadError, Result};

/// Default TTL before cached directory usage triggers a background filesystem refresh.
pub const DEFAULT_DIR_USAGE_TTL: Duration = Duration::from_secs(5);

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
            if meta.file_type().is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    continue;
                }
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Async-safe wrapper around [`calculate_dir_usage`] that offloads directory traversal.
pub async fn calculate_dir_usage_async(dir: PathBuf) -> u64 {
    tokio::task::spawn_blocking(move || calculate_dir_usage(&dir))
        .await
        .unwrap_or(0)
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

#[derive(Clone, Copy)]
struct DirSnapshot {
    baseline_bytes: u64,
    measured_at: Instant,
    snapshot_added: u64,
    snapshot_removed: u64,
}

struct TrackedDirState {
    generation: u64,
    snapshot: Option<DirSnapshot>,
    refresh_in_flight: bool,
}

struct RefreshInFlightGuard<'a> {
    dir: &'a TrackedDir,
}

impl Drop for RefreshInFlightGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.dir.state.lock() {
            state.refresh_in_flight = false;
        }
        self.dir.refresh_notify.notify_waiters();
    }
}

#[cfg(test)]
type RefreshScanTestHook = Box<dyn FnOnce() + Send>;

#[cfg(test)]
static REFRESH_SCAN_TEST_HOOK: Mutex<Option<RefreshScanTestHook>> = Mutex::new(None);

#[cfg(test)]
fn run_refresh_scan_test_hook() {
    if let Ok(mut hook) = REFRESH_SCAN_TEST_HOOK.lock() {
        if let Some(hook) = hook.take() {
            hook();
        }
    }
}

#[cfg(not(test))]
fn run_refresh_scan_test_hook() {}

pub(crate) type QuotaClock = Arc<dyn Fn() -> Instant + Send + Sync>;

fn system_clock() -> QuotaClock {
    Arc::new(Instant::now)
}

/// Shared TTL-cached disk usage handle for a single download directory with atomic chunk deltas.
pub struct TrackedDir {
    dir: PathBuf,
    ttl_millis: Arc<AtomicU64>,
    scan_count: Arc<AtomicU64>,
    total_added: AtomicU64,
    total_removed: AtomicU64,
    state: Mutex<TrackedDirState>,
    refresh_notify: Notify,
    clock: QuotaClock,
}

impl TrackedDir {
    fn new(
        dir: PathBuf,
        ttl_millis: Arc<AtomicU64>,
        scan_count: Arc<AtomicU64>,
        clock: QuotaClock,
    ) -> Self {
        Self {
            dir,
            ttl_millis,
            scan_count,
            total_added: AtomicU64::new(0),
            total_removed: AtomicU64::new(0),
            state: Mutex::new(TrackedDirState {
                generation: 0,
                snapshot: None,
                refresh_in_flight: false,
            }),
            refresh_notify: Notify::new(),
            clock,
        }
    }

    fn ttl(&self) -> Duration {
        Duration::from_millis(self.ttl_millis.load(Ordering::Relaxed))
    }

    fn now(&self) -> Instant {
        (self.clock)()
    }

    fn is_fresh(&self, measured_at: Instant) -> bool {
        self.now().saturating_duration_since(measured_at) < self.ttl()
    }

    fn estimate_from_snapshot(&self, snap: &DirSnapshot) -> u64 {
        let added = self
            .total_added
            .load(Ordering::Acquire)
            .saturating_sub(snap.snapshot_added);
        let removed = self
            .total_removed
            .load(Ordering::Acquire)
            .saturating_sub(snap.snapshot_removed);
        snap.baseline_bytes
            .saturating_add(added)
            .saturating_sub(removed)
    }

    /// Records bytes written into this directory so cached estimates stay current without re-scanning.
    pub fn record_written(&self, bytes: u64) {
        if bytes > 0 {
            self.total_added.fetch_add(bytes, Ordering::Release);
        }
    }

    /// Records bytes removed or truncated from this directory so reclaimed space is reflected immediately.
    pub fn record_reclaimed(&self, bytes: u64) {
        if bytes > 0 {
            self.total_removed.fetch_add(bytes, Ordering::Release);
        }
    }

    /// Invalidates the cached directory baseline so the next read triggers a fresh filesystem scan.
    pub fn invalidate(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.generation = state.generation.saturating_add(1);
            state.snapshot = None;
        }
    }

    /// Returns the estimated directory usage, refreshing from disk at most once per TTL interval.
    pub async fn usage_async(&self) -> u64 {
        let gen = loop {
            let notified = {
                let Ok(mut state) = self.state.lock() else {
                    return calculate_dir_usage_async(self.dir.clone()).await;
                };
                if let Some(snap) = state.snapshot {
                    if self.is_fresh(snap.measured_at) || state.refresh_in_flight {
                        return self.estimate_from_snapshot(&snap);
                    }
                    state.refresh_in_flight = true;
                    break state.generation;
                }
                if state.refresh_in_flight {
                    Some(self.refresh_notify.notified())
                } else {
                    state.refresh_in_flight = true;
                    break state.generation;
                }
            };

            if let Some(notified) = notified {
                tokio::pin!(notified);
                notified.as_mut().enable();
                // Re-check after enable() so a finished or cancelled leader never strands this waiter.
                let mut should_wait = false;
                if let Ok(state) = self.state.lock() {
                    if let Some(snap) = state.snapshot {
                        if self.is_fresh(snap.measured_at) || state.refresh_in_flight {
                            return self.estimate_from_snapshot(&snap);
                        }
                    }
                    should_wait = state.refresh_in_flight;
                }
                if should_wait {
                    notified.await;
                }
            }
        };

        let _in_flight_guard = RefreshInFlightGuard { dir: self };
        self.scan_count.fetch_add(1, Ordering::Relaxed);
        run_refresh_scan_test_hook();
        let measured = calculate_dir_usage_async(self.dir.clone()).await;
        // Sample counters after the scan: writes/removals racing the scan may already be
        // reflected in `measured`, so excluding them from the post-snapshot delta prevents
        // double-counting on the next estimate.
        let snap_added = self.total_added.load(Ordering::Acquire);
        let snap_removed = self.total_removed.load(Ordering::Acquire);
        let snap = DirSnapshot {
            baseline_bytes: measured,
            measured_at: self.now(),
            snapshot_added: snap_added,
            snapshot_removed: snap_removed,
        };

        if let Ok(mut state) = self.state.lock() {
            if state.generation == gen {
                state.snapshot = Some(snap);
            }
        }
        self.estimate_from_snapshot(&snap)
    }

    /// Performs an unconditional recursive directory scan and updates the cached baseline.
    pub async fn refresh_usage_async(&self) -> u64 {
        let gen = self.state.lock().map(|state| state.generation).unwrap_or(0);
        self.scan_count.fetch_add(1, Ordering::Relaxed);
        run_refresh_scan_test_hook();
        let measured = calculate_dir_usage_async(self.dir.clone()).await;
        let snap_added = self.total_added.load(Ordering::Acquire);
        let snap_removed = self.total_removed.load(Ordering::Acquire);
        if let Ok(mut state) = self.state.lock() {
            if state.generation == gen {
                state.snapshot = Some(DirSnapshot {
                    baseline_bytes: measured,
                    measured_at: self.now(),
                    snapshot_added: snap_added,
                    snapshot_removed: snap_removed,
                });
            }
        }
        measured
    }

    /// Synchronously returns the cached directory usage, scanning the directory if expired or cold.
    pub fn cached_usage_sync(&self) -> u64 {
        let gen = match self.state.lock() {
            Ok(state) => {
                if let Some(snap) = state.snapshot {
                    if self.is_fresh(snap.measured_at) {
                        return self.estimate_from_snapshot(&snap);
                    }
                }
                state.generation
            }
            Err(_) => return calculate_dir_usage(&self.dir),
        };
        self.scan_count.fetch_add(1, Ordering::Relaxed);
        let measured = calculate_dir_usage(&self.dir);
        let snap_added = self.total_added.load(Ordering::Acquire);
        let snap_removed = self.total_removed.load(Ordering::Acquire);
        if let Ok(mut state) = self.state.lock() {
            if state.generation == gen {
                state.snapshot = Some(DirSnapshot {
                    baseline_bytes: measured,
                    measured_at: self.now(),
                    snapshot_added: snap_added,
                    snapshot_removed: snap_removed,
                });
            }
        }
        measured
    }

    /// Synchronously performs an unconditional recursive directory scan and updates the cache.
    pub fn refresh_usage_sync(&self) -> u64 {
        let gen = self.state.lock().map(|state| state.generation).unwrap_or(0);
        self.scan_count.fetch_add(1, Ordering::Relaxed);
        let measured = calculate_dir_usage(&self.dir);
        let snap_added = self.total_added.load(Ordering::Acquire);
        let snap_removed = self.total_removed.load(Ordering::Acquire);
        if let Ok(mut state) = self.state.lock() {
            if state.generation == gen {
                state.snapshot = Some(DirSnapshot {
                    baseline_bytes: measured,
                    measured_at: self.now(),
                    snapshot_added: snap_added,
                    snapshot_removed: snap_removed,
                });
            }
        }
        measured
    }
}

/// Coordinates shared [`TrackedDir`] instances and scan metrics across download workers.
pub struct DirUsageTracker {
    ttl_millis: Arc<AtomicU64>,
    scan_count: Arc<AtomicU64>,
    dirs: Mutex<HashMap<PathBuf, Arc<TrackedDir>>>,
    clock: Mutex<QuotaClock>,
}

impl Default for DirUsageTracker {
    fn default() -> Self {
        Self::new(DEFAULT_DIR_USAGE_TTL)
    }
}

impl DirUsageTracker {
    /// Creates a new tracker whose cached directory baselines expire after `ttl`.
    pub fn new(ttl: Duration) -> Self {
        let millis = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        Self {
            ttl_millis: Arc::new(AtomicU64::new(millis)),
            scan_count: Arc::new(AtomicU64::new(0)),
            dirs: Mutex::new(HashMap::new()),
            clock: Mutex::new(system_clock()),
        }
    }

    /// Updates the cache TTL used by existing and future tracked directories.
    pub fn set_ttl(&self, ttl: Duration) {
        let millis = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        self.ttl_millis.store(millis, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn set_clock(&self, clock: QuotaClock) {
        if let Ok(mut guard) = self.clock.lock() {
            *guard = clock;
        }
    }

    fn current_clock(&self) -> QuotaClock {
        self.clock
            .lock()
            .map(|guard| Arc::clone(&*guard))
            .unwrap_or_else(|_| system_clock())
    }

    /// Returns the total number of full recursive filesystem scans executed via this tracker.
    pub fn scan_count(&self) -> u64 {
        self.scan_count.load(Ordering::Relaxed)
    }

    /// Returns the shared [`TrackedDir`] handle for `dir`, creating one on first access.
    pub fn track_dir(&self, dir: &Path) -> Arc<TrackedDir> {
        let normalized: PathBuf = dir.components().collect();
        let key = crate::manager::normalize_for_prefix_cmp(&normalized);
        let clock = self.current_clock();
        if let Ok(mut dirs) = self.dirs.lock() {
            if let Some(existing) = dirs.get(&key) {
                return Arc::clone(existing);
            }
            let tracked = Arc::new(TrackedDir::new(
                key.clone(),
                Arc::clone(&self.ttl_millis),
                Arc::clone(&self.scan_count),
                clock,
            ));
            dirs.insert(key, Arc::clone(&tracked));
            return tracked;
        }
        Arc::new(TrackedDir::new(
            key,
            Arc::clone(&self.ttl_millis),
            Arc::clone(&self.scan_count),
            clock,
        ))
    }

    /// Invalidates all tracked directory snapshots in place without detaching active worker handles.
    pub fn invalidate(&self) {
        if let Ok(dirs) = self.dirs.lock() {
            for tracked in dirs.values() {
                tracked.invalidate();
            }
        }
    }

    /// Synchronously returns cached usage for `dir`, refreshing if cold or expired.
    pub fn cached_usage_sync(&self, dir: &Path) -> u64 {
        self.track_dir(dir).cached_usage_sync()
    }

    /// Synchronously performs a fresh recursive scan for `dir` and updates the cached baseline.
    pub fn refresh_usage_sync(&self, dir: &Path) -> u64 {
        self.track_dir(dir).refresh_usage_sync()
    }

    /// Returns estimated usage for `dir`, refreshing from disk at most once per TTL interval.
    pub async fn usage_async(&self, dir: &Path) -> u64 {
        self.track_dir(dir).usage_async().await
    }

    /// Performs an unconditional async scan for `dir` and updates the cached baseline.
    pub async fn refresh_usage_async(&self, dir: &Path) -> u64 {
        self.track_dir(dir).refresh_usage_async().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_tracker_ttl_and_atomic_deltas_bound_scans() {
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::write(temp.path().join("seed.bin"), vec![0u8; 1024]).expect("seed");

        let now = Arc::new(Mutex::new(Instant::now()));
        let now_cb = Arc::clone(&now);
        let tracker = DirUsageTracker::new(Duration::from_millis(80));
        tracker.set_clock(Arc::new(move || *now_cb.lock().expect("clock")));
        let tracked = tracker.track_dir(temp.path());

        assert_eq!(tracked.usage_async().await, 1024);
        assert_eq!(tracker.scan_count(), 1);

        // Simulate multiple 512 KiB writes within the TTL window.
        for _ in 0..8 {
            tracked.record_written(512 * 1024);
            let used = tracked.usage_async().await;
            assert!(used >= 1024 + 512 * 1024);
        }
        assert_eq!(tracked.usage_async().await, 1024 + 8 * 512 * 1024);
        assert_eq!(
            tracker.scan_count(),
            1,
            "writes within TTL must not trigger additional recursive scans"
        );

        // Advance past TTL and verify exactly one refresh runs.
        {
            let mut clock = now.lock().expect("clock");
            *clock += Duration::from_millis(81);
        }
        assert_eq!(tracked.usage_async().await, 1024);
        assert_eq!(tracker.scan_count(), 2);
    }

    #[tokio::test]
    async fn test_tracker_refresh_does_not_double_count_write_during_scan() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tracker = Arc::new(DirUsageTracker::new(Duration::from_secs(10)));
        let tracked = tracker.track_dir(temp.path());
        let path = temp.path().join("race.bin");
        let tracked_for_hook = Arc::clone(&tracked);
        let path_for_hook = path.clone();
        *REFRESH_SCAN_TEST_HOOK.lock().unwrap() = Some(Box::new(move || {
            // Simulate a download writing while the scan is in flight: the bytes are on disk
            // (and therefore reflected in `measured`) and also recorded in the live counters.
            std::fs::write(&path_for_hook, vec![7u8; 4096]).expect("write race file");
            tracked_for_hook.record_written(4096);
        }));

        let measured = tracked.refresh_usage_async().await;
        assert_eq!(measured, 4096);
        // Cached estimate must equal the scan baseline, not baseline + the same 4096 twice.
        assert_eq!(tracked.usage_async().await, 4096);
    }

    #[tokio::test]
    async fn test_tracker_reclaimed_prevents_double_counting_on_truncate() {
        let temp = tempfile::tempdir().expect("tempdir");
        let part = temp.path().join("file.mp4.part");
        std::fs::write(&part, vec![1u8; 4096]).expect("write part");

        let tracker = DirUsageTracker::new(Duration::from_secs(10));
        let tracked = tracker.track_dir(temp.path());

        // Warm cache sees 4096 bytes.
        assert_eq!(tracked.usage_async().await, 4096);
        // Simulate truncating the .part file and accounting for reclaimed bytes.
        std::fs::write(&part, b"").expect("truncate part");
        tracked.record_reclaimed(4096);
        tracked.record_written(2048);
        assert_eq!(tracked.usage_async().await, 2048);

        // Cold cache after invalidation also handles reclaimed bytes cleanly.
        tracked.invalidate();
        std::fs::write(&part, vec![2u8; 1024]).expect("rewrite part");
        assert_eq!(tracked.usage_async().await, 1024);
        assert_eq!(tracker.scan_count(), 2);
    }

    #[tokio::test]
    async fn test_tracker_concurrent_usage_coalesces_cold_scans() {
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::write(temp.path().join("a.bin"), vec![0u8; 2048]).expect("seed");

        let tracker = Arc::new(DirUsageTracker::new(Duration::from_secs(5)));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let t = Arc::clone(&tracker);
            let p = temp.path().to_path_buf();
            handles.push(tokio::spawn(async move { t.usage_async(&p).await }));
        }

        for h in handles {
            assert_eq!(h.await.expect("join"), 2048);
        }
        assert_eq!(
            tracker.scan_count(),
            1,
            "concurrent cold callers should coalesce into a single scan"
        );
    }

    #[tokio::test]
    async fn test_tracker_invalidate_preserves_existing_handles() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tracker = DirUsageTracker::new(Duration::from_secs(60));
        let tracked = tracker.track_dir(temp.path());

        assert_eq!(tracked.usage_async().await, 0);
        assert_eq!(tracker.scan_count(), 1);

        std::fs::write(temp.path().join("new.bin"), vec![7u8; 512]).expect("write");
        assert_eq!(tracked.usage_async().await, 0);

        tracker.invalidate();
        assert_eq!(tracked.usage_async().await, 512);
        assert_eq!(tracker.scan_count(), 2);
    }

    #[cfg(windows)]
    fn create_dir_link(target: &Path, link: &Path) -> bool {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success() && link.exists())
            .unwrap_or(false)
    }

    #[cfg(unix)]
    fn create_dir_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[test]
    fn test_calculate_dir_usage_does_not_follow_directory_links() {
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::write(temp.path().join("real.bin"), vec![0u8; 1024]).expect("write");
        let sub = temp.path().join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir");
        std::fs::write(sub.join("nested.bin"), vec![0u8; 512]).expect("write nested");

        let loop_path = temp.path().join("loop");
        assert!(
            create_dir_link(temp.path(), &loop_path),
            "test environment cannot create directory links"
        );

        assert_eq!(calculate_dir_usage(temp.path()), 1536);
    }

    #[cfg(windows)]
    #[test]
    fn test_track_dir_normalizes_case_and_separators_on_windows() {
        let tracker = DirUsageTracker::new(Duration::from_secs(5));
        let a = tracker.track_dir(Path::new(r"C:\StreambertTest\Downloads"));
        let b = tracker.track_dir(Path::new(r"c:\streamberttest\downloads"));
        let c = tracker.track_dir(Path::new(r"C:/StreambertTest/Downloads"));
        assert!(Arc::ptr_eq(&a, &b));
        assert!(Arc::ptr_eq(&a, &c));
    }
}
