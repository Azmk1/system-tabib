//! Stored sample envelope. The sample already carries the requested interval
//! and the gap before it; the envelope keeps the store API explicit and lets
//! callers construct storage rows without mutating the observable sample.

use doctor_core::{HistoryPoint, MetricSample};

#[derive(Debug, Clone, PartialEq)]
pub struct StoredSample {
    pub sample: MetricSample,
    pub interval_ms: u64,
    pub gap_before_ms: u64,
}

impl StoredSample {
    pub fn new(mut sample: MetricSample, interval_ms: u64, gap_before_ms: u64) -> Self {
        // Keep the wire sample self-describing when a caller constructs a row
        // directly (tests, migration, tooling).
        sample.interval_ms = interval_ms;
        sample.gap_before_ms = gap_before_ms;
        Self {
            sample,
            interval_ms,
            gap_before_ms,
        }
    }

    pub fn point(&self) -> HistoryPoint {
        HistoryPoint::from(&self.sample)
    }
}
