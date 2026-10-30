//! On-demand, read-only storage inspection.
//!
//! The walker never opens file data. Directories are opened with
//! `FILE_FLAG_OPEN_REPARSE_POINT` and enumerated through that handle, so a
//! reparse point is never traversed even if a parent path changes during the
//! scan. Cloud placeholders are reparse points with recall attributes and are
//! skipped rather than hydrated. All retained path metadata is bounded.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use doctor_core::storage::{
    ArtifactKind, CategorySize, FileSize, FolderSize, MAX_CANDIDATES, MAX_FILES, MAX_FOLDERS,
    MAX_ISSUES, ScanProgress, ScanResult, ScanState, StorageCandidate, StorageStatus,
    VolumeCapacity, category_for_extension, classify_artifact,
};

#[derive(Debug, Clone)]
pub struct ScanLimits {
    pub max_entries: u64,
    pub max_duration_ms: u64,
    pub max_link_entries: usize,
    pub max_depth: usize,
    pub max_entries_per_dir: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self {
            max_entries: 4_000_000,
            max_duration_ms: 900_000,
            max_link_entries: 2_000_000,
            max_depth: 256,
            max_entries_per_dir: 200_000,
        }
    }
}

pub struct StorageScanHandle {
    cancel: Arc<AtomicBool>,
    shared: Arc<Mutex<StorageStatus>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl StorageScanHandle {
    pub fn start(root: PathBuf) -> Result<Self, String> {
        validate_root(&root)?;
        let cancel = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(StorageStatus {
            progress: ScanProgress {
                state: ScanState::Running,
                root: root.display().to_string(),
                ..ScanProgress::default()
            },
            result: None,
        }));

        let thread_cancel = Arc::clone(&cancel);
        let thread_shared = Arc::clone(&shared);
        let thread_root = root.clone();
        let handle = thread::Builder::new()
            .name("doctor-storage-scan".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let result = scan_windows(
                    &thread_root,
                    ScanLimits::default(),
                    thread_cancel,
                    Some(Arc::clone(&thread_shared)),
                );
                let mut status = thread_shared
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                status.progress = ScanProgress {
                    state: result.state,
                    root: result.root.clone(),
                    files_examined: result.files_examined,
                    directories_examined: result.directories_examined,
                    logical_bytes: result.logical_bytes,
                    elapsed_ms: result.duration_ms,
                    message: result.issues.first().cloned(),
                };
                status.result = Some(result);
            })
            .map_err(|error| format!("could not start the storage scan: {error}"))?;

        Ok(Self {
            cancel,
            shared,
            thread: Mutex::new(Some(handle)),
        })
    }

    pub fn status(&self) -> StorageStatus {
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn is_running(&self) -> bool {
        self.status().progress.state == ScanState::Running
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn shutdown(&self) {
        self.cancel();
        if let Some(handle) = self
            .thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

/// Synchronous entry point for tests and examples. The Tauri shell uses
/// [`StorageScanHandle`] so the UI thread never performs filesystem work.
pub fn scan_once(root: &Path, limits: ScanLimits, cancel: Arc<AtomicBool>) -> ScanResult {
    scan_windows(root, limits, cancel, None)
}

#[derive(Debug, Clone, Default)]
struct DirSummary {
    logical: u64,
    allocated: u64,
    incomplete: bool,
    venv_marker: bool,
}

#[derive(Debug, Default)]
struct Markers {
    node: bool,
    rust: bool,
    python: bool,
    generic: bool,
}

impl Markers {
    fn observe(&mut self, name: &str) {
        match name.to_ascii_lowercase().as_str() {
            "package.json" | "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" => {
                self.node = true
            }
            "cargo.toml" => self.rust = true,
            "pyproject.toml" | "requirements.txt" | "pipfile" | "setup.py" => self.python = true,
            "go.mod" | "cmakelists.txt" | "makefile" | "build.gradle" | "pom.xml" | "deno.json" => {
                self.generic = true
            }
            _ => {}
        }
    }

    fn corroborates(&self, kind: ArtifactKind, child_venv: bool) -> bool {
        match kind {
            ArtifactKind::NodeModules => self.node,
            ArtifactKind::RustTarget => self.rust,
            ArtifactKind::PythonEnvironment => self.python || child_venv,
            ArtifactKind::BuildOutput => self.node || self.rust || self.python || self.generic,
            ArtifactKind::GeneratedCache => self.node || self.rust || self.python || self.generic,
            _ => false,
        }
    }
}

fn artifact_kind(name: &str) -> Option<ArtifactKind> {
    match name.to_ascii_lowercase().as_str() {
        "node_modules" => Some(ArtifactKind::NodeModules),
        "target" => Some(ArtifactKind::RustTarget),
        ".venv" | "venv" => Some(ArtifactKind::PythonEnvironment),
        "dist" | "build" | "out" | "obj" => Some(ArtifactKind::BuildOutput),
        "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".next" | ".nuxt" | ".turbo"
        | ".parcel-cache" => Some(ArtifactKind::GeneratedCache),
        ".gradle" | ".cache" => Some(ArtifactKind::GeneratedCache),
        _ => None,
    }
}

fn is_self_corroborating(kind: ArtifactKind, name: &str) -> bool {
    kind == ArtifactKind::GeneratedCache
        && matches!(
            name.to_ascii_lowercase().as_str(),
            "__pycache__"
                | ".pytest_cache"
                | ".mypy_cache"
                | ".next"
                | ".nuxt"
                | ".turbo"
                | ".parcel-cache"
        )
}

fn kind_label(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::NodeModules => "node_modules",
        ArtifactKind::RustTarget => "rust_target",
        ArtifactKind::PythonEnvironment => "python_environment",
        ArtifactKind::BuildOutput => "build_output",
        ArtifactKind::GeneratedCache => "generated_cache",
        ArtifactKind::Archive => "archive",
        ArtifactKind::Installer => "installer",
        ArtifactKind::DockerData => "docker_data",
    }
}

fn join_rel(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}\\{name}")
    }
}

fn parent_rel(rel: &str) -> Option<String> {
    if rel.is_empty() {
        return None;
    }
    Some(match rel.rfind('\\') {
        Some(index) => rel[..index].to_string(),
        None => String::new(),
    })
}

fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn in_download_area(rel: &str, root_is_download_area: bool) -> bool {
    root_is_download_area
        || rel.split('\\').any(|part| {
            part.eq_ignore_ascii_case("downloads")
                || part.eq_ignore_ascii_case("desktop")
                || part.eq_ignore_ascii_case("installers")
        })
}

fn is_docker_location(parent: &str, name: &str) -> bool {
    if !name.eq_ignore_ascii_case("docker") && !name.eq_ignore_ascii_case("dockerdesktop") {
        return false;
    }
    let parent = parent.to_ascii_lowercase();
    parent.ends_with("appdata\\local")
        || parent.ends_with("appdata\\roaming")
        || parent.ends_with("programdata")
}

fn unix_seconds_from_filetime(filetime: i64) -> Option<i64> {
    if filetime <= 0 {
        return None;
    }
    // 100 ns ticks from 1601-01-01 to 1970-01-01.
    Some(filetime / 10_000_000 - 11_644_473_600)
}

fn older_than_a_year(filetime: i64, now: SystemTime) -> bool {
    let Some(unix) = unix_seconds_from_filetime(filetime) else {
        return false;
    };
    let Some(now) = now.duration_since(UNIX_EPOCH).ok() else {
        return false;
    };
    (now.as_secs() as i64).saturating_sub(unix) > 365 * 86_400
}

#[cfg(not(windows))]
fn validate_root(_root: &Path) -> Result<(), String> {
    Err("storage scanning is implemented for Windows in this build".into())
}

#[cfg(not(windows))]
fn scan_windows(
    root: &Path,
    _limits: ScanLimits,
    _cancel: Arc<AtomicBool>,
    _progress: Option<Arc<Mutex<StorageStatus>>>,
) -> ScanResult {
    ScanResult {
        root: root.display().to_string(),
        state: ScanState::Failed,
        issues: vec!["storage scanning is implemented for Windows in this build".into()],
        ..ScanResult::default()
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_NO_MORE_FILES, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
        FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO,
        FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FileAttributeTagInfo, FileIdBothDirectoryInfo,
        FileIdBothDirectoryRestartInfo, FileIdInfo, GetDiskFreeSpaceExW, GetDriveTypeW,
        GetFileInformationByHandleEx, GetVolumePathNameW, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::WindowsProgramming::DRIVE_REMOTE;

    pub struct DirHandle(pub HANDLE);

    impl Drop for DirHandle {
        fn drop(&mut self) {
            if self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub fn wide_no_prefix(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        let mut out = Vec::with_capacity(wide.len() + 8);
        if !(wide.starts_with(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16])) {
            out.extend("\\\\?\\".encode_utf16());
        }
        out.extend(wide);
        out.push(0);
        out
    }

    pub fn open_dir(path: &Path) -> Result<DirHandle, u32> {
        let wide = wide_path(path);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS
                    | FILE_FLAG_OPEN_REPARSE_POINT
                    | FILE_FLAG_OPEN_NO_RECALL,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(unsafe { GetLastError() })
        } else {
            Ok(DirHandle(handle))
        }
    }

    pub fn attributes(handle: HANDLE) -> Option<u32> {
        let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileAttributeTagInfo,
                &mut info as *mut _ as *mut c_void,
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        (ok != 0).then_some(info.FileAttributes)
    }

    pub fn directory_identity(handle: HANDLE) -> Option<[u8; 16]> {
        let mut info = FILE_ID_INFO::default();
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                &mut info as *mut _ as *mut c_void,
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        (ok != 0).then_some(info.FileId.Identifier)
    }

    pub fn capacity(path: &Path) -> Option<super::VolumeCapacity> {
        let wide = wide_path(path);
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        let ok =
            unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
        (ok != 0).then_some(super::VolumeCapacity {
            total_bytes: total,
            available_bytes: available,
            total_free_bytes: free,
        })
    }

    pub fn is_remote_volume(path: &Path) -> bool {
        let wide = wide_path(&volume_root(path));
        unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_REMOTE }
    }

    pub fn volume_root(path: &Path) -> PathBuf {
        let wide = wide_no_prefix(path);
        let mut buffer = vec![0u16; 261];
        let ok =
            unsafe { GetVolumePathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
        if ok == 0 {
            return path.to_path_buf();
        }
        let len = buffer.iter().position(|value| *value == 0).unwrap_or(0);
        PathBuf::from(String::from_utf16_lossy(&buffer[..len]))
    }

    pub fn is_reparse(attributes: u32) -> bool {
        attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    pub fn is_cloud(attributes: u32) -> bool {
        attributes
            & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_OFFLINE)
            != 0
    }

    pub struct Entry {
        pub name: String,
        pub attributes: u32,
        pub is_dir: bool,
        pub end_of_file: u64,
        pub allocation: u64,
        pub last_write: i64,
        pub file_id: u64,
    }

    /// Handle-based enumeration. The buffer is consumed before returning, so no
    /// entry names outlive it; the callback may recurse safely.
    pub fn for_each_entry(handle: HANDLE, mut visit: impl FnMut(Entry) -> bool) -> Result<(), u32> {
        const BUFFER_BYTES: usize = 64 * 1024;
        let mut buffer = vec![0u64; BUFFER_BYTES / 8];
        let mut class = FileIdBothDirectoryRestartInfo;
        loop {
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    class,
                    buffer.as_mut_ptr() as *mut c_void,
                    BUFFER_BYTES as u32,
                )
            };
            if ok == 0 {
                let error = unsafe { GetLastError() };
                if error == ERROR_NO_MORE_FILES {
                    return Ok(());
                }
                return Err(error);
            }
            class = FileIdBothDirectoryInfo;
            let base = buffer.as_ptr() as *const u8;
            let mut offset = 0usize;
            loop {
                if offset + size_of::<FILE_ID_BOTH_DIR_INFO>() > BUFFER_BYTES {
                    return Err(0);
                }
                let header: FILE_ID_BOTH_DIR_INFO =
                    unsafe { std::ptr::read_unaligned(base.add(offset) as *const _) };
                let name_offset = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
                let name_len = header.FileNameLength as usize / 2;
                if offset + name_offset + name_len * 2 > BUFFER_BYTES {
                    return Err(0);
                }
                let name_ptr = unsafe { base.add(offset + name_offset) as *const u16 };
                let name = String::from_utf16_lossy(unsafe {
                    std::slice::from_raw_parts(name_ptr, name_len)
                });
                if name != "." && name != ".." {
                    let entry = Entry {
                        name,
                        attributes: header.FileAttributes,
                        is_dir: header.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                        end_of_file: header.EndOfFile.max(0) as u64,
                        allocation: header.AllocationSize.max(0) as u64,
                        last_write: header.LastWriteTime,
                        file_id: header.FileId as u64,
                    };
                    if !visit(entry) {
                        return Ok(());
                    }
                }
                let next = header.NextEntryOffset as usize;
                if next == 0 {
                    break;
                }
                offset = offset.saturating_add(next);
            }
        }
    }
}

#[cfg(windows)]
use win::*;

#[cfg(windows)]
fn validate_root(root: &Path) -> Result<(), String> {
    use std::os::windows::fs::MetadataExt;

    if !root.is_absolute() {
        return Err("Enter an absolute folder path, for example C:\\Users.".into());
    }
    if root.to_string_lossy().starts_with("\\\\") {
        return Err("Network and UNC paths are not scanned by default.".into());
    }
    let meta = std::fs::symlink_metadata(root)
        .map_err(|error| format!("The folder could not be read: {error}"))?;
    if !meta.is_dir() {
        return Err("The selected path is not a folder.".into());
    }
    if is_reparse(meta.file_attributes()) {
        return Err("The selected folder is a reparse point. Choose its target instead.".into());
    }
    if is_remote_volume(root) {
        return Err("Network drives are not scanned by default.".into());
    }
    Ok(())
}

#[cfg(windows)]
struct Scanner {
    display_root: String,
    download_root: bool,
    cancel: Arc<AtomicBool>,
    limits: ScanLimits,
    started: Instant,
    progress: Option<Arc<Mutex<StorageStatus>>>,
    last_publish: Instant,
    entries: u64,
    files: u64,
    directories: u64,
    logical: u64,
    allocated: u64,
    duplicate_links: u64,
    skipped_reparse: u64,
    skipped_cloud: u64,
    inaccessible: u64,
    disappeared: u64,
    truncated: bool,
    link_tracking_limited: bool,
    issues: Vec<String>,
    seen_files: HashSet<u64>,
    seen_dirs: HashSet<[u8; 16]>,
    folders: Vec<FolderSize>,
    files_top: Vec<FileSize>,
    categories: BTreeMap<&'static str, CategorySize>,
    candidates: Vec<StorageCandidate>,
    halting: Option<ScanState>,
    volume: Option<VolumeCapacity>,
}

#[cfg(windows)]
impl Scanner {
    fn stop_requested(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn note_issue(&mut self, message: impl Into<String>) {
        if self.issues.len() >= MAX_ISSUES {
            return;
        }
        let message = message.into();
        if !self.issues.iter().any(|existing| existing == &message) {
            self.issues.push(message);
        }
    }

    fn publish(&self, state: ScanState) {
        let Some(shared) = &self.progress else {
            return;
        };
        let mut status = shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        status.progress = ScanProgress {
            state,
            root: self.display_root.clone(),
            files_examined: self.files,
            directories_examined: self.directories,
            logical_bytes: self.logical,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
            message: None,
        };
    }

    fn publish_if_due(&mut self) {
        if self.last_publish.elapsed() >= Duration::from_millis(250) {
            self.publish(ScanState::Running);
            self.last_publish = Instant::now();
        }
    }

    fn retain_folder(&mut self, folder: FolderSize) {
        self.folders.push(folder);
        if self.folders.len() > MAX_FOLDERS * 2 {
            self.folders
                .sort_by_key(|entry| std::cmp::Reverse(entry.logical_bytes));
            self.folders.truncate(MAX_FOLDERS);
        }
    }

    fn retain_file(&mut self, file: FileSize) {
        self.files_top.push(file);
        if self.files_top.len() > MAX_FILES * 2 {
            self.files_top
                .sort_by_key(|entry| std::cmp::Reverse(entry.logical_bytes));
            self.files_top.truncate(MAX_FILES);
        }
    }

    fn retain_candidate(&mut self, candidate: StorageCandidate) {
        self.candidates.push(candidate);
        if self.candidates.len() > MAX_CANDIDATES * 2 {
            self.candidates
                .sort_by_key(|entry| std::cmp::Reverse(entry.logical_bytes));
            self.candidates.truncate(MAX_CANDIDATES);
        }
    }

    fn scan_dir(&mut self, path: &Path, rel: &str, depth: usize) -> DirSummary {
        let mut summary = DirSummary::default();
        if self.halting.is_some() {
            summary.incomplete = true;
            return summary;
        }
        if depth > self.limits.max_depth {
            self.truncated = true;
            self.note_issue(
                "The maximum folder depth was reached; deeper entries were not examined.",
            );
            summary.incomplete = true;
            return summary;
        }
        if self.started.elapsed() >= Duration::from_millis(self.limits.max_duration_ms) {
            self.truncated = true;
            self.halting = Some(ScanState::Complete);
            self.note_issue("The scan duration limit was reached; the scan is incomplete.");
            summary.incomplete = true;
            return summary;
        }
        let handle = match open_dir(path) {
            Ok(handle) => handle,
            Err(error) => {
                if error == 2 || error == 3 {
                    self.disappeared += 1;
                    self.note_issue("Some folders disappeared before they could be examined.");
                } else {
                    self.inaccessible += 1;
                    self.note_issue(
                        "Some folders could not be opened; their contents are not included.",
                    );
                }
                summary.incomplete = true;
                return summary;
            }
        };
        match attributes(handle.0) {
            Some(attrs) if is_reparse(attrs) => {
                self.skipped_reparse += 1;
                if is_cloud(attrs) {
                    self.skipped_cloud += 1;
                }
                return summary;
            }
            Some(_) => {}
            None => {
                self.inaccessible += 1;
                self.note_issue("Some folders could not be identified and were skipped.");
                summary.incomplete = true;
                return summary;
            }
        }
        if let Some(identity) = directory_identity(handle.0)
            && !self.seen_dirs.insert(identity)
        {
            self.skipped_reparse += 1;
            summary.incomplete = true;
            return summary;
        }

        self.directories += 1;
        let mut markers = Markers::default();
        let mut artifact_children: Vec<(String, ArtifactKind, DirSummary)> = Vec::new();
        let mut entries_in_dir = 0usize;

        let visit_result = for_each_entry(handle.0, |entry| {
            self.entries += 1;
            entries_in_dir += 1;
            if self.stop_requested() {
                self.halting = Some(ScanState::Cancelled);
                return false;
            }
            if self.entries >= self.limits.max_entries {
                self.truncated = true;
                self.halting = Some(ScanState::Complete);
                self.note_issue("The entry limit was reached; the scan is incomplete.");
                return false;
            }
            if self.started.elapsed() >= Duration::from_millis(self.limits.max_duration_ms) {
                self.truncated = true;
                self.halting = Some(ScanState::Complete);
                self.note_issue("The scan duration limit was reached; the scan is incomplete.");
                return false;
            }
            if entries_in_dir > self.limits.max_entries_per_dir {
                self.truncated = true;
                self.note_issue("A folder contained too many entries to examine completely.");
                summary.incomplete = true;
                return false;
            }
            if is_reparse(entry.attributes) {
                self.skipped_reparse += 1;
                if is_cloud(entry.attributes) {
                    self.skipped_cloud += 1;
                }
                return true;
            }
            if entry.is_dir {
                let child_rel = join_rel(rel, &entry.name);
                let child = self.scan_dir(&path.join(&entry.name), &child_rel, depth + 1);
                summary.logical = summary.logical.saturating_add(child.logical);
                summary.allocated = summary.allocated.saturating_add(child.allocated);
                summary.incomplete |= child.incomplete;
                if child.venv_marker {
                    markers.python = true;
                }
                if let Some(kind) = artifact_kind(&entry.name)
                    && artifact_children.len() < 512
                {
                    artifact_children.push((child_rel, kind, child));
                }
                return true;
            }

            if entry.name.eq_ignore_ascii_case("pyvenv.cfg") {
                summary.venv_marker = true;
            }
            markers.observe(&entry.name);
            self.files += 1;
            let mut unique = true;
            if entry.file_id != 0 && self.entries < self.limits.max_entries {
                if self.seen_files.contains(&entry.file_id) {
                    self.duplicate_links += 1;
                    unique = false;
                } else if self.seen_files.len() < self.limits.max_link_entries {
                    self.seen_files.insert(entry.file_id);
                } else {
                    self.link_tracking_limited = true;
                    self.note_issue("Hard-link tracking reached its limit; sizes may count linked files more than once.");
                }
            }
            if !unique {
                return true;
            }

            self.logical = self.logical.saturating_add(entry.end_of_file);
            self.allocated = self.allocated.saturating_add(entry.allocation);
            summary.logical = summary.logical.saturating_add(entry.end_of_file);
            summary.allocated = summary.allocated.saturating_add(entry.allocation);

            let extension = extension(&entry.name);
            let category = category_for_extension(&extension);
            let bucket = self
                .categories
                .entry(category)
                .or_insert_with(|| CategorySize {
                    category: category.to_string(),
                    ..CategorySize::default()
                });
            bucket.logical_bytes = bucket.logical_bytes.saturating_add(entry.end_of_file);
            bucket.allocated_bytes = bucket.allocated_bytes.saturating_add(entry.allocation);
            bucket.files += 1;

            self.retain_file(FileSize {
                path: join_rel(rel, &entry.name),
                logical_bytes: entry.end_of_file,
                allocated_bytes: Some(entry.allocation),
            });

            if older_than_a_year(entry.last_write, SystemTime::now())
                && in_download_area(rel, self.download_root)
            {
                let kind = match extension.as_str() {
                    "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "iso" => {
                        Some(ArtifactKind::Archive)
                    }
                    "exe" | "msi" | "msix" | "appx" => Some(ArtifactKind::Installer),
                    _ => None,
                };
                if let Some(kind) = kind {
                    self.retain_candidate(StorageCandidate {
                        path: join_rel(rel, &entry.name),
                        kind: kind_label(kind).to_string(),
                        logical_bytes: entry.end_of_file,
                        allocated_bytes: Some(entry.allocation),
                        classification: classify_artifact(kind, false, true),
                    });
                }
            }
            self.publish_if_due();
            true
        });

        if let Err(error) = visit_result {
            if error == 0 {
                self.note_issue(
                    "A folder returned malformed enumeration data and was only partly read.",
                );
            } else {
                self.inaccessible += 1;
                self.note_issue("A folder could not be enumerated completely.");
            }
            summary.incomplete = true;
        }

        for (child_rel, kind, child) in artifact_children {
            let name = child_rel.rsplit('\\').next().unwrap_or(&child_rel);
            let corroborated =
                markers.corroborates(kind, child.venv_marker) || is_self_corroborating(kind, name);
            if !corroborated
                && !matches!(
                    kind,
                    ArtifactKind::NodeModules
                        | ArtifactKind::RustTarget
                        | ArtifactKind::PythonEnvironment
                )
            {
                continue;
            }
            let classification = classify_artifact(kind, corroborated, false);
            self.retain_candidate(StorageCandidate {
                path: child_rel,
                kind: kind_label(kind).to_string(),
                logical_bytes: child.logical,
                allocated_bytes: Some(child.allocated),
                classification,
            });
        }

        if let Some(parent) = parent_rel(rel) {
            let name = rel.rsplit('\\').next().unwrap_or(rel);
            if is_docker_location(&parent, name) {
                self.retain_candidate(StorageCandidate {
                    path: rel.to_string(),
                    kind: kind_label(ArtifactKind::DockerData).to_string(),
                    logical_bytes: summary.logical,
                    allocated_bytes: Some(summary.allocated),
                    classification: classify_artifact(ArtifactKind::DockerData, false, false),
                });
            }
        }

        self.retain_folder(FolderSize {
            path: rel.to_string(),
            parent: parent_rel(rel),
            logical_bytes: summary.logical,
            allocated_bytes: summary.allocated,
            incomplete: summary.incomplete,
        });
        self.publish_if_due();
        summary
    }
}

#[cfg(windows)]
fn scan_windows(
    root: &Path,
    limits: ScanLimits,
    cancel: Arc<AtomicBool>,
    progress: Option<Arc<Mutex<StorageStatus>>>,
) -> ScanResult {
    let display_root = root.display().to_string();
    let download_root = root.components().any(|component| {
        component
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("downloads")
            || component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("desktop")
            || component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("installers")
    });

    let mut scanner = Scanner {
        display_root: display_root.clone(),
        download_root,
        cancel: Arc::clone(&cancel),
        limits,
        started: Instant::now(),
        progress,
        last_publish: Instant::now(),
        entries: 0,
        files: 0,
        directories: 0,
        logical: 0,
        allocated: 0,
        duplicate_links: 0,
        skipped_reparse: 0,
        skipped_cloud: 0,
        inaccessible: 0,
        disappeared: 0,
        truncated: false,
        link_tracking_limited: false,
        issues: Vec::new(),
        seen_files: HashSet::new(),
        seen_dirs: HashSet::new(),
        folders: Vec::new(),
        files_top: Vec::new(),
        categories: BTreeMap::new(),
        candidates: Vec::new(),
        halting: None,
        volume: capacity(root),
    };

    let mut failed = false;
    if let Err(error) = open_dir(root) {
        scanner.halting = Some(ScanState::Failed);
        scanner.note_issue(format!("The scan root could not be opened ({error})."));
        failed = true;
    } else {
        // Open once to validate, then let scan_dir own its handle.
        scanner.scan_dir(root, "", 0);
    }

    let state = if cancel.load(Ordering::Relaxed) {
        ScanState::Cancelled
    } else if failed {
        ScanState::Failed
    } else {
        ScanState::Complete
    };
    scanner.publish(state);

    scanner
        .folders
        .sort_by_key(|entry| std::cmp::Reverse(entry.logical_bytes));
    scanner.folders.truncate(MAX_FOLDERS);
    scanner
        .files_top
        .sort_by_key(|entry| std::cmp::Reverse(entry.logical_bytes));
    scanner.files_top.truncate(MAX_FILES);
    scanner
        .candidates
        .sort_by_key(|entry| std::cmp::Reverse(entry.logical_bytes));
    scanner.candidates.truncate(MAX_CANDIDATES);
    let mut categories: Vec<CategorySize> = scanner.categories.into_values().collect();
    categories.sort_by_key(|entry| std::cmp::Reverse(entry.logical_bytes));

    let complete = state == ScanState::Complete
        && !scanner.truncated
        && scanner.inaccessible == 0
        && scanner.disappeared == 0
        && !scanner.link_tracking_limited;

    ScanResult {
        root: display_root,
        state,
        complete,
        duration_ms: scanner.started.elapsed().as_millis() as u64,
        volume: scanner.volume,
        files_examined: scanner.files,
        directories_examined: scanner.directories,
        logical_bytes: scanner.logical,
        allocated_bytes: scanner.allocated,
        unknown_allocation_files: 0,
        duplicate_links: scanner.duplicate_links,
        skipped_reparse: scanner.skipped_reparse,
        skipped_cloud: scanner.skipped_cloud,
        inaccessible: scanner.inaccessible,
        disappeared: scanner.disappeared,
        truncated: scanner.truncated,
        link_tracking_limited: scanner.link_tracking_limited,
        issues: scanner.issues,
        folders: scanner.folders,
        files: scanner.files_top,
        categories,
        candidates: scanner.candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_parents_and_joins_are_stable() {
        assert_eq!(join_rel("", "a"), "a");
        assert_eq!(join_rel("a", "b"), "a\\b");
        assert_eq!(parent_rel("a\\b"), Some("a".into()));
        assert_eq!(parent_rel("a"), Some(String::new()));
        assert_eq!(parent_rel(""), None);
    }

    #[test]
    fn artifact_names_are_case_insensitive_but_generic_names_need_evidence() {
        assert_eq!(
            artifact_kind("NODE_MODULES"),
            Some(ArtifactKind::NodeModules)
        );
        assert_eq!(artifact_kind("Target"), Some(ArtifactKind::RustTarget));
        assert_eq!(artifact_kind("bin"), None);
        assert_eq!(artifact_kind("random"), None);
        assert!(is_self_corroborating(
            ArtifactKind::GeneratedCache,
            "__pycache__"
        ));
        assert!(!is_self_corroborating(
            ArtifactKind::GeneratedCache,
            ".cache"
        ));
    }

    #[test]
    fn docker_is_only_recognized_in_known_locations() {
        assert!(is_docker_location("appdata\\local", "Docker"));
        assert!(is_docker_location("ProgramData", "docker"));
        assert!(!is_docker_location("projects", "docker"));
    }

    #[cfg(windows)]
    #[test]
    fn cloud_attributes_are_recognized() {
        assert!(is_cloud(0x0040_0000));
        assert!(is_cloud(0x0004_0000));
        assert!(is_cloud(0x1000));
        assert!(!is_cloud(0x10));
    }
}
