//! Measures SQLite batch latency and per-row growth with realistic samples.
//! Development tooling only; it writes to a temporary directory.

use std::path::PathBuf;
use std::time::Instant;

use doctor_core::fixtures::Scenarios;
use doctor_store::{Store, StoreConfig, StoredSample};
use tempfile::TempDir;

fn main() {
    // An optional path keeps the generated database for `store_profile`; without
    // one the benchmark is throwaway.
    let temp = std::env::args()
        .nth(1)
        .is_none()
        .then(|| TempDir::new().expect("temp dir"));
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| temp.as_ref().map(|dir| dir.path().join("metrics.db")))
        .expect("benchmark path");
    let _keep_temp_alive = temp;
    let (mut store, _) = Store::open(&path, StoreConfig::default()).expect("open");

    // 270 batches = 2.4 h at 1 Hz; pass 2700 as a second argument for a full
    // 24 h fill when validating the steady-state footprint.
    let batches: usize = std::env::args()
        .nth(2)
        .and_then(|value| value.parse().ok())
        .unwrap_or(270);
    const BATCH_SIZE: u32 = 32;
    let mut latencies = Vec::with_capacity(batches);
    let now = 1_790_000_000_000u64;

    for batch in 0..batches {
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
                let base = sample.disks[0].clone();
                sample.disks = (0..6)
                    .map(|index| doctor_core::DiskMetrics {
                        label: format!("Volume {index}"),
                        mount_point: format!("{}:", (b'C' + index as u8) as char),
                        file_system: "NTFS".into(),
                        kind: "SSD".into(),
                        removable: false,
                        total_bytes: base.total_bytes,
                        free_bytes: base.free_bytes.saturating_sub(index as u64 * 1_000_000),
                        used_bytes: base.total_bytes
                            - base.free_bytes.saturating_sub(index as u64 * 1_000_000),
                    })
                    .collect();
                StoredSample::new(sample, 1_000, 0)
            })
            .collect();
        let started = Instant::now();
        store.insert_batch(&rows).expect("insert");
        latencies.push(started.elapsed().as_micros() as u64);
    }

    // The app checkpoints on shutdown. `DOCTOR_BENCH_KEEP_WAL=1` leaves the WAL
    // in place so the measurement can report SQLite's steady-state WAL bound.
    if std::env::var_os("DOCTOR_BENCH_KEEP_WAL").is_none() {
        store.checkpoint().expect("checkpoint");
    }
    let stats = store.stats().expect("stats");
    let (avg_payload, max_payload) = store.payload_size_stats().expect("payload");
    let cold = latencies.first().copied().unwrap_or(0);
    let slowest = latencies
        .iter()
        .enumerate()
        .max_by_key(|(_, micros)| *micros)
        .map(|(index, micros)| (index, *micros))
        .unwrap_or((0, 0));
    // The first batch creates volume rows and the CPU-brand setting. Report it
    // separately so a cold-start cost is not hidden inside the steady-state p95.
    let mut warm = latencies.get(1..).unwrap_or(&[]).to_vec();
    warm.sort_unstable();
    let pct = |values: &[u64], p: f64| {
        if values.is_empty() {
            return 0;
        }
        values[((values.len() as f64 * p) as usize).min(values.len() - 1)]
    };
    let rows_per_day = 86_400f64;
    // Project from the checkpointed main file, not a transient WAL. `dbBytes`
    // still reports main+WAL so a kept-WAL run cannot hide its size.
    let bytes_per_row = stats.main_bytes as f64 / stats.rows as f64;

    println!(
        "{}",
        serde_json::json!({
            "rows": stats.rows,
            "batches": batches,
            "batchSize": BATCH_SIZE,
            "dbBytes": stats.db_bytes,
            "mainDbBytes": stats.main_bytes,
            "walBytes": stats.wal_bytes,
            "bytesPerRow": bytes_per_row,
            "projected24hMainBytes": bytes_per_row * rows_per_day,
            "avgPayloadBytes": avg_payload,
            "maxPayloadBytes": max_payload,
            "batchMicros": {
                "cold": cold,
                "warmP50": pct(&warm, 0.50),
                "warmP95": pct(&warm, 0.95),
                "slowestIndex": slowest.0,
                "slowest": slowest.1
            },
        })
    );
}
