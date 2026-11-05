//! Desktop shell: lifecycle, tray and the typed IPC boundary.
//!
//! The dashboard is an *optional* window. Closing it destroys the WebView (so
//! WebView2's process group can exit) while the sampler keeps running in the
//! tray process. Quit is a separate, explicit operation.
//!
//! Phase 1 now persists telemetry through `doctor-store`; the sampler still
//! knows nothing about SQLite. Process metrics come from a separate read-only
//! adapter and are never persisted. Security checks and remediation are
//! deliberately absent. The env-gated status file is measurement tooling, not
//! product code, and is marked `spike:` below.

// A release binary without this feature still loads `build.devUrl`; require the
// feature explicitly so a plain cargo release cannot be mistaken for a
// distributable build. `npm run build:release` enables it.
#[cfg(all(not(debug_assertions), not(feature = "custom-protocol")))]
compile_error!(
    "release builds must enable `custom-protocol`; use `npm run build:release` or `cargo build --release --features custom-protocol`"
);

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cleanup::{CleanupService, PurgeSelection};
use doctor_core::cleanup::{CleanupDashboard, CleanupPreview, QuarantineInventory};
use doctor_core::investigation::InvestigationDashboard;
use doctor_core::performance::{PerformanceInput, analyze as analyze_performance};
use doctor_core::purge::{PurgeDashboard, PurgePreview};
use doctor_core::storage::{ScanResult, ScanState, StorageStatus};
use doctor_core::storage_plan::{
    PlanValidation, RevalidationRecord, StoragePlan, StoragePlanRequest, build_storage_plan,
    validate_storage_plan_json,
};
#[cfg(debug_assertions)]
use doctor_core::{Confidence, Evidence, Finding, Severity};
use doctor_core::{
    DashboardState, DiagnosticReport, MonitorConfig, MonitorHandle, NotificationDashboard,
    PerformanceReport, ProcessDashboard, ProcessMonitorConfig, ProcessMonitorHandle,
    ProcessObserver, ReportObserver, SampleObserver,
};
use doctor_platform::{
    PlatformProcessCollector, StartupReport, StorageScanHandle, SysCollector, performance_context,
    revalidate_candidate, startup_inventory,
};
use doctor_store::{StoreConfig, StoreHandle, StoreState, StoreStatus, default_db_path, start};
use notifications::{NotificationService, default_state_path};
use serde::Serialize;
use tauri::{
    AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

mod cleanup;
mod investigation;
mod notifications;

use investigation::InvestigationService;

/// Either a running monitor or the reason it could not start.
struct MonitorSlot {
    handle: Option<MonitorHandle>,
    startup_error: Option<String>,
}

impl MonitorSlot {
    fn stopped() -> Self {
        Self {
            handle: None,
            startup_error: Some("the monitoring service is not running".into()),
        }
    }
}

struct ProcessSlot {
    handle: Option<ProcessMonitorHandle>,
    startup_error: Option<String>,
}

impl ProcessSlot {
    fn stopped() -> Self {
        Self {
            handle: None,
            startup_error: Some("the process sampler is not running".into()),
        }
    }
}

struct AppState {
    monitor: Mutex<MonitorSlot>,
    processes: Mutex<ProcessSlot>,
    store: Mutex<Option<StoreHandle>>,
    notifications: Mutex<Option<Arc<NotificationService>>>,
    storage: Mutex<Option<StorageScanHandle>>,
    startup_cancel: Mutex<Option<Arc<AtomicBool>>>,
    startup_report: Mutex<Option<StartupReport>>,
}

impl AppState {
    fn lock(&self) -> std::sync::MutexGuard<'_, MonitorSlot> {
        self.monitor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_processes(&self) -> std::sync::MutexGuard<'_, ProcessSlot> {
        self.processes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_store(&self) -> std::sync::MutexGuard<'_, Option<StoreHandle>> {
        self.store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_notifications(&self) -> std::sync::MutexGuard<'_, Option<Arc<NotificationService>>> {
        self.notifications
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_storage(&self) -> std::sync::MutexGuard<'_, Option<StorageScanHandle>> {
        self.storage
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportedPlan {
    path: String,
    bytes: usize,
    generated_at_unix_ms: u64,
}

#[derive(Serialize)]
struct DashboardPayload {
    #[serde(flatten)]
    state: DashboardState,
    store: StoreStatus,
    processes: ProcessDashboard,
    notifications: NotificationDashboard,
    investigation: InvestigationDashboard,
}

#[tauri::command]
fn get_dashboard_state(
    state: State<'_, AppState>,
    investigation: State<'_, Arc<InvestigationService>>,
) -> Result<DashboardPayload, String> {
    let dashboard = {
        let slot = state.lock();
        match &slot.handle {
            Some(handle) => handle.dashboard(),
            None => {
                return Err(slot
                    .startup_error
                    .clone()
                    .unwrap_or_else(|| "the monitoring service is not running".into()));
            }
        }
    };

    let processes = {
        let slot = state.lock_processes();
        match &slot.handle {
            Some(handle) => handle.dashboard(),
            None => ProcessDashboard::unavailable(
                slot.startup_error
                    .clone()
                    .unwrap_or_else(|| "the process sampler is not running".into()),
            ),
        }
    };

    let notifications = match state.lock_notifications().as_ref() {
        Some(service) => service.dashboard(),
        None => NotificationDashboard::unavailable(
            "the notification service is not running; monitoring continues",
        ),
    };

    // Snapshot only: the writer thread owns the connection, so this command
    // never touches SQLite on the UI thread.
    let snapshot = state.lock_store().as_ref().map(StoreHandle::snapshot);
    let (history, store) = match snapshot {
        Some(snapshot) if snapshot.status.state != StoreState::Unavailable => {
            (snapshot.history, snapshot.status)
        }
        Some(snapshot) => (dashboard.history.clone(), snapshot.status),
        None => (
            dashboard.history.clone(),
            StoreStatus {
                state: StoreState::Unavailable,
                message: Some("history store was not initialised".into()),
                path: String::new(),
                rows: 0,
                oldest_ms: None,
                db_bytes: 0,
                main_db_bytes: 0,
                wal_bytes: 0,
                pending: 0,
                peak_pending: 0,
                queue_capacity: 0,
                dropped: 0,
                clock_rejected: 0,
                last_flush_ms: None,
                flush_count: 0,
                last_flush_micros: 0,
                avg_flush_micros: 0,
                peak_flush_micros: 0,
                retention_ms: doctor_store::RETENTION_MS,
            },
        ),
    };

    Ok(DashboardPayload {
        state: DashboardState {
            history,
            ..dashboard
        },
        store,
        processes,
        notifications,
        investigation: investigation.dashboard(),
    })
}

#[tauri::command]
async fn inspect_startup(state: State<'_, AppState>) -> Result<StartupReport, String> {
    let (collection, dashboard) = {
        let slot = state.lock_processes();
        let monitor = slot
            .handle
            .as_ref()
            .ok_or("process monitor is unavailable")?;
        monitor.investigation_snapshot()
    };
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut active = state
            .startup_cancel
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if active.is_some() {
            return Err("startup inventory already running".into());
        }
        *active = Some(Arc::clone(&cancel));
    }
    let worker_cancel = Arc::clone(&cancel);
    let result = tauri::async_runtime::spawn_blocking(move || {
        startup_inventory(collection, dashboard, &worker_cancel)
    })
    .await;
    let mut active = state
        .startup_cancel
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if active
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, &cancel))
    {
        *active = None;
    }
    let report = result.map_err(|e| format!("startup inventory worker failed: {e}"))?;
    *state
        .startup_report
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(report.clone());
    Ok(report)
}

/// On-demand performance analysis from the existing snapshots. This starts no
/// collector and reads no OS data itself: it correlates the current process
/// sample, the existing system history, and the cached startup inventory.
#[tauri::command]
fn inspect_performance(state: State<'_, AppState>) -> Result<PerformanceReport, String> {
    let (collection, process_dashboard) = {
        let slot = state.lock_processes();
        let monitor = slot
            .handle
            .as_ref()
            .ok_or("process monitor is unavailable")?;
        monitor.investigation_snapshot()
    };
    let (cpu, system_history, core_count) = {
        let slot = state.lock();
        match &slot.handle {
            Some(handle) => {
                let dashboard = handle.dashboard();
                (
                    dashboard.latest.as_ref().map(|sample| sample.cpu.clone()),
                    dashboard.history,
                    dashboard.platform.core_count.max(1) as u32,
                )
            }
            None => (
                None,
                Vec::new(),
                std::thread::available_parallelism().map_or(1, |value| value.get() as u32),
            ),
        }
    };
    let sampled_at_ms = collection
        .as_ref()
        .map_or(process_dashboard.sampled_at_ms, |collection| {
            collection.captured_at_ms
        });
    let (processes, memory, denied) = match collection {
        Some(collection) => (
            collection.processes,
            collection.memory,
            collection.denied_count,
        ),
        None => (
            process_dashboard.processes.clone(),
            process_dashboard.memory.clone(),
            process_dashboard.denied_count,
        ),
    };
    let startup = state
        .startup_report
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(performance_context);

    Ok(analyze_performance(PerformanceInput {
        captured_at_ms: now_ms(),
        logical_cores: core_count,
        cpu,
        memory,
        system_history,
        processes,
        tracked_processes: process_dashboard.processes,
        process_report: process_dashboard.report,
        process_interval_ms: process_dashboard.interval_ms,
        process_sampled_at_ms: sampled_at_ms,
        process_denied_count: denied,
        startup,
    }))
}

#[tauri::command]
fn start_investigation(
    service: State<'_, Arc<InvestigationService>>,
) -> Result<InvestigationDashboard, String> {
    service.start()
}

#[tauri::command]
fn mark_slowdown(
    service: State<'_, Arc<InvestigationService>>,
) -> Result<InvestigationDashboard, String> {
    service.mark_slowdown()
}

#[tauri::command]
fn end_investigation(
    service: State<'_, Arc<InvestigationService>>,
) -> Result<InvestigationDashboard, String> {
    service.end()
}

#[tauri::command]
fn cancel_investigation(
    service: State<'_, Arc<InvestigationService>>,
) -> Result<InvestigationDashboard, String> {
    service.cancel()
}

#[tauri::command]
fn cancel_startup_inventory(state: State<'_, AppState>) {
    if let Some(cancel) = state
        .startup_cancel
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
    {
        cancel.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
fn set_notifications_enabled(
    enabled: bool,
    state: State<'_, AppState>,
) -> Result<NotificationDashboard, String> {
    let service = state
        .lock_notifications()
        .as_ref()
        .cloned()
        .ok_or_else(|| "the notification service is not running".to_string())?;
    service.set_enabled(enabled)
}

#[tauri::command]
fn snooze_notifications(
    minutes: u64,
    state: State<'_, AppState>,
) -> Result<NotificationDashboard, String> {
    let service = state
        .lock_notifications()
        .as_ref()
        .cloned()
        .ok_or_else(|| "the notification service is not running".to_string())?;
    service.snooze(minutes)
}

#[tauri::command]
fn resume_notifications(state: State<'_, AppState>) -> Result<NotificationDashboard, String> {
    let service = state
        .lock_notifications()
        .as_ref()
        .cloned()
        .ok_or_else(|| "the notification service is not running".to_string())?;
    service.resume()
}

#[tauri::command]
fn start_storage_scan(
    root: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<StorageStatus, String> {
    if let Some(service) = app.try_state::<CleanupService>() {
        service.invalidate_preview();
    }
    let mut slot = state.lock_storage();
    if slot.as_ref().is_some_and(StorageScanHandle::is_running) {
        return Err("a storage scan is already running".into());
    }
    let handle = StorageScanHandle::start(PathBuf::from(root))?;
    let status = handle.status();
    *slot = Some(handle);
    Ok(status)
}

#[tauri::command]
fn storage_scan_status(state: State<'_, AppState>) -> StorageStatus {
    state
        .lock_storage()
        .as_ref()
        .map(StorageScanHandle::status)
        .unwrap_or_default()
}

#[tauri::command]
fn cancel_storage_scan(state: State<'_, AppState>) -> StorageStatus {
    match state.lock_storage().as_ref() {
        Some(handle) => {
            handle.cancel();
            handle.status()
        }
        None => StorageStatus::default(),
    }
}

fn latest_terminal_scan(state: &AppState) -> Result<(PathBuf, ScanResult), String> {
    let slot = state.lock_storage();
    let handle = slot
        .as_ref()
        .ok_or_else(|| "no storage scan has run yet".to_string())?;
    let status = handle.status();
    if status.progress.state == ScanState::Running {
        return Err("wait for the storage scan to finish before using its result".into());
    }
    let result = status
        .result
        .ok_or_else(|| "the storage scan has no result".to_string())?;
    let root = PathBuf::from(&result.root);
    Ok((root, result))
}

#[tauri::command]
fn preview_storage_plan(
    request: StoragePlanRequest,
    state: State<'_, AppState>,
) -> Result<StoragePlan, String> {
    let (_, result) = latest_terminal_scan(state.inner())?;
    build_storage_plan(&result, &request, now_ms(), env!("CARGO_PKG_VERSION"))
}

#[tauri::command]
fn export_storage_plan(
    request: StoragePlanRequest,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ExportedPlan, String> {
    let (_, result) = latest_terminal_scan(state.inner())?;
    let generated_at_unix_ms = now_ms();
    let plan = build_storage_plan(
        &result,
        &request,
        generated_at_unix_ms,
        env!("CARGO_PKG_VERSION"),
    )?;
    let bytes = serde_json::to_vec_pretty(&plan)
        .map_err(|error| format!("could not serialize the plan: {error}"))?;
    let base = app
        .path()
        .app_local_data_dir()
        .map_err(|error| format!("the plan directory is unavailable: {error}"))?;
    let directory = base.join("plans");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    let path = write_plan_file(&directory, generated_at_unix_ms, &bytes)?;
    Ok(ExportedPlan {
        path: path.display().to_string(),
        bytes: bytes.len(),
        generated_at_unix_ms,
    })
}

#[tauri::command]
fn validate_storage_plan(json: String) -> PlanValidation {
    validate_storage_plan_json(&json, now_ms())
}

#[tauri::command]
async fn preview_storage_cleanup(
    paths: Vec<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CleanupPreview, String> {
    let (root, result) = latest_terminal_scan(state.inner())?;
    let service = app.state::<CleanupService>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || service.preview(&root, &result, paths, now_ms()))
        .await
        .map_err(|error| format!("the cleanup preview worker failed: {error}"))?
}

#[tauri::command]
fn execute_storage_cleanup(
    preview_id: String,
    confirmed: bool,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CleanupDashboard, String> {
    let (_, result) = latest_terminal_scan(state.inner())?;
    let service = app.state::<CleanupService>().inner().clone();
    service.execute(&preview_id, confirmed, &result, now_ms())
}

#[tauri::command]
fn storage_cleanup_status(app: AppHandle) -> CleanupDashboard {
    app.state::<CleanupService>().status()
}

#[tauri::command]
fn cancel_storage_cleanup(app: AppHandle) -> CleanupDashboard {
    app.state::<CleanupService>().cancel()
}

#[tauri::command]
fn quarantine_inventory(app: AppHandle) -> Result<QuarantineInventory, String> {
    app.state::<CleanupService>().inventory()
}

#[tauri::command]
fn preview_permanent_purge(
    selection: Vec<PurgeSelection>,
    app: AppHandle,
) -> Result<PurgePreview, String> {
    app.state::<CleanupService>()
        .purge_preview(selection, now_ms())
}

#[tauri::command]
fn execute_permanent_purge(
    preview_id: String,
    authorization_token: String,
    acknowledgement: String,
    confirmed: bool,
    app: AppHandle,
) -> Result<PurgeDashboard, String> {
    app.state::<CleanupService>().purge_execute(
        &preview_id,
        &authorization_token,
        &acknowledgement,
        confirmed,
        now_ms(),
    )
}

#[tauri::command]
fn purge_status(app: AppHandle) -> PurgeDashboard {
    app.state::<CleanupService>().purge_status()
}

#[tauri::command]
fn cancel_purge(app: AppHandle) -> PurgeDashboard {
    app.state::<CleanupService>().cancel_purge()
}

#[tauri::command]
fn restore_storage_cleanup_target(
    operation_id: String,
    path: String,
    confirmed: bool,
    app: AppHandle,
) -> Result<CleanupDashboard, String> {
    // A restore is one identity-checked handle rename. Keeping it synchronous
    // means application shutdown cannot race a background restore that the
    // journal has already marked as in progress.
    app.state::<CleanupService>()
        .restore(&operation_id, &path, confirmed, now_ms())
}

#[tauri::command]
async fn revalidate_storage_candidates(
    paths: Vec<String>,
    state: State<'_, AppState>,
) -> Result<Vec<RevalidationRecord>, String> {
    const MAX_REVALIDATE: usize = 50;
    if paths.len() > MAX_REVALIDATE {
        return Err(format!(
            "revalidate at most {MAX_REVALIDATE} candidates at a time"
        ));
    }
    // Take an owned copy of the scan before leaving the caller's thread. The
    // revalidation walk itself runs on Tauri's blocking pool so a slow
    // directory cannot hold up the dashboard or the tray event loop.
    let (root, result) = latest_terminal_scan(state.inner())?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut seen = std::collections::HashSet::new();
        let mut records = Vec::with_capacity(paths.len());
        let deadline = Instant::now() + Duration::from_secs(45);
        for path in paths {
            if !seen.insert(path.clone()) {
                return Err(format!("'{path}' was requested more than once"));
            }
            let candidate = result
                .candidates
                .iter()
                .find(|candidate| candidate.path == path)
                .ok_or_else(|| format!("'{path}' is not a candidate from this scan"))?;
            if Instant::now() >= deadline {
                records.push(RevalidationRecord {
                    path: candidate.path.clone(),
                    checked_at_unix_ms: now_ms(),
                    status: doctor_core::storage_plan::RevalidationStatus::NotChecked,
                    identity_matched: false,
                    observed_logical_bytes: 0,
                    observed_allocated_bytes: None,
                    note:
                        "The revalidation time budget was exhausted; this candidate was not checked."
                            .into(),
                });
                continue;
            }
            records.push(revalidate_candidate(&root, candidate, now_ms()));
        }
        Ok(records)
    })
    .await
    .map_err(|error| format!("the revalidation worker failed: {error}"))?
}

fn write_plan_file(
    directory: &Path,
    generated_at_unix_ms: u64,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    use std::io::Write;
    for attempt in 0..100u32 {
        let name = if attempt == 0 {
            format!("storage-plan-{generated_at_unix_ms}.json")
        } else {
            format!("storage-plan-{generated_at_unix_ms}-{attempt}.json")
        };
        let destination = directory.join(&name);
        if destination.exists() {
            continue;
        }
        let temp = directory.join(format!("{name}.tmp"));
        let write = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&temp)?;
            file.write_all(bytes)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp, &destination)?;
            Ok(())
        })();
        if let Err(error) = write {
            let _ = std::fs::remove_file(&temp);
            return Err(format!(
                "could not write the plan to {}: {error}",
                destination.display()
            ));
        }
        return Ok(destination);
    }
    Err("could not choose a unique plan filename".into())
}

#[tauri::command]
fn set_sampling_interval(interval_ms: u64, state: State<'_, AppState>) -> Result<u64, String> {
    let slot = state.lock();
    slot.handle
        .as_ref()
        .map(|handle| handle.set_interval(interval_ms))
        .ok_or_else(|| "the monitoring service is not running".into())
}

/// Explicit quit. The tray menu and the dashboard button both end here; closing
/// the window does not.
#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

/// Show the dashboard, creating it if the previous window was destroyed.
fn show_dashboard(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("main") {
        window.show()?;
        window.set_focus()?;
        return Ok(());
    }

    let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("System Doctor")
        .inner_size(1320.0, 860.0)
        .min_inner_size(1040.0, 700.0)
        .center()
        .theme(Some(tauri::Theme::Dark))
        .build()?;
    window.set_focus()?;
    Ok(())
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open Dashboard", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit System Doctor", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;

    let mut tray = TrayIconBuilder::with_id("main-tray")
        .tooltip("System Doctor — monitoring")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => {
                if let Err(error) = show_dashboard(app) {
                    eprintln!("system-doctor: could not open dashboard: {error}");
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
                && let Err(error) = show_dashboard(tray.app_handle())
            {
                eprintln!("system-doctor: could not open dashboard: {error}");
            }
        });

    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// `spike:` harness instrumentation. Writes sample count / window state to a
/// file only when `SYSTEM_DOCTOR_SPIKE_STATUS` names one. It is absent from
/// normal runs; remove it or replace it with a trace sink before release
/// hardening.
fn start_spike_status(app: &AppHandle) {
    let Ok(path) = std::env::var("SYSTEM_DOCTOR_SPIKE_STATUS") else {
        return;
    };
    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name("spike-status".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let (samples, uptime_ms, avg_micros, peak_micros) =
                    match handle.try_state::<AppState>() {
                        Some(state) => {
                            let slot = state.lock();
                            match &slot.handle {
                                Some(handle) => {
                                    let dashboard = handle.dashboard();
                                    (
                                        dashboard.stats.samples_collected,
                                        dashboard.uptime_ms,
                                        dashboard.stats.avg_sample_micros,
                                        dashboard.stats.peak_sample_micros,
                                    )
                                }
                                None => (0, 0, 0, 0),
                            }
                        }
                        None => (0, 0, 0, 0),
                    };
                let store_json = handle
                    .try_state::<AppState>()
                    .and_then(|state| {
                        let store = state.lock_store();
                        store
                            .as_ref()
                            .and_then(|handle| serde_json::to_string(&handle.snapshot().status).ok())
                    })
                    .unwrap_or_else(|| "null".into());
                let process_json = handle
                    .try_state::<AppState>()
                    .and_then(|state| {
                        let slot = state.lock_processes();
                        slot.handle.as_ref().map(|handle| {
                            let dashboard = handle.dashboard();
                            serde_json::json!({
                                "collections": dashboard.stats.collections,
                                "tracked": dashboard.stats.tracked_processes,
                                "lastMicros": dashboard.stats.last_collection_micros,
                                "peakMicros": dashboard.stats.peak_collection_micros,
                                "sampledAtMs": dashboard.sampled_at_ms,
                                "gapBeforeMs": dashboard.gap_before_ms,
                            })
                            .to_string()
                        })
                    })
                    .unwrap_or_else(|| "null".into());
                let notification_json = handle
                    .try_state::<AppState>()
                    .and_then(|state| {
                        state
                            .lock_notifications()
                            .as_ref()
                            .and_then(|service| {
                                serde_json::to_string(&service.dashboard()).ok()
                            })
                    })
                    .unwrap_or_else(|| "null".into());
                let body = format!(
                    "{{\"pid\":{},\"samples\":{},\"uptimeMs\":{},\"avgTickMicros\":{},\"peakTickMicros\":{},\"windowOpen\":{},\"atMs\":{},\"store\":{},\"processes\":{},\"notifications\":{}}}\n",
                    std::process::id(),
                    samples,
                    uptime_ms,
                    avg_micros,
                    peak_micros,
                    handle.get_webview_window("main").is_some(),
                    now_ms(),
                    store_json,
                    process_json,
                    notification_json
                );
                if let Err(error) = std::fs::write(&path, body) {
                    eprintln!("system-doctor: spike status write failed: {error}");
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("system-doctor: spike status thread failed: {error}");
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

/// Debug-only harness for the real Windows toast boundary. It goes through the
/// same policy and service as a finding, but uses a unique temporary state file
/// so an acceptance probe cannot consume a user's cooldown or rate limit.
#[cfg(debug_assertions)]
fn notification_probe_report() -> DiagnosticReport {
    DiagnosticReport::from_findings(
        now_ms(),
        20,
        20_000,
        3,
        vec![Finding {
            rule_id: "cpu.sustained_high".into(),
            severity: Severity::Critical,
            confidence: Confidence::High,
            title: "System Doctor probe".into(),
            summary: "Acceptance probe: the critical notification path was reached.".into(),
            evidence: vec![
                Evidence::new("CPU busy time", 99.0, "%", 95.0, ">=")
                    .with_source("notification probe")
                    .over_window(15_000),
            ],
            limitations: vec!["This is a synthetic probe, not a measured condition.".into()],
            recommendation: "No action: this toast is an acceptance check.".into(),
            direct_measurement: false,
        }],
    )
}

/// `spike:` opt-in startup trace. The file records microseconds since `run()`
/// began; it is absent unless `SYSTEM_DOCTOR_STARTUP_TRACE` names a path. The
/// first line is the moment Tauri's builder was constructed, so external
/// harnesses can subtract process creation and page render from the total.
fn startup_trace_path() -> Option<PathBuf> {
    std::env::var_os("SYSTEM_DOCTOR_STARTUP_TRACE")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

fn mark_startup(trace: &Option<PathBuf>, stage: &str, started: Instant) {
    let Some(path) = trace else { return };
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{stage}\t{}", started.elapsed().as_micros());
    }
}

pub fn run() {
    let startup_trace = startup_trace_path();
    if let Some(path) = &startup_trace {
        let _ = std::fs::write(path, "# stage\tmicros_since_run_start\n");
    }
    let startup_start = Instant::now();
    let app = tauri::Builder::default()
        // Must be registered before other plugins; a second launch focuses the
        // existing tray process instead of starting a second sampler.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Err(error) = show_dashboard(app) {
                eprintln!("system-doctor: could not focus dashboard: {error}");
            }
        }))
        .plugin(tauri_plugin_notification::init())
        .manage(AppState {
            monitor: Mutex::new(MonitorSlot::stopped()),
            processes: Mutex::new(ProcessSlot::stopped()),
            store: Mutex::new(None),
            notifications: Mutex::new(None),
            storage: Mutex::new(None),
            startup_cancel: Mutex::new(None),
            startup_report: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            get_dashboard_state,
            inspect_startup,
            cancel_startup_inventory,
            inspect_performance,
            start_investigation,
            mark_slowdown,
            end_investigation,
            cancel_investigation,
            set_sampling_interval,
            set_notifications_enabled,
            snooze_notifications,
            resume_notifications,
            start_storage_scan,
            storage_scan_status,
            cancel_storage_scan,
            preview_storage_plan,
            export_storage_plan,
            validate_storage_plan,
            revalidate_storage_candidates,
            preview_storage_cleanup,
            execute_storage_cleanup,
            storage_cleanup_status,
            cancel_storage_cleanup,
            quarantine_inventory,
            preview_permanent_purge,
            execute_permanent_purge,
            purge_status,
            cancel_purge,
            restore_storage_cleanup_target,
            quit_app
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            app.manage(CleanupService::start(&handle));

            let (store, opened) = start(default_db_path(), StoreConfig::default());
            mark_startup(&startup_trace, "store_ready", startup_start);
            match &opened {
                Ok(open) => {
                    if let Some(backup) = &open.recovered_from {
                        eprintln!(
                            "system-doctor: corrupt history preserved at {}; started a new database",
                            backup.display()
                        );
                    }
                }
                Err(error) => {
                    eprintln!("system-doctor: history unavailable: {error}");
                }
            }
            let starting_seq = opened
                .as_ref()
                .map_or(0, |open| open.next_seq.saturating_sub(1));
            let investigation = Arc::new(InvestigationService::new(
                store.sender(),
                std::thread::available_parallelism().map_or(1, |value| value.get() as u32),
            ));
            app.manage(Arc::clone(&investigation));
            let sender = store.sender();
            let system_session = Arc::clone(&investigation);
            let observer: SampleObserver = Arc::new(move |sample, interval_ms| {
                system_session.observe_system(&sample);
                sender.enqueue(sample, interval_ms);
            });
            let notification_probe = cfg!(debug_assertions)
                && std::env::var_os("SYSTEM_DOCTOR_NOTIFICATION_PROBE").is_some();
            let notification_path = if notification_probe {
                std::env::temp_dir().join(format!(
                    "system-doctor-notification-probe-{}-{}.json",
                    std::process::id(),
                    now_ms()
                ))
            } else {
                default_state_path()
            };
            let notifications = match NotificationService::start(
                app.handle().clone(),
                notification_path,
            ) {
                Ok(service) => Some(service),
                Err(error) => {
                    eprintln!("system-doctor: notifications unavailable: {error}");
                    None
                }
            };
            mark_startup(&startup_trace, "notifications_ready", startup_start);
            #[cfg(debug_assertions)]
            if notification_probe {
                eprintln!("system-doctor: notification acceptance probe queued");
                if let Some(service) = &notifications {
                    service.enqueue(notification_probe_report(), 1_000);
                }
            }
            let report_observer: Option<ReportObserver> = notifications.as_ref().map(|service| {
                let service = Arc::clone(service);
                let observer: ReportObserver =
                    Arc::new(move |report: &DiagnosticReport, interval_ms: u64| {
                        service.enqueue(report.clone(), interval_ms);
                    });
                observer
            });
            let collector = SysCollector::new_at_seq(starting_seq);
            let core_count = collector.platform_info().core_count;
            let started = MonitorHandle::start_observed_with_report(
                MonitorConfig::default(),
                collector,
                Some(observer),
                report_observer,
            );
            mark_startup(&startup_trace, "system_monitor_ready", startup_start);
            let process_session = Arc::clone(&investigation);
            let process_observer: ProcessObserver = Arc::new(move |collection| {
                process_session.observe_processes(collection);
            });
            let process_started = ProcessMonitorHandle::start_observed(
                ProcessMonitorConfig {
                    logical_cores: core_count as u32,
                    ..ProcessMonitorConfig::default()
                },
                PlatformProcessCollector::new(core_count),
                Some(process_observer),
            );
            mark_startup(&startup_trace, "process_monitor_ready", startup_start);
            {
                let state = app.state::<AppState>();
                *state.lock_store() = Some(store);
                *state.lock_notifications() = notifications;
                let mut slot = state.lock();
                match started {
                    Ok(monitor) => {
                        slot.handle = Some(monitor);
                        slot.startup_error = None;
                    }
                    Err(error) => {
                        eprintln!("system-doctor: monitoring service failed to start: {error}");
                        slot.startup_error = Some(error);
                    }
                }
                let mut process_slot = state.lock_processes();
                match process_started {
                    Ok(monitor) => {
                        process_slot.handle = Some(monitor);
                        process_slot.startup_error = None;
                    }
                    Err(error) => {
                        eprintln!("system-doctor: process sampler failed to start: {error}");
                        process_slot.startup_error = Some(error);
                    }
                }
            }

            if let Err(error) = build_tray(&handle) {
                // The app is still useful with a window; losing the tray means
                // losing background mode, so say so loudly.
                eprintln!("system-doctor: tray unavailable: {error}");
            }
            mark_startup(&startup_trace, "tray_ready", startup_start);

            start_spike_status(&handle);

            if let Err(error) = show_dashboard(&handle) {
                eprintln!("system-doctor: could not create dashboard: {error}");
            }
            mark_startup(&startup_trace, "dashboard_window_built", startup_start);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
            {
                // Close means "put the dashboard away", not "stop monitoring".
                // Destroying (not hiding) lets WebView2's process group exit;
                // the sampler is untouched. An on-demand scan stops because its
                // only consumer is about to disappear.
                api.prevent_close();
                if let Some(state) = window.try_state::<AppState>() { cancel_startup_inventory(state); }
                if let Some(state) = window.try_state::<AppState>() {
                    *state
                        .startup_report
                        .lock()
                        .unwrap_or_else(|p| p.into_inner()) = None;
                }
                if let Some(state) = window.try_state::<AppState>()
                    && let Some(handle) = state.lock_storage().as_ref()
                {
                    handle.cancel();
                }
                // Keep an approved cleanup bounded: closing the dashboard stops
                // before the next target. An already-running Windows rename is
                // not claimed to be interruptible; moved targets stay restorable.
                if let Some(cleanup) = window.app_handle().try_state::<CleanupService>() {
                    cleanup.invalidate_preview();
                    cleanup.cancel();
                }
                if let Err(error) = window.destroy() {
                    eprintln!("system-doctor: could not destroy dashboard: {error}");
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to build the System Doctor window");

    app.run(|app_handle, event| match event {
        // User interaction (window close) requests exit with no code. Stay
        // resident in the tray. `app.exit(0)` carries `Some(0)` and passes.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => {
            if app_handle.get_webview_window("main").is_none() {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            if let Some(service) = app_handle.try_state::<Arc<InvestigationService>>() {
                service.shutdown();
            }
            if let Some(state) = app_handle.try_state::<AppState>() {
                // Stop the producer before the consumer, then flush and close
                // the store. This is the shutdown order in ARCHITECTURE §2.2.
                {
                    let mut slot = state.lock();
                    if let Some(mut monitor) = slot.handle.take() {
                        monitor.shutdown();
                    }
                    slot.startup_error = Some("the monitoring service has stopped".into());
                }
                {
                    let mut slot = state.lock_processes();
                    if let Some(mut monitor) = slot.handle.take() {
                        monitor.shutdown();
                    }
                    slot.startup_error = Some("the process sampler has stopped".into());
                }
                if let Some(service) = state.lock_notifications().take() {
                    service.shutdown();
                }
                if let Some(cleanup) = app_handle.try_state::<CleanupService>() {
                    cleanup.shutdown();
                }
                if let Some(storage) = state.lock_storage().take() {
                    storage.shutdown();
                }
                if let Some(mut store) = state.lock_store().take() {
                    store.shutdown();
                }
            }
        }
        _ => {}
    });
}
