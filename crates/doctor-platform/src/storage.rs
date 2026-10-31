//! On-demand, read-only storage inspection.
//!
//! The walker never opens file data. Directories are opened with
//! `FILE_FLAG_OPEN_REPARSE_POINT` and enumerated through that handle, so a
//! reparse point is never traversed even if a parent path changes during the
//! scan. Cloud placeholders are reparse points with recall attributes and are
//! skipped rather than hydrated. All retained path metadata is bounded.
//!
//! The hot path avoids per-entry wall-clock calls, per-entry path allocation and
//! repeated sorting of the retained top lists. A path is materialised only when
//! it can enter a bounded list; folder identity uses the 128-bit file ID and an
//! ancestor chain rather than a global directory set.

use std::cmp::{Ordering as CmpOrdering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use doctor_core::storage::{
    ArtifactKind, CategorySize, FileIdentity, FileSize, FolderSize, MAX_CANDIDATES, MAX_FILES,
    MAX_FOLDERS, MAX_ISSUES, ScanLimitsReport, ScanProgress, ScanResult, ScanState,
    ScanTermination, StorageCandidate, StorageStatus, VolumeCapacity, category_for_extension,
    classify_artifact,
};
use doctor_core::storage_plan::{CandidateObservation, RevalidationRecord, classify_revalidation};

#[derive(Debug, Clone)]
pub struct ScanLimits {
    pub max_entries: u64,
    pub max_duration_ms: u64,
    pub max_link_entries: usize,
    pub max_depth: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self {
            max_entries: doctor_core::storage::DEFAULT_MAX_ENTRIES,
            max_duration_ms: doctor_core::storage::DEFAULT_MAX_DURATION_MS,
            max_link_entries: doctor_core::storage::DEFAULT_MAX_LINK_ENTRIES,
            max_depth: doctor_core::storage::DEFAULT_MAX_DEPTH,
        }
    }
}

impl ScanLimits {
    pub fn report(&self) -> ScanLimitsReport {
        ScanLimitsReport {
            max_entries: self.max_entries,
            max_duration_ms: self.max_duration_ms,
            max_link_entries: self.max_link_entries,
            max_depth: self.max_depth,
        }
    }

    /// A bounded revalidation walk: enough to notice a material change, not a
    /// second full scan of a large dependency tree.
    pub fn revalidation() -> Self {
        Self {
            max_entries: 500_000,
            max_duration_ms: 5_000,
            max_link_entries: 500_000,
            max_depth: 64,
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

/// Revalidate one candidate without trusting a prior size. File candidates use
/// metadata only; directory candidates get one bounded walk. This never writes
/// to the candidate.
pub fn revalidate_candidate(
    root: &Path,
    candidate: &StorageCandidate,
    now_unix_ms: u64,
) -> RevalidationRecord {
    let path = root.join(&candidate.path);
    let metadata = std::fs::symlink_metadata(&path);
    let (exists, accessible, is_dir) = match &metadata {
        Ok(meta) => (true, true, meta.is_dir()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (false, true, false),
        Err(_) => (true, false, false),
    };
    let observation = if !exists {
        CandidateObservation {
            exists: false,
            accessible: false,
            identity: None,
            logical_bytes: 0,
            allocated_bytes: None,
            complete: false,
        }
    } else if !accessible {
        CandidateObservation {
            exists: true,
            accessible: false,
            identity: None,
            logical_bytes: 0,
            allocated_bytes: None,
            complete: false,
        }
    } else if is_dir {
        let result = scan_once(
            &path,
            ScanLimits::revalidation(),
            Arc::new(AtomicBool::new(false)),
        );
        CandidateObservation {
            exists: true,
            accessible: result.state != ScanState::Failed,
            identity: result.root_identity.clone(),
            logical_bytes: result.logical_bytes,
            allocated_bytes: Some(result.allocated_bytes),
            complete: result.complete,
        }
    } else {
        let meta = metadata.as_ref().expect("metadata was readable");
        CandidateObservation {
            exists: true,
            accessible: true,
            identity: file_identity_at(&path),
            logical_bytes: meta.len(),
            allocated_bytes: None,
            complete: true,
        }
    };
    classify_revalidation(candidate, &observation, now_unix_ms)
}

#[cfg(windows)]
fn file_identity_at(path: &Path) -> Option<FileIdentity> {
    win::file_identity(path)
}

#[cfg(not(windows))]
fn file_identity_at(_path: &Path) -> Option<FileIdentity> {
    None
}

#[derive(Debug, Clone, Default)]
struct DirSummary {
    logical: u64,
    allocated: u64,
    files: u64,
    incomplete: bool,
    venv_marker: bool,
    identity: Option<FileIdentity>,
    linked_files: u64,
    link_tracking_limited: bool,
}

impl DirSummary {
    fn add_child(&mut self, child: &Self) {
        self.logical = self.logical.saturating_add(child.logical);
        self.allocated = self.allocated.saturating_add(child.allocated);
        self.files = self.files.saturating_add(child.files);
        self.incomplete |= child.incomplete;
        self.linked_files = self.linked_files.saturating_add(child.linked_files);
        self.link_tracking_limited |= child.link_tracking_limited;
    }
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
        if name.eq_ignore_ascii_case("package.json")
            || name.eq_ignore_ascii_case("package-lock.json")
            || name.eq_ignore_ascii_case("yarn.lock")
            || name.eq_ignore_ascii_case("pnpm-lock.yaml")
        {
            self.node = true;
        } else if name.eq_ignore_ascii_case("cargo.toml") {
            self.rust = true;
        } else if name.eq_ignore_ascii_case("pyproject.toml")
            || name.eq_ignore_ascii_case("requirements.txt")
            || name.eq_ignore_ascii_case("pipfile")
            || name.eq_ignore_ascii_case("setup.py")
        {
            self.python = true;
        } else if name.eq_ignore_ascii_case("go.mod")
            || name.eq_ignore_ascii_case("cmakelists.txt")
            || name.eq_ignore_ascii_case("makefile")
            || name.eq_ignore_ascii_case("build.gradle")
            || name.eq_ignore_ascii_case("pom.xml")
            || name.eq_ignore_ascii_case("deno.json")
        {
            self.generic = true;
        }
    }

    fn corroborates(&self, kind: ArtifactKind, child_venv: bool) -> bool {
        match kind {
            ArtifactKind::NodeModules => self.node,
            ArtifactKind::RustTarget => self.rust,
            ArtifactKind::PythonEnvironment => self.python || child_venv,
            ArtifactKind::BuildOutput => self.node || self.rust || self.python || self.generic,
            ArtifactKind::GeneratedCache => self.node || self.rust || self.python || self.generic,
            ArtifactKind::AppCache => true,
            _ => false,
        }
    }
}

fn artifact_kind(parent: &str, name: &str) -> Option<ArtifactKind> {
    if name.eq_ignore_ascii_case("node_modules") {
        Some(ArtifactKind::NodeModules)
    } else if name.eq_ignore_ascii_case("target") {
        Some(ArtifactKind::RustTarget)
    } else if name.eq_ignore_ascii_case(".venv") || name.eq_ignore_ascii_case("venv") {
        Some(ArtifactKind::PythonEnvironment)
    } else if name.eq_ignore_ascii_case("dist")
        || name.eq_ignore_ascii_case("build")
        || name.eq_ignore_ascii_case("out")
        || name.eq_ignore_ascii_case("obj")
    {
        Some(ArtifactKind::BuildOutput)
    } else if name.eq_ignore_ascii_case("__pycache__")
        || name.eq_ignore_ascii_case(".pytest_cache")
        || name.eq_ignore_ascii_case(".mypy_cache")
        || name.eq_ignore_ascii_case(".next")
        || name.eq_ignore_ascii_case(".nuxt")
        || name.eq_ignore_ascii_case(".turbo")
        || name.eq_ignore_ascii_case(".parcel-cache")
        || name.eq_ignore_ascii_case(".gradle")
        || name.eq_ignore_ascii_case(".cache")
    {
        Some(ArtifactKind::GeneratedCache)
    } else if is_app_cache_location(parent)
        && (name.eq_ignore_ascii_case("cache")
            || name.eq_ignore_ascii_case("caches")
            || name.eq_ignore_ascii_case("gpucache")
            || name.eq_ignore_ascii_case("code cache")
            || name.eq_ignore_ascii_case("service worker")
            || name.eq_ignore_ascii_case("crashpad"))
    {
        Some(ArtifactKind::AppCache)
    } else {
        None
    }
}

fn is_app_cache_location(parent: &str) -> bool {
    if parent.eq_ignore_ascii_case("AppData\\Local")
        || parent.eq_ignore_ascii_case("AppData\\Roaming")
    {
        return true;
    }
    let lower = parent.to_ascii_lowercase();
    lower.starts_with("appdata\\local\\")
        || lower.starts_with("appdata\\roaming\\")
        || lower.contains("\\appdata\\local\\")
        || lower.contains("\\appdata\\roaming\\")
        || lower.ends_with("\\appdata\\local")
        || lower.ends_with("\\appdata\\roaming")
}

fn is_self_corroborating(kind: ArtifactKind, name: &str) -> bool {
    kind == ArtifactKind::GeneratedCache
        && (name.eq_ignore_ascii_case("__pycache__")
            || name.eq_ignore_ascii_case(".pytest_cache")
            || name.eq_ignore_ascii_case(".mypy_cache")
            || name.eq_ignore_ascii_case(".next")
            || name.eq_ignore_ascii_case(".nuxt")
            || name.eq_ignore_ascii_case(".turbo")
            || name.eq_ignore_ascii_case(".parcel-cache"))
}

fn kind_label(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::NodeModules => "node_modules",
        ArtifactKind::RustTarget => "rust_target",
        ArtifactKind::PythonEnvironment => "python_environment",
        ArtifactKind::BuildOutput => "build_output",
        ArtifactKind::GeneratedCache => "generated_cache",
        ArtifactKind::AppCache => "app_cache",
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
    match name.rsplit_once('.') {
        Some((_, value)) if !value.is_empty() => value.to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn archive_or_installer(extension: &str) -> Option<ArtifactKind> {
    match extension {
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "iso" => Some(ArtifactKind::Archive),
        "exe" | "msi" | "msix" | "appx" => Some(ArtifactKind::Installer),
        _ => None,
    }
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

fn older_than_a_year(filetime: i64, now_unix: u64) -> bool {
    let Some(unix) = unix_seconds_from_filetime(filetime) else {
        return false;
    };
    (now_unix as i64).saturating_sub(unix) > 365 * 86_400
}

fn modified_at_unix_ms(filetime: i64) -> Option<i64> {
    unix_seconds_from_filetime(filetime).map(|seconds| seconds.saturating_mul(1_000))
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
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
        termination: ScanTermination::Failed,
        issues: vec!["storage scanning is implemented for Windows in this build".into()],
        ..ScanResult::default()
    }
}

#[cfg(windows)]
pub(crate) mod win {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_NO_MORE_FILES, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
        FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, GetDiskFreeSpaceExW,
        GetDriveTypeW, GetFileInformationByHandle, GetFileInformationByHandleEx,
        GetVolumePathNameW, OPEN_EXISTING,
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

    pub(crate) fn wide_no_prefix(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub(crate) fn wide_path(path: &Path) -> Vec<u16> {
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

    /// One call supplies attributes, volume serial and the 64-bit file index.
    /// NTFS assigns a unique file index per volume; a zero index is treated as
    /// unavailable rather than as a shared identity.
    pub fn directory_info(
        handle: HANDLE,
    ) -> Option<(u32, Option<u128>, Option<super::FileIdentity>)> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
        if ok == 0 {
            return None;
        }
        let file_id = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        if file_id == 0 {
            return Some((info.dwFileAttributes, None, None));
        }
        Some((
            info.dwFileAttributes,
            Some(file_id as u128),
            Some(super::FileIdentity::from_u64(
                info.dwVolumeSerialNumber,
                file_id,
            )),
        ))
    }

    pub(crate) fn capacity(path: &Path) -> Option<super::VolumeCapacity> {
        let wide = wide_path(path);
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        let ok =
            unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
        (ok != 0).then_some(super::VolumeCapacity {
            total_bytes: total,
            used_bytes: total.saturating_sub(free),
            available_bytes: available,
            total_free_bytes: free,
        })
    }

    /// Read-only identity check for a file candidate. Opening with
    /// `FILE_FLAG_OPEN_REPARSE_POINT` means a link is identified as a link, not
    /// followed; ordinary files are opened for attributes only.
    pub fn file_identity(path: &Path) -> Option<super::FileIdentity> {
        let wide = wide_path(path);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
        unsafe { CloseHandle(handle) };
        if ok == 0 {
            return None;
        }
        let file_id = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        (file_id != 0).then(|| super::FileIdentity::from_u64(info.dwVolumeSerialNumber, file_id))
    }

    pub(crate) fn is_remote_volume(path: &Path) -> bool {
        let wide = wide_path(&volume_root(path));
        unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_REMOTE }
    }

    pub(crate) fn volume_root(path: &Path) -> PathBuf {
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

    /// Handle-based enumeration. The caller owns the reusable buffer; the
    /// callback may recurse safely because nested calls pop another buffer.
    pub fn for_each_entry(
        handle: HANDLE,
        buffer: &mut Vec<u64>,
        mut visit: impl FnMut(Entry) -> bool,
    ) -> Result<(), u32> {
        const BUFFER_BYTES: usize = 64 * 1024;
        const BUFFER_WORDS: usize = BUFFER_BYTES / 8;
        if buffer.len() != BUFFER_WORDS {
            buffer.resize(BUFFER_WORDS, 0);
        }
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

/// A compact open-addressed set for 64-bit file IDs. At a 0.7 load factor this
/// costs 8 bytes per slot instead of the much larger per-entry overhead of a
/// `HashSet`, which matters when a volume has millions of files.
struct IdSet {
    slots: Vec<u64>,
    len: usize,
}

impl IdSet {
    fn new() -> Self {
        Self {
            slots: vec![0; 1024],
            len: 0,
        }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn insert(&mut self, id: u64) -> bool {
        if id == 0 {
            return true;
        }
        if (self.len + 1) * 10 >= self.slots.len() * 7 {
            self.grow();
        }
        self.insert_no_grow(id)
    }

    fn insert_no_grow(&mut self, id: u64) -> bool {
        let mask = self.slots.len() - 1;
        let mut index = (mix(id) as usize) & mask;
        loop {
            let slot = self.slots[index];
            if slot == 0 {
                self.slots[index] = id;
                self.len += 1;
                return true;
            }
            if slot == id {
                return false;
            }
            index = (index + 1) & mask;
        }
    }

    fn grow(&mut self) {
        let capacity = self.slots.len() * 2;
        let old = std::mem::replace(&mut self.slots, vec![0; capacity]);
        self.len = 0;
        for id in old {
            if id != 0 {
                self.insert_no_grow(id);
            }
        }
    }
}

fn mix(mut value: u64) -> u64 {
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// A bounded top-N list. Every retained item costs O(log N), not a full sort of
/// the list on every insertion.
struct Retained<T> {
    bytes: u64,
    path: String,
    value: T,
}

impl<T> PartialEq for Retained<T> {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes && self.path == other.path
    }
}

impl<T> Eq for Retained<T> {}

impl<T> PartialOrd for Retained<T> {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Retained<T> {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.bytes
            .cmp(&other.bytes)
            .then_with(|| self.path.cmp(&other.path))
    }
}

struct TopN<T> {
    limit: usize,
    heap: BinaryHeap<Reverse<Retained<T>>>,
}

impl<T> TopN<T> {
    fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            heap: BinaryHeap::new(),
        }
    }

    fn would_retain(&self, bytes: u64) -> bool {
        self.heap.len() < self.limit || self.heap.peek().is_some_and(|entry| bytes > entry.0.bytes)
    }

    fn push(&mut self, bytes: u64, path: String, value: T) {
        if !self.would_retain(bytes) {
            return;
        }
        self.heap.push(Reverse(Retained { bytes, path, value }));
        if self.heap.len() > self.limit {
            self.heap.pop();
        }
    }

    fn into_sorted(self) -> Vec<T> {
        let mut items: Vec<Retained<T>> = self.heap.into_iter().map(|entry| entry.0).collect();
        items.sort_by(|left, right| {
            right
                .bytes
                .cmp(&left.bytes)
                .then_with(|| left.path.cmp(&right.path))
        });
        items.into_iter().map(|entry| entry.value).collect()
    }
}

#[cfg(windows)]
struct Scanner {
    display_root: String,
    download_root: bool,
    cancel: Arc<AtomicBool>,
    limits: ScanLimits,
    started: Instant,
    now_unix: u64,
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
    link_limit_noted: bool,
    duration_noted: bool,
    depth_noted: bool,
    failed: bool,
    terminated: ScanTermination,
    halted: bool,
    issues: Vec<String>,
    seen_files: IdSet,
    buffers: Vec<Vec<u64>>,
    ancestors: Vec<u128>,
    folders: TopN<FolderSize>,
    files_top: TopN<FileSize>,
    categories: BTreeMap<&'static str, CategorySize>,
    candidates: TopN<StorageCandidate>,
    volume_serial: u32,
    root_identity: Option<FileIdentity>,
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

    fn set_termination(&mut self, next: ScanTermination) {
        let replace = matches!(
            (self.terminated, next),
            (ScanTermination::Completed, _)
                | (
                    ScanTermination::DepthLimit,
                    ScanTermination::EntryLimit | ScanTermination::DurationLimit
                )
        );
        if replace {
            self.terminated = next;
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

    fn check_duration(&mut self) -> bool {
        if self.started.elapsed() < Duration::from_millis(self.limits.max_duration_ms) {
            return false;
        }
        if !self.duration_noted {
            self.duration_noted = true;
            self.note_issue("The scan duration limit was reached; the scan is incomplete.");
        }
        self.set_termination(ScanTermination::DurationLimit);
        self.truncated = true;
        self.halted = true;
        true
    }

    fn scan_dir(&mut self, path: &Path, rel: &str, depth: usize) -> DirSummary {
        let mut summary = DirSummary::default();
        if self.halted {
            summary.incomplete = true;
            return summary;
        }
        if depth > self.limits.max_depth {
            if !self.depth_noted {
                self.depth_noted = true;
                self.note_issue(
                    "The maximum folder depth was reached; deeper entries were not examined.",
                );
            }
            self.set_termination(ScanTermination::DepthLimit);
            self.truncated = true;
            summary.incomplete = true;
            return summary;
        }
        if self.check_duration() {
            summary.incomplete = true;
            return summary;
        }
        let handle = match open_dir(path) {
            Ok(handle) => handle,
            Err(error) => {
                if depth == 0 {
                    self.failed = true;
                }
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
        let (attributes, dir_key, identity) = match directory_info(handle.0) {
            Some(value) => value,
            None => {
                self.inaccessible += 1;
                self.note_issue("Some folders could not be identified and were skipped.");
                summary.incomplete = true;
                return summary;
            }
        };
        if is_reparse(attributes) {
            self.skipped_reparse += 1;
            if is_cloud(attributes) {
                self.skipped_cloud += 1;
            }
            return summary;
        }
        if is_cloud(attributes) {
            self.skipped_cloud += 1;
            return summary;
        }
        if dir_key.is_some_and(|key| self.ancestors.contains(&key)) {
            self.skipped_reparse += 1;
            self.note_issue(
                "A directory cycle was detected; the repeated entry was not traversed.",
            );
            summary.incomplete = true;
            return summary;
        }
        if let Some(identity) = &identity {
            if depth == 0 {
                self.root_identity = Some(identity.clone());
            }
            if self.volume_serial == 0 {
                self.volume_serial = identity.volume_serial;
            }
        }
        summary.identity = identity;
        self.directories += 1;
        let pushed_ancestor = if let Some(key) = dir_key {
            self.ancestors.push(key);
            true
        } else {
            false
        };

        let mut markers = Markers::default();
        let mut artifact_children: Vec<(String, ArtifactKind, DirSummary)> = Vec::new();
        let mut artifact_overflow = false;
        let mut buffer = self
            .buffers
            .pop()
            .unwrap_or_else(|| vec![0u64; 64 * 1024 / 8]);

        let visit_result = for_each_entry(handle.0, &mut buffer, |entry| {
            if self.entries >= self.limits.max_entries {
                self.set_termination(ScanTermination::EntryLimit);
                self.truncated = true;
                self.halted = true;
                self.note_issue("The entry limit was reached; the scan is incomplete.");
                return false;
            }
            self.entries += 1;
            if self.stop_requested() {
                self.set_termination(ScanTermination::Cancelled);
                self.halted = true;
                return false;
            }
            if self.halted {
                return false;
            }
            if (self.entries & 0x3FF) == 0 && self.check_duration() {
                return false;
            }
            if is_reparse(entry.attributes) {
                self.skipped_reparse += 1;
                if is_cloud(entry.attributes) {
                    self.skipped_cloud += 1;
                }
                return true;
            }
            if is_cloud(entry.attributes) {
                self.skipped_cloud += 1;
                return true;
            }
            if entry.is_dir {
                let child_rel = join_rel(rel, &entry.name);
                let child = self.scan_dir(&path.join(&entry.name), &child_rel, depth + 1);
                summary.add_child(&child);
                if child.venv_marker {
                    markers.python = true;
                }
                if let Some(kind) = artifact_kind(rel, &entry.name)
                    && self.candidates.would_retain(child.logical)
                {
                    if artifact_children.len() < 512 {
                        artifact_children.push((child_rel, kind, child));
                    } else {
                        artifact_overflow = true;
                    }
                }
                return true;
            }

            if entry.name.eq_ignore_ascii_case("pyvenv.cfg") {
                summary.venv_marker = true;
            }
            markers.observe(&entry.name);
            self.files += 1;
            let mut unique = true;
            if entry.file_id != 0 && entry.end_of_file > 0 {
                if self.seen_files.len() < self.limits.max_link_entries {
                    if !self.seen_files.insert(entry.file_id) {
                        self.duplicate_links += 1;
                        summary.linked_files += 1;
                        unique = false;
                    }
                } else {
                    self.link_tracking_limited = true;
                    summary.link_tracking_limited = true;
                    if !self.link_limit_noted {
                        self.link_limit_noted = true;
                        self.note_issue("Hard-link tracking reached its limit; sizes may count linked files more than once.");
                    }
                }
            }
            if !unique {
                return true;
            }

            self.logical = self.logical.saturating_add(entry.end_of_file);
            self.allocated = self.allocated.saturating_add(entry.allocation);
            summary.files += 1;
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

            if self.files_top.would_retain(entry.end_of_file) {
                let file_path = join_rel(rel, &entry.name);
                self.files_top.push(
                    entry.end_of_file,
                    file_path.clone(),
                    FileSize {
                        path: file_path,
                        logical_bytes: entry.end_of_file,
                        allocated_bytes: Some(entry.allocation),
                    },
                );
            }

            if let Some(kind) = archive_or_installer(&extension)
                && in_download_area(rel, self.download_root)
                && older_than_a_year(entry.last_write, self.now_unix)
                && self.candidates.would_retain(entry.end_of_file)
            {
                let path = join_rel(rel, &entry.name);
                let identity = (entry.file_id != 0)
                    .then(|| FileIdentity::from_u64(self.volume_serial, entry.file_id));
                let classification = classify_artifact(kind, false, true);
                self.candidates.push(
                    entry.end_of_file,
                    path.clone(),
                    StorageCandidate {
                        path,
                        kind: kind_label(kind).to_string(),
                        logical_bytes: entry.end_of_file,
                        allocated_bytes: Some(entry.allocation),
                        files: 1,
                        modified_at_unix_ms: modified_at_unix_ms(entry.last_write),
                        identity,
                        incomplete: false,
                        linked_files: 0,
                        link_tracking_limited: false,
                        classification,
                    },
                );
            }
            if (self.entries & 0xFF) == 0 {
                self.publish_if_due();
            }
            true
        });

        if self.buffers.len() < 64 {
            self.buffers.push(buffer);
        }
        if pushed_ancestor {
            self.ancestors.pop();
        }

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
        if artifact_overflow {
            self.note_issue("A folder contained more artifact candidates than could be retained.");
        }

        for (child_rel, kind, child) in artifact_children {
            let name = child_rel.rsplit('\\').next().unwrap_or(&child_rel);
            let corroborated = match kind {
                ArtifactKind::AppCache => true,
                _ => {
                    markers.corroborates(kind, child.venv_marker)
                        || is_self_corroborating(kind, name)
                }
            };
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
            self.candidates.push(
                child.logical,
                child_rel.clone(),
                StorageCandidate {
                    path: child_rel,
                    kind: kind_label(kind).to_string(),
                    logical_bytes: child.logical,
                    allocated_bytes: Some(child.allocated),
                    files: child.files,
                    modified_at_unix_ms: None,
                    identity: child.identity,
                    incomplete: child.incomplete,
                    linked_files: child.linked_files,
                    link_tracking_limited: child.link_tracking_limited,
                    classification,
                },
            );
        }

        if let Some(parent) = parent_rel(rel) {
            let name = rel.rsplit('\\').next().unwrap_or(rel);
            if is_docker_location(&parent, name) && self.candidates.would_retain(summary.logical) {
                self.candidates.push(
                    summary.logical,
                    rel.to_string(),
                    StorageCandidate {
                        path: rel.to_string(),
                        kind: kind_label(ArtifactKind::DockerData).to_string(),
                        logical_bytes: summary.logical,
                        allocated_bytes: Some(summary.allocated),
                        files: summary.files,
                        modified_at_unix_ms: None,
                        identity: summary.identity.clone(),
                        incomplete: summary.incomplete,
                        linked_files: summary.linked_files,
                        link_tracking_limited: summary.link_tracking_limited,
                        classification: classify_artifact(ArtifactKind::DockerData, false, false),
                    },
                );
            }
        }

        if self.folders.would_retain(summary.logical) {
            self.folders.push(
                summary.logical,
                rel.to_string(),
                FolderSize {
                    path: rel.to_string(),
                    parent: parent_rel(rel),
                    logical_bytes: summary.logical,
                    allocated_bytes: summary.allocated,
                    incomplete: summary.incomplete,
                },
            );
        }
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
    let started_at_unix_ms = now_unix_ms();
    let mut scanner = Scanner {
        display_root: display_root.clone(),
        download_root,
        cancel: Arc::clone(&cancel),
        limits: limits.clone(),
        started: Instant::now(),
        now_unix: started_at_unix_ms / 1_000,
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
        link_limit_noted: false,
        duration_noted: false,
        depth_noted: false,
        failed: false,
        terminated: ScanTermination::Completed,
        halted: false,
        issues: Vec::new(),
        seen_files: IdSet::new(),
        buffers: Vec::new(),
        ancestors: Vec::new(),
        folders: TopN::new(MAX_FOLDERS),
        files_top: TopN::new(MAX_FILES),
        categories: BTreeMap::new(),
        candidates: TopN::new(MAX_CANDIDATES),
        volume_serial: 0,
        root_identity: None,
        volume: capacity(root),
    };

    scanner.scan_dir(root, "", 0);

    let cancelled = cancel.load(Ordering::Relaxed);
    let state = if cancelled {
        ScanState::Cancelled
    } else if scanner.failed {
        ScanState::Failed
    } else {
        ScanState::Complete
    };
    let termination = if cancelled {
        ScanTermination::Cancelled
    } else if scanner.failed {
        ScanTermination::Failed
    } else {
        scanner.terminated
    };
    let complete = state == ScanState::Complete
        && termination == ScanTermination::Completed
        && !scanner.truncated
        && scanner.inaccessible == 0
        && scanner.disappeared == 0
        && !scanner.link_tracking_limited;
    let duration_ms = scanner.started.elapsed().as_millis() as u64;
    let finished_at_unix_ms = now_unix_ms();
    let root_identity = scanner.root_identity.clone();
    let volume = scanner.volume;
    let duplicate_links = scanner.duplicate_links;
    let skipped_reparse = scanner.skipped_reparse;
    let skipped_cloud = scanner.skipped_cloud;
    let inaccessible = scanner.inaccessible;
    let disappeared = scanner.disappeared;
    let truncated = scanner.truncated;
    let link_tracking_limited = scanner.link_tracking_limited;
    let files_examined = scanner.files;
    let directories_examined = scanner.directories;
    let logical_bytes = scanner.logical;
    let allocated_bytes = scanner.allocated;
    let issues = std::mem::take(&mut scanner.issues);
    scanner.publish(state);

    let folders = scanner.folders.into_sorted();
    let files = scanner.files_top.into_sorted();
    let candidates = scanner.candidates.into_sorted();
    let mut categories: Vec<CategorySize> = scanner.categories.into_values().collect();
    categories.sort_by_key(|entry| std::cmp::Reverse(entry.logical_bytes));

    ScanResult {
        root: display_root,
        state,
        termination,
        complete,
        started_at_unix_ms,
        finished_at_unix_ms,
        duration_ms,
        limits: limits.report(),
        root_identity,
        volume,
        files_examined,
        directories_examined,
        logical_bytes,
        allocated_bytes,
        unknown_allocation_files: 0,
        duplicate_links,
        skipped_reparse,
        skipped_cloud,
        inaccessible,
        disappeared,
        truncated,
        link_tracking_limited,
        issues,
        folders,
        files,
        categories,
        candidates,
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
            artifact_kind("", "NODE_MODULES"),
            Some(ArtifactKind::NodeModules)
        );
        assert_eq!(artifact_kind("", "Target"), Some(ArtifactKind::RustTarget));
        assert_eq!(artifact_kind("", "bin"), None);
        assert_eq!(artifact_kind("", "random"), None);
        assert_eq!(
            artifact_kind("AppData\\Local\\Vendor", "Cache"),
            Some(ArtifactKind::AppCache)
        );
        assert_eq!(artifact_kind("projects", "Cache"), None);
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
    fn app_data_is_recognized_relative_to_any_root() {
        assert!(is_app_cache_location("AppData\\Local"));
        assert!(is_app_cache_location(
            "Users\\someone\\AppData\\Local\\Vendor"
        ));
        assert!(!is_app_cache_location("projects\\vendor"));
    }

    #[test]
    fn docker_is_only_recognized_in_known_locations() {
        assert!(is_docker_location("appdata\\local", "Docker"));
        assert!(is_docker_location("ProgramData", "docker"));
        assert!(!is_docker_location("projects", "docker"));
    }

    #[test]
    fn top_n_keeps_the_largest_items_with_a_stable_order() {
        let mut top = TopN::new(3);
        for value in 0..100u64 {
            top.push(value, format!("path-{value:03}"), value);
        }
        let values = top.into_sorted();
        assert_eq!(values, vec![99, 98, 97]);
    }

    #[test]
    fn compact_id_set_deduplicates_and_grows() {
        let mut set = IdSet::new();
        assert!(set.insert(0));
        assert!(set.insert(7));
        assert!(!set.insert(7));
        for id in 1..2_000u64 {
            let _ = set.insert(id);
        }
        assert!(!set.insert(1_999));
        assert_eq!(set.len(), 1_999);
    }

    #[test]
    fn compact_id_set_handles_a_million_ids() {
        let mut set = IdSet::new();
        for id in 1..=1_000_000u64 {
            assert!(set.insert(id), "id {id} should be new");
        }
        assert_eq!(set.len(), 1_000_000);
        assert!(!set.insert(500_000));
        assert!(set.slots.len() >= 1_000_000);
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
