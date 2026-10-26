//! Store limits and batching policy.
//!
//! These are product constants, not tuning knobs for the UI. A test may shrink
//! them to exercise a boundary; the running app uses the defaults.

use std::time::Duration;

/// One day of raw samples.
pub const RETENTION_MS: u64 = 24 * 60 * 60 * 1_000;
/// Hard row ceiling. The time window is the promise; this is the guarantee.
pub const MAX_ROWS: u64 = 120_000;
/// A page-level ceiling enforced by SQLite itself. The 24-hour row set should
/// stay well below this; reaching it pauses writes instead of deleting history.
pub const MAX_DB_BYTES: u64 = 64 * 1024 * 1024;
/// Flush at most this often, and this many samples, whichever comes first.
pub const FLUSH_INTERVAL: Duration = Duration::from_secs(15);
pub const FLUSH_SAMPLES: usize = 32;
/// The sampler never blocks on a stalled disk. When this fills, the oldest
/// pending sample is dropped and counted.
pub const QUEUE_CAPACITY: usize = 64;
/// Retention runs every five minutes, not on every batch.
pub const RETENTION_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Chart query ceiling, matching the dashboard contract.
pub const CHART_POINTS: usize = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreConfig {
    pub retention_ms: u64,
    pub max_rows: u64,
    pub max_db_bytes: u64,
    pub flush_interval: Duration,
    pub flush_samples: usize,
    pub queue_capacity: usize,
    pub retention_interval: Duration,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            retention_ms: RETENTION_MS,
            max_rows: MAX_ROWS,
            max_db_bytes: MAX_DB_BYTES,
            flush_interval: FLUSH_INTERVAL,
            flush_samples: FLUSH_SAMPLES,
            queue_capacity: QUEUE_CAPACITY,
            retention_interval: RETENTION_INTERVAL,
        }
    }
}

impl StoreConfig {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.retention_ms = self.retention_ms.max(1_000);
        self.max_rows = self.max_rows.max(1);
        self.max_db_bytes = self.max_db_bytes.max(64 * 1024);
        self.flush_interval = self.flush_interval.max(Duration::from_millis(1));
        self.flush_samples = self.flush_samples.clamp(1, 1_024);
        self.queue_capacity = self.queue_capacity.clamp(1, 4_096);
        self.retention_interval = self.retention_interval.max(Duration::from_millis(1));
        self
    }
}
