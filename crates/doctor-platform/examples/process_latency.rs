//! Release-mode process collector latency distribution. Not shipped.
//!
//! ```text
//! cargo run --release -p doctor-platform --example process_latency -- 100 1000
//! ```
//!
//! The product stays at 5 s. This probe can sample faster to collect enough
//! observations for p50/p95/p99 without waiting hours.

#[cfg(windows)]
fn main() {
    use std::time::Duration;

    use doctor_core::ProcessCollector;
    use doctor_platform::{PlatformProcessCollector, ProcessTimings};

    let mut args = std::env::args().skip(1);
    let passes: usize = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100)
        .clamp(10, 1_000);
    let interval_ms: u64 = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1_000)
        .clamp(100, 60_000);

    let mut collector = PlatformProcessCollector::new(
        std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1),
    );
    let mut samples: Vec<ProcessTimings> = Vec::with_capacity(passes);
    for index in 0..passes {
        let collection = collector.collect();
        let timings = collector.last_timings();
        if collection.error.is_some() {
            eprintln!(
                "pass {}: {}",
                index + 1,
                collection.error.as_deref().unwrap_or("")
            );
        }
        samples.push(timings);
        if index + 1 < passes {
            std::thread::sleep(Duration::from_millis(interval_ms));
        }
    }

    println!(
        "passes={} interval_ms={} processes={}",
        passes,
        interval_ms,
        samples.len()
    );
    for (label, values) in [
        (
            "snapshot",
            samples
                .iter()
                .map(|sample| sample.snapshot_micros)
                .collect::<Vec<_>>(),
        ),
        (
            "open",
            samples
                .iter()
                .map(|sample| sample.open_micros)
                .collect::<Vec<_>>(),
        ),
        (
            "cpu",
            samples
                .iter()
                .map(|sample| sample.cpu_micros)
                .collect::<Vec<_>>(),
        ),
        (
            "memory",
            samples
                .iter()
                .map(|sample| sample.memory_micros)
                .collect::<Vec<_>>(),
        ),
        (
            "total",
            samples
                .iter()
                .map(|sample| sample.total_micros)
                .collect::<Vec<_>>(),
        ),
    ] {
        report(label, values);
    }
}

#[cfg(windows)]
fn report(label: &str, mut values: Vec<u64>) {
    if values.is_empty() {
        return;
    }
    values.sort_unstable();
    let p = |percent: f64| -> u64 {
        let index = ((values.len() as f64 * percent).ceil() as usize)
            .saturating_sub(1)
            .min(values.len() - 1);
        values[index]
    };
    println!(
        "{label}: n={} p50={}us p95={}us p99={}us max={}us",
        values.len(),
        p(0.50),
        p(0.95),
        p(0.99),
        values[values.len() - 1]
    );
}

#[cfg(not(windows))]
fn main() {
    eprintln!("process_latency is a Windows probe");
}
