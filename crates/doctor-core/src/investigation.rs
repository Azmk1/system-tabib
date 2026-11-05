//! User-controlled slowdown investigation sessions.
//!
//! A session records two bounded windows around a user-marked moment and
//! compares them. The type layer is deliberately independent of the samplers:
//! the shell feeds it observations that the existing system and process
//! collectors already produced, and this module only classifies the change.
//!
//! A comparison is evidence of coincidence, never proof of causation. Every
//! finding names the observation window, the process identities it used and the
//! limits that remain.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::diagnosis::{Confidence, Severity};
use crate::processes::{ProcessEntry, ProcessKey};

/// Marking a slowdown earlier than this would leave too little baseline.
pub const MIN_BASELINE_MS: u64 = 20_000;
/// A session that is not marked by this point expires instead of recording
/// indefinitely.
pub const MAX_BASELINE_MS: u64 = 120_000;
/// Ending a slowdown earlier than this cannot distinguish a change from noise.
pub const MIN_SLOWDOWN_MS: u64 = 20_000;
/// The slowdown window is bounded. A user can start a new session afterwards.
pub const MAX_SLOWDOWN_MS: u64 = 300_000;
/// Hard bound on retained observations in one live session (about ten minutes
/// at the five-second process cadence).
pub const MAX_SESSION_SAMPLES: usize = 512;
/// Maximum process rows retained from one collection. The rows are a union of
/// the top resource consumers; full collection totals remain separate.
pub const MAX_SESSION_PROCESSES: usize = 24;
/// Bounded history retained for the dashboard and on disk.
pub const MAX_SAVED_SESSIONS: usize = 12;
/// Saved summaries are small; this is a metadata retention policy, not raw
/// telemetry.
pub const SESSION_RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
/// A gap longer than three process intervals breaks the comparison window.
pub const SESSION_GAP_MS: u64 = 15_000;
/// A process needs at least this many observations in a window before a
/// sustained/transient classification is allowed.
const MIN_PROCESS_POINTS: usize = 3;
/// Growing private commit is only a candidate above this floor.
const GROWTH_PRIVATE_FLOOR: i64 = 32 * 1024 * 1024;
const GROWTH_WORKING_FLOOR: i64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    RecordingBaseline,
    RecordingSlowdown,
    Insufficient,
    Completed,
    Interrupted,
    Expired,
}

impl SessionState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::RecordingBaseline | Self::RecordingSlowdown)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLimits {
    pub min_baseline_ms: u64,
    pub max_baseline_ms: u64,
    pub min_slowdown_ms: u64,
    pub max_slowdown_ms: u64,
    pub max_samples: usize,
    pub max_processes_per_sample: usize,
    pub max_saved_sessions: usize,
    pub retention_ms: u64,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            min_baseline_ms: MIN_BASELINE_MS,
            max_baseline_ms: MAX_BASELINE_MS,
            min_slowdown_ms: MIN_SLOWDOWN_MS,
            max_slowdown_ms: MAX_SLOWDOWN_MS,
            max_samples: MAX_SESSION_SAMPLES,
            max_processes_per_sample: MAX_SESSION_PROCESSES,
            max_saved_sessions: MAX_SAVED_SESSIONS,
            retention_ms: SESSION_RETENTION_MS,
        }
    }
}

/// One process row retained for a session. PID plus creation time is the
/// identity; a reused PID is a different process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionProcess {
    pub pid: u32,
    pub started_at_ms: u64,
    pub name: String,
    pub cpu_one_core_pct: Option<f32>,
    pub cpu_total_pct: Option<f32>,
    pub private_committed_bytes: Option<u64>,
    pub working_set_bytes: Option<u64>,
}

impl SessionProcess {
    pub fn key(&self) -> ProcessKey {
        ProcessKey {
            pid: self.pid,
            started_at_ms: self.started_at_ms,
        }
    }
}

/// A combined observation. System values come from the latest 1 s sample; the
/// process rows and the commit/physical totals come from the 5 s pass. Missing
/// values stay `None` rather than becoming zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSample {
    pub captured_at_ms: u64,
    pub logical_cores: u32,
    pub cpu_total_pct: Option<f32>,
    pub physical_total_bytes: Option<u64>,
    pub physical_used_pct: Option<f32>,
    pub available_bytes: Option<u64>,
    pub commit_used_bytes: Option<u64>,
    pub commit_limit_bytes: Option<u64>,
    pub process_private_committed_sum_bytes: Option<u64>,
    pub process_working_set_sum_bytes: Option<u64>,
    pub process_count: usize,
    pub denied_count: usize,
    pub gap_before_ms: u64,
    pub processes: Vec<SessionProcess>,
}

/// Union of the top CPU, private-commit and working-set consumers. Keeping the
/// union means a process that grows into the top rows during the slowdown is
/// still visible, while a 500-row collection cannot grow the session without
/// bound.
pub fn select_session_processes(processes: &[ProcessEntry], limit: usize) -> Vec<SessionProcess> {
    let limit = limit.clamp(1, MAX_SESSION_PROCESSES);
    let mut selected: Vec<&ProcessEntry> = Vec::with_capacity(limit * 3);
    let mut keys = HashSet::new();

    let mut by_cpu: Vec<&ProcessEntry> = processes.iter().collect();
    by_cpu.sort_by(|a, b| {
        cmp_option_desc(a.cpu_one_core_pct, b.cpu_one_core_pct)
            .then_with(|| b.private_committed_bytes.cmp(&a.private_committed_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for process in by_cpu.into_iter().take(limit) {
        if keys.insert(process.key()) {
            selected.push(process);
        }
    }

    let mut by_private: Vec<&ProcessEntry> = processes.iter().collect();
    by_private.sort_by(|a, b| {
        cmp_option_desc(a.private_committed_bytes, b.private_committed_bytes)
            .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for process in by_private.into_iter().take(limit) {
        if keys.insert(process.key()) {
            selected.push(process);
        }
    }

    let mut by_working: Vec<&ProcessEntry> = processes.iter().collect();
    by_working.sort_by(|a, b| {
        cmp_option_desc(a.working_set_bytes, b.working_set_bytes)
            .then_with(|| b.private_committed_bytes.cmp(&a.private_committed_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for process in by_working.into_iter().take(limit) {
        if keys.insert(process.key()) {
            selected.push(process);
        }
    }

    selected
        .into_iter()
        .map(|process| SessionProcess {
            pid: process.pid,
            started_at_ms: process.started_at_ms,
            name: process.name.clone(),
            cpu_one_core_pct: process.cpu_one_core_pct,
            cpu_total_pct: process.cpu_total_pct,
            private_committed_bytes: process.private_committed_bytes,
            working_set_bytes: process.working_set_bytes,
        })
        .collect()
}

fn cmp_option_desc<T: PartialOrd>(a: Option<T>, b: Option<T>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(a), Some(b)) => b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWindow {
    pub started_at_ms: u64,
    pub ended_at_ms: u64,
    pub duration_ms: u64,
    pub samples: usize,
    pub process_samples: usize,
    pub gaps: usize,
    pub max_gap_ms: u64,
    pub contiguous: bool,
    pub cpu_avg_pct: Option<f64>,
    pub cpu_peak_pct: Option<f64>,
    pub used_avg_pct: Option<f64>,
    pub used_peak_pct: Option<f64>,
    pub available_avg_bytes: Option<u64>,
    pub available_min_bytes: Option<u64>,
    pub commit_avg_bytes: Option<u64>,
    pub commit_peak_bytes: Option<u64>,
    pub commit_avg_pct: Option<f64>,
    pub private_avg_bytes: Option<u64>,
    pub working_avg_bytes: Option<u64>,
    pub process_count_avg: f64,
    pub denied_avg: f64,
}

impl SessionWindow {
    fn empty(started_at_ms: u64, ended_at_ms: u64) -> Self {
        Self {
            started_at_ms,
            ended_at_ms,
            duration_ms: ended_at_ms.saturating_sub(started_at_ms),
            samples: 0,
            process_samples: 0,
            gaps: 0,
            max_gap_ms: 0,
            contiguous: false,
            cpu_avg_pct: None,
            cpu_peak_pct: None,
            used_avg_pct: None,
            used_peak_pct: None,
            available_avg_bytes: None,
            available_min_bytes: None,
            commit_avg_bytes: None,
            commit_peak_bytes: None,
            commit_avg_pct: None,
            private_avg_bytes: None,
            working_avg_bytes: None,
            process_count_avg: 0.0,
            denied_avg: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessIdentity {
    pub pid: u32,
    pub started_at_ms: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessDelta {
    pub pid: u32,
    pub started_at_ms: u64,
    pub name: String,
    pub baseline_cpu_avg_one_core_pct: Option<f64>,
    pub slowdown_cpu_avg_one_core_pct: Option<f64>,
    pub cpu_change_one_core_pct: Option<f64>,
    pub baseline_private_committed_bytes: Option<u64>,
    pub slowdown_private_committed_bytes: Option<u64>,
    pub private_change_bytes: Option<i64>,
    pub baseline_working_set_bytes: Option<u64>,
    pub slowdown_working_set_bytes: Option<u64>,
    pub working_change_bytes: Option<i64>,
    pub baseline_observations: usize,
    pub slowdown_observations: usize,
    pub appeared: bool,
    pub disappeared: bool,
    pub sustained_cpu: bool,
    pub transient_cpu: bool,
    pub sustained_private_growth: bool,
    pub sustained_working_growth: bool,
}

impl ProcessDelta {
    pub fn identity(&self) -> ProcessIdentity {
        ProcessIdentity {
            pid: self.pid,
            started_at_ms: self.started_at_ms,
            name: self.name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionComparison {
    pub available_change_bytes: Option<i64>,
    pub used_change_pct_points: Option<f64>,
    pub commit_change_bytes: Option<i64>,
    pub commit_change_pct_points: Option<f64>,
    pub cpu_change_pct_points: Option<f64>,
    pub cpu_change_core_points: Option<f64>,
    pub private_sum_change_bytes: Option<i64>,
    pub working_sum_change_bytes: Option<i64>,
    pub process_deltas: Vec<ProcessDelta>,
    pub appeared_processes: usize,
    pub disappeared_processes: usize,
    pub churn_processes: usize,
    pub sustained_cpu_processes: usize,
    pub transient_cpu_processes: usize,
    pub unattributed_cpu: bool,
    pub evidence_sufficient: bool,
}

impl SessionComparison {
    fn empty() -> Self {
        Self {
            available_change_bytes: None,
            used_change_pct_points: None,
            commit_change_bytes: None,
            commit_change_pct_points: None,
            cpu_change_pct_points: None,
            cpu_change_core_points: None,
            private_sum_change_bytes: None,
            working_sum_change_bytes: None,
            process_deltas: Vec::new(),
            appeared_processes: 0,
            disappeared_processes: 0,
            churn_processes: 0,
            sustained_cpu_processes: 0,
            transient_cpu_processes: 0,
            unattributed_cpu: false,
            evidence_sufficient: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMetric {
    pub metric: String,
    pub unit: String,
    pub baseline: Option<f64>,
    pub slowdown: Option<f64>,
    pub change: Option<f64>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWindowRef {
    pub started_at_ms: u64,
    pub ended_at_ms: u64,
    pub samples: usize,
    pub process_samples: usize,
    pub contiguous: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFinding {
    pub rule_id: String,
    pub severity: Severity,
    pub confidence: Confidence,
    pub title: String,
    pub summary: String,
    pub baseline: SessionWindowRef,
    pub slowdown: SessionWindowRef,
    pub metrics: Vec<SessionMetric>,
    pub processes: Vec<ProcessIdentity>,
    pub limitations: Vec<String>,
    pub next_step: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationSession {
    pub schema_version: u32,
    pub id: String,
    pub started_at_ms: u64,
    pub marked_at_ms: Option<u64>,
    pub ended_at_ms: Option<u64>,
    pub updated_at_ms: u64,
    pub state: SessionState,
    pub state_reason: String,
    pub baseline: SessionWindow,
    pub slowdown: SessionWindow,
    pub comparison: SessionComparison,
    pub findings: Vec<SessionFinding>,
    pub limitations: Vec<String>,
}

impl InvestigationSession {
    pub fn unmarked(id: String, started_at_ms: u64) -> Self {
        Self {
            schema_version: 1,
            id,
            started_at_ms,
            marked_at_ms: None,
            ended_at_ms: None,
            updated_at_ms: started_at_ms,
            state: SessionState::RecordingBaseline,
            state_reason: "recording the baseline window".into(),
            baseline: SessionWindow::empty(started_at_ms, started_at_ms),
            slowdown: SessionWindow::empty(started_at_ms, started_at_ms),
            comparison: SessionComparison::empty(),
            findings: Vec::new(),
            limitations: base_limitations(),
        }
    }

    pub fn duration_ms(&self) -> u64 {
        self.ended_at_ms
            .unwrap_or(self.updated_at_ms)
            .saturating_sub(self.started_at_ms)
    }

    pub fn summary(&self) -> SessionSummary {
        let top = self.comparison.process_deltas.first();
        SessionSummary {
            id: self.id.clone(),
            started_at_ms: self.started_at_ms,
            ended_at_ms: self.ended_at_ms,
            duration_ms: self.duration_ms(),
            state: self.state,
            baseline_samples: self.baseline.samples,
            slowdown_samples: self.slowdown.samples,
            available_change_bytes: self.comparison.available_change_bytes,
            cpu_change_pct_points: self.comparison.cpu_change_pct_points,
            top_change_name: top.map(|delta| delta.name.clone()),
            finding_count: self.findings.len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub duration_ms: u64,
    pub state: SessionState,
    pub baseline_samples: usize,
    pub slowdown_samples: usize,
    pub available_change_bytes: Option<i64>,
    pub cpu_change_pct_points: Option<f64>,
    pub top_change_name: Option<String>,
    pub finding_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationProgress {
    pub id: String,
    pub started_at_ms: u64,
    pub marked_at_ms: Option<u64>,
    pub state: SessionState,
    pub elapsed_ms: u64,
    pub baseline_elapsed_ms: u64,
    pub baseline_ready: bool,
    pub baseline_samples: usize,
    pub slowdown_elapsed_ms: u64,
    pub slowdown_ready: bool,
    pub slowdown_samples: usize,
    pub total_samples: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationDashboard {
    pub active: Option<InvestigationProgress>,
    pub latest: Option<InvestigationSession>,
    pub recent: Vec<SessionSummary>,
    pub limits: SessionLimits,
    pub message: Option<String>,
}

impl InvestigationDashboard {
    pub fn idle(message: Option<String>) -> Self {
        Self {
            active: None,
            latest: None,
            recent: Vec::new(),
            limits: SessionLimits::default(),
            message,
        }
    }
}

/// Build the deterministic comparison. The caller supplies a sorted-or-not
/// vector of bounded observations; timestamps, not vector order, define the
/// windows.
pub fn complete_session(
    id: String,
    started_at_ms: u64,
    marked_at_ms: u64,
    ended_at_ms: u64,
    samples: &[SessionSample],
) -> InvestigationSession {
    let mut observations: Vec<&SessionSample> = samples
        .iter()
        .filter(|sample| {
            sample.captured_at_ms >= started_at_ms && sample.captured_at_ms <= ended_at_ms
        })
        .collect();
    observations.sort_by_key(|sample| sample.captured_at_ms);
    observations.dedup_by_key(|sample| sample.captured_at_ms);
    if observations.len() > MAX_SESSION_SAMPLES {
        observations.drain(0..observations.len() - MAX_SESSION_SAMPLES);
    }

    let baseline_samples: Vec<&SessionSample> = observations
        .iter()
        .copied()
        .filter(|sample| sample.captured_at_ms < marked_at_ms)
        .collect();
    let slowdown_samples: Vec<&SessionSample> = observations
        .iter()
        .copied()
        .filter(|sample| sample.captured_at_ms >= marked_at_ms)
        .collect();
    let baseline = summarize_window(started_at_ms, marked_at_ms, &baseline_samples);
    let slowdown = summarize_window(marked_at_ms, ended_at_ms, &slowdown_samples);
    let comparison = compare_windows(&baseline_samples, &slowdown_samples);

    let sufficient = baseline.samples >= MIN_PROCESS_POINTS
        && slowdown.samples >= MIN_PROCESS_POINTS
        && baseline.process_samples >= 2
        && slowdown.process_samples >= 2;
    let mut findings = Vec::new();
    let mut limitations = base_limitations();
    if !sufficient {
        limitations.push(format!(
            "Need at least {MIN_PROCESS_POINTS} combined samples and 2 process passes per window; observed {} baseline and {} slowdown samples.",
            baseline.samples, slowdown.samples
        ));
        findings.push(insufficient_finding(&baseline, &slowdown));
    } else {
        push_memory_findings(&baseline, &slowdown, &mut findings);
        push_growth_findings(&baseline, &slowdown, &comparison, &mut findings);
        push_cpu_finding(&baseline, &slowdown, &comparison, &mut findings);
        push_churn_finding(&baseline, &slowdown, &comparison, &mut findings);
    }
    if baseline.gaps > 0 || slowdown.gaps > 0 {
        limitations.push(format!(
            "The windows contain {} baseline and {} slowdown timestamp gap(s); rules do not join across a gap.",
            baseline.gaps, slowdown.gaps
        ));
    }
    if comparison.process_deltas.is_empty() {
        limitations.push(
            "No process row was readable in both windows; process attribution is unavailable."
                .into(),
        );
    } else {
        limitations.push(format!(
            "Process deltas cover the union of {} top CPU/private/working-set rows per sample, not every process.",
            MAX_SESSION_PROCESSES
        ));
    }
    limitations.push(
        "A change during the marked window is a correlation; System Doctor did not observe a causal launch or request."
            .into(),
    );
    if findings.is_empty() {
        findings.push(no_change_finding(&baseline, &slowdown));
    }

    let state = if sufficient {
        SessionState::Completed
    } else {
        SessionState::Insufficient
    };
    InvestigationSession {
        schema_version: 1,
        id,
        started_at_ms,
        marked_at_ms: Some(marked_at_ms),
        ended_at_ms: Some(ended_at_ms),
        updated_at_ms: ended_at_ms,
        state,
        state_reason: if sufficient {
            "baseline and slowdown windows compared".into()
        } else {
            "the session ended with too little usable evidence".into()
        },
        baseline,
        slowdown,
        comparison: comparison.clone(),
        findings,
        limitations,
    }
}

/// End an active session that cannot be compared: cancelled, expired, or
/// interrupted by an application restart. Retains the start/mark identity and
/// states explicitly that no before/after conclusion is available.
pub fn close_without_comparison(
    session: &InvestigationSession,
    state: SessionState,
    ended_at_ms: u64,
    reason: impl Into<String>,
    samples: &[SessionSample],
) -> InvestigationSession {
    let mut closed = session.clone();
    closed.state = state;
    closed.state_reason = reason.into();
    closed.ended_at_ms = Some(ended_at_ms);
    closed.updated_at_ms = ended_at_ms;
    let mark = closed.marked_at_ms.unwrap_or(ended_at_ms);
    let baseline_end = mark.min(ended_at_ms);
    let baseline: Vec<&SessionSample> = samples
        .iter()
        .filter(|sample| {
            sample.captured_at_ms >= closed.started_at_ms && sample.captured_at_ms < baseline_end
        })
        .collect();
    let slowdown: Vec<&SessionSample> = samples
        .iter()
        .filter(|sample| sample.captured_at_ms >= mark && sample.captured_at_ms <= ended_at_ms)
        .collect();
    closed.baseline = summarize_window(closed.started_at_ms, baseline_end, &baseline);
    closed.slowdown = summarize_window(mark, ended_at_ms, &slowdown);
    closed.findings = vec![SessionFinding {
        rule_id: "session.incomplete".into(),
        severity: Severity::Info,
        confidence: Confidence::Low,
        title: "Investigation ended before a comparison was made".into(),
        summary: format!(
            "The session is preserved as {}; no before/after conclusion is reported.",
            state_label(closed.state)
        ),
        baseline: window_ref(&closed.baseline),
        slowdown: window_ref(&closed.slowdown),
        metrics: Vec::new(),
        processes: Vec::new(),
        limitations: vec![
            "An interrupted or expired session is not evidence about performance.".into(),
            "Partial observations are shown only to explain why the session is incomplete.".into(),
        ],
        next_step: "Start a new investigation and mark the slowdown once the baseline is ready."
            .into(),
    }];
    closed.limitations = base_limitations();
    closed.limitations.push(reason_text(closed.state));
    closed
}

pub fn progress_for(
    session: &InvestigationSession,
    samples: &[SessionSample],
    now_ms: u64,
) -> InvestigationProgress {
    let marked = session.marked_at_ms;
    let baseline_end = marked.unwrap_or(now_ms);
    let baseline_samples = samples
        .iter()
        .filter(|sample| {
            sample.captured_at_ms >= session.started_at_ms && sample.captured_at_ms < baseline_end
        })
        .count();
    let slowdown_samples = marked.map_or(0, |mark| {
        samples
            .iter()
            .filter(|sample| sample.captured_at_ms >= mark && sample.captured_at_ms <= now_ms)
            .count()
    });
    let baseline_elapsed = baseline_end.saturating_sub(session.started_at_ms);
    let slowdown_elapsed = marked.map_or(0, |mark| now_ms.saturating_sub(mark));
    InvestigationProgress {
        id: session.id.clone(),
        started_at_ms: session.started_at_ms,
        marked_at_ms: marked,
        state: session.state,
        elapsed_ms: now_ms.saturating_sub(session.started_at_ms),
        baseline_elapsed_ms: baseline_elapsed,
        baseline_ready: baseline_elapsed >= MIN_BASELINE_MS && baseline_samples >= 2,
        baseline_samples,
        slowdown_elapsed_ms: slowdown_elapsed,
        slowdown_ready: slowdown_elapsed >= MIN_SLOWDOWN_MS && slowdown_samples >= 2,
        slowdown_samples,
        total_samples: samples.len(),
    }
}

fn summarize_window(
    started_at_ms: u64,
    ended_at_ms: u64,
    samples: &[&SessionSample],
) -> SessionWindow {
    let mut window = SessionWindow::empty(started_at_ms, ended_at_ms);
    if samples.is_empty() {
        return window;
    }
    window.samples = samples.len();
    window.process_samples = samples
        .iter()
        .filter(|sample| !sample.processes.is_empty())
        .count();
    let mut cpu = Vec::new();
    let mut used = Vec::new();
    let mut available = Vec::new();
    let mut commit = Vec::new();
    let mut commit_pct = Vec::new();
    let mut private = Vec::new();
    let mut working = Vec::new();
    let mut counts = Vec::new();
    let mut denied = Vec::new();
    let mut previous: Option<u64> = None;
    for sample in samples {
        if let Some(last) = previous {
            let gap = sample.captured_at_ms.saturating_sub(last);
            window.max_gap_ms = window.max_gap_ms.max(gap);
            if gap > SESSION_GAP_MS || sample.gap_before_ms > SESSION_GAP_MS {
                window.gaps += 1;
            }
        }
        previous = Some(sample.captured_at_ms);
        if let Some(value) = sample.cpu_total_pct {
            cpu.push(value as f64);
        }
        if let Some(value) = sample.physical_used_pct {
            used.push(value as f64);
        }
        if let Some(value) = sample.available_bytes {
            available.push(value);
        }
        if let Some(value) = sample.commit_used_bytes {
            commit.push(value);
            if let Some(limit) = sample.commit_limit_bytes.filter(|limit| *limit > 0) {
                commit_pct.push(value as f64 / limit as f64 * 100.0);
            }
        }
        if let Some(value) = sample.process_private_committed_sum_bytes {
            private.push(value);
        }
        if let Some(value) = sample.process_working_set_sum_bytes {
            working.push(value);
        }
        counts.push(sample.process_count as f64);
        denied.push(sample.denied_count as f64);
    }
    window.contiguous = window.gaps == 0 && window.max_gap_ms <= SESSION_GAP_MS;
    window.cpu_avg_pct = average(&cpu);
    window.cpu_peak_pct = maximum(&cpu);
    window.used_avg_pct = average(&used);
    window.used_peak_pct = maximum(&used);
    window.available_avg_bytes = average_u64(&available);
    window.available_min_bytes = available.iter().min().copied();
    window.commit_avg_bytes = average_u64(&commit);
    window.commit_peak_bytes = commit.iter().max().copied();
    window.commit_avg_pct = average(&commit_pct);
    window.private_avg_bytes = average_u64(&private);
    window.working_avg_bytes = average_u64(&working);
    window.process_count_avg = average(&counts).unwrap_or(0.0);
    window.denied_avg = average(&denied).unwrap_or(0.0);
    window
}

fn average(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        None
    } else {
        Some(values.iter().sum::<f64>() / values.len() as f64)
    }
}

fn maximum(values: &[f64]) -> Option<f64> {
    values.iter().copied().reduce(f64::max)
}

fn average_u64(values: &[u64]) -> Option<u64> {
    if values.is_empty() {
        None
    } else {
        Some(values.iter().sum::<u64>() / values.len() as u64)
    }
}

#[derive(Default)]
struct ProcessAggregate {
    name: String,
    cpu: Vec<f64>,
    private: Vec<f64>,
    working: Vec<f64>,
    observations: usize,
}

fn aggregate_processes(samples: &[&SessionSample]) -> HashMap<ProcessKey, ProcessAggregate> {
    let mut aggregates: HashMap<ProcessKey, ProcessAggregate> = HashMap::new();
    for sample in samples {
        for process in &sample.processes {
            let entry = aggregates.entry(process.key()).or_default();
            entry.name = process.name.clone();
            entry.observations += 1;
            if let Some(value) = process.cpu_one_core_pct {
                entry.cpu.push(value as f64);
            }
            if let Some(value) = process.private_committed_bytes {
                entry.private.push(value as f64);
            }
            if let Some(value) = process.working_set_bytes {
                entry.working.push(value as f64);
            }
        }
    }
    aggregates
}

fn compare_windows(baseline: &[&SessionSample], slowdown: &[&SessionSample]) -> SessionComparison {
    let baseline_aggregates = aggregate_processes(baseline);
    let slowdown_aggregates = aggregate_processes(slowdown);
    let mut keys: Vec<ProcessKey> = baseline_aggregates
        .keys()
        .chain(slowdown_aggregates.keys())
        .copied()
        .collect();
    keys.sort_by_key(|key| (key.pid, key.started_at_ms));
    keys.dedup();

    let mut all_deltas = Vec::new();
    let mut appeared = 0;
    let mut disappeared = 0;
    for key in &keys {
        let before = baseline_aggregates.get(key);
        let after = slowdown_aggregates.get(key);
        let before_cpu = before.and_then(|value| average(&value.cpu));
        let after_cpu = after.and_then(|value| average(&value.cpu));
        let before_private = before.and_then(|value| value.private.last().copied());
        let after_private = after.and_then(|value| value.private.last().copied());
        let before_working = before.and_then(|value| value.working.last().copied());
        let after_working = after.and_then(|value| value.working.last().copied());
        let cpu_change = match (before_cpu, after_cpu) {
            (Some(before), Some(after)) => Some(after - before),
            (None, Some(after)) => Some(after),
            _ => None,
        };
        // An appeared process has no baseline value, so its observed value is
        // the increase from absence for ranking purposes. The baseline field
        // stays None so the UI does not pretend it was measured as zero.
        let private_change = match (before_private, after_private) {
            (Some(before), Some(after)) => Some(after.round() as i64 - before.round() as i64),
            (None, Some(after)) => Some(after.round() as i64),
            _ => None,
        };
        let working_change = match (before_working, after_working) {
            (Some(before), Some(after)) => Some(after.round() as i64 - before.round() as i64),
            (None, Some(after)) => Some(after.round() as i64),
            _ => None,
        };
        let (sustained, transient) = after.map_or((false, false), cpu_profile);
        let private_growth = after.is_some_and(|value| sustained_growth(&value.private));
        let working_growth = after.is_some_and(|value| sustained_growth(&value.working));
        if before.is_some_and(|value| value.observations > 0)
            && after.is_some_and(|value| value.observations > 0)
        {
        } else if after.is_some_and(|value| value.observations > 0) {
            appeared += 1;
        } else if before.is_some_and(|value| value.observations > 0) {
            disappeared += 1;
        }
        let name = after
            .or(before)
            .map(|value| value.name.clone())
            .unwrap_or_else(|| "unknown".into());
        all_deltas.push(ProcessDelta {
            pid: key.pid,
            started_at_ms: key.started_at_ms,
            name,
            baseline_cpu_avg_one_core_pct: before_cpu,
            slowdown_cpu_avg_one_core_pct: after_cpu,
            cpu_change_one_core_pct: cpu_change,
            baseline_private_committed_bytes: before_private.map(|value| value as u64),
            slowdown_private_committed_bytes: after_private.map(|value| value as u64),
            private_change_bytes: private_change,
            baseline_working_set_bytes: before_working.map(|value| value as u64),
            slowdown_working_set_bytes: after_working.map(|value| value as u64),
            working_change_bytes: working_change,
            baseline_observations: before.map_or(0, |value| value.observations),
            slowdown_observations: after.map_or(0, |value| value.observations),
            appeared: before.is_none() && after.is_some(),
            disappeared: before.is_some() && after.is_none(),
            sustained_cpu: sustained,
            transient_cpu: transient,
            sustained_private_growth: private_growth,
            sustained_working_growth: working_growth,
        });
    }

    let sustained_count = all_deltas
        .iter()
        .filter(|delta| delta.sustained_cpu)
        .count();
    let transient_count = all_deltas
        .iter()
        .filter(|delta| delta.transient_cpu)
        .count();
    let comparison = SessionComparison {
        available_change_bytes: change_u64(
            average_u64(
                &baseline
                    .iter()
                    .filter_map(|s| s.available_bytes)
                    .collect::<Vec<_>>(),
            ),
            average_u64(
                &slowdown
                    .iter()
                    .filter_map(|s| s.available_bytes)
                    .collect::<Vec<_>>(),
            ),
        ),
        used_change_pct_points: change_f64(
            average(
                &baseline
                    .iter()
                    .filter_map(|s| s.physical_used_pct.map(f64::from))
                    .collect::<Vec<_>>(),
            ),
            average(
                &slowdown
                    .iter()
                    .filter_map(|s| s.physical_used_pct.map(f64::from))
                    .collect::<Vec<_>>(),
            ),
        ),
        commit_change_bytes: change_u64(
            average_u64(
                &baseline
                    .iter()
                    .filter_map(|s| s.commit_used_bytes)
                    .collect::<Vec<_>>(),
            ),
            average_u64(
                &slowdown
                    .iter()
                    .filter_map(|s| s.commit_used_bytes)
                    .collect::<Vec<_>>(),
            ),
        ),
        commit_change_pct_points: change_f64(
            average(
                &baseline
                    .iter()
                    .filter_map(|sample| commit_pct(sample))
                    .collect::<Vec<_>>(),
            ),
            average(
                &slowdown
                    .iter()
                    .filter_map(|sample| commit_pct(sample))
                    .collect::<Vec<_>>(),
            ),
        ),
        cpu_change_pct_points: change_f64(
            average(
                &baseline
                    .iter()
                    .filter_map(|s| s.cpu_total_pct.map(f64::from))
                    .collect::<Vec<_>>(),
            ),
            average(
                &slowdown
                    .iter()
                    .filter_map(|s| s.cpu_total_pct.map(f64::from))
                    .collect::<Vec<_>>(),
            ),
        ),
        cpu_change_core_points: None,
        private_sum_change_bytes: change_u64(
            average_u64(
                &baseline
                    .iter()
                    .filter_map(|s| s.process_private_committed_sum_bytes)
                    .collect::<Vec<_>>(),
            ),
            average_u64(
                &slowdown
                    .iter()
                    .filter_map(|s| s.process_private_committed_sum_bytes)
                    .collect::<Vec<_>>(),
            ),
        ),
        working_sum_change_bytes: change_u64(
            average_u64(
                &baseline
                    .iter()
                    .filter_map(|s| s.process_working_set_sum_bytes)
                    .collect::<Vec<_>>(),
            ),
            average_u64(
                &slowdown
                    .iter()
                    .filter_map(|s| s.process_working_set_sum_bytes)
                    .collect::<Vec<_>>(),
            ),
        ),
        process_deltas: rank_deltas(all_deltas),
        appeared_processes: appeared,
        disappeared_processes: disappeared,
        churn_processes: appeared + disappeared,
        sustained_cpu_processes: sustained_count,
        transient_cpu_processes: transient_count,
        unattributed_cpu: false,
        evidence_sufficient: !baseline.is_empty() && !slowdown.is_empty(),
    };
    let mut comparison = comparison;
    let cores = slowdown
        .last()
        .map_or(1, |sample| sample.logical_cores.max(1));
    comparison.cpu_change_core_points = comparison
        .cpu_change_pct_points
        .map(|points| points / 100.0 * f64::from(cores));
    let total_core_points = comparison.cpu_change_core_points.unwrap_or(0.0).max(0.0);
    let attributable = comparison
        .process_deltas
        .iter()
        .filter_map(|delta| delta.cpu_change_one_core_pct)
        .fold(0.0, f64::max)
        .max(0.0);
    comparison.unattributed_cpu =
        total_core_points >= 1.0 && attributable < total_core_points * 0.5;
    comparison
}

fn commit_pct(sample: &SessionSample) -> Option<f64> {
    let used = sample.commit_used_bytes?;
    let limit = sample.commit_limit_bytes.filter(|limit| *limit > 0)?;
    Some(used as f64 / limit as f64 * 100.0)
}

fn change_u64(before: Option<u64>, after: Option<u64>) -> Option<i64> {
    match (before, after) {
        (Some(before), Some(after)) => Some(after as i64 - before as i64),
        _ => None,
    }
}

fn change_f64(before: Option<f64>, after: Option<f64>) -> Option<f64> {
    match (before, after) {
        (Some(before), Some(after)) => Some(after - before),
        _ => None,
    }
}

fn cpu_profile(aggregate: &ProcessAggregate) -> (bool, bool) {
    if aggregate.cpu.len() < MIN_PROCESS_POINTS {
        return (false, false);
    }
    let high = aggregate
        .cpu
        .iter()
        .filter(|value| **value >= 100.0)
        .count();
    let sustained = high >= 3 && high * 5 >= aggregate.cpu.len() * 4;
    (sustained, !sustained && high > 0)
}

fn sustained_growth(values: &[f64]) -> bool {
    if values.len() < MIN_PROCESS_POINTS {
        return false;
    }
    let increases = values.windows(2).filter(|pair| pair[1] >= pair[0]).count();
    values.last().copied().unwrap_or(0.0) > values.first().copied().unwrap_or(0.0)
        && increases * 5 >= (values.len() - 1) * 4
}

fn rank_deltas(deltas: Vec<ProcessDelta>) -> Vec<ProcessDelta> {
    let mut selected: Vec<ProcessDelta> = Vec::new();
    let mut keys: HashSet<ProcessKey> = HashSet::new();
    let mut by_private = deltas.clone();
    by_private.sort_by(|a, b| {
        b.private_change_bytes
            .cmp(&a.private_change_bytes)
            .then_with(|| b.working_change_bytes.cmp(&a.working_change_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for delta in by_private.into_iter().take(8) {
        if keys.insert(ProcessKey {
            pid: delta.pid,
            started_at_ms: delta.started_at_ms,
        }) {
            selected.push(delta);
        }
    }
    let mut by_working = deltas.clone();
    by_working.sort_by(|a, b| {
        b.working_change_bytes
            .cmp(&a.working_change_bytes)
            .then_with(|| b.private_change_bytes.cmp(&a.private_change_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for delta in by_working.into_iter().take(8) {
        if keys.insert(ProcessKey {
            pid: delta.pid,
            started_at_ms: delta.started_at_ms,
        }) {
            selected.push(delta);
        }
    }
    let mut by_cpu = deltas;
    by_cpu.sort_by(|a, b| {
        b.cpu_change_one_core_pct
            .partial_cmp(&a.cpu_change_one_core_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for delta in by_cpu.into_iter().take(6) {
        if keys.insert(ProcessKey {
            pid: delta.pid,
            started_at_ms: delta.started_at_ms,
        }) {
            selected.push(delta);
        }
    }
    selected.sort_by(|a, b| {
        b.private_change_bytes
            .cmp(&a.private_change_bytes)
            .then_with(|| b.working_change_bytes.cmp(&a.working_change_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    selected.truncate(16);
    selected
}

fn window_ref(window: &SessionWindow) -> SessionWindowRef {
    SessionWindowRef {
        started_at_ms: window.started_at_ms,
        ended_at_ms: window.ended_at_ms,
        samples: window.samples,
        process_samples: window.process_samples,
        contiguous: window.contiguous,
    }
}

fn confidence_for(baseline: &SessionWindow, slowdown: &SessionWindow) -> Confidence {
    if baseline.samples >= 8 && slowdown.samples >= 8 && baseline.contiguous && slowdown.contiguous
    {
        Confidence::High
    } else if baseline.samples >= 3 && slowdown.samples >= 3 {
        Confidence::Medium
    } else {
        Confidence::Low
    }
}

fn metric(
    name: &str,
    unit: &str,
    baseline: Option<f64>,
    slowdown: Option<f64>,
    note: &str,
) -> SessionMetric {
    SessionMetric {
        metric: name.into(),
        unit: unit.into(),
        baseline,
        slowdown,
        change: change_f64(baseline, slowdown),
        note: note.into(),
    }
}

fn base_finding(
    rule_id: &str,
    severity: Severity,
    confidence: Confidence,
    title: &str,
    summary: String,
    baseline: &SessionWindow,
    slowdown: &SessionWindow,
) -> SessionFinding {
    SessionFinding {
        rule_id: rule_id.into(),
        severity,
        confidence,
        title: title.into(),
        summary,
        baseline: window_ref(baseline),
        slowdown: window_ref(slowdown),
        metrics: Vec::new(),
        processes: Vec::new(),
        limitations: vec![
            "A measured change coinciding with the marked window is not proof that a process caused lag."
                .into(),
            "Values are averages over the sampled windows; absent counters are not zero.".into(),
        ],
        next_step: "Compare the named observation with what you were doing, then inspect the process and its own logs before changing anything."
            .into(),
    }
}

fn insufficient_finding(baseline: &SessionWindow, slowdown: &SessionWindow) -> SessionFinding {
    let mut finding = base_finding(
        "session.insufficient_evidence",
        Severity::Info,
        Confidence::Low,
        "Not enough evidence to compare the windows",
        "The session was saved, but one or both windows have too few samples to support a before/after conclusion."
            .into(),
        baseline,
        slowdown,
    );
    finding.metrics = vec![
        metric(
            "Baseline samples",
            "samples",
            None,
            Some(baseline.samples as f64),
            "minimum 3",
        ),
        metric(
            "Slowdown samples",
            "samples",
            None,
            Some(slowdown.samples as f64),
            "minimum 3",
        ),
        metric(
            "Process passes",
            "passes",
            None,
            Some(baseline.process_samples.min(slowdown.process_samples) as f64),
            "minimum 2 per window",
        ),
    ];
    finding.next_step =
        "Record for at least 20 seconds in each window, keep System Doctor running, then try again."
            .into();
    finding
}

fn push_memory_findings(
    baseline: &SessionWindow,
    slowdown: &SessionWindow,
    findings: &mut Vec<SessionFinding>,
) {
    let used_change = change_f64(baseline.used_avg_pct, slowdown.used_avg_pct);
    let commit_change = change_f64(baseline.commit_avg_pct, slowdown.commit_avg_pct);
    let physical = used_change.is_some_and(|change| {
        change >= 5.0 && slowdown.used_avg_pct.is_some_and(|value| value >= 70.0)
    });
    let commit = commit_change.is_some_and(|change| {
        change >= 5.0 && slowdown.commit_avg_pct.is_some_and(|value| value >= 75.0)
    });
    if !physical && !commit {
        return;
    }
    let mut finding = base_finding(
        "session.memory_pressure_increased",
        Severity::Warning,
        confidence_for(baseline, slowdown),
        "Memory pressure increased during the slowdown",
        "Physical memory use or commit charge was higher in the marked window. This is a change in pressure, not proof of causation."
            .into(),
        baseline,
        slowdown,
    );
    finding.metrics = vec![
        metric(
            "Physical memory in use",
            "%",
            baseline.used_avg_pct,
            slowdown.used_avg_pct,
            "average of readable samples",
        ),
        metric(
            "Available physical memory",
            "bytes",
            baseline.available_avg_bytes.map(|value| value as f64),
            slowdown.available_avg_bytes.map(|value| value as f64),
            "higher is more headroom",
        ),
        metric(
            "Commit charge",
            "% of limit",
            baseline.commit_avg_pct,
            slowdown.commit_avg_pct,
            "commit is not resident RAM",
        ),
    ];
    if physical {
        finding
            .summary
            .push_str(" Physical use rose by at least 5 percentage points and was at least 70 %.");
    }
    if commit {
        finding.summary.push_str(" Commit use rose by at least 5 points and was at least 75 % of its limit; that can precede paging but is not itself paging evidence.");
    }
    finding.next_step =
        "Note what was open, then inspect the largest private-commit changes below; close nothing automatically."
            .into();
    findings.push(finding);
}

fn push_growth_findings(
    baseline: &SessionWindow,
    slowdown: &SessionWindow,
    comparison: &SessionComparison,
    findings: &mut Vec<SessionFinding>,
) {
    let candidates: Vec<&ProcessDelta> = comparison
        .process_deltas
        .iter()
        .filter(|delta| {
            delta
                .private_change_bytes
                .is_some_and(|change| change >= GROWTH_PRIVATE_FLOOR)
                || delta
                    .working_change_bytes
                    .is_some_and(|change| change >= GROWTH_WORKING_FLOOR)
                || delta.sustained_private_growth
                || delta.sustained_working_growth
        })
        .take(4)
        .collect();
    if candidates.is_empty() {
        return;
    }
    let top = candidates[0];
    let mut finding = base_finding(
        "session.process_growth",
        Severity::Warning,
        if slowdown.process_samples >= 6 {
            Confidence::Medium
        } else {
            Confidence::Low
        },
        "A process grew while the slowdown was marked",
        format!(
            "{} showed the largest observed resource change. This identifies a candidate for inspection, not a cause of lag.",
            top.name
        ),
        baseline,
        slowdown,
    );
    finding.processes = candidates.iter().map(|delta| delta.identity()).collect();
    for delta in &candidates {
        finding.metrics.push(metric(
            &format!("{} private commit", delta.name),
            "bytes",
            delta
                .baseline_private_committed_bytes
                .map(|value| value as f64),
            delta
                .slowdown_private_committed_bytes
                .map(|value| value as f64),
            "last readable value in each window",
        ));
        finding.metrics.push(metric(
            &format!("{} working set", delta.name),
            "bytes",
            delta.baseline_working_set_bytes.map(|value| value as f64),
            delta.slowdown_working_set_bytes.map(|value| value as f64),
            "resident memory; shared pages repeat",
        ));
    }
    finding.limitations.push(
        "Only the top CPU/private/working-set rows are retained; a process outside that shortlist can grow unseen."
            .into(),
    );
    finding.next_step = format!(
        "Inspect {} and its own recent activity. Do not terminate or disable it based on this correlation alone.",
        top.name
    );
    findings.push(finding);
}

fn push_cpu_finding(
    baseline: &SessionWindow,
    slowdown: &SessionWindow,
    comparison: &SessionComparison,
    findings: &mut Vec<SessionFinding>,
) {
    if !comparison.unattributed_cpu {
        return;
    }
    let mut finding = base_finding(
        "session.cpu_unattributed",
        Severity::Warning,
        confidence_for(baseline, slowdown),
        "Total CPU increased without a clear observed leader",
        "Total CPU activity was higher in the marked window, but no retained process CPU change explained most of the increase. This is an attribution gap, not evidence of a hidden cause."
            .into(),
        baseline,
        slowdown,
    );
    finding.metrics = vec![
        metric(
            "Total CPU",
            "% of all cores",
            baseline.cpu_avg_pct,
            slowdown.cpu_avg_pct,
            "sampler average",
        ),
        metric(
            "Total CPU change",
            "logical cores",
            None,
            comparison.cpu_change_core_points,
            "change converted to core-equivalents",
        ),
        metric(
            "Sustained process CPU",
            "processes",
            None,
            Some(comparison.sustained_cpu_processes as f64),
            "at least one core in 80 % of points",
        ),
    ];
    finding.next_step =
        "Re-run with the process list open and check whether short-lived or inaccessible processes coincide with the next slowdown."
            .into();
    findings.push(finding);
}

fn push_churn_finding(
    baseline: &SessionWindow,
    slowdown: &SessionWindow,
    comparison: &SessionComparison,
    findings: &mut Vec<SessionFinding>,
) {
    if comparison.churn_processes < 4
        || comparison.churn_processes * 100 < (comparison.process_deltas.len().max(1) * 25).min(100)
    {
        return;
    }
    let mut finding = base_finding(
        "session.process_churn",
        Severity::Info,
        Confidence::Low,
        "The observed process set changed",
        format!(
            "{} process identities appeared and {} disappeared between the windows. Process churn is normal on a busy machine and is not by itself a performance fault.",
            comparison.appeared_processes, comparison.disappeared_processes
        ),
        baseline,
        slowdown,
    );
    finding.metrics = vec![
        metric(
            "Processes that appeared",
            "processes",
            None,
            Some(comparison.appeared_processes as f64),
            "identity is PID plus creation time",
        ),
        metric(
            "Processes that disappeared",
            "processes",
            None,
            Some(comparison.disappeared_processes as f64),
            "identity is PID plus creation time",
        ),
        metric(
            "Observed process identities",
            "processes",
            None,
            Some(comparison.process_deltas.len() as f64),
            "top-row union, not all processes",
        ),
    ];
    finding.next_step =
        "If the change repeats, use the process view to identify the executable and inspect its own logs; do not disable startup entries from this evidence."
            .into();
    findings.push(finding);
}

fn no_change_finding(baseline: &SessionWindow, slowdown: &SessionWindow) -> SessionFinding {
    let mut finding = base_finding(
        "session.no_change_detected",
        Severity::Info,
        confidence_for(baseline, slowdown),
        "No thresholded change was identified",
        "The available memory, commit and CPU averages did not cross the session change thresholds, and no retained process showed sustained growth. This does not prove the slowdown was unrelated or that the machine was healthy."
            .into(),
        baseline,
        slowdown,
    );
    finding.metrics = vec![
        metric(
            "Physical memory in use",
            "%",
            baseline.used_avg_pct,
            slowdown.used_avg_pct,
            "average",
        ),
        metric(
            "Total CPU",
            "% of all cores",
            baseline.cpu_avg_pct,
            slowdown.cpu_avg_pct,
            "average",
        ),
        metric(
            "Available memory",
            "bytes",
            baseline.available_avg_bytes.map(|value| value as f64),
            slowdown.available_avg_bytes.map(|value| value as f64),
            "average",
        ),
    ];
    finding.next_step =
        "If the slowdown repeats, record a longer slowdown window and note the exact action that felt slow; missing disk and paging signals limit this comparison."
            .into();
    finding
}

fn base_limitations() -> Vec<String> {
    vec![
        "No disk activity or hard-fault/paging counters are collected; missing signals are not inferred.".into(),
        "Process samples are five-second observations and the system counters are sampled at the configured interval.".into(),
        "Working-set sums overlap because shared pages appear in more than one process; they are not a physical-RAM partition.".into(),
        "The comparison is observational: it cannot prove that a process, startup entry or service caused the slowdown.".into(),
    ]
}

fn state_label(state: SessionState) -> &'static str {
    match state {
        SessionState::RecordingBaseline => "recording a baseline",
        SessionState::RecordingSlowdown => "recording the slowdown",
        SessionState::Insufficient => "insufficient evidence",
        SessionState::Completed => "completed",
        SessionState::Interrupted => "interrupted",
        SessionState::Expired => "expired",
    }
}

fn reason_text(state: SessionState) -> String {
    match state {
        SessionState::Interrupted => {
            "The application restarted or the session was cancelled before a comparison.".into()
        }
        SessionState::Expired => {
            "The baseline was not marked before the maximum baseline duration.".into()
        }
        _ => format!("The session ended in state {}.", state_label(state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnosis::Severity;
    use crate::processes::{ProcessAccess, ProcessStatus};

    fn process(pid: u32, start: u64, cpu: f32, private: u64, ws: u64) -> ProcessEntry {
        ProcessEntry {
            pid,
            started_at_ms: start,
            name: format!("process-{pid}"),
            parent_pid: None,
            status: ProcessStatus::Running,
            access: ProcessAccess::Complete,
            access_note: None,
            cpu_one_core_pct: Some(cpu),
            cpu_total_pct: Some(cpu / 12.0),
            working_set_bytes: Some(ws),
            private_committed_bytes: Some(private),
            source: "test".into(),
            history: Vec::new(),
        }
    }

    fn sample(
        ts: u64,
        cpu: f32,
        used: f32,
        available: u64,
        processes: Vec<ProcessEntry>,
    ) -> SessionSample {
        SessionSample {
            captured_at_ms: ts,
            logical_cores: 12,
            cpu_total_pct: Some(cpu),
            physical_total_bytes: Some(16_000_000_000),
            physical_used_pct: Some(used),
            available_bytes: Some(available),
            commit_used_bytes: Some(8_000_000_000),
            commit_limit_bytes: Some(32_000_000_000),
            process_private_committed_sum_bytes: Some(7_000_000_000),
            process_working_set_sum_bytes: Some(8_000_000_000),
            process_count: 100,
            denied_count: 2,
            gap_before_ms: 0,
            processes: select_session_processes(&processes, 24),
        }
    }

    fn window_samples(
        start: u64,
        count: u64,
        cpu: f32,
        used: f32,
        private: u64,
    ) -> Vec<SessionSample> {
        (0..count)
            .map(|index| {
                sample(
                    start + index * 5_000,
                    cpu,
                    used,
                    4_000_000_000,
                    vec![process(7, 70, cpu, private + index * 1_000_000, private)],
                )
            })
            .collect()
    }

    #[test]
    fn session_has_bounded_cadence_and_limits() {
        let limits = SessionLimits::default();
        assert!(limits.max_baseline_ms <= limits.max_samples as u64 * 5_000);
        assert!(limits.max_slowdown_ms <= limits.max_samples as u64 * 5_000);
        assert_eq!(MAX_SESSION_PROCESSES, 24);
    }

    #[test]
    fn insufficient_windows_are_saved_with_low_confidence() {
        let samples = window_samples(1_000, 2, 10.0, 40.0, 100);
        let session = complete_session("a".into(), 1_000, 11_000, 21_000, &samples);
        assert_eq!(session.state, SessionState::Insufficient);
        assert_eq!(session.findings[0].rule_id, "session.insufficient_evidence");
        assert_eq!(session.findings[0].confidence, Confidence::Low);
    }

    #[test]
    fn available_memory_drop_and_pressure_change_are_reported() {
        let mut samples = window_samples(1_000, 6, 10.0, 50.0, 100);
        samples.extend((0..6).map(|index| {
            sample(
                31_000 + index * 5_000,
                25.0,
                78.0,
                1_500_000_000,
                vec![process(7, 70, 10.0, 100, 100)],
            )
        }));
        let session = complete_session("b".into(), 1_000, 31_000, 61_000, &samples);
        assert_eq!(session.state, SessionState::Completed);
        assert!(
            session
                .findings
                .iter()
                .any(|finding| finding.rule_id == "session.memory_pressure_increased")
        );
        assert!(
            session
                .comparison
                .available_change_bytes
                .is_some_and(|value| value < 0)
        );
    }

    #[test]
    fn process_growth_uses_identity_and_keeps_limits() {
        let mut samples = window_samples(1_000, 4, 10.0, 50.0, 100_000_000);
        samples.extend((0..6).map(|index| {
            sample(
                21_000 + index * 5_000,
                20.0,
                55.0,
                3_000_000_000,
                vec![process(
                    7,
                    70,
                    20.0,
                    200_000_000 + index * 10_000_000,
                    200_000_000,
                )],
            )
        }));
        let session = complete_session("c".into(), 1_000, 21_000, 51_000, &samples);
        let finding = session
            .findings
            .iter()
            .find(|finding| finding.rule_id == "session.process_growth")
            .expect("growth finding");
        assert_eq!(finding.processes[0].pid, 7);
        assert!(finding.metrics.len() >= 2);
        assert!(!finding.summary.to_lowercase().contains("caused"));
    }

    #[test]
    fn pid_reuse_is_two_identities_not_one_growth() {
        let mut samples = window_samples(1_000, 4, 10.0, 50.0, 100_000_000);
        samples.extend((0..6).map(|index| {
            sample(
                21_000 + index * 5_000,
                10.0,
                50.0,
                4_000_000_000,
                vec![process(7, 99, 10.0, 100_000_000, 100_000_000)],
            )
        }));
        let session = complete_session("d".into(), 1_000, 21_000, 51_000, &samples);
        assert_eq!(session.comparison.appeared_processes, 1);
        assert_eq!(session.comparison.disappeared_processes, 1);
        assert_eq!(session.comparison.process_deltas.len(), 2);
        let reused = session
            .comparison
            .process_deltas
            .iter()
            .find(|delta| delta.started_at_ms == 99)
            .expect("new identity");
        assert!(reused.appeared);
        assert_eq!(reused.private_change_bytes, Some(100_000_000));
        let old = session
            .comparison
            .process_deltas
            .iter()
            .find(|delta| delta.started_at_ms == 70)
            .expect("old identity");
        assert!(old.disappeared);
        assert_ne!(old.started_at_ms, reused.started_at_ms);
    }

    #[test]
    fn cpu_gap_requires_sustained_evidence() {
        let mut samples = window_samples(1_000, 4, 5.0, 50.0, 100);
        samples.extend((0..6).map(|index| {
            sample(
                21_000 + index * 5_000,
                80.0,
                50.0,
                4_000_000_000,
                vec![process(7, 70, 1.0, 100, 100)],
            )
        }));
        let session = complete_session("e".into(), 1_000, 21_000, 51_000, &samples);
        assert!(
            session.comparison.unattributed_cpu,
            "{:?}",
            session.comparison
        );
        assert!(
            session
                .findings
                .iter()
                .any(|finding| finding.rule_id == "session.cpu_unattributed")
        );
    }

    #[test]
    fn gap_marks_window_not_contiguous() {
        let mut samples = window_samples(1_000, 5, 10.0, 50.0, 100);
        for sample in samples.iter_mut().skip(3) {
            sample.captured_at_ms += 60_000;
            sample.gap_before_ms = 60_000;
        }
        let session = complete_session("f".into(), 1_000, 11_000, 91_000, &samples);
        assert!(!session.slowdown.contiguous);
        assert!(session.slowdown.gaps >= 1);
    }

    #[test]
    fn interrupted_session_has_no_comparison_claim() {
        let active = InvestigationSession::unmarked("g".into(), 1_000);
        let closed = close_without_comparison(
            &active,
            SessionState::Interrupted,
            2_000,
            "app restarted",
            &[],
        );
        assert_eq!(closed.state, SessionState::Interrupted);
        assert_eq!(closed.findings[0].rule_id, "session.incomplete");
        assert!(!closed.findings[0].summary.contains("caused"));
    }

    #[test]
    fn process_selection_is_bounded_and_keeps_top_rows() {
        let rows: Vec<ProcessEntry> = (0..100)
            .map(|index| process(index, 1, index as f32, index as u64 * 10, index as u64))
            .collect();
        let selected = select_session_processes(&rows, 24);
        assert!(selected.len() <= 24);
        assert!(selected.iter().any(|row| row.pid == 99));
    }

    #[test]
    fn progress_splits_at_the_mark() {
        let samples = window_samples(1_000, 10, 10.0, 50.0, 100);
        let mut session = InvestigationSession::unmarked("h".into(), 1_000);
        session.marked_at_ms = Some(21_000);
        session.state = SessionState::RecordingSlowdown;
        let progress = progress_for(&session, &samples, 41_000);
        assert!(progress.baseline_ready);
        assert_eq!(progress.baseline_samples, 4);
        assert_eq!(progress.slowdown_samples, 5);
        assert!(progress.slowdown_ready);
    }

    #[test]
    fn findings_never_use_causal_language() {
        let mut samples = window_samples(1_000, 6, 10.0, 80.0, 100);
        samples.extend((0..6).map(|index| {
            sample(
                31_000 + index * 5_000,
                90.0,
                95.0,
                100,
                vec![process(7, 70, 90.0, 100, 100)],
            )
        }));
        let session = complete_session("i".into(), 1_000, 31_000, 61_000, &samples);
        for finding in &session.findings {
            let text = format!("{} {}", finding.title, finding.summary).to_lowercase();
            assert!(
                !text.contains("caused the"),
                "causal claim in {}",
                finding.rule_id
            );
            assert!(!finding.next_step.to_lowercase().contains("terminate"));
        }
    }

    #[test]
    fn severity_is_present_for_every_finding() {
        let samples = window_samples(1_000, 6, 10.0, 50.0, 100);
        let session = complete_session("j".into(), 1_000, 21_000, 51_000, &samples);
        assert!(session.findings.iter().all(|finding| matches!(
            finding.severity,
            Severity::Info | Severity::Warning | Severity::Critical
        )));
    }
}
