//! Bounded in-memory sample history.
//!
//! Backed by a `Vec` rather than a `VecDeque` because the rule engine wants a
//! contiguous `&[MetricSample]` window: evicting the front costs one memmove of
//! a few hundred small structs once per sampling interval, which is cheaper than
//! copying the window on every rule evaluation.

use crate::metrics::{HistoryPoint, MetricSample};

/// Hard ceiling on chart points sent to the UI, regardless of capacity.
pub const MAX_CHART_POINTS: usize = 180;

#[derive(Debug, Clone)]
pub struct MetricHistory {
    samples: Vec<MetricSample>,
    capacity: usize,
}

impl MetricHistory {
    /// Capacity is clamped to at least 2 so that a window always has a chance to
    /// span more than a single point.
    pub fn new(capacity: usize) -> Self {
        Self {
            samples: Vec::new(),
            capacity: capacity.max(2),
        }
    }

    /// Appends a sample, dropping the oldest one when full. Returns `true` if an
    /// eviction happened.
    pub fn push(&mut self, sample: MetricSample) -> bool {
        let evicted = self.samples.len() == self.capacity;
        if evicted {
            self.samples.remove(0);
        }
        self.samples.push(sample);
        evicted
    }

    pub fn samples(&self) -> &[MetricSample] {
        &self.samples
    }

    pub fn latest(&self) -> Option<&MetricSample> {
        self.samples.last()
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Oldest-to-newest points for charting, downsampled by a fixed stride so the
    /// payload stays bounded. The newest point is always included.
    pub fn points(&self, limit: usize) -> Vec<HistoryPoint> {
        let limit = limit.max(1);
        if self.samples.len() <= limit {
            return self.samples.iter().map(HistoryPoint::from).collect();
        }
        let stride = (self.samples.len() as f64 / limit as f64).ceil() as usize;
        let mut points: Vec<HistoryPoint> = self
            .samples
            .iter()
            .step_by(stride.max(1))
            .map(HistoryPoint::from)
            .collect();
        // A stride can skip the newest sample; the chart must end at "now".
        if points.last().map(|p| p.seq) != self.samples.last().map(|s| s.seq) {
            points.push(HistoryPoint::from(self.latest().expect("non-empty")));
        }
        points
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{CpuMetrics, DiskMetrics, MemoryMetrics};

    pub(crate) fn sample(seq: u64) -> MetricSample {
        MetricSample {
            seq,
            captured_at_ms: seq * 1_000,
            interval_ms: 1_000,
            gap_before_ms: 0,
            cpu: CpuMetrics {
                total_usage_pct: 10.0,
                per_core_usage_pct: vec![10.0],
                core_count: 1,
                brand: "Test CPU".into(),
            },
            memory: MemoryMetrics {
                total_bytes: 8 * 1024 * 1024 * 1024,
                used_bytes: 2 * 1024 * 1024 * 1024,
                available_bytes: 6 * 1024 * 1024 * 1024,
                used_pct: 25.0,
                swap_total_bytes: 0,
                swap_used_bytes: 0,
            },
            disks: vec![DiskMetrics {
                label: "System".into(),
                mount_point: "C:".into(),
                file_system: "NTFS".into(),
                kind: "SSD".into(),
                removable: false,
                total_bytes: 1_000,
                free_bytes: 500,
                used_bytes: 500,
            }],
        }
    }

    #[test]
    fn capacity_is_a_hard_bound() {
        let mut history = MetricHistory::new(3);
        for seq in 0..10 {
            history.push(sample(seq));
        }
        assert_eq!(history.len(), 3);
        assert_eq!(history.capacity(), 3);
        // Oldest samples were evicted, newest survive.
        assert_eq!(history.samples().first().unwrap().seq, 7);
        assert_eq!(history.latest().unwrap().seq, 9);
    }

    #[test]
    fn small_capacity_is_raised_to_two() {
        assert_eq!(MetricHistory::new(0).capacity(), 2);
    }

    #[test]
    fn chart_points_stay_bounded_and_end_at_the_newest_sample() {
        let mut history = MetricHistory::new(1_000);
        for seq in 0..1_000 {
            history.push(sample(seq));
        }
        let points = history.points(MAX_CHART_POINTS);
        assert!(points.len() <= MAX_CHART_POINTS + 1, "got {}", points.len());
        assert_eq!(points.last().unwrap().seq, 999);
        // Monotonic, no duplicates, no reordering.
        assert!(points.windows(2).all(|w| w[0].seq < w[1].seq));
    }

    #[test]
    fn short_history_is_returned_verbatim() {
        let mut history = MetricHistory::new(10);
        for seq in 0..4 {
            history.push(sample(seq));
        }
        assert_eq!(history.points(MAX_CHART_POINTS).len(), 4);
    }
}
