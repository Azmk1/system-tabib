//! Deterministic process investigation rules.
//!
//! These rules never claim malware, a leak or a root cause. They surface a
//! process whose measured history is worth investigating, with the API source
//! and the limits of the measurement attached.

use crate::diagnosis::{Confidence, Evidence, Finding, HealthStatus, ProcessReport, Severity};
use crate::processes::{ProcessEntry, ProcessHistoryPoint};

pub const PROCESS_RULES_EVALUATED: usize = 2;

/// A 32 MiB increase in private commit over at least 30 s is worth a look.
pub const GROWTH_MIN_BYTES: u64 = 32 * 1024 * 1024;
pub const GROWTH_MIN_RATIO: f64 = 0.15;
pub const GROWTH_MIN_POINTS: usize = 8;
pub const GROWTH_MIN_SPAN_MS: u64 = 30_000;

/// A process consuming at least one full logical core for 20 s. On N logical
/// cores, one full core is `100 / N` percent of the machine; the threshold is
/// derived per machine instead of fixed at 10%, which a 12-core machine's single
/// busy core would never reach.
pub const CPU_MIN_ONE_CORE_PCT: f32 = 100.0;
pub const CPU_MIN_POINTS: usize = 5;
pub const CPU_MIN_SPAN_MS: u64 = 20_000;
pub const SUSTAINED_RATIO: f64 = 0.8;

const GAP_FACTOR: u64 = 3;

pub fn evaluate(
    processes: &[ProcessEntry],
    generated_at_ms: u64,
    interval_ms: u64,
    logical_cores: u32,
    inaccessible_processes: usize,
) -> ProcessReport {
    let core_count = logical_cores.max(1) as f32;
    let mut findings = Vec::new();
    for process in processes {
        if let Some(finding) = memory_growth(process, interval_ms) {
            findings.push(finding);
        }
        if let Some(finding) = sustained_cpu(process, interval_ms, core_count) {
            findings.push(finding);
        }
    }
    findings.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.rule_id.cmp(&b.rule_id))
            .then_with(|| a.title.cmp(&b.title))
    });

    let samples_analyzed = processes
        .iter()
        .map(|process| process.history.len())
        .max()
        .unwrap_or(0);
    let evidence_span_ms = processes
        .iter()
        .map(|process| history_span(&process.history))
        .max()
        .unwrap_or(0);
    let status = if !findings.is_empty() {
        HealthStatus::Attention
    } else if samples_analyzed < 2 {
        // `samples_analyzed` is the longest history, so no process has two
        // points when this is true; a second identical branch is redundant.
        HealthStatus::WarmingUp
    } else {
        HealthStatus::Healthy
    };

    ProcessReport {
        generated_at_ms,
        samples_analyzed,
        evidence_span_ms,
        rules_evaluated: PROCESS_RULES_EVALUATED,
        status,
        inaccessible_processes,
        findings,
    }
}

fn memory_growth(process: &ProcessEntry, interval_ms: u64) -> Option<Finding> {
    let segment = contiguous_memory_tail(&process.history, interval_ms);
    if segment.len() < GROWTH_MIN_POINTS {
        return None;
    }
    let first = segment.first()?.private_committed_bytes?;
    let last = segment.last()?.private_committed_bytes?;
    let span = segment
        .last()?
        .captured_at_ms
        .saturating_sub(segment.first()?.captured_at_ms);
    if span < GROWTH_MIN_SPAN_MS {
        return None;
    }
    let delta = last.saturating_sub(first);
    let ratio = if first == 0 {
        f64::INFINITY
    } else {
        delta as f64 / first as f64
    };
    if delta < GROWTH_MIN_BYTES || ratio < GROWTH_MIN_RATIO {
        return None;
    }

    let increasing = segment
        .windows(2)
        .filter(|pair| {
            pair[1].private_committed_bytes.unwrap_or(0)
                >= pair[0].private_committed_bytes.unwrap_or(0)
        })
        .count();
    if increasing < (segment.len() - 1) * 7 / 10 {
        return None;
    }

    let confidence = if segment.len() >= 10 && span >= 45_000 {
        Confidence::High
    } else {
        Confidence::Medium
    };
    let cadence = interval_ms.max(1) / 1_000;
    let delta_gib = delta as f64 / (1024.0 * 1024.0 * 1024.0);
    let first_gib = first as f64 / (1024.0 * 1024.0 * 1024.0);
    let last_gib = last as f64 / (1024.0 * 1024.0 * 1024.0);
    Some(Finding {
        rule_id: "process.private_growth".into(),
        severity: Severity::Info,
        confidence,
        title: format!("{} is growing its private commit", process.name),
        summary: format!(
            "PID {} increased private committed memory from {:.2} GiB to {:.2} GiB over {:.0} s. This is a candidate for investigation, not proof of a memory leak.",
            process.pid,
            first_gib,
            last_gib,
            span as f64 / 1000.0
        ),
        evidence: vec![
            Evidence::new(
                "Private committed growth",
                delta_gib,
                "GiB",
                GROWTH_MIN_BYTES as f64 / (1024.0 * 1024.0 * 1024.0),
                ">=",
            )
            .with_source("Win32 GetProcessMemoryInfo / PROCESS_MEMORY_COUNTERS_EX.PrivateUsage")
            .over_window(span)
            .with_note(format!(
                "{} contiguous points; {:.0}% of the starting value",
                segment.len(),
                ratio * 100.0
            )),
            Evidence::new(
                "Private committed now",
                last_gib,
                "GiB",
                first_gib,
                ">",
            )
            .with_source("Win32 GetProcessMemoryInfo / PROCESS_MEMORY_COUNTERS_EX.PrivateUsage")
            .with_note(format!(
                "started at {:.2} GiB; working set now {}",
                first_gib,
                format_bytes(process.working_set_bytes)
            )),
        ],
        limitations: vec![
            "A growing private commit is not proof of a leak; allocator caches, JITs and pagefile behavior can grow legitimately.".into(),
            "Private committed memory is commit charge, not resident physical RAM.".into(),
            format!(
                "Process history is sampled about every {} s and resets at a sampling gap, sleep or resume; this finding only covers the window shown.",
                cadence.max(1)
            ),
        ],
        recommendation: "Watch the process under its normal workload and confirm whether the growth is expected. System Doctor will not terminate or limit it automatically.".into(),
        direct_measurement: false,
    })
}

fn sustained_cpu(process: &ProcessEntry, interval_ms: u64, core_count: f32) -> Option<Finding> {
    // A process at one full core must also be a real share of this machine.
    // On a 12-core machine that is 8.33%, not a hard-coded 10%.
    let min_total_pct = (CPU_MIN_ONE_CORE_PCT / core_count).max(0.1);
    let segment = contiguous_cpu_tail(&process.history, interval_ms);
    if segment.len() < CPU_MIN_POINTS {
        return None;
    }
    let span = segment
        .last()?
        .captured_at_ms
        .saturating_sub(segment.first()?.captured_at_ms);
    if span < CPU_MIN_SPAN_MS {
        return None;
    }
    let above = segment
        .iter()
        .filter(|point| {
            point.cpu_one_core_pct.unwrap_or(0.0) >= CPU_MIN_ONE_CORE_PCT
                && point.cpu_total_pct.unwrap_or(0.0) >= min_total_pct
        })
        .count();
    if above as f64 / (segment.len() as f64) < SUSTAINED_RATIO {
        return None;
    }
    let mean_one_core = segment
        .iter()
        .filter_map(|point| point.cpu_one_core_pct)
        .map(f64::from)
        .sum::<f64>()
        / segment.len() as f64;
    let mean_total = segment
        .iter()
        .filter_map(|point| point.cpu_total_pct)
        .map(f64::from)
        .sum::<f64>()
        / segment.len() as f64;
    let confidence = if segment.len() >= 8 && span >= 35_000 {
        Confidence::High
    } else {
        Confidence::Medium
    };

    Some(Finding {
        rule_id: "process.sustained_cpu".into(),
        severity: Severity::Info,
        confidence,
        title: format!("{} is using a full core", process.name),
        summary: format!(
            "PID {} averaged {:.0}% of one logical core ({:.1}% of all cores) over {:.0} s. Busy is not inherently a fault; this identifies the consumer.",
            process.pid,
            mean_one_core,
            mean_total,
            span as f64 / 1000.0
        ),
        evidence: vec![
            Evidence::new(
                "Process CPU, one core",
                mean_one_core,
                "%",
                f64::from(CPU_MIN_ONE_CORE_PCT),
                ">=",
            )
            .with_source("Win32 GetProcessTimes (kernel + user delta)")
            .over_window(span)
            .with_note(format!(
                "{} of {} points above threshold",
                above,
                segment.len()
            )),
            Evidence::new(
                "Share of all cores",
                mean_total,
                "%",
                f64::from(min_total_pct),
                ">=",
            )
            .with_source("Win32 GetProcessTimes + logical core count")
            .over_window(span)
            .with_note("Normalized from process CPU-time deltas; 100% of one core is not 100% of the machine."),
        ],
        limitations: vec![
            "High CPU use alone is not a fault; games, compilers, indexing and security scans can legitimately use a full core.".into(),
            "Process CPU is normalized to one logical core; a value above 100% means multiple cores.".into(),
            "This rule does not identify a cause or prove that the process is the reason the machine feels slow.".into(),
        ],
        recommendation: "Confirm whether the work is wanted right now. If it is not, close the application yourself after saving your work; System Doctor never terminates processes.".into(),
        direct_measurement: false,
    })
}

fn contiguous_memory_tail(
    history: &[ProcessHistoryPoint],
    interval_ms: u64,
) -> Vec<&ProcessHistoryPoint> {
    let mut out: Vec<&ProcessHistoryPoint> = Vec::new();
    for point in history.iter().rev() {
        if point.private_committed_bytes.is_none() {
            break;
        }
        if let Some(last) = out.last()
            && !continuous(point, last, interval_ms)
        {
            break;
        }
        out.push(point);
    }
    out.reverse();
    out
}

fn contiguous_cpu_tail(
    history: &[ProcessHistoryPoint],
    interval_ms: u64,
) -> Vec<&ProcessHistoryPoint> {
    let mut out: Vec<&ProcessHistoryPoint> = Vec::new();
    for point in history.iter().rev() {
        if point.cpu_one_core_pct.is_none() || point.cpu_total_pct.is_none() {
            break;
        }
        if let Some(last) = out.last()
            && !continuous(point, last, interval_ms)
        {
            break;
        }
        out.push(point);
    }
    out.reverse();
    out
}

fn continuous(
    previous: &ProcessHistoryPoint,
    current: &ProcessHistoryPoint,
    interval_ms: u64,
) -> bool {
    if current.captured_at_ms <= previous.captured_at_ms {
        return false;
    }
    let interval = interval_ms.max(1);
    current.captured_at_ms - previous.captured_at_ms <= interval.saturating_mul(GAP_FACTOR)
}

fn history_span(history: &[ProcessHistoryPoint]) -> u64 {
    history
        .last()
        .zip(history.first())
        .map_or(0, |(last, first)| {
            last.captured_at_ms.saturating_sub(first.captured_at_ms)
        })
}

fn format_bytes(bytes: Option<u64>) -> String {
    match bytes {
        Some(bytes) => format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0)),
        None => "unavailable".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::{ProcessAccess, ProcessStatus};

    fn entry(name: &str, history: Vec<ProcessHistoryPoint>) -> ProcessEntry {
        ProcessEntry {
            pid: 42,
            started_at_ms: 1,
            name: name.into(),
            parent_pid: None,
            status: ProcessStatus::Running,
            access: ProcessAccess::Complete,
            access_note: None,
            cpu_one_core_pct: history.last().and_then(|point| point.cpu_one_core_pct),
            cpu_total_pct: history.last().and_then(|point| point.cpu_total_pct),
            working_set_bytes: history.last().and_then(|point| point.working_set_bytes),
            private_committed_bytes: history
                .last()
                .and_then(|point| point.private_committed_bytes),
            source: "test fixture".into(),
            history,
        }
    }

    fn memory_points(
        start: u64,
        step: u64,
        counts: usize,
        growth: u64,
    ) -> Vec<ProcessHistoryPoint> {
        (0..counts)
            .map(|index| ProcessHistoryPoint {
                captured_at_ms: start + index as u64 * 5_000,
                cpu_one_core_pct: Some(1.0),
                cpu_total_pct: Some(0.1),
                working_set_bytes: Some(20 * 1024 * 1024),
                private_committed_bytes: Some(step + index as u64 * growth),
            })
            .collect()
    }

    #[test]
    fn private_growth_needs_a_contiguous_sustained_increase() {
        let points = memory_points(0, 100 * 1024 * 1024, 12, 5 * 1024 * 1024);
        let report = evaluate(&[entry("worker", points)], 60_000, 5_000, 12, 0);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "process.private_growth")
        );
        assert_eq!(report.findings[0].severity, Severity::Info);
        assert!(
            report.findings[0].evidence[0]
                .source
                .contains("PrivateUsage")
        );
    }

    #[test]
    fn a_short_oscillation_is_not_growth() {
        let mut points = memory_points(0, 100 * 1024 * 1024, 12, 1024 * 1024);
        for (index, point) in points.iter_mut().enumerate() {
            if index % 2 == 0 {
                point.private_committed_bytes = Some(30 * 1024 * 1024);
            }
        }
        let report = evaluate(&[entry("jitter", points)], 60_000, 5_000, 12, 0);
        assert!(report.findings.is_empty());
    }

    #[test]
    fn a_memory_gap_resets_the_growth_window() {
        let mut points = memory_points(0, 100 * 1024 * 1024, 12, 5 * 1024 * 1024);
        points[6].private_committed_bytes = None;
        let report = evaluate(&[entry("gap", points)], 60_000, 5_000, 12, 0);
        assert!(report.findings.is_empty());
    }

    #[test]
    fn sustained_cpu_requires_a_full_core_and_enough_time() {
        let points: Vec<ProcessHistoryPoint> = (0..5)
            .map(|index| ProcessHistoryPoint {
                captured_at_ms: index * 5_000,
                cpu_one_core_pct: Some(120.0),
                // 120% of one core on a 12-core machine is 10% of the machine.
                cpu_total_pct: Some(10.0),
                working_set_bytes: Some(20 * 1024 * 1024),
                private_committed_bytes: Some(20 * 1024 * 1024),
            })
            .collect();
        let report = evaluate(&[entry("encoder", points)], 20_000, 5_000, 12, 0);
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "process.sustained_cpu")
        );
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.severity == Severity::Info)
        );
    }

    #[test]
    fn one_busy_core_qualifies_on_a_twelve_core_machine() {
        // Exactly one full core is 8.33% of 12 logical processors. A fixed 10%
        // all-core threshold would incorrectly suppress this finding.
        let points: Vec<ProcessHistoryPoint> = (0..5)
            .map(|index| ProcessHistoryPoint {
                captured_at_ms: index * 5_000,
                cpu_one_core_pct: Some(100.0),
                cpu_total_pct: Some(100.0 / 12.0),
                working_set_bytes: Some(20 * 1024 * 1024),
                private_committed_bytes: Some(20 * 1024 * 1024),
            })
            .collect();
        let report = evaluate(&[entry("one-core", points)], 20_000, 5_000, 12, 0);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.rule_id == "process.sustained_cpu")
            .expect("one full core must qualify on a 12-core machine");
        assert!(finding.evidence[1].threshold < 10.0);
        assert!(finding.evidence[1].observed >= finding.evidence[1].threshold);
    }

    #[test]
    fn inaccessible_processes_produce_warming_up_not_healthy() {
        let report = evaluate(&[], 0, 5_000, 12, 7);
        assert_eq!(report.status, HealthStatus::WarmingUp);
        assert_eq!(report.inaccessible_processes, 7);
    }

    #[test]
    fn process_rules_are_deterministic() {
        let points = memory_points(0, 100 * 1024 * 1024, 12, 5 * 1024 * 1024);
        let processes = vec![entry("worker", points)];
        let first = evaluate(&processes, 60_000, 5_000, 12, 0);
        let second = evaluate(&processes, 60_000, 5_000, 12, 0);
        assert_eq!(first, second);
    }
}
