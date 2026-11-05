//! Integration tests for the persistence contract.
//!
//! Every test uses a temporary directory; no test touches the user's real
//! `%LOCALAPPDATA%\SystemDoctor` database.

use std::fs;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use doctor_core::{DiskMetrics, MetricSample, fixtures::Scenarios};
use doctor_store::{Store, StoreConfig, StoreError, StoredSample, start};
use rusqlite::{Connection, params};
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
        assert_eq!(open.schema_version, 3);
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
    assert_eq!(open.schema_version, 3);
    assert_eq!(open.next_seq, 4, "restart must continue the sequence");
    let stats = store.stats().expect("stats");
    assert_eq!(stats.rows, 3);
    let recent = store.recent_samples(2).expect("recent");
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].seq, 2);
    assert_eq!(recent[1].seq, 3);
    // The compact schema must reconstruct the full sample, including the
    // volume metadata that is stored only once in the dimension table.
    assert_eq!(recent[0], sample(2, now - 1_000));
    assert_eq!(recent[1], sample(3, now));
    assert!(stats.main_bytes <= stats.db_bytes);
    assert!(stats.wal_bytes <= stats.db_bytes);
}

#[test]
fn migration_from_v1_preserves_json_history() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let now = now_ms();
    let original = sample(1, now - 1_000);
    let json = serde_json::to_string(&original).expect("fixture json");

    {
        let connection = Connection::open(&path).expect("raw v1 open");
        connection
            .execute_batch(
                "CREATE TABLE schema_meta (version INTEGER NOT NULL);
                 INSERT INTO schema_meta(version) VALUES (1);
                 CREATE TABLE metric_sample (
                     seq INTEGER PRIMARY KEY, captured_at_ms INTEGER NOT NULL,
                     interval_ms INTEGER NOT NULL, gap_before_ms INTEGER NOT NULL DEFAULT 0,
                     cpu_pct REAL NOT NULL, memory_pct REAL NOT NULL,
                     disk_pct REAL NOT NULL, detail_json TEXT NOT NULL);
                 CREATE INDEX metric_sample_time ON metric_sample(captured_at_ms);
                 CREATE TABLE setting (key TEXT PRIMARY KEY, value TEXT NOT NULL,
                                       updated_at_ms INTEGER NOT NULL);",
            )
            .expect("v1 schema");
        connection
            .execute(
                "INSERT INTO metric_sample VALUES (?1, ?2, 1000, 0, 12.0, 40.0, 41.4, ?3)",
                params![1, (now - 1_000) as i64, json],
            )
            .expect("v1 row");
    }

    let (store, open) = Store::open(&path, config()).expect("migrate");
    assert_eq!(open.schema_version, 3);
    assert_eq!(store.stats().expect("stats").rows, 1);
    let recent = store.recent_samples(1).expect("recent");
    assert_eq!(recent[0], original);
}

#[test]
fn one_volume_row_is_shared_by_many_samples() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let (mut store, _) = Store::open(&path, config()).expect("open");
    let now = now_ms();
    let rows: Vec<StoredSample> = (1..=20)
        .map(|seq| stored(seq, now - 20_000 + seq * 1_000))
        .collect();
    store.insert_batch(&rows).expect("insert");
    let connection = Connection::open(path).expect("raw open");
    let volumes: i64 = connection
        .query_row("SELECT COUNT(*) FROM volume", [], |row| row.get(0))
        .expect("volume count");
    assert_eq!(volumes, 1);
}

#[test]
fn volume_metadata_revisions_are_not_rewritten_by_newer_samples() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let (mut store, _) = Store::open(&path, config()).expect("open");
    let now = now_ms();

    let mut old = sample(1, now - 1_000);
    old.disks[0].label = "Old label".into();
    let mut new = sample(2, now);
    new.disks[0].label = "New label".into();
    store
        .insert_batch(&[
            StoredSample::new(old, 1_000, 0),
            StoredSample::new(new, 1_000, 0),
        ])
        .expect("insert");

    let recent = store.recent_samples(2).expect("recent");
    assert_eq!(recent[0].disks[0].label, "Old label");
    assert_eq!(recent[1].disks[0].label, "New label");
    let connection = Connection::open(path).expect("raw open");
    let volumes: i64 = connection
        .query_row("SELECT COUNT(*) FROM volume", [], |row| row.get(0))
        .expect("volume count");
    assert_eq!(volumes, 2, "a metadata change is a new immutable revision");
}

#[test]
fn compact_rows_stay_within_the_25_mib_daily_target() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("metrics.db");
    let (mut store, _) = Store::open(&path, config()).expect("open");
    let now = 1_700_000_000_000u64;
    let rows = 8_640usize;
    let mut batch = Vec::with_capacity(32);
    for seq in 1..=rows {
        let mut sample = sample(seq as u64, now + seq as u64 * 1_000);
        sample.cpu.per_core_usage_pct = (0..12).map(|core| (core * 7 % 100) as f32).collect();
        sample.cpu.core_count = 12;
        let base = sample.disks[0].clone();
        sample.disks = (0..6)
            .map(|index| DiskMetrics {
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
        batch.push(StoredSample::new(sample, 1_000, 0));
        if batch.len() == 32 {
            store.insert_batch(&batch).expect("insert");
            batch.clear();
        }
    }
    if !batch.is_empty() {
        store.insert_batch(&batch).expect("insert tail");
    }
    store.checkpoint().expect("checkpoint");
    let stats = store.stats().expect("stats");
    let bytes_per_row = stats.main_bytes as f64 / rows as f64;
    let daily = bytes_per_row * 86_400.0;
    let target = 25.0 * 1024.0 * 1024.0;
    assert!(
        daily <= target,
        "projected {daily:.0} B/day is above the 25 MiB target ({target:.0} B); row is {bytes_per_row:.1} B"
    );
    let (avg_payload, max_payload) = store.payload_size_stats().expect("payload");
    assert!(max_payload < 512, "encoded payload is {max_payload} B");
    assert!(avg_payload > 0);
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
            supported: 3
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
        queue_capacity: 4_096,
        flush_interval: Duration::from_millis(20),
        ..config()
    };
    let (mut handle, open) = start(&path, config);
    assert!(open.is_ok());
    let now = now_ms();
    let sender = handle.sender();
    for seq in 1..=2_000 {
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
    // Open the reader before the writer starts so the measurement is actually
    // concurrent, not "reader setup finished after the writes were done".
    let reader = Connection::open(&reader_path).expect("reader open");
    reader
        .busy_timeout(Duration::from_secs(2))
        .expect("busy timeout");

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

    let mut observed = 0;
    for _ in 0..250 {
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

#[test]
fn session_summaries_round_trip_and_corrupt_rows_are_skipped() {
    use doctor_core::investigation::InvestigationSession;

    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("sessions.db");
    let (mut store, _) = Store::open(&path, config()).expect("store");
    let first = InvestigationSession::unmarked("first".into(), 1_000);
    let second = InvestigationSession::unmarked("second".into(), 2_000);
    store.upsert_session(&first).expect("first");
    store.upsert_session(&second).expect("second");
    let loaded = store.load_sessions().expect("load");
    assert_eq!(loaded.corrupt, 0);
    assert_eq!(loaded.sessions.len(), 2);
    assert_eq!(loaded.sessions[0].id, "second");

    let connection = Connection::open(&path).expect("raw open");
    connection
        .execute(
            "INSERT INTO investigation_session (id, started_at_ms, updated_at_ms, doc_json)
             VALUES ('broken', 1, 1, '{not-json')",
            [],
        )
        .expect("corrupt row");
    drop(connection);
    let loaded = store.load_sessions().expect("load with corrupt");
    assert_eq!(loaded.corrupt, 1);
    assert_eq!(loaded.sessions.len(), 2);
}

#[test]
fn session_retention_keeps_the_bounded_newest_set() {
    use doctor_core::investigation::{InvestigationSession, MAX_SAVED_SESSIONS};

    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("sessions-retention.db");
    let (mut store, _) = Store::open(&path, config()).expect("store");
    for index in 0..(MAX_SAVED_SESSIONS + 4) {
        let mut session =
            InvestigationSession::unmarked(format!("s-{index}"), 10_000 + index as u64);
        session.updated_at_ms = now_ms();
        store.upsert_session(&session).expect("session");
    }
    store.prune_sessions(now_ms()).expect("prune");
    let loaded = store.load_sessions().expect("load");
    assert_eq!(loaded.sessions.len(), MAX_SAVED_SESSIONS);
}
