//! # doctor-core
//!
//! The whole diagnostic brain of System Doctor, with no UI dependency.
//!
//! ```text
//!  platform adapter        engine                     consumer
//!  ────────────────        ──────────────────────     ────────────────
//!  SysCollector      →     MetricSample     →   rules::evaluate   →   DiagnosticReport
//!  (sysinfo)               bounded history      (deterministic)       (evidence)
//! ```
//!
//! * [`collector`] is the only module that touches the operating system.
//! * [`metrics`] is the boundary: platform adapters produce these types.
//! * [`rules`] is pure and deterministic: same samples in, same report out.
//! * [`service`] owns the sampling thread and the bounded history.
//!
//! No network, no telemetry, no AI, no persistence.

pub mod collector;
pub mod config;
pub mod diagnosis;
pub mod fixtures;
pub mod history;
pub mod metrics;
pub mod rules;
pub mod service;

pub use config::MonitorConfig;
pub use diagnosis::{Confidence, DiagnosticReport, Evidence, Finding, HealthStatus, Severity};
pub use metrics::{CpuMetrics, DiskMetrics, HistoryPoint, MemoryMetrics, MetricSample};
pub use service::{DashboardState, EngineInfo, MonitorHandle, SamplerStats};
