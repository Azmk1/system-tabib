//! Stored sample shape. The full [`MetricSample`] is kept as JSON so the
//! documented wire contract can evolve without losing the raw observation; the
//! numeric columns are the chart projection.

use doctor_core::{HistoryPoint, MetricSample};

#[derive(Debug, Clone, PartialEq)]
pub struct StoredSample {
    pub sample: MetricSample,
    pub interval_ms: u64,
    pub gap_before_ms: u64,
}

impl StoredSample {
    pub fn new(sample: MetricSample, interval_ms: u64, gap_before_ms: u64) -> Self {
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
