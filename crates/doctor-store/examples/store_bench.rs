//! Measures SQLite batch latency and per-row growth with realistic samples.
//! Development tooling only; it writes to a temporary directory.

use std::time::Instant;

use doctor_core::fixtures::Scenarios;
use doctor_store::{Store, StoreConfig, StoredSample};
use tempfile::TempDir;

fn main() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let (mut store, _) = Store::open(&path, StoreConfig::default()).expect("open");

    const BATCHES: usize = 100;
    const BATCH_SIZE: u32 = 32;
    let mut latencies = Vec::with_capacity(BATCHES);
    let now = 1_790_000_000_000u64;

    for batch in 0..BATCHES {
        let rows: Vec<StoredSample> = (0..BATCH_SIZE)
            .map(|index| {
                let seq = (batch * BATCH_SIZE as usize + index as usize + 1) as u64;
                let mut sample = Scenarios::new()
                    .count(1)
                    .cores(12)
                    .total_memory_bytes(16 * 1024 * 1024 * 1024)
                    .disk(512 * 1024 * 1024 * 1024, 300 * 1024 * 1024 * 1024)
                    .build()
                    .remove(0);
                sample.seq = seq;
                sample.captured_at_ms = now + seq * 1_000;
                StoredSample::new(sample, 1_000, 0)
            })
            .collect();
        let started = Instant::now();
        store.insert_batch(&rows).expect("insert");
        latencies.push(started.elapsed().as_micros() as u64);
    }

    store.checkpoint().expect("checkpoint");
    let stats = store.stats().expect("stats");
    let (avg_detail, max_detail) = store.detail_size_stats().expect("detail");
    latencies.sort_unstable();
    let pct = |p: f64| latencies[((latencies.len() as f64 * p) as usize).min(latencies.len() - 1)];
    let rows_per_day = 86_400f64;
    let bytes_per_row = stats.db_bytes as f64 / stats.rows as f64;

    println!(
        "{}",
        serde_json::json!({
            "rows": stats.rows,
            "batches": BATCHES,
            "batchSize": BATCH_SIZE,
            "dbBytes": stats.db_bytes,
            "bytesPerRow": bytes_per_row,
            "projected24hBytes": bytes_per_row * rows_per_day,
            "avgDetailJsonBytes": avg_detail,
            "maxDetailJsonBytes": max_detail,
            "batchMicros": { "p50": pct(0.50), "p95": pct(0.95), "peak": latencies.last().copied().unwrap_or(0) },
        })
    );
}
