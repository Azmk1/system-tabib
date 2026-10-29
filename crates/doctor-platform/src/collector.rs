//! Platform adapter: the only module that knows about `sysinfo`.
//!
//! Everything above this file consumes [`MetricSample`]; swapping the data source
//! (for example adding a LibreHardwareMonitor bridge for GPU sensors in a later
//! phase) means adding a sibling adapter, not touching the rules.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use doctor_core::{CpuMetrics, DiskMetrics, MemoryMetrics, MetricSample, PlatformInfo};
use sysinfo::{CpuRefreshKind, Disks, System};

/// Volume capacity is a slow-moving fact, and enumerating volumes is the most
/// expensive part of a tick — on Windows an unreachable mapped network share can
/// block for a long time. Refresh the volume list at this cadence and reuse the
/// last reading in between; free space within 15 s is still accurate enough for a
/// capacity rule.
pub const DISK_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Stateful collector. `sysinfo` CPU usage is a delta between refreshes, so the
/// first call after construction is only meaningful if some time has passed —
/// the sampling loop waits one interval before its first collection, and this
/// type keeps no opinion about that.
pub struct SysCollector {
    system: System,
    disks: Disks,
    seq: u64,
    disks_refreshed_at: Option<Instant>,
}

impl SysCollector {
    /// Called once per monitor session. Deliberately not `new_all()`: the
    /// diagnostic core needs only CPU and RAM, and `new_all()` additionally
    /// enumerates every process (a blocking Win32 walk) even though the separate
    /// process collector owns that work. Populate the CPU list, take the first
    /// usage baseline, and read memory; the sampling loop waits one interval
    /// before its first collection, so the baseline has time to mature.
    pub fn new() -> Self {
        let mut system = System::new();
        system.refresh_cpu_list(CpuRefreshKind::everything());
        system.refresh_cpu_usage();
        system.refresh_memory();
        Self {
            system,
            disks: Disks::new_with_refreshed_list(),
            seq: 0,
            disks_refreshed_at: None,
        }
    }

    /// Continues a sequence from a previous process so stored primary keys stay
    /// unique across restarts. The caller gets the base from the store.
    pub fn new_at_seq(seq: u64) -> Self {
        let mut collector = Self::new();
        collector.seq = seq;
        collector
    }

    pub fn platform_info(&self) -> PlatformInfo {
        let cpus = self.system.cpus();
        PlatformInfo {
            os_name: System::long_os_version()
                .or_else(System::name)
                .unwrap_or_else(|| "unknown".into()),
            os_version: System::os_version().unwrap_or_else(|| "unknown".into()),
            kernel_version: System::kernel_version().unwrap_or_else(|| "unknown".into()),
            host_name: System::host_name().unwrap_or_else(|| "unknown".into()),
            cpu_brand: cpus
                .first()
                .map(|c| c.brand().trim().to_string())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "unknown".into()),
            core_count: cpus.len(),
            total_memory_bytes: self.system.total_memory(),
        }
    }

    pub fn collect(&mut self) -> MetricSample {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        if self
            .disks_refreshed_at
            .is_none_or(|at| at.elapsed() >= DISK_REFRESH_INTERVAL)
        {
            self.disks.refresh(true);
            self.disks_refreshed_at = Some(Instant::now());
        }
        self.seq += 1;

        let memory = collect_memory(&self.system);
        MetricSample {
            seq: self.seq,
            captured_at_ms: now_ms(),
            interval_ms: 0,
            gap_before_ms: 0,
            cpu: collect_cpu(&self.system),
            memory,
            disks: collect_disks(&self.disks),
        }
    }
}

impl Default for SysCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// The only interface `doctor-core` needs from an operating system adapter. It
/// is deliberately small: adding a second platform must not require a new
/// sampling architecture.
impl doctor_core::Collector for SysCollector {
    fn platform_info(&self) -> PlatformInfo {
        SysCollector::platform_info(self)
    }

    fn collect(&mut self) -> MetricSample {
        SysCollector::collect(self)
    }
}

fn collect_cpu(system: &System) -> CpuMetrics {
    let per_core: Vec<f32> = system
        .cpus()
        .iter()
        .map(|c| clamp_pct(c.cpu_usage()))
        .collect();
    CpuMetrics {
        total_usage_pct: clamp_pct(system.global_cpu_usage()),
        core_count: per_core.len(),
        per_core_usage_pct: per_core,
        brand: system
            .cpus()
            .first()
            .map(|c| c.brand().trim().to_string())
            .unwrap_or_default(),
    }
}

fn collect_memory(system: &System) -> MemoryMetrics {
    // sysinfo reports `System` memory in bytes since 0.30.
    let total = system.total_memory();
    let used = system.used_memory().min(total);
    let available = system.available_memory();
    MemoryMetrics {
        total_bytes: total,
        used_bytes: used,
        available_bytes: available,
        used_pct: if total == 0 {
            0.0
        } else {
            (used as f64 / total as f64 * 100.0) as f32
        },
        swap_total_bytes: system.total_swap(),
        swap_used_bytes: system.used_swap(),
    }
}

fn collect_disks(disks: &Disks) -> Vec<DiskMetrics> {
    let mut out: Vec<DiskMetrics> = disks
        .list()
        .iter()
        .map(|disk| {
            let total = disk.total_space();
            let free = disk.available_space().min(total);
            let mount_point = disk.mount_point().to_string_lossy().to_string();
            let name = disk.name().to_string_lossy().trim().to_string();
            DiskMetrics {
                label: if name.is_empty() {
                    mount_point.clone()
                } else {
                    name
                },
                mount_point,
                file_system: disk.file_system().to_string_lossy().to_string(),
                kind: format!("{:?}", disk.kind()),
                removable: disk.is_removable(),
                total_bytes: total,
                free_bytes: free,
                used_bytes: total.saturating_sub(free),
            }
        })
        .collect();
    // Stable ordering so the rule engine's finding order is reproducible.
    out.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    out
}

fn clamp_pct(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_initialises_cpu_and_memory() {
        // Regression for the startup path: the system collector must work from
        // an empty `System`, not require `System::new_all()`, which would
        // enumerate every process a second time.
        let collector = SysCollector::new();
        let info = collector.platform_info();
        assert!(info.core_count > 0, "CPU list must be populated");
        assert!(info.total_memory_bytes > 0, "RAM must be populated");
    }

    #[test]
    fn cpu_percentages_are_finite_and_bounded() {
        assert_eq!(clamp_pct(f32::NAN), 0.0);
        assert_eq!(clamp_pct(-5.0), 0.0);
        assert_eq!(clamp_pct(140.0), 100.0);
        assert_eq!(clamp_pct(42.5), 42.5);
    }
}
