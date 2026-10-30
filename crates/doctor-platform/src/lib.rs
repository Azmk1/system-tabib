//! Operating-system adapters for System Doctor.
//!
//! This crate is the only place that knows about `sysinfo` (and, later, Win32,
//! IOKit and Linux interfaces). It fills the typed contracts from
//! `doctor-core`; the diagnostic core never depends on it.

mod collector;
mod processes;
mod storage;

pub use collector::{DISK_REFRESH_INTERVAL, SysCollector, now_ms};
pub use processes::{PlatformProcessCollector, ProcessTimings};
pub use storage::{ScanLimits, StorageScanHandle, revalidate_candidate, scan_once};
