//! Read-only probe for the Windows process adapter. Not shipped.
//!
//! ```text
//! cargo run --release -p doctor-platform --example process_probe
//! cargo run --release -p doctor-platform --example process_probe -- 3 5000
//! ```
//!
//! The first pass has no CPU baseline by design; later passes show normalized
//! CPU. This measures collection latency, not the app's background CPU.

use std::time::{Duration, Instant};

use doctor_core::ProcessCollector;
use doctor_platform::PlatformProcessCollector;

fn main() {
    let mut args = std::env::args().skip(1);
    let passes: usize = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(3)
        .clamp(1, 20);
    let interval_ms: u64 = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(5_000)
        .clamp(1_000, 60_000);

    let mut collector = PlatformProcessCollector::new(
        std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1),
    );

    for pass in 1..=passes {
        let started = Instant::now();
        let collection = collector.collect();
        let elapsed = started.elapsed();
        println!(
            "pass={pass} elapsed_us={} processes={} observed={} denied={} error={}",
            elapsed.as_micros(),
            collection.process_count,
            collection.observed_count,
            collection.denied_count,
            collection.error.as_deref().unwrap_or("none")
        );
        if let Some(memory) = &collection.memory {
            println!(
                "  memory total_mib={:.0} available_mib={:.0} working_set_sum_mib={:.0} private_sum_mib={:.0} compressed={}",
                mib(memory.total_physical_bytes),
                mib(memory.available_physical_bytes),
                mib(memory.process_working_set_sum_bytes),
                mib(memory.process_private_committed_sum_bytes),
                memory
                    .compressed_bytes
                    .map(mib)
                    .map(|value| format!("{value:.0} MiB"))
                    .unwrap_or_else(|| "unavailable".into())
            );
        }

        let mut top = collection.processes.clone();
        top.sort_by(|a, b| {
            b.private_committed_bytes
                .cmp(&a.private_committed_bytes)
                .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        for process in top.iter().take(5) {
            println!(
                "  {:>7} {:<28} status={:?} access={:?} cpu_one_core={} working_set={} private_commit={}",
                process.pid,
                process.name,
                process.status,
                process.access,
                process
                    .cpu_one_core_pct
                    .map(|value| format!("{value:.1}%"))
                    .unwrap_or_else(|| "unavailable".into()),
                process
                    .working_set_bytes
                    .map(|value| format!("{:.1} MiB", mib(value)))
                    .unwrap_or_else(|| "unavailable".into()),
                process
                    .private_committed_bytes
                    .map(|value| format!("{:.1} MiB", mib(value)))
                    .unwrap_or_else(|| "unavailable".into()),
            );
        }

        if pass < passes {
            std::thread::sleep(Duration::from_millis(interval_ms));
        }
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}
