//! Dormant purge prototype. The public executor fails closed on every platform.
//! Path-based traversal below is retained only for a future design review.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use doctor_core::purge::PurgeObservation;
use doctor_core::storage::FileIdentity;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PurgeTreeResult {
    pub files_removed: u64,
    pub directories_removed: u64,
    pub logical_bytes_removed: u64,
    pub entries_attempted: u64,
}

#[derive(Debug, Clone)]
pub struct PurgeTreeFailure {
    pub reason: doctor_core::purge::PurgeBlockReason,
    pub message: String,
    pub files_removed: u64,
    pub directories_removed: u64,
    pub logical_bytes_removed: u64,
    pub cancelled: bool,
}

impl PurgeTreeFailure {
    pub fn result(&self) -> PurgeTreeResult {
        PurgeTreeResult {
            files_removed: self.files_removed,
            directories_removed: self.directories_removed,
            logical_bytes_removed: self.logical_bytes_removed,
            entries_attempted: self.files_removed + self.directories_removed,
        }
    }
}

#[cfg(windows)]
pub fn observe_purge_entry(
    recovery_root: &Path,
    quarantine: &Path,
    original: &Path,
    expected: &FileIdentity,
) -> PurgeObservation {
    use std::os::windows::fs::MetadataExt;

    use crate::cleanup::win::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, file_info, open_attributes,
    };
    use crate::cleanup::{is_under, normalize_display, same_volume};

    let mut observation = PurgeObservation {
        original_exists: std::fs::symlink_metadata(original).is_ok(),
        ..PurgeObservation::default()
    };

    let root = normalize_display(
        std::fs::canonicalize(recovery_root).unwrap_or_else(|_| recovery_root.to_path_buf()),
    );
    let candidate = normalize_display(
        std::fs::canonicalize(quarantine).unwrap_or_else(|_| quarantine.to_path_buf()),
    );
    observation.containment_checked = true;
    if !is_under(&root, &candidate) {
        observation.unexplained_error =
            Some("The recorded quarantine path is outside the configured recovery root.".into());
        return observation;
    }
    observation.inside_recovery_root = true;
    if !same_volume(quarantine, recovery_root) {
        observation.unexplained_error =
            Some("The quarantine entry is not on the quarantine volume.".into());
        return observation;
    }

    match std::fs::symlink_metadata(quarantine) {
        Ok(metadata) => {
            observation.exists = true;
            observation.is_directory = metadata.is_dir();
            observation.is_reparse_point =
                metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return observation,
        Err(error) => {
            observation.unexplained_error = Some(format!(
                "The quarantine entry could not be inspected: {error}"
            ));
            return observation;
        }
    }

    let handle = match open_attributes(quarantine) {
        Ok(handle) => handle,
        Err(error) => {
            observation.unexplained_error = Some(format!(
                "The quarantine entry could not be opened for verification (Windows error {error})."
            ));
            return observation;
        }
    };
    observation.accessible = true;
    if let Some(info) = file_info(handle.0) {
        observation.is_directory = info.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        observation.is_reparse_point = info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        observation.identity_matches = info.identity.as_ref() == Some(expected);
    } else {
        observation.unexplained_error =
            Some("The quarantine entry identity could not be read.".into());
        return observation;
    }

    observation.traversal_complete = true;
    observe_children(quarantine, 0, &mut observation);
    observation
}

#[cfg(windows)]
fn observe_children(path: &Path, depth: u32, observation: &mut PurgeObservation) {
    use std::os::windows::fs::MetadataExt;

    use crate::cleanup::win::{FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT};
    use doctor_core::purge::{MAX_PURGE_TREE_DEPTH, MAX_PURGE_TREE_ENTRIES};

    if depth > MAX_PURGE_TREE_DEPTH {
        observation.traversal_complete = false;
        observation.unexplained_error = Some(format!(
            "The quarantine entry is deeper than {MAX_PURGE_TREE_DEPTH} levels."
        ));
        return;
    }
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => {
            observation.traversal_complete = false;
            observation.unexplained_error = Some(format!(
                "The quarantine contents could not be listed: {error}"
            ));
            return;
        }
    };
    for entry in entries {
        if observation.entries_observed >= MAX_PURGE_TREE_ENTRIES {
            observation.traversal_complete = false;
            observation.unexplained_error = Some(format!(
                "The quarantine entry contains more than {MAX_PURGE_TREE_ENTRIES} entries."
            ));
            return;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                observation.traversal_complete = false;
                observation.unexplained_error =
                    Some(format!("A quarantine entry could not be listed: {error}"));
                return;
            }
        };
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                observation.traversal_complete = false;
                observation.unexplained_error = Some(format!(
                    "A quarantine entry could not be inspected: {error}"
                ));
                return;
            }
        };
        observation.entries_observed = observation.entries_observed.saturating_add(1);
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            observation.reparse_points = observation.reparse_points.saturating_add(1);
            continue;
        }
        if metadata.is_dir() {
            observation.directories_observed = observation.directories_observed.saturating_add(1);
            observe_children(&path, depth + 1, observation);
            if !observation.traversal_complete {
                return;
            }
        } else {
            observation.files_observed = observation.files_observed.saturating_add(1);
            match crate::cleanup::win::open_attributes(&path)
                .ok()
                .and_then(|handle| crate::cleanup::win::file_info(handle.0))
            {
                Some(info) => {
                    if info.link_count > 1 {
                        observation.hard_linked_files =
                            observation.hard_linked_files.saturating_add(1);
                    }
                }
                None => {
                    observation.traversal_complete = false;
                    observation.unexplained_error = Some(
                        "A file's hard-link count could not be verified; deletion is blocked."
                            .into(),
                    );
                    return;
                }
            }
            if metadata.file_attributes() & FILE_ATTRIBUTE_READONLY != 0 {
                observation.read_only_files = observation.read_only_files.saturating_add(1);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn observe_purge_entry(
    _recovery_root: &Path,
    _quarantine: &Path,
    _original: &Path,
    _expected: &FileIdentity,
) -> PurgeObservation {
    PurgeObservation {
        unexplained_error: Some("Permanent purge is implemented for Windows in this build.".into()),
        ..PurgeObservation::default()
    }
}

#[cfg(windows)]
pub fn purge_quarantine_entry(
    recovery_root: &Path,
    quarantine: &Path,
    original: &Path,
    expected: &FileIdentity,
    cancel: &AtomicBool,
    on_entry: &mut dyn FnMut(&Path),
) -> Result<PurgeTreeResult, PurgeTreeFailure> {
    use doctor_core::purge::{MAX_PURGE_TREE_DEPTH, PurgeBlockReason, purge_observation_block};

    require_purge_safety()?;
    let observation = observe_purge_entry(recovery_root, quarantine, original, expected);
    if let Some((reason, note)) = purge_observation_block(&observation) {
        return Err(PurgeTreeFailure {
            reason,
            message: format!("Irreversible deletion was not started: {note}"),
            files_removed: 0,
            directories_removed: 0,
            logical_bytes_removed: 0,
            cancelled: false,
        });
    }

    let handle = match open_delete(quarantine) {
        Ok(handle) => handle,
        Err(error) => {
            return Err(map_failure(
                error,
                "open the verified quarantine entry for deletion",
                &Stats::default(),
                false,
            ));
        }
    };
    let info = match file_info(handle.0) {
        Some(info) => info,
        None => {
            return Err(internal_failure(
                PurgeBlockReason::Inaccessible,
                "The quarantine identity could not be read immediately before deletion.",
                &Stats::default(),
                false,
            ));
        }
    };
    if info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.attributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return Err(internal_failure(
            PurgeBlockReason::ReparsePoint,
            "The quarantine entry is not a plain directory; nothing was deleted.",
            &Stats::default(),
            false,
        ));
    }
    if info.identity.as_ref() != Some(expected) {
        return Err(internal_failure(
            PurgeBlockReason::IdentityMismatch,
            "The quarantine identity changed immediately before deletion; nothing was deleted.",
            &Stats::default(),
            false,
        ));
    }

    let mut stats = Stats::default();
    match purge_directory(
        handle,
        quarantine,
        Some(expected),
        0,
        cancel,
        &mut stats,
        on_entry,
    ) {
        Ok(()) => {
            if std::fs::symlink_metadata(quarantine).is_ok() {
                return Err(internal_failure(
                    PurgeBlockReason::Inaccessible,
                    "Deletion was requested but the quarantine path still exists.",
                    &stats,
                    false,
                ));
            }
            if stats.depth_limited {
                return Err(internal_failure(
                    PurgeBlockReason::SubtreeIncomplete,
                    format!(
                        "The quarantine entry exceeded {MAX_PURGE_TREE_DEPTH} levels during deletion."
                    ),
                    &stats,
                    false,
                ));
            }
            Ok(stats.result())
        }
        Err(failure) => Err(failure),
    }
}

fn require_purge_safety() -> Result<(), PurgeTreeFailure> {
    Err(PurgeTreeFailure {
        reason: doctor_core::purge::PurgeBlockReason::Inaccessible,
        message: "Permanent purge is disabled pending a safe traversal design.".into(),
        files_removed: 0,
        directories_removed: 0,
        logical_bytes_removed: 0,
        cancelled: false,
    })
}

#[cfg(not(windows))]
pub fn purge_quarantine_entry(
    _recovery_root: &Path,
    _quarantine: &Path,
    _original: &Path,
    _expected: &FileIdentity,
    _cancel: &AtomicBool,
    _on_entry: &mut dyn FnMut(&Path),
) -> Result<PurgeTreeResult, PurgeTreeFailure> {
    require_purge_safety()?;
    unreachable!("the purge safety gate cannot authorize deletion")
}

#[cfg(windows)]
#[derive(Default)]
struct Stats {
    files: u64,
    directories: u64,
    logical: u64,
    entries: u64,
    depth_limited: bool,
}

#[cfg(windows)]
impl Stats {
    fn result(&self) -> PurgeTreeResult {
        PurgeTreeResult {
            files_removed: self.files,
            directories_removed: self.directories,
            logical_bytes_removed: self.logical,
            entries_attempted: self.entries,
        }
    }
}

#[cfg(windows)]
fn purge_directory(
    handle: crate::cleanup::win::OwnedHandle,
    path: &Path,
    expected: Option<&FileIdentity>,
    depth: u32,
    cancel: &AtomicBool,
    stats: &mut Stats,
    on_entry: &mut dyn FnMut(&Path),
) -> Result<(), PurgeTreeFailure> {
    use doctor_core::purge::{MAX_PURGE_TREE_DEPTH, MAX_PURGE_TREE_ENTRIES, PurgeBlockReason};
    use std::sync::atomic::Ordering;

    if depth > MAX_PURGE_TREE_DEPTH {
        stats.depth_limited = true;
        return Err(internal_failure(
            PurgeBlockReason::SubtreeIncomplete,
            format!("The quarantine entry is deeper than {MAX_PURGE_TREE_DEPTH} levels."),
            stats,
            false,
        ));
    }
    let info = match file_info(handle.0) {
        Some(info) => info,
        None => {
            return Err(internal_failure(
                PurgeBlockReason::Inaccessible,
                "A quarantine directory identity could not be read.",
                stats,
                false,
            ));
        }
    };
    if info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.attributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return Err(internal_failure(
            PurgeBlockReason::ReparsePoint,
            "A quarantine path is no longer a plain directory; nothing further was deleted.",
            stats,
            false,
        ));
    }
    if let Some(expected) = expected
        && info.identity.as_ref() != Some(expected)
    {
        return Err(internal_failure(
            PurgeBlockReason::IdentityMismatch,
            "A quarantine directory identity changed during deletion.",
            stats,
            false,
        ));
    }

    let names = match list_children(path) {
        Ok(names) => names,
        Err(error) => {
            return Err(map_failure(
                error,
                "enumerate the verified quarantine directory",
                stats,
                false,
            ));
        }
    };
    for name in names {
        if cancel.load(Ordering::Relaxed) {
            return Err(internal_failure(
                PurgeBlockReason::OperationInProgress,
                "Cancellation was requested before the next entry started; deletion stopped.",
                stats,
                true,
            ));
        }
        if stats.entries >= MAX_PURGE_TREE_ENTRIES {
            return Err(internal_failure(
                PurgeBlockReason::SubtreeIncomplete,
                format!("The quarantine entry exceeds {MAX_PURGE_TREE_ENTRIES} entries."),
                stats,
                false,
            ));
        }
        let child = path.join(&name);
        let child_handle = match open_delete(&child) {
            Ok(handle) => handle,
            Err(error) => {
                return Err(map_failure(
                    error,
                    "open a quarantine entry for deletion",
                    stats,
                    false,
                ));
            }
        };
        let child_info = match file_info(child_handle.0) {
            Some(info) => info,
            None => {
                return Err(internal_failure(
                    PurgeBlockReason::Inaccessible,
                    "A quarantine entry identity could not be read; deletion stopped.",
                    stats,
                    false,
                ));
            }
        };
        if child_info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(internal_failure(
                PurgeBlockReason::ReparsePoint,
                "A reparse point appeared inside the quarantine entry; it was not followed and deletion stopped.",
                stats,
                false,
            ));
        }
        if child_info.attributes & FILE_ATTRIBUTE_READONLY != 0 {
            return Err(internal_failure(
                PurgeBlockReason::ReadOnlyContent,
                "A read-only file was found; its attributes were not changed and deletion stopped.",
                stats,
                false,
            ));
        }
        let is_directory = child_info.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if is_directory {
            purge_directory(
                child_handle,
                &child,
                None,
                depth + 1,
                cancel,
                stats,
                on_entry,
            )?;
        } else {
            if child_info.link_count > 1 {
                return Err(internal_failure(
                    PurgeBlockReason::HardLinkAmbiguous,
                    "A hard-linked file was found; deleting this copy would not reclaim its storage and deletion stopped.",
                    stats,
                    false,
                ));
            }
            if let Err(error) = dispose(child_handle.0) {
                return Err(map_failure(
                    error,
                    "mark a verified file for deletion",
                    stats,
                    false,
                ));
            }
            stats.entries = stats.entries.saturating_add(1);
            stats.files = stats.files.saturating_add(1);
            stats.logical = stats.logical.saturating_add(child_info.file_size);
            drop(child_handle);
            if std::fs::symlink_metadata(&child).is_ok() {
                return Err(internal_failure(
                    PurgeBlockReason::Inaccessible,
                    "A file was marked for deletion but still exists.",
                    stats,
                    false,
                ));
            }
            on_entry(&child);
        }
    }

    if let Err(error) = dispose(handle.0) {
        return Err(map_failure(
            error,
            "mark the verified directory for deletion",
            stats,
            false,
        ));
    }
    stats.entries = stats.entries.saturating_add(1);
    stats.directories = stats.directories.saturating_add(1);
    drop(handle);
    if std::fs::symlink_metadata(path).is_ok() {
        return Err(internal_failure(
            PurgeBlockReason::Inaccessible,
            "A directory was marked for deletion but still exists.",
            stats,
            false,
        ));
    }
    on_entry(path);
    Ok(())
}

#[cfg(windows)]
fn internal_failure(
    reason: doctor_core::purge::PurgeBlockReason,
    message: impl Into<String>,
    stats: &Stats,
    cancelled: bool,
) -> PurgeTreeFailure {
    PurgeTreeFailure {
        reason,
        message: message.into(),
        files_removed: stats.files,
        directories_removed: stats.directories,
        logical_bytes_removed: stats.logical,
        cancelled,
    }
}

#[cfg(windows)]
fn map_failure(error: u32, action: &str, stats: &Stats, cancelled: bool) -> PurgeTreeFailure {
    use doctor_core::purge::PurgeBlockReason;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_LOCK_VIOLATION, ERROR_PATH_NOT_FOUND,
        ERROR_SHARING_VIOLATION,
    };

    let reason = match error {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => PurgeBlockReason::Missing,
        ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION => {
            PurgeBlockReason::Inaccessible
        }
        _ => PurgeBlockReason::Inaccessible,
    };
    let detail = match reason {
        PurgeBlockReason::Missing => "the path disappeared before deletion".to_string(),
        PurgeBlockReason::Inaccessible => {
            "Windows denied access; a file may be locked, read-only, or already gone".to_string()
        }
        _ => format!("Windows error {error}"),
    };
    PurgeTreeFailure {
        reason,
        message: format!("Could not {action}: {detail} (Windows error {error})."),
        files_removed: stats.files,
        directories_removed: stats.directories,
        logical_bytes_removed: stats.logical,
        cancelled,
    }
}

#[cfg(windows)]
fn open_delete(path: &Path) -> Result<crate::cleanup::win::OwnedHandle, u32> {
    use crate::cleanup::win::OwnedHandle;
    use crate::storage::win::wide_path;
    use windows_sys::Win32::Foundation::{GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let wide = wide_path(path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE | FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(unsafe { GetLastError() })
    } else {
        Ok(OwnedHandle(handle))
    }
}

#[cfg(windows)]
fn dispose(handle: windows_sys::Win32::Foundation::HANDLE) -> Result<(), u32> {
    use std::ffi::c_void;
    use std::mem::size_of;

    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };

    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    let ok = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            &disposition as *const _ as *const c_void,
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn list_children(path: &Path) -> Result<Vec<std::ffi::OsString>, u32> {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;

    use crate::storage::win::wide_path;
    use windows_sys::Win32::Foundation::{GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FIND_FIRST_EX_LARGE_FETCH, FindClose, FindExInfoBasic, FindExSearchNameMatch,
        FindFirstFileExW, FindNextFileW, WIN32_FIND_DATAW,
    };

    let pattern = path.join("*");
    let wide = wide_path(&pattern);
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let search = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            &mut data as *mut _ as *mut c_void,
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    if search == INVALID_HANDLE_VALUE {
        let error = unsafe { GetLastError() };
        return if error == windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND {
            Ok(Vec::new())
        } else {
            Err(error)
        };
    }
    let mut names = Vec::new();
    loop {
        let length = data
            .cFileName
            .iter()
            .position(|character| *character == 0)
            .unwrap_or(data.cFileName.len());
        if length > 0 {
            let name = OsString::from_wide(&data.cFileName[..length]);
            if name != "." && name != ".." {
                names.push(name);
            }
        }
        if unsafe { FindNextFileW(search, &mut data) } == 0 {
            let error = unsafe { GetLastError() };
            unsafe { FindClose(search) };
            if error == windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES {
                break;
            }
            return Err(error);
        }
    }
    Ok(names)
}

#[cfg(windows)]
use crate::cleanup::win::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, file_info,
};

// Retained as design evidence only: these tests perform irreversible deletion.
#[cfg(any())]
mod tests {
    use super::*;
    use crate::cleanup::win::{file_info, open_attributes};
    use doctor_core::purge::PurgeBlockReason;
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos());
            let root = std::env::temp_dir().join(format!(
                "system-doctor-purge-{tag}-{}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(root.join("quarantine").join("op-1").join("00-target"))
                .expect("fixture");
            Self { root }
        }

        fn recovery_root(&self) -> PathBuf {
            self.root.join("quarantine")
        }

        fn entry(&self) -> PathBuf {
            self.recovery_root().join("op-1").join("00-target")
        }

        fn original(&self) -> PathBuf {
            self.root.join("project").join("target")
        }

        fn identity(&self) -> FileIdentity {
            let handle = open_attributes(&self.entry()).expect("open entry");
            file_info(handle.0)
                .and_then(|info| info.identity)
                .expect("identity")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn fill_tree(entry: &Path) {
        std::fs::create_dir_all(entry.join("nested").join("deeper")).expect("dirs");
        std::fs::write(entry.join("a.txt"), b"aaaaaaaaaa").expect("a");
        std::fs::write(entry.join("nested").join("b.bin"), vec![7u8; 4096]).expect("b");
        std::fs::write(entry.join("nested").join("deeper").join("c.txt"), b"c").expect("c");
    }

    fn observe(fixture: &Fixture) -> PurgeObservation {
        observe_purge_entry(
            &fixture.recovery_root(),
            &fixture.entry(),
            &fixture.original(),
            &fixture.identity(),
        )
    }

    #[test]
    fn a_verified_tree_is_fully_removed() {
        let fixture = Fixture::new("remove");
        fill_tree(&fixture.entry());
        let entry = fixture.entry();
        let expected = fixture.identity();
        let mut seen = 0usize;
        let result = purge_quarantine_entry(
            &fixture.recovery_root(),
            &entry,
            &fixture.original(),
            &expected,
            &AtomicBool::new(false),
            &mut |_| seen += 1,
        )
        .expect("purge");
        assert!(!entry.exists());
        assert_eq!(result.files_removed, 3);
        assert_eq!(result.directories_removed, 3);
        assert_eq!(result.logical_bytes_removed, 10 + 4096 + 1);
        assert_eq!(
            seen as u64,
            result.files_removed + result.directories_removed
        );
    }

    #[test]
    fn a_hard_linked_file_blocks_the_whole_item() {
        let fixture = Fixture::new("hardlink");
        std::fs::create_dir_all(fixture.entry()).expect("dir");
        let inside = fixture.entry().join("linked.bin");
        let outside = fixture.root.join("outside.bin");
        std::fs::write(&inside, vec![1u8; 128]).expect("inside");
        std::fs::hard_link(&inside, &outside).expect("hard link");
        let observation = observe(&fixture);
        assert_eq!(observation.hard_linked_files, 1);
        assert!(observation.traversal_complete);
        let failure = purge_quarantine_entry(
            &fixture.recovery_root(),
            &fixture.entry(),
            &fixture.original(),
            &fixture.identity(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect_err("must refuse");
        assert_eq!(failure.reason, PurgeBlockReason::HardLinkAmbiguous);
        assert_eq!(failure.files_removed, 0);
        assert!(inside.exists());
        assert!(outside.exists());
    }

    #[test]
    fn a_reparse_point_is_never_followed() {
        let fixture = Fixture::new("reparse");
        let outside = fixture.root.join("outside");
        std::fs::create_dir_all(&outside).expect("outside");
        std::fs::write(outside.join("keep.txt"), b"keep").expect("keep");
        let link = fixture.entry().join("junction");
        if std::os::windows::fs::symlink_dir(&outside, &link).is_err() {
            // Creating a symlink can require Developer Mode. The refusal path is
            // covered by the observation unit tests above; skip here.
            return;
        }
        let observation = observe(&fixture);
        assert_eq!(observation.reparse_points, 1);
        let failure = purge_quarantine_entry(
            &fixture.recovery_root(),
            &fixture.entry(),
            &fixture.original(),
            &fixture.identity(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect_err("must refuse");
        assert_eq!(failure.reason, PurgeBlockReason::ReparsePoint);
        assert!(outside.join("keep.txt").exists());
    }

    #[test]
    fn a_locked_file_stops_deletion_with_partial_truth() {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};

        let fixture = Fixture::new("locked");
        std::fs::write(fixture.entry().join("locked.txt"), b"locked").expect("locked");
        std::fs::write(fixture.entry().join("zzz-after.txt"), b"after").expect("after");
        let locked = fixture.entry().join("locked.txt");
        let wide = crate::storage::win::wide_path(&locked);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(handle, INVALID_HANDLE_VALUE, "lock handle");
        let failure = purge_quarantine_entry(
            &fixture.recovery_root(),
            &fixture.entry(),
            &fixture.original(),
            &fixture.identity(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect_err("must stop");
        assert!(failure.files_removed <= 1);
        assert!(locked.exists(), "locked file must remain");
        assert!(fixture.entry().exists(), "tree must not disappear silently");
        unsafe { CloseHandle(handle) };
        let _ = purge_quarantine_entry(
            &fixture.recovery_root(),
            &fixture.entry(),
            &fixture.original(),
            &fixture.identity(),
            &AtomicBool::new(false),
            &mut |_| {},
        );
    }

    #[test]
    fn cancellation_before_the_first_entry_deletes_nothing() {
        let fixture = Fixture::new("cancel");
        fill_tree(&fixture.entry());
        let cancel = AtomicBool::new(true);
        let failure = purge_quarantine_entry(
            &fixture.recovery_root(),
            &fixture.entry(),
            &fixture.original(),
            &fixture.identity(),
            &cancel,
            &mut |_| {},
        )
        .expect_err("must cancel");
        assert!(failure.cancelled);
        assert_eq!(failure.files_removed, 0);
        assert!(fixture.entry().join("a.txt").exists());
        cancel.store(false, Ordering::Relaxed);
    }

    #[test]
    fn identity_mismatch_and_outside_root_are_refused_before_any_delete() {
        let fixture = Fixture::new("identity");
        fill_tree(&fixture.entry());
        let wrong = FileIdentity::from_u64(1, 1);
        let failure = purge_quarantine_entry(
            &fixture.recovery_root(),
            &fixture.entry(),
            &fixture.original(),
            &wrong,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect_err("identity");
        assert_eq!(failure.reason, PurgeBlockReason::IdentityMismatch);
        assert!(fixture.entry().join("a.txt").exists());

        let outside_root = fixture.root.join("elsewhere");
        std::fs::create_dir_all(&outside_root).expect("outside");
        let failure = purge_quarantine_entry(
            &outside_root,
            &fixture.entry(),
            &fixture.original(),
            &fixture.identity(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect_err("outside");
        assert_eq!(failure.reason, PurgeBlockReason::OutsideRecoveryRoot);
        assert!(fixture.entry().join("a.txt").exists());
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;

    #[test]
    fn direct_platform_invocation_never_deletes() {
        let parent = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("target")
            .join("safety-fixtures");
        std::fs::create_dir_all(&parent).unwrap();
        let root = parent.join(format!(
            "platform-gate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let item = root.join("item");
        std::fs::create_dir(&item).unwrap();
        let evidence = item.join("evidence.txt");
        std::fs::write(&evidence, b"must survive").unwrap();
        let mut callback_called = false;
        let error = purge_quarantine_entry(
            &root,
            &item,
            &root.join("original"),
            &FileIdentity::from_u64(1, 1),
            &AtomicBool::new(false),
            &mut |_| callback_called = true,
        )
        .unwrap_err();
        assert!(error.message.contains("disabled"));
        assert_eq!(error.files_removed, 0);
        assert_eq!(error.directories_removed, 0);
        assert!(!callback_called);
        assert_eq!(std::fs::read(&evidence).unwrap(), b"must survive");
        std::fs::remove_file(evidence).unwrap();
        std::fs::remove_dir(item).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
