//! Deterministic diagnostic rules.
//!
//! Design contract:
//!  * Input  — a slice of [`MetricSample`], oldest first.
//!  * Output — a [`DiagnosticReport`] whose findings each cite the numbers that
//!    produced them.
//!  * No clocks except the sample timestamps, no randomness, no I/O, no history
//!    beyond the slice. Same input ⇒ identical output.
//!
//! Conservatism: every utilisation rule is a *sustained* test. It needs a window
//! of wall-clock time where at least [`SUSTAINED_RATIO`] of the samples sit above
//! the threshold. One spike — or a single sample at 100% — can never produce a
//! bottleneck verdict, because a spike cannot fill a window.

use crate::diagnosis::{Confidence, DiagnosticReport, Evidence, Finding, Severity};
use crate::metrics::MetricSample;

// --- Thresholds -------------------------------------------------------------
// Calibrated to be boring: these are levels where a machine is genuinely under
// sustained stress, not levels that look alarming on a chart.

/// CPU busy time that counts as "high" for the sustained test.
pub const CPU_HIGH_PCT: f64 = 85.0;
/// CPU busy time that escalates a sustained finding to critical.
pub const CPU_CRITICAL_PCT: f64 = 95.0;
pub const CPU_WINDOW_MS: u64 = 15_000;

/// Memory in use that counts as "high".
pub const MEMORY_HIGH_PCT: f64 = 90.0;
pub const MEMORY_CRITICAL_PCT: f64 = 95.0;
pub const MEMORY_WINDOW_MS: u64 = 15_000;
/// Uncommitted pressure: very little RAM left *and* consistently high usage.
pub const MEMORY_LOW_AVAILABLE_BYTES: u64 = 1024 * 1024 * 1024;
pub const MEMORY_LOW_AVAILABLE_MIN_USED_PCT: f64 = 85.0;
/// Available memory below this escalates to critical.
pub const MEMORY_CRITICAL_AVAILABLE_BYTES: u64 = 512 * 1024 * 1024;

/// Low disk space requires *both* a percentage and an absolute guard, so a large
/// volume with plenty of absolute headroom is never flagged.
pub const DISK_LOW_FREE_PCT: f64 = 10.0;
pub const DISK_LOW_FREE_BYTES: u64 = 20 * 1024 * 1024 * 1024;
pub const DISK_CRITICAL_FREE_PCT: f64 = 5.0;
pub const DISK_CRITICAL_FREE_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// Minimum samples in a window before a sustained verdict is allowed at all.
/// Shared with [`crate::diagnosis::MIN_SAMPLES_FOR_VERDICT`] so the
/// "warming up" state and the sustained rules flip at the same point.
pub const MIN_WINDOW_SAMPLES: usize = crate::diagnosis::MIN_SAMPLES_FOR_VERDICT;
/// Share of window samples that must be above the threshold.
pub const SUSTAINED_RATIO: f64 = 0.8;
/// Samples needed for `High` confidence (roughly 10s at the default interval).
pub const HIGH_CONFIDENCE_SAMPLES: usize = 10;

/// Number of rules this engine evaluates. Reported so the UI can be honest about
/// how much checking happened.
pub const RULES_EVALUATED: usize = 3;

/// A sample is disconnected when the wall-clock delta exceeds this multiple of
/// the requested interval. Three intervals tolerate normal scheduler jitter
/// without joining evidence across a real stall.
const GAP_FACTOR: u64 = 3;
/// Used when an old sample or a direct fixture has no cadence attached.
const FALLBACK_INTERVAL_MS: u64 = 1_000;

// --- Window helpers ---------------------------------------------------------

/// Summary of one metric across a time window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowStats {
    pub sample_count: usize,
    pub span_ms: u64,
    pub mean: f64,
    pub peak: f64,
    pub above_count: usize,
    pub above_ratio: f64,
}

impl WindowStats {
    /// The sustained test: enough samples, enough elapsed time, and a large
    /// enough majority above the threshold.
    pub fn is_sustained(&self, min_samples: usize, min_span_ms: u64) -> bool {
        self.sample_count >= min_samples
            && self.span_ms >= min_span_ms
            && self.above_ratio >= SUSTAINED_RATIO
    }

    pub fn confidence(&self) -> Confidence {
        // High needs both a lot of samples and real elapsed time; coverage is the
        // thing that makes a trend trustworthy.
        if self.sample_count >= HIGH_CONFIDENCE_SAMPLES && self.span_ms >= 10_000 {
            Confidence::High
        } else if self.sample_count >= MIN_WINDOW_SAMPLES {
            Confidence::Medium
        } else {
            Confidence::Low
        }
    }
}

/// The newest run of samples with no discontinuity. A sleep/resume, a sampler
/// stall, a restart, or a backwards wall clock starts a new run; no rule may
/// join the two sides into one sustained window.
pub fn contiguous_tail(samples: &[MetricSample]) -> &[MetricSample] {
    if samples.len() < 2 {
        return samples;
    }
    let mut start = 0;
    for index in (1..samples.len()).rev() {
        if !is_continuous(&samples[index - 1], &samples[index]) {
            start = index;
            break;
        }
    }
    &samples[start..]
}

fn is_continuous(previous: &MetricSample, current: &MetricSample) -> bool {
    // An explicit gap is authoritative: the sampler saw a missing interval even
    // if a clock correction later made the timestamps look adjacent.
    if current.gap_before_ms > 0 {
        return false;
    }
    if current.captured_at_ms <= previous.captured_at_ms {
        return false;
    }
    let interval = previous.interval_ms.max(current.interval_ms);
    let interval = if interval == 0 {
        FALLBACK_INTERVAL_MS
    } else {
        interval
    };
    let delta = current.captured_at_ms - previous.captured_at_ms;
    delta <= interval.saturating_mul(GAP_FACTOR)
}

/// Selects the most recent samples covering at least `window_ms`, and at least
/// `min_samples` of them, without crossing a sampling gap.
///
/// The two constraints together handle slow sampling honestly: at a 5s interval a
/// 15s window only contains 3 samples, so the window is widened until there are
/// enough samples to judge a trend (and the span check then confirms that real
/// time actually passed).
pub fn window_samples(
    samples: &[MetricSample],
    window_ms: u64,
    min_samples: usize,
) -> &[MetricSample] {
    let samples = contiguous_tail(samples);
    // A single sample is not a window; returning it unchanged also keeps the
    // very first tick of a session from violating `clamp`'s min <= max rule.
    if samples.len() < 2 {
        return samples;
    }
    let last_ts = samples[samples.len() - 1].captured_at_ms;
    let min_samples = min_samples.clamp(2, samples.len());
    for start in (0..samples.len()).rev() {
        let count = samples.len() - start;
        if count < min_samples {
            continue;
        }
        let span = last_ts.saturating_sub(samples[start].captured_at_ms);
        if span >= window_ms {
            return &samples[start..];
        }
    }
    &samples[samples.len() - min_samples..]
}

pub fn window_stats<F>(window: &[MetricSample], value: F, threshold: f64) -> WindowStats
where
    F: Fn(&MetricSample) -> f64,
{
    if window.is_empty() {
        return WindowStats {
            sample_count: 0,
            span_ms: 0,
            mean: 0.0,
            peak: 0.0,
            above_count: 0,
            above_ratio: 0.0,
        };
    }
    let mut sum = 0.0;
    let mut peak = f64::MIN;
    let mut above = 0;
    for sample in window {
        let v = value(sample);
        sum += v;
        peak = peak.max(v);
        if v >= threshold {
            above += 1;
        }
    }
    let count = window.len();
    let span_ms = window[count - 1]
        .captured_at_ms
        .saturating_sub(window[0].captured_at_ms);
    WindowStats {
        sample_count: count,
        span_ms,
        mean: sum / count as f64,
        peak,
        above_count: above,
        above_ratio: above as f64 / count as f64,
    }
}

// --- Engine -----------------------------------------------------------------

/// Evaluates every rule against the supplied history.
pub fn evaluate(samples: &[MetricSample]) -> DiagnosticReport {
    let mut findings = Vec::new();
    let generated_at_ms = samples.last().map_or(0, |s| s.captured_at_ms);
    // Only the newest contiguous run is evidence for a trend. Reporting the
    // total row count would let three samples after a sleep look like a settled
    // baseline and turn "insufficient evidence" into "healthy".
    let evidence = contiguous_tail(samples);
    let evidence_samples = evidence.len();
    let evidence_span_ms = evidence
        .last()
        .zip(evidence.first())
        .map_or(0, |(last, first)| {
            last.captured_at_ms.saturating_sub(first.captured_at_ms)
        });

    if let Some(latest) = samples.last() {
        evaluate_cpu(samples, &mut findings);
        evaluate_memory(samples, latest, &mut findings);
        evaluate_disks(latest, &mut findings);
    }

    sort_findings(&mut findings);
    DiagnosticReport::from_findings(
        generated_at_ms,
        evidence_samples,
        evidence_span_ms,
        RULES_EVALUATED,
        findings,
    )
}

/// `cpu.sustained_high` — the CPU has been broadly busy for a sustained window.
fn evaluate_cpu(samples: &[MetricSample], findings: &mut Vec<Finding>) {
    let window = window_samples(samples, CPU_WINDOW_MS, MIN_WINDOW_SAMPLES);
    let stats = window_stats(window, |s| f64::from(s.cpu.total_usage_pct), CPU_HIGH_PCT);
    if !stats.is_sustained(MIN_WINDOW_SAMPLES, CPU_WINDOW_MS) {
        return;
    }

    let critical = stats.mean >= CPU_CRITICAL_PCT;
    let seconds = stats.span_ms as f64 / 1000.0;
    findings.push(Finding {
        rule_id: "cpu.sustained_high".into(),
        severity: if critical {
            Severity::Critical
        } else {
            Severity::Warning
        },
        confidence: stats.confidence(),
        title: if critical {
            "CPU is saturated".into()
        } else {
            "CPU has been continuously busy".into()
        },
        summary: format!(
            "Average CPU busy time was {:.1}% across {} samples over {:.0}s, with {:.1}% of samples at or above {:.0}%. Sustained load at this level slows every interactive application on the machine.",
            stats.mean, stats.sample_count, seconds, stats.above_ratio * 100.0, CPU_HIGH_PCT
        ),
        evidence: vec![
            Evidence::new(
                "CPU busy time (window average)",
                round1(stats.mean),
                "%",
                CPU_HIGH_PCT,
                ">=",
            )
            .with_source("sysinfo 0.39 / Windows CPU time counters")
            .over_window(stats.span_ms),
            Evidence::new(
                "CPU busy time (peak)",
                round1(stats.peak),
                "%",
                CPU_HIGH_PCT,
                ">=",
            )
            .with_source("sysinfo 0.39 / Windows CPU time counters")
            .with_note(format!(
                "{} of {} samples above threshold",
                stats.above_count, stats.sample_count
            )),
        ],
        limitations: vec![
            "Busy CPU is not proof that CPU is the bottleneck; the machine may be doing wanted work.".into(),
            "Utilisation alone does not identify which process or thread is responsible.".into(),
            "The evidence window stops at any sampling gap; a finding cannot span disconnected samples.".into(),
        ],
        recommendation: "Identify which applications are consuming CPU and close the ones you are not using. A single busy core is normal work; this finding means the whole CPU stayed busy. System Doctor reports only — it will never stop a process without explicit approval.".into(),
        direct_measurement: false,
    });
}

/// `memory.sustained_high` — RAM is both heavily used and nearly exhausted.
fn evaluate_memory(samples: &[MetricSample], latest: &MetricSample, findings: &mut Vec<Finding>) {
    let window = window_samples(samples, MEMORY_WINDOW_MS, MIN_WINDOW_SAMPLES);
    let stats = window_stats(window, |s| f64::from(s.memory.used_pct), MEMORY_HIGH_PCT);
    let mem = &latest.memory;

    let sustained_high = stats.is_sustained(MIN_WINDOW_SAMPLES, MEMORY_WINDOW_MS);
    // Second, independent signal: almost nothing left in RAM *and* a consistently
    // high water mark. Either alone is not enough to call it.
    let low_available = mem.available_bytes < MEMORY_LOW_AVAILABLE_BYTES
        && mem.total_bytes > 0
        && stats.mean >= MEMORY_LOW_AVAILABLE_MIN_USED_PCT
        && stats.sample_count >= MIN_WINDOW_SAMPLES;

    if !sustained_high && !low_available {
        return;
    }

    let critical =
        stats.mean >= MEMORY_CRITICAL_PCT || mem.available_bytes < MEMORY_CRITICAL_AVAILABLE_BYTES;
    let mut evidence = vec![
        Evidence::new(
            "RAM in use (window average)",
            round1(stats.mean),
            "%",
            MEMORY_HIGH_PCT,
            ">=",
        )
        .with_source("sysinfo 0.39 / Windows memory status")
        .over_window(stats.span_ms),
        Evidence::new(
            "RAM currently available",
            gib(mem.available_bytes),
            "GiB",
            gib(MEMORY_LOW_AVAILABLE_BYTES),
            "<",
        )
        .with_source("sysinfo 0.39 / Windows memory status")
        .with_note(format!("of {:.1} GiB installed", gib(mem.total_bytes))),
    ];
    if mem.swap_total_bytes > 0 && mem.swap_used_bytes > 0 {
        evidence.push(
            Evidence::new("Swap in use", gib(mem.swap_used_bytes), "GiB", 0.0, ">")
                .with_source("sysinfo 0.39 / Windows page-file counters")
                .with_note("Paging to disk costs latency far more than RAM does"),
        );
    }

    findings.push(Finding {
        rule_id: "memory.sustained_high".into(),
        severity: if critical {
            Severity::Critical
        } else {
            Severity::Warning
        },
        confidence: stats.confidence(),
        title: if critical {
            "Memory is nearly exhausted".into()
        } else {
            "Memory pressure is sustained".into()
        },
        summary: format!(
            "RAM usage averaged {:.1}% over the last {:.0}s with {:.1} GiB available. When free memory runs low the system starts paging, which shows up as stalls and slow window switches long before an app reports an error.",
            stats.mean,
            stats.span_ms as f64 / 1000.0,
            gib(mem.available_bytes)
        ),
        evidence,
        limitations: vec![
            "High memory use is not inherently a fault; this finding is about sustained pressure and low available memory.".into(),
            "These counters do not attribute memory to a process or prove a memory leak.".into(),
            "Swap totals are point-in-time capacities, not a paging-rate measurement.".into(),
        ],
        recommendation: "Close background applications you are not using, and check whether one application's memory grows over time. If this repeats under a normal workload, more RAM (or fewer always-on applications) is the durable fix. System Doctor will not terminate processes automatically.".into(),
        direct_measurement: false,
    });
}

/// `disk.low_space` — one finding per volume that is genuinely short on room.
fn evaluate_disks(latest: &MetricSample, findings: &mut Vec<Finding>) {
    for disk in latest.disks.iter().filter(|d| !d.removable) {
        if disk.total_bytes == 0 {
            continue;
        }
        let free_pct = disk.free_pct();
        // Both guards must fail: percentage catches small volumes, absolute
        // catches volumes where "% free" still means a lot of gigabytes.
        let critical =
            free_pct < DISK_CRITICAL_FREE_PCT && disk.free_bytes < DISK_CRITICAL_FREE_BYTES;
        let warning = free_pct < DISK_LOW_FREE_PCT && disk.free_bytes < DISK_LOW_FREE_BYTES;
        if !critical && !warning {
            continue;
        }

        findings.push(Finding {
            rule_id: "disk.low_space".into(),
            severity: if critical {
                Severity::Critical
            } else {
                Severity::Warning
            },
            // Capacity is a direct measurement, not an inference from a trend.
            confidence: Confidence::High,
            title: format!("Low free space on {}", disk.mount_point),
            summary: format!(
                "Volume {} ({}) has {:.1} GiB free of {:.1} GiB — {:.1}% available. Below roughly 10% free, NTFS/AFPS/ext4 fragmentation and temporary-file allocation degrade, and some updates cannot install at all.",
                disk.label,
                disk.mount_point,
                gib(disk.free_bytes),
                gib(disk.total_bytes),
                free_pct
            ),
            evidence: vec![
                Evidence::new("Free space", round1(free_pct), "%", DISK_LOW_FREE_PCT, "<")
                    .with_source("sysinfo 0.39 / Windows volume information"),
                Evidence::new(
                    "Free space (absolute)",
                    gib(disk.free_bytes),
                    "GiB",
                    gib(DISK_LOW_FREE_BYTES),
                    "<",
                )
                .with_source("sysinfo 0.39 / Windows volume information")
                .with_note(format!("{} · {}", disk.file_system, disk.kind)),
            ],
            limitations: vec![
                "Free space is a point-in-time capacity reading; this rule does not measure growth rate or file-system health.".into(),
                "A low-space volume is not proof of data loss or corruption.".into(),
                "Removable volumes are excluded by design, and capacity is refreshed on a slower cadence than CPU and memory.".into(),
            ],
            recommendation: "Move or delete large files, empty the Recycle Bin / Trash, and check Downloads and temporary folders. System Doctor reports only; it does not delete files or run cleanup.".into(),
            direct_measurement: true,
        });
    }
}

fn sort_findings(findings: &mut [Finding]) {
    // Most severe first, then stable tie-breaks so identical input yields an
    // identical report.
    findings.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.rule_id.cmp(&b.rule_id))
            .then_with(|| a.title.cmp(&b.title))
    });
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn gib(bytes: u64) -> f64 {
    round1(bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::Scenarios;
    use crate::metrics::{CpuMetrics, DiskMetrics, MemoryMetrics};

    #[test]
    fn single_spike_is_not_a_bottleneck() {
        let samples = Scenarios::new()
            .interval_ms(1_000)
            .count(30)
            .cpu(|i| if i == 20 { 99.0 } else { 12.0 })
            .build();
        let report = evaluate(&samples);
        assert!(
            report
                .findings
                .iter()
                .all(|f| f.rule_id != "cpu.sustained_high"),
            "a single spike must not produce a CPU finding"
        );
        assert_eq!(report.status, crate::diagnosis::HealthStatus::Healthy);
    }

    #[test]
    fn sustained_high_cpu_is_detected_with_evidence() {
        let samples = Scenarios::new()
            .interval_ms(1_000)
            .count(30)
            .cpu(|_| 91.0)
            .build();
        let report = evaluate(&samples);
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule_id == "cpu.sustained_high")
            .expect("sustained CPU finding");
        assert_eq!(finding.severity, Severity::Warning);
        assert_eq!(finding.confidence, Confidence::High);
        assert!(finding.evidence.len() >= 2);
        assert!(finding.evidence[0].observed >= CPU_HIGH_PCT);
        assert_eq!(finding.evidence[0].window_ms, Some(15_000));
        assert!(finding.summary.contains("Average CPU busy time"));
    }

    #[test]
    fn saturation_escalates_to_critical() {
        let samples = Scenarios::new()
            .interval_ms(1_000)
            .count(30)
            .cpu(|_| 99.5)
            .build();
        let report = evaluate(&samples);
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule_id == "cpu.sustained_high")
            .expect("saturated CPU finding");
        assert_eq!(finding.severity, Severity::Critical);
        assert_eq!(report.status, crate::diagnosis::HealthStatus::Degraded);
    }

    #[test]
    fn brief_busy_period_is_not_sustained() {
        // 4 of 30 samples high: the window majority is idle.
        let samples = Scenarios::new()
            .interval_ms(1_000)
            .count(30)
            .cpu(|i| if i >= 26 { 99.0 } else { 5.0 })
            .build();
        let report = evaluate(&samples);
        assert!(
            report
                .findings
                .iter()
                .all(|f| f.rule_id != "cpu.sustained_high")
        );
    }

    #[test]
    fn too_few_samples_suppress_sustained_rules() {
        let samples = Scenarios::new()
            .interval_ms(1_000)
            .count(3)
            .cpu(|_| 100.0)
            .build();
        let report = evaluate(&samples);
        assert!(
            report
                .findings
                .iter()
                .all(|f| f.rule_id != "cpu.sustained_high")
        );
        assert_eq!(report.status, crate::diagnosis::HealthStatus::WarmingUp);
    }

    #[test]
    fn slow_sampling_widens_the_window_instead_of_going_blind() {
        // 5s interval: a 15s window would hold only 3 samples, so the window
        // grows to the 6-sample minimum and keeps the sustained guarantee.
        let samples = Scenarios::new()
            .interval_ms(5_000)
            .count(8)
            .cpu(|_| 92.0)
            .build();
        let report = evaluate(&samples);
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule_id == "cpu.sustained_high")
            .expect("sustained CPU finding at slow interval");
        assert!(finding.evidence[0].window_ms.unwrap() >= 15_000);
    }

    #[test]
    fn memory_pressure_needs_a_sustained_window() {
        let calm = Scenarios::new()
            .interval_ms(1_000)
            .count(20)
            .memory_pct(|_| 60.0)
            .build();
        assert!(
            evaluate(&calm)
                .findings
                .iter()
                .all(|f| f.rule_id != "memory.sustained_high")
        );

        let pressured = Scenarios::new()
            .interval_ms(1_000)
            .count(20)
            .memory_pct(|_| 92.0)
            .available_bytes(|_| 900 * 1024 * 1024)
            .build();
        let report = evaluate(&pressured);
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule_id == "memory.sustained_high")
            .expect("memory finding");
        assert_eq!(finding.severity, Severity::Warning);
        assert!(
            finding
                .evidence
                .iter()
                .any(|e| e.metric.contains("available") && e.unit == "GiB")
        );
    }

    #[test]
    fn near_exhausted_memory_is_critical() {
        let samples = Scenarios::new()
            .interval_ms(1_000)
            .count(20)
            .memory_pct(|_| 97.0)
            .available_bytes(|_| 200 * 1024 * 1024)
            .build();
        let finding = evaluate(&samples)
            .findings
            .into_iter()
            .find(|f| f.rule_id == "memory.sustained_high")
            .expect("memory finding");
        assert_eq!(finding.severity, Severity::Critical);
    }

    #[test]
    fn disk_rule_requires_both_percentage_and_absolute_guards() {
        // 8% free on 2 TB = 160 GB free: plenty, must not be flagged.
        let big = Scenarios::new()
            .interval_ms(1_000)
            .count(12)
            .disk(2_000 * 1024 * 1024 * 1024, 160 * 1024 * 1024 * 1024)
            .build();
        assert!(
            evaluate(&big)
                .findings
                .iter()
                .all(|f| f.rule_id != "disk.low_space")
        );

        // 8% free on 100 GB = 8 GB free: flagged.
        let tight = Scenarios::new()
            .interval_ms(1_000)
            .count(12)
            .disk(100 * 1024 * 1024 * 1024, 8 * 1024 * 1024 * 1024)
            .build();
        let warning = evaluate(&tight)
            .findings
            .into_iter()
            .find(|f| f.rule_id == "disk.low_space")
            .expect("disk finding");
        assert_eq!(warning.severity, Severity::Warning);
        assert!(warning.direct_measurement);
        assert_eq!(warning.confidence, Confidence::High);

        // 3% free on 100 GB = 3 GB free: critical.
        let full = Scenarios::new()
            .interval_ms(1_000)
            .count(12)
            .disk(100 * 1024 * 1024 * 1024, 3 * 1024 * 1024 * 1024)
            .build();
        let critical = evaluate(&full)
            .findings
            .into_iter()
            .find(|f| f.rule_id == "disk.low_space")
            .expect("disk finding");
        assert_eq!(critical.severity, Severity::Critical);
    }

    #[test]
    fn removable_volumes_are_never_diagnosed() {
        let mut samples = Scenarios::new().interval_ms(1_000).count(10).build();
        let last = samples.last_mut().unwrap();
        last.disks = vec![DiskMetrics {
            label: "USB".into(),
            mount_point: "E:".into(),
            file_system: "FAT32".into(),
            kind: "Removable".into(),
            removable: true,
            total_bytes: 8 * 1024 * 1024 * 1024,
            free_bytes: 1024,
            used_bytes: 8 * 1024 * 1024 * 1024 - 1024,
        }];
        assert!(
            evaluate(&samples)
                .findings
                .iter()
                .all(|f| f.rule_id != "disk.low_space")
        );
    }

    #[test]
    fn evaluation_is_deterministic_and_ordered() {
        let samples = Scenarios::new()
            .interval_ms(1_000)
            .count(30)
            .cpu(|_| 97.0)
            .memory_pct(|_| 96.0)
            .available_bytes(|_| 300 * 1024 * 1024)
            .disk(100 * 1024 * 1024 * 1024, 1024 * 1024 * 1024)
            .build();
        let first = evaluate(&samples);
        let second = evaluate(&samples);
        assert_eq!(first, second);
        assert_eq!(
            serde_json::to_string(&first).unwrap(),
            serde_json::to_string(&second).unwrap()
        );

        assert!(first.findings.len() >= 3);
        assert!(
            first
                .findings
                .windows(2)
                .all(|w| w[0].severity >= w[1].severity),
            "findings must be sorted by severity"
        );
    }

    #[test]
    fn empty_history_is_warming_up_not_healthy() {
        let report = evaluate(&[]);
        assert_eq!(report.status, crate::diagnosis::HealthStatus::WarmingUp);
        assert_eq!(report.samples_analyzed, 0);
        assert!(report.findings.is_empty());
    }

    #[test]
    fn window_selection_respects_time_and_count() {
        let samples = Scenarios::new().interval_ms(1_000).count(30).build();
        let window = window_samples(&samples, 15_000, MIN_WINDOW_SAMPLES);
        assert!(window.len() >= MIN_WINDOW_SAMPLES);
        let span = window.last().unwrap().captured_at_ms - window.first().unwrap().captured_at_ms;
        assert!(span >= 15_000);

        // A window longer than the whole history returns everything available and
        // does not panic.
        let tiny = &samples[..4];
        let window = window_samples(tiny, 60_000, MIN_WINDOW_SAMPLES);
        assert_eq!(window.len(), 4);

        // The very first sample of a session (regression: used to panic).
        let single = &samples[..1];
        assert_eq!(window_samples(single, 15_000, MIN_WINDOW_SAMPLES).len(), 1);
        let report = evaluate(single);
        assert_eq!(report.samples_analyzed, 1);
        assert!(
            report
                .findings
                .iter()
                .all(|f| f.rule_id != "cpu.sustained_high")
        );
    }

    #[test]
    fn a_sampling_gap_splits_the_window_and_marks_evidence_short() {
        let mut samples = Scenarios::new()
            .interval_ms(1_000)
            .count(26)
            .cpu(|_| 95.0)
            .build();
        // Ten samples after a five-minute disappearance. They are hot, but only
        // span 9 s, so a sustained finding would be fabricated continuity.
        for sample in &mut samples[16..] {
            sample.captured_at_ms += 300_000;
        }
        samples[16].gap_before_ms = 300_000;

        let report = evaluate(&samples);
        assert!(
            report
                .findings
                .iter()
                .all(|f| f.rule_id != "cpu.sustained_high"),
            "a gap must prevent a sustained verdict across it"
        );
        assert_eq!(report.samples_analyzed, 10);
        assert_eq!(report.evidence_span_ms, 9_000);
        assert_eq!(report.status, crate::diagnosis::HealthStatus::WarmingUp);
    }

    #[test]
    fn explicit_gap_metadata_splits_adjacent_timestamps() {
        let mut samples = Scenarios::new()
            .interval_ms(1_000)
            .count(30)
            .cpu(|_| 95.0)
            .build();
        // Simulate a sampler stall whose wall-clock correction made the timestamps
        // look adjacent again. The recorded gap remains authoritative.
        samples[20].gap_before_ms = 1;

        let report = evaluate(&samples);
        assert_eq!(report.samples_analyzed, 10);
        assert_eq!(report.status, crate::diagnosis::HealthStatus::WarmingUp);
        assert!(
            report
                .findings
                .iter()
                .all(|f| f.rule_id != "cpu.sustained_high")
        );
    }

    #[test]
    fn backwards_clock_is_a_discontinuity_not_negative_evidence() {
        let mut samples = Scenarios::new()
            .interval_ms(1_000)
            .count(30)
            .cpu(|_| 95.0)
            .build();
        for sample in &mut samples[20..] {
            sample.captured_at_ms -= 60_000;
        }

        let report = evaluate(&samples);
        assert_eq!(report.samples_analyzed, 10);
        assert_eq!(report.status, crate::diagnosis::HealthStatus::WarmingUp);
        assert!(
            report
                .findings
                .iter()
                .all(|f| f.rule_id != "cpu.sustained_high")
        );
    }

    #[test]
    fn interval_change_is_continuous_but_a_real_stall_is_not() {
        let mut changed = Scenarios::new()
            .interval_ms(1_000)
            .count(20)
            .cpu(|_| 92.0)
            .build();
        for sample in &mut changed[10..] {
            sample.interval_ms = 5_000;
        }
        assert_eq!(contiguous_tail(&changed).len(), 20);
        assert!(
            evaluate(&changed)
                .findings
                .iter()
                .any(|f| f.rule_id == "cpu.sustained_high")
        );

        let mut stalled = changed.clone();
        for sample in &mut stalled[10..] {
            sample.captured_at_ms += 20_000;
        }
        stalled[10].gap_before_ms = 20_000;
        assert_eq!(contiguous_tail(&stalled).len(), 10);
    }

    #[test]
    fn direct_disk_finding_does_not_depend_on_a_long_trend() {
        let mut samples = Scenarios::new()
            .interval_ms(1_000)
            .count(20)
            .disk(100 * 1024 * 1024 * 1024, 8 * 1024 * 1024 * 1024)
            .build();
        samples[18].gap_before_ms = 300_000;
        let report = evaluate(&samples);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.rule_id == "disk.low_space")
        );
        assert_eq!(report.samples_analyzed, 2);
        assert_eq!(report.status, crate::diagnosis::HealthStatus::Attention);
    }

    #[test]
    fn every_finding_states_what_it_does_not_prove() {
        let samples = Scenarios::new()
            .interval_ms(1_000)
            .count(30)
            .cpu(|_| 97.0)
            .memory_pct(|_| 96.0)
            .available_bytes(|_| 300 * 1024 * 1024)
            .disk(100 * 1024 * 1024 * 1024, 1024 * 1024 * 1024)
            .build();
        let report = evaluate(&samples);
        assert!(!report.findings.is_empty());
        for finding in &report.findings {
            assert!(
                !finding.limitations.is_empty(),
                "{} has no limitations",
                finding.rule_id
            );
            assert!(finding.limitations.iter().all(|line| !line.is_empty()));
        }
    }

    #[test]
    fn fixtures_are_well_formed() {
        // Guards the test harness itself: a fixture that accidentally builds
        // invalid data would make every other assertion meaningless.
        let sample = Scenarios::new().interval_ms(1_000).count(2).build();
        let _: Vec<(u64, CpuMetrics, MemoryMetrics)> = sample
            .iter()
            .map(|s| (s.seq, s.cpu.clone(), s.memory.clone()))
            .collect();
        assert!(sample[0].captured_at_ms < sample[1].captured_at_ms);
    }
}
