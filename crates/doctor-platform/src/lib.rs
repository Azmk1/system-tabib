//! Operating-system adapters for System Doctor.
//!
//! This crate is the only place that knows about `sysinfo` (and, later, Win32,
//! IOKit and Linux interfaces). It fills the typed contracts from
//! `doctor-core`; the diagnostic core never depends on it.

mod cleanup;
mod collector;
mod processes;
mod purge;
mod startup;
mod storage;

pub use cleanup::{
    CleanupFailure, QuarantineMove, available_bytes, count_unknown_quarantine_entries,
    inspect_quarantine_entry, inspect_target, planned_quarantine_path, quarantine_target,
    restore_target, verify_quarantine_target,
};
pub use collector::{DISK_REFRESH_INTERVAL, SysCollector, now_ms};
pub use processes::{PlatformProcessCollector, ProcessTimings};
pub use purge::{PurgeTreeFailure, PurgeTreeResult, observe_purge_entry, purge_quarantine_entry};
pub use startup::{
    BackgroundProcess, StartupItem, StartupReport, performance_context, startup_inventory,
};
pub use storage::{ScanLimits, StorageScanHandle, revalidate_candidate, scan_once};
