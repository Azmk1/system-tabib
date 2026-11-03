//! Real-machine acceptance probe for Phase 3B. Ignored by default; it reads
//! live process and startup state and never changes anything.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use doctor_core::performance::{PerformanceInput, analyze};
use doctor_core::{ProcessKey, ProcessMonitorConfig, ProcessMonitorHandle};
use doctor_platform::{PlatformProcessCollector, performance_context, startup_inventory};

#[test]
#[ignore = "reads live process and startup state; run explicitly for Phase 3B acceptance"]
fn live_performance_analysis_reuses_samples_and_stays_bounded() {
    let cores = std::thread::available_parallelism().map_or(1, |value| value.get());
    let mut monitor = ProcessMonitorHandle::start(
        ProcessMonitorConfig {
            interval_ms: 1_000,
            history_capacity: 12,
            shortlist: 8,
            logical_cores: cores as u32,
        },
        PlatformProcessCollector::new(cores),
    )
    .expect("process monitor");
    std::thread::sleep(Duration::from_millis(6_500));
    let (collection, dashboard) = monitor.investigation_snapshot();
    monitor.shutdown();

    let collection = collection.expect("process collector returned a snapshot");
    let startup = startup_inventory(
        Some(collection.clone()),
        dashboard.clone(),
        &AtomicBool::new(false),
    );
    assert!(
        startup.sampled_at_ms > 0,
        "startup inventory reused a process sample"
    );

    let mut histories: HashMap<ProcessKey, Vec<_>> = dashboard
        .processes
        .iter()
        .map(|process| (process.key(), process.history.clone()))
        .collect();
    let mut processes = collection.processes.clone();
    for process in &mut processes {
        if let Some(history) = histories.remove(&process.key()) {
            process.history = history;
        }
    }

    let input = PerformanceInput {
        captured_at_ms: startup.captured_at_ms,
        logical_cores: cores as u32,
        // The real shell supplies the system CPU sample; this probe focuses on
        // the estimator and explicitly models a missing CPU reading.
        cpu: None,
        memory: collection.memory.clone(),
        system_history: Vec::new(),
        processes,
        tracked_processes: dashboard.processes.clone(),
        process_report: dashboard.report.clone(),
        process_interval_ms: dashboard.interval_ms,
        process_sampled_at_ms: dashboard.sampled_at_ms,
        process_denied_count: dashboard.denied_count,
        startup: Some(performance_context(&startup)),
    };
    let first = analyze(input.clone());
    let second = analyze(input);
    assert_eq!(first, second, "same snapshot must produce the same report");
    assert!(first.memory.is_some(), "live memory accounting is present");
    assert!(
        !first.contributors.is_empty(),
        "live contributors are present"
    );
    assert!(first.contributors.len() <= 12);
    assert!(first.startup.ran);
    assert!(first.sample_age_ms < 30_000);
    assert!(
        first
            .limitations
            .iter()
            .any(|line| line.contains("not additive"))
    );

    let memory = first.memory.as_ref().expect("memory");
    println!(
        "LIVE_PERF status={:?} level={} total_bytes={} used_bytes={} available_bytes={} used_pct={:.1} commit={} commit_limit={} commit_pct={:?} private_sum={} working_sum={} largest_working={} observed={} contributors={} startup_matches={} startup_partial={} sample_age_ms={} findings={} inaccessible={}",
        first.status,
        memory.level.label(),
        memory.total_physical_bytes,
        memory.used_physical_bytes,
        memory.available_physical_bytes,
        memory.used_pct,
        memory.committed_bytes,
        memory.commit_limit_bytes,
        memory.commit_pct,
        memory.process_private_committed_sum_bytes,
        memory.process_working_set_sum_bytes,
        memory.largest_readable_working_set_bytes,
        memory.observed_processes,
        first.contributors.len(),
        first.startup.matched_items,
        first.startup.partial,
        first.sample_age_ms,
        first.findings.len(),
        memory.inaccessible_processes
    );
    for process in first.contributors.iter().take(8) {
        println!(
            "LIVE_PERF_CONTRIBUTOR\t{}\t{}\tprivate={}\tworking={}\tcpu={:?}\tstartup={}",
            process.pid,
            process.name,
            process.private_committed_bytes.unwrap_or(0),
            process.working_set_bytes.unwrap_or(0),
            process.cpu_one_core_pct,
            process.startup_item.as_deref().unwrap_or("")
        );
    }
    for association in first.startup.associations.iter().take(8) {
        println!(
            "LIVE_PERF_STARTUP\t{}\t{}\t{:?}\tmatches={}",
            association.name,
            association.source,
            association.enabled,
            association.matches.len()
        );
    }
    for finding in &first.findings {
        let lowered = finding.title.to_lowercase() + &finding.summary.to_lowercase();
        assert!(!lowered.contains("malicious"));
        assert!(!lowered.contains("unnecessary"));
    }
}
