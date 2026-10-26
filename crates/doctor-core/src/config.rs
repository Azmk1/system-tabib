use serde::{Deserialize, Serialize};

/// Below this the CPU usage deltas get noisy and we start costing more than we
/// measure.
pub const MIN_INTERVAL_MS: u64 = 500;
/// Anything slower than this makes the "sustained" rules blind to short events.
pub const MAX_INTERVAL_MS: u64 = 30_000;
pub const DEFAULT_INTERVAL_MS: u64 = 1_000;

pub const MIN_HISTORY_CAPACITY: usize = 30;
pub const MAX_HISTORY_CAPACITY: usize = 3_600;
pub const DEFAULT_HISTORY_CAPACITY: usize = 300;

/// How the sampler is configured. Every value is clamped on the way in so a bad
/// command from the UI can never make the sampler hammer the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorConfig {
    pub interval_ms: u64,
    /// Number of samples kept in the ring buffer. Bounded by construction:
    /// memory use is `capacity * sizeof(sample)`, never more.
    pub history_capacity: usize,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            interval_ms: DEFAULT_INTERVAL_MS,
            history_capacity: DEFAULT_HISTORY_CAPACITY,
        }
    }
}

impl MonitorConfig {
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            interval_ms: self.interval_ms.clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS),
            history_capacity: self
                .history_capacity
                .clamp(MIN_HISTORY_CAPACITY, MAX_HISTORY_CAPACITY),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_is_clamped_to_safe_bounds() {
        let too_fast = MonitorConfig {
            interval_ms: 5,
            ..MonitorConfig::default()
        }
        .sanitized();
        assert_eq!(too_fast.interval_ms, MIN_INTERVAL_MS);

        let too_slow = MonitorConfig {
            interval_ms: 999_999,
            ..MonitorConfig::default()
        }
        .sanitized();
        assert_eq!(too_slow.interval_ms, MAX_INTERVAL_MS);
    }

    #[test]
    fn history_capacity_is_clamped() {
        let cfg = MonitorConfig {
            history_capacity: 0,
            ..MonitorConfig::default()
        }
        .sanitized();
        assert_eq!(cfg.history_capacity, MIN_HISTORY_CAPACITY);
    }
}
