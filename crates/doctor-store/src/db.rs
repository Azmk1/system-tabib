//! SQLite schema, migrations and the single-writer connection.
//!
//! All values crossing this boundary are typed. SQL is parameterised; there is
//! no string-built query anywhere in the store.
//!
//! Schema v2 replaces the repeated JSON payload with typed columns and two
//! compact blobs. Static volume facts live once in `volume`; the CPU brand lives
//! once in `setting`. The 742 B/row v1 shape was dominated by repeated labels and
//! field names, not by the measurements themselves.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use doctor_core::investigation::{InvestigationSession, MAX_SAVED_SESSIONS, SESSION_RETENTION_MS};
use doctor_core::{CpuMetrics, DiskMetrics, HistoryPoint, MemoryMetrics, MetricSample};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Transaction, params};

use crate::codec::{
    CodecError, VolumeMeta, decode_disks, decode_per_core, encode_disks, encode_per_core,
};
use crate::config::{CHART_POINTS, StoreConfig};
use crate::metrics::StoredSample;

pub const SCHEMA_VERSION: i64 = 3;

const CPU_BRAND_KEY: &str = "telemetry.cpu_brand";

const MIGRATION_1: &str = r#"
CREATE TABLE IF NOT EXISTS metric_sample (
    seq            INTEGER PRIMARY KEY,
    captured_at_ms INTEGER NOT NULL,
    interval_ms    INTEGER NOT NULL,
    gap_before_ms  INTEGER NOT NULL DEFAULT 0,
    cpu_pct        REAL    NOT NULL,
    memory_pct     REAL    NOT NULL,
    disk_pct       REAL    NOT NULL,
    detail_json    TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS metric_sample_time
    ON metric_sample(captured_at_ms);
CREATE TABLE IF NOT EXISTS setting (
    key           TEXT PRIMARY KEY,
    value         TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
"#;

const MIGRATION_3_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS investigation_session (
    id            TEXT PRIMARY KEY,
    started_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL,
    doc_json       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS investigation_session_updated
    ON investigation_session(updated_at_ms DESC);
"#;

const MIGRATION_2_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS setting (
    key           TEXT PRIMARY KEY,
    value         TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE TABLE metric_sample_v2 (
    seq                  INTEGER PRIMARY KEY,
    captured_at_ms       INTEGER NOT NULL,
    interval_ms          INTEGER NOT NULL,
    gap_before_ms        INTEGER NOT NULL DEFAULT 0,
    cpu_pct              REAL    NOT NULL,
    per_core             BLOB    NOT NULL,
    memory_pct           REAL    NOT NULL,
    memory_total_bytes   INTEGER NOT NULL,
    memory_used_bytes    INTEGER NOT NULL,
    memory_available_bytes INTEGER NOT NULL,
    swap_total_bytes     INTEGER NOT NULL,
    swap_used_bytes      INTEGER NOT NULL,
    disk_pct             REAL    NOT NULL,
    disks                BLOB    NOT NULL
);
CREATE TABLE IF NOT EXISTS volume (
    id           INTEGER PRIMARY KEY,
    mount_point  TEXT NOT NULL,
    label        TEXT NOT NULL,
    file_system  TEXT NOT NULL,
    kind         TEXT NOT NULL,
    removable    INTEGER NOT NULL,
    -- One row per observed metadata revision. A label/filesystem change creates
    -- a new row instead of rewriting what old samples meant.
    UNIQUE(mount_point, label, file_system, kind, removable)
);
"#;

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    Decode(CodecError),
    NewerSchema { found: i64, supported: i64 },
    Corrupt(String),
    Unavailable(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "sqlite: {error}"),
            Self::Io(error) => write!(f, "filesystem: {error}"),
            Self::Json(error) => write!(f, "sample encoding: {error}"),
            Self::Decode(error) => write!(f, "stored sample decoding: {error}"),
            Self::NewerSchema { found, supported } => write!(
                f,
                "database schema {found} is newer than this build supports ({supported}); update System Doctor"
            ),
            Self::Corrupt(detail) => write!(f, "database integrity check failed: {detail}"),
            Self::Unavailable(detail) => write!(f, "store unavailable: {detail}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<CodecError> for StoreError {
    fn from(value: CodecError) -> Self {
        Self::Decode(value)
    }
}

impl StoreError {
    fn is_corruption(&self) -> bool {
        match self {
            Self::Corrupt(_) => true,
            Self::Sqlite(rusqlite::Error::SqliteFailure(error, _)) => matches!(
                error.code,
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase
            ),
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StoreOpen {
    pub schema_version: i64,
    pub next_seq: u64,
    pub recovered_from: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct SessionLoad {
    pub sessions: Vec<InvestigationSession>,
    pub corrupt: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStats {
    pub rows: u64,
    pub oldest_ms: Option<u64>,
    /// Main database plus WAL, matching the historical `db_bytes` meaning.
    pub db_bytes: u64,
    pub main_bytes: u64,
    pub wal_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertReport {
    pub inserted: usize,
    pub evicted: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PruneReport {
    pub deleted_old: u64,
    pub deleted_cap: u64,
    pub remaining: u64,
}

pub struct Store {
    conn: Connection,
    path: PathBuf,
    retention_ms: u64,
    max_rows: u64,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("retention_ms", &self.retention_ms)
            .field("max_rows", &self.max_rows)
            .finish_non_exhaustive()
    }
}

impl Store {
    pub fn open(
        path: impl AsRef<Path>,
        config: StoreConfig,
    ) -> Result<(Self, StoreOpen), StoreError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        match Self::open_once(&path, config) {
            Ok((store, open)) => Ok((store, open)),
            Err(error) if error.is_corruption() && path.exists() => {
                let backup = backup_corrupt(&path)?;
                let (store, mut open) = Self::open_once(&path, config)?;
                open.recovered_from = Some(backup);
                Ok((store, open))
            }
            Err(error) => Err(error),
        }
    }

    fn open_once(path: &Path, config: StoreConfig) -> Result<(Self, StoreOpen), StoreError> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;

        // The check happens before any migration or write, so a damaged file is
        // preserved rather than partially rewritten.
        let integrity: String = match conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))
        {
            Ok(value) => value,
            Err(error) => return Err(corruption_or_sqlite(error)),
        };
        if integrity != "ok" {
            return Err(StoreError::Corrupt(integrity));
        }

        // Read and apply the schema before switching journal modes. A newer
        // database must be refused without rewriting its header.
        let schema_version = migrate(&conn)?;

        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;

        // Enforce the storage ceiling at the SQLite page level. This is a hard
        // stop, not a cleanup policy: when it is reached the writer pauses and
        // reports the failure instead of deleting valid history.
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
        let page_count: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        let requested_pages = (config.max_db_bytes / page_size.max(1) as u64).max(1) as i64;
        let max_pages = requested_pages.max(page_count);
        conn.pragma_update(None, "max_page_count", max_pages)?;

        let next_seq: u64 = conn
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM metric_sample",
                [],
                |row| row.get::<_, i64>(0),
            )?
            .max(0) as u64;

        Ok((
            Self {
                conn,
                path: path.to_path_buf(),
                retention_ms: config.retention_ms,
                max_rows: config.max_rows,
            },
            StoreOpen {
                schema_version,
                next_seq,
                recovered_from: None,
            },
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Insert a batch in one transaction. The row cap is enforced immediately
    /// after insert, so a burst cannot exceed the bound between retention sweeps.
    pub fn insert_batch(&mut self, batch: &[StoredSample]) -> Result<InsertReport, StoreError> {
        if batch.is_empty() {
            return Ok(InsertReport {
                inserted: 0,
                evicted: 0,
            });
        }
        let transaction = self.conn.transaction()?;
        insert_rows(&transaction, batch)?;
        let evicted = trim_to_rows(&transaction, self.max_rows)?;
        transaction.commit()?;
        Ok(InsertReport {
            inserted: batch.len(),
            evicted,
        })
    }

    /// Time retention first, then the row cap. The newest row is never deleted.
    pub fn prune(&mut self, now_ms: u64) -> Result<PruneReport, StoreError> {
        let transaction = self.conn.transaction()?;
        let cutoff = now_ms.saturating_sub(self.retention_ms);
        let deleted_old = transaction.execute(
            "DELETE FROM metric_sample WHERE captured_at_ms < ?1",
            params![cutoff as i64],
        )? as u64;
        let deleted_cap = trim_to_rows(&transaction, self.max_rows)?;
        let remaining: i64 =
            transaction.query_row("SELECT COUNT(*) FROM metric_sample", [], |row| row.get(0))?;
        transaction.commit()?;
        Ok(PruneReport {
            deleted_old,
            deleted_cap,
            remaining: remaining.max(0) as u64,
        })
    }

    /// Downsampled 24-hour chart projection, oldest first. The newest sample is
    /// appended if the bucket selection did not include it, so the chart always
    /// ends at the latest observation.
    pub fn chart_points(&self, now_ms: u64, limit: usize) -> Result<Vec<HistoryPoint>, StoreError> {
        let limit = limit.clamp(1, CHART_POINTS);
        let cutoff = now_ms.saturating_sub(self.retention_ms);
        let (rows, first_ms, last_ms): (i64, Option<i64>, Option<i64>) = self.conn.query_row(
            "SELECT COUNT(*), MIN(captured_at_ms), MAX(captured_at_ms)
             FROM metric_sample WHERE captured_at_ms >= ?1",
            params![cutoff as i64],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let mut points: Vec<HistoryPoint> = if (rows.max(0) as usize) <= limit {
            let mut statement = self.conn.prepare(
                "SELECT seq, captured_at_ms, cpu_pct, memory_pct, disk_pct
                 FROM metric_sample WHERE captured_at_ms >= ?1
                 ORDER BY captured_at_ms, seq LIMIT ?2",
            )?;
            statement
                .query_map(params![cutoff as i64, limit as i64], point_from_row)?
                .collect::<Result<_, _>>()?
        } else {
            // Bucket by the observed span, not the retention window: 580 rows
            // spanning ten minutes must produce a ten-minute chart, not three
            // points spread across a day.
            let span = last_ms
                .unwrap_or(0)
                .saturating_sub(first_ms.unwrap_or(0))
                .max(0) as u64;
            let bucket_ms = (span / limit as u64).max(1);
            let mut statement = self.conn.prepare(
                "SELECT seq, captured_at_ms, cpu_pct, memory_pct, disk_pct FROM (
                     SELECT seq, captured_at_ms, cpu_pct, memory_pct, disk_pct,
                            ROW_NUMBER() OVER (
                                PARTITION BY captured_at_ms / ?1
                                ORDER BY captured_at_ms, seq
                            ) AS rn
                     FROM metric_sample
                     WHERE captured_at_ms >= ?2
                 )
                 WHERE rn = 1
                 ORDER BY captured_at_ms
                 LIMIT ?3",
            )?;
            statement
                .query_map(
                    params![bucket_ms as i64, cutoff as i64, limit as i64],
                    point_from_row,
                )?
                .collect::<Result<_, _>>()?
        };

        if let Some(latest) = self.latest_point()?
            && points.last().map(|point| point.seq) != Some(latest.seq)
        {
            points.push(latest);
        }
        if points.len() > limit {
            points.drain(0..points.len() - limit);
        }
        Ok(points)
    }

    /// Full samples for inspection and restore tests, oldest first. The dashboard
    /// does not call this: it receives only the bounded chart projection.
    pub fn recent_samples(&self, limit: usize) -> Result<Vec<MetricSample>, StoreError> {
        let volumes = load_volumes(&self.conn)?;
        let brand = cpu_brand(&self.conn)?;
        let mut statement = self.conn.prepare(
            "SELECT seq, captured_at_ms, interval_ms, gap_before_ms,
                    cpu_pct, per_core, memory_pct,
                    memory_total_bytes, memory_used_bytes, memory_available_bytes,
                    swap_total_bytes, swap_used_bytes, disks
             FROM metric_sample
             ORDER BY captured_at_ms DESC, seq DESC LIMIT ?1",
        )?;
        let mut samples: Vec<MetricSample> = statement
            .query_map(params![limit.clamp(1, 10_000) as i64], |row| {
                let per_core = row.get::<_, Vec<u8>>(5)?;
                let disk_blob = row.get::<_, Vec<u8>>(12)?;
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, f64>(4)?,
                    per_core,
                    row.get::<_, f64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, i64>(11)?,
                    disk_blob,
                ))
            })?
            .map(|row| -> Result<MetricSample, StoreError> {
                let (
                    seq,
                    captured,
                    interval,
                    gap,
                    cpu_pct,
                    per_core_blob,
                    memory_pct,
                    memory_total,
                    memory_used,
                    memory_available,
                    swap_total,
                    swap_used,
                    disk_blob,
                ) = row?;
                let per_core = decode_per_core(&per_core_blob)?;
                let disks = decode_disks(&disk_blob, &volumes)?;
                Ok(MetricSample {
                    seq: seq.max(0) as u64,
                    captured_at_ms: captured.max(0) as u64,
                    interval_ms: interval.max(0) as u64,
                    gap_before_ms: gap.max(0) as u64,
                    cpu: CpuMetrics {
                        total_usage_pct: cpu_pct as f32,
                        core_count: per_core.len(),
                        per_core_usage_pct: per_core,
                        brand: brand.clone(),
                    },
                    memory: MemoryMetrics {
                        total_bytes: memory_total.max(0) as u64,
                        used_bytes: memory_used.max(0) as u64,
                        available_bytes: memory_available.max(0) as u64,
                        used_pct: memory_pct as f32,
                        swap_total_bytes: swap_total.max(0) as u64,
                        swap_used_bytes: swap_used.max(0) as u64,
                    },
                    disks,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        samples.reverse();
        Ok(samples)
    }

    /// Store only the bounded summary document. Raw session observations stay
    /// in memory while the session is active; the on-disk row is metadata plus
    /// the comparison needed to reopen the session.
    pub fn upsert_session(&mut self, session: &InvestigationSession) -> Result<(), StoreError> {
        let doc = serde_json::to_string(session)?;
        self.conn.execute(
            "INSERT INTO investigation_session (id, started_at_ms, updated_at_ms, doc_json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                 started_at_ms = excluded.started_at_ms,
                 updated_at_ms = excluded.updated_at_ms,
                 doc_json = excluded.doc_json",
            params![
                session.id,
                session.started_at_ms as i64,
                session.updated_at_ms as i64,
                doc
            ],
        )?;
        Ok(())
    }

    /// Corrupt or future-format documents are counted and skipped; one bad
    /// summary must not prevent the rest of the saved history from loading.
    pub fn load_sessions(&self) -> Result<SessionLoad, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT doc_json FROM investigation_session
             ORDER BY updated_at_ms DESC, id ASC LIMIT ?1",
        )?;
        let rows = statement
            .query_map(params![MAX_SAVED_SESSIONS as i64], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut load = SessionLoad::default();
        for row in rows {
            match serde_json::from_str::<InvestigationSession>(&row) {
                Ok(session) if session.schema_version == 1 && !session.id.is_empty() => {
                    load.sessions.push(session);
                }
                _ => load.corrupt += 1,
            }
        }
        Ok(load)
    }

    /// Sessions are summaries, not raw telemetry. Keep the newest bounded set
    /// and drop anything older than the stated metadata retention.
    pub fn prune_sessions(&mut self, now_ms: u64) -> Result<(), StoreError> {
        let cutoff = now_ms.saturating_sub(SESSION_RETENTION_MS);
        self.conn.execute(
            "DELETE FROM investigation_session WHERE updated_at_ms < ?1",
            params![cutoff as i64],
        )?;
        self.conn.execute(
            "DELETE FROM investigation_session WHERE id NOT IN (
                 SELECT id FROM investigation_session
                 ORDER BY updated_at_ms DESC, id ASC LIMIT ?1
             )",
            params![MAX_SAVED_SESSIONS as i64],
        )?;
        Ok(())
    }

    pub fn latest_captured_at(&self) -> Result<Option<u64>, StoreError> {
        let value: Option<i64> = self
            .conn
            .query_row("SELECT MAX(captured_at_ms) FROM metric_sample", [], |row| {
                row.get(0)
            })
            .optional()?
            .flatten();
        Ok(value.map(|millis| millis.max(0) as u64))
    }

    pub fn stats(&self) -> Result<StoreStats, StoreError> {
        let rows: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM metric_sample", [], |row| row.get(0))?;
        let oldest: Option<i64> = self
            .conn
            .query_row("SELECT MIN(captured_at_ms) FROM metric_sample", [], |row| {
                row.get(0)
            })
            .optional()?
            .flatten();
        let (main_bytes, wal_bytes) = database_sizes(&self.path);
        Ok(StoreStats {
            rows: rows.max(0) as u64,
            oldest_ms: oldest.map(|millis| millis.max(0) as u64),
            db_bytes: main_bytes.saturating_add(wal_bytes),
            main_bytes,
            wal_bytes,
        })
    }

    pub fn checkpoint(&self) -> Result<(), StoreError> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// The per-connection SQLite page ceiling, exposed so the storage-boundary
    /// test checks the connection that actually does the writing.
    pub fn max_page_count(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .query_row("PRAGMA max_page_count", [], |row| row.get(0))?)
    }

    pub fn page_size(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .query_row("PRAGMA page_size", [], |row| row.get(0))?)
    }

    /// `(average, maximum)` encoded payload size for per-core + disk blobs.
    /// Measurement tooling uses this to explain growth without reading samples.
    pub fn payload_size_stats(&self) -> Result<(u64, u64), StoreError> {
        let (average, maximum): (Option<f64>, Option<i64>) = self.conn.query_row(
            "SELECT AVG(LENGTH(per_core) + LENGTH(disks)), MAX(LENGTH(per_core) + LENGTH(disks))
             FROM metric_sample",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((
            average.unwrap_or(0.0).max(0.0) as u64,
            maximum.unwrap_or(0).max(0) as u64,
        ))
    }
}

fn migrate(conn: &Connection) -> Result<i64, StoreError> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS schema_meta (version INTEGER NOT NULL);")?;
    let found: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_meta",
        [],
        |row| row.get(0),
    )?;

    if found > SCHEMA_VERSION {
        return Err(StoreError::NewerSchema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    if found == SCHEMA_VERSION {
        return Ok(found);
    }

    // A brand-new database can be created directly at the current schema. This
    // avoids creating v1, copying zero rows, and vacuuming on every first launch.
    if found == 0 && !table_exists(conn, "metric_sample")? {
        let transaction = conn.unchecked_transaction()?;
        transaction.execute_batch(MIGRATION_2_SCHEMA)?;
        transaction.execute_batch(
            "ALTER TABLE metric_sample_v2 RENAME TO metric_sample;
             CREATE INDEX metric_sample_time ON metric_sample(captured_at_ms);",
        )?;
        transaction.execute_batch(MIGRATION_3_SCHEMA)?;
        transaction.execute("INSERT INTO schema_meta(version) VALUES (3)", [])?;
        transaction.commit()?;
        return Ok(SCHEMA_VERSION);
    }

    // Forward-only. Each migration and its version row commit together.
    let mut version = found;
    if version < 1 {
        // A pre-versioning database is treated as v1. `MIGRATION_1` is idempotent
        // for a table that already exists; the version row is what was missing.
        let transaction = conn.unchecked_transaction()?;
        transaction.execute_batch(MIGRATION_1)?;
        transaction.execute("INSERT INTO schema_meta(version) VALUES (1)", [])?;
        transaction.commit()?;
        version = 1;
    }
    if version < 2 {
        migrate_v1_to_v2(conn)?;
        // The copy leaves the old table's pages on the freelist. Leaving them
        // there would keep a migrated 64 MiB database above the 25 MiB target
        // until reuse, so compact once at the migration boundary.
        conn.execute_batch("VACUUM;")?;
        version = 2;
    }
    if version < 3 {
        migrate_v2_to_v3(conn)?;
    }

    Ok(SCHEMA_VERSION)
}

/// One-time v1 → v2 conversion. The old JSON is decoded into the core type, so
/// no sample is silently dropped. A malformed row aborts the transaction and the
/// original database remains readable by the previous build.
fn table_exists(conn: &Connection, name: &str) -> Result<bool, StoreError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn migrate_v2_to_v3(conn: &Connection) -> Result<(), StoreError> {
    let transaction = conn.unchecked_transaction()?;
    transaction.execute_batch(MIGRATION_3_SCHEMA)?;
    transaction.execute("INSERT INTO schema_meta(version) VALUES (3)", [])?;
    transaction.commit()?;
    Ok(())
}

fn migrate_v1_to_v2(conn: &Connection) -> Result<(), StoreError> {
    let transaction = conn.unchecked_transaction()?;
    // Rename first so the shared insert helper always targets the new table.
    // The old index goes away with the old table; the new one is built after the
    // conversion, which is cheaper than maintaining it during the copy.
    transaction.execute_batch("ALTER TABLE metric_sample RENAME TO metric_sample_v1;")?;
    transaction.execute_batch(MIGRATION_2_SCHEMA)?;
    transaction.execute_batch("ALTER TABLE metric_sample_v2 RENAME TO metric_sample;")?;

    let mut last_seq = 0i64;
    loop {
        let rows: Vec<(i64, i64, i64, i64, String)> = {
            let mut statement = transaction.prepare(
                "SELECT seq, captured_at_ms, interval_ms, gap_before_ms, detail_json
                 FROM metric_sample_v1 WHERE seq > ?1 ORDER BY seq LIMIT 256",
            )?;
            statement
                .query_map(params![last_seq], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })?
                .collect::<Result<_, _>>()?
        };
        if rows.is_empty() {
            break;
        }

        let mut batch = Vec::with_capacity(rows.len());
        for (seq, captured_at_ms, interval_ms, gap_before_ms, json) in &rows {
            let mut sample: MetricSample = serde_json::from_str(json)?;
            // The columns are authoritative for identity and timing; the JSON is
            // authoritative for the metric payload.
            sample.seq = (*seq).max(0) as u64;
            sample.captured_at_ms = (*captured_at_ms).max(0) as u64;
            batch.push(StoredSample::new(
                sample,
                (*interval_ms).max(0) as u64,
                (*gap_before_ms).max(0) as u64,
            ));
        }
        insert_rows(&transaction, &batch)?;
        last_seq = rows.last().map_or(last_seq, |row| row.0);
    }

    transaction.execute_batch(
        "DROP TABLE metric_sample_v1;
         CREATE INDEX metric_sample_time ON metric_sample(captured_at_ms);",
    )?;
    transaction.execute("INSERT INTO schema_meta(version) VALUES (2)", [])?;
    transaction.commit()?;
    Ok(())
}

fn insert_rows(transaction: &Transaction<'_>, batch: &[StoredSample]) -> Result<(), StoreError> {
    let mut insert = transaction.prepare(
        "INSERT INTO metric_sample
         (seq, captured_at_ms, interval_ms, gap_before_ms, cpu_pct, per_core,
          memory_pct, memory_total_bytes, memory_used_bytes, memory_available_bytes,
          swap_total_bytes, swap_used_bytes, disk_pct, disks)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?;
    let mut volumes = VolumeCache::default();

    for stored in batch {
        let sample = &stored.sample;
        let per_core = encode_per_core(&sample.cpu.per_core_usage_pct);
        let volume_ids = sample
            .disks
            .iter()
            .map(|disk| volumes.resolve(transaction, disk))
            .collect::<Result<Vec<_>, _>>()?;
        let disks = encode_disks(&sample.disks, &volume_ids)?;
        insert.execute(params![
            sample.seq as i64,
            sample.captured_at_ms as i64,
            stored.interval_ms as i64,
            stored.gap_before_ms as i64,
            f64::from(sample.cpu.total_usage_pct),
            per_core,
            f64::from(sample.memory.used_pct),
            sample.memory.total_bytes as i64,
            sample.memory.used_bytes as i64,
            sample.memory.available_bytes as i64,
            sample.memory.swap_total_bytes as i64,
            sample.memory.swap_used_bytes as i64,
            sample.max_disk_used_pct(),
            disks,
        ])?;
    }

    if let Some(brand) = batch
        .iter()
        .rev()
        .map(|stored| stored.sample.cpu.brand.trim())
        .find(|brand| !brand.is_empty())
    {
        let existing = cpu_brand(transaction)?;
        if existing != brand {
            transaction.execute(
                "INSERT INTO setting(key, value, updated_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value,
                                                updated_at_ms = excluded.updated_at_ms",
                params![CPU_BRAND_KEY, brand, now_ms() as i64],
            )?;
        }
    }
    Ok(())
}
#[derive(Default)]
struct VolumeCache {
    entries: HashMap<VolumeMeta, i64>,
}

impl VolumeCache {
    fn resolve(
        &mut self,
        transaction: &Transaction<'_>,
        disk: &DiskMetrics,
    ) -> Result<i64, StoreError> {
        let meta = VolumeMeta {
            label: disk.label.clone(),
            mount_point: disk.mount_point.clone(),
            file_system: disk.file_system.clone(),
            kind: disk.kind.clone(),
            removable: disk.removable,
        };
        if let Some(id) = self.entries.get(&meta) {
            return Ok(*id);
        }

        let existing: Option<i64> = transaction
            .query_row(
                "SELECT id FROM volume
                 WHERE mount_point = ?1 AND label = ?2 AND file_system = ?3
                   AND kind = ?4 AND removable = ?5",
                params![
                    meta.mount_point,
                    meta.label,
                    meta.file_system,
                    meta.kind,
                    i64::from(meta.removable)
                ],
                |row| row.get(0),
            )
            .optional()?;

        let id = match existing {
            Some(id) => id,
            None => transaction.query_row(
                "INSERT INTO volume(mount_point, label, file_system, kind, removable)
                 VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
                params![
                    meta.mount_point,
                    meta.label,
                    meta.file_system,
                    meta.kind,
                    i64::from(meta.removable)
                ],
                |row| row.get::<_, i64>(0),
            )?,
        };
        self.entries.insert(meta, id);
        Ok(id)
    }
}

fn load_volumes(conn: &Connection) -> Result<HashMap<i64, VolumeMeta>, StoreError> {
    let mut statement =
        conn.prepare("SELECT id, label, mount_point, file_system, kind, removable FROM volume")?;
    let volumes = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                VolumeMeta {
                    label: row.get(1)?,
                    mount_point: row.get(2)?,
                    file_system: row.get(3)?,
                    kind: row.get(4)?,
                    removable: row.get::<_, i64>(5)? != 0,
                },
            ))
        })?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(volumes)
}

fn cpu_brand(conn: &Connection) -> Result<String, StoreError> {
    let brand = conn
        .query_row(
            "SELECT value FROM setting WHERE key = ?1",
            params![CPU_BRAND_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or_default();
    Ok(brand)
}

fn trim_to_rows(transaction: &Transaction<'_>, max_rows: u64) -> Result<u64, StoreError> {
    let rows: i64 =
        transaction.query_row("SELECT COUNT(*) FROM metric_sample", [], |row| row.get(0))?;
    let overflow = (rows.max(0) as u64).saturating_sub(max_rows);
    if overflow == 0 {
        return Ok(0);
    }
    let deleted = transaction.execute(
        "DELETE FROM metric_sample WHERE seq IN (
             SELECT seq FROM metric_sample
             ORDER BY captured_at_ms ASC, seq ASC
             LIMIT ?1
         )",
        params![overflow.min(i64::MAX as u64) as i64],
    )?;
    Ok(deleted as u64)
}

fn point_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryPoint> {
    Ok(HistoryPoint {
        seq: row.get::<_, i64>(0)?.max(0) as u64,
        captured_at_ms: row.get::<_, i64>(1)?.max(0) as u64,
        cpu_pct: row.get(2)?,
        memory_pct: row.get(3)?,
        max_disk_pct: row.get(4)?,
    })
}

impl Store {
    fn latest_point(&self) -> Result<Option<HistoryPoint>, StoreError> {
        let point = self
            .conn
            .query_row(
                "SELECT seq, captured_at_ms, cpu_pct, memory_pct, disk_pct
                 FROM metric_sample ORDER BY captured_at_ms DESC, seq DESC LIMIT 1",
                [],
                point_from_row,
            )
            .optional()?;
        Ok(point)
    }
}

fn database_sizes(path: &Path) -> (u64, u64) {
    let main = fs::metadata(path).map_or(0, |metadata| metadata.len());
    let wal = fs::metadata(path_with_suffix(path, "-wal")).map_or(0, |metadata| metadata.len());
    (main, wal)
}

fn path_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn backup_corrupt(path: &Path) -> Result<PathBuf, StoreError> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis());
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("metrics");
    let backup = path.with_file_name(format!("{stem}.corrupt-{stamp}.db"));

    fs::rename(path, &backup)?;
    for suffix in ["-wal", "-shm"] {
        let from = path_with_suffix(path, suffix);
        if from.exists() {
            let to = path_with_suffix(&backup, suffix);
            fs::rename(from, to)?;
        }
    }
    Ok(backup)
}

fn corruption_or_sqlite(error: rusqlite::Error) -> StoreError {
    match &error {
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(
                code.code,
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase
            ) =>
        {
            StoreError::Corrupt(error.to_string())
        }
        _ => StoreError::Sqlite(error),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}
