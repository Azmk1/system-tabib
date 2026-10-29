//! Event-driven notification delivery.
//!
//! The sampler only hands a clone of the latest report to a bounded channel.
//! A separate thread evaluates the pure policy and submits to Windows, so a
//! slow or unavailable notification API can never delay collection.
//!
//! Delivery is deliberately reported as *submitted*, not seen. Windows does not
//! give an unpackaged desktop process a reliable display acknowledgement.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use doctor_core::{
    DiagnosticReport, EvaluationContext, NotificationDashboard, NotificationPermission,
    NotificationPersisted, NotificationPolicy, NotificationRequest, NotificationRuntimeStats,
};
use tauri::AppHandle;
use tauri::plugin::PermissionState;
use tauri_plugin_notification::NotificationExt;

use crate::now_ms;

/// Channel capacity of one. A report is a full snapshot, so the newest report
/// supersedes an older queued one; nothing is lost from the dashboard or the
/// diagnostic history when a notification report is dropped during a stall.
pub const REPORT_QUEUE_CAPACITY: usize = 1;

pub type Deliverer = Arc<dyn Fn(&NotificationRequest) -> Result<(), String> + Send + Sync>;

#[derive(Debug, Clone)]
pub struct ReportEvent {
    pub report: DiagnosticReport,
    pub interval_ms: u64,
}

pub struct NotificationService {
    policy: Mutex<NotificationPolicy>,
    path: PathBuf,
    permission: NotificationPermission,
    sender: SyncSender<ReportEvent>,
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
    deliverer: Deliverer,
    evaluations: AtomicU64,
    last_evaluation_micros: AtomicU64,
    peak_evaluation_micros: AtomicU64,
    submitted: AtomicU64,
    failed: AtomicU64,
    dropped_reports: AtomicU64,
}

impl NotificationService {
    /// Tauri production entry point. The only platform-specific part is the
    /// closure that submits to the OS.
    pub fn start(app: AppHandle, path: PathBuf) -> Result<Arc<Self>, String> {
        let permission = match app.notification().permission_state() {
            Ok(PermissionState::Granted) => NotificationPermission::Granted,
            Ok(PermissionState::Denied) => NotificationPermission::Denied,
            Ok(_) => NotificationPermission::Unavailable,
            Err(error) => {
                eprintln!("system-doctor: notification permission unavailable: {error}");
                NotificationPermission::Unavailable
            }
        };

        let deliver_app = app.clone();
        Self::start_with(path, permission, move |request| {
            deliver_app
                .notification()
                .builder()
                .title(request.title.clone())
                .body(request.body.clone())
                // The Windows toast is configured silent both here and in the
                // plugin-independent product policy. The OS remains the final
                // authority for notification sound.
                .sound("silent")
                .show()
                .map_err(|error| error.to_string())
        })
    }

    /// Testable constructor. The delivery closure is the only OS boundary.
    pub fn start_with(
        path: PathBuf,
        permission: NotificationPermission,
        deliverer: impl Fn(&NotificationRequest) -> Result<(), String> + Send + Sync + 'static,
    ) -> Result<Arc<Self>, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!("could not create notification state directory: {error}")
            })?;
        }
        let policy = load_policy(&path);
        let (sender, receiver) = sync_channel(REPORT_QUEUE_CAPACITY);
        let stop = Arc::new(AtomicBool::new(false));
        let service = Arc::new(Self {
            policy: Mutex::new(policy),
            path,
            permission,
            sender,
            stop: Arc::clone(&stop),
            thread: Mutex::new(None),
            deliverer: Arc::new(deliverer),
            evaluations: AtomicU64::new(0),
            last_evaluation_micros: AtomicU64::new(0),
            peak_evaluation_micros: AtomicU64::new(0),
            submitted: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            dropped_reports: AtomicU64::new(0),
        });

        let worker = Arc::clone(&service);
        let handle = thread::Builder::new()
            .name("doctor-notifications".into())
            .spawn(move || notifier_loop(worker, receiver, stop))
            .map_err(|error| format!("could not start notification thread: {error}"))?;
        *service
            .thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
        Ok(service)
    }

    /// Non-blocking hand-off from the sampler. The notification thread never
    /// runs on the sampler and a full queue only drops a report snapshot.
    pub fn enqueue(&self, report: DiagnosticReport, interval_ms: u64) {
        match self.sender.try_send(ReportEvent {
            report,
            interval_ms,
        }) {
            Ok(()) => {}
            Err(_) => {
                self.dropped_reports.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn dashboard(&self) -> NotificationDashboard {
        let policy = self
            .policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        policy.dashboard(
            self.permission,
            NotificationRuntimeStats {
                evaluations: self.evaluations.load(Ordering::Relaxed),
                last_evaluation_micros: self.last_evaluation_micros.load(Ordering::Relaxed),
                peak_evaluation_micros: self.peak_evaluation_micros.load(Ordering::Relaxed),
                submitted: self.submitted.load(Ordering::Relaxed),
                failed: self.failed.load(Ordering::Relaxed),
                queue_capacity: REPORT_QUEUE_CAPACITY,
                dropped_reports: self.dropped_reports.load(Ordering::Relaxed),
            },
        )
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<NotificationDashboard, String> {
        {
            let mut policy = self
                .policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            policy.set_enabled(enabled);
            if policy.dirty() {
                save_policy(&self.path, &policy)?;
                policy.clear_dirty();
            }
        }
        Ok(self.dashboard())
    }

    pub fn snooze(&self, minutes: u64) -> Result<NotificationDashboard, String> {
        if !(1..=24 * 60).contains(&minutes) {
            return Err("snooze must be between 1 minute and 24 hours".into());
        }
        let until = now_ms().saturating_add(minutes.saturating_mul(60_000));
        {
            let mut policy = self
                .policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            policy.snooze_until(until);
            if policy.dirty() {
                save_policy(&self.path, &policy)?;
                policy.clear_dirty();
            }
        }
        Ok(self.dashboard())
    }

    pub fn resume(&self) -> Result<NotificationDashboard, String> {
        {
            let mut policy = self
                .policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            policy.resume();
            if policy.dirty() {
                save_policy(&self.path, &policy)?;
                policy.clear_dirty();
            }
        }
        Ok(self.dashboard())
    }

    /// Stops accepting reports and waits for an in-flight delivery to finish.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self
            .thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }

    fn handle_event(&self, event: ReportEvent, mono_ms: u64) {
        let now_wall = now_ms();
        let context = EvaluationContext {
            now_wall_ms: now_wall,
            now_mono_ms: Some(mono_ms),
            interval_ms: event.interval_ms,
            permission: self.permission,
        };

        let started = Instant::now();
        let requests = {
            let mut policy = self
                .policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let requests = policy.evaluate(&event.report, context);
            if policy.dirty() {
                if let Err(error) = save_policy(&self.path, &policy) {
                    eprintln!("system-doctor: notification state write failed: {error}");
                } else {
                    policy.clear_dirty();
                }
            }
            requests
        };
        let micros = started.elapsed().as_micros() as u64;
        self.evaluations.fetch_add(1, Ordering::Relaxed);
        self.last_evaluation_micros.store(micros, Ordering::Relaxed);
        self.peak_evaluation_micros
            .fetch_max(micros, Ordering::Relaxed);

        for request in requests {
            let result = (self.deliverer)(&request);
            let mut policy = self
                .policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match result {
                Ok(()) => {
                    policy.record_submitted(&request, context);
                    self.submitted.fetch_add(1, Ordering::Relaxed);
                }
                Err(error) => {
                    policy.record_failed(&request, context, &error);
                    self.failed.fetch_add(1, Ordering::Relaxed);
                }
            }
            if policy.dirty() {
                if let Err(error) = save_policy(&self.path, &policy) {
                    eprintln!("system-doctor: notification state write failed: {error}");
                } else {
                    policy.clear_dirty();
                }
            }
        }
    }
}

fn notifier_loop(
    service: Arc<NotificationService>,
    receiver: Receiver<ReportEvent>,
    stop: Arc<AtomicBool>,
) {
    let started = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        match receiver.recv_timeout(Duration::from_millis(200)) {
            Ok(event) => service.handle_event(event, started.elapsed().as_millis() as u64),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn load_policy(path: &Path) -> NotificationPolicy {
    let Ok(bytes) = std::fs::read(path) else {
        return NotificationPolicy::default();
    };
    match serde_json::from_slice::<NotificationPersisted>(&bytes) {
        Ok(persisted) => NotificationPolicy::from_persisted(persisted),
        Err(error) => {
            eprintln!(
                "system-doctor: notification state at {} is not readable; starting fresh: {error}",
                path.display()
            );
            NotificationPolicy::default()
        }
    }
}

fn save_policy(path: &Path, policy: &NotificationPolicy) -> Result<(), String> {
    let bytes = serde_json::to_vec(&policy.persisted())
        .map_err(|error| format!("could not serialize notification state: {error}"))?;
    std::fs::write(path, bytes)
        .map_err(|error| format!("could not write {}: {error}", path.display()))
}

pub fn default_state_path() -> PathBuf {
    doctor_store::default_db_path().with_file_name("notifications.json")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use doctor_core::{Confidence, Evidence, Finding, Severity};

    use super::*;

    fn critical_report(now: u64) -> DiagnosticReport {
        DiagnosticReport::from_findings(
            now,
            20,
            20_000,
            3,
            vec![Finding {
                rule_id: "cpu.sustained_high".into(),
                severity: Severity::Critical,
                confidence: Confidence::High,
                title: "CPU sustained high".into(),
                summary: "CPU busy time stayed high.".into(),
                evidence: vec![
                    Evidence::new("CPU busy time", 99.0, "%", 95.0, ">=")
                        .with_source("test")
                        .over_window(15_000),
                ],
                limitations: vec!["one window".into()],
                recommendation: "open Processes".into(),
                direct_measurement: false,
            }],
        )
    }

    fn temp_path() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "system-doctor-notify-{}-{}.json",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn state_survives_a_service_restart() {
        let path = temp_path();
        let service =
            NotificationService::start_with(path.clone(), NotificationPermission::Granted, |_| {
                Ok(())
            })
            .expect("service");
        service.set_enabled(false).expect("disable");
        service.shutdown();

        let restarted =
            NotificationService::start_with(path.clone(), NotificationPermission::Granted, |_| {
                Ok(())
            })
            .expect("service");
        assert!(!restarted.dashboard().enabled);
        restarted.shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn shutdown_waits_for_an_in_flight_delivery_without_hanging() {
        let path = temp_path();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let service = NotificationService::start_with(
            path.clone(),
            NotificationPermission::Granted,
            move |_| {
                let _ = started_tx.send(());
                let _ = release_rx
                    .lock()
                    .expect("release")
                    .recv_timeout(Duration::from_secs(2));
                Ok(())
            },
        )
        .expect("service");

        service.enqueue(critical_report(now_ms()), 1_000);
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("delivery started");

        let shutdown = Arc::clone(&service);
        let done = Arc::new(AtomicBool::new(false));
        let done_flag = Arc::clone(&done);
        let waiter = thread::spawn(move || {
            shutdown.shutdown();
            done_flag.store(true, Ordering::Relaxed);
        });
        thread::sleep(Duration::from_millis(50));
        assert!(
            !done.load(Ordering::Relaxed),
            "shutdown must wait for the in-flight delivery, not race it"
        );
        let _ = release_tx.send(());
        waiter.join().expect("shutdown thread");
        assert!(done.load(Ordering::Relaxed));

        drop(service);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn delivery_error_is_recorded_and_the_active_finding_is_not_retried() {
        let path = temp_path();
        let service =
            NotificationService::start_with(path.clone(), NotificationPermission::Granted, |_| {
                Err("toast backend unavailable".into())
            })
            .expect("service");
        service.enqueue(critical_report(now_ms()), 1_000);

        let deadline = Instant::now() + Duration::from_secs(2);
        while service.dashboard().failed == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let dashboard = service.dashboard();
        assert_eq!(dashboard.failed, 1);
        assert!(
            dashboard
                .decisions
                .iter()
                .any(|decision| decision.reason == doctor_core::NotificationReason::DeliveryFailed)
        );

        service.enqueue(critical_report(now_ms()), 1_000);
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            service.dashboard().failed,
            1,
            "an active failure must not retry in a storm"
        );
        service.shutdown();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn queue_is_bounded_and_reports_are_dropped_when_full() {
        let path = temp_path();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let service = NotificationService::start_with(
            path.clone(),
            NotificationPermission::Granted,
            move |_| {
                let _ = started_tx.send(());
                let _ = release_rx
                    .lock()
                    .expect("release")
                    .recv_timeout(Duration::from_secs(2));
                Ok(())
            },
        )
        .expect("service");
        service.enqueue(critical_report(now_ms()), 1_000);
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("delivery started");
        // One in flight, one queued, one dropped.
        service.enqueue(critical_report(now_ms()), 1_000);
        service.enqueue(critical_report(now_ms()), 1_000);
        assert_eq!(service.dashboard().dropped_reports, 1);
        let _ = release_tx.send(());
        service.shutdown();
        let _ = std::fs::remove_file(path);
    }
}
