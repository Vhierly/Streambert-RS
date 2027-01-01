use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use crate::http_dl::ControlSignal;

const MAX_BURST_BYTES: f64 = 32_768.0;

struct BucketState {
    limit_bps: u64,
    tokens: f64,
    last_refill: Instant,
}

fn burst_capacity(limit_bps: u64) -> f64 {
    if limit_bps == 0 {
        return 0.0;
    }
    (limit_bps as f64 * 0.1)
        .clamp(1.0, MAX_BURST_BYTES)
        .min(limit_bps as f64)
}

/// Shared async token-bucket rate limiter that responds promptly to control signals and live limit updates.
pub struct BandwidthLimiter {
    state: Mutex<BucketState>,
    limit_tx: watch::Sender<u64>,
}

impl BandwidthLimiter {
    /// Creates a new limiter with an optional bytes-per-second cap (`None` or `Some(0)` = unlimited).
    pub fn new(limit_bps: Option<u64>) -> Self {
        let limit = limit_bps.unwrap_or(0);
        let (limit_tx, _) = watch::channel(limit);
        Self {
            state: Mutex::new(BucketState {
                limit_bps: limit,
                tokens: burst_capacity(limit),
                last_refill: Instant::now(),
            }),
            limit_tx,
        }
    }

    /// Creates an unlimited [`BandwidthLimiter`].
    pub fn unlimited() -> Self {
        Self::new(None)
    }

    /// Returns the active rate limit in bytes per second, or `None` if unlimited.
    pub fn limit_bps(&self) -> Option<u64> {
        let val = *self.limit_tx.borrow();
        if val == 0 {
            None
        } else {
            Some(val)
        }
    }

    /// Updates the rate limit dynamically and wakes any sleeping workers.
    pub fn set_limit_bps(&self, limit_bps: Option<u64>) {
        let new_limit = limit_bps.unwrap_or(0);
        if let Ok(mut guard) = self.state.lock() {
            guard.limit_bps = new_limit;
            guard.tokens = guard.tokens.min(burst_capacity(new_limit));
            guard.last_refill = Instant::now();
        }
        let _ = self.limit_tx.send(new_limit);
    }

    /// Subscribes to live rate limit changes (`0` means unlimited).
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.limit_tx.subscribe()
    }

    /// Acquires `bytes` worth of tokens, returning `Some(ControlSignal)` immediately if paused or cancelled.
    pub async fn acquire(
        &self,
        bytes: u64,
        signal_rx: &mut watch::Receiver<ControlSignal>,
    ) -> Option<ControlSignal> {
        if *self.limit_tx.borrow() == 0 || bytes == 0 {
            let sig = *signal_rx.borrow();
            return if sig == ControlSignal::Run {
                None
            } else {
                Some(sig)
            };
        }

        let mut limit_rx = self.limit_tx.subscribe();
        let _ = *limit_rx.borrow_and_update();
        let mut signal_open = true;
        let mut remaining = bytes as f64;

        loop {
            let sig = *signal_rx.borrow();
            if sig != ControlSignal::Run {
                return Some(sig);
            }

            let wait = {
                let Ok(mut guard) = self.state.lock() else {
                    return None;
                };
                if guard.limit_bps == 0 {
                    return None;
                }
                let now = Instant::now();
                let elapsed = now
                    .saturating_duration_since(guard.last_refill)
                    .as_secs_f64();
                let cap = burst_capacity(guard.limit_bps);
                guard.tokens = (guard.tokens + elapsed * guard.limit_bps as f64).min(cap);
                guard.last_refill = now;

                if guard.tokens >= remaining {
                    guard.tokens -= remaining;
                    return None;
                }

                if guard.tokens > 0.0 {
                    remaining -= guard.tokens;
                    guard.tokens = 0.0;
                }

                let step = remaining.min(cap).max(1.0);
                Duration::from_secs_f64((step / guard.limit_bps as f64).max(0.001))
            };

            tokio::select! {
                biased;
                res = signal_rx.changed(), if signal_open => {
                    if res.is_err() {
                        signal_open = false;
                    }
                }
                res = limit_rx.changed() => {
                    if res.is_ok() {
                        let _ = *limit_rx.borrow_and_update();
                    }
                }
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn test_unlimited_returns_immediately() {
        let limiter = BandwidthLimiter::unlimited();
        let (_tx, mut rx) = watch::channel(ControlSignal::Run);
        let start = Instant::now();
        let sig = limiter.acquire(1_000_000, &mut rx).await;
        assert_eq!(sig, None);
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn test_rate_limited_pacing_accuracy() {
        // 50 KiB/s; initial burst is min(5120, 32768) = 5120 bytes.
        // Acquiring 20480 bytes needs ~15360 bytes refilled -> ~0.30s.
        let limiter = BandwidthLimiter::new(Some(50 * 1024));
        let (_tx, mut rx) = watch::channel(ControlSignal::Run);
        let start = Instant::now();
        for _ in 0..4 {
            assert_eq!(limiter.acquire(5 * 1024, &mut rx).await, None);
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(180),
            "expected throttled duration >= 180ms, got {elapsed:?}"
        );
        assert!(
            elapsed <= Duration::from_secs(1),
            "expected throttled duration <= 1s, got {elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn test_acquire_interrupts_promptly_on_pause_or_cancel() {
        let limiter = BandwidthLimiter::new(Some(1024)); // 1 KiB/s
        let (tx, mut rx) = watch::channel(ControlSignal::Run);
        // Drain initial burst first.
        assert_eq!(limiter.acquire(1024, &mut rx).await, None);

        let sleeper = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = tx.send(ControlSignal::Pause);
        });

        let start = Instant::now();
        let sig = limiter.acquire(10 * 1024, &mut rx).await;
        let elapsed = start.elapsed();
        sleeper.await.expect("signal task");

        assert_eq!(sig, Some(ControlSignal::Pause));
        assert_eq!(elapsed, Duration::from_millis(40));
    }

    #[tokio::test(start_paused = true)]
    async fn test_acquire_wakes_when_limit_removed_dynamically() {
        let limiter = std::sync::Arc::new(BandwidthLimiter::new(Some(1024)));
        let (_tx, mut rx) = watch::channel(ControlSignal::Run);
        assert_eq!(limiter.acquire(1024, &mut rx).await, None);

        let limiter_bg = std::sync::Arc::clone(&limiter);
        let updater = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            limiter_bg.set_limit_bps(None);
        });

        let start = Instant::now();
        let sig = limiter.acquire(50 * 1024, &mut rx).await;
        let elapsed = start.elapsed();
        updater.await.expect("updater task");

        assert_eq!(sig, None);
        assert_eq!(elapsed, Duration::from_millis(40));
    }
}
