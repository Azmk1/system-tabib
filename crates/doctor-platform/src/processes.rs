//! Windows process observation and memory accounting.
//!
//! The system sampler remains on `sysinfo`; this adapter uses Win32 directly for
//! process identity, CPU-time deltas and the distinction between resident
//! working set and private committed memory. A process that cannot be opened is
//! represented as denied with null counters, never as zero usage.

/// Wall-clock cost of one process pass, in microseconds. `snapshot` covers the
/// toolhelp calls, `open` includes the full/limited `OpenProcess` attempts,
/// `cpu` and `memory` cover the counter calls. `total` includes sorting, the
/// memory breakdown, and all bookkeeping; stage sums need not equal it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessTimings {
    pub snapshot_micros: u64,
    pub open_micros: u64,
    pub cpu_micros: u64,
    pub memory_micros: u64,
    pub total_micros: u64,
}

#[cfg(not(windows))]
mod platform {
    use doctor_core::{ProcessCollection, ProcessCollector};

    /// Non-Windows builds remain compilable, but process investigation is a
    /// Windows-first feature. The UI displays this explicit unavailable state.
    pub struct UnsupportedProcessCollector {
        reason: String,
    }

    impl UnsupportedProcessCollector {
        pub fn new(_core_count: usize) -> Self {
            Self {
                reason: "process investigation is available on Windows first; this platform adapter is not implemented".into(),
            }
        }
    }

    impl ProcessCollector for UnsupportedProcessCollector {
        fn collect(&mut self) -> ProcessCollection {
            ProcessCollection::unavailable(crate::now_ms(), self.reason.clone())
        }
    }

    pub type PlatformProcessCollector = UnsupportedProcessCollector;
}

#[cfg(windows)]
mod platform {
    use super::ProcessTimings;
    use std::collections::{HashMap, HashSet};
    use std::mem::{size_of, zeroed};
    use std::time::Instant;

    use doctor_core::{
        MAX_COLLECTED_PROCESSES, ProcessAccess, ProcessCollection, ProcessCollector, ProcessEntry,
        ProcessKey, ProcessStatus, SystemMemoryBreakdown,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, FILETIME, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        GetPerformanceInfo, GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
        PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_VM_READ,
    };

    const SOURCE_PROCESS: &str =
        "Win32 CreateToolhelp32Snapshot + GetProcessTimes + GetProcessMemoryInfo";
    const SOURCE_DENIED: &str = "Win32 CreateToolhelp32Snapshot + OpenProcess";

    pub struct WindowsProcessCollector {
        core_count: u32,
        /// Keyed by PID + creation time, so a recycled PID starts a fresh delta.
        baseline: HashMap<ProcessKey, (u64, u64)>,
        last_timings: ProcessTimings,
    }

    impl WindowsProcessCollector {
        pub fn new(core_count: usize) -> Self {
            Self {
                core_count: core_count.max(1) as u32,
                baseline: HashMap::new(),
                last_timings: ProcessTimings::default(),
            }
        }

        pub fn last_timings(&self) -> ProcessTimings {
            self.last_timings
        }

        fn collect_inner(&mut self, captured_at_ms: u64) -> ProcessCollection {
            let total_start = Instant::now();
            let snapshot_start = Instant::now();
            let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
            if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
                self.last_timings = ProcessTimings {
                    total_micros: total_start.elapsed().as_micros() as u64,
                    ..ProcessTimings::default()
                };
                return ProcessCollection::unavailable(
                    captured_at_ms,
                    format!(
                        "CreateToolhelp32Snapshot failed (Windows error {})",
                        unsafe { windows_sys::Win32::Foundation::GetLastError() }
                    ),
                );
            }
            let mut snapshot_micros = snapshot_start.elapsed().as_micros() as u64;

            let mut entries: Vec<ProcessEntry> = Vec::new();
            let mut next_baseline: HashMap<ProcessKey, (u64, u64)> = HashMap::new();
            let mut process_count = 0usize;
            let mut observed_count = 0usize;
            let mut denied_count = 0usize;
            let mut working_set_sum = 0u64;
            let mut private_sum = 0u64;

            let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut has_entry = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
            let mut open_micros = 0u64;
            let mut cpu_micros = 0u64;
            let mut memory_micros = 0u64;
            while has_entry {
                process_count += 1;
                let pid = entry.th32ProcessID;
                let name = process_name(&entry);
                if pid != 0 {
                    let mut observed = observe_process(
                        pid,
                        &name,
                        captured_at_ms,
                        self.core_count,
                        &self.baseline,
                    );
                    observed.entry.parent_pid =
                        (entry.th32ParentProcessID != 0).then_some(entry.th32ParentProcessID);
                    open_micros = open_micros.saturating_add(observed.open_micros);
                    cpu_micros = cpu_micros.saturating_add(observed.cpu_micros);
                    memory_micros = memory_micros.saturating_add(observed.memory_micros);
                    if let Some(cpu_total) = observed.cpu_total_100ns {
                        next_baseline.insert(observed.key, (cpu_total, captured_at_ms));
                    }
                    if observed.entry.working_set_bytes.is_some()
                        || observed.entry.private_committed_bytes.is_some()
                        || observed.entry.cpu_one_core_pct.is_some()
                    {
                        observed_count += 1;
                    }
                    if observed.entry.access == ProcessAccess::Denied {
                        denied_count += 1;
                    }
                    working_set_sum = working_set_sum
                        .saturating_add(observed.entry.working_set_bytes.unwrap_or(0));
                    private_sum = private_sum
                        .saturating_add(observed.entry.private_committed_bytes.unwrap_or(0));
                    entries.push(observed.entry);
                }
                entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
                let next_start = Instant::now();
                has_entry = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
                snapshot_micros =
                    snapshot_micros.saturating_add(next_start.elapsed().as_micros() as u64);
            }
            unsafe { CloseHandle(snapshot) };

            // The collector is the only place that sees the full list. Keep a
            // hard bound even on a machine with an unusual process count.
            if entries.len() > MAX_COLLECTED_PROCESSES {
                entries.sort_by(|a, b| {
                    b.private_committed_bytes
                        .cmp(&a.private_committed_bytes)
                        .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
                        .then_with(|| {
                            b.cpu_one_core_pct
                                .partial_cmp(&a.cpu_one_core_pct)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                        .then_with(|| a.pid.cmp(&b.pid))
                });
                entries.truncate(MAX_COLLECTED_PROCESSES);
            }
            // Keep the CPU-delta map bounded by the rows we actually return.
            // A process that rises into the shortlist later starts a fresh
            // baseline rather than letting the map grow with every PID seen.
            let kept: HashSet<ProcessKey> = entries.iter().map(ProcessEntry::key).collect();
            next_baseline.retain(|key, _| kept.contains(key));
            entries.sort_by_key(|entry| entry.pid);

            self.baseline = next_baseline;
            let memory = memory_breakdown(working_set_sum, private_sum, observed_count);
            self.last_timings = ProcessTimings {
                snapshot_micros,
                open_micros,
                cpu_micros,
                memory_micros,
                total_micros: total_start.elapsed().as_micros() as u64,
            };
            ProcessCollection {
                captured_at_ms,
                processes: entries,
                process_count,
                observed_count,
                denied_count,
                memory,
                error: None,
            }
        }
    }

    impl ProcessCollector for WindowsProcessCollector {
        fn collect(&mut self) -> ProcessCollection {
            self.collect_inner(crate::now_ms())
        }
    }

    pub type PlatformProcessCollector = WindowsProcessCollector;

    struct Observed {
        key: ProcessKey,
        entry: ProcessEntry,
        cpu_total_100ns: Option<u64>,
        open_micros: u64,
        cpu_micros: u64,
        memory_micros: u64,
    }

    fn observe_process(
        pid: u32,
        name: &str,
        captured_at_ms: u64,
        core_count: u32,
        baseline: &HashMap<ProcessKey, (u64, u64)>,
    ) -> Observed {
        let open_start = Instant::now();
        let (handle, limited, error) = open_process(pid);
        let open_micros = open_start.elapsed().as_micros() as u64;
        let Some(handle) = handle else {
            let status = if error == 87 {
                ProcessStatus::Exited
            } else if error == ERROR_ACCESS_DENIED {
                ProcessStatus::AccessDenied
            } else {
                ProcessStatus::Unknown
            };
            return Observed {
                key: ProcessKey {
                    pid,
                    started_at_ms: 0,
                },
                entry: ProcessEntry {
                    pid,
                    started_at_ms: 0,
                    name: name.to_string(),
                    parent_pid: None,
                    status,
                    access: ProcessAccess::Denied,
                    access_note: Some(format!("OpenProcess denied (Windows error {error})")),
                    cpu_one_core_pct: None,
                    cpu_total_pct: None,
                    working_set_bytes: None,
                    private_committed_bytes: None,
                    source: SOURCE_DENIED.into(),
                    history: Vec::new(),
                },
                cpu_total_100ns: None,
                open_micros,
                cpu_micros: 0,
                memory_micros: 0,
            };
        };

        let cpu_start = Instant::now();
        let times = process_times(handle);
        let cpu_micros = cpu_start.elapsed().as_micros() as u64;
        let memory_start = Instant::now();
        let memory = process_memory(handle);
        let memory_micros = memory_start.elapsed().as_micros() as u64;
        let started_at_ms = times.map_or(0, |times| filetime_to_unix_ms(times.0));
        let key = ProcessKey { pid, started_at_ms };
        let mut access_notes = Vec::new();
        if limited {
            access_notes.push("limited query handle".to_string());
        }
        let (cpu_one_core, cpu_total) = match times.and_then(|times| {
            let total = times.1.saturating_add(times.2);
            let previous = baseline.get(&key)?;
            normalize_cpu(
                previous.0,
                total,
                captured_at_ms.saturating_sub(previous.1),
                core_count,
            )
        }) {
            Some(value) => (Some(value), Some(value / core_count as f32)),
            None => (None, None),
        };
        if times.is_none() {
            access_notes.push("GetProcessTimes unavailable".into());
        } else if cpu_one_core.is_none() {
            access_notes.push("CPU baseline pending".into());
        }
        if memory.is_none() {
            access_notes.push("GetProcessMemoryInfo unavailable".into());
        }
        let access = if memory.is_some() && cpu_one_core.is_some() {
            ProcessAccess::Complete
        } else {
            ProcessAccess::Partial
        };
        let entry = ProcessEntry {
            pid,
            started_at_ms,
            name: name.to_string(),
            parent_pid: None,
            status: ProcessStatus::Running,
            access,
            access_note: if access_notes.is_empty() {
                None
            } else {
                Some(access_notes.join("; "))
            },
            cpu_one_core_pct: cpu_one_core,
            cpu_total_pct: cpu_total,
            working_set_bytes: memory.map(|memory| memory.0),
            private_committed_bytes: memory.map(|memory| memory.1),
            source: SOURCE_PROCESS.into(),
            history: Vec::new(),
        };
        let cpu_total_100ns = times.map(|times| times.1.saturating_add(times.2));
        unsafe { CloseHandle(handle) };
        Observed {
            key,
            entry,
            cpu_total_100ns,
            open_micros,
            cpu_micros,
            memory_micros,
        }
    }

    fn open_process(pid: u32) -> (Option<HANDLE>, bool, u32) {
        let full = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
        if !full.is_null() {
            return (Some(full), false, 0);
        }
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        let limited = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !limited.is_null() {
            (Some(limited), true, error)
        } else {
            (None, false, unsafe {
                windows_sys::Win32::Foundation::GetLastError()
            })
        }
    }

    /// `(creation FILETIME, kernel 100ns, user 100ns)`.
    fn process_times(handle: HANDLE) -> Option<(FILETIME, u64, u64)> {
        let mut creation = unsafe { zeroed::<FILETIME>() };
        let mut exit = unsafe { zeroed::<FILETIME>() };
        let mut kernel = unsafe { zeroed::<FILETIME>() };
        let mut user = unsafe { zeroed::<FILETIME>() };
        let ok =
            unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
        (ok != 0).then(|| (creation, filetime_to_u64(kernel), filetime_to_u64(user)))
    }

    fn process_memory(handle: HANDLE) -> Option<(u64, u64)> {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { zeroed() };
        counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = unsafe {
            GetProcessMemoryInfo(
                handle,
                &mut counters as *mut _ as *mut _,
                size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
        };
        (ok != 0).then_some((counters.WorkingSetSize as u64, counters.PrivateUsage as u64))
    }

    fn normalize_cpu(
        previous_100ns: u64,
        current_100ns: u64,
        elapsed_ms: u64,
        core_count: u32,
    ) -> Option<f32> {
        if elapsed_ms == 0 || current_100ns < previous_100ns {
            return None;
        }
        let delta = current_100ns - previous_100ns;
        let value = delta as f64 / (100.0 * elapsed_ms as f64);
        Some((value as f32).clamp(0.0, core_count as f32 * 100.0))
    }

    fn process_name(entry: &PROCESSENTRY32W) -> String {
        let end = entry
            .szExeFile
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
        if name.is_empty() {
            format!("PID {}", entry.th32ProcessID)
        } else {
            name
        }
    }

    fn filetime_to_u64(value: FILETIME) -> u64 {
        (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
    }

    /// FILETIME is 100 ns intervals since 1601-01-01 UTC.
    fn filetime_to_unix_ms(value: FILETIME) -> u64 {
        const EPOCH_OFFSET_100NS: u64 = 116_444_736_000_000_000;
        filetime_to_u64(value)
            .saturating_sub(EPOCH_OFFSET_100NS)
            .saturating_div(10_000)
    }

    fn memory_breakdown(
        working_set_sum: u64,
        private_sum: u64,
        observed_processes: usize,
    ) -> Option<SystemMemoryBreakdown> {
        let mut status: MEMORYSTATUSEX = unsafe { zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        let status_ok = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;

        let mut performance: PERFORMANCE_INFORMATION = unsafe { zeroed() };
        performance.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
        let performance_ok = unsafe {
            GetPerformanceInfo(
                &mut performance,
                size_of::<PERFORMANCE_INFORMATION>() as u32,
            )
        } != 0;
        let page_size = performance.PageSize.max(1) as u64;

        let total = if status_ok {
            status.ullTotalPhys
        } else if performance_ok {
            performance.PhysicalTotal as u64 * page_size
        } else {
            0
        };
        if total == 0 {
            return None;
        }
        let available = if status_ok {
            status.ullAvailPhys
        } else {
            performance.PhysicalAvailable as u64 * page_size
        };
        let (committed, limit, cache, kernel_paged, kernel_nonpaged) = if performance_ok {
            (
                performance.CommitTotal as u64 * page_size,
                performance.CommitLimit as u64 * page_size,
                Some(performance.SystemCache as u64 * page_size),
                Some(performance.KernelPaged as u64 * page_size),
                Some(performance.KernelNonpaged as u64 * page_size),
            )
        } else {
            (0, 0, None, None, None)
        };

        Some(SystemMemoryBreakdown {
            total_physical_bytes: total,
            available_physical_bytes: available,
            committed_bytes: committed,
            commit_limit_bytes: limit,
            system_cache_bytes: cache,
            kernel_paged_bytes: kernel_paged,
            kernel_nonpaged_bytes: kernel_nonpaged,
            process_working_set_sum_bytes: working_set_sum,
            process_private_committed_sum_bytes: private_sum,
            observed_processes,
            compressed_bytes: None,
            source: "Win32 GlobalMemoryStatusEx + GetPerformanceInfo; process GetProcessMemoryInfo".into(),
            notes: vec![
                "Process working-set sums overlap shared pages and system cache; they are not additive with physical memory.".into(),
                "Private committed memory is commit charge (may be paged), not resident RAM; its sum can exceed physical memory.".into(),
                "System cache and kernel counters overlap each other and process memory; no unaccounted-memory category is invented.".into(),
                "Available physical memory includes standby pages; this API pair does not break standby out as a separate category.".into(),
                "Memory compression is not exposed by these APIs on this build.".into(),
            ],
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cpu_normalization_uses_elapsed_wall_time() {
            assert_eq!(normalize_cpu(0, 10_000_000, 1_000, 8), Some(100.0));
            assert_eq!(normalize_cpu(0, 20_000_000, 1_000, 8), Some(200.0));
            assert_eq!(normalize_cpu(10, 5, 1_000, 8), None);
            assert_eq!(normalize_cpu(0, 10, 0, 8), None);
        }

        #[test]
        fn inaccessible_process_is_denied_not_zero_usage() {
            let observed = observe_process(u32::MAX, "unreachable", 0, 8, &HashMap::new());
            assert_eq!(observed.entry.access, ProcessAccess::Denied);
            assert_ne!(observed.entry.status, ProcessStatus::Running);
            assert!(observed.entry.cpu_one_core_pct.is_none());
            assert!(observed.entry.working_set_bytes.is_none());
            assert!(observed.entry.private_committed_bytes.is_none());
        }

        #[test]
        fn filetime_conversion_handles_the_epoch() {
            let value = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            assert_eq!(filetime_to_unix_ms(value), 0);
        }

        #[test]
        fn real_pass_reports_bounded_stage_timings() {
            let mut collector = WindowsProcessCollector::new(8);
            let _ = collector.collect();
            let timings = collector.last_timings();
            assert!(timings.total_micros > 0);
            assert!(timings.snapshot_micros > 0);
            assert!(timings.open_micros > 0);
            assert!(timings.cpu_micros > 0);
            assert!(timings.memory_micros > 0);
            assert!(timings.snapshot_micros <= timings.total_micros);
        }

        #[test]
        fn real_process_pass_reads_the_current_process_and_memory_categories() {
            let mut collector = WindowsProcessCollector::new(8);
            let first = collector.collect();
            assert!(first.error.is_none());
            assert!(first.process_count > 0);
            let current = first
                .processes
                .iter()
                .find(|process| process.pid == std::process::id())
                .expect("current process must be enumerable");
            assert_eq!(current.status, ProcessStatus::Running);
            assert!(
                current.working_set_bytes.unwrap_or(0) > 0,
                "current process must have a working set"
            );
            assert!(
                current.private_committed_bytes.unwrap_or(0) > 0,
                "current process must have private commit"
            );
            assert!(
                current.cpu_one_core_pct.is_none(),
                "first pass is a baseline"
            );
            let memory = first.memory.expect("memory categories");
            assert!(memory.total_physical_bytes > 0);
            assert!(memory.available_physical_bytes <= memory.total_physical_bytes);
            assert!(memory.committed_bytes > 0);
        }
    }
}

pub use platform::PlatformProcessCollector;
