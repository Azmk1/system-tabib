//! Deterministic scenario builder.
//!
//! This is **test scaffolding** — synthetic samples that make rule behaviour
//! reproducible. The running application never uses it; every number shown in the
//! UI comes from `doctor_platform::SysCollector`. Exposed as a public module so
//! unit tests, integration tests and examples can share one implementation.

use crate::metrics::{CpuMetrics, DiskMetrics, MemoryMetrics, MetricSample};

const T0_MS: u64 = 1_700_000_000_000;
const GIB: u64 = 1024 * 1024 * 1024;

/// `(sample index, total bytes, used percent) -> available bytes`.
type AvailableFn = Box<dyn Fn(usize, u64, f32) -> u64>;

pub struct Scenarios {
    count: usize,
    interval_ms: u64,
    cpu: Box<dyn Fn(usize) -> f32>,
    memory_pct: Box<dyn Fn(usize) -> f32>,
    available: Option<AvailableFn>,
    total_memory: u64,
    cores: usize,
    disk_total: u64,
    disk_free: u64,
}

impl Default for Scenarios {
    fn default() -> Self {
        Self {
            count: 20,
            interval_ms: 1_000,
            cpu: Box::new(|_| 12.0),
            memory_pct: Box::new(|_| 40.0),
            available: None,
            total_memory: 16 * GIB,
            cores: 8,
            disk_total: 512 * GIB,
            disk_free: 300 * GIB,
        }
    }
}

impl Scenarios {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn count(mut self, count: usize) -> Self {
        self.count = count;
        self
    }

    #[must_use]
    pub fn interval_ms(mut self, interval_ms: u64) -> Self {
        self.interval_ms = interval_ms;
        self
    }

    #[must_use]
    pub fn cpu(mut self, f: impl Fn(usize) -> f32 + 'static) -> Self {
        self.cpu = Box::new(f);
        self
    }

    #[must_use]
    pub fn memory_pct(mut self, f: impl Fn(usize) -> f32 + 'static) -> Self {
        self.memory_pct = Box::new(f);
        self
    }

    /// Overrides available memory directly, decoupling it from the used
    /// percentage so pressure rules can be tested independently.
    #[must_use]
    pub fn available_bytes(mut self, f: impl Fn(usize) -> u64 + 'static) -> Self {
        self.available = Some(Box::new(move |i, total, _used| {
            f(i).min(total.saturating_sub(1))
        }));
        self
    }

    #[must_use]
    pub fn total_memory_bytes(mut self, total: u64) -> Self {
        self.total_memory = total;
        self
    }

    #[must_use]
    pub fn cores(mut self, cores: usize) -> Self {
        self.cores = cores.max(1);
        self
    }

    #[must_use]
    pub fn disk(mut self, total: u64, free: u64) -> Self {
        self.disk_total = total;
        self.disk_free = free;
        self
    }

    pub fn build(self) -> Vec<MetricSample> {
        (0..self.count)
            .map(|i| {
                let used_pct = (self.memory_pct)(i).clamp(0.0, 100.0);
                let total = self.total_memory;
                let available = match &self.available {
                    Some(f) => f(i, total, used_pct),
                    None => {
                        total.saturating_sub((total as f64 * f64::from(used_pct) / 100.0) as u64)
                    }
                };
                let cpu_pct = (self.cpu)(i).clamp(0.0, 100.0);
                MetricSample {
                    seq: i as u64 + 1,
                    captured_at_ms: T0_MS + i as u64 * self.interval_ms,
                    interval_ms: self.interval_ms,
                    gap_before_ms: 0,
                    cpu: CpuMetrics {
                        total_usage_pct: cpu_pct,
                        per_core_usage_pct: vec![cpu_pct; self.cores],
                        core_count: self.cores,
                        brand: "Fixture CPU".into(),
                    },
                    memory: MemoryMetrics {
                        total_bytes: total,
                        // `used_pct` is the authority for the rules; used_bytes is
                        // only display data.
                        used_bytes: total.saturating_sub(available),
                        available_bytes: available,
                        used_pct,
                        swap_total_bytes: 0,
                        swap_used_bytes: 0,
                    },
                    disks: vec![DiskMetrics {
                        label: "System".into(),
                        mount_point: "C:".into(),
                        file_system: "NTFS".into(),
                        kind: "SSD".into(),
                        removable: false,
                        total_bytes: self.disk_total,
                        free_bytes: self.disk_free.min(self.disk_total),
                        used_bytes: self.disk_total.saturating_sub(self.disk_free),
                    }],
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_produces_monotonic_timestamps() {
        let samples = Scenarios::new().count(5).interval_ms(500).build();
        assert_eq!(samples.len(), 5);
        assert_eq!(samples[0].captured_at_ms, T0_MS);
        assert_eq!(samples[4].captured_at_ms, T0_MS + 2_000);
        assert!(
            samples
                .windows(2)
                .all(|w| w[0].captured_at_ms < w[1].captured_at_ms)
        );
    }

    #[test]
    fn default_available_memory_tracks_used_percentage() {
        let samples = Scenarios::new().count(1).memory_pct(|_| 25.0).build();
        assert_eq!(samples[0].memory.available_bytes, 12 * GIB);
    }

    #[test]
    fn explicit_available_memory_is_bounded_by_total() {
        let samples = Scenarios::new()
            .count(1)
            .available_bytes(|_| u64::MAX)
            .build();
        assert!(samples[0].memory.available_bytes < samples[0].memory.total_bytes);
    }
}
