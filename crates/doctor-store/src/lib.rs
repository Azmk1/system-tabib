//! Local SQLite persistence for System Doctor.
//!
//! One writer thread owns one connection. The sampler only pushes into a
//! bounded queue and never blocks on the disk. The dashboard reads a snapshot
//! assembled by the writer, so no database call happens on the UI thread.
//!
//! Retention applies **only** to `metric_sample`. There is no audit table in
//! this Phase 1 store because there are no interventions yet; when one lands it
//! gets a separate append-only table and its own policy.

mod codec;
mod config;
mod db;
mod metrics;
mod writer;

use std::path::PathBuf;

pub use config::{CHART_POINTS, MAX_DB_BYTES, MAX_ROWS, RETENTION_MS, StoreConfig};
pub use db::{
    InsertReport, PruneReport, SCHEMA_VERSION, SessionLoad, Store, StoreError, StoreOpen,
    StoreStats,
};
pub use metrics::StoredSample;
pub use writer::{StoreHandle, StoreSender, StoreSnapshot, StoreState, StoreStatus, start};

/// `%LOCALAPPDATA%\SystemDoctor\metrics.db` on Windows, the platform data
/// directory elsewhere. Creating the directory is the store's job.
pub fn default_db_path() -> PathBuf {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    };
    base.unwrap_or_else(|| PathBuf::from("."))
        .join("SystemDoctor")
        .join("metrics.db")
}
