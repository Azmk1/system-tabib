//! Deterministic performance-impact analysis over existing telemetry.
//!
//! This module owns no collector and starts no thread. It is a pure function of
//! one system snapshot, one bounded process snapshot, startup evidence already
//! read by the Startup Investigator, and the existing process rules. Same input,
//! byte-identical report.
//!
//! The central accounting rule: working sets, private commit, cache, kernel
//! memory and commit charge are separate observations. They overlap, and the
//! module never adds them into a physical-RAM total.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::diagnosis::{Confidence, Evidence, Finding, HealthStatus, ProcessReport, Severity};
use crate::metrics::{CpuMetrics, HistoryPoint};
use crate::processes::{
    ProcessAccess, ProcessEntry, ProcessHistoryPoint, ProcessKey, SystemMemoryBreakdown,
};

/// Rules evaluated by this module. Sustained process CPU and private growth are
/// included from the existing process report and counted separately.
pub const PERFORMANCE_RULES_EVALUATED: usize = 9;
/// Three process-sampler intervals. Older process snapshots are stale evidence.
pub const STALE_SAMPLE_MS: u64 = 15_000;
/// A contributor list longer than this is noise, not an explanation.
pub const MAX_CONTRIBUTORS: usize = 12;
/// Bounded startup associations sent to the UI.
pub const MAX_STARTUP_ASSOCIATIONS: usize = 20;
/// System chart history is downsampled; never analyze more than one minute.
const MAX_SYSTEM_HISTORY: usize = 60;
const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

const PHYSICAL_HIGH_PCT: f32 = 85.0;
const PHYSICAL_CRITICAL_PCT: f32 = 92.0;
const PHYSICAL_MODERATE_PCT: f32 = 70.0;
const COMMIT_HIGH_PCT: f32 = 90.0;
const COMMIT_CRITICAL_PCT: f32 = 95.0;
const COMMIT_MODERATE_PCT: f32 = 75.0;
const TREND_MIN_POINTS: usize = 6;
const TREND_MIN_SPAN_MS: u64 = 10_000;
const TREND_MIN_CHANGE_PCT: f32 = 5.0;
const PROCESS_TREND_MIN_POINTS: usize = 4;
const PROCESS_TREND_MIN_SPAN_MS: u64 = 10_000;
const PROCESS_TREND_MIN_BYTES: u64 = 16 * MIB;
const PROCESS_TREND_MIN_RATIO: f64 = 0.05;
const UNATTRIBUTED_MIN_SHARE_PCT: f32 = 40.0;
const UNATTRIBUTED_MAX_TOP_PCT: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PressureLevel {
    Low,
    Moderate,
    High,
    Critical,
}

impl PressureLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Moderate => "moderate",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrendDirection {
    Rising,
    Falling,
    Flat,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryTrend {
    pub direction: TrendDirection,
    pub change_pct_points: f32,
    pub from_pct: f32,
    pub to_pct: f32,
    pub span_ms: u64,
    pub samples: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivateTrend {
    pub direction: TrendDirection,
    pub change_bytes: i64,
    pub change_pct: f32,
    pub span_ms: u64,
    pub samples: usize,
}

/// Startup evidence already produced by the on-demand Startup Investigator.
/// The shell maps its report into this compact shape; this module verifies the
/// process identity again before using it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupContext {
    pub captured_at_ms: u64,
    pub sample_age_ms: u64,
    pub partial: bool,
    pub item_count: usize,
    pub enabled_count: usize,
    pub sources: Vec<StartupSourceLine>,
    pub matches: Vec<StartupMatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupSourceLine {
    pub name: String,
    pub status: String,
    pub items: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupMatch {
    pub name: String,
    pub source: String,
    pub mechanism: String,
    pub command: Option<String>,
    pub enabled: Option<bool>,
    pub process_pid: u32,
    pub process_started_at_ms: u64,
    /// How the platform matched the entry to the process. Path equality only.
    pub match_basis: String,
}

/// Everything the analysis may read. All fields are existing observations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceInput {
    pub captured_at_ms: u64,
    pub logical_cores: u32,
    pub cpu: Option<CpuMetrics>,
    pub memory: Option<SystemMemoryBreakdown>,
    /// Downsampled chart history from the existing system sampler.
    pub system_history: Vec<HistoryPoint>,
    /// Full bounded collector rows, with shortlist history merged by the shell.
    pub processes: Vec<ProcessEntry>,
    /// The shortlist rows that carry retained history. The shell passes the
    /// dashboard rows separately because the full collector rows are history-free.
    pub tracked_processes: Vec<ProcessEntry>,
    pub process_report: ProcessReport,
    pub process_interval_ms: u64,
    pub process_sampled_at_ms: u64,
    pub process_denied_count: usize,
    pub startup: Option<StartupContext>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPressure {
    pub total_physical_bytes: u64,
    pub available_physical_bytes: u64,
    pub used_physical_bytes: u64,
    pub used_pct: f32,
    pub committed_bytes: u64,
    pub commit_limit_bytes: u64,
    pub commit_pct: Option<f32>,
    pub system_cache_bytes: Option<u64>,
    pub kernel_paged_bytes: Option<u64>,
    pub kernel_nonpaged_bytes: Option<u64>,
    pub process_working_set_sum_bytes: u64,
    pub process_private_committed_sum_bytes: u64,
    pub observed_processes: usize,
    pub inaccessible_processes: usize,
    /// Physical in use minus the sum of readable working sets, when that sum is
    /// smaller. Shared pages and cache make this a lower-bound-shaped hint, not
    /// an "unattributed memory" partition.
    pub working_set_not_covered_bytes: Option<u64>,
    pub largest_readable_working_set_bytes: u64,
    pub level: PressureLevel,
    pub trend: Option<MemoryTrend>,
    pub explanation: String,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuImpact {
    pub total_pct: Option<f32>,
    pub average_pct: Option<f32>,
    pub peak_pct: Option<f32>,
    pub window_ms: u64,
    pub samples: usize,
    pub logical_cores: u32,
    pub sustained_processes: usize,
    pub repeated_high_processes: usize,
    pub transient_high_processes: usize,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessContribution {
    pub pid: u32,
    pub started_at_ms: u64,
    pub name: String,
    pub private_committed_bytes: Option<u64>,
    pub working_set_bytes: Option<u64>,
    pub cpu_one_core_pct: Option<f32>,
    pub cpu_total_pct: Option<f32>,
    pub share_of_private_sum_pct: Option<f32>,
    pub share_of_working_sum_pct: Option<f32>,
    pub history_samples: usize,
    pub private_trend: Option<PrivateTrend>,
    pub startup_item: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupProcessMatch {
    pub pid: u32,
    pub started_at_ms: u64,
    pub name: String,
    pub private_committed_bytes: Option<u64>,
    pub working_set_bytes: Option<u64>,
    pub cpu_one_core_pct: Option<f32>,
    pub cpu_total_pct: Option<f32>,
    pub history_samples: usize,
    pub confidence: Confidence,
    pub basis: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupAssociation {
    pub name: String,
    pub source: String,
    pub mechanism: String,
    pub command: Option<String>,
    pub enabled: Option<bool>,
    pub matches: Vec<StartupProcessMatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupImpact {
    /// False when the Startup Investigator has not run since this dashboard
    /// session started. A missing association is then "not checked".
    pub ran: bool,
    pub stale: bool,
    pub partial: bool,
    pub captured_at_ms: u64,
    pub sample_age_ms: u64,
    pub item_count: usize,
    pub enabled_count: usize,
    pub matched_items: usize,
    pub sources: Vec<StartupSourceLine>,
    pub associations: Vec<StartupAssociation>,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceReport {
    pub generated_at_ms: u64,
    pub sampled_at_ms: u64,
    pub sample_age_ms: u64,
    pub logical_cores: u32,
    pub memory: Option<MemoryPressure>,
    pub cpu: CpuImpact,
    pub contributors: Vec<ProcessContribution>,
    pub startup: StartupImpact,
    pub findings: Vec<Finding>,
    pub rules_evaluated: usize,
    pub status: HealthStatus,
    pub limitations: Vec<String>,
}

/// Analyze one snapshot. This function is pure and bounded by its inputs.
pub fn analyze(mut input: PerformanceInput) -> PerformanceReport {
    let now = input.captured_at_ms;
    input.logical_cores = input.logical_cores.max(1);

    // The full collector rows do not carry history; merge the shortlist history
    // by stable identity (PID + creation time), never by PID alone.
    let mut tracked: HashMap<ProcessKey, ProcessEntry> = input
        .tracked_processes
        .iter()
        .cloned()
        .map(|process| (process.key(), process))
        .collect();
    let mut rows = if input.processes.is_empty() {
        input.tracked_processes.clone()
    } else {
        std::mem::take(&mut input.processes)
    };
    for row in &mut rows {
        if let Some(process) = tracked.remove(&row.key()) {
            row.history = process.history;
        }
    }
    rows.sort_by(|a, b| {
        a.pid
            .cmp(&b.pid)
            .then_with(|| a.started_at_ms.cmp(&b.started_at_ms))
    });
    rows.dedup_by(|a, b| a.key() == b.key());

    let has_process_sample = input.process_sampled_at_ms != 0;
    let sample_age_ms = if has_process_sample {
        now.saturating_sub(input.process_sampled_at_ms)
    } else {
        0
    };
    let fresh = has_process_sample && sample_age_ms <= STALE_SAMPLE_MS;

    let memory = input.memory.as_ref().map(|memory| {
        memory_pressure(
            memory,
            &input.system_history,
            input.process_denied_count,
            fresh,
            &rows,
        )
    });
    let cpu = cpu_impact(
        input.cpu.as_ref(),
        &input.system_history,
        &rows,
        input.process_interval_ms,
        input.logical_cores,
    );

    let startup = startup_impact(input.startup.as_ref(), &rows, fresh);
    let contributors = contributors(&rows, memory.as_ref(), &startup);
    let mut findings = performance_findings(
        memory.as_ref(),
        &cpu,
        &contributors,
        &startup,
        has_process_sample,
        sample_age_ms,
    );
    // Sustained CPU and private-growth findings already have stable rule ids,
    // evidence and safe next steps. Reuse them instead of re-deriving a verdict.
    findings.extend(input.process_report.findings.clone());
    findings.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.rule_id.cmp(&b.rule_id))
            .then_with(|| a.title.cmp(&b.title))
    });
    findings.dedup_by(|a, b| a.rule_id == b.rule_id && a.title == b.title);

    let status = match findings.iter().map(|finding| finding.severity).max() {
        Some(Severity::Critical) => HealthStatus::Degraded,
        Some(Severity::Warning) | Some(Severity::Info) => HealthStatus::Attention,
        None if !has_process_sample || !fresh || input.process_report.samples_analyzed < 2 => {
            HealthStatus::WarmingUp
        }
        None => HealthStatus::Healthy,
    };

    let inaccessible = if input.process_denied_count > 0 {
        input.process_denied_count
    } else {
        rows.iter()
            .filter(|process| process.access == ProcessAccess::Denied)
            .count()
    };
    let mut limitations = vec![
        "Counters overlap. Working sets, private commit, system cache and kernel memory are not additive and do not form a partition of physical RAM."
            .into(),
        "Closing a process does not guarantee that its whole working set becomes available; shared pages, cache and the operating system's decisions also matter."
            .into(),
        "The process snapshot is one pass. History covers at most 12 retained points and resets at a sampling gap, sleep or resume."
            .into(),
        "Foreground and background processes are not distinguished, and short-lived processes can be missed by five-second sampling."
            .into(),
        "System history is a downsampled chart window used only for direction, never for byte-precise accounting."
            .into(),
    ];
    if inaccessible > 0 {
        limitations.push(format!(
            "{inaccessible} process rows were inaccessible; their memory is absent from the readable sums, not zero."
        ));
    }
    if !fresh {
        limitations.push(if has_process_sample {
            format!(
                "The process sample is {} s old; process rows and startup matches describe that sample, not this moment.",
                sample_age_ms / 1000
            )
        } else {
            "No process sample is available; process attribution and startup matching are unavailable.".into()
        });
    }
    if !startup.ran {
        limitations.push(
            "Startup inventory has not run in this dashboard session, so startup associations were not checked. A missing association is not evidence of absence."
                .into(),
        );
    } else if startup.stale {
        limitations.push(
            "Startup associations reuse an older process sample; they describe that sample and do not prove current running state."
                .into(),
        );
    }
    if !input.process_report.findings.is_empty() {
        limitations.push(format!(
            "{} finding(s) are reused from the existing process rules over the shortlist; they are not a second CPU or memory measurement pass.",
            input.process_report.findings.len()
        ));
    }

    PerformanceReport {
        generated_at_ms: now,
        sampled_at_ms: input.process_sampled_at_ms,
        sample_age_ms,
        logical_cores: input.logical_cores,
        memory,
        cpu,
        contributors,
        startup,
        findings,
        rules_evaluated: PERFORMANCE_RULES_EVALUATED + input.process_report.rules_evaluated,
        status,
        limitations,
    }
}

fn memory_pressure(
    memory: &SystemMemoryBreakdown,
    history: &[HistoryPoint],
    inaccessible_processes: usize,
    fresh: bool,
    rows: &[ProcessEntry],
) -> MemoryPressure {
    let used = memory
        .total_physical_bytes
        .saturating_sub(memory.available_physical_bytes);
    let used_pct = if memory.total_physical_bytes == 0 {
        0.0
    } else {
        (used as f64 / memory.total_physical_bytes as f64 * 100.0) as f32
    };
    let commit_pct = (memory.commit_limit_bytes > 0)
        .then(|| (memory.committed_bytes as f64 / memory.commit_limit_bytes as f64 * 100.0) as f32);
    let level = pressure_level(used_pct, commit_pct);
    let not_covered = (memory.process_working_set_sum_bytes > 0
        && used > memory.process_working_set_sum_bytes)
        .then(|| used - memory.process_working_set_sum_bytes);
    let trend = memory_trend(history);
    let largest_readable_working_set_bytes = rows
        .iter()
        .filter_map(|process| process.working_set_bytes)
        .max()
        .unwrap_or(0);

    let mut notes = vec![
        "Physical used = total physical − available physical from GlobalMemoryStatusEx.".into(),
        "Process working sets are resident pages summed per process; shared pages appear more than once.".into(),
        "Private commit is commit charge from PROCESS_MEMORY_COUNTERS_EX.PrivateUsage; it can exceed physical RAM and is not residency.".into(),
        "System cache overlaps available pages and process working sets. Kernel memory is a separate system-wide counter.".into(),
        "The remainder is not a measured \"other\" process bucket: it can include cache, kernel, shared pages, compression and unreadable processes."
            .into(),
    ];
    if let Some(bytes) = not_covered {
        notes.push(format!(
            "{:.2} GiB of used physical memory is not covered by the sum of readable working sets ({} processes). This is a hint about coverage, not an attribution.",
            bytes as f64 / GIB as f64,
            memory.observed_processes
        ));
    } else if memory.process_working_set_sum_bytes > 0 {
        notes.push(
            "The readable working-set sum exceeds physical used; shared pages are counted in each process, so the difference cannot be attributed by subtraction."
                .into(),
        );
    }
    if !fresh {
        notes.push(
            "Pressure describes the retained snapshot, not a live reading; re-analyze after the next sample."
                .into(),
        );
    }

    let commit_text = format!("{:.1} GiB", memory.committed_bytes as f64 / GIB as f64);
    let explanation = format!(
        "{:.1}% of physical RAM is in use ({:.1} GiB of {:.1} GiB), with {:.1} GiB available. {} Combined pressure is {} from the physical thresholds and commit charge; {}",
        used_pct,
        used as f64 / GIB as f64,
        memory.total_physical_bytes as f64 / GIB as f64,
        memory.available_physical_bytes as f64 / GIB as f64,
        match commit_pct {
            Some(pct) => format!(
                "Commit charge is {} of the commit limit ({:.1}%).",
                commit_text, pct
            ),
            None => "The commit limit is unavailable on this pass.".to_string(),
        },
        level.label(),
        match trend {
            Some(ref trend) => format!(
                "Physical use moved {:+.1} percentage points over {} s.",
                trend.change_pct_points,
                trend.span_ms / 1000
            ),
            None => "Not enough recent system history to describe a direction.".to_string(),
        }
    );

    MemoryPressure {
        total_physical_bytes: memory.total_physical_bytes,
        available_physical_bytes: memory.available_physical_bytes,
        used_physical_bytes: used,
        used_pct,
        committed_bytes: memory.committed_bytes,
        commit_limit_bytes: memory.commit_limit_bytes,
        commit_pct,
        system_cache_bytes: memory.system_cache_bytes,
        kernel_paged_bytes: memory.kernel_paged_bytes,
        kernel_nonpaged_bytes: memory.kernel_nonpaged_bytes,
        process_working_set_sum_bytes: memory.process_working_set_sum_bytes,
        process_private_committed_sum_bytes: memory.process_private_committed_sum_bytes,
        observed_processes: memory.observed_processes,
        inaccessible_processes,
        working_set_not_covered_bytes: not_covered,
        largest_readable_working_set_bytes,
        level,
        trend,
        explanation,
        notes,
    }
}

fn pressure_level(used_pct: f32, commit_pct: Option<f32>) -> PressureLevel {
    let physical = if used_pct >= PHYSICAL_CRITICAL_PCT {
        PressureLevel::Critical
    } else if used_pct >= PHYSICAL_HIGH_PCT {
        PressureLevel::High
    } else if used_pct >= PHYSICAL_MODERATE_PCT {
        PressureLevel::Moderate
    } else {
        PressureLevel::Low
    };
    let commit = match commit_pct {
        Some(pct) if pct >= COMMIT_CRITICAL_PCT => PressureLevel::Critical,
        Some(pct) if pct >= COMMIT_HIGH_PCT => PressureLevel::High,
        Some(pct) if pct >= COMMIT_MODERATE_PCT => PressureLevel::Moderate,
        _ => PressureLevel::Low,
    };
    physical.max(commit)
}

fn memory_trend(history: &[HistoryPoint]) -> Option<MemoryTrend> {
    if history.len() < TREND_MIN_POINTS {
        return None;
    }
    let window = &history[history.len().saturating_sub(MAX_SYSTEM_HISTORY)..];
    let first = window.first()?;
    let last = window.last()?;
    let span = last.captured_at_ms.saturating_sub(first.captured_at_ms);
    if span < TREND_MIN_SPAN_MS {
        return None;
    }
    let change = last.memory_pct - first.memory_pct;
    let direction = if change >= TREND_MIN_CHANGE_PCT {
        TrendDirection::Rising
    } else if change <= -TREND_MIN_CHANGE_PCT {
        TrendDirection::Falling
    } else {
        TrendDirection::Flat
    };
    Some(MemoryTrend {
        direction,
        change_pct_points: change,
        from_pct: first.memory_pct,
        to_pct: last.memory_pct,
        span_ms: span,
        samples: window.len(),
    })
}

fn cpu_impact(
    cpu: Option<&CpuMetrics>,
    history: &[HistoryPoint],
    processes: &[ProcessEntry],
    interval_ms: u64,
    logical_cores: u32,
) -> CpuImpact {
    let total_pct = cpu.map(|cpu| cpu.total_usage_pct);
    let window = &history[history.len().saturating_sub(MAX_SYSTEM_HISTORY)..];
    let span = window
        .last()
        .zip(window.first())
        .map_or(0, |(last, first)| {
            last.captured_at_ms.saturating_sub(first.captured_at_ms)
        });
    let average_pct = (!window.is_empty())
        .then(|| window.iter().map(|point| point.cpu_pct).sum::<f32>() / window.len() as f32);
    let peak_pct = window.iter().map(|point| point.cpu_pct).reduce(f32::max);

    let mut sustained = 0;
    let mut repeated = 0;
    let mut transient = 0;
    for process in processes {
        let points = &process.history;
        if points.is_empty() {
            continue;
        }
        if sustained_cpu(points, interval_ms) {
            sustained += 1;
            continue;
        }
        let high = points
            .iter()
            .filter(|point| {
                point
                    .cpu_one_core_pct
                    .is_some_and(|value| value >= crate::process_rules::CPU_MIN_ONE_CORE_PCT)
            })
            .count();
        if high >= 3 {
            repeated += 1;
        } else if high > 0 {
            transient += 1;
        }
    }

    let explanation = match (total_pct, average_pct) {
        (Some(now), Some(avg)) => format!(
            "Total CPU is {:.1}% now, averaging {:.1}% over {:.0} s ({} samples, peak {:.1}%). {} process(es) show sustained ≥1-core activity, {} repeated high samples and {} shorter highs. Process CPU is normalized to one logical core on this {}-core machine; foreground is not distinguished.",
            now,
            avg,
            span as f64 / 1000.0,
            window.len(),
            peak_pct.unwrap_or(now),
            sustained,
            repeated,
            transient,
            logical_cores
        ),
        (Some(now), None) => format!(
            "Total CPU is {:.1}% now; system history is not long enough for an average. {} process(es) show sustained ≥1-core activity. Process CPU is normalized to one logical core.",
            now, sustained
        ),
        _ => format!(
            "The system CPU sampler has not produced a reading. {} process(es) with retained history show sustained ≥1-core activity; the rest cannot be attributed without a system total.",
            sustained
        ),
    };

    CpuImpact {
        total_pct,
        average_pct,
        peak_pct,
        window_ms: span,
        samples: window.len(),
        logical_cores,
        sustained_processes: sustained,
        repeated_high_processes: repeated,
        transient_high_processes: transient,
        explanation,
    }
}

fn sustained_cpu(points: &[ProcessHistoryPoint], interval_ms: u64) -> bool {
    let mut tail: Vec<&ProcessHistoryPoint> = Vec::new();
    for point in points.iter().rev() {
        if point.cpu_one_core_pct.is_none() || point.cpu_total_pct.is_none() {
            break;
        }
        if let Some(last) = tail.last()
            && !continuous(point, last, interval_ms)
        {
            break;
        }
        tail.push(point);
    }
    if tail.len() < crate::process_rules::CPU_MIN_POINTS {
        return false;
    }
    let span = tail.first().zip(tail.last()).map_or(0, |(last, first)| {
        last.captured_at_ms.saturating_sub(first.captured_at_ms)
    });
    if span < crate::process_rules::CPU_MIN_SPAN_MS {
        return false;
    }
    let above = tail
        .iter()
        .filter(|point| {
            point.cpu_one_core_pct.unwrap_or(0.0) >= crate::process_rules::CPU_MIN_ONE_CORE_PCT
        })
        .count();
    above as f64 / tail.len() as f64 >= crate::process_rules::SUSTAINED_RATIO
}

fn continuous(
    previous: &ProcessHistoryPoint,
    current: &ProcessHistoryPoint,
    interval_ms: u64,
) -> bool {
    if current.captured_at_ms <= previous.captured_at_ms {
        return false;
    }
    current.captured_at_ms - previous.captured_at_ms <= interval_ms.max(1).saturating_mul(3)
}

fn startup_impact(
    startup: Option<&StartupContext>,
    rows: &[ProcessEntry],
    fresh: bool,
) -> StartupImpact {
    let Some(context) = startup else {
        return StartupImpact {
            ran: false,
            stale: false,
            partial: false,
            captured_at_ms: 0,
            sample_age_ms: 0,
            item_count: 0,
            enabled_count: 0,
            matched_items: 0,
            sources: Vec::new(),
            associations: Vec::new(),
            limitations: vec![
                "Startup inventory has not run in this dashboard session; associations were not checked."
                    .into(),
            ],
        };
    };

    let stale = context.sample_age_ms > STALE_SAMPLE_MS;
    let by_key: HashMap<ProcessKey, &ProcessEntry> = rows
        .iter()
        .map(|process| (process.key(), process))
        .collect();
    let mut grouped: HashMap<(String, String), StartupAssociation> = HashMap::new();
    let mut limitations = Vec::new();
    let mut dropped = 0;
    for evidence in &context.matches {
        let key = ProcessKey {
            pid: evidence.process_pid,
            started_at_ms: evidence.process_started_at_ms,
        };
        let Some(process) = by_key.get(&key) else {
            dropped += 1;
            continue;
        };
        let confidence = if stale || !fresh {
            Confidence::Low
        } else {
            Confidence::Medium
        };
        let group = grouped
            .entry((evidence.name.clone(), evidence.source.clone()))
            .or_insert_with(|| StartupAssociation {
                name: evidence.name.clone(),
                source: evidence.source.clone(),
                mechanism: evidence.mechanism.clone(),
                command: evidence.command.clone(),
                enabled: evidence.enabled,
                matches: Vec::new(),
            });
        group.matches.push(StartupProcessMatch {
            pid: process.pid,
            started_at_ms: process.started_at_ms,
            name: process.name.clone(),
            private_committed_bytes: process.private_committed_bytes,
            working_set_bytes: process.working_set_bytes,
            cpu_one_core_pct: process.cpu_one_core_pct,
            cpu_total_pct: process.cpu_total_pct,
            history_samples: process.history.len(),
            confidence,
            basis: evidence.match_basis.clone(),
        });
    }
    if dropped > 0 {
        limitations.push(format!(
            "{dropped} startup match(es) no longer resolve to the same process identity (exit or PID reuse) and were excluded."
        ));
    }

    let mut associations: Vec<StartupAssociation> = grouped.into_values().collect();
    let matched_items = associations.len();
    associations.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| {
                a.matches
                    .first()
                    .map_or(0, |m| m.pid)
                    .cmp(&b.matches.first().map_or(0, |m| m.pid))
            })
    });
    for association in &mut associations {
        association.matches.sort_by(|a, b| {
            a.pid
                .cmp(&b.pid)
                .then_with(|| a.started_at_ms.cmp(&b.started_at_ms))
        });
        association
            .matches
            .dedup_by(|a, b| a.pid == b.pid && a.started_at_ms == b.started_at_ms);
    }
    if associations.len() > MAX_STARTUP_ASSOCIATIONS {
        limitations.push(format!(
            "Showing the first {MAX_STARTUP_ASSOCIATIONS} of {} startup associations.",
            associations.len()
        ));
        associations.truncate(MAX_STARTUP_ASSOCIATIONS);
    }
    if context.partial {
        limitations.push(
            "The startup inventory was partial; an entry missing from it is not evidence that the entry is absent."
                .into(),
        );
    }
    if stale {
        limitations.push(
            "The startup inventory reused an older process sample; path matches describe that sample."
                .into(),
        );
    }
    if context.matches.is_empty() {
        limitations.push(
            "Startup inventory found no executable-path match in the reused process sample. A missing match is not proof that an application is stopped."
                .into(),
        );
    }
    limitations.push(
        "An executable-path match does not prove that the startup entry launched the process."
            .into(),
    );

    StartupImpact {
        ran: true,
        stale,
        partial: context.partial,
        captured_at_ms: context.captured_at_ms,
        sample_age_ms: context.sample_age_ms,
        item_count: context.item_count,
        enabled_count: context.enabled_count,
        matched_items,
        sources: context.sources.clone(),
        associations,
        limitations,
    }
}

fn contributors(
    rows: &[ProcessEntry],
    memory: Option<&MemoryPressure>,
    startup: &StartupImpact,
) -> Vec<ProcessContribution> {
    let private_sum = memory.map_or_else(
        || {
            rows.iter()
                .filter_map(|process| process.private_committed_bytes)
                .sum()
        },
        |memory| memory.process_private_committed_sum_bytes,
    );
    let working_sum = memory.map_or_else(
        || {
            rows.iter()
                .filter_map(|process| process.working_set_bytes)
                .sum()
        },
        |memory| memory.process_working_set_sum_bytes,
    );
    let startup_by_key: HashMap<(u32, u64), String> = startup
        .associations
        .iter()
        .flat_map(|association| {
            association.matches.iter().map(move |process| {
                (
                    (process.pid, process.started_at_ms),
                    association.name.clone(),
                )
            })
        })
        .collect();

    let candidates: Vec<&ProcessEntry> = rows
        .iter()
        .filter(|process| process.access != ProcessAccess::Denied)
        .filter(|process| {
            process.private_committed_bytes.is_some() || process.working_set_bytes.is_some()
        })
        .collect();
    let mut by_private = candidates.clone();
    by_private.sort_by(|a, b| {
        b.private_committed_bytes
            .cmp(&a.private_committed_bytes)
            .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
            .then_with(|| a.started_at_ms.cmp(&b.started_at_ms))
    });
    let mut by_working = candidates;
    by_working.sort_by(|a, b| {
        b.working_set_bytes
            .cmp(&a.working_set_bytes)
            .then_with(|| b.private_committed_bytes.cmp(&a.private_committed_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
            .then_with(|| a.started_at_ms.cmp(&b.started_at_ms))
    });
    let mut selected: Vec<&ProcessEntry> = Vec::with_capacity(MAX_CONTRIBUTORS);
    let mut keys = HashSet::new();
    for process in by_private.into_iter().take(6) {
        if keys.insert(process.key()) {
            selected.push(process);
        }
    }
    for process in by_working.into_iter().take(6) {
        if keys.insert(process.key()) {
            selected.push(process);
        }
    }
    selected.sort_by(|a, b| {
        b.private_committed_bytes
            .cmp(&a.private_committed_bytes)
            .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
            .then_with(|| a.started_at_ms.cmp(&b.started_at_ms))
    });
    selected.truncate(MAX_CONTRIBUTORS);

    selected
        .into_iter()
        .map(|process| ProcessContribution {
            pid: process.pid,
            started_at_ms: process.started_at_ms,
            name: process.name.clone(),
            private_committed_bytes: process.private_committed_bytes,
            working_set_bytes: process.working_set_bytes,
            cpu_one_core_pct: process.cpu_one_core_pct,
            cpu_total_pct: process.cpu_total_pct,
            share_of_private_sum_pct: share(process.private_committed_bytes, private_sum),
            share_of_working_sum_pct: share(process.working_set_bytes, working_sum),
            history_samples: process.history.len(),
            private_trend: private_trend(&process.history),
            startup_item: startup_by_key
                .get(&(process.pid, process.started_at_ms))
                .cloned(),
        })
        .collect()
}

fn share(value: Option<u64>, total: u64) -> Option<f32> {
    let value = value?;
    (total > 0).then(|| (value as f64 / total as f64 * 100.0) as f32)
}

fn private_trend(history: &[ProcessHistoryPoint]) -> Option<PrivateTrend> {
    if history.len() < PROCESS_TREND_MIN_POINTS {
        return None;
    }
    let window = &history[history.len().saturating_sub(12)..];
    let first = window.first()?;
    let last = window.last()?;
    let start = first.private_committed_bytes?;
    let end = last.private_committed_bytes?;
    let span = last.captured_at_ms.saturating_sub(first.captured_at_ms);
    if span < PROCESS_TREND_MIN_SPAN_MS {
        return None;
    }
    let change = end as i64 - start as i64;
    let ratio = if start == 0 {
        f64::INFINITY
    } else {
        change as f64 / start as f64
    };
    let direction = if change >= PROCESS_TREND_MIN_BYTES as i64 && ratio >= PROCESS_TREND_MIN_RATIO
    {
        TrendDirection::Rising
    } else if change <= -(PROCESS_TREND_MIN_BYTES as i64) && ratio <= -PROCESS_TREND_MIN_RATIO {
        TrendDirection::Falling
    } else {
        TrendDirection::Flat
    };
    Some(PrivateTrend {
        direction,
        change_bytes: change,
        change_pct: (ratio * 100.0) as f32,
        span_ms: span,
        samples: window.len(),
    })
}

fn performance_findings(
    memory: Option<&MemoryPressure>,
    cpu: &CpuImpact,
    contributors: &[ProcessContribution],
    startup: &StartupImpact,
    has_sample: bool,
    sample_age_ms: u64,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    if !has_sample || sample_age_ms > STALE_SAMPLE_MS {
        let (severity, confidence) = if has_sample {
            (Severity::Info, Confidence::High)
        } else {
            (Severity::Warning, Confidence::High)
        };
        findings.push(Finding {
            rule_id: "performance.telemetry_stale".into(),
            severity,
            confidence,
            title: if has_sample {
                "Performance evidence is stale".into()
            } else {
                "Performance evidence is unavailable".into()
            },
            summary: if has_sample {
                format!(
                    "The process sample is {} s old. Process contributors and startup matches describe that snapshot, not this moment.",
                    sample_age_ms / 1000
                )
            } else {
                "No process sample has been produced, so the analysis cannot attribute CPU or memory to processes."
                    .into()
            },
            evidence: vec![
                Evidence::new(
                    "Process sample age",
                    sample_age_ms as f64 / 1000.0,
                    "s",
                    STALE_SAMPLE_MS as f64 / 1000.0,
                    ">",
                )
                .with_source("existing five-second process sampler"),
            ],
            limitations: vec![
                "A later sample may show different processes and different counters.".into(),
            ],
            recommendation: "Wait for the next five-second sample and analyze again. System Doctor will not force a refresh by terminating or restarting anything."
                .into(),
            direct_measurement: true,
        });
    }

    let Some(memory) = memory else {
        findings.push(Finding {
            rule_id: "performance.memory_unavailable".into(),
            severity: Severity::Warning,
            confidence: Confidence::High,
            title: "System memory accounting is unavailable".into(),
            summary: "GlobalMemoryStatusEx or GetPerformanceInfo did not return a usable breakdown. Process rows are not a substitute for system memory."
                .into(),
            evidence: vec![
                Evidence::new("System memory breakdown", 0.0, "available", 1.0, "<")
                    .with_source("Win32 GlobalMemoryStatusEx / GetPerformanceInfo"),
            ],
            limitations: vec![
                "Process working sets and private commit overlap and cannot reconstruct physical RAM use.".into(),
            ],
            recommendation: "Check Windows Task Manager > Performance for the system view, then analyze again after the next process sample."
                .into(),
            direct_measurement: true,
        });
        return findings;
    };

    if memory.used_pct >= PHYSICAL_HIGH_PCT {
        let severity = if memory.level == PressureLevel::Critical {
            Severity::Critical
        } else {
            Severity::Warning
        };
        let top_private = contributors.iter().find_map(|process| {
            process
                .private_committed_bytes
                .map(|bytes| (process, bytes))
        });
        let mut evidence = vec![
            Evidence::new(
                "Physical memory in use",
                f64::from(memory.used_pct),
                "%",
                f64::from(PHYSICAL_HIGH_PCT),
                ">=",
            )
            .with_source("Win32 GlobalMemoryStatusEx")
            .with_note(format!(
                "{} available of {}",
                format_bytes(memory.available_physical_bytes),
                format_bytes(memory.total_physical_bytes)
            )),
            Evidence::new(
                "Available physical memory",
                memory.available_physical_bytes as f64,
                "bytes",
                (memory.total_physical_bytes as f64 * 0.15).max(1.0),
                "<",
            )
            .with_source("Win32 GlobalMemoryStatusEx"),
        ];
        if let Some(pct) = memory.commit_pct {
            evidence.push(
                Evidence::new(
                    "Commit charge",
                    f64::from(pct),
                    "%",
                    f64::from(COMMIT_HIGH_PCT),
                    ">=",
                )
                .with_source("Win32 GetPerformanceInfo / CommitTotal")
                .with_note(format!(
                    "{} of {}",
                    format_bytes(memory.committed_bytes),
                    format_bytes(memory.commit_limit_bytes)
                )),
            );
        }
        if let Some((process, bytes)) = top_private {
            findings.push(Finding {
                rule_id: "performance.memory_pressure".into(),
                severity,
                confidence: if has_sample && sample_age_ms <= STALE_SAMPLE_MS {
                    Confidence::High
                } else {
                    Confidence::Medium
                },
                title: "Physical memory is under pressure".into(),
                summary: format!(
                    "{} of {} physical RAM is in use ({:.1}%), with {} available. The largest readable private-commit contributor is {} (PID {}) at {}. Working sets and commit overlap, so these are context, not a partition.",
                    format_bytes(memory.used_physical_bytes),
                    format_bytes(memory.total_physical_bytes),
                    memory.used_pct,
                    format_bytes(memory.available_physical_bytes),
                    process.name,
                    process.pid,
                    format_bytes(bytes)
                ),
                evidence,
                limitations: vec![
                    "Physical used includes cache, compressed pages and kernel memory; it is not the sum of process working sets.".into(),
                    "Private commit is commit charge and can exceed physical RAM; it is not resident memory.".into(),
                    "The process snapshot is one pass, and inaccessible processes are missing from the readable sums.".into(),
                ],
                recommendation: "Start with the largest private-commit and working-set contributors shown below. Confirm the work is wanted before closing an application yourself; System Doctor never terminates processes."
                    .into(),
                direct_measurement: true,
            });
        }
    }

    if memory.commit_pct.is_some_and(|pct| pct >= COMMIT_HIGH_PCT) {
        findings.push(Finding {
            rule_id: "performance.commit_pressure".into(),
            severity: if memory.commit_pct.unwrap_or(0.0) >= COMMIT_CRITICAL_PCT {
                Severity::Critical
            } else {
                Severity::Warning
            },
            confidence: Confidence::High,
            title: "Commit charge is close to its limit".into(),
            summary: format!(
                "{} of {} commit is in use ({:.1}%), even though physical RAM use is {:.1}%. Commit charge counts reserved virtual memory and can exhaust the pagefile before physical RAM is full.",
                format_bytes(memory.committed_bytes),
                format_bytes(memory.commit_limit_bytes),
                memory.commit_pct.unwrap_or(0.0),
                memory.used_pct
            ),
            evidence: vec![
                Evidence::new(
                    "Commit charge",
                    f64::from(memory.commit_pct.unwrap_or(0.0)),
                    "%",
                    f64::from(COMMIT_HIGH_PCT),
                    ">=",
                )
                .with_source("Win32 GetPerformanceInfo / CommitTotal and CommitLimit"),
            ],
            limitations: vec![
                "Commit charge is not physical RAM use; a process may reserve address space it never touches.".into(),
                "Process private commit is the largest comparable per-process counter, but kernel and driver charge is not attributed.".into(),
            ],
            recommendation: "Investigate processes with large private commit. A restart can clear accumulated commit, but it is a user action, not something System Doctor performs."
                .into(),
            direct_measurement: true,
        });
    }

    if memory.used_pct >= PHYSICAL_HIGH_PCT {
        let top_working = memory.largest_readable_working_set_bytes;
        let top_share = if memory.used_physical_bytes > 0 {
            (top_working as f64 / memory.used_physical_bytes as f64 * 100.0) as f32
        } else {
            0.0
        };
        let uncovered_share = memory.working_set_not_covered_bytes.map_or(0.0, |bytes| {
            (bytes as f64 / memory.used_physical_bytes.max(1) as f64 * 100.0) as f32
        });
        if top_share < UNATTRIBUTED_MAX_TOP_PCT && uncovered_share >= UNATTRIBUTED_MIN_SHARE_PCT {
            findings.push(Finding {
                rule_id: "performance.pressure_unattributed".into(),
                severity: Severity::Info,
                confidence: Confidence::Low,
                title: "High pressure is not explained by one readable process".into(),
                summary: format!(
                    "No readable process working set accounts for more than {:.0}% of used physical memory. The largest is {:.1} GiB, while the working-set sum leaves {:.1} GiB uncovered. That remainder can be cache, kernel, shared pages, compression or processes this account cannot read.",
                    top_share,
                    top_working as f64 / GIB as f64,
                    memory.working_set_not_covered_bytes.unwrap_or(0) as f64 / GIB as f64
                ),
                evidence: vec![
                    Evidence::new(
                        "Largest readable working set",
                        top_share as f64,
                        "% of used physical",
                        f64::from(UNATTRIBUTED_MAX_TOP_PCT),
                        "<",
                    )
                    .with_source("Win32 GetProcessMemoryInfo / WorkingSetSize")
                    .with_note(format!("{top_working} bytes from one process")),
                    Evidence::new(
                        "Used physical not covered by readable working sets",
                        f64::from(uncovered_share),
                        "%",
                        f64::from(UNATTRIBUTED_MIN_SHARE_PCT),
                        ">=",
                    )
                    .with_source("GlobalMemoryStatusEx minus the per-process working-set sum")
                    .with_note(format!(
                        "{} inaccessible process row(s)",
                        memory.inaccessible_processes.max(1)
                    )),
                ],
                limitations: vec![
                    "Working-set sums double-count shared pages, so subtraction cannot produce a true unaccounted-memory number.".into(),
                    "Task Manager and System Doctor may sample at different moments.".into(),
                ],
                recommendation: "Compare the Performance tab's cache and kernel figures with Task Manager's Details view. Do not assume the largest visible app is the cause, and do not close processes at random."
                    .into(),
                direct_measurement: true,
            });
        }
    }

    if let Some(trend) = &memory.trend
        && trend.direction == TrendDirection::Rising
        && memory.used_pct >= PHYSICAL_MODERATE_PCT
    {
        findings.push(Finding {
            rule_id: "performance.memory_trend_rising".into(),
            severity: Severity::Info,
            confidence: if trend.samples >= 12 {
                Confidence::Medium
            } else {
                Confidence::Low
            },
            title: "Physical memory use is rising".into(),
            summary: format!(
                "Used physical memory moved {:+.1} percentage points over {:.0} s ({} samples), from {:.1}% to {:.1}%. This short window identifies a direction, not a leak or a cause.",
                trend.change_pct_points,
                trend.span_ms as f64 / 1000.0,
                trend.samples,
                trend.from_pct,
                trend.to_pct
            ),
            evidence: vec![
                Evidence::new(
                    "Physical memory change",
                    f64::from(trend.change_pct_points),
                    "percentage points",
                    f64::from(TREND_MIN_CHANGE_PCT),
                    ">=",
                )
                .with_source("existing one-second system sampler history")
                .over_window(trend.span_ms)
                .with_note(format!("{} downsampled points", trend.samples)),
            ],
            limitations: vec![
                "A rising cache or compressed-memory figure can be normal Windows behavior.".into(),
                "System history is downsampled and may not align with the process snapshot.".into(),
            ],
            recommendation: "Keep the dashboard open longer and compare the same process identities before deciding that memory is leaking."
                .into(),
            direct_measurement: false,
        });
    }

    // Windows normally denies this account a handle to many system processes.
    // At moderate or higher physical use, that is a real attribution limit and
    // must not be presented as a clean bill of health.
    if memory.used_pct >= PHYSICAL_MODERATE_PCT && memory.inaccessible_processes >= 10 {
        findings.push(Finding {
            rule_id: "performance.coverage_incomplete".into(),
            severity: Severity::Info,
            confidence: Confidence::Medium,
            title: "Memory attribution is incomplete".into(),
            summary: format!(
                "{} process row(s) could not be read at all, so their memory is absent from the readable sums rather than counted as zero. Physical use is {:.1}%; the largest readable working set is {}.",
                memory.inaccessible_processes,
                memory.used_pct,
                format_bytes(memory.largest_readable_working_set_bytes)
            ),
            evidence: vec![
                Evidence::new(
                    "Inaccessible process rows",
                    memory.inaccessible_processes as f64,
                    "rows",
                    10.0,
                    ">=",
                )
                .with_source("Win32 OpenProcess plus PROCESS_QUERY_LIMITED_INFORMATION fallback")
                .with_note("System processes are often protected from a standard user token."),
                Evidence::new(
                    "Physical memory in use",
                    f64::from(memory.used_pct),
                    "%",
                    f64::from(PHYSICAL_MODERATE_PCT),
                    ">=",
                )
                .with_source("Win32 GlobalMemoryStatusEx"),
            ],
            limitations: vec![
                "Access denial is not evidence that an inaccessible process is large or at fault.".into(),
                "System Doctor never elevates to fill this gap.".into(),
            ],
            recommendation: "Use Task Manager's Details view to inspect protected processes if the pressure matters to you. Do not assume the largest visible process is the cause."
                .into(),
            direct_measurement: true,
        });
    }

    let mut startup_findings = 0usize;
    for association in &startup.associations {
        if startup_findings >= 5 || association.enabled == Some(false) {
            continue;
        }
        let Some(process) = association.matches.first() else {
            continue;
        };
        let heavy_memory = process
            .private_committed_bytes
            .is_some_and(|bytes| bytes >= GIB);
        let heavy_cpu = process
            .cpu_one_core_pct
            .is_some_and(|value| value >= crate::process_rules::CPU_MIN_ONE_CORE_PCT);
        if !heavy_memory && !heavy_cpu {
            continue;
        }
        startup_findings += 1;
        let mut evidence = Vec::new();
        if let Some(bytes) = process.private_committed_bytes {
            evidence.push(
                Evidence::new(
                    "Associated process private commit",
                    bytes as f64 / GIB as f64,
                    "GiB",
                    1.0,
                    ">=",
                )
                .with_source("Win32 GetProcessMemoryInfo / PrivateUsage")
                .with_note(format!("PID {} · {}", process.pid, process.name)),
            );
        }
        if let Some(cpu) = process.cpu_one_core_pct {
            evidence.push(
                Evidence::new(
                    "Associated process CPU",
                    f64::from(cpu),
                    "% of one core",
                    f64::from(crate::process_rules::CPU_MIN_ONE_CORE_PCT),
                    ">=",
                )
                .with_source("Win32 GetProcessTimes")
                .with_note("One snapshot, not a sustained window."),
            );
        }
        findings.push(Finding {
            rule_id: "performance.startup_resource_heavy".into(),
            severity: Severity::Info,
            confidence: process.confidence,
            title: format!("{} is associated with a resource-heavy process", association.name),
            summary: format!(
                "The {} entry matched {} (PID {}) by exact executable path. That process currently uses {} private commit and {} working set. A path match does not prove the startup entry launched it, and a current snapshot does not describe the whole session.",
                association.mechanism,
                process.name,
                process.pid,
                format_bytes(process.private_committed_bytes.unwrap_or(0)),
                format_bytes(process.working_set_bytes.unwrap_or(0))
            ),
            evidence,
            limitations: vec![
                "The association is executable-path equality in one reused process sample, not a launch record.".into(),
                "A disabled or unknown entry may have been started another way; no startup state is changed by this analysis.".into(),
            ],
            recommendation: "If the application is not wanted at sign-in, review it yourself in Windows Settings > Apps > Startup. System Doctor will not disable it."
                .into(),
            direct_measurement: false,
        });
    }
    if startup.stale {
        for finding in &mut findings {
            if finding.rule_id == "performance.startup_resource_heavy" {
                finding.limitations.push(
                    "The startup inventory reused an older process sample; running state and counters may have changed."
                        .into(),
                );
            }
        }
    }

    if cpu.sustained_processes == 0 && cpu.total_pct.is_some_and(|pct| pct >= 70.0) {
        findings.push(Finding {
            rule_id: "performance.cpu_distributed".into(),
            severity: Severity::Info,
            confidence: Confidence::Low,
            title: "CPU is elevated without a sustained single-process lead".into(),
            summary: format!(
                "Total CPU is {:.1}%, but no retained process history shows sustained full-core activity. Work may be spread across processes, occur between samples, or include activity this account cannot read.",
                cpu.total_pct.unwrap_or(0.0)
            ),
            evidence: vec![
                Evidence::new(
                    "Total CPU",
                    f64::from(cpu.total_pct.unwrap_or(0.0)),
                    "%",
                    70.0,
                    ">=",
                )
                .with_source("existing one-second system sampler"),
            ],
            limitations: vec![
                "Process CPU and system CPU are sampled on different cadences and are not summed here.".into(),
                "Short-lived spikes can fall between five-second process samples.".into(),
            ],
            recommendation: "Watch the Processor panel for a longer window and compare with Task Manager's Processes tab; do not attribute the load to a process that was not observed."
                .into(),
            direct_measurement: true,
        });
    }

    findings
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else {
        format!("{:.0} MiB", bytes as f64 / MIB as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::{ProcessStatus, SystemMemoryBreakdown};

    fn memory_breakdown(
        total: u64,
        available: u64,
        committed: u64,
        limit: u64,
        ws_sum: u64,
        private_sum: u64,
        observed: usize,
    ) -> SystemMemoryBreakdown {
        SystemMemoryBreakdown {
            total_physical_bytes: total,
            available_physical_bytes: available,
            committed_bytes: committed,
            commit_limit_bytes: limit,
            system_cache_bytes: Some(2 * GIB),
            kernel_paged_bytes: Some(512 * MIB),
            kernel_nonpaged_bytes: Some(256 * MIB),
            process_working_set_sum_bytes: ws_sum,
            process_private_committed_sum_bytes: private_sum,
            observed_processes: observed,
            compressed_bytes: None,
            source: "test".into(),
            notes: Vec::new(),
        }
    }

    fn process(
        pid: u32,
        started: u64,
        name: &str,
        private: Option<u64>,
        ws: Option<u64>,
        cpu: Option<f32>,
        history: Vec<ProcessHistoryPoint>,
    ) -> ProcessEntry {
        ProcessEntry {
            pid,
            started_at_ms: started,
            name: name.into(),
            parent_pid: None,
            status: ProcessStatus::Running,
            access: ProcessAccess::Complete,
            access_note: None,
            cpu_one_core_pct: cpu,
            cpu_total_pct: cpu.map(|value| value / 12.0),
            working_set_bytes: ws,
            private_committed_bytes: private,
            source: "test".into(),
            history,
        }
    }

    fn point(ms: u64, cpu: Option<f32>, private: u64) -> ProcessHistoryPoint {
        ProcessHistoryPoint {
            captured_at_ms: ms,
            cpu_one_core_pct: cpu,
            cpu_total_pct: cpu.map(|value| value / 12.0),
            working_set_bytes: Some(200 * MIB),
            private_committed_bytes: Some(private),
        }
    }

    fn history(now: u64, count: usize, cpu: f32, private: u64) -> Vec<ProcessHistoryPoint> {
        (0..count)
            .map(|index| {
                point(
                    now - (count as u64 - index as u64) * 5_000,
                    Some(cpu),
                    private,
                )
            })
            .collect()
    }

    fn input(processes: Vec<ProcessEntry>) -> PerformanceInput {
        let report = crate::process_rules::evaluate(&processes, 60_000, 5_000, 12, 0);
        PerformanceInput {
            captured_at_ms: 60_000,
            logical_cores: 12,
            cpu: Some(CpuMetrics {
                total_usage_pct: 25.0,
                per_core_usage_pct: vec![25.0; 12],
                core_count: 12,
                brand: "test".into(),
            }),
            memory: Some(memory_breakdown(
                16 * GIB,
                8 * GIB,
                6 * GIB,
                32 * GIB,
                3 * GIB,
                4 * GIB,
                40,
            )),
            system_history: (0..8)
                .map(|index| HistoryPoint {
                    seq: index,
                    captured_at_ms: 10_000 + index * 1_000,
                    cpu_pct: 20.0,
                    memory_pct: 50.0,
                    max_disk_pct: 10.0,
                })
                .collect(),
            processes,
            tracked_processes: Vec::new(),
            process_report: report,
            process_interval_ms: 5_000,
            process_sampled_at_ms: 60_000,
            process_denied_count: 0,
            startup: None,
        }
    }

    #[test]
    fn physical_pressure_is_not_private_commit_sum() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(20 * GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, 20 * GIB),
        )];
        let mut input = input(processes);
        input.memory = Some(memory_breakdown(
            16 * GIB,
            GIB,
            20 * GIB,
            32 * GIB,
            2 * GIB,
            20 * GIB,
            1,
        ));
        let report = analyze(input.clone());
        let memory = report.memory.expect("memory");
        assert!(memory.used_pct > 90.0);
        assert_eq!(memory.level, PressureLevel::Critical);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.memory_pressure"
                    && finding.severity == Severity::Critical)
        );
        assert!(
            report
                .limitations
                .iter()
                .any(|line| line.contains("not additive"))
        );
    }

    #[test]
    fn commit_pressure_is_reported_separately_from_physical_use() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(4 * GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, 4 * GIB),
        )];
        let mut input = input(processes);
        input.memory = Some(memory_breakdown(
            16 * GIB,
            8 * GIB,
            30 * GIB,
            32 * GIB,
            3 * GIB,
            4 * GIB,
            1,
        ));
        let report = analyze(input);
        let memory = report.memory.expect("memory");
        assert!(memory.used_pct < 60.0);
        assert!(memory.commit_pct.unwrap_or(0.0) > 90.0);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.commit_pressure")
        );
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.memory_pressure")
        );
    }

    #[test]
    fn low_pressure_produces_no_pressure_finding() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, GIB),
        )];
        let report = analyze(input(processes));
        assert_eq!(
            report.memory.as_ref().map(|memory| memory.level),
            Some(PressureLevel::Low)
        );
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.memory_pressure")
        );
    }

    #[test]
    fn overlapping_sums_are_never_added_into_physical_ram() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(2 * GIB),
            Some(3 * GIB),
            Some(1.0),
            history(60_000, 6, 1.0, 2 * GIB),
        )];
        let mut input = input(processes);
        input.memory = Some(memory_breakdown(
            16 * GIB,
            8 * GIB,
            6 * GIB,
            32 * GIB,
            3 * GIB,
            2 * GIB,
            1,
        ));
        let report = analyze(input);
        let memory = report.memory.expect("memory");
        assert_eq!(memory.used_physical_bytes, 8 * GIB);
        assert!(memory.process_working_set_sum_bytes < memory.used_physical_bytes);
        assert!(
            memory
                .notes
                .iter()
                .any(|note| note.contains("not an attribution"))
        );
    }

    #[test]
    fn working_set_sum_above_used_has_no_subtraction_claim() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, GIB),
        )];
        let mut input = input(processes);
        input.memory = Some(memory_breakdown(
            16 * GIB,
            8 * GIB,
            6 * GIB,
            32 * GIB,
            12 * GIB,
            4 * GIB,
            40,
        ));
        let report = analyze(input);
        let memory = report.memory.expect("memory");
        assert_eq!(memory.working_set_not_covered_bytes, None);
        assert!(
            memory
                .notes
                .iter()
                .any(|note| note.contains("exceeds physical used"))
        );
    }

    #[test]
    fn rising_system_memory_trend_is_detected_only_with_enough_window() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, GIB),
        )];
        let mut input = input(processes.clone());
        input.memory = Some(memory_breakdown(
            16 * GIB,
            4 * GIB,
            6 * GIB,
            32 * GIB,
            3 * GIB,
            4 * GIB,
            40,
        ));
        input.system_history = (0..8)
            .map(|index| HistoryPoint {
                seq: index,
                captured_at_ms: index * 2_000,
                cpu_pct: 20.0,
                memory_pct: 60.0 + index as f32 * 3.0,
                max_disk_pct: 10.0,
            })
            .collect();
        let report = analyze(input.clone());
        let trend = report.memory.expect("memory").trend.expect("trend");
        assert_eq!(trend.direction, TrendDirection::Rising);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.memory_trend_rising")
        );

        let mut short = input;
        short.system_history.truncate(3);
        assert!(analyze(short).memory.expect("memory").trend.is_none());
    }

    #[test]
    fn stale_process_sample_is_explicit_and_lowers_startup_confidence() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, GIB),
        )];
        let mut input = input(processes);
        input.captured_at_ms = 100_000;
        input.process_sampled_at_ms = 80_000;
        input.startup = Some(StartupContext {
            captured_at_ms: 100_000,
            sample_age_ms: 20_000,
            partial: false,
            item_count: 1,
            enabled_count: 1,
            sources: vec![StartupSourceLine {
                name: "Run".into(),
                status: "complete".into(),
                items: 1,
            }],
            matches: vec![StartupMatch {
                name: "Acme".into(),
                source: "HKCU Run".into(),
                mechanism: "Registry Run at sign-in".into(),
                command: Some("C:\\Acme\\acme.exe".into()),
                enabled: Some(true),
                process_pid: 1,
                process_started_at_ms: 1,
                match_basis: "exact executable path".into(),
            }],
        });
        let report = analyze(input);
        assert_eq!(report.sample_age_ms, 20_000);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.telemetry_stale")
        );
        let association = &report.startup.associations[0];
        assert_eq!(association.matches[0].confidence, Confidence::Low);
    }

    #[test]
    fn missing_process_sample_is_a_warning() {
        let mut input = input(Vec::new());
        input.process_sampled_at_ms = 0;
        let report = analyze(input);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.telemetry_stale"
                    && finding.severity == Severity::Warning)
        );
        assert_eq!(report.status, HealthStatus::Attention);
    }

    #[test]
    fn sustained_cpu_is_reused_from_process_rules() {
        let points = (0..6)
            .map(|index| point(index * 5_000, Some(120.0), GIB))
            .collect();
        let processes = vec![process(
            1,
            1,
            "encoder",
            Some(GIB),
            Some(GIB),
            Some(120.0),
            points,
        )];
        let report = analyze(input(processes));
        assert_eq!(report.cpu.sustained_processes, 1);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "process.sustained_cpu")
        );
    }

    #[test]
    fn transient_cpu_is_counted_but_not_called_sustained() {
        let points = vec![
            point(50_000, Some(150.0), GIB),
            point(55_000, Some(1.0), GIB),
            point(60_000, Some(150.0), GIB),
        ];
        let processes = vec![process(
            1,
            1,
            "spiky",
            Some(GIB),
            Some(GIB),
            Some(150.0),
            points,
        )];
        let report = analyze(input(processes));
        assert_eq!(report.cpu.sustained_processes, 0);
        assert_eq!(report.cpu.transient_high_processes, 1);
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "process.sustained_cpu")
        );
    }

    #[test]
    fn startup_match_requires_the_same_process_identity() {
        let processes = vec![process(
            7,
            200,
            "acme",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 4, 1.0, GIB),
        )];
        let mut input = input(processes);
        input.startup = Some(StartupContext {
            captured_at_ms: 60_000,
            sample_age_ms: 0,
            partial: false,
            item_count: 1,
            enabled_count: 1,
            sources: Vec::new(),
            matches: vec![StartupMatch {
                name: "Acme".into(),
                source: "Run".into(),
                mechanism: "Registry Run".into(),
                command: None,
                enabled: Some(true),
                process_pid: 7,
                process_started_at_ms: 100,
                match_basis: "exact executable path".into(),
            }],
        });
        let report = analyze(input);
        assert!(report.startup.associations.is_empty());
        assert!(
            report
                .startup
                .limitations
                .iter()
                .any(|line| line.contains("identity"))
        );
    }

    #[test]
    fn disabled_startup_entry_never_produces_a_startup_finding() {
        let processes = vec![process(
            1,
            1,
            "acme",
            Some(2 * GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 4, 1.0, 2 * GIB),
        )];
        let mut input = input(processes);
        input.startup = Some(StartupContext {
            captured_at_ms: 60_000,
            sample_age_ms: 0,
            partial: false,
            item_count: 1,
            enabled_count: 0,
            sources: Vec::new(),
            matches: vec![StartupMatch {
                name: "Acme".into(),
                source: "Run".into(),
                mechanism: "Registry Run".into(),
                command: None,
                enabled: Some(false),
                process_pid: 1,
                process_started_at_ms: 1,
                match_basis: "exact executable path".into(),
            }],
        });
        let report = analyze(input);
        assert_eq!(report.startup.associations.len(), 1);
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.startup_resource_heavy")
        );
    }

    #[test]
    fn enabled_heavy_startup_match_is_informational_and_non_causal() {
        let processes = vec![process(
            1,
            1,
            "acme",
            Some(2 * GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 4, 1.0, 2 * GIB),
        )];
        let mut input = input(processes);
        input.startup = Some(StartupContext {
            captured_at_ms: 60_000,
            sample_age_ms: 0,
            partial: false,
            item_count: 1,
            enabled_count: 1,
            sources: Vec::new(),
            matches: vec![StartupMatch {
                name: "Acme".into(),
                source: "Run".into(),
                mechanism: "Registry Run".into(),
                command: Some("C:\\Acme\\acme.exe".into()),
                enabled: Some(true),
                process_pid: 1,
                process_started_at_ms: 1,
                match_basis: "exact executable path".into(),
            }],
        });
        let report = analyze(input);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == "performance.startup_resource_heavy")
            .expect("finding");
        assert_eq!(finding.severity, Severity::Info);
        assert!(finding.summary.contains("does not prove"));
        assert_eq!(
            report.startup.associations[0].matches[0].confidence,
            Confidence::Medium
        );
        assert!(report.contributors[0].startup_item.is_some());
    }

    #[test]
    fn startup_not_run_is_explicit_not_an_empty_verdict() {
        let report = analyze(input(Vec::new()));
        assert!(!report.startup.ran);
        assert!(
            report
                .limitations
                .iter()
                .any(|line| line.contains("has not run"))
        );
    }

    #[test]
    fn partial_startup_is_reported_as_partial() {
        let mut input = input(Vec::new());
        input.startup = Some(StartupContext {
            captured_at_ms: 60_000,
            sample_age_ms: 0,
            partial: true,
            item_count: 2,
            enabled_count: 1,
            sources: vec![StartupSourceLine {
                name: "Tasks".into(),
                status: "unavailable".into(),
                items: 0,
            }],
            matches: Vec::new(),
        });
        let report = analyze(input);
        assert!(report.startup.ran);
        assert!(report.startup.partial);
        assert!(
            report
                .startup
                .limitations
                .iter()
                .any(|line| line.contains("partial"))
        );
    }

    #[test]
    fn contributors_are_bounded_and_ranked_by_private_commit() {
        let mut processes: Vec<ProcessEntry> = (0..20)
            .map(|index| {
                process(
                    index + 1,
                    index as u64 + 1,
                    &format!("p{index}"),
                    Some((index as u64 + 1) * GIB),
                    Some(GIB),
                    Some(1.0),
                    history(60_000, 4, 1.0, (index as u64 + 1) * GIB),
                )
            })
            .collect();
        // A process can be a working-set leader without being a private-commit
        // leader; the contributor union must retain both kinds of evidence.
        processes.push(process(
            21,
            21,
            "working-leader",
            Some(MIB),
            Some(20 * GIB),
            Some(1.0),
            history(60_000, 4, 1.0, MIB),
        ));
        let report = analyze(input(processes));
        assert_eq!(report.contributors.len(), 7);
        assert_eq!(
            report.contributors[0].private_committed_bytes,
            Some(20 * GIB)
        );
        assert!(
            report
                .contributors
                .iter()
                .any(|process| process.name == "working-leader")
        );
    }

    #[test]
    fn denied_rows_are_counted_and_never_ranked_as_zero() {
        let mut denied = process(2, 2, "protected", None, None, None, Vec::new());
        denied.access = ProcessAccess::Denied;
        denied.status = ProcessStatus::AccessDenied;
        let rows = vec![
            process(
                1,
                1,
                "visible",
                Some(GIB),
                Some(GIB),
                Some(1.0),
                history(60_000, 4, 1.0, GIB),
            ),
            denied,
        ];
        let mut input = input(rows);
        input.process_denied_count = 1;
        let report = analyze(input);
        assert!(
            report
                .contributors
                .iter()
                .all(|process| process.name != "protected")
        );
        assert!(
            report
                .limitations
                .iter()
                .any(|line| line.contains("inaccessible"))
        );
    }

    #[test]
    fn private_trend_is_identity_scoped_and_needs_a_window() {
        let mut points = history(60_000, 6, 1.0, GIB);
        for (index, point) in points.iter_mut().enumerate() {
            point.private_committed_bytes = Some(GIB + index as u64 * 100 * MIB);
        }
        let processes = vec![process(
            1,
            1,
            "grower",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            points,
        )];
        let report = analyze(input(processes));
        let trend = report.contributors[0]
            .private_trend
            .as_ref()
            .expect("trend");
        assert_eq!(trend.direction, TrendDirection::Rising);
    }

    #[test]
    fn report_is_deterministic() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, GIB),
        )];
        let first = analyze(input(processes.clone()));
        let second = analyze(input(processes));
        assert_eq!(first, second);
    }

    #[test]
    fn unavailable_memory_is_a_warning_not_a_zero() {
        let processes = vec![process(
            1,
            1,
            "a",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, GIB),
        )];
        let mut input = input(processes);
        input.memory = None;
        let report = analyze(input);
        assert!(report.memory.is_none());
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "performance.memory_unavailable")
        );
    }

    #[test]
    fn elevated_total_cpu_without_a_single_lead_is_not_attributed() {
        let mut input = input(Vec::new());
        input.cpu = Some(CpuMetrics {
            total_usage_pct: 80.0,
            per_core_usage_pct: vec![80.0; 12],
            core_count: 12,
            brand: "test".into(),
        });
        let report = analyze(input);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == "performance.cpu_distributed")
            .expect("finding");
        assert!(finding.summary.contains("no retained process history"));
        assert_eq!(finding.confidence, Confidence::Low);
    }

    #[test]
    fn moderate_pressure_with_inaccessible_rows_reports_incomplete_coverage() {
        let processes = vec![process(
            1,
            1,
            "visible",
            Some(GIB),
            Some(GIB),
            Some(1.0),
            history(60_000, 6, 1.0, GIB),
        )];
        let mut input = input(processes);
        input.memory = Some(memory_breakdown(
            16 * GIB,
            4 * GIB,
            6 * GIB,
            32 * GIB,
            3 * GIB,
            4 * GIB,
            40,
        ));
        input.process_denied_count = 12;
        let report = analyze(input);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == "performance.coverage_incomplete")
            .expect("coverage finding");
        assert_eq!(finding.severity, Severity::Info);
        assert!(finding.summary.contains("rather than counted as zero"));
    }
}
