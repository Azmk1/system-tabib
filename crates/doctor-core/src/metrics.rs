//! Metric value types. This is the only shape the rules and the UI ever see,
//! which is what keeps the rule engine platform-agnostic: a platform adapter
//! fills these structs; nothing above them knows about `sysinfo` or Win32.

use serde::{Deserialize, Serialize};

/// Static facts about the machine, read once at startup by a platform adapter.
/// This lives in the core because it is part of the dashboard contract, not an
/// operating-system implementation detail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    pub os_name: String,
    pub os_version: String,
    pub kernel_version: String,
    pub host_name: String,
    pub cpu_brand: String,
    pub core_count: usize,
    pub total_memory_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuMetrics {
    /// Busy time across all cores, 0..=100.
    pub total_usage_pct: f32,
    /// Busy time per logical core, 0..=100.
    pub per_core_usage_pct: Vec<f32>,
    pub core_count: usize,
    pub brand: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryMetrics {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub used_pct: f32,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskMetrics {
    /// Friendly volume label, falling back to the mount point on platforms that
    /// do not name volumes.
    pub label: String,
    pub mount_point: String,
    pub file_system: String,
    pub kind: String,
    /// Removable / hot-plug volumes are reported but never diagnosed: a full USB
    /// stick is not a health problem of this machine.
    pub removable: bool,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
}

impl DiskMetrics {
    /// Free space as a percentage of capacity, or `100.0` for an empty/unknown
    /// volume so it can never trip a low-space rule.
    pub fn free_pct(&self) -> f64 {
        if self.total_bytes == 0 {
            return 100.0;
        }
        (self.free_bytes as f64 / self.total_bytes as f64) * 100.0
    }

    pub fn used_pct(&self) -> f64 {
        100.0 - self.free_pct()
    }
}

/// One observation of the machine at a point in time. `seq` is monotonic per
/// monitor session so the UI can drop stale frames, and `captured_at_ms` is the
/// wall clock at capture time, which every window computation is based on.
///
/// `interval_ms` is the cadence requested when the sample was taken and
/// `gap_before_ms` is non-zero only when the preceding sample is too far away in
/// wall-clock time to be treated as contiguous evidence (sleep/resume, a sampler
/// stall, or a suspended process). The platform collector fills zeros; the
/// sampler owns the cadence. `serde(default)` keeps old stored rows and fixtures
/// readable while schema migration upgrades them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricSample {
    pub seq: u64,
    pub captured_at_ms: u64,
    #[serde(default)]
    pub interval_ms: u64,
    #[serde(default)]
    pub gap_before_ms: u64,
    pub cpu: CpuMetrics,
    pub memory: MemoryMetrics,
    pub disks: Vec<DiskMetrics>,
}

impl MetricSample {
    /// Highest used percentage across non-removable volumes, for the sparkline.
    pub fn max_disk_used_pct(&self) -> f64 {
        self.disks
            .iter()
            .filter(|d| !d.removable)
            .map(DiskMetrics::used_pct)
            .fold(0.0, f64::max)
    }
}

/// A compact point for chart rendering, so the UI never receives the full
/// per-core and per-disk payload for every historical sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPoint {
    pub seq: u64,
    pub captured_at_ms: u64,
    pub cpu_pct: f32,
    pub memory_pct: f32,
    pub max_disk_pct: f32,
}

impl From<&MetricSample> for HistoryPoint {
    fn from(sample: &MetricSample) -> Self {
        Self {
            seq: sample.seq,
            captured_at_ms: sample.captured_at_ms,
            cpu_pct: sample.cpu.total_usage_pct,
            memory_pct: sample.memory.used_pct,
            max_disk_pct: sample.max_disk_used_pct() as f32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(total: u64, free: u64, removable: bool) -> DiskMetrics {
        DiskMetrics {
            label: "Test".into(),
            mount_point: "T:".into(),
            file_system: "NTFS".into(),
            kind: "SSD".into(),
            removable,
            total_bytes: total,
            free_bytes: free,
            used_bytes: total.saturating_sub(free),
        }
    }

    #[test]
    fn empty_volume_never_looks_full() {
        let d = disk(0, 0, false);
        assert_eq!(d.free_pct(), 100.0);
        assert_eq!(d.used_pct(), 0.0);
    }

    #[test]
    fn removable_volumes_are_excluded_from_the_headline_disk_metric() {
        let sample = MetricSample {
            seq: 1,
            captured_at_ms: 0,
            interval_ms: 1_000,
            gap_before_ms: 0,
            cpu: CpuMetrics {
                total_usage_pct: 1.0,
                per_core_usage_pct: vec![1.0],
                core_count: 1,
                brand: "Test".into(),
            },
            memory: MemoryMetrics {
                total_bytes: 100,
                used_bytes: 10,
                available_bytes: 90,
                used_pct: 10.0,
                swap_total_bytes: 0,
                swap_used_bytes: 0,
            },
            disks: vec![disk(100, 90, false), disk(100, 1, true)],
        };
        assert!((sample.max_disk_used_pct() - 10.0).abs() < f64::EPSILON);
    }
}
