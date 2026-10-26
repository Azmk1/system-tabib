//! Integration tests for the diagnostic engine and the sampling service.
//!
//! Rule logic is exercised with the synthetic fixture builder; the collector and
//! the service are exercised against **real operating-system metrics**, because a
//! simulated reading would not prove that the platform adapter works.

use std::thread;
use std::time::Duration;

use doctor_core::collector::SysCollector;
use doctor_core::config::MonitorConfig;
use doctor_core::diagnosis::HealthStatus;
use doctor_core::fixtures::Scenarios;
use doctor_core::rules;
use doctor_core::service::MonitorHandle;

/// One realistic timeline: idle → heavy load → recovery.
fn load_event_timeline() -> Vec<doctor_core::MetricSample> {
    Scenarios::new()
        .interval_ms(1_000)
        .count(52)
        .cpu(|i| if (12..32).contains(&i) { 94.0 } else { 9.0 })
        .build()
}

#[test]
fn finding_appears_during_the_event_and_clears_after_recovery() {
    let timeline = load_event_timeline();

    // Still warming up: the load has not started yet.
    let idle = rules::evaluate(&timeline[..10]);
    assert!(
        idle.findings
            .iter()
            .all(|f| f.rule_id != "cpu.sustained_high"),
        "idle history must produce no CPU finding"
    );

    // Load has been sustained for ~20s.
    let loaded = rules::evaluate(&timeline[..32]);
    let finding = loaded
        .findings
        .iter()
        .find(|f| f.rule_id == "cpu.sustained_high")
        .expect("sustained load must be reported");
    assert_eq!(finding.evidence[0].window_ms, Some(15_000));

    // Recovered: the window no longer contains the event, so the finding clears.
    let recovered = rules::evaluate(&timeline);
    assert!(
        recovered
            .findings
            .iter()
            .all(|f| f.rule_id != "cpu.sustained_high"),
        "a recovered machine must not keep reporting the past event"
    );
    assert_eq!(recovered.status, HealthStatus::Healthy);
}

#[test]
fn report_serializes_to_the_documented_wire_contract() {
    let timeline = load_event_timeline();
    let report = rules::evaluate(&timeline[..32]);
    let json = serde_json::to_value(&report).expect("report serializes");

    assert!(
        json["healthScore"].is_u64(),
        "healthScore must be camelCase"
    );
    assert_eq!(json["samplesAnalyzed"], 32);
    assert_eq!(json["rulesEvaluated"], 3);
    assert_eq!(json["status"], "attention");

    let finding = &json["findings"][0];
    assert_eq!(finding["ruleId"], "cpu.sustained_high");
    assert_eq!(finding["severity"], "warning");
    assert_eq!(finding["confidence"], "high");
    assert!(
        finding["evidence"]
            .as_array()
            .is_some_and(|e| !e.is_empty())
    );
    assert!(finding["recommendation"].is_string());
}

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

    // The engine accepts real samples without panicking.
    let report = rules::evaluate(&[first, second]);
    assert_eq!(report.samples_analyzed, 2);
}

#[test]
fn sampler_thread_collects_and_stops_cleanly() {
    let mut monitor = MonitorHandle::start(MonitorConfig {
        interval_ms: 500,
        history_capacity: 60,
    })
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
    // Sampling cost is measurable and, on any normal machine, tiny.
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
