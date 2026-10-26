//! Desktop shell: lifecycle, tray and the typed IPC boundary.
//!
//! The dashboard is an *optional* window. Closing it destroys the WebView (so
//! WebView2's process group can exit) while the sampler keeps running in the
//! tray process. Quit is a separate, explicit operation.
//!
//! This is the Phase 1 feasibility spike: no store, no process metrics, no
//! remediation. The only non-product code is the env-gated status file used by
//! the measurement harness, marked `spike:` below.

use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use doctor_core::{DashboardState, MonitorConfig, MonitorHandle};
use tauri::{
    AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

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
/// normal runs and will be removed when the Phase 1 store lands.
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
                let body = format!(
                    "{{\"pid\":{},\"samples\":{},\"uptimeMs\":{},\"avgTickMicros\":{},\"peakTickMicros\":{},\"windowOpen\":{},\"atMs\":{}}}\n",
                    std::process::id(),
                    samples,
                    uptime_ms,
                    avg_micros,
                    peak_micros,
                    handle.get_webview_window("main").is_some(),
                    now_ms()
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

pub fn run() {
    let app = tauri::Builder::default()
        // Must be registered before other plugins; a second launch focuses the
        // existing tray process instead of starting a second sampler.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Err(error) = show_dashboard(app) {
                eprintln!("system-doctor: could not focus dashboard: {error}");
            }
        }))
        .manage(AppState {
            monitor: Mutex::new(MonitorSlot::stopped()),
        })
        .invoke_handler(tauri::generate_handler![
            get_dashboard_state,
            set_sampling_interval,
            quit_app
        ])
        .setup(|app| {
            let handle = app.handle().clone();

            let started = MonitorHandle::start(MonitorConfig::default());
            {
                let state = app.state::<AppState>();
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
            }

            if let Err(error) = build_tray(&handle) {
                // The app is still useful with a window; losing the tray means
                // losing background mode, so say so loudly.
                eprintln!("system-doctor: tray unavailable: {error}");
            }

            start_spike_status(&handle);

            if let Err(error) = show_dashboard(&handle) {
                eprintln!("system-doctor: could not create dashboard: {error}");
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
            {
                // Close means "put the dashboard away", not "stop monitoring".
                // Destroying (not hiding) lets WebView2's process group exit;
                // the sampler is untouched.
                api.prevent_close();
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
            if let Some(state) = app_handle.try_state::<AppState>() {
                let mut slot = state.lock();
                if let Some(mut monitor) = slot.handle.take() {
                    monitor.shutdown();
                }
                slot.startup_error = Some("the monitoring service has stopped".into());
            }
        }
        _ => {}
    });
}
