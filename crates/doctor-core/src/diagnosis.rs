//! Diagnosis value types: what the engine is allowed to say, and how strongly.
//!
//! A [`Finding`] is the *only* output of the rule engine. It always carries the
//! observations that produced it, so the UI can show evidence instead of
//! asserting a verdict.

use serde::{Deserialize, Serialize};

/// Below this many samples a trend rule cannot honestly fire, so the report is
/// "warming up" rather than "healthy": absence of evidence is not evidence of
/// health. Shared with the rule engine so both sides agree on the boundary.
pub const MIN_SAMPLES_FOR_VERDICT: usize = 6;
/// A run of samples also needs real elapsed time before a clean report means
/// "healthy" rather than "still calibrating". This matches the shortest
/// sustained-rule window; six 1 s samples are not a 15 s baseline.
pub const MIN_EVIDENCE_SPAN_MS: u64 = 15_000;

/// Ordered least-to-most severe so findings can be sorted by `Ord`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    /// Points removed from the 0..=100 health score. Info is free by design:
    /// informational findings must never make the machine look unhealthy.
    pub fn penalty(self) -> u32 {
        match self {
            Self::Info => 0,
            Self::Warning => 10,
            Self::Critical => 25,
        }
    }
}

/// How much the evidence supports the conclusion. Never a random number: it is
/// derived from sample coverage (see `rules::Confidence` inputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

/// One measurable observation behind a finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    /// What was measured, in the user's language ("CPU busy time").
    pub metric: String,
    pub observed: f64,
    pub unit: String,
    /// The threshold the observation is compared against.
    pub threshold: f64,
    /// `>=`, `<`, ... — rendered as-is next to the threshold.
    pub comparator: String,
    /// How much history the observation summarizes, when it is a window stat.
    pub window_ms: Option<u64>,
    /// Collector/API that produced the observation, so provenance is explicit.
    pub source: String,
    /// Free-form context that does not fit a number ("712 of 900 samples").
    pub note: Option<String>,
}

impl Evidence {
    pub fn new(
        metric: impl Into<String>,
        observed: f64,
        unit: impl Into<String>,
        threshold: f64,
        comparator: impl Into<String>,
    ) -> Self {
        Self {
            metric: metric.into(),
            observed,
            unit: unit.into(),
            threshold,
            comparator: comparator.into(),
            window_ms: None,
            source: "unspecified".into(),
            note: None,
        }
    }

    #[must_use]
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    #[must_use]
    pub fn over_window(mut self, window_ms: u64) -> Self {
        self.window_ms = Some(window_ms);
        self
    }

    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

/// A diagnosable condition backed by evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    /// Stable identifier, e.g. `cpu.sustained_high`. Used for dedupe, sorting and
    /// stable React keys — never for control flow in the UI.
    pub rule_id: String,
    pub severity: Severity,
    pub confidence: Confidence,
    /// Short headline: what is wrong.
    pub title: String,
    /// What was observed and why it matters, in one or two sentences.
    pub summary: String,
    pub evidence: Vec<Evidence>,
    /// What this finding does **not** prove. Kept next to the evidence so the
    /// UI cannot show a verdict without its scope.
    pub limitations: Vec<String>,
    /// Read-only advice. Phase 1 performs no remediation whatsoever.
    pub recommendation: String,
    /// True when the condition is a direct measurement rather than a trend.
    pub direct_measurement: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    /// Not enough samples yet to evaluate the sustained rules honestly.
    WarmingUp,
    Healthy,
    Attention,
    Degraded,
}

/// Result of one evaluation pass. Fully derived from the samples passed in, so
/// evaluating twice on the same history produces byte-identical JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticReport {
    pub generated_at_ms: u64,
    /// Samples in the newest contiguous run, not every row still in memory.
    pub samples_analyzed: usize,
    /// Elapsed time covered by that contiguous run. A gap resets it.
    pub evidence_span_ms: u64,
    pub rules_evaluated: usize,
    pub health_score: u8,
    pub status: HealthStatus,
    pub findings: Vec<Finding>,
}

/// Process findings are deliberately separate from the OS-wide health score: a
/// process using resources is a lead to investigate, not a machine-health
/// verdict. The report still carries evidence, confidence and limitations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessReport {
    pub generated_at_ms: u64,
    pub samples_analyzed: usize,
    pub evidence_span_ms: u64,
    pub rules_evaluated: usize,
    pub status: HealthStatus,
    pub inaccessible_processes: usize,
    pub findings: Vec<Finding>,
}

impl ProcessReport {
    pub fn warming_up(generated_at_ms: u64) -> Self {
        Self {
            generated_at_ms,
            samples_analyzed: 0,
            evidence_span_ms: 0,
            rules_evaluated: 0,
            status: HealthStatus::WarmingUp,
            inaccessible_processes: 0,
            findings: Vec::new(),
        }
    }
}

impl DiagnosticReport {
    /// The state before the first sample arrives.
    pub fn warming_up() -> Self {
        Self {
            generated_at_ms: 0,
            samples_analyzed: 0,
            evidence_span_ms: 0,
            rules_evaluated: 0,
            health_score: 100,
            status: HealthStatus::WarmingUp,
            findings: Vec::new(),
        }
    }

    /// Builds a report, deriving score and status from the findings alone.
    pub fn from_findings(
        generated_at_ms: u64,
        samples_analyzed: usize,
        evidence_span_ms: u64,
        rules_evaluated: usize,
        findings: Vec<Finding>,
    ) -> Self {
        let penalty: u32 = findings.iter().map(|f| f.severity.penalty()).sum();
        let health_score = 100u32.saturating_sub(penalty.min(100)) as u8;

        let worst = findings.iter().map(|f| f.severity).max();
        let status = match worst {
            Some(Severity::Critical) => HealthStatus::Degraded,
            Some(Severity::Warning) | Some(Severity::Info) => HealthStatus::Attention,
            None if samples_analyzed < MIN_SAMPLES_FOR_VERDICT
                || evidence_span_ms < MIN_EVIDENCE_SPAN_MS =>
            {
                HealthStatus::WarmingUp
            }
            None => HealthStatus::Healthy,
        };

        Self {
            generated_at_ms,
            samples_analyzed,
            evidence_span_ms,
            rules_evaluated,
            health_score,
            status,
            findings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(severity: Severity) -> Finding {
        Finding {
            rule_id: "test.rule".into(),
            severity,
            confidence: Confidence::High,
            title: "t".into(),
            summary: "s".into(),
            evidence: Vec::new(),
            limitations: Vec::new(),
            recommendation: "r".into(),
            direct_measurement: false,
        }
    }

    #[test]
    fn clean_history_is_healthy_but_short_history_is_warming_up() {
        let short = DiagnosticReport::from_findings(
            0,
            MIN_SAMPLES_FOR_VERDICT - 1,
            MIN_EVIDENCE_SPAN_MS,
            3,
            vec![],
        );
        assert_eq!(short.status, HealthStatus::WarmingUp);
        assert_eq!(short.health_score, 100);

        let too_short = DiagnosticReport::from_findings(0, 10, 9_000, 3, vec![]);
        assert_eq!(too_short.status, HealthStatus::WarmingUp);

        let settled = DiagnosticReport::from_findings(
            0,
            MIN_SAMPLES_FOR_VERDICT,
            MIN_EVIDENCE_SPAN_MS,
            3,
            vec![],
        );
        assert_eq!(settled.status, HealthStatus::Healthy);
    }

    #[test]
    fn score_is_bounded_and_ordered() {
        let warn = DiagnosticReport::from_findings(
            0,
            10,
            MIN_EVIDENCE_SPAN_MS,
            3,
            vec![finding(Severity::Warning)],
        );
        let crit = DiagnosticReport::from_findings(
            0,
            10,
            MIN_EVIDENCE_SPAN_MS,
            3,
            vec![finding(Severity::Critical)],
        );
        assert_eq!(warn.health_score, 90);
        assert_eq!(crit.health_score, 75);
        assert_eq!(warn.status, HealthStatus::Attention);
        assert_eq!(crit.status, HealthStatus::Degraded);

        // Floor is 0 no matter how many findings pile up.
        let many = DiagnosticReport::from_findings(
            0,
            10,
            MIN_EVIDENCE_SPAN_MS,
            3,
            (0..10).map(|_| finding(Severity::Critical)).collect(),
        );
        assert_eq!(many.health_score, 0);
    }

    #[test]
    fn info_findings_do_not_lower_the_score() {
        let report = DiagnosticReport::from_findings(
            0,
            10,
            MIN_EVIDENCE_SPAN_MS,
            3,
            vec![finding(Severity::Info)],
        );
        assert_eq!(report.health_score, 100);
        assert_eq!(report.status, HealthStatus::Attention);
    }
}
