//! Desktop shell.
//!
//! The shell owns the monitor's lifetime and nothing else. All measurement and
//! diagnosis lives in `doctor-core`; these commands are a thin, typed boundary so
//! the frontend can never reach into the sampler.

use std::sync::Mutex;

use doctor_core::{DashboardState, MonitorConfig, MonitorHandle};
use tauri::{Manager, RunEvent, State};

/// Either a running monitor or the reason it could not start. Reported to the UI
/// rather than panicking, so a monitoring failure never takes the window with it.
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

struct AppState {
    monitor: Mutex<MonitorSlot>,
}

impl AppState {
    fn lock(&self) -> std::sync::MutexGuard<'_, MonitorSlot> {
        self.monitor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[tauri::command]
fn get_dashboard_state(state: State<'_, AppState>) -> Result<DashboardState, String> {
    let slot = state.lock();
    match &slot.handle {
        Some(handle) => Ok(handle.dashboard()),
        None => Err(slot
            .startup_error
            .clone()
            .unwrap_or_else(|| "the monitoring service is not running".into())),
    }
}

/// Applies a new sampling interval and returns the value actually in use, so the
/// UI shows the sanitized interval rather than what it asked for.
#[tauri::command]
fn set_sampling_interval(interval_ms: u64, state: State<'_, AppState>) -> Result<u64, String> {
    let slot = state.lock();
    slot.handle
        .as_ref()
        .map(|handle| handle.set_interval(interval_ms))
        .ok_or_else(|| "the monitoring service is not running".into())
}

pub fn run() {
    let app = tauri::Builder::default()
        .manage(AppState {
            monitor: Mutex::new(MonitorSlot::stopped()),
        })
        .invoke_handler(tauri::generate_handler![
            get_dashboard_state,
            set_sampling_interval
        ])
        .setup(|app| {
            let started = MonitorHandle::start(MonitorConfig::default());
            // Bound to a local: `State` is a guard borrowed from `app`.
            let state = app.state::<AppState>();
            let mut slot = state.lock();
            match started {
                Ok(handle) => {
                    slot.handle = Some(handle);
                    slot.startup_error = None;
                }
                Err(error) => {
                    eprintln!("system-doctor: monitoring service failed to start: {error}");
                    slot.startup_error = Some(error);
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build the System Doctor window");

    app.run(|app_handle, event| {
        // Stops the sampler thread before the process goes away: no orphaned
        // polling, no thread left waiting on an interval.
        if matches!(event, RunEvent::Exit)
            && let Some(state) = app_handle.try_state::<AppState>()
        {
            let mut slot = state.lock();
            if let Some(mut handle) = slot.handle.take() {
                handle.shutdown();
            }
            slot.startup_error = Some("the monitoring service has stopped".into());
        }
    });
}
