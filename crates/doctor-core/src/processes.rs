//! Process observation contracts and the independent process monitor.
//!
//! Process sampling is deliberately separate from the 1 s system sampler: the
//! OS process list is more expensive, its useful investigation window is
//! seconds-to-minutes, and it must never inflate the bounded 24 h telemetry
//! store. A platform adapter fills [`ProcessCollection`]; this module keeps only
//! a short bounded history of the processes worth showing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, RwLock, RwLockReadGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::diagnosis::ProcessReport;
use crate::process_rules;

/// Default cadence for process observation. Independent of the user's system
/// telemetry interval.
pub const PROCESS_INTERVAL_MS: u64 = 5_000;
pub const MIN_PROCESS_INTERVAL_MS: u64 = 1_000;
pub const MAX_PROCESS_INTERVAL_MS: u64 = 60_000;
/// 12 points at 5 s is a one-minute detail history.
pub const PROCESS_HISTORY_POINTS: usize = 12;
/// Keep the union of the top N by CPU, working set and private commit.
pub const PROCESS_SHORTLIST: usize = 8;
/// A conservative upper bound on rows a collector may return in one pass.
pub const MAX_COLLECTED_PROCESSES: usize = 512;

/// Stable identity across PID reuse: the PID alone is not enough on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessKey {
    pub pid: u32,
    /// Process creation time in Unix epoch milliseconds. Zero means the
    /// platform could not report creation time, so the key is weaker.
    pub started_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessStatus {
    Running,
    AccessDenied,
    Exited,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessAccess {
    /// CPU and both memory counters were readable.
    Complete,
    /// Some fields were readable, or a counter was unavailable.
    Partial,
    /// The process was enumerated but no handle could be opened.
    Denied,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessHistoryPoint {
    pub captured_at_ms: u64,
    /// Percent of one logical core; can exceed 100 for a multi-threaded process.
    pub cpu_one_core_pct: Option<f32>,
    /// Percent of all logical cores (0..=100).
    pub cpu_total_pct: Option<f32>,
    /// Resident physical memory (Windows WorkingSetSize).
    pub working_set_bytes: Option<u64>,
    /// Private committed bytes (Windows PrivateUsage / commit charge), not
    /// resident physical memory.
    pub private_committed_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessEntry {
    pub pid: u32,
    pub started_at_ms: u64,
    pub name: String,
    /// Parent PID from the same snapshot, not a verified process identity.
    pub parent_pid: Option<u32>,
    pub status: ProcessStatus,
    pub access: ProcessAccess,
    /// Platform error context, never a raw path or a secret.
    pub access_note: Option<String>,
    pub cpu_one_core_pct: Option<f32>,
    pub cpu_total_pct: Option<f32>,
    pub working_set_bytes: Option<u64>,
    pub private_committed_bytes: Option<u64>,
    /// The API that produced this row, shown in the detail view.
    pub source: String,
    /// Bounded, oldest-first history for this process. It is attached by the
    /// monitor; a platform collector returns an empty list.
    pub history: Vec<ProcessHistoryPoint>,
}

impl ProcessEntry {
    pub fn key(&self) -> ProcessKey {
        ProcessKey {
            pid: self.pid,
            started_at_ms: self.started_at_ms,
        }
    }

    pub fn history_point(&self, captured_at_ms: u64) -> ProcessHistoryPoint {
        ProcessHistoryPoint {
            captured_at_ms,
            cpu_one_core_pct: self.cpu_one_core_pct,
            cpu_total_pct: self.cpu_total_pct,
            working_set_bytes: self.working_set_bytes,
            private_committed_bytes: self.private_committed_bytes,
        }
    }
}

/// Windows memory categories that are useful for explaining high RAM use. These
/// are deliberately separate observations, not an additive partition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMemoryBreakdown {
    pub total_physical_bytes: u64,
    pub available_physical_bytes: u64,
    /// Commit charge (`CommitTotal`), not resident physical memory.
    pub committed_bytes: u64,
    pub commit_limit_bytes: u64,
    /// `GetPerformanceInfo.SystemCache`, in bytes. Overlaps available pages and
    /// process working sets; it is not a fourth additive category.
    pub system_cache_bytes: Option<u64>,
    pub kernel_paged_bytes: Option<u64>,
    pub kernel_nonpaged_bytes: Option<u64>,
    /// Sum over processes whose working set was readable. Shared pages appear in
    /// multiple processes, so this is not the system's in-use physical memory.
    pub process_working_set_sum_bytes: u64,
    /// Sum of readable private commit. It can exceed physical memory because it
    /// is commit charge, not residency.
    pub process_private_committed_sum_bytes: u64,
    pub observed_processes: usize,
    /// Not exposed by `GlobalMemoryStatusEx`/`GetPerformanceInfo`.
    pub compressed_bytes: Option<u64>,
    pub source: String,
    /// Why the categories cannot be added together.
    pub notes: Vec<String>,
}

/// One platform pass. The collector returns all rows it can read (bounded by
/// [`MAX_COLLECTED_PROCESSES`]); the monitor chooses the shortlist and attaches
/// bounded history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessCollection {
    pub captured_at_ms: u64,
    pub processes: Vec<ProcessEntry>,
    /// Total processes enumerated, including inaccessible system processes.
    pub process_count: usize,
    pub observed_count: usize,
    pub denied_count: usize,
    pub memory: Option<SystemMemoryBreakdown>,
    pub error: Option<String>,
}

impl ProcessCollection {
    pub fn unavailable(captured_at_ms: u64, error: impl Into<String>) -> Self {
        Self {
            captured_at_ms,
            processes: Vec::new(),
            process_count: 0,
            observed_count: 0,
            denied_count: 0,
            memory: None,
            error: Some(error.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessSamplerStats {
    pub collections: u64,
    pub last_collection_micros: u64,
    pub avg_collection_micros: u64,
    pub peak_collection_micros: u64,
    pub tracked_processes: usize,
    pub history_capacity: usize,
}

impl ProcessSamplerStats {
    fn new(history_capacity: usize) -> Self {
        Self {
            collections: 0,
            last_collection_micros: 0,
            avg_collection_micros: 0,
            peak_collection_micros: 0,
            tracked_processes: 0,
            history_capacity,
        }
    }

    fn record(&mut self, micros: u64, tracked_processes: usize) {
        self.collections += 1;
        self.last_collection_micros = micros;
        self.peak_collection_micros = self.peak_collection_micros.max(micros);
        self.avg_collection_micros = if self.collections == 1 {
            micros
        } else {
            (self.avg_collection_micros * 4 + micros) / 5
        };
        self.tracked_processes = tracked_processes;
    }
}

/// Everything the process view needs for one frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessDashboard {
    pub sampled_at_ms: u64,
    pub interval_ms: u64,
    /// Non-zero when a sleep/stall/backward clock reset process history.
    pub gap_before_ms: u64,
    pub processes: Vec<ProcessEntry>,
    pub process_count: usize,
    pub observed_count: usize,
    pub denied_count: usize,
    pub memory: Option<SystemMemoryBreakdown>,
    pub report: ProcessReport,
    pub stats: ProcessSamplerStats,
    pub error: Option<String>,
}

impl ProcessDashboard {
    pub fn unavailable(error: impl Into<String>) -> Self {
        Self {
            sampled_at_ms: 0,
            interval_ms: PROCESS_INTERVAL_MS,
            gap_before_ms: 0,
            processes: Vec::new(),
            process_count: 0,
            observed_count: 0,
            denied_count: 0,
            memory: None,
            report: ProcessReport::warming_up(0),
            stats: ProcessSamplerStats::new(PROCESS_HISTORY_POINTS),
            error: Some(error.into()),
        }
    }
}

/// A platform process adapter. It has no knowledge of the UI or persistence.
pub trait ProcessCollector: Send + 'static {
    fn collect(&mut self) -> ProcessCollection;
}

/// Optional observer for an on-demand investigation. It is called on the
/// process-sampler thread after one collection and must only enqueue or copy;
/// it must never perform I/O or block the sampler.
pub type ProcessObserver = Arc<dyn Fn(&ProcessCollection) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMonitorConfig {
    pub interval_ms: u64,
    pub history_capacity: usize,
    pub shortlist: usize,
    /// Logical processors on this machine. Used to express a process's CPU
    /// total as a share of the machine and to normalize the all-core threshold;
    /// it is not a sampling control.
    pub logical_cores: u32,
}

impl Default for ProcessMonitorConfig {
    fn default() -> Self {
        Self {
            interval_ms: PROCESS_INTERVAL_MS,
            history_capacity: PROCESS_HISTORY_POINTS,
            shortlist: PROCESS_SHORTLIST,
            logical_cores: 1,
        }
    }
}

impl ProcessMonitorConfig {
    pub fn sanitized(mut self) -> Self {
        self.interval_ms = self
            .interval_ms
            .clamp(MIN_PROCESS_INTERVAL_MS, MAX_PROCESS_INTERVAL_MS);
        self.history_capacity = self.history_capacity.clamp(2, 120);
        self.shortlist = self.shortlist.clamp(1, 32);
        self.logical_cores = self.logical_cores.max(1);
        self
    }
}

struct ProcessShared {
    config: ProcessMonitorConfig,
    dashboard: ProcessDashboard,
    latest: Option<ProcessCollection>,
    histories: HashMap<ProcessKey, VecDeque<ProcessHistoryPoint>>,
    stats: ProcessSamplerStats,
}

struct ProcessControlState {
    stop: bool,
}

struct ProcessControl {
    state: Mutex<ProcessControlState>,
    cv: Condvar,
}

impl ProcessControl {
    fn new() -> Self {
        Self {
            state: Mutex::new(ProcessControlState { stop: false }),
            cv: Condvar::new(),
        }
    }

    fn wait_for_tick(&self, interval_ms: u64) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.stop {
            return false;
        }
        let (guard, _) = self
            .cv
            .wait_timeout(state, Duration::from_millis(interval_ms))
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state = guard;
        !state.stop
    }

    fn stop(&self) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .stop = true;
        self.cv.notify_all();
    }
}

/// Owns the process sampler thread. Dropping it stops and joins the thread, so
/// process polling cannot outlive the shell. It waits one interval before the
/// first pass: the first CPU value is a baseline, not a measurement.
pub struct ProcessMonitorHandle {
    shared: Arc<RwLock<ProcessShared>>,
    control: Arc<ProcessControl>,
    sampler: Option<JoinHandle<()>>,
}

impl ProcessMonitorHandle {
    pub fn start<C: ProcessCollector>(
        config: ProcessMonitorConfig,
        collector: C,
    ) -> Result<Self, String> {
        Self::start_observed(config, collector, None)
    }

    pub fn start_observed<C: ProcessCollector>(
        config: ProcessMonitorConfig,
        mut collector: C,
        observer: Option<ProcessObserver>,
    ) -> Result<Self, String> {
        let config = config.sanitized();
        let shared = Arc::new(RwLock::new(ProcessShared {
            config,
            dashboard: ProcessDashboard {
                sampled_at_ms: 0,
                interval_ms: config.interval_ms,
                gap_before_ms: 0,
                processes: Vec::new(),
                process_count: 0,
                observed_count: 0,
                denied_count: 0,
                memory: None,
                report: ProcessReport::warming_up(0),
                stats: ProcessSamplerStats::new(config.history_capacity),
                error: None,
            },
            latest: None,
            histories: HashMap::new(),
            stats: ProcessSamplerStats::new(config.history_capacity),
        }));
        let control = Arc::new(ProcessControl::new());

        let sampler_shared = Arc::clone(&shared);
        let sampler_control = Arc::clone(&control);
        let sampler = thread::Builder::new()
            .name("doctor-processes".into())
            .spawn(move || {
                let mut last_captured: Option<u64> = None;
                while sampler_control.wait_for_tick(config.interval_ms) {
                    let started = Instant::now();
                    let collection = collector.collect();
                    let micros = started.elapsed().as_micros() as u64;
                    if let Some(observer) = observer.as_ref() {
                        observer(&collection);
                    }
                    let gap = match last_captured {
                        None => 0,
                        Some(last) if collection.captured_at_ms > last => {
                            let delta = collection.captured_at_ms - last;
                            if delta > config.interval_ms.saturating_mul(3) {
                                delta
                            } else {
                                0
                            }
                        }
                        Some(_) => 1,
                    };
                    last_captured = Some(collection.captured_at_ms);

                    let mut state = sampler_shared
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let config = state.config;
                    let dashboard =
                        build_dashboard(collection.clone(), gap, config, &mut state.histories);
                    state.latest = Some(collection);
                    state
                        .stats
                        .record(micros, dashboard.stats.tracked_processes);
                    state.dashboard = ProcessDashboard {
                        stats: state.stats.clone(),
                        ..dashboard
                    };
                }
            })
            .map_err(|error| format!("could not start process sampler thread: {error}"))?;

        Ok(Self {
            shared,
            control,
            sampler: Some(sampler),
        })
    }

    fn read(&self) -> RwLockReadGuard<'_, ProcessShared> {
        self.shared
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn dashboard(&self) -> ProcessDashboard {
        self.read().dashboard.clone()
    }

    /// Read the collector pass and its shortlist/history under the same lock.
    pub fn investigation_snapshot(&self) -> (Option<ProcessCollection>, ProcessDashboard) {
        let state = self.read();
        (state.latest.clone(), state.dashboard.clone())
    }

    pub fn shutdown(&mut self) {
        self.control.stop();
        if let Some(handle) = self.sampler.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ProcessMonitorHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn build_dashboard(
    collection: ProcessCollection,
    gap_before_ms: u64,
    config: ProcessMonitorConfig,
    histories: &mut HashMap<ProcessKey, VecDeque<ProcessHistoryPoint>>,
) -> ProcessDashboard {
    // A gap is a hard boundary: do not draw a line through it or let a growth
    // rule compare the two sides.
    if gap_before_ms > 0 {
        histories.clear();
    }
    let shortlist = select_shortlist(&collection.processes, config.shortlist);
    let keys: HashSet<ProcessKey> = shortlist.iter().map(ProcessEntry::key).collect();
    // Do not retain history for processes that left the shortlist; otherwise a
    // long-running machine accumulates history for every process it ever saw.
    histories.retain(|key, _| keys.contains(key));

    let mut entries = shortlist;
    for entry in &mut entries {
        let history = histories.entry(entry.key()).or_default();
        let point = entry.history_point(collection.captured_at_ms);
        if history.back().map(|p| p.captured_at_ms) != Some(collection.captured_at_ms) {
            history.push_back(point);
            while history.len() > config.history_capacity {
                history.pop_front();
            }
        }
        entry.history = history.iter().cloned().collect();
    }
    // Stable order for tests and React keys; the UI re-sorts for its tabs.
    entries.sort_by(|a, b| {
        b.private_committed_bytes
            .cmp(&a.private_committed_bytes)
            .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
            .then_with(|| a.started_at_ms.cmp(&b.started_at_ms))
    });

    let report = process_rules::evaluate(
        &entries,
        collection.captured_at_ms,
        config.interval_ms,
        config.logical_cores,
        collection.denied_count,
    );
    let tracked = entries.len();
    ProcessDashboard {
        sampled_at_ms: collection.captured_at_ms,
        interval_ms: config.interval_ms,
        gap_before_ms,
        processes: entries,
        process_count: collection.process_count,
        observed_count: collection.observed_count,
        denied_count: collection.denied_count,
        memory: collection.memory,
        report,
        stats: ProcessSamplerStats {
            tracked_processes: tracked,
            history_capacity: config.history_capacity,
            ..ProcessSamplerStats::new(config.history_capacity)
        },
        error: collection.error,
    }
}

/// Union of the top N by CPU, working set and private commit. The union is
/// bounded by `3 * shortlist`; ties are broken by PID for determinism.
pub fn select_shortlist(processes: &[ProcessEntry], limit: usize) -> Vec<ProcessEntry> {
    let limit = limit.max(1);
    let mut selected: Vec<ProcessEntry> = Vec::with_capacity(limit * 3);
    let mut keys: HashSet<ProcessKey> = HashSet::new();

    let mut by_cpu: Vec<&ProcessEntry> = processes.iter().collect();
    by_cpu.sort_by(|a, b| {
        cmp_option_desc(a.cpu_one_core_pct, b.cpu_one_core_pct)
            .then_with(|| b.private_committed_bytes.cmp(&a.private_committed_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for entry in by_cpu.into_iter().take(limit) {
        if keys.insert(entry.key()) {
            selected.push(entry.clone());
        }
    }

    let mut by_working: Vec<&ProcessEntry> = processes.iter().collect();
    by_working.sort_by(|a, b| {
        cmp_option_desc(a.working_set_bytes, b.working_set_bytes)
            .then_with(|| b.private_committed_bytes.cmp(&a.private_committed_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for entry in by_working.into_iter().take(limit) {
        if keys.insert(entry.key()) {
            selected.push(entry.clone());
        }
    }

    let mut by_private: Vec<&ProcessEntry> = processes.iter().collect();
    by_private.sort_by(|a, b| {
        cmp_option_desc(a.private_committed_bytes, b.private_committed_bytes)
            .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    for entry in by_private.into_iter().take(limit) {
        if keys.insert(entry.key()) {
            selected.push(entry.clone());
        }
    }

    selected
}

fn cmp_option_desc<T: PartialOrd>(a: Option<T>, b: Option<T>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(a), Some(b)) => b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        pid: u32,
        started_at_ms: u64,
        cpu: Option<f32>,
        ws: Option<u64>,
        private: Option<u64>,
    ) -> ProcessEntry {
        ProcessEntry {
            pid,
            started_at_ms,
            name: format!("proc-{pid}"),
            parent_pid: None,
            status: ProcessStatus::Running,
            access: ProcessAccess::Complete,
            access_note: None,
            cpu_one_core_pct: cpu,
            cpu_total_pct: cpu.map(|value| value / 12.0),
            working_set_bytes: ws,
            private_committed_bytes: private,
            source: "test".into(),
            history: Vec::new(),
        }
    }

    fn collection(now: u64, processes: Vec<ProcessEntry>) -> ProcessCollection {
        ProcessCollection {
            captured_at_ms: now,
            observed_count: processes
                .iter()
                .filter(|p| p.working_set_bytes.is_some())
                .count(),
            denied_count: processes
                .iter()
                .filter(|p| p.access == ProcessAccess::Denied)
                .count(),
            process_count: processes.len(),
            processes,
            memory: None,
            error: None,
        }
    }

    #[test]
    fn shortlist_contains_top_cpu_memory_and_private_consumers_once() {
        let processes = vec![
            entry(1, 1, Some(10.0), Some(1), Some(10)),
            entry(2, 2, Some(900.0), Some(2), Some(20)),
            entry(3, 3, None, Some(500), Some(30)),
            entry(4, 4, None, Some(4), Some(900)),
        ];
        let selected = select_shortlist(&processes, 1);
        let pids: Vec<u32> = selected.iter().map(|p| p.pid).collect();
        assert_eq!(selected.len(), 3);
        assert!(pids.contains(&2));
        assert!(pids.contains(&3));
        assert!(pids.contains(&4));
    }

    #[test]
    fn history_is_bounded_and_gap_resets_it() {
        let config = ProcessMonitorConfig {
            interval_ms: 1_000,
            history_capacity: 3,
            shortlist: 4,
            logical_cores: 12,
        };
        let mut histories = HashMap::new();
        let first = build_dashboard(
            collection(1_000, vec![entry(7, 70, Some(50.0), Some(100), Some(200))]),
            0,
            config,
            &mut histories,
        );
        assert_eq!(first.processes[0].history.len(), 1);
        for tick in 2..=4 {
            let dashboard = build_dashboard(
                collection(
                    tick * 1_000,
                    vec![entry(7, 70, Some(50.0), Some(100), Some(200))],
                ),
                0,
                config,
                &mut histories,
            );
            assert!(dashboard.processes[0].history.len() <= 3);
        }
        let after_gap = build_dashboard(
            collection(90_000, vec![entry(7, 70, Some(50.0), Some(100), Some(200))]),
            86_000,
            config,
            &mut histories,
        );
        assert_eq!(after_gap.processes[0].history.len(), 1);
        assert_eq!(after_gap.gap_before_ms, 86_000);
    }

    #[test]
    fn pid_reuse_gets_a_new_key_and_history() {
        let config = ProcessMonitorConfig {
            interval_ms: 1_000,
            history_capacity: 4,
            shortlist: 2,
            logical_cores: 12,
        };
        let mut histories = HashMap::new();
        build_dashboard(
            collection(1_000, vec![entry(7, 70, Some(10.0), Some(100), Some(200))]),
            0,
            config,
            &mut histories,
        );
        let reused = build_dashboard(
            collection(2_000, vec![entry(7, 99, Some(11.0), Some(110), Some(210))]),
            0,
            config,
            &mut histories,
        );
        assert_eq!(reused.processes[0].started_at_ms, 99);
        assert_eq!(reused.processes[0].history.len(), 1);
    }

    #[test]
    fn denied_processes_keep_null_metrics_and_are_not_zero() {
        let mut denied = entry(9, 90, None, None, None);
        denied.status = ProcessStatus::AccessDenied;
        denied.access = ProcessAccess::Denied;
        denied.access_note = Some("OpenProcess denied (Windows error 5)".into());
        let dashboard = build_dashboard(
            collection(1_000, vec![denied]),
            0,
            ProcessMonitorConfig::default(),
            &mut HashMap::new(),
        );
        let process = &dashboard.processes[0];
        assert!(process.working_set_bytes.is_none());
        assert!(process.private_committed_bytes.is_none());
        assert_eq!(process.status, ProcessStatus::AccessDenied);
    }

    #[test]
    fn process_exit_removes_its_history() {
        let config = ProcessMonitorConfig::default();
        let mut histories = HashMap::new();
        let first = build_dashboard(
            collection(1_000, vec![entry(7, 70, Some(10.0), Some(100), Some(200))]),
            0,
            config,
            &mut histories,
        );
        assert_eq!(first.processes.len(), 1);
        assert!(histories.contains_key(&ProcessKey {
            pid: 7,
            started_at_ms: 70
        }));

        let after_exit = build_dashboard(collection(2_000, vec![]), 0, config, &mut histories);
        assert!(after_exit.processes.is_empty());
        assert!(
            histories.is_empty(),
            "history must not outlive the process row"
        );
    }

    #[test]
    fn monitor_stops_collecting_after_shutdown() {
        struct FakeCollector {
            tick: u64,
        }
        impl ProcessCollector for FakeCollector {
            fn collect(&mut self) -> ProcessCollection {
                self.tick += 1;
                collection(
                    self.tick * 1_000,
                    vec![entry(7, 70, Some(10.0), Some(100), Some(200))],
                )
            }
        }

        let mut handle = ProcessMonitorHandle::start(
            ProcessMonitorConfig {
                interval_ms: MIN_PROCESS_INTERVAL_MS,
                history_capacity: 3,
                shortlist: 2,
                logical_cores: 12,
            },
            FakeCollector { tick: 0 },
        )
        .expect("process monitor starts");
        std::thread::sleep(Duration::from_millis(1_150));
        let running = handle.dashboard();
        assert!(
            running.stats.collections >= 1,
            "one collection after the first interval"
        );
        assert!(running.processes[0].history.len() <= 3);

        handle.shutdown();
        let stopped = handle.dashboard();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            handle.dashboard().stats.collections,
            stopped.stats.collections
        );
    }

    #[test]
    fn unavailable_dashboard_explains_itself() {
        let dashboard = ProcessDashboard::unavailable("process collection is disabled");
        assert!(dashboard.error.is_some());
        assert!(dashboard.processes.is_empty());
        assert_eq!(
            dashboard.report.status,
            crate::diagnosis::HealthStatus::WarmingUp
        );
    }
}
