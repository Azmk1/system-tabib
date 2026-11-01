//! Event-driven notification delivery.
//!
//! The sampler only hands a clone of the latest report to a bounded channel.
//! A separate thread evaluates the pure policy and submits to Windows, so a
//! slow or unavailable notification API can never delay collection.
//!
//! Delivery is deliberately reported as *submitted*, not seen. Windows does not
//! give an unpackaged desktop process a reliable display acknowledgement.

use std::fs::OpenOptions;
use std::io::{self, Write};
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
            if enabled && policy.persistence_uncertain() {
                policy.prepare_recovery(now_ms());
                policy.set_enabled(true);
                match save_policy(&self.path, &policy, false) {
                    Ok(()) => {
                        policy.clear_dirty();
                        policy.mark_persistence_healthy();
                    }
                    Err(error) => {
                        policy.mark_persistence_uncertain(format!(
                            "Notification state could not be saved ({error}); delivery remains paused."
                        ));
                        return Err(error);
                    }
                }
            } else {
                policy.set_enabled(enabled);
                persist_or_lock(&self.path, &mut policy)?;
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
            persist_or_lock(&self.path, &mut policy)?;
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
            persist_or_lock(&self.path, &mut policy)?;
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
            let mut requests = policy.evaluate(&event.report, context);
            for request in &requests {
                policy.reserve_submission(request, context);
            }
            if persist_or_lock(&self.path, &mut policy).is_err() {
                // Do not deliver a request whose cooldown/rate-limit state could
                // not be persisted. The next report will record the explicit
                // persistence-uncertain decision instead of retrying the disk.
                requests.clear();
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
            if persist_or_lock(&self.path, &mut policy).is_err() {
                // A delivery already reached Windows, but no later request from
                // this batch may go out until state is safely written again.
                break;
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

fn read_policy(path: &Path) -> Result<Option<NotificationPersisted>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            format!(
                "{} is not valid notification state: {error}",
                path.display()
            )
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

fn load_policy(path: &Path) -> NotificationPolicy {
    let backup = backup_path(path);
    let primary = read_policy(path);
    let previous = read_policy(&backup);
    // A failed metadata query is not evidence of absence.
    let staging = staging_path(path).try_exists();
    let repair = repair_path(path).try_exists();
    let interrupted = !matches!(staging, Ok(false)) || !matches!(repair, Ok(false));

    match (primary, previous) {
        (Ok(Some(persisted)), _) if interrupted => {
            let detail = "An interrupted or inaccessible notification state write may have lost recent changes; delivery is paused until you re-enable notifications.";
            eprintln!("system-doctor: {detail}");
            NotificationPolicy::from_recovered(persisted, detail)
        }
        (Ok(Some(persisted)), _) => NotificationPolicy::from_persisted(persisted),
        (Err(primary_error), Ok(Some(persisted))) => {
            let detail = format!(
                "Recovered an older notification state from {}; the primary file was unreadable ({primary_error}). Delivery is paused until you re-enable notifications.",
                backup.display()
            );
            eprintln!("system-doctor: {detail}");
            NotificationPolicy::from_recovered(persisted, detail)
        }
        (Ok(None), Ok(Some(persisted))) => {
            let detail = format!(
                "Recovered an older notification state from {}; the primary file was missing. Delivery is paused until you re-enable notifications.",
                backup.display()
            );
            eprintln!("system-doctor: {detail}");
            NotificationPolicy::from_recovered(persisted, detail)
        }
        (Err(error), _) => {
            let detail = format!(
                "Notification state is unreadable ({error}); delivery is paused until you re-enable notifications."
            );
            eprintln!("system-doctor: {detail}");
            NotificationPolicy::from_uncertain(detail)
        }
        (Ok(None), Err(error)) => {
            let detail = format!(
                "Notification state appears to have been lost ({error}); delivery is paused until you re-enable notifications."
            );
            eprintln!("system-doctor: {detail}");
            NotificationPolicy::from_uncertain(detail)
        }
        (Ok(None), Ok(None)) if interrupted => {
            let detail = "Notification state may have been lost during a write; delivery is paused until you re-enable notifications.".to_string();
            eprintln!("system-doctor: {detail}");
            NotificationPolicy::from_uncertain(detail)
        }
        (Ok(None), Ok(None)) => NotificationPolicy::default(),
    }
}

fn persist_or_lock(path: &Path, policy: &mut NotificationPolicy) -> Result<(), String> {
    if policy.persistence_uncertain() {
        return Err("notification persistence requires explicit recovery".into());
    }
    if !policy.dirty() {
        return Ok(());
    }
    let rotate_backup = !policy.recovered();
    match save_policy(path, policy, rotate_backup) {
        Ok(()) => {
            policy.clear_dirty();
            policy.mark_persistence_healthy();
            Ok(())
        }
        Err(error) => {
            let detail = format!(
                "Notification state could not be saved ({error}); delivery is paused until you re-enable notifications."
            );
            eprintln!("system-doctor: {detail}");
            policy.mark_persistence_uncertain(detail);
            Err(error)
        }
    }
}

fn save_policy(
    path: &Path,
    policy: &NotificationPolicy,
    rotate_backup: bool,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(&policy.persisted())
        .map_err(|error| format!("could not serialize notification state: {error}"))?;
    let temp = if rotate_backup {
        staging_path(path)
    } else {
        repair_path(path)
    };
    let backup = rotate_backup.then(|| backup_path(path));
    let write_result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        if !rotate_backup {
            match std::fs::remove_file(staging_path(path)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        replace_state(&temp, path, backup.as_deref())?;
        sync_parent(path);
        Ok(())
    })();
    if let Err(error) = write_result {
        // Keep the staging file as evidence if replacement left no primary.
        return Err(format!("could not write {}: {error}", path.display()));
    }
    Ok(())
}

fn staging_path(path: &Path) -> PathBuf {
    sibling_path(path, ".tmp")
}

fn backup_path(path: &Path) -> PathBuf {
    sibling_path(path, ".bak")
}

fn repair_path(path: &Path) -> PathBuf {
    sibling_path(path, ".repair")
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(windows)]
fn replace_state(temp: &Path, destination: &Path, backup: Option<&Path>) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW,
    };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    let destination_exists = destination.try_exists()?;
    let temp = wide(temp);
    let destination = wide(destination);
    let backup = backup.map(wide);
    let backup_ptr = backup
        .as_ref()
        .map_or(std::ptr::null(), |value| value.as_ptr());
    let ok = unsafe {
        if destination_exists {
            // Preserve a backup; Windows can move the original there even on
            // certain failures, so recovery treats an absent primary as uncertain.
            ReplaceFileW(
                destination.as_ptr(),
                temp.as_ptr(),
                backup_ptr,
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        } else {
            MoveFileExW(temp.as_ptr(), destination.as_ptr(), MOVEFILE_WRITE_THROUGH)
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_state(temp: &Path, destination: &Path, backup: Option<&Path>) -> io::Result<()> {
    if destination.try_exists()? {
        if let Some(backup) = backup {
            std::fs::copy(destination, backup)?;
        }
    }
    std::fs::rename(temp, destination)
}

fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if let Ok(directory) = std::fs::File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub fn default_state_path() -> PathBuf {
    doctor_store::default_db_path().with_file_name("notifications.json")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use doctor_core::{
        Confidence, Evidence, Finding, NotificationDelivery, NotificationPersisted,
        NotificationReason, NotificationSettings, NotificationState, Severity,
    };

    use super::*;

    fn critical_report(now: u64) -> DiagnosticReport {
        critical_report_for(now, "cpu.sustained_high")
    }

    fn critical_report_for(now: u64, rule_id: &str) -> DiagnosticReport {
        DiagnosticReport::from_findings(
            now,
            20,
            20_000,
            3,
            vec![Finding {
                rule_id: rule_id.into(),
                severity: Severity::Critical,
                confidence: Confidence::High,
                title: format!("{rule_id} title"),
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

    fn cleanup(path: &Path) {
        for candidate in [
            path.to_path_buf(),
            backup_path(path),
            staging_path(path),
            repair_path(path),
        ] {
            if candidate.is_dir() {
                std::fs::remove_dir(&candidate).expect("empty test obstruction");
            } else if candidate.exists() {
                std::fs::remove_file(&candidate).expect("test state file");
            }
        }
    }

    fn persisted_with(
        enabled: bool,
        snoozed_until_ms: Option<u64>,
        deliveries: Vec<NotificationDelivery>,
    ) -> NotificationPersisted {
        NotificationPersisted {
            settings: NotificationSettings {
                enabled,
                snoozed_until_ms,
            },
            state: NotificationState {
                deliveries,
                active_keys: Vec::new(),
                decisions: Vec::new(),
            },
        }
    }

    fn delivery(rule_id: &str, wall_ms: u64) -> NotificationDelivery {
        NotificationDelivery {
            rule_id: rule_id.into(),
            key: rule_id.into(),
            wall_ms,
            mono_ms: None,
        }
    }

    fn write_json(path: &Path, value: &NotificationPersisted) {
        std::fs::write(path, serde_json::to_vec(value).expect("json")).expect("write state");
    }

    fn temp_path() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "system-doctor-notify-{}-{}-{}",
            std::process::id(),
            now_ms(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).expect("new exclusive notification fixture");
        directory.join("policy.json")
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

    fn eval_ctx(wall_ms: u64) -> EvaluationContext {
        EvaluationContext {
            now_wall_ms: wall_ms,
            now_mono_ms: None,
            interval_ms: 1_000,
            permission: NotificationPermission::Granted,
        }
    }

    #[test]
    fn atomic_save_rotates_a_valid_primary_into_the_backup() {
        let path = temp_path();
        cleanup(&path);
        let mut first = NotificationPolicy::default();
        first.set_enabled(false);
        save_policy(&path, &first, true).expect("first save");
        assert!(!backup_path(&path).exists());

        let mut second = NotificationPolicy::default();
        second.snooze_until(123);
        save_policy(&path, &second, true).expect("second save");

        // A third save exercises ReplaceFileW with an existing backup file.
        let mut third = NotificationPolicy::default();
        third.set_enabled(false);
        save_policy(&path, &third, true).expect("third save");

        let primary = read_policy(&path).expect("primary").expect("present");
        assert!(!primary.settings.enabled);
        let backup = read_policy(&backup_path(&path))
            .expect("backup")
            .expect("present");
        assert!(backup.settings.enabled);
        assert_eq!(backup.settings.snoozed_until_ms, Some(123));
        cleanup(&path);
    }

    #[test]
    fn corrupt_primary_recovers_backup_but_remains_paused() {
        let path = temp_path();
        cleanup(&path);
        let mut old = NotificationPolicy::default();
        old.set_enabled(false);
        save_policy(&path, &old, true).expect("old primary");
        let mut newer = NotificationPolicy::default();
        newer.snooze_until(999);
        save_policy(&path, &newer, true).expect("new primary");

        std::fs::write(&path, b"{ this is not json").expect("corrupt primary");
        let mut recovered = load_policy(&path);
        assert!(recovered.recovered());
        assert!(!recovered.settings().enabled);
        assert!(recovered.persistence_uncertain());
        assert!(!recovered.dirty());
        assert!(
            recovered
                .dashboard(
                    NotificationPermission::Granted,
                    NotificationRuntimeStats::default()
                )
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("Recovered"))
        );

        assert!(persist_or_lock(&path, &mut recovered).is_err());
        assert!(read_policy(&path).is_err());
        let backup = read_policy(&backup_path(&path))
            .expect("backup")
            .expect("still valid");
        assert!(!backup.settings.enabled);
        cleanup(&path);
    }

    #[test]
    fn missing_primary_recovers_from_the_backup() {
        let path = temp_path();
        cleanup(&path);
        let old = persisted_with(false, None, Vec::new());
        write_json(&backup_path(&path), &old);
        let policy = load_policy(&path);
        assert!(policy.recovered());
        assert!(!policy.settings().enabled);
        assert!(
            policy
                .dashboard(
                    NotificationPermission::Granted,
                    NotificationRuntimeStats::default()
                )
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("missing"))
        );
        cleanup(&path);
    }

    #[test]
    fn damaged_state_without_backup_is_conservative() {
        let path = temp_path();
        cleanup(&path);
        std::fs::write(&path, b"{ broken").expect("write corrupt state");
        let policy = load_policy(&path);
        assert!(policy.persistence_uncertain());
        assert!(!policy.settings().enabled);
        assert!(
            policy
                .dashboard(
                    NotificationPermission::Granted,
                    NotificationRuntimeStats::default()
                )
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("unreadable"))
        );
        cleanup(&path);
    }

    #[test]
    fn a_leftover_temp_file_is_treated_as_an_interrupted_first_write() {
        let path = temp_path();
        cleanup(&path);
        std::fs::write(staging_path(&path), b"{\"settings\":").expect("partial temp");
        let policy = load_policy(&path);
        assert!(policy.persistence_uncertain());
        assert!(
            policy
                .dashboard(
                    NotificationPermission::Granted,
                    NotificationRuntimeStats::default()
                )
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("during a write"))
        );
        cleanup(&path);
    }

    #[test]
    fn a_temp_file_left_before_replacement_pauses_a_valid_primary() {
        let path = temp_path();
        cleanup(&path);
        let mut policy = NotificationPolicy::default();
        policy.snooze_until(321);
        save_policy(&path, &policy, true).expect("primary");
        std::fs::write(staging_path(&path), b"not valid json").expect("leftover temp");
        let loaded = load_policy(&path);
        assert!(loaded.persistence_uncertain());
        assert!(loaded.recovered());
        assert!(!loaded.settings().enabled);
        assert_eq!(loaded.settings().snoozed_until_ms, Some(321));
        cleanup(&path);
    }

    #[test]
    fn interrupted_repair_stays_paused_and_successful_repair_clears_staging() {
        let path = temp_path();
        let mut primary = NotificationPolicy::default();
        primary.snooze_until(321);
        save_policy(&path, &primary, true).unwrap();
        std::fs::write(staging_path(&path), b"incomplete").unwrap();
        std::fs::write(repair_path(&path), b"incomplete recovery").unwrap();
        assert!(load_policy(&path).persistence_uncertain());
        let service =
            NotificationService::start_with(path.clone(), NotificationPermission::Granted, |_| {
                Ok(())
            })
            .unwrap();
        service.set_enabled(true).unwrap();
        service.shutdown();
        assert!(!staging_path(&path).exists());
        assert!(!repair_path(&path).exists());
        let loaded = load_policy(&path);
        assert!(!loaded.persistence_uncertain());
        assert_eq!(loaded.settings().snoozed_until_ms, Some(321));
        cleanup(&path);
    }

    #[test]
    fn a_failed_replacement_leaves_the_previous_primary_in_place() {
        let path = temp_path();
        cleanup(&path);
        let mut old = NotificationPolicy::default();
        old.set_enabled(false);
        save_policy(&path, &old, true).expect("old primary");
        std::fs::create_dir_all(backup_path(&path)).expect("backup obstruction");

        let mut newer = NotificationPolicy::default();
        newer.snooze_until(777);
        assert!(
            save_policy(&path, &newer, true).is_err(),
            "an obstructed backup path must fail the replacement"
        );
        let primary = read_policy(&path).expect("primary").expect("preserved");
        assert!(!primary.settings.enabled);
        assert_ne!(primary.settings.snoozed_until_ms, Some(777));
        cleanup(&path);
    }

    #[test]
    fn cooldown_global_limit_and_snooze_survive_restart() {
        let path = temp_path();
        cleanup(&path);
        let now = now_ms();

        let cooldown = persisted_with(true, None, vec![delivery("cpu.sustained_high", now)]);
        write_json(&path, &cooldown);
        let mut loaded = load_policy(&path);
        assert!(
            loaded
                .evaluate(&critical_report(now + 1_000), eval_ctx(now + 1_000))
                .is_empty()
        );
        assert!(
            loaded
                .decisions()
                .iter()
                .any(|decision| decision.reason == NotificationReason::CooldownActive)
        );

        let global = persisted_with(
            true,
            None,
            (0..5)
                .map(|index| delivery(&format!("rule.{index}"), now))
                .collect(),
        );
        write_json(&path, &global);
        let mut loaded = load_policy(&path);
        assert!(
            loaded
                .evaluate(
                    &critical_report_for(now + 1_000, "memory.sustained_high"),
                    eval_ctx(now + 1_000)
                )
                .is_empty()
        );
        assert!(
            loaded
                .decisions()
                .iter()
                .any(|decision| decision.reason == NotificationReason::GlobalRateLimit)
        );

        let snoozed = persisted_with(true, Some(now + 60_000), Vec::new());
        write_json(&path, &snoozed);
        let mut loaded = load_policy(&path);
        assert!(loaded.settings().snoozed_until_ms.is_some());
        assert!(
            loaded
                .evaluate(&critical_report(now + 1_000), eval_ctx(now + 1_000))
                .is_empty()
        );
        assert!(
            loaded
                .decisions()
                .iter()
                .any(|decision| decision.reason == NotificationReason::Snoozed)
        );
        cleanup(&path);
    }

    #[test]
    fn corrupt_state_at_startup_pauses_delivery_until_an_explicit_repair() {
        let path = temp_path();
        cleanup(&path);
        std::fs::write(&path, b"{ broken").expect("corrupt state");
        let delivered = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&delivered);
        let service = NotificationService::start_with(
            path.clone(),
            NotificationPermission::Granted,
            move |_| {
                count.fetch_add(1, Ordering::Relaxed);
                Ok(())
            },
        )
        .expect("service");
        let dashboard = service.dashboard();
        assert!(!dashboard.enabled);
        assert!(
            dashboard
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("unreadable"))
        );

        service.enqueue(critical_report(now_ms()), 1_000);
        thread::sleep(Duration::from_millis(300));
        assert_eq!(delivered.load(Ordering::Relaxed), 0);
        assert!(
            service
                .dashboard()
                .decisions
                .iter()
                .any(|decision| decision.reason == NotificationReason::PersistenceUncertain)
        );

        service.set_enabled(true).expect("explicit repair");
        assert!(service.dashboard().enabled);
        assert!(service.dashboard().detail.is_none());
        assert!(read_policy(&path).expect("read").is_some());
        service.shutdown();
        cleanup(&path);
    }

    #[test]
    fn submission_reservation_is_persisted_before_the_os_call() {
        let path = temp_path();
        let observed_path = path.clone();
        let (tx, rx) = mpsc::channel();
        let service = NotificationService::start_with(
            path.clone(),
            NotificationPermission::Granted,
            move |_| {
                let saved = read_policy(&observed_path).unwrap().unwrap();
                tx.send(saved).unwrap();
                Ok(())
            },
        )
        .unwrap();
        service.enqueue(critical_report(now_ms()), 1_000);
        let saved = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(saved.state.deliveries.len(), 1);
        assert!(
            saved
                .state
                .active_keys
                .contains(&"cpu.sustained_high".to_string())
        );
        // This is the state a restart sees if the process crashes inside the OS call.
        let mut restarted = NotificationPolicy::from_persisted(saved);
        let now = now_ms();
        assert!(
            restarted
                .evaluate(&critical_report(now), eval_ctx(now))
                .is_empty()
        );
        service.shutdown();
        cleanup(&path);
    }

    #[test]
    fn explicit_recovery_reserves_the_global_limit_across_restart() {
        let path = temp_path();
        std::fs::write(&path, b"invalid").unwrap();
        let service =
            NotificationService::start_with(path.clone(), NotificationPermission::Granted, |_| {
                Ok(())
            })
            .unwrap();
        assert!(!service.dashboard().enabled);
        service.set_enabled(true).unwrap();
        service.shutdown();
        let mut restarted = load_policy(&path);
        let now = now_ms();
        assert!(
            restarted
                .evaluate(&critical_report(now), eval_ctx(now))
                .is_empty()
        );
        assert!(
            restarted
                .decisions()
                .iter()
                .any(|d| d.reason == NotificationReason::GlobalRateLimit)
        );
        cleanup(&path);
    }

    #[test]
    fn concurrent_controls_and_report_do_not_lose_persisted_settings() {
        let path = temp_path();
        let service =
            NotificationService::start_with(path.clone(), NotificationPermission::Granted, |_| {
                Ok(())
            })
            .unwrap();
        let a = Arc::clone(&service);
        let b = Arc::clone(&service);
        let first = thread::spawn(move || a.snooze(30).unwrap());
        let second = thread::spawn(move || b.set_enabled(false).unwrap());
        service.enqueue(critical_report(now_ms()), 1_000);
        first.join().unwrap();
        second.join().unwrap();
        service.shutdown();
        let saved = read_policy(&path).unwrap().unwrap();
        assert!(!saved.settings.enabled);
        assert!(saved.settings.snoozed_until_ms.is_some());
        cleanup(&path);
    }

    #[test]
    fn failed_state_write_blocks_delivery_and_preserves_the_prior_file() {
        let path = temp_path();
        let old = persisted_with(false, Some(123), Vec::new());
        write_json(&path, &old);
        std::fs::create_dir(staging_path(&path)).unwrap();
        let delivered = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&delivered);
        let service = NotificationService::start_with(
            path.clone(),
            NotificationPermission::Granted,
            move |_| {
                count.fetch_add(1, Ordering::Relaxed);
                Ok(())
            },
        )
        .unwrap();
        // The obstructing staging path itself is treated as an interrupted write.
        assert!(!service.dashboard().enabled);
        assert!(service.set_enabled(true).is_err());
        service.enqueue(critical_report(now_ms()), 1_000);
        thread::sleep(Duration::from_millis(250));
        assert_eq!(delivered.load(Ordering::Relaxed), 0);
        assert_eq!(read_policy(&path).unwrap().unwrap(), old);
        service.shutdown();
        cleanup(&path);
    }

    #[test]
    fn settings_change_persists_while_a_delivery_is_in_flight_and_after_shutdown() {
        let path = temp_path();
        cleanup(&path);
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
        service.set_enabled(false).expect("disable during delivery");
        let _ = release_tx.send(());
        service.shutdown();

        let restarted =
            NotificationService::start_with(path.clone(), NotificationPermission::Granted, |_| {
                Ok(())
            })
            .expect("restart");
        assert!(!restarted.dashboard().enabled);
        restarted.shutdown();
        cleanup(&path);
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
