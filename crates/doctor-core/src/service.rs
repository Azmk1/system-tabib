//! The monitoring service: one sampler thread, one bounded history, one lock.
//!
//! It knows nothing about Tauri, React or IPC. That is deliberate — the service
//! can be driven by a test, a future headless mode, or the desktop shell.
//!
//! Resource contract:
//!  * exactly one OS thread named `doctor-sampler`;
//!  * one `System` refresh per tick, no polling faster than `MIN_INTERVAL_MS`;
//!  * history memory is bounded by `capacity`;
//!  * no allocations per tick beyond the sample itself and the rule windows;
//!  * `shutdown()` returns promptly (the wait is interruptible, not a sleep).

use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::MonitorConfig;
use crate::diagnosis::DiagnosticReport;
use crate::history::{MAX_CHART_POINTS, MetricHistory};
use crate::metrics::{HistoryPoint, MetricSample, PlatformInfo};
use crate::rules;

/// What the sampler needs from an operating-system adapter. The core owns the
/// loop and the domain; a platform crate owns the counters.
pub trait Collector: Send + 'static {
    fn platform_info(&self) -> PlatformInfo;
    fn collect(&mut self) -> MetricSample;
}

/// Optional non-blocking side-channel for persistence. It is called on the
/// sampler thread, so an implementation must only enqueue and return; it must
/// never do I/O or take a lock held by the UI.
pub type SampleObserver = Arc<dyn Fn(MetricSample, u64) + Send + Sync>;

/// Optional report observer for event-driven consumers. It runs on the sampler
/// thread after the shared state is updated, so an implementation must only
/// enqueue and return. Notification delivery happens on another thread.
pub type ReportObserver = Arc<dyn Fn(&DiagnosticReport, u64) + Send + Sync>;

/// Provenance of the numbers, shown in the UI so the data source is never a
/// mystery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub name: String,
    pub version: String,
    pub data_source: String,
}

impl Default for EngineInfo {
    fn default() -> Self {
        Self {
            name: "doctor-core".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            data_source: "sysinfo 0.39 (OS counters)".into(),
        }
    }
}

/// Self-measurement of the sampler. Published so the lightness claim is a
/// measurement rather than an assertion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SamplerStats {
    pub samples_collected: u64,
    pub last_sample_micros: u64,
    /// Mean of the last five tick costs.
    pub avg_sample_micros: u64,
    /// Worst single tick since the sampler started. Cold caches and the first
    /// volume enumeration make this larger than the steady state, which is why it
    /// is reported separately instead of hidden inside an average.
    pub peak_sample_micros: u64,
    pub history_len: usize,
    pub history_capacity: usize,
    pub interval_ms: u64,
}

impl SamplerStats {
    fn new(interval_ms: u64, capacity: usize) -> Self {
        Self {
            samples_collected: 0,
            last_sample_micros: 0,
            avg_sample_micros: 0,
            peak_sample_micros: 0,
            history_len: 0,
            history_capacity: capacity,
            interval_ms,
        }
    }

    fn record(&mut self, micros: u64, len: usize, capacity: usize) {
        self.samples_collected += 1;
        self.last_sample_micros = micros;
        self.peak_sample_micros = self.peak_sample_micros.max(micros);
        self.avg_sample_micros = if self.samples_collected == 1 {
            micros
        } else {
            (self.avg_sample_micros * 4 + micros) / 5
        };
        self.history_len = len;
        self.history_capacity = capacity;
    }
}

/// Everything the UI needs for one frame, in a single consistent read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardState {
    pub config: MonitorConfig,
    pub platform: PlatformInfo,
    pub latest: Option<MetricSample>,
    pub history: Vec<HistoryPoint>,
    pub report: DiagnosticReport,
    pub stats: SamplerStats,
    pub uptime_ms: u64,
    pub engine: EngineInfo,
}

struct Shared {
    config: MonitorConfig,
    history: MetricHistory,
    report: DiagnosticReport,
    stats: SamplerStats,
}

/// Interruptible wait. A condvar instead of `sleep` so shutting down or changing
/// the interval takes effect immediately even with a 30s interval configured.
struct ControlState {
    stop: bool,
    interval_ms: u64,
    wake: bool,
}

struct Control {
    state: Mutex<ControlState>,
    cv: Condvar,
}

impl Control {
    fn new(interval_ms: u64) -> Self {
        Self {
            state: Mutex::new(ControlState {
                stop: false,
                interval_ms,
                wake: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ControlState> {
        // A poisoned control lock still holds usable state; never panic in the
        // sampler thread because the UI panicked.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Returns `false` when the sampler should stop, `true` when it should tick.
    fn wait_for_tick(&self) -> bool {
        let mut state = self.lock();
        loop {
            if state.stop {
                return false;
            }
            if state.wake {
                state.wake = false;
                return true;
            }
            let interval = Duration::from_millis(state.interval_ms);
            let (guard, result) = self
                .cv
                .wait_timeout(state, interval)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
            if result.timed_out() {
                return true;
            }
        }
    }

    fn interval_ms(&self) -> u64 {
        self.lock().interval_ms
    }

    fn set_interval(&self, interval_ms: u64) {
        self.lock().interval_ms = interval_ms;
        self.lock().wake = true;
        self.cv.notify_all();
    }

    fn stop(&self) {
        self.lock().stop = true;
        self.cv.notify_all();
    }
}

/// Owns the sampler thread. Dropping the handle stops and joins it, so the
/// polling loop cannot outlive the application even if shutdown is forgotten.
pub struct MonitorHandle {
    shared: Arc<RwLock<Shared>>,
    control: Arc<Control>,
    platform: PlatformInfo,
    started: Instant,
    sampler: Option<JoinHandle<()>>,
}

impl MonitorHandle {
    /// Performs the one-time platform enumeration, then starts sampling in the
    /// background. Returns an error instead of panicking if the thread cannot be
    /// created.
    pub fn start<C: Collector>(config: MonitorConfig, collector: C) -> Result<Self, String> {
        Self::start_observed_with_report(config, collector, None, None)
    }

    /// Same as [`Self::start`], plus an optional observer called once per tick.
    /// Used by the shell to feed the SQLite writer without letting the sampler
    /// know that persistence exists.
    pub fn start_observed<C: Collector>(
        config: MonitorConfig,
        collector: C,
        observer: Option<SampleObserver>,
    ) -> Result<Self, String> {
        Self::start_observed_with_report(config, collector, observer, None)
    }

    /// Same as [`Self::start_observed`], plus an optional report observer for
    /// event-driven consumers such as the notification policy.
    pub fn start_observed_with_report<C: Collector>(
        config: MonitorConfig,
        collector: C,
        observer: Option<SampleObserver>,
        report_observer: Option<ReportObserver>,
    ) -> Result<Self, String> {
        let config = config.sanitized();
        let platform = collector.platform_info();

        let shared = Arc::new(RwLock::new(Shared {
            config,
            history: MetricHistory::new(config.history_capacity),
            report: DiagnosticReport::warming_up(),
            stats: SamplerStats::new(config.interval_ms, config.history_capacity),
        }));
        let control = Arc::new(Control::new(config.interval_ms));

        let sampler_shared = Arc::clone(&shared);
        let sampler_control = Arc::clone(&control);
        let sampler = thread::Builder::new()
            .name("doctor-sampler".into())
            .spawn(move || {
                sampler_loop(
                    collector,
                    sampler_shared,
                    sampler_control,
                    observer,
                    report_observer,
                );
            })
            .map_err(|e| format!("could not start sampler thread: {e}"))?;

        Ok(Self {
            shared,
            control,
            platform,
            started: Instant::now(),
            sampler: Some(sampler),
        })
    }

    fn read(&self) -> RwLockReadGuard<'_, Shared> {
        self.shared.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn dashboard(&self) -> DashboardState {
        let shared = self.read();
        DashboardState {
            config: shared.config,
            platform: self.platform.clone(),
            latest: shared.history.latest().cloned(),
            history: shared.history.points(MAX_CHART_POINTS),
            report: shared.report.clone(),
            stats: shared.stats.clone(),
            uptime_ms: self.started.elapsed().as_millis() as u64,
            engine: EngineInfo::default(),
        }
    }

    /// Applies a new interval immediately and returns the sanitized value the
    /// sampler is actually using.
    pub fn set_interval(&self, interval_ms: u64) -> u64 {
        let config = MonitorConfig {
            interval_ms,
            history_capacity: self.read().config.history_capacity,
        }
        .sanitized();

        if let Ok(mut shared) = self.shared.write() {
            shared.config.interval_ms = config.interval_ms;
            shared.stats.interval_ms = config.interval_ms;
        }
        self.control.set_interval(config.interval_ms);
        config.interval_ms
    }

    /// Stops the sampler and waits for the thread to exit.
    pub fn shutdown(&mut self) {
        self.control.stop();
        if let Some(handle) = self.sampler.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn sampler_loop<C: Collector>(
    mut collector: C,
    shared: Arc<RwLock<Shared>>,
    control: Arc<Control>,
    observer: Option<SampleObserver>,
    report_observer: Option<ReportObserver>,
) {
    let mut last_captured: Option<u64> = None;
    while control.wait_for_tick() {
        let started = Instant::now();
        let interval_ms = control.interval_ms();
        let mut sample = collector.collect();
        let micros = started.elapsed().as_micros() as u64;
        sample.interval_ms = interval_ms;
        if let Some(last) = last_captured {
            // A backwards clock and a duplicate timestamp are discontinuities
            // too, but saturating subtraction would turn them into zero. Leave
            // `gap_before_ms` empty there; the rule window also checks timestamp
            // ordering and will not join them.
            if sample.captured_at_ms > last {
                let delta = sample.captured_at_ms - last;
                if delta > interval_ms.saturating_mul(3) {
                    sample.gap_before_ms = delta;
                }
            }
        }
        last_captured = Some(sample.captured_at_ms);

        if let Some(observer) = observer.as_ref() {
            observer(sample.clone(), interval_ms);
        }

        let mut state = shared.write().unwrap_or_else(|e| e.into_inner());
        state.history.push(sample);
        let report = rules::evaluate(state.history.samples());
        let (len, capacity) = (state.history.len(), state.history.capacity());
        state.report = report.clone();
        state.stats.record(micros, len, capacity);
        drop(state);

        // Outside the lock: a slow consumer must never delay the dashboard, and
        // the notification path only enqueues a report.
        if let Some(observer) = report_observer.as_ref() {
            observer(&report, interval_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct TestCollector {
        seq: u64,
    }

    impl Collector for TestCollector {
        fn platform_info(&self) -> PlatformInfo {
            PlatformInfo {
                os_name: "Test OS".into(),
                os_version: "1".into(),
                kernel_version: "1".into(),
                host_name: "test-host".into(),
                cpu_brand: "Test CPU".into(),
                core_count: 1,
                total_memory_bytes: 1024,
            }
        }

        fn collect(&mut self) -> MetricSample {
            self.seq += 1;
            let mut sample = crate::fixtures::Scenarios::new().count(1).build().remove(0);
            sample.seq = self.seq;
            sample.captured_at_ms = 1_700_000_000_000 + self.seq * 1_000;
            sample
        }
    }

    #[test]
    fn average_tick_cost_is_a_bounded_moving_average() {
        let mut stats = SamplerStats::new(1_000, 300);
        stats.record(100, 1, 300);
        assert_eq!(stats.avg_sample_micros, 100);
        stats.record(500, 2, 300);
        assert_eq!(stats.avg_sample_micros, (100 * 4 + 500) / 5);
        assert_eq!(stats.samples_collected, 2);
        assert_eq!(stats.history_len, 2);
        assert_eq!(stats.peak_sample_micros, 500);
        stats.record(50, 3, 300);
        assert_eq!(stats.peak_sample_micros, 500, "peak must not shrink");
    }

    #[test]
    fn set_interval_is_reported_back_sanitized() {
        let mut monitor = MonitorHandle::start(MonitorConfig::default(), TestCollector::default())
            .expect("monitor");
        assert_eq!(monitor.set_interval(1), crate::config::MIN_INTERVAL_MS);
        assert_eq!(
            monitor.dashboard().config.interval_ms,
            crate::config::MIN_INTERVAL_MS
        );
        assert_eq!(monitor.set_interval(2_000), 2_000);
        monitor.shutdown();
    }

    #[test]
    fn shutdown_is_prompt_even_with_a_long_interval() {
        let mut monitor = MonitorHandle::start(
            MonitorConfig {
                interval_ms: 30_000,
                ..MonitorConfig::default()
            },
            TestCollector::default(),
        )
        .expect("monitor");
        let started = Instant::now();
        monitor.shutdown();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "shutdown took {elapsed:?}; the sampler is not interruptible"
        );
    }

    struct GapCollector {
        seq: u64,
    }

    impl Collector for GapCollector {
        fn platform_info(&self) -> PlatformInfo {
            PlatformInfo {
                os_name: "Test OS".into(),
                os_version: "1".into(),
                kernel_version: "1".into(),
                host_name: "test-host".into(),
                cpu_brand: "Test CPU".into(),
                core_count: 1,
                total_memory_bytes: 1024,
            }
        }

        fn collect(&mut self) -> MetricSample {
            self.seq += 1;
            let mut sample = crate::fixtures::Scenarios::new().count(1).build().remove(0);
            sample.seq = self.seq;
            sample.captured_at_ms =
                1_700_000_000_000 + self.seq * 500 + if self.seq == 2 { 60_000 } else { 0 };
            sample
        }
    }

    #[test]
    fn sampler_marks_a_real_elapsed_gap_and_keeps_the_interval() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = Arc::clone(&seen);
        let observer: SampleObserver = Arc::new(move |sample, interval_ms| {
            observed.lock().expect("seen").push((sample, interval_ms));
        });
        let mut monitor = MonitorHandle::start_observed(
            MonitorConfig {
                interval_ms: 500,
                ..MonitorConfig::default()
            },
            GapCollector { seq: 0 },
            Some(observer),
        )
        .expect("monitor");
        thread::sleep(Duration::from_millis(1_600));
        monitor.shutdown();

        let seen = seen.lock().expect("seen");
        assert!(seen.len() >= 2);
        assert!(seen.iter().all(|(_, interval)| *interval == 500));
        assert!(
            seen.iter()
                .any(|(sample, _)| sample.gap_before_ms >= 60_000),
            "the sampler must mark the jump: {seen:?}"
        );
        assert!(seen.iter().all(|(sample, _)| sample.interval_ms == 500));
    }

    #[test]
    fn report_observer_receives_evaluated_reports_after_the_lock_is_released() {
        let seen = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&seen);
        let report_observer: ReportObserver = Arc::new(move |report, interval_ms| {
            assert_eq!(interval_ms, 500);
            assert!(report.generated_at_ms > 0);
            observed.fetch_add(1, Ordering::Relaxed);
        });
        let mut monitor = MonitorHandle::start_observed_with_report(
            MonitorConfig {
                interval_ms: 500,
                ..MonitorConfig::default()
            },
            TestCollector::default(),
            None,
            Some(report_observer),
        )
        .expect("monitor");
        thread::sleep(Duration::from_millis(1_400));
        monitor.shutdown();
        assert!(seen.load(Ordering::Relaxed) >= 2);
    }

    #[test]
    fn observer_receives_ticks_without_becoming_the_sampler() {
        let seen = Arc::new(AtomicUsize::new(0));
        let observer_seen = Arc::clone(&seen);
        let observer: SampleObserver = Arc::new(move |_sample, interval_ms| {
            assert_eq!(interval_ms, 500);
            observer_seen.fetch_add(1, Ordering::Relaxed);
        });
        let mut monitor = MonitorHandle::start_observed(
            MonitorConfig {
                interval_ms: 500,
                ..MonitorConfig::default()
            },
            TestCollector::default(),
            Some(observer),
        )
        .expect("monitor");
        thread::sleep(Duration::from_millis(1_400));
        monitor.shutdown();
        assert!(seen.load(Ordering::Relaxed) >= 2);
    }
}
