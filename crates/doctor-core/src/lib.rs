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
//! * [`metrics`] is the boundary: platform adapters produce these types.
//! * [`rules`] is pure and deterministic: same samples in, same report out.
//! * [`service`] owns the sampling thread and the bounded history; a platform
//!   crate supplies the [`Collector`] implementation.
//!
//! No OS API, network, telemetry, AI, SQLite or Tauri is reachable from here.

pub mod cleanup;
pub mod config;
pub mod diagnosis;
pub mod fixtures;
pub mod history;
pub mod investigation;
pub mod metrics;
pub mod notifications;
pub mod performance;
pub mod process_rules;
pub mod processes;
pub mod purge;
pub mod rules;
pub mod service;
pub mod storage;
pub mod storage_plan;

pub use config::MonitorConfig;
pub use diagnosis::{
    Confidence, DiagnosticReport, Evidence, Finding, HealthStatus, ProcessReport, Severity,
};
pub use metrics::{
    CpuMetrics, DiskMetrics, HistoryPoint, MemoryMetrics, MetricSample, PlatformInfo,
};
pub use notifications::{
    EvaluationContext, GLOBAL_LIMIT, GLOBAL_WINDOW_MS, NotificationDashboard, NotificationDecision,
    NotificationDelivery, NotificationPermission, NotificationPersisted, NotificationPolicy,
    NotificationReason, NotificationRequest, NotificationRuntimeStats, NotificationSettings,
    NotificationState, RULE_COOLDOWN_MS,
};
pub use performance::{
    CpuImpact, MemoryPressure, PerformanceInput, PerformanceReport, PressureLevel,
    ProcessContribution, StartupAssociation, StartupContext, StartupImpact, StartupMatch,
    StartupSourceLine,
};
pub use processes::{
    MAX_COLLECTED_PROCESSES, PROCESS_HISTORY_POINTS, PROCESS_INTERVAL_MS, ProcessAccess,
    ProcessCollection, ProcessCollector, ProcessDashboard, ProcessEntry, ProcessHistoryPoint,
    ProcessKey, ProcessMonitorConfig, ProcessMonitorHandle, ProcessObserver, ProcessSamplerStats,
    ProcessStatus, SystemMemoryBreakdown,
};
pub use service::{
    Collector, DashboardState, EngineInfo, MonitorHandle, ReportObserver, SampleObserver,
    SamplerStats,
};
