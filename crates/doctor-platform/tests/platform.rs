//! Contract tests for the Windows collector and the sampler that drives it.
//!
//! These exercise real operating-system counters. Synthetic fixtures would not
//! prove that the adapter fills the contract correctly.

use std::thread;
use std::time::Duration;

use doctor_core::{MonitorConfig, MonitorHandle, rules};
use doctor_platform::SysCollector;

#[test]
fn real_metrics_are_plausible() {
    let mut collector = SysCollector::new();
    let platform = collector.platform_info();
    assert!(platform.core_count > 0, "no CPU cores reported");
    assert!(platform.total_memory_bytes > 0, "no memory reported");
    assert!(!platform.cpu_brand.is_empty());

    thread::sleep(Duration::from_millis(700));
    let first = collector.collect();
    thread::sleep(Duration::from_millis(700));
    let second = collector.collect();

    assert!(second.captured_at_ms > first.captured_at_ms);
    assert_eq!(first.cpu.core_count, platform.core_count);
    assert_eq!(
        first.cpu.per_core_usage_pct.len(),
        first.cpu.core_count,
        "per-core readings must cover every logical core"
    );
    for usage in &first.cpu.per_core_usage_pct {
        assert!(
            (0.0..=100.0).contains(usage),
            "core usage out of range: {usage}"
        );
    }
    assert!((0.0..=100.0).contains(&first.cpu.total_usage_pct));
    assert!(first.memory.total_bytes > 0);
    assert!(first.memory.used_bytes <= first.memory.total_bytes);
    assert!((0.0..=100.0).contains(&first.memory.used_pct));

    let system_volume = first
        .disks
        .iter()
        .find(|d| !d.removable && d.total_bytes > 0)
        .expect("at least one fixed volume must be reported");
    assert!(system_volume.free_bytes <= system_volume.total_bytes);
    assert!((0.0..=100.0).contains(&system_volume.used_pct()));

    let report = rules::evaluate(&[first, second]);
    assert_eq!(report.samples_analyzed, 2);
}

#[test]
fn sampler_thread_collects_and_stops_cleanly() {
    let mut monitor = MonitorHandle::start(
        MonitorConfig {
            interval_ms: 500,
            history_capacity: 60,
        },
        SysCollector::new(),
    )
    .expect("monitor starts");

    thread::sleep(Duration::from_millis(1_400));
    let first = monitor.dashboard();
    assert!(
        first.stats.samples_collected >= 2,
        "expected at least 2 ticks, got {}",
        first.stats.samples_collected
    );
    assert!(first.latest.is_some());
    assert!(first.history.len() >= 2);
    assert!(first.uptime_ms >= 1_000);
    assert_eq!(first.stats.history_capacity, 60);
    assert_eq!(first.config.interval_ms, 500);
    assert!(first.stats.avg_sample_micros > 0);
    assert!(
        first.stats.avg_sample_micros < 500_000,
        "a single tick took {}µs, which is far too expensive",
        first.stats.avg_sample_micros
    );

    monitor.shutdown();
    let after_stop = monitor.dashboard().stats.samples_collected;
    thread::sleep(Duration::from_millis(700));
    assert_eq!(
        monitor.dashboard().stats.samples_collected,
        after_stop,
        "the sampler kept running after shutdown"
    );
}
