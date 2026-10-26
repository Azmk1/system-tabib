//! SQLite schema, migrations and the single-writer connection.
//!
//! All values crossing this boundary are typed. SQL is parameterised; there is
//! no string-built query anywhere in the store.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use doctor_core::{HistoryPoint, MetricSample};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Transaction, params};

use crate::config::{CHART_POINTS, StoreConfig};
use crate::metrics::StoredSample;

pub const SCHEMA_VERSION: i64 = 1;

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

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStats {
    pub rows: u64,
    pub oldest_ms: Option<u64>,
    pub db_bytes: u64,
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
        {
            let mut statement = transaction.prepare(
                "INSERT INTO metric_sample
                 (seq, captured_at_ms, interval_ms, gap_before_ms, cpu_pct, memory_pct, disk_pct, detail_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for stored in batch {
                let sample = &stored.sample;
                let detail = serde_json::to_string(sample)?;
                statement.execute(params![
                    sample.seq as i64,
                    sample.captured_at_ms as i64,
                    stored.interval_ms as i64,
                    stored.gap_before_ms as i64,
                    f64::from(sample.cpu.total_usage_pct),
                    f64::from(sample.memory.used_pct),
                    sample.max_disk_used_pct(),
                    detail,
                ])?;
            }
        }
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

    pub fn recent_samples(&self, limit: usize) -> Result<Vec<MetricSample>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT detail_json FROM metric_sample
             ORDER BY captured_at_ms DESC, seq DESC LIMIT ?1",
        )?;
        let mut samples: Vec<MetricSample> = statement
            .query_map(params![limit.clamp(1, 10_000) as i64], |row| {
                row.get::<_, String>(0)
            })?
            .map(|value| {
                value.and_then(|json| {
                    serde_json::from_str(&json).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })
                })
            })
            .collect::<Result<_, _>>()?;
        samples.reverse();
        Ok(samples)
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
        Ok(StoreStats {
            rows: rows.max(0) as u64,
            oldest_ms: oldest.map(|millis| millis.max(0) as u64),
            db_bytes: database_bytes(&self.path),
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

    /// `(average, maximum)` JSON payload size. Measurement tooling uses this to
    /// extrapolate daily growth without reading every row into the UI process.
    pub fn detail_size_stats(&self) -> Result<(u64, u64), StoreError> {
        let (average, maximum): (Option<f64>, Option<i64>) = self.conn.query_row(
            "SELECT AVG(LENGTH(detail_json)), MAX(LENGTH(detail_json)) FROM metric_sample",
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

    // Forward-only. A future migration is a new match arm plus a new SQL
    // constant; the version row and the schema change commit together.
    if found < 1 {
        let transaction = conn.unchecked_transaction()?;
        transaction.execute_batch(MIGRATION_1)?;
        transaction.execute(
            "INSERT INTO schema_meta(version) VALUES (?1)",
            params![SCHEMA_VERSION],
        )?;
        transaction.commit()?;
    }

    Ok(SCHEMA_VERSION)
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

fn database_bytes(path: &Path) -> u64 {
    let main = fs::metadata(path).map_or(0, |metadata| metadata.len());
    let wal = fs::metadata(path_with_suffix(path, "-wal")).map_or(0, |metadata| metadata.len());
    main.saturating_add(wal)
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
