//! Headless measurement harness — the numbers quoted in README/ARCHITECTURE come
//! from here, not from assumptions.
//!
//! ```sh
//! cargo run --release -p doctor-platform --example sampler_bench
//! ```
//!
//! It drives the real sampler (real OS counters, no fixtures), reports the cost
//! of a single tick, the report produced by the rule engine, and how long a clean
//! shutdown takes.

use std::thread;
use std::time::{Duration, Instant};

use doctor_core::{MonitorConfig, MonitorHandle};
use doctor_platform::SysCollector;

fn main() {
    let run_for = Duration::from_secs(10);
    let config = MonitorConfig {
        interval_ms: 500,
        history_capacity: 120,
    };

    let mut monitor = match MonitorHandle::start(config, SysCollector::new()) {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("could not start the monitor: {error}");
            std::process::exit(1);
        }
    };

    let started = Instant::now();
    thread::sleep(run_for);

    let state = monitor.dashboard();
    let elapsed = started.elapsed();
    let interval_micros = config.interval_ms as f64 * 1000.0;
    println!(
        "run: {:.2}s at {}ms interval",
        elapsed.as_secs_f64(),
        config.interval_ms
    );
    println!(
        "samples: {} (expected ~{})",
        state.stats.samples_collected,
        run_for.as_millis() / config.interval_ms as u128
    );
    println!(
        "tick cost: warm {}µs (5-tick avg), last {}µs, peak {}µs",
        state.stats.avg_sample_micros,
        state.stats.last_sample_micros,
        state.stats.peak_sample_micros
    );
    println!(
        "steady-state duty cycle: {:.4}% of one core",
        (state.stats.avg_sample_micros as f64 / interval_micros) * 100.0
    );
    println!(
        "history: {} / {} samples ({} chart points)",
        state.stats.history_len,
        state.stats.history_capacity,
        state.history.len()
    );
    println!(
        "report: status={:?} score={} findings={} rules={} samples={}",
        state.report.status,
        state.report.health_score,
        state.report.findings.len(),
        state.report.rules_evaluated,
        state.report.samples_analyzed
    );
    for finding in &state.report.findings {
        println!(
            "  [{:?}] {} (confidence {:?}, {} evidence items)",
            finding.severity,
            finding.title,
            finding.confidence,
            finding.evidence.len()
        );
    }

    let shutdown_started = Instant::now();
    monitor.shutdown();
    println!("shutdown: {}ms", shutdown_started.elapsed().as_millis());
}
