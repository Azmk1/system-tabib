//! Windows filesystem actions for the Phase 2C cleanup path.
//!
//! The action is deliberately narrow: a verified directory is opened with
//! `DELETE` access and `FILE_FLAG_OPEN_REPARSE_POINT`, its filesystem identity
//! is checked against the scan, and the *handle* is renamed into a same-volume
//! quarantine directory. Renaming the handle rather than the path removes the
//! path-substitution window between validation and the move.
//!
//! Nothing here deletes, overwrites, terminates a process or requests
//! elevation. Restore is the reverse handle rename and refuses an existing
//! destination.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use doctor_core::cleanup::{
    CleanupBlockReason, CleanupObservation, CleanupTargetKind, QuarantineObservation,
};
use doctor_core::storage::FileIdentity;

#[derive(Debug, Clone)]
pub struct CleanupFailure {
    pub reason: CleanupBlockReason,
    pub message: String,
    pub quarantine_path: Option<PathBuf>,
}

impl CleanupFailure {
    fn new(reason: CleanupBlockReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
            quarantine_path: None,
        }
    }

    fn at(mut self, path: PathBuf) -> Self {
        self.quarantine_path = Some(path);
        self
    }
}

#[derive(Debug, Clone)]
pub struct QuarantineMove {
    pub quarantine_path: PathBuf,
    pub moved_at_unix_ms: u64,
    pub captured_dir_write_unix_ms: Option<u64>,
    pub note: String,
}

pub fn planned_quarantine_path(
    recovery_root: &Path,
    operation_id: &str,
    index: usize,
    kind: CleanupTargetKind,
) -> PathBuf {
    recovery_root
        .join(operation_id)
        .join(format!("{index:02}-{}", kind.expected_name()))
}

#[cfg(windows)]
pub fn inspect_quarantine_entry(
    recovery_root: &Path,
    quarantine: &Path,
    original: &Path,
    expected: &FileIdentity,
    captured_dir_write_unix_ms: Option<u64>,
) -> QuarantineObservation {
    use std::os::windows::fs::MetadataExt;

    let mut observation = QuarantineObservation {
        original_exists: std::fs::symlink_metadata(original).is_ok(),
        ..QuarantineObservation::default()
    };
    let root = normalize_display(
        std::fs::canonicalize(recovery_root).unwrap_or_else(|_| recovery_root.to_path_buf()),
    );
    let candidate = normalize_display(
        std::fs::canonicalize(quarantine).unwrap_or_else(|_| quarantine.to_path_buf()),
    );
    if !is_under(&root, &candidate) {
        observation.error =
            Some("The recorded quarantine path is outside the configured recovery root.".into());
        return observation;
    }
    if observation.original_exists
        && let Ok(original_handle) = open_attributes(original)
        && let Some(info) = file_info(original_handle.0)
    {
        observation.original_identity_matches = info.identity.as_ref() == Some(expected);
    }
    match std::fs::symlink_metadata(quarantine) {
        Ok(metadata) => {
            observation.exists = true;
            observation.is_reparse_point =
                metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            observation.is_directory = metadata.is_dir();
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return observation,
        Err(error) => {
            observation.error = Some(format!(
                "The quarantine entry could not be inspected: {error}"
            ));
            return observation;
        }
    }
    let handle = match open_attributes(quarantine) {
        Ok(handle) => handle,
        Err(error) => {
            observation.error = Some(format!(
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
        if let (Some(captured), Some(observed)) =
            (captured_dir_write_unix_ms, info.last_write_unix_ms)
        {
            observation.modified_since_capture = captured.abs_diff(observed) > 2_000;
        }
    } else {
        observation.error = Some("The quarantine entry identity could not be read.".into());
    }
    observation
}

#[cfg(not(windows))]
pub fn inspect_quarantine_entry(
    _recovery_root: &Path,
    _quarantine: &Path,
    _original: &Path,
    _expected: &FileIdentity,
    _captured_dir_write_unix_ms: Option<u64>,
) -> QuarantineObservation {
    QuarantineObservation {
        original_exists: std::fs::symlink_metadata(_original).is_ok(),
        error: Some("Quarantine inventory is implemented for Windows in this build.".into()),
        ..QuarantineObservation::default()
    }
}

/// Count entries directly under the quarantine root that are not journal-known
/// operation directories. Deliberately non-recursive and bounded.
pub fn count_unknown_quarantine_entries(
    recovery_root: &Path,
    known_operation_ids: &BTreeSet<String>,
) -> usize {
    const MAX_ENTRIES: usize = 1_024;
    let Ok(entries) = std::fs::read_dir(recovery_root) else {
        return 0;
    };
    let mut unknown = 0usize;
    for (index, entry) in entries.flatten().enumerate() {
        if index >= MAX_ENTRIES {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !known_operation_ids.contains(&name) {
            unknown += 1;
        }
    }
    unknown
}

pub fn available_bytes(path: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        super::storage::win::capacity(path).map(|capacity| capacity.available_bytes)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

#[cfg(windows)]
pub fn inspect_target(
    scan_root: &Path,
    relative: &str,
    kind: CleanupTargetKind,
    recovery_root: &Path,
) -> CleanupObservation {
    use std::os::windows::fs::MetadataExt;

    let mut observation = CleanupObservation::default();
    let relative_path = Path::new(relative);
    if relative_path.is_absolute() || relative.contains("..") {
        observation.outside_root = true;
        return observation;
    }
    let absolute = scan_root.join(relative_path);
    let root = normalize_display(
        std::fs::canonicalize(scan_root).unwrap_or_else(|_| scan_root.to_path_buf()),
    );
    let parent = absolute.parent().unwrap_or(scan_root);
    let parent_canonical =
        normalize_display(std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf()));
    let display = parent_canonical.join(
        absolute
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("")),
    );
    observation.outside_root = !is_under(&root, &display);
    observation.remote_volume = win::is_remote_volume(&absolute);
    observation.recovery_same_volume = same_volume(&absolute, recovery_root);

    // Check every component up to the parent without following a reparse
    // point. The candidate itself is checked through its handle below.
    observation.parent_reparse = chain_has_reparse(&root, relative_path);

    let marker = parent.join(kind.marker());
    match std::fs::symlink_metadata(&marker) {
        Ok(metadata) => {
            observation.marker_present = true;
            observation.marker_regular = metadata.is_file();
            observation.marker_reparse =
                metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        }
        Err(_) => {
            observation.marker_present = false;
        }
    }

    match open_rename(&absolute) {
        Ok(handle) => {
            observation.exists = true;
            observation.accessible = true;
            if let Some(info) = file_info(handle.0) {
                observation.is_directory = info.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                observation.is_reparse_point = info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                observation.identity = info.identity;
            } else {
                observation.accessible = false;
            }
            drop(handle);
            if observation.is_directory && !observation.is_reparse_point {
                let result = super::storage::scan_once(
                    &absolute,
                    super::storage::ScanLimits::revalidation(),
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                );
                observation.observed_logical_bytes = result.logical_bytes;
                observation.observed_allocated_bytes = Some(result.allocated_bytes);
                observation.size_check_complete =
                    result.complete && result.state == doctor_core::storage::ScanState::Complete;
            }
        }
        Err(error) => {
            observation.exists = std::fs::symlink_metadata(&absolute).is_ok();
            if error == ERROR_ACCESS_DENIED
                || error == ERROR_SHARING_VIOLATION
                || error == ERROR_LOCK_VIOLATION
            {
                observation.accessible = true;
                observation.locked = true;
            } else {
                observation.accessible = false;
            }
            observation.note = Some(format!(
                "The platform could not open the candidate with delete access (Windows error {error})."
            ));
        }
    }
    observation
}

#[cfg(not(windows))]
pub fn inspect_target(
    _scan_root: &Path,
    _relative: &str,
    _kind: CleanupTargetKind,
    _recovery_root: &Path,
) -> CleanupObservation {
    CleanupObservation {
        note: Some("Cleanup execution is implemented for Windows in this build.".into()),
        ..CleanupObservation::default()
    }
}

#[cfg(windows)]
pub fn quarantine_target(
    scan_root: &Path,
    relative: &str,
    kind: CleanupTargetKind,
    expected: &FileIdentity,
    recovery_root: &Path,
    operation_id: &str,
    index: usize,
) -> Result<QuarantineMove, CleanupFailure> {
    if !valid_operation_id(operation_id) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::RecoveryUnavailable,
            "The operation identifier is not safe for a quarantine directory.",
        ));
    }
    let relative_path = Path::new(relative);
    if relative_path.is_absolute() || relative.contains("..") {
        return Err(CleanupFailure::new(
            CleanupBlockReason::OutsideScanRoot,
            "The candidate path escapes the scanned root.",
        ));
    }
    let absolute = scan_root.join(relative_path);
    let root = normalize_display(
        std::fs::canonicalize(scan_root).unwrap_or_else(|_| scan_root.to_path_buf()),
    );
    let parent = absolute.parent().unwrap_or(scan_root);
    let parent_canonical =
        normalize_display(std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf()));
    let display = parent_canonical.join(
        absolute
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("")),
    );
    if !is_under(&root, &display) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::OutsideScanRoot,
            "The candidate is outside the scanned root.",
        ));
    }
    let recovery_display = normalize_display(
        std::fs::canonicalize(recovery_root).unwrap_or_else(|_| recovery_root.to_path_buf()),
    );
    if display
        .to_string_lossy()
        .eq_ignore_ascii_case(&recovery_display.to_string_lossy())
        || is_under(&display, &recovery_display)
    {
        return Err(CleanupFailure::new(
            CleanupBlockReason::RecoveryUnavailable,
            "The quarantine directory is inside the candidate and cannot be used for this move.",
        ));
    }
    if !same_volume(&absolute, recovery_root) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::RecoveryUnavailable,
            "The quarantine is not on the same volume as the candidate.",
        ));
    }
    if chain_has_reparse(&root, relative_path) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::ReparsePoint,
            "A reparse point is present on the candidate path.",
        ));
    }

    let operation_dir = recovery_root.join(operation_id);
    std::fs::create_dir_all(&operation_dir).map_err(|error| {
        CleanupFailure::new(
            CleanupBlockReason::RecoveryUnavailable,
            format!("The quarantine directory could not be created: {error}"),
        )
    })?;
    let destination = planned_quarantine_path(recovery_root, operation_id, index, kind);
    if std::fs::symlink_metadata(&destination).is_ok() {
        return Err(CleanupFailure::new(
            CleanupBlockReason::RecoveryUnavailable,
            "A quarantine entry with this name already exists; nothing was moved.",
        ));
    }

    let handle = open_rename(&absolute)
        .map_err(|error| failure_from_win(error, "open the candidate for a recoverable move"))?;
    let info = file_info(handle.0).ok_or_else(|| {
        CleanupFailure::new(
            CleanupBlockReason::Inaccessible,
            "The candidate filesystem identity could not be read.",
        )
    })?;
    if info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(CleanupFailure::new(
            CleanupBlockReason::ReparsePoint,
            "The candidate is a reparse point and was not moved.",
        ));
    }
    if info.attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(CleanupFailure::new(
            CleanupBlockReason::NotDirectory,
            "Only directory artifacts are supported.",
        ));
    }
    if info.identity.as_ref() != Some(expected) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::IdentityChanged,
            "The filesystem identity no longer matches the scan; nothing was moved.",
        ));
    }

    rename_handle(handle.0, &destination)
        .map_err(|error| failure_from_win(error, "move the verified candidate to quarantine"))?;
    drop(handle);

    verify_quarantine_target(&destination, expected)
        .map_err(|error| error.at(destination.clone()))?;
    let captured_dir_write_unix_ms = open_attributes(&destination)
        .ok()
        .and_then(|handle| file_info(handle.0))
        .and_then(|info| info.last_write_unix_ms);
    let note = if std::fs::symlink_metadata(&absolute).is_ok() {
        "The recorded path now exists again; the verified directory was moved, and a new object at the old path was not touched.".into()
    } else {
        "Moved by handle and identity-verified at the quarantine path.".into()
    };
    Ok(QuarantineMove {
        quarantine_path: destination,
        moved_at_unix_ms: now_ms(),
        captured_dir_write_unix_ms,
        note,
    })
}

#[cfg(not(windows))]
pub fn quarantine_target(
    _scan_root: &Path,
    _relative: &str,
    _kind: CleanupTargetKind,
    _expected: &FileIdentity,
    _recovery_root: &Path,
    _operation_id: &str,
    _index: usize,
) -> Result<QuarantineMove, CleanupFailure> {
    Err(CleanupFailure::new(
        CleanupBlockReason::RecoveryUnavailable,
        "Cleanup execution is implemented for Windows in this build.",
    ))
}

#[cfg(windows)]
pub fn restore_target(
    scan_root: &Path,
    relative: &str,
    quarantine: &Path,
    expected: &FileIdentity,
    recovery_root: &Path,
) -> Result<(), CleanupFailure> {
    let relative_path = Path::new(relative);
    if relative_path.is_absolute() || relative.contains("..") {
        return Err(CleanupFailure::new(
            CleanupBlockReason::OutsideScanRoot,
            "The original path is not relative to the scan root.",
        ));
    }
    let original = scan_root.join(relative_path);
    let root = normalize_display(
        std::fs::canonicalize(scan_root).unwrap_or_else(|_| scan_root.to_path_buf()),
    );
    let parent = original.parent().unwrap_or(scan_root);
    let parent_canonical =
        normalize_display(std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf()));
    let display = parent_canonical.join(
        original
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("")),
    );
    if !is_under(&root, &display) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::OutsideScanRoot,
            "The original path is outside the scanned root.",
        ));
    }
    if chain_has_reparse(&root, relative_path) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::ReparsePoint,
            "A reparse point is present on the restore path.",
        ));
    }
    let recovery = normalize_display(
        std::fs::canonicalize(recovery_root).unwrap_or_else(|_| recovery_root.to_path_buf()),
    );
    let quarantine_parent = quarantine.parent().unwrap_or(quarantine);
    let quarantine_parent = normalize_display(
        std::fs::canonicalize(quarantine_parent)
            .unwrap_or_else(|_| quarantine_parent.to_path_buf()),
    );
    if !is_under(
        &recovery,
        &quarantine_parent.join(quarantine.file_name().unwrap_or(std::ffi::OsStr::new(""))),
    ) && quarantine_parent != recovery
    {
        return Err(CleanupFailure::new(
            CleanupBlockReason::RecoveryUnavailable,
            "The recorded quarantine path is outside the configured recovery root.",
        ));
    }
    if !same_volume(&original, quarantine) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::RecoveryUnavailable,
            "The quarantine and original path are on different volumes.",
        ));
    }
    match std::fs::symlink_metadata(&original) {
        Ok(_) => {
            return Err(CleanupFailure::new(
                CleanupBlockReason::ChangedSincePreview,
                "The original path exists; restore will not overwrite it.",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(CleanupFailure::new(
                CleanupBlockReason::Inaccessible,
                format!("The original path could not be checked: {error}"),
            ));
        }
    }

    let handle = open_rename(quarantine)
        .map_err(|error| failure_from_win(error, "open the quarantined directory for restore"))?;
    let info = file_info(handle.0).ok_or_else(|| {
        CleanupFailure::new(
            CleanupBlockReason::Inaccessible,
            "The quarantine identity could not be read.",
        )
    })?;
    if info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.attributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return Err(CleanupFailure::new(
            CleanupBlockReason::ReparsePoint,
            "The quarantine entry is not a plain directory; restore was refused.",
        ));
    }
    if info.identity.as_ref() != Some(expected) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::IdentityChanged,
            "The quarantine identity does not match the recorded target; restore was refused.",
        ));
    }
    rename_handle(handle.0, &original)
        .map_err(|error| failure_from_win(error, "restore the verified quarantine directory"))?;
    drop(handle);
    verify_quarantine_target(&original, expected).map_err(|error| {
        CleanupFailure::new(
            error.reason,
            format!(
                "Restore moved the directory but verification failed: {}",
                error.message
            ),
        )
    })?;
    if std::fs::symlink_metadata(quarantine).is_ok() {
        return Err(CleanupFailure::new(
            CleanupBlockReason::Inaccessible,
            "Restore verification found a remaining object at the quarantine path.",
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn restore_target(
    _scan_root: &Path,
    _relative: &str,
    _quarantine: &Path,
    _expected: &FileIdentity,
    _recovery_root: &Path,
) -> Result<(), CleanupFailure> {
    Err(CleanupFailure::new(
        CleanupBlockReason::RecoveryUnavailable,
        "Restore is implemented for Windows in this build.",
    ))
}

#[cfg(windows)]
pub fn verify_quarantine_target(
    path: &Path,
    expected: &FileIdentity,
) -> Result<(), CleanupFailure> {
    let handle = open_attributes(path)
        .map_err(|error| failure_from_win(error, "open the quarantine entry for verification"))?;
    let info = file_info(handle.0).ok_or_else(|| {
        CleanupFailure::new(
            CleanupBlockReason::Inaccessible,
            "The quarantine entry identity could not be read.",
        )
    })?;
    if info.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.attributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return Err(CleanupFailure::new(
            CleanupBlockReason::ReparsePoint,
            "The quarantine entry is not a plain directory.",
        ));
    }
    if info.identity.as_ref() != Some(expected) {
        return Err(CleanupFailure::new(
            CleanupBlockReason::IdentityChanged,
            "The quarantine entry identity does not match the scan.",
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn verify_quarantine_target(
    _path: &Path,
    _expected: &FileIdentity,
) -> Result<(), CleanupFailure> {
    Err(CleanupFailure::new(
        CleanupBlockReason::RecoveryUnavailable,
        "Verification is implemented for Windows in this build.",
    ))
}

#[cfg(windows)]
pub(crate) mod win {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FileRenameInfo,
        GetFileInformationByHandle, OPEN_EXISTING, SetFileInformationByHandle,
    };

    use doctor_core::storage::FileIdentity;

    pub use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_LOCK_VIOLATION,
        ERROR_SHARING_VIOLATION,
    };
    pub use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    use crate::storage::win::{is_remote_volume as storage_is_remote, wide_path};

    pub fn is_remote_volume(path: &Path) -> bool {
        storage_is_remote(path)
    }

    pub struct OwnedHandle(pub HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    #[derive(Debug, Clone)]
    pub struct Info {
        pub attributes: u32,
        pub identity: Option<FileIdentity>,
        pub last_write_unix_ms: Option<u64>,
        pub link_count: u32,
        pub file_size: u64,
    }

    fn filetime_to_unix_ms(high: u32, low: u32) -> Option<u64> {
        // 100 ns ticks since 1601-01-01; 116444736000000000 is 1970-01-01.
        let ticks = ((high as u64) << 32) | low as u64;
        ticks
            .checked_sub(116_444_736_000_000_000)
            .map(|ticks| ticks / 10_000)
    }

    pub fn open_attributes(path: &Path) -> Result<OwnedHandle, u32> {
        let wide = wide_path(path);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS
                    | FILE_FLAG_OPEN_REPARSE_POINT
                    | FILE_FLAG_OPEN_NO_RECALL,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(unsafe { windows_sys::Win32::Foundation::GetLastError() })
        } else {
            Ok(OwnedHandle(handle))
        }
    }

    pub fn open_rename(path: &Path) -> Result<OwnedHandle, u32> {
        let wide = wide_path(path);
        // Sharing read/write but not delete means another process cannot rename
        // or delete the object while we validate and rename this handle.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                DELETE | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS
                    | FILE_FLAG_OPEN_REPARSE_POINT
                    | FILE_FLAG_OPEN_NO_RECALL,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(unsafe { windows_sys::Win32::Foundation::GetLastError() })
        } else {
            Ok(OwnedHandle(handle))
        }
    }

    pub fn file_info(handle: HANDLE) -> Option<Info> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
        if ok == 0 {
            return None;
        }
        let file_id = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        Some(Info {
            attributes: info.dwFileAttributes,
            identity: (file_id != 0)
                .then(|| FileIdentity::from_u64(info.dwVolumeSerialNumber, file_id)),
            last_write_unix_ms: filetime_to_unix_ms(
                info.ftLastWriteTime.dwHighDateTime,
                info.ftLastWriteTime.dwLowDateTime,
            ),
            link_count: info.nNumberOfLinks,
            file_size: ((info.nFileSizeHigh as u64) << 32) | info.nFileSizeLow as u64,
        })
    }

    pub fn rename_handle(handle: HANDLE, destination: &Path) -> Result<(), u32> {
        let wide = wide_path(destination);
        let name_bytes = wide.len().saturating_sub(1) * 2;
        let bytes = size_of::<FILE_RENAME_INFO>() + name_bytes;
        // A byte vector is only byte-aligned; FILE_RENAME_INFO requires pointer
        // alignment. Allocate usize words so the cast is aligned.
        let words = bytes.div_ceil(size_of::<usize>());
        let mut buffer = vec![0usize; words];
        let info = buffer.as_mut_ptr() as *mut FILE_RENAME_INFO;
        unsafe {
            (*info).Anonymous.Flags = 0;
            (*info).RootDirectory = std::ptr::null_mut();
            (*info).FileNameLength = name_bytes as u32;
            let name = std::ptr::addr_of_mut!((*info).FileName) as *mut u16;
            std::ptr::copy_nonoverlapping(wide.as_ptr(), name, wide.len() - 1);
        }
        let ok = unsafe {
            SetFileInformationByHandle(
                handle,
                FileRenameInfo,
                buffer.as_ptr() as *const c_void,
                bytes as u32,
            )
        };
        if ok == 0 {
            Err(unsafe { windows_sys::Win32::Foundation::GetLastError() })
        } else {
            Ok(())
        }
    }

    pub fn map_error(error: u32) -> crate::cleanup::CleanupFailure {
        use doctor_core::cleanup::CleanupBlockReason;
        match error {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => crate::cleanup::CleanupFailure::new(
                CleanupBlockReason::Missing,
                "The path disappeared before the operation.",
            ),
            ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS => crate::cleanup::CleanupFailure::new(
                CleanupBlockReason::ChangedSincePreview,
                "The destination already exists; nothing was overwritten.",
            ),
            ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION => {
                crate::cleanup::CleanupFailure::new(
                    CleanupBlockReason::Locked,
                    "Windows denied delete access; a process may be using the directory.",
                )
            }
            _ => crate::cleanup::CleanupFailure::new(
                CleanupBlockReason::RecoveryUnavailable,
                format!("The Windows filesystem operation failed with error {error}."),
            ),
        }
    }
}

#[cfg(windows)]
use win::{
    ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, file_info, open_attributes, open_rename, rename_handle,
};

#[cfg(windows)]
fn failure_from_win(error: u32, action: &str) -> CleanupFailure {
    let mapped = win::map_error(error);
    CleanupFailure {
        reason: mapped.reason,
        message: format!("Could not {action}: {}", mapped.message),
        quarantine_path: None,
    }
}

fn valid_operation_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

pub(crate) fn normalize_display(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        if let Some(network) = rest.strip_prefix("UNC\\") {
            return PathBuf::from(format!("\\\\{network}"));
        }
        return PathBuf::from(rest);
    }
    path
}

pub(crate) fn is_under(root: &Path, candidate: &Path) -> bool {
    let root = root.to_string_lossy().to_ascii_lowercase();
    let root = root.trim_end_matches(['\\', '/']);
    let candidate = candidate.to_string_lossy().to_ascii_lowercase();
    candidate.len() > root.len()
        && candidate.starts_with(root)
        && candidate.as_bytes().get(root.len()) == Some(&b'\\')
}

#[cfg(windows)]
fn chain_has_reparse(root: &Path, relative: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;

    let mut current = root.to_path_buf();
    let check = |path: &Path| {
        std::fs::symlink_metadata(path)
            .map(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
            .unwrap_or(false)
    };
    if check(&current) {
        return true;
    }
    for component in relative.components() {
        current.push(component);
        if check(&current) {
            return true;
        }
    }
    false
}

#[cfg(windows)]
pub(crate) fn same_volume(left: &Path, right: &Path) -> bool {
    match (existing_volume_root(left), existing_volume_root(right)) {
        (Some(left), Some(right)) => left
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy()),
        _ => false,
    }
}

#[cfg(windows)]
pub(crate) fn existing_volume_root(path: &Path) -> Option<PathBuf> {
    let mut current = path;
    loop {
        if current.exists() {
            return Some(super::storage::win::volume_root(current));
        }
        current = current.parent()?;
    }
}

fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        recovery: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let base = std::env::temp_dir().join(format!(
                "system-doctor-cleanup-{name}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir(&base).expect("new exclusive fixture base");
            let root = base.join("work");
            let recovery = base.join("quarantine");
            fs::create_dir(&root).expect("fixture root");
            fs::create_dir(&recovery).expect("fixture recovery");
            Self { root, recovery }
        }

        fn rust_project(&self) -> (PathBuf, PathBuf) {
            let project = self.root.join("project");
            let target = project.join("target");
            fs::create_dir_all(target.join("debug")).expect("fixture target");
            fs::write(
                project.join("Cargo.toml"),
                "[package]\nname = \"fixture\"\n",
            )
            .expect("fixture manifest");
            fs::write(target.join("debug").join("artifact.bin"), vec![7u8; 4096])
                .expect("fixture artifact");
            (project, target)
        }
    }

    fn identity(path: &Path) -> FileIdentity {
        identity_for(
            path.parent().unwrap().parent().unwrap(),
            "project\\target",
            CleanupTargetKind::RustTarget,
            &path.parent().unwrap().parent().unwrap().join("quarantine"),
        )
    }

    fn identity_for(
        root: &Path,
        relative: &str,
        kind: CleanupTargetKind,
        recovery: &Path,
    ) -> FileIdentity {
        inspect_target(root, relative, kind, recovery)
            .identity
            .expect("fixture identity")
    }

    #[test]
    fn preflight_accepts_a_corroborated_rust_target() {
        let fixture = Fixture::new("accept");
        let (_, target) = fixture.rust_project();
        let observation = inspect_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &fixture.recovery,
        );
        assert!(observation.exists);
        assert!(observation.accessible);
        assert!(observation.is_directory);
        assert!(!observation.is_reparse_point);
        assert!(observation.marker_present);
        assert!(observation.marker_regular);
        assert!(observation.recovery_same_volume);
        assert!(observation.identity.is_some());
        assert!(observation.size_check_complete);
        assert!(target.exists());
    }

    #[test]
    fn missing_marker_is_not_treated_as_evidence() {
        let fixture = Fixture::new("marker");
        let project = fixture.root.join("personal");
        let target = project.join("target");
        fs::create_dir_all(&target).expect("target");
        let observation = inspect_target(
            &fixture.root,
            "personal\\target",
            CleanupTargetKind::RustTarget,
            &fixture.recovery,
        );
        assert!(!observation.marker_present);
    }

    #[test]
    fn a_handle_move_and_restore_preserve_identity() {
        let fixture = Fixture::new("roundtrip");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let moved = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &expected,
            &fixture.recovery,
            "op-test",
            0,
        )
        .expect("move");
        assert!(!target.exists());
        assert!(moved.quarantine_path.exists());
        assert!(verify_quarantine_target(&moved.quarantine_path, &expected).is_ok());
        restore_target(
            &fixture.root,
            "project\\target",
            &moved.quarantine_path,
            &expected,
            &fixture.recovery,
        )
        .expect("restore");
        assert!(target.exists());
        assert!(!moved.quarantine_path.exists());
    }

    #[test]
    fn restore_refuses_to_overwrite_an_existing_path() {
        let fixture = Fixture::new("collision");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let moved = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &expected,
            &fixture.recovery,
            "op-collision",
            0,
        )
        .expect("move");
        fs::create_dir_all(&target).expect("replacement target");
        let failure = restore_target(
            &fixture.root,
            "project\\target",
            &moved.quarantine_path,
            &expected,
            &fixture.recovery,
        )
        .expect_err("restore must fail");
        assert_eq!(failure.reason, CleanupBlockReason::ChangedSincePreview);
        assert!(moved.quarantine_path.exists());
    }

    #[test]
    fn identity_mismatch_refuses_the_move() {
        let fixture = Fixture::new("identity");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let wrong = FileIdentity {
            volume_serial: expected.volume_serial,
            file_id: "0000000000000000".into(),
        };
        let failure = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &wrong,
            &fixture.recovery,
            "op-identity",
            0,
        )
        .expect_err("wrong identity");
        assert_eq!(failure.reason, CleanupBlockReason::IdentityChanged);
        assert!(target.exists());
    }

    #[test]
    fn node_modules_is_preflighted_and_moved_by_the_same_identity_checks() {
        let fixture = Fixture::new("node");
        let project = fixture.root.join("web");
        let modules = project.join("node_modules");
        fs::create_dir_all(modules.join("left-pad")).expect("fixture modules");
        fs::write(project.join("package.json"), "{\"name\":\"fixture\"}\n")
            .expect("fixture package");
        fs::write(
            modules.join("left-pad").join("index.js"),
            "module.exports = 1;\n",
        )
        .expect("fixture module");
        let expected = identity_for(
            &fixture.root,
            "web\\node_modules",
            CleanupTargetKind::NodeModules,
            &fixture.recovery,
        );
        let observation = inspect_target(
            &fixture.root,
            "web\\node_modules",
            CleanupTargetKind::NodeModules,
            &fixture.recovery,
        );
        assert!(observation.marker_present);
        assert!(observation.size_check_complete);
        let moved = quarantine_target(
            &fixture.root,
            "web\\node_modules",
            CleanupTargetKind::NodeModules,
            &expected,
            &fixture.recovery,
            "op-node",
            0,
        )
        .expect("move node_modules");
        assert!(!modules.exists());
        restore_target(
            &fixture.root,
            "web\\node_modules",
            &moved.quarantine_path,
            &expected,
            &fixture.recovery,
        )
        .expect("restore node_modules");
        assert!(modules.exists());
    }

    #[test]
    fn a_junction_is_identified_and_never_traversed_or_moved() {
        let fixture = Fixture::new("junction");
        let (_, target) = fixture.rust_project();
        let link = fixture.root.join("project").join("linked-target");
        let created = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        if !created {
            eprintln!("skipping junction fixture: mklink /J was unavailable");
            return;
        }
        let observation = inspect_target(
            &fixture.root,
            "project\\linked-target",
            CleanupTargetKind::RustTarget,
            &fixture.recovery,
        );
        assert!(observation.is_reparse_point);
        assert!(observation.marker_present);
        let expected = FileIdentity {
            volume_serial: 1,
            file_id: "0000000000000000".into(),
        };
        let failure = quarantine_target(
            &fixture.root,
            "project\\linked-target",
            CleanupTargetKind::RustTarget,
            &expected,
            &fixture.recovery,
            "op-junction",
            0,
        )
        .expect_err("junction must be rejected");
        assert_eq!(failure.reason, CleanupBlockReason::ReparsePoint);
        assert!(link.exists());
        assert!(target.exists());
    }

    #[test]
    fn an_open_handle_without_share_delete_blocks_the_move() {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING,
        };

        let fixture = Fixture::new("locked");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let child = target.join("debug").join("artifact.bin");
        let wide = crate::storage::win::wide_path(&child);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_GENERIC_READ,
                FILE_SHARE_READ,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(handle, INVALID_HANDLE_VALUE, "fixture lock handle");
        let failure = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &expected,
            &fixture.recovery,
            "op-locked",
            0,
        )
        .expect_err("open handle must block the move");
        unsafe { CloseHandle(handle) };
        assert_eq!(failure.reason, CleanupBlockReason::Locked);
        assert!(target.exists());
    }

    #[test]
    fn missing_quarantine_parent_is_reported_as_recovery_unavailable() {
        let fixture = Fixture::new("norecovery");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let blocked_root = fixture.root.join("file-not-directory");
        fs::write(&blocked_root, b"x").expect("blocking file");
        let failure = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &expected,
            &blocked_root,
            "op-norecovery",
            0,
        )
        .expect_err("recovery must fail");
        assert_eq!(failure.reason, CleanupBlockReason::RecoveryUnavailable);
        assert!(target.exists());
    }

    #[test]
    fn captured_entry_keeps_its_identity_inside_the_recovery_root() {
        let fixture = Fixture::new("inventory");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let moved = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &expected,
            &fixture.recovery,
            "op-inventory",
            42,
        )
        .expect("quarantine");
        let observation = inspect_quarantine_entry(
            &fixture.recovery,
            &moved.quarantine_path,
            &target,
            &expected,
            Some(42),
        );
        assert!(observation.exists);
        assert!(observation.accessible);
        assert!(observation.identity_matches);
        assert!(observation.is_directory);
        assert!(!observation.original_exists);
        assert!(observation.error.is_none());
    }

    #[test]
    fn replaced_quarantine_contents_are_reported_as_a_mismatch() {
        let fixture = Fixture::new("tampered");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let moved = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &expected,
            &fixture.recovery,
            "op-tampered",
            0,
        )
        .expect("quarantine");
        fs::rename(
            &moved.quarantine_path,
            fixture.root.join("preserved-captured-entry"),
        )
        .expect("move captured fixture aside");
        fs::create_dir_all(&moved.quarantine_path).expect("impostor");
        let observation = inspect_quarantine_entry(
            &fixture.recovery,
            &moved.quarantine_path,
            &target,
            &expected,
            None,
        );
        assert!(observation.exists);
        assert!(!observation.identity_matches);
        assert!(observation.error.is_none());
    }

    #[test]
    fn inspection_verifies_the_original_identity_after_a_restore_rename() {
        let fixture = Fixture::new("restored-identity");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let moved = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &expected,
            &fixture.recovery,
            "op-restored-identity",
            0,
        )
        .expect("quarantine");
        restore_target(
            &fixture.root,
            "project\\target",
            &moved.quarantine_path,
            &expected,
            &fixture.recovery,
        )
        .expect("restore");
        let observation = inspect_quarantine_entry(
            &fixture.recovery,
            &moved.quarantine_path,
            &target,
            &expected,
            None,
        );
        assert!(!observation.exists);
        assert!(observation.original_exists);
        assert!(observation.original_identity_matches);
    }

    #[test]
    fn inspection_reports_a_restored_original_path_collision() {
        let fixture = Fixture::new("collision");
        let (project, target) = fixture.rust_project();
        let expected = identity(&target);
        let moved = quarantine_target(
            &fixture.root,
            "project\\target",
            CleanupTargetKind::RustTarget,
            &expected,
            &fixture.recovery,
            "op-collision",
            0,
        )
        .expect("quarantine");
        fs::create_dir_all(project.join("target")).expect("new original");
        let observation = inspect_quarantine_entry(
            &fixture.recovery,
            &moved.quarantine_path,
            &target,
            &expected,
            None,
        );
        assert!(observation.original_exists);
        assert!(observation.identity_matches);
        assert!(!observation.original_identity_matches);
    }

    #[test]
    fn missing_and_foreign_quarantine_paths_fail_closed() {
        let fixture = Fixture::new("missing");
        let (_, target) = fixture.rust_project();
        let expected = identity(&target);
        let absent = fixture.recovery.join("op-missing").join("00-x");
        let missing =
            inspect_quarantine_entry(&fixture.recovery, &absent, &target, &expected, None);
        assert!(!missing.exists);
        assert!(!missing.identity_matches);
        assert!(missing.error.is_none());

        let foreign = fixture.root.join("not-in-quarantine");
        fs::create_dir_all(&foreign).expect("foreign dir");
        let outside =
            inspect_quarantine_entry(&fixture.recovery, &foreign, &target, &expected, None);
        assert!(!outside.identity_matches);
        assert!(outside.error.is_some());
    }
}
