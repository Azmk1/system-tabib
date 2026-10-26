//! Integration tests for the persistence contract.
//!
//! Every test uses a temporary directory; no test touches the user's real
//! `%LOCALAPPDATA%\SystemDoctor` database.

use std::fs;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use doctor_core::{MetricSample, fixtures::Scenarios};
use doctor_store::{Store, StoreConfig, StoreError, StoredSample, start};
use rusqlite::Connection;
use tempfile::TempDir;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

fn sample(seq: u64, captured_at_ms: u64) -> MetricSample {
    let mut sample = Scenarios::new().count(1).build().remove(0);
    sample.seq = seq;
    sample.captured_at_ms = captured_at_ms;
    sample
}

fn stored(seq: u64, captured_at_ms: u64) -> StoredSample {
    StoredSample::new(sample(seq, captured_at_ms), 1_000, 0)
}

fn config() -> StoreConfig {
    StoreConfig {
        retention_ms: 24 * 60 * 60 * 1_000,
        max_rows: 120_000,
        max_db_bytes: 64 * 1024 * 1024,
        ..StoreConfig::default()
    }
}

#[test]
fn migration_and_restart_preserve_rows_and_sequence() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let now = now_ms();

    {
        let (mut store, open) = Store::open(&path, config()).expect("open");
        assert_eq!(open.schema_version, 1);
        assert_eq!(open.next_seq, 1);
        let report = store
            .insert_batch(&[
                stored(1, now - 2_000),
                stored(2, now - 1_000),
                stored(3, now),
            ])
            .expect("insert");
        assert_eq!(report.inserted, 3);
        assert_eq!(store.stats().expect("stats").rows, 3);
        assert_eq!(store.chart_points(now, 180).expect("chart").len(), 3);
    }

    let (store, open) = Store::open(&path, config()).expect("reopen");
    assert_eq!(open.schema_version, 1);
    assert_eq!(open.next_seq, 4, "restart must continue the sequence");
    let stats = store.stats().expect("stats");
    assert_eq!(stats.rows, 3);
    let recent = store.recent_samples(2).expect("recent");
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].seq, 2);
    assert_eq!(recent[1].seq, 3);
}

#[test]
fn retention_deletes_only_rows_older_than_the_cutoff() {
    let dir = TempDir::new().expect("temp dir");
    let (mut store, _) = Store::open(dir.path().join("metrics.db"), config()).expect("open");
    let now = 1_700_000_000_000;
    let one_hour = 60 * 60 * 1_000;
    let (mut store, _) = {
        store
            .insert_batch(&[
                stored(1, now - one_hour - 1),
                stored(2, now - one_hour),
                stored(3, now - 1_000),
            ])
            .expect("insert");
        let config = StoreConfig {
            retention_ms: one_hour,
            ..config()
        };
        // Reopening with the shorter policy is how a test makes the boundary
        // explicit; production uses one fixed 24 h policy.
        drop(store);
        Store::open(dir.path().join("metrics.db"), config).expect("reopen")
    };

    let report = store.prune(now).expect("prune");
    assert_eq!(report.deleted_old, 1);
    assert_eq!(report.deleted_cap, 0);
    assert_eq!(report.remaining, 2);
    let points = store.chart_points(now, 180).expect("chart");
    assert_eq!(points.first().map(|point| point.seq), Some(2));
    assert_eq!(points.last().map(|point| point.seq), Some(3));
}

#[test]
fn row_cap_is_enforced_immediately_and_keeps_the_newest() {
    let dir = TempDir::new().expect("temp dir");
    let config = StoreConfig {
        max_rows: 5,
        ..config()
    };
    let (mut store, _) = Store::open(dir.path().join("metrics.db"), config).expect("open");
    let now = now_ms();
    let batch: Vec<StoredSample> = (1..=8).map(|seq| stored(seq, now - 10_000 + seq)).collect();
    let report = store.insert_batch(&batch).expect("insert");
    assert_eq!(report.inserted, 8);
    assert_eq!(report.evicted, 3);
    assert_eq!(store.stats().expect("stats").rows, 5);
    let points = store.chart_points(now, 180).expect("chart");
    assert_eq!(points.first().map(|point| point.seq), Some(4));
    assert_eq!(points.last().map(|point| point.seq), Some(8));
}

#[test]
fn newer_schema_is_refused_without_touching_the_file() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let (store, _) = Store::open(&path, config()).expect("open");
    drop(store);

    let connection = Connection::open(&path).expect("raw open");
    connection
        .execute("UPDATE schema_meta SET version = 99", [])
        .expect("bump version");
    drop(connection);

    let error = Store::open(&path, config()).expect_err("newer schema must fail");
    assert!(matches!(
        error,
        StoreError::NewerSchema {
            found: 99,
            supported: 1
        }
    ));
    assert!(path.exists());
}

#[test]
fn corrupt_database_is_preserved_and_replaced() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    fs::write(&path, b"this is not a sqlite database").expect("write garbage");

    let (mut store, open) = Store::open(&path, config()).expect("recover");
    let backup = open.recovered_from.expect("backup path");
    assert!(backup.exists());
    assert_eq!(store.stats().expect("stats").rows, 0);
    store
        .insert_batch(&[stored(1, now_ms())])
        .expect("new database is writable");
}

#[test]
fn unavailable_database_returns_an_error_instead_of_panicking() {
    let dir = TempDir::new().expect("temp dir");
    let blocker = dir.path().join("not-a-directory");
    fs::write(&blocker, b"x").expect("blocker file");
    let path = blocker.join("metrics.db");

    let error = Store::open(path, config()).expect_err("must fail");
    assert!(matches!(error, StoreError::Io(_)));
}

#[test]
fn writer_flushes_pending_samples_on_shutdown() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let config = StoreConfig {
        flush_interval: Duration::from_secs(60),
        flush_samples: 32,
        ..config()
    };
    let (mut handle, open) = start(&path, config);
    assert!(open.is_ok());
    let sender = handle.sender();
    let now = now_ms();
    for seq in 1..=3 {
        sender.enqueue(sample(seq, now - 3_000 + seq), 1_000);
    }
    assert_eq!(handle.snapshot().status.pending, 3);
    handle.shutdown();

    let (store, _) = Store::open(&path, config).expect("reopen");
    assert_eq!(store.stats().expect("stats").rows, 3);
}

#[test]
fn writer_records_a_sleep_gap_without_inventing_samples() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let config = StoreConfig {
        flush_interval: Duration::from_secs(60),
        ..config()
    };
    let (mut handle, _) = start(&path, config);
    let now = now_ms();
    let sender = handle.sender();
    sender.enqueue(sample(1, now - 20_000), 1_000);
    sender.enqueue(sample(2, now), 1_000);
    handle.shutdown();

    let (store, _) = Store::open(&path, config).expect("reopen");
    assert_eq!(store.stats().expect("stats").rows, 2);
    let connection = Connection::open(path).expect("raw open");
    let gap: i64 = connection
        .query_row(
            "SELECT gap_before_ms FROM metric_sample WHERE seq = 2",
            [],
            |row| row.get(0),
        )
        .expect("gap row");
    assert_eq!(gap, 20_000, "the actual gap is recorded, not interpolated");
}

#[test]
fn a_full_store_queue_drops_oldest_and_counts_drops() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let config = StoreConfig {
        flush_interval: Duration::from_secs(60),
        queue_capacity: 3,
        ..config()
    };
    let (mut handle, _) = start(&path, config);
    let now = now_ms();
    let sender = handle.sender();
    for seq in 1..=10 {
        sender.enqueue(sample(seq, now - 20_000 + seq), 1_000);
    }
    assert!(handle.snapshot().status.dropped >= 7);
    handle.shutdown();

    let (store, _) = Store::open(&path, config).expect("reopen");
    assert_eq!(store.stats().expect("stats").rows, 3);
    let points = store.chart_points(now, 180).expect("chart");
    assert_eq!(points.last().map(|point| point.seq), Some(10));
}

#[test]
fn writer_skips_backwards_clock_samples() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let config = StoreConfig {
        flush_interval: Duration::from_secs(60),
        ..config()
    };
    let (mut handle, _) = start(&path, config);
    let now = now_ms();
    let sender = handle.sender();
    sender.enqueue(sample(1, now), 1_000);
    sender.enqueue(sample(2, now - 5_000), 1_000);
    handle.shutdown();

    let (store, _) = Store::open(&path, config).expect("reopen");
    assert_eq!(store.stats().expect("stats").rows, 1);
}

#[test]
fn storage_cap_fails_writes_without_deleting_history() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let config = StoreConfig {
        max_db_bytes: 64 * 1024,
        max_rows: 120_000,
        ..config()
    };
    let (mut store, _) = Store::open(&path, config).expect("open");
    let now = now_ms();
    let rows: Vec<StoredSample> = (1..=2_000)
        .map(|seq| stored(seq, now - 30_000 + seq))
        .collect();
    let error = store
        .insert_batch(&rows)
        .expect_err("the page ceiling must reject the batch");
    assert!(matches!(error, StoreError::Sqlite(_)));
    assert!(store.stats().expect("stats").db_bytes <= 64 * 1024 + 4_096);
}

#[test]
fn chart_buckets_follow_the_observed_span_not_the_retention_day() {
    let dir = TempDir::new().expect("temp dir");
    let (mut store, _) = Store::open(dir.path().join("metrics.db"), config()).expect("open");
    let now = now_ms();
    let rows: Vec<StoredSample> = (1..=400)
        .map(|seq| stored(seq, now - 400_000 + seq * 1_000))
        .collect();
    store.insert_batch(&rows).expect("insert");
    let points = store.chart_points(now, 180).expect("chart");
    assert_eq!(points.len(), 180, "ten minutes must not collapse to a day");
    assert_eq!(points.last().map(|point| point.seq), Some(400));
    let gap = points[1].captured_at_ms - points[0].captured_at_ms;
    assert!(gap < 60_000, "bucket was {gap}ms");
}

#[test]
fn a_storage_cap_pauses_the_writer_and_keeps_the_handle() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let config = StoreConfig {
        max_db_bytes: 64 * 1024,
        queue_capacity: 128,
        flush_interval: Duration::from_millis(20),
        ..config()
    };
    let (mut handle, open) = start(&path, config);
    assert!(open.is_ok());
    let now = now_ms();
    let sender = handle.sender();
    for seq in 1..=1_000 {
        sender.enqueue(sample(seq, now - 20_000 + seq), 1_000);
    }

    let mut status = handle.snapshot().status;
    for _ in 0..100 {
        status = handle.snapshot().status;
        if status.state == doctor_store::StoreState::Paused {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(status.state, doctor_store::StoreState::Paused);
    assert!(status.message.is_some());
    handle.shutdown();
}

#[test]
fn a_reader_can_query_while_the_writer_commits() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let (mut store, _) = Store::open(&path, config()).expect("open");
    let reader_path = path.clone();

    let writer = thread::spawn(move || {
        let now = now_ms();
        for batch in 0..20 {
            let rows: Vec<StoredSample> = (0..10)
                .map(|index| {
                    let seq = batch * 10 + index + 1;
                    stored(seq, now - 20_000 + seq)
                })
                .collect();
            store.insert_batch(&rows).expect("insert");
        }
    });

    let reader = Connection::open(&reader_path).expect("reader open");
    reader
        .busy_timeout(Duration::from_secs(2))
        .expect("busy timeout");
    let mut observed = 0;
    for _ in 0..20 {
        let count: i64 = reader
            .query_row("SELECT COUNT(*) FROM metric_sample", [], |row| row.get(0))
            .expect("read while writing");
        observed = observed.max(count);
        thread::sleep(Duration::from_millis(2));
    }
    writer.join().expect("writer thread");
    assert!(observed > 0, "reader never saw committed rows");
    let final_count: i64 = reader
        .query_row("SELECT COUNT(*) FROM metric_sample", [], |row| row.get(0))
        .expect("final read");
    assert_eq!(final_count, 200);
}

#[test]
fn storage_cap_is_visible_in_sqlite_page_limit() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let config = StoreConfig {
        max_db_bytes: 64 * 1024,
        ..config()
    };
    let (store, _) = Store::open(&path, config).expect("open");
    let limit = store.max_page_count().expect("limit");
    let page = store.page_size().expect("page size");
    assert!(limit * page <= 64 * 1024 + page);
}
