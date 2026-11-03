//! On-demand, read-only Windows startup inventory. No command is executed.
//!
//! The investigator reads configuration and process metadata only. It never
//! writes a registry value, opens a service for control, changes a scheduled
//! task, resolves a shortcut by launching it, or terminates a process. Where
//! Windows visibility is partial the report says so instead of guessing.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use doctor_core::{ProcessCollection, ProcessDashboard, ProcessEntry};
use serde::Serialize;

use doctor_core::performance::{StartupContext, StartupMatch, StartupSourceLine};

const MAX_ITEMS: usize = 2048;
const MAX_SECONDS: u64 = 10;
/// Three process-sampler intervals. Older snapshots are labelled stale.
const STALE_SAMPLE_MS: u64 = 15_000;
const GIB: u64 = 1024 * 1024 * 1024;

// Registry value types, repeated here so the pure parsers do not depend on the
// Windows bindings and can be tested on every host.
const REG_SZ_VALUE: u32 = 1;
const REG_EXPAND_SZ_VALUE: u32 = 2;
const REG_BINARY_VALUE: u32 = 3;
const REG_DWORD_VALUE: u32 = 4;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupItem {
    pub name: String,
    pub category: String,
    pub source: String,
    pub mechanism: String,
    pub command: Option<String>,
    pub enabled: Option<bool>,
    pub running_pids: Vec<u32>,
    /// True only when the entry's executable was unambiguous and the process
    /// snapshot was fresh enough to judge. A false value means "not checked",
    /// not "not running".
    pub running_known: bool,
    pub confidence: String,
    pub evidence: String,
    pub limitation: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStatus {
    pub name: String,
    /// `complete`, `partial` or `unavailable`.
    pub status: String,
    pub items: usize,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundProcess {
    #[serde(flatten)]
    pub process: ProcessEntry,
    pub executable: Option<String>,
    pub session_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupReport {
    pub captured_at_ms: u64,
    pub sampled_at_ms: u64,
    /// Age of the reused process sample when the inventory was assembled.
    pub sample_age_ms: u64,
    pub items: Vec<StartupItem>,
    pub processes: Vec<BackgroundProcess>,
    pub findings: Vec<String>,
    pub limitations: Vec<String>,
    pub sources: Vec<SourceStatus>,
    pub partial: bool,
}

/// Compact mapping of this report for the performance analysis. The core crate
/// cannot depend on the platform crate, so the shell passes this shape instead
/// of serializing the full inventory. Only entries the platform already matched
/// by exact executable path are included.
pub fn performance_context(report: &StartupReport) -> StartupContext {
    let mut matches = Vec::new();
    for item in &report.items {
        if !item.running_known {
            continue;
        }
        for pid in &item.running_pids {
            let Some(row) = report
                .processes
                .iter()
                .find(|row| row.process.pid == *pid && row.process.started_at_ms != 0)
            else {
                continue;
            };
            matches.push(StartupMatch {
                name: item.name.clone(),
                source: item.source.clone(),
                mechanism: item.mechanism.clone(),
                command: item.command.clone(),
                enabled: item.enabled,
                process_pid: row.process.pid,
                process_started_at_ms: row.process.started_at_ms,
                match_basis: "exact executable path in the reused process sample".into(),
            });
        }
    }
    StartupContext {
        captured_at_ms: report.captured_at_ms,
        sample_age_ms: report.sample_age_ms,
        partial: report.partial,
        item_count: report.items.len(),
        enabled_count: report
            .items
            .iter()
            .filter(|item| item.enabled == Some(true))
            .count(),
        sources: report
            .sources
            .iter()
            .map(|source| StartupSourceLine {
                name: source.name.clone(),
                status: source.status.clone(),
                items: source.items,
            })
            .collect(),
        matches,
    }
}

pub(crate) struct Budget<'a> {
    cancel: &'a AtomicBool,
    started: Instant,
    pub(crate) partial: bool,
}
impl Budget<'_> {
    fn available(&mut self, count: usize) -> bool {
        if self.cancel.load(Ordering::Relaxed)
            || self.started.elapsed() >= Duration::from_secs(MAX_SECONDS)
            || count >= MAX_ITEMS
        {
            self.partial = true;
            false
        } else {
            true
        }
    }
}

fn snapshot_age_ms(captured_at_ms: u64, sampled_at_ms: u64) -> u64 {
    captured_at_ms.saturating_sub(sampled_at_ms)
}

fn sample_is_fresh(sampled_at_ms: u64, age_ms: u64) -> bool {
    sampled_at_ms != 0 && age_ms <= STALE_SAMPLE_MS
}

fn limitation(report: &mut StartupReport, source: &str, err: u32) {
    report.partial = true;
    report.limitations.push(format!(
        "{source}: registry access failed (Windows error {err}); entries may be missing."
    ));
}

fn push_source(
    report: &mut StartupReport,
    name: &str,
    status: &str,
    items: usize,
    detail: impl Into<String>,
) {
    report.sources.push(SourceStatus {
        name: name.into(),
        status: status.into(),
        items,
        detail: detail.into(),
    });
    if status != "complete" {
        report.partial = true;
    }
}

/// Decode a registry string. Only null-terminated UTF-16 of the two string
/// types is accepted; a malformed value yields `None` rather than a guess.
fn registry_string(kind: u32, bytes: &[u8]) -> Option<String> {
    if (kind != REG_SZ_VALUE && kind != REG_EXPAND_SZ_VALUE) || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// StartupApproved binary value: byte 0 is the state. Anything else is unknown,
/// which is not the same as enabled or disabled.
fn approval_state(value: Option<&(u32, Vec<u8>)>) -> Option<bool> {
    let (kind, data) = value?;
    if *kind != REG_BINARY_VALUE || data.len() < 12 {
        return None;
    }
    match data[0] {
        2 | 6 => Some(true),
        3 | 7 => Some(false),
        _ => None,
    }
}

fn startup_value(
    name: String,
    kind: u32,
    data: &[u8],
    source: &str,
    enabled: Option<bool>,
) -> Option<StartupItem> {
    if name.trim().is_empty() {
        return None;
    }
    let command = registry_string(kind, data).filter(|command| !command.trim().is_empty())?;
    Some(StartupItem {
        name,
        category: "applications".into(),
        source: source.into(),
        mechanism: "Registry Run at sign-in".into(),
        command: Some(command),
        enabled,
        running_pids: Vec::new(),
        running_known: false,
        confidence: "medium".into(),
        evidence: "Read-only Run value and StartupApproved metadata when present.".into(),
        limitation: "Missing or unrecognized approval is unknown, not proof of enablement; policy and other mechanisms may affect launch. Publisher/signature not checked.".into(),
    })
}

fn folder_item(
    label: &str,
    path: &str,
    file_name: &str,
    enabled: Option<bool>,
    is_file: bool,
) -> Option<StartupItem> {
    if !is_file || file_name.trim().is_empty() || file_name.eq_ignore_ascii_case("desktop.ini") {
        return None;
    }
    Some(StartupItem {
        name: file_name.to_string(),
        category: "applications".into(),
        source: format!("{label} Startup folder"),
        mechanism: "Startup folder at sign-in".into(),
        command: Some(path.to_string()),
        enabled,
        running_pids: Vec::new(),
        running_known: false,
        confidence: "low".into(),
        evidence: "Directory entry; StartupApproved folder metadata when present.".into(),
        limitation: "Shortcut target, publisher and the actual launch are not verified.".into(),
    })
}

fn service_mechanism(start: Option<u32>) -> &'static str {
    match start {
        Some(2) => "Automatic service configuration",
        Some(3) => "Manual / trigger service configuration",
        Some(4) => "Disabled service configuration",
        Some(_) => "Boot or system service configuration",
        None => "Unknown service configuration",
    }
}

/// Service `Type` bit 0x1/0x2/0x4/0x8 marks a driver, adapter or recognizer,
/// which is not a startup application.
fn is_driver_type(type_value: u32) -> bool {
    type_value & 0xF != 0
}

fn command_target(command: &str) -> Option<String> {
    let command = command.trim();
    let executable = if let Some(rest) = command.strip_prefix('"') {
        rest.split_once('"')?.0
    } else {
        command.split_whitespace().next()?
    };
    let mut expanded = String::new();
    let mut rest = executable;
    while let Some(start) = rest.find('%') {
        expanded.push_str(&rest[..start]);
        let tail = &rest[start + 1..];
        let end = tail.find('%')?;
        expanded.push_str(&std::env::var(&tail[..end]).ok()?);
        rest = &tail[end + 1..];
    }
    expanded.push_str(rest);
    let bytes = expanded.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
        || !expanded.to_ascii_lowercase().ends_with(".exe")
    {
        return None;
    }
    Some(expanded)
}

/// Attach a running-process association only when the command names one
/// unambiguous absolute executable and the reused sample is fresh enough.
fn attach_running_matches(report: &mut StartupReport, fresh: bool) {
    for item in report
        .items
        .iter_mut()
        .filter(|item| item.category == "applications")
    {
        let Some(target) = item.command.as_deref().and_then(command_target) else {
            continue;
        };
        let matches: Vec<u32> = report
            .processes
            .iter()
            .filter(|row| row.process.started_at_ms != 0)
            .filter(|row| {
                row.executable
                    .as_deref()
                    .is_some_and(|path| path.eq_ignore_ascii_case(&target))
            })
            .map(|row| row.process.pid)
            .collect();
        item.running_known = fresh;
        let observed = !matches.is_empty();
        item.running_pids = matches;
        if observed {
            item.evidence.push_str(if fresh {
                " An executable path exactly matches a sampled process identity; this does not prove how it started."
            } else {
                " An executable path matched a process in an older sample; current running state is unverified."
            });
        } else if fresh {
            item.evidence
                .push_str(" No sampled process has this executable path; the command may start another binary.");
        }
    }
}

pub fn startup_inventory(
    collection: Option<ProcessCollection>,
    dashboard: ProcessDashboard,
    cancel: &AtomicBool,
) -> StartupReport {
    let mut budget = Budget {
        cancel,
        started: Instant::now(),
        partial: false,
    };
    let captured_at_ms = crate::now_ms();
    let sampled_at_ms = collection.as_ref().map_or(0, |c| c.captured_at_ms);
    let sample_age_ms = snapshot_age_ms(captured_at_ms, sampled_at_ms);
    let fresh = sample_is_fresh(sampled_at_ms, sample_age_ms);
    let mut report = StartupReport {
        captured_at_ms,
        sampled_at_ms,
        sample_age_ms,
        items: Vec::new(),
        processes: Vec::new(),
        findings: Vec::new(),
        limitations: Vec::new(),
        sources: Vec::new(),
        partial: false,
    };

    if let Some(collection) = collection {
        if collection.process_count > collection.processes.len() {
            report.limitations.push(format!(
                "Process snapshot is capped: {} of {} rows retained.",
                collection.processes.len(),
                collection.process_count
            ));
            report.partial = true;
        }
        if let Some(error) = collection.error {
            report.limitations.push(error);
            report.partial = true;
        }
        for mut process in collection.processes {
            if !budget.available(report.processes.len()) {
                break;
            }
            // Reuse the sampler's bounded history; do not derive CPU from a
            // second collector or a separate delta calculation.
            if let Some(short) = dashboard
                .processes
                .iter()
                .find(|row| row.key() == process.key() && row.started_at_ms != 0)
            {
                process.history = short.history.clone();
            }
            let (executable, session_id) = platform::process_context(&process);
            report.processes.push(BackgroundProcess {
                process,
                executable,
                session_id,
            });
        }
        if sampled_at_ms == 0 {
            report
                .limitations
                .push("The process snapshot has no capture time.".into());
            report.partial = true;
        } else if !fresh {
            report.limitations.push(format!(
                "The process snapshot is {} s old; process rows and running matches describe that sample, not this moment.",
                sample_age_ms / 1000
            ));
        }
    } else {
        report.partial = true;
        report
            .limitations
            .push("The process monitor has not produced its first sample.".into());
    }

    platform::inventory(&mut report, &mut budget);
    attach_running_matches(&mut report, fresh);

    for item in report
        .items
        .iter()
        .filter(|item| !item.running_pids.is_empty())
        .take(20)
    {
        report.findings.push(format!(
            "{} ({}): executable also observed in PID(s) {:?} at the process sample; a path match does not establish startup causation.",
            item.name, item.source, item.running_pids
        ));
    }

    // Sustained CPU and memory-growth observations come from the existing
    // process rules, never from a second measurement pass.
    for finding in dashboard.report.findings {
        report.findings.push(format!(
            "{}: {} ({}; {}).",
            finding.title,
            finding.summary,
            format!("{:?}", finding.confidence).to_lowercase(),
            finding.limitations.join(" ")
        ));
    }

    let mut memory_rows: Vec<&BackgroundProcess> = report
        .processes
        .iter()
        .filter(|row| {
            row.process
                .private_committed_bytes
                .is_some_and(|bytes| bytes >= GIB)
        })
        .collect();
    memory_rows.sort_by(|a, b| {
        b.process
            .private_committed_bytes
            .cmp(&a.process.private_committed_bytes)
            .then_with(|| a.process.pid.cmp(&b.process.pid))
    });
    for row in memory_rows.into_iter().take(10) {
        let current = row.process.private_committed_bytes.unwrap_or(0);
        let readings: Vec<u64> = row
            .process
            .history
            .iter()
            .filter_map(|point| point.private_committed_bytes)
            .collect();
        let sustained = readings.len() >= 2 && readings.iter().all(|bytes| *bytes >= GIB);
        let window = if sustained {
            format!("over {} samples", readings.len())
        } else {
            "in this sample".to_string()
        };
        report.findings.push(format!(
            "{} (PID {}) has {:.2} GiB private commit {}; direct measurement, not resident RAM or a fault. Work may be expected.",
            row.process.name,
            row.process.pid,
            current as f64 / (1024.0 * 1024.0 * 1024.0),
            window
        ));
    }

    report.partial |= budget.partial;
    if budget.partial {
        report.limitations.push(
            "Inventory stopped at its item, elapsed-time or cancellation limit; individual OS calls cannot be interrupted."
                .into(),
        );
    }
    report.limitations.push(
        "All sampled processes are shown; foreground and background are not distinguished, and short-lived processes may be missed by five-second sampling."
            .into(),
    );
    report
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub fn process_context(_: &ProcessEntry) -> (Option<String>, Option<u32>) {
        (None, None)
    }
    pub fn inventory(report: &mut StartupReport, _: &mut Budget<'_>) {
        report.partial = true;
        report
            .limitations
            .push("Startup inventory is available on Windows only.".into());
        push_source(
            report,
            "Windows startup sources",
            "unavailable",
            0,
            "This host is not Windows.",
        );
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FILETIME,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
    }

    const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const APPROVED_RUN: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
    const APPROVED_FOLDER: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\StartupFolder";
    const SERVICES: &str = "SYSTEM\\CurrentControlSet\\Services";
    const TASKS: &str =
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Schedule\\TaskCache\\Tree";

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }
    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
    fn open(root: HKEY, path: &str, view: u32) -> Result<Key, u32> {
        let mut key = null_mut();
        let result =
            unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_READ | view, &mut key) };
        if result == ERROR_SUCCESS {
            Ok(Key(key))
        } else {
            Err(result)
        }
    }
    fn values(key: &Key, budget: &mut Budget<'_>) -> Vec<(String, u32, Vec<u8>)> {
        let mut out = Vec::new();
        for index in 0..MAX_ITEMS as u32 {
            if !budget.available(out.len()) {
                break;
            }
            let mut name = vec![0u16; 16384];
            let mut len = name.len() as u32;
            let mut data = vec![0u8; 32768];
            let mut size = data.len() as u32;
            let mut kind = 0;
            let result = unsafe {
                RegEnumValueW(
                    key.0,
                    index,
                    name.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    &mut kind,
                    data.as_mut_ptr(),
                    &mut size,
                )
            };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            if result != ERROR_SUCCESS {
                budget.partial = true;
                continue;
            }
            data.truncate(size as usize);
            out.push((String::from_utf16_lossy(&name[..len as usize]), kind, data));
        }
        out
    }
    fn subkeys(key: &Key, budget: &mut Budget<'_>) -> Vec<String> {
        let mut out = Vec::new();
        for index in 0..MAX_ITEMS as u32 {
            if !budget.available(out.len()) {
                break;
            }
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let result = unsafe {
                RegEnumKeyExW(
                    key.0,
                    index,
                    name.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }
            if result != ERROR_SUCCESS {
                budget.partial = true;
                continue;
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        out
    }
    fn value(key: &Key, name: &str) -> Option<(u32, Vec<u8>)> {
        let mut kind = 0;
        let mut data = vec![0u8; 32768];
        let mut size = data.len() as u32;
        let result = unsafe {
            RegQueryValueExW(
                key.0,
                wide(name).as_ptr(),
                null_mut(),
                &mut kind,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        if result != ERROR_SUCCESS {
            return None;
        }
        data.truncate(size as usize);
        Some((kind, data))
    }
    fn dword(v: Option<(u32, Vec<u8>)>) -> Option<u32> {
        let (k, b) = v?;
        if k != REG_DWORD_VALUE || b.len() != 4 {
            return None;
        }
        Some(u32::from_le_bytes(b.try_into().ok()?))
    }
    fn text(key: &Key, name: &str) -> Option<String> {
        let (k, b) = value(key, name)?;
        registry_string(k, &b)
    }
    fn approval_map(
        root: HKEY,
        path: &str,
        budget: &mut Budget<'_>,
    ) -> HashMap<String, (u32, Vec<u8>)> {
        open(root, path, 0)
            .map(|key| {
                values(&key, budget)
                    .into_iter()
                    .map(|(name, kind, data)| (name.to_lowercase(), (kind, data)))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn scan_run(
        report: &mut StartupReport,
        budget: &mut Budget<'_>,
        root: HKEY,
        source: &str,
        view: u32,
        clean: &mut bool,
    ) {
        let key = match open(root, RUN, view) {
            Ok(key) => key,
            Err(2) => return,
            Err(error) => {
                limitation(report, source, error);
                *clean = false;
                return;
            }
        };
        let approved = approval_map(root, APPROVED_RUN, budget);
        for (name, kind, data) in values(&key, budget) {
            if !budget.available(report.items.len()) {
                *clean = false;
                break;
            }
            let enabled = approval_state(approved.get(&name.to_lowercase()));
            if let Some(item) = startup_value(name, kind, &data, source, enabled) {
                report.items.push(item);
            }
        }
    }

    fn run_keys(report: &mut StartupReport, budget: &mut Budget<'_>) {
        let before = report.items.len();
        let mut clean = true;
        // HKCU\Software is shared between views, so reading it twice would
        // duplicate every entry. Only HKLM has a real 32-bit reflection.
        scan_run(
            report,
            budget,
            HKEY_CURRENT_USER,
            "Current user Run",
            0,
            &mut clean,
        );
        scan_run(
            report,
            budget,
            HKEY_LOCAL_MACHINE,
            "Machine Run (64-bit)",
            KEY_WOW64_64KEY,
            &mut clean,
        );
        scan_run(
            report,
            budget,
            HKEY_LOCAL_MACHINE,
            "Machine Run (32-bit)",
            KEY_WOW64_32KEY,
            &mut clean,
        );
        push_source(
            report,
            "Registry Run keys",
            if clean { "complete" } else { "partial" },
            report.items.len() - before,
            "HKCU once and HKLM 64-bit and 32-bit views where readable.",
        );
    }

    fn folders(report: &mut StartupReport, budget: &mut Budget<'_>) {
        let before = report.items.len();
        let mut clean = true;
        for (var, label, root) in [
            ("APPDATA", "Current user", HKEY_CURRENT_USER),
            ("PROGRAMDATA", "All users", HKEY_LOCAL_MACHINE),
        ] {
            let Some(base) = std::env::var_os(var) else {
                clean = false;
                report
                    .limitations
                    .push(format!("{label} Startup folder location unavailable."));
                continue;
            };
            let path = Path::new(&base).join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
            if path.to_string_lossy().starts_with("\\\\") {
                clean = false;
                report.limitations.push(format!(
                    "{label} Startup folder is network-backed and was not read."
                ));
                continue;
            }
            let entries = match std::fs::read_dir(&path) {
                Ok(entries) => entries,
                Err(error) => {
                    clean = false;
                    report
                        .limitations
                        .push(format!("{label} Startup folder unavailable: {error}"));
                    continue;
                }
            };
            let approved = approval_map(root, APPROVED_FOLDER, budget);
            for entry in entries {
                if !budget.available(report.items.len()) {
                    clean = false;
                    break;
                }
                let Ok(entry) = entry else {
                    clean = false;
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_file = entry
                    .file_type()
                    .map(|kind| kind.is_file())
                    .unwrap_or(false);
                if let Some(item) = folder_item(
                    label,
                    &entry.path().to_string_lossy(),
                    &name,
                    approval_state(approved.get(&name.to_lowercase())),
                    is_file,
                ) {
                    report.items.push(item);
                }
            }
        }
        push_source(
            report,
            "Startup folders",
            if clean { "complete" } else { "partial" },
            report.items.len() - before,
            "Current-user and common Startup directories; shortcut targets unresolved.",
        );
    }

    fn services(report: &mut StartupReport, budget: &mut Budget<'_>) {
        let before = report.items.len();
        let root = match open(HKEY_LOCAL_MACHINE, SERVICES, KEY_WOW64_64KEY) {
            Ok(key) => key,
            Err(error) => {
                limitation(report, "Services", error);
                push_source(
                    report,
                    "Services",
                    "unavailable",
                    0,
                    "The service registry could not be opened.",
                );
                return;
            }
        };
        let mut clean = true;
        let mut excluded = 0usize;
        for name in subkeys(&root, budget) {
            if !budget.available(report.items.len()) {
                clean = false;
                break;
            }
            let key = match open(root.0, &name, 0) {
                Ok(key) => key,
                Err(_) => {
                    clean = false;
                    continue;
                }
            };
            let start = dword(value(&key, "Start"));
            let kind = dword(value(&key, "Type"));
            if matches!(start, Some(0) | Some(1)) || kind.is_some_and(is_driver_type) {
                excluded += 1;
                continue;
            }
            let display = text(&key, "DisplayName")
                .filter(|name| !name.starts_with('@'))
                .unwrap_or_else(|| name.clone());
            report.items.push(StartupItem {
                name: display,
                category: "services".into(),
                source: format!("Services registry: {name}"),
                mechanism: service_mechanism(start).into(),
                command: text(&key, "ImagePath"),
                enabled: start.map(|value| value != 4),
                running_pids: Vec::new(),
                running_known: false,
                confidence: "medium".into(),
                evidence: format!(
                    "Registry Start value: {}; Type value: {}.",
                    start.map_or("unavailable".into(), |value| value.to_string()),
                    kind.map_or("unavailable".into(), |value| value.to_string())
                ),
                limitation: "Configured state only; runtime state, triggers, delayed start and publisher not verified. Services can be essential and are not startup apps.".into(),
            });
        }
        push_source(
            report,
            "Services",
            if clean { "complete" } else { "partial" },
            report.items.len() - before,
            format!(
                "{excluded} boot/system/driver entries excluded; runtime service state was not queried."
            ),
        );
    }

    fn tasks(report: &mut StartupReport, budget: &mut Budget<'_>) {
        let before = report.items.len();
        let root = match open(HKEY_LOCAL_MACHINE, TASKS, KEY_WOW64_64KEY) {
            Ok(key) => key,
            Err(error) => {
                limitation(report, "Scheduled task cache", error);
                push_source(
                    report,
                    "Scheduled tasks",
                    "unavailable",
                    0,
                    "The TaskCache registry key could not be read; no task evidence is shown.",
                );
                return;
            }
        };
        let mut stack = vec![(String::new(), 0usize)];
        while let Some((prefix, depth)) = stack.pop() {
            if !budget.available(report.items.len()) {
                break;
            }
            let key = if prefix.is_empty() {
                match open(root.0, "", 0) {
                    Ok(key) => key,
                    Err(_) => break,
                }
            } else {
                match open(root.0, &prefix, 0) {
                    Ok(key) => key,
                    Err(_) => continue,
                }
            };
            if value(&key, "Id").is_some() {
                report.items.push(StartupItem {
                    name: prefix.rsplit('\\').next().unwrap_or(&prefix).to_string(),
                    category: "tasks".into(),
                    source: format!("TaskCache Tree: \\{prefix}"),
                    mechanism: "Scheduled task (trigger not inspected)".into(),
                    command: None,
                    enabled: None,
                    running_pids: Vec::new(),
                    running_known: false,
                    confidence: "low".into(),
                    evidence:
                        "Task Scheduler registry cache entry; not a verified startup trigger."
                            .into(),
                    limitation: "Task actions, triggers, enablement, runtime state and publisher not verified; permissions can hide tasks.".into(),
                });
            }
            if depth >= 16 {
                continue;
            }
            for child in subkeys(&key, budget).into_iter().rev() {
                if stack.len() >= MAX_ITEMS {
                    break;
                }
                stack.push((
                    if prefix.is_empty() {
                        child
                    } else {
                        format!("{prefix}\\{child}")
                    },
                    depth + 1,
                ));
            }
        }
        report.limitations.push(
            "Scheduled tasks are partial registry-cache evidence, not a Task Scheduler enumeration: hidden or inaccessible tasks, triggers, commands and enabled status are unverified."
                .into(),
        );
        push_source(
            report,
            "Scheduled tasks",
            "partial",
            report.items.len() - before,
            "TaskCache registry entries only; Task Scheduler was not queried, so enumeration can block or omit hidden tasks.",
        );
    }

    pub fn inventory(report: &mut StartupReport, budget: &mut Budget<'_>) {
        if budget.available(report.items.len()) {
            run_keys(report, budget);
        }
        if budget.available(report.items.len()) {
            folders(report, budget);
        }
        if budget.available(report.items.len()) {
            services(report, budget);
        }
        if budget.available(report.items.len()) {
            tasks(report, budget);
        }
    }

    pub fn process_context(process: &ProcessEntry) -> (Option<String>, Option<u32>) {
        if process.started_at_ms == 0 {
            return (None, None);
        }
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process.pid) };
        if handle.is_null() {
            return (None, None);
        }
        let mut creation = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut exit = creation;
        let mut kernel = creation;
        let mut user = creation;
        let ok =
            unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) }
                != 0;
        let raw = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        let started = raw.saturating_sub(116_444_736_000_000_000) / 10_000;
        let mut buf = vec![0u16; 32768];
        let mut size = buf.len() as u32;
        // The creation time must still match the sampled identity; otherwise the
        // PID was reused and its path would describe a different process.
        let path = if ok
            && started == process.started_at_ms
            && unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) } != 0
        {
            Some(String::from_utf16_lossy(&buf[..size as usize]))
        } else {
            None
        };
        let mut session = 0;
        let session = if ok
            && started == process.started_at_ms
            && unsafe { ProcessIdToSessionId(process.pid, &mut session) } != 0
        {
            Some(session)
        } else {
            None
        };
        unsafe {
            CloseHandle(handle);
        }
        (path, session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::{ProcessAccess, ProcessDashboard, ProcessStatus};

    fn report_with(processes: Vec<BackgroundProcess>, items: Vec<StartupItem>) -> StartupReport {
        StartupReport {
            captured_at_ms: 100_000,
            sampled_at_ms: 95_000,
            sample_age_ms: 5_000,
            items,
            processes,
            findings: Vec::new(),
            limitations: Vec::new(),
            sources: Vec::new(),
            partial: false,
        }
    }

    fn process(pid: u32, started_at_ms: u64, executable: Option<&str>) -> BackgroundProcess {
        BackgroundProcess {
            process: ProcessEntry {
                pid,
                started_at_ms,
                name: format!("proc-{pid}"),
                parent_pid: None,
                status: ProcessStatus::Running,
                access: ProcessAccess::Complete,
                access_note: None,
                cpu_one_core_pct: Some(1.0),
                cpu_total_pct: Some(0.1),
                working_set_bytes: Some(1024),
                private_committed_bytes: Some(2048),
                source: "test".into(),
                history: Vec::new(),
            },
            executable: executable.map(str::to_string),
            session_id: Some(1),
        }
    }

    fn item(name: &str, command: &str) -> StartupItem {
        StartupItem {
            name: name.into(),
            category: "applications".into(),
            source: "Test Run".into(),
            mechanism: "Registry Run at sign-in".into(),
            command: Some(command.into()),
            enabled: None,
            running_pids: Vec::new(),
            running_known: false,
            confidence: "medium".into(),
            evidence: String::new(),
            limitation: String::new(),
        }
    }

    fn encode(value: &str) -> Vec<u8> {
        value
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    #[test]
    fn registry_strings_and_approval_are_conservative() {
        assert_eq!(
            registry_string(
                REG_SZ_VALUE,
                &encode("\"C:\\Program Files\\app.exe\" --flag")
            ),
            Some("\"C:\\Program Files\\app.exe\" --flag".into())
        );
        assert_eq!(
            registry_string(REG_EXPAND_SZ_VALUE, &encode("%SystemRoot%\\app.exe")),
            Some("%SystemRoot%\\app.exe".into())
        );
        assert_eq!(registry_string(REG_DWORD_VALUE, &encode("x")), None);
        assert_eq!(registry_string(REG_SZ_VALUE, &[1]), None);
        let mut state = vec![0; 12];
        state[0] = 3;
        assert_eq!(
            approval_state(Some(&(REG_BINARY_VALUE, state.clone()))),
            Some(false)
        );
        state[0] = 2;
        assert_eq!(
            approval_state(Some(&(REG_BINARY_VALUE, state.clone()))),
            Some(true)
        );
        state[0] = 9;
        assert_eq!(approval_state(Some(&(REG_BINARY_VALUE, state))), None);
        assert_eq!(approval_state(None), None);
        assert_eq!(
            approval_state(Some(&(REG_SZ_VALUE, vec![2; 12]))),
            None,
            "a non-binary value is not approval evidence"
        );
    }

    #[test]
    fn registry_values_become_items_with_unknown_or_disabled_state() {
        let data = encode("C:\\Apps\\app.exe --startup");
        let enabled = startup_value(
            "App".into(),
            REG_SZ_VALUE,
            &data,
            "Machine Run (64-bit)",
            None,
        )
        .expect("valid value");
        assert_eq!(
            enabled.command.as_deref(),
            Some("C:\\Apps\\app.exe --startup")
        );
        assert_eq!(enabled.enabled, None);
        assert_eq!(enabled.category, "applications");

        let disabled = startup_value(
            "App".into(),
            REG_SZ_VALUE,
            &data,
            "Machine Run (64-bit)",
            Some(false),
        )
        .expect("valid value");
        assert_eq!(disabled.enabled, Some(false));

        assert!(startup_value("  ".into(), REG_SZ_VALUE, &data, "Run", None).is_none());
        assert!(
            startup_value("App".into(), REG_DWORD_VALUE, &[0; 4], "Run", None).is_none(),
            "a non-string value has no command"
        );
    }

    #[test]
    fn startup_folder_entries_skip_noise_and_carry_approval() {
        assert!(
            folder_item(
                "Current user",
                "C:\\Startup\\desktop.ini",
                "desktop.ini",
                None,
                true
            )
            .is_none()
        );
        assert!(
            folder_item("Current user", "C:\\Startup\\folder", "folder", None, false).is_none(),
            "directories are not launched from the Startup folder"
        );
        let item = folder_item(
            "All users",
            "C:\\ProgramData\\Startup\\tool.lnk",
            "tool.lnk",
            Some(false),
            true,
        )
        .expect("file entry");
        assert_eq!(item.enabled, Some(false));
        assert_eq!(item.confidence, "low");
        assert!(item.limitation.contains("Shortcut target"));
        assert!(!item.running_known);
    }

    #[test]
    fn service_state_and_driver_types_are_parsed_conservatively() {
        assert_eq!(
            service_mechanism(Some(2)),
            "Automatic service configuration"
        );
        assert_eq!(
            service_mechanism(Some(3)),
            "Manual / trigger service configuration"
        );
        assert_eq!(service_mechanism(Some(4)), "Disabled service configuration");
        assert_eq!(service_mechanism(None), "Unknown service configuration");
        assert!(is_driver_type(1));
        assert!(is_driver_type(2));
        assert!(is_driver_type(4));
        assert!(is_driver_type(8));
        assert!(!is_driver_type(0x10));
        assert!(!is_driver_type(0x110));
        assert!(!is_driver_type(0x20));
    }

    #[test]
    fn snapshot_age_and_staleness_are_explicit() {
        assert_eq!(snapshot_age_ms(100_000, 95_000), 5_000);
        assert_eq!(snapshot_age_ms(95_000, 100_000), 0);
        assert!(sample_is_fresh(95_000, 5_000));
        assert!(sample_is_fresh(95_000, STALE_SAMPLE_MS));
        assert!(!sample_is_fresh(95_000, STALE_SAMPLE_MS + 1));
        assert!(!sample_is_fresh(0, 0), "no sample is never fresh");
    }

    #[test]
    fn matches_require_a_verified_start_time_and_unambiguous_command() {
        let mut report = report_with(
            vec![
                process(10, 5_000, Some("c:\\apps\\APP.EXE")),
                process(11, 0, Some("C:\\Apps\\app.exe")),
                process(12, 6_000, Some("C:\\Other\\app.exe")),
            ],
            vec![
                item("App", "\"C:\\Apps\\app.exe\" --startup"),
                item("Relative", "app.exe"),
                item("Missing", "\"C:\\Apps\\missing.exe\""),
            ],
        );
        attach_running_matches(&mut report, true);
        assert_eq!(report.items[0].running_pids, vec![10]);
        assert!(report.items[0].running_known);
        assert!(report.items[1].running_pids.is_empty());
        assert!(
            !report.items[1].running_known,
            "relative command not checked"
        );
        assert!(report.items[2].running_known);
        assert!(report.items[2].running_pids.is_empty());
        assert!(
            report.items[0]
                .evidence
                .contains("does not prove how it started")
        );
    }

    #[test]
    fn stale_sample_matches_are_labelled_and_not_current() {
        let mut report = report_with(
            vec![process(10, 5_000, Some("C:\\Apps\\app.exe"))],
            vec![item("App", "C:\\Apps\\app.exe")],
        );
        attach_running_matches(&mut report, false);
        assert_eq!(report.items[0].running_pids, vec![10]);
        assert!(!report.items[0].running_known);
        assert!(report.items[0].evidence.contains("older sample"));
    }

    #[test]
    fn item_and_time_limits_mark_the_report_partial() {
        let cancelled = AtomicBool::new(false);
        let mut budget = Budget {
            cancel: &cancelled,
            started: Instant::now(),
            partial: false,
        };
        assert!(!budget.available(MAX_ITEMS));
        assert!(budget.partial);

        let running = AtomicBool::new(false);
        let mut budget = Budget {
            cancel: &running,
            started: Instant::now(),
            partial: false,
        };
        assert!(budget.available(0));
        running.store(true, Ordering::Relaxed);
        assert!(!budget.available(1));
        assert!(budget.partial);
    }

    #[test]
    fn cancelled_inventory_stops_and_marks_partial() {
        let cancelled = AtomicBool::new(true);
        let report = startup_inventory(
            None,
            ProcessDashboard::unavailable("not running"),
            &cancelled,
        );
        assert!(report.partial);
        assert!(report.sampled_at_ms == 0);
        assert!(report.items.is_empty());
        assert!(
            report
                .limitations
                .iter()
                .any(|line| line.contains("first sample"))
        );
    }

    #[test]
    fn failed_registry_open_reports_partial_permission_gap() {
        let mut report = report_with(Vec::new(), Vec::new());
        limitation(&mut report, "Scheduled task cache", 5);
        limitation(&mut report, "Services", 5);
        assert!(report.partial);
        assert_eq!(report.limitations.len(), 2);
        assert!(
            report
                .limitations
                .iter()
                .all(|line| line.contains("error 5"))
        );
    }

    #[test]
    fn unavailable_source_marks_the_report_partial() {
        let mut report = report_with(Vec::new(), Vec::new());
        push_source(&mut report, "Scheduled tasks", "partial", 3, "cache only");
        push_source(&mut report, "Registry Run keys", "complete", 4, "read");
        assert!(report.partial);
        assert_eq!(report.sources.len(), 2);
        assert_eq!(report.sources[1].status, "complete");
    }

    /// The investigator is read-only by construction; this guard fails if a
    /// mutating or terminating API is introduced later. Tokens are assembled at
    /// runtime so this test's own text is not a match.
    #[test]
    fn source_contains_no_mutating_or_terminating_api() {
        let source = include_str!("startup.rs");
        let forbidden = [
            concat!("Reg", "SetValue"),
            concat!("Reg", "CreateKey"),
            concat!("Reg", "DeleteKey"),
            concat!("Reg", "DeleteValue"),
            concat!("Terminate", "Process"),
            concat!("Command", "::new"),
            concat!("std::process", "::Command"),
            concat!("remove", "_file"),
            concat!("remove", "_dir_all"),
            concat!("fs", "::write"),
            concat!("Control", "Service"),
            concat!("Set", "ServiceStatus"),
            concat!("Create", "ProcessW"),
            concat!("Shell", "Execute"),
        ];
        for token in forbidden {
            assert!(!source.contains(token), "read-only violation: {token}");
        }
    }

    #[test]
    fn parses_quoted_and_unquoted_commands_without_running_them() {
        assert_eq!(
            command_target(r#""C:\Program Files\App\app.exe" --flag"#),
            Some(r"C:\Program Files\App\app.exe".into())
        );
        assert_eq!(
            command_target(r"C:\App\app.exe /flag"),
            Some(r"C:\App\app.exe".into())
        );
        assert_eq!(command_target(r"C:\Program Files\app.exe"), None);
        assert_eq!(command_target(r#""C:\missing.exe"#), None);
        assert_eq!(
            command_target(r"%DOES_NOT_EXIST_SYSTEM_DOCTOR%\app.exe"),
            None
        );
        assert_eq!(command_target(r"C:\App\app.exe.bak"), None);
    }

    #[cfg(windows)]
    #[test]
    fn expands_environment_variables_for_matching() {
        let root = std::env::var("SystemRoot").expect("Windows supplies SystemRoot");
        assert_eq!(
            command_target(r"%SystemRoot%\not-a-real-target.exe"),
            Some(format!(r"{}\not-a-real-target.exe", root))
        );
    }
    /// Reads the live machine. Ignored by default so routine test runs stay
    /// hermetic; Phase 3A acceptance runs it explicitly.
    #[cfg(windows)]
    #[test]
    #[ignore = "reads live startup and process state; run explicitly for acceptance"]
    fn live_inventory_is_bounded_and_read_only() {
        use doctor_core::{ProcessMonitorConfig, ProcessMonitorHandle};
        let cores = std::thread::available_parallelism().map_or(1, |value| value.get());
        let config = ProcessMonitorConfig {
            interval_ms: 1_000,
            history_capacity: 12,
            shortlist: 8,
            logical_cores: cores as u32,
        };
        let mut monitor =
            ProcessMonitorHandle::start(config, crate::PlatformProcessCollector::new(cores))
                .expect("process monitor");
        std::thread::sleep(Duration::from_millis(2_600));
        let (collection, dashboard) = monitor.investigation_snapshot();
        monitor.shutdown();

        let started = Instant::now();
        let report = startup_inventory(collection, dashboard, &AtomicBool::new(false));
        let elapsed = started.elapsed();

        println!(
            "LIVE items={} processes={} sources={} findings={} partial={} sample_age_ms={} elapsed_ms={}",
            report.items.len(),
            report.processes.len(),
            report.sources.len(),
            report.findings.len(),
            report.partial,
            report.sample_age_ms,
            elapsed.as_millis()
        );
        for source in &report.sources {
            println!(
                "LIVE_SOURCE\t{}\t{}\t{}\t{}",
                source.name, source.status, source.items, source.detail
            );
        }
        for item in report
            .items
            .iter()
            .filter(|item| item.category == "applications")
        {
            println!(
                "LIVE_ITEM\t{}\t{}\t{}\t{:?}\t{}",
                item.source,
                item.name,
                item.command.as_deref().unwrap_or(""),
                item.enabled,
                item.running_pids.len()
            );
        }
        let mut rows: Vec<&BackgroundProcess> = report.processes.iter().collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.process.working_set_bytes.unwrap_or(0)));
        for row in rows.iter().take(10) {
            println!(
                "LIVE_PROCESS\t{}\t{}\t{}\t{}\t{}",
                row.process.pid,
                row.process.name,
                row.process.working_set_bytes.unwrap_or(0),
                row.process.private_committed_bytes.unwrap_or(0),
                row.executable.as_deref().unwrap_or("")
            );
        }

        assert!(report.captured_at_ms > 0);
        assert!(
            report.sampled_at_ms > 0,
            "the reused process sample is present"
        );
        assert!(report.sample_age_ms < 30_000);
        assert!(!report.items.is_empty(), "live startup inventory is empty");
        assert!(report.items.len() <= MAX_ITEMS);
        assert!(report.processes.len() <= doctor_core::MAX_COLLECTED_PROCESSES);
        assert!(elapsed < Duration::from_secs(MAX_SECONDS));
        assert!(!report.sources.is_empty());
        for item in &report.items {
            assert!(
                ["applications", "services", "tasks"].contains(&item.category.as_str()),
                "unexpected category {}",
                item.category
            );
            assert!(!item.name.is_empty());
        }
        for finding in &report.findings {
            let lowered = finding.to_lowercase();
            assert!(
                !lowered.contains("malicious"),
                "finding labels a process malicious"
            );
            assert!(
                !lowered.contains("unnecessary"),
                "finding labels a process unnecessary"
            );
        }
    }
}
