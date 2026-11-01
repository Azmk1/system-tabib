//! Safe cleanup execution policy and local audit model.
//!
//! This module decides *whether* an already-identified development artifact is
//! eligible for the narrow Phase 2C action: moving it to a same-volume
//! quarantine. It never performs filesystem I/O, never deletes, and never
//! treats a scan label or a folder name as authorization.
//!
//! A preview is deliberately not a plan. It is short-lived, issued in memory by
//! the shell, and consumed by one execution request. Exported storage plans are
//! review documents and cannot be redeemed here.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::diagnosis::Confidence;
use crate::storage::{CandidateRisk, FileIdentity, ScanResult, StorageCandidate};

pub const CLEANUP_PREVIEW_SCHEMA_VERSION: u32 = 1;
pub const CLEANUP_JOURNAL_SCHEMA_VERSION: u32 = 1;
pub const MAX_CLEANUP_TARGETS: usize = 32;
pub const MAX_CLEANUP_PATH_CHARS: usize = 2048;
pub const MAX_CLEANUP_NOTE_CHARS: usize = 2048;
pub const MAX_CLEANUP_OPERATIONS: usize = 50;
pub const MAX_CLEANUP_JOURNAL_BYTES: usize = 2 * 1024 * 1024;
pub const CLEANUP_PREVIEW_TTL_MS: u64 = 120_000;
pub const CLEANUP_RECLAIM_DELTA_BYTES: u64 = 1024 * 1024;
pub const CLEANUP_RECLAIM_DELTA_PERCENT: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupTargetKind {
    RustTarget,
    NodeModules,
}

impl CleanupTargetKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::RustTarget => "Rust target directory",
            Self::NodeModules => "Node.js node_modules",
        }
    }

    pub fn marker(self) -> &'static str {
        match self {
            Self::RustTarget => "Cargo.toml",
            Self::NodeModules => "package.json",
        }
    }

    pub fn expected_name(self) -> &'static str {
        match self {
            Self::RustTarget => "target",
            Self::NodeModules => "node_modules",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::RustTarget => "rust_target",
            Self::NodeModules => "node_modules",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupBlockReason {
    Ready,
    NotAllowlisted,
    NameMismatch,
    ProtectedPath,
    OutsideScanRoot,
    NetworkVolume,
    ReparsePoint,
    ParentReparsePoint,
    MissingMarker,
    InsufficientEvidence,
    IncompleteEvidence,
    MissingIdentity,
    IdentityChanged,
    Missing,
    Inaccessible,
    NotDirectory,
    Locked,
    ChangedSincePreview,
    RecoveryUnavailable,
    NotChecked,
    DuplicateSelection,
    NestedSelection,
    TooManyTargets,
    ScanMismatch,
    PreviewExpired,
}

impl CleanupBlockReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "ready for review",
            Self::NotAllowlisted => "not on the cleanup allowlist",
            Self::NameMismatch => "folder name does not match its artifact category",
            Self::ProtectedPath => "protected, system or personal location",
            Self::OutsideScanRoot => "outside the scanned folder",
            Self::NetworkVolume => "network volume",
            Self::ReparsePoint => "symbolic link, junction or reparse point",
            Self::ParentReparsePoint => "parent contains a reparse point",
            Self::MissingMarker => "project marker missing or not a regular file",
            Self::InsufficientEvidence => "classification evidence is insufficient",
            Self::IncompleteEvidence => "subtree or hard-link evidence is incomplete",
            Self::MissingIdentity => "filesystem identity was not captured",
            Self::IdentityChanged => "filesystem identity changed since the scan",
            Self::Missing => "path no longer exists",
            Self::Inaccessible => "path cannot be opened with delete access",
            Self::NotDirectory => "candidate is not a directory",
            Self::Locked => "a process is using the candidate",
            Self::ChangedSincePreview => "candidate changed after the preview",
            Self::RecoveryUnavailable => "same-volume recovery is unavailable",
            Self::NotChecked => "candidate was not checked",
            Self::PreviewExpired => "the cleanup preview expired; prepare a fresh preview",
            Self::DuplicateSelection => "candidate was selected more than once",
            Self::NestedSelection => "selections overlap",
            Self::TooManyTargets => "too many targets",
            Self::ScanMismatch => "the scan result changed",
        }
    }
}

/// Facts gathered by the platform adapter. Every field is an observation, not
/// an authorization decision; [`evaluate_cleanup_target`] applies policy.
#[derive(Debug, Clone, Default)]
pub struct CleanupObservation {
    pub exists: bool,
    pub is_directory: bool,
    pub accessible: bool,
    pub is_reparse_point: bool,
    pub identity: Option<FileIdentity>,
    pub observed_logical_bytes: u64,
    pub observed_allocated_bytes: Option<u64>,
    pub marker_present: bool,
    pub marker_regular: bool,
    pub marker_reparse: bool,
    pub parent_reparse: bool,
    pub outside_root: bool,
    pub remote_volume: bool,
    pub locked: bool,
    pub recovery_same_volume: bool,
    /// True only when the platform completed a bounded size recheck. Identity
    /// is always checked; an incomplete size walk must not be treated as a
    /// size change.
    pub size_check_complete: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupEligibility {
    pub ready: bool,
    pub reason: CleanupBlockReason,
    pub note: String,
    pub observed_logical_bytes: u64,
    pub observed_allocated_bytes: Option<u64>,
    pub size_check_complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupPreviewTarget {
    pub path: String,
    pub kind: CleanupTargetKind,
    pub identity: FileIdentity,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub observed_logical_bytes: u64,
    pub observed_allocated_bytes: Option<u64>,
    pub size_check_complete: bool,
    pub confidence: Confidence,
    pub risk: CandidateRisk,
    pub evidence: String,
    pub impact: String,
    pub regeneration: String,
    pub limitations: String,
    pub hard_linked_files: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupBlockedTarget {
    pub path: String,
    pub kind: Option<CleanupTargetKind>,
    pub reason: CleanupBlockReason,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupRecoveryInfo {
    pub method: String,
    pub location: String,
    pub automatic_purge: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupPreview {
    pub schema_version: u32,
    pub preview_id: String,
    pub created_at_unix_ms: u64,
    pub expires_at_unix_ms: u64,
    pub scan_root: String,
    pub scan_finished_at_unix_ms: u64,
    pub scan_complete: bool,
    pub targets: Vec<CleanupPreviewTarget>,
    pub blocked: Vec<CleanupBlockedTarget>,
    pub estimated_reclaim_bytes: u64,
    pub warnings: Vec<String>,
    pub limitations: Vec<String>,
    pub recovery: CleanupRecoveryInfo,
}

#[derive(Debug, Clone, Default)]
pub struct CleanupPreviewInput {
    pub preview_id: String,
    pub created_at_unix_ms: u64,
    pub recovery: CleanupRecoveryInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupOperationState {
    Running,
    Restoring,
    Completed,
    Partial,
    Failed,
    Cancelled,
    Interrupted,
    Recovered,
}

impl CleanupOperationState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running | Self::Restoring)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "in progress",
            Self::Restoring => "restore in progress",
            Self::Completed => "completed",
            Self::Partial => "partially completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Recovered => "restored",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupTargetOutcome {
    Pending,
    Moving,
    Moved,
    Failed,
    VerificationFailed,
    NotAttempted,
    Restoring,
    Restored,
    RestoreInterrupted,
}

impl CleanupTargetOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Moving => "moving",
            Self::Moved => "moved to quarantine",
            Self::Failed => "not moved",
            Self::VerificationFailed => "move verification failed",
            Self::NotAttempted => "not attempted",
            Self::Restoring => "restoring",
            Self::Restored => "restored",
            Self::RestoreInterrupted => "restore interrupted",
        }
    }

    pub fn is_recoverable(self) -> bool {
        matches!(self, Self::Moved)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupTargetRecord {
    pub path: String,
    pub kind: CleanupTargetKind,
    pub identity: FileIdentity,
    pub allocated_bytes: u64,
    /// Scan-time logical size. Optional so journals written by Phase 2C still
    /// parse; inventory shows the gap instead of inventing a value.
    #[serde(default)]
    pub logical_bytes: Option<u64>,
    #[serde(default)]
    pub risk: Option<CandidateRisk>,
    #[serde(default)]
    pub confidence: Option<Confidence>,
    #[serde(default)]
    pub evidence: Option<String>,
    #[serde(default)]
    pub impact: Option<String>,
    #[serde(default)]
    pub regeneration: Option<String>,
    #[serde(default)]
    pub limitations: Option<String>,
    /// Directory write time at capture. A later change is a bounded warning,
    /// not proof that contents changed.
    #[serde(default)]
    pub captured_dir_write_unix_ms: Option<u64>,
    pub quarantine_path: Option<String>,
    pub outcome: CleanupTargetOutcome,
    pub note: String,
    pub moved_at_unix_ms: Option<u64>,
    pub restored_at_unix_ms: Option<u64>,
}

impl CleanupTargetOutcome {
    /// Outcomes that can still have a recoverable object in quarantine. These
    /// are the only targets inventory inspects; never-captured targets are not
    /// quarantined items.
    pub fn is_quarantine_tracked(self) -> bool {
        matches!(
            self,
            Self::Moved
                | Self::Restored
                | Self::Restoring
                | Self::RestoreInterrupted
                | Self::VerificationFailed
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupOperation {
    pub id: String,
    pub created_at_unix_ms: u64,
    pub confirmed_at_unix_ms: Option<u64>,
    pub finished_at_unix_ms: Option<u64>,
    pub state: CleanupOperationState,
    pub scan_root: String,
    pub recovery_root: String,
    pub targets: Vec<CleanupTargetRecord>,
    pub requested_allocated_bytes: u64,
    pub before_available_bytes: Option<u64>,
    pub after_available_bytes: Option<u64>,
    pub note: Option<String>,
}

impl CleanupOperation {
    pub fn moved_targets(&self) -> usize {
        self.targets
            .iter()
            .filter(|target| target.outcome.is_recoverable())
            .count()
    }

    pub fn has_recoverable_targets(&self) -> bool {
        self.targets
            .iter()
            .any(|target| target.outcome.is_recoverable())
    }

    pub fn all_moved_restored(&self) -> bool {
        let moved = self
            .targets
            .iter()
            .filter(|target| {
                matches!(
                    target.outcome,
                    CleanupTargetOutcome::Moved
                        | CleanupTargetOutcome::Restored
                        | CleanupTargetOutcome::Restoring
                        | CleanupTargetOutcome::RestoreInterrupted
                )
            })
            .count();
        moved > 0
            && self
                .targets
                .iter()
                .all(|target| target.outcome == CleanupTargetOutcome::Restored)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupJournal {
    pub schema_version: u32,
    pub operations: Vec<CleanupOperation>,
}

impl Default for CleanupJournal {
    fn default() -> Self {
        Self {
            schema_version: CLEANUP_JOURNAL_SCHEMA_VERSION,
            operations: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupProgress {
    pub operation_id: String,
    pub state: CleanupOperationState,
    pub started_at_unix_ms: u64,
    pub current_path: Option<String>,
    pub completed_targets: usize,
    pub total_targets: usize,
    pub cancel_requested: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupDashboard {
    pub available: bool,
    pub detail: Option<String>,
    pub active: Option<CleanupProgress>,
    pub operations: Vec<CleanupOperation>,
    pub recovery_root: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuarantineStatus {
    Captured,
    Restored,
    Missing,
    Inconsistent,
    Uncertain,
}

impl QuarantineStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Captured => "captured",
            Self::Restored => "restored",
            Self::Missing => "missing",
            Self::Inconsistent => "inconsistent",
            Self::Uncertain => "uncertain",
        }
    }
}

/// Metadata-only observation of one journal-known quarantine entry. Inventory
/// never recurses into the entry and never reads file contents.
#[derive(Debug, Clone, Default)]
pub struct QuarantineObservation {
    pub exists: bool,
    pub accessible: bool,
    pub is_directory: bool,
    pub is_reparse_point: bool,
    pub identity_matches: bool,
    pub original_exists: bool,
    /// The path at the original location has the journal's file identity. This
    /// distinguishes a completed-but-unrecorded restore from a recreated path.
    pub original_identity_matches: bool,
    /// The directory write time differs from the captured time by more than a
    /// small timestamp tolerance. This is a warning, not proof of change.
    pub modified_since_capture: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuarantineItem {
    pub operation_id: String,
    pub operation_state: CleanupOperationState,
    pub operation_created_at_unix_ms: u64,
    pub operation_finished_at_unix_ms: Option<u64>,
    pub path: String,
    pub kind: CleanupTargetKind,
    pub identity: FileIdentity,
    pub logical_bytes: Option<u64>,
    pub allocated_bytes: u64,
    pub quarantine_path: Option<String>,
    pub outcome: CleanupTargetOutcome,
    pub note: String,
    pub captured_at_unix_ms: Option<u64>,
    pub restored_at_unix_ms: Option<u64>,
    pub risk: Option<CandidateRisk>,
    pub confidence: Option<Confidence>,
    pub evidence: Option<String>,
    pub impact: Option<String>,
    pub regeneration: Option<String>,
    pub limitations: Option<String>,
    pub status: QuarantineStatus,
    pub detail: String,
    pub can_restore: bool,
    pub last_verified_at_unix_ms: u64,
    /// Durable purge outcome for this exact entry, when a purge attempt has
    /// ever recorded one. Present after a purge/partial purge/interruption so
    /// "removed on purpose" is never shown as an unexplained disappearance.
    #[serde(default)]
    pub purge: Option<crate::purge::QuarantinePurgeState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuarantineInventory {
    pub generated_at_unix_ms: u64,
    pub items: Vec<QuarantineItem>,
    pub captured_count: usize,
    pub restored_count: usize,
    pub missing_count: usize,
    pub inconsistent_count: usize,
    pub uncertain_count: usize,
    /// Sum of scan-time allocated estimates for captured entries. This is not
    /// physical usage and not reclaimed space; the quarantine is same-volume.
    pub captured_allocated_bytes: u64,
    pub captured_logical_bytes: u64,
    pub unknown_entry_count: usize,
    pub limitations: Vec<String>,
    pub detail: Option<String>,
}

/// Classify one journal target from read-only observations. Returns `None` for
/// targets that never had a quarantine entry. Policy is deliberately
/// conservative: identity or location ambiguity is never labelled captured.
///
/// The returned `can_restore` is only an offer to run the separate confirmed
/// restore path, which re-checks everything before renaming.
pub fn classify_quarantine_target(
    operation: &CleanupOperation,
    target: &CleanupTargetRecord,
    observation: &QuarantineObservation,
    now_unix_ms: u64,
) -> Option<QuarantineItem> {
    if !target.outcome.is_quarantine_tracked() {
        return None;
    }
    let status: QuarantineStatus;
    let detail: String;
    let mut can_restore = false;
    let valid_entry = observation.exists
        && observation.accessible
        && observation.is_directory
        && !observation.is_reparse_point
        && observation.identity_matches;

    match target.outcome {
        CleanupTargetOutcome::Restored => {
            if observation.exists {
                status = QuarantineStatus::Inconsistent;
                detail = "The journal says this target was restored, but the quarantine entry still exists.".into();
            } else if observation.original_exists {
                status = QuarantineStatus::Restored;
                detail = "Restored at the original path; no quarantine entry remains.".into();
            } else {
                status = QuarantineStatus::Uncertain;
                detail = "The journal says this target was restored, but neither the original path nor a quarantine entry exists.".into();
            }
        }
        CleanupTargetOutcome::Moved => {
            if !observation.exists {
                status = QuarantineStatus::Missing;
                detail = if observation.original_exists {
                    "The quarantine entry is missing; the original path exists and may have been recreated."
                } else {
                    "The quarantine entry is missing and the original path is also absent. Inspect the quarantine directory before acting."
                }
                .into();
            } else if !valid_entry {
                status = QuarantineStatus::Inconsistent;
                detail = observation.error.clone().unwrap_or_else(|| {
                    "The quarantine entry is inaccessible, not a plain directory, or its identity does not match the journal."
                        .into()
                });
            } else if observation.original_exists {
                status = QuarantineStatus::Inconsistent;
                detail = "The quarantine entry is valid, but the original path exists. Restore would refuse to overwrite it.".into();
            } else {
                status = QuarantineStatus::Captured;
                can_restore = true;
                detail = if observation.modified_since_capture {
                    "Captured and identity-verified. The directory write time changed since capture; contents may have changed, but restore would not overwrite anything."
                } else {
                    "Captured and identity-verified; the original path is free."
                }
                .into();
            }
        }
        CleanupTargetOutcome::Restoring | CleanupTargetOutcome::RestoreInterrupted => {
            if valid_entry && !observation.original_exists {
                status = QuarantineStatus::Uncertain;
                can_restore = true;
                detail = "A restore was interrupted before the original path existed. The quarantine entry is intact and can be retried after confirmation.".into();
            } else if valid_entry {
                status = QuarantineStatus::Inconsistent;
                detail = "A restore was interrupted and both the quarantine entry and original path exist. Inspect before acting; restore would refuse to overwrite.".into();
            } else if !observation.exists
                && observation.original_exists
                && observation.original_identity_matches
            {
                status = QuarantineStatus::Restored;
                detail = "Recovered after an interrupted restore: the original path has the journal's identity and no quarantine entry remains. The journal outcome was not rewritten.".into();
            } else if !observation.exists && observation.original_exists {
                status = QuarantineStatus::Uncertain;
                detail = "A restore was interrupted; the original path exists but its identity does not match, and the quarantine entry is gone. Inspect both locations manually.".into();
            } else {
                status = QuarantineStatus::Uncertain;
                detail = "A restore was interrupted and the recorded paths do not reconcile. Inspect both locations manually.".into();
            }
        }
        CleanupTargetOutcome::VerificationFailed => {
            if valid_entry {
                status = QuarantineStatus::Inconsistent;
                detail = "The journal recorded a failed move, but a matching quarantine entry exists. Inspect it before acting.".into();
            } else {
                status = QuarantineStatus::Missing;
                detail = "The journal recorded a failed move and no matching quarantine entry was found.".into();
            }
        }
        _ => return None,
    }

    Some(QuarantineItem {
        operation_id: operation.id.clone(),
        operation_state: operation.state,
        operation_created_at_unix_ms: operation.created_at_unix_ms,
        operation_finished_at_unix_ms: operation.finished_at_unix_ms,
        path: target.path.clone(),
        kind: target.kind,
        identity: target.identity.clone(),
        logical_bytes: target.logical_bytes,
        allocated_bytes: target.allocated_bytes,
        quarantine_path: target.quarantine_path.clone(),
        outcome: target.outcome,
        note: target.note.clone(),
        captured_at_unix_ms: target.moved_at_unix_ms,
        restored_at_unix_ms: target.restored_at_unix_ms,
        risk: target.risk,
        confidence: target.confidence,
        evidence: target.evidence.clone(),
        impact: target.impact.clone(),
        regeneration: target.regeneration.clone(),
        limitations: target.limitations.clone(),
        status,
        detail,
        can_restore,
        last_verified_at_unix_ms: now_unix_ms,
        purge: None,
    })
}

pub fn summarize_quarantine(
    items: Vec<QuarantineItem>,
    unknown_entry_count: usize,
    generated_at_unix_ms: u64,
) -> QuarantineInventory {
    let count =
        |status: QuarantineStatus| items.iter().filter(|item| item.status == status).count();
    let captured_count = count(QuarantineStatus::Captured);
    // Totals are keyed by quarantine location so a duplicated journal record
    // cannot inflate the shown occupied space.
    let mut seen = BTreeSet::new();
    let mut captured_allocated_bytes = 0u64;
    let mut captured_logical_bytes = 0u64;
    for item in items
        .iter()
        .filter(|item| item.status == QuarantineStatus::Captured)
    {
        let key = item
            .quarantine_path
            .as_deref()
            .unwrap_or(&item.path)
            .to_ascii_lowercase();
        if seen.insert(key) {
            captured_allocated_bytes =
                captured_allocated_bytes.saturating_add(item.allocated_bytes);
            captured_logical_bytes =
                captured_logical_bytes.saturating_add(item.logical_bytes.unwrap_or(0));
        }
    }
    QuarantineInventory {
        generated_at_unix_ms,
        restored_count: count(QuarantineStatus::Restored),
        missing_count: count(QuarantineStatus::Missing),
        inconsistent_count: count(QuarantineStatus::Inconsistent),
        uncertain_count: count(QuarantineStatus::Uncertain),
        items,
        captured_count,
        captured_allocated_bytes,
        captured_logical_bytes,
        unknown_entry_count,
        limitations: vec![
            "Recorded sizes are scan-time estimates from the capture journal, not a live recursive measurement. Same-volume quarantine does not reclaim space.".into(),
            "Only journal-known entries are inspected. Unknown quarantine entries are counted, not opened or traversed.".into(),
            "Identity checks cover the directory object. Contents are not read or hashed; a changed write time is a warning, not proof of modification.".into(),
            "Last verification is the time of this inventory refresh, not continuous monitoring.".into(),
            "Restore is always a separate, explicitly confirmed action and refuses an existing original path.".into(),
        ],
        detail: (unknown_entry_count > 0).then(|| {
            format!(
                "{unknown_entry_count} unrecognised entr{} exist directly under the quarantine root; they were not inspected.",
                if unknown_entry_count == 1 { "y" } else { "ies" }
            )
        }),
    }
}

/// The only action Phase 2C can perform. Spelled out so future code cannot
/// quietly reuse this pipeline for deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupAction {
    MoveToQuarantine,
}

impl CleanupAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::MoveToQuarantine => "Move to quarantine",
        }
    }
}

const PROTECTED_COMPONENTS: &[&str] = &[
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "$recycle.bin",
    "system volume information",
    "recovery",
    "perflogs",
    "$winreagent",
    "config.msi",
    "msocache",
    "boot",
    "efi",
    "appdata",
    "documents",
    "desktop",
    "downloads",
    "pictures",
    "music",
    "videos",
    "onedrive",
    "saved games",
    "contacts",
    "favorites",
    "searches",
    "links",
    "3d objects",
    "my documents",
    "my pictures",
    "my music",
    "my videos",
    ".git",
];

/// Conservative textual check. It deliberately over-rejects rather than
/// risking a personal or protected location. The platform adapter additionally
/// checks reparse points and the actual volume type.
pub fn is_protected_cleanup_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lowered = trimmed.to_ascii_lowercase();
    let rest = lowered.strip_prefix("\\\\?\\").unwrap_or(&lowered);
    if rest.starts_with("unc\\") || rest.starts_with("\\\\") {
        return true;
    }
    let components: Vec<&str> = rest
        .split(['\\', '/'])
        .filter(|component| !component.is_empty())
        .collect();
    if components.len() <= 1 {
        return true;
    }
    if components.iter().any(|component| {
        PROTECTED_COMPONENTS
            .iter()
            .any(|protected| component == protected)
    }) {
        return true;
    }
    // `Users\<name>\source` is allowed; `Users\<name>` itself and the shell
    // folders beneath it are not.
    if let Some(users) = components
        .iter()
        .position(|component| *component == "users")
        && components.len() <= users + 2
    {
        return true;
    }
    false
}

pub fn validate_relative_cleanup_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("the path is empty".into());
    }
    if path.chars().count() > MAX_CLEANUP_PATH_CHARS {
        return Err(format!(
            "the path exceeds {MAX_CLEANUP_PATH_CHARS} characters"
        ));
    }
    if path.contains('\0') {
        return Err("the path contains a NUL character".into());
    }
    if path.starts_with('\\') || path.starts_with('/') {
        return Err("the path is absolute".into());
    }
    if path.contains(':') {
        return Err("the path contains a drive or stream separator".into());
    }
    for component in path.split(['\\', '/']) {
        if component.is_empty() || component == "." || component == ".." {
            return Err("the path contains an empty, current or parent component".into());
        }
        if component.ends_with(' ') || component.ends_with('.') {
            return Err("the path contains a component Windows would normalize".into());
        }
    }
    Ok(())
}

pub fn allowlisted_cleanup_kind(
    candidate: &StorageCandidate,
) -> Result<CleanupTargetKind, CleanupBlockReason> {
    let kind = match candidate.kind.as_str() {
        "rust_target" => CleanupTargetKind::RustTarget,
        "node_modules" => CleanupTargetKind::NodeModules,
        _ => return Err(CleanupBlockReason::NotAllowlisted),
    };
    let name = candidate.path.rsplit(['\\', '/']).next().unwrap_or("");
    if !name.eq_ignore_ascii_case(kind.expected_name()) {
        return Err(CleanupBlockReason::NameMismatch);
    }
    if candidate.classification.risk != CandidateRisk::LikelyRegenerable
        || candidate.classification.confidence == Confidence::Low
        || candidate.classification.requires_manual_review
    {
        return Err(CleanupBlockReason::InsufficientEvidence);
    }
    if candidate.incomplete || candidate.link_tracking_limited {
        return Err(CleanupBlockReason::IncompleteEvidence);
    }
    if candidate.identity.is_none() {
        return Err(CleanupBlockReason::MissingIdentity);
    }
    Ok(kind)
}

/// Apply every policy gate to one candidate. This is the single decision point
/// used by both preview and execution.
pub fn evaluate_cleanup_target(
    candidate: &StorageCandidate,
    scan_root: &str,
    observation: &CleanupObservation,
) -> CleanupEligibility {
    let result = |reason: CleanupBlockReason, note: String| CleanupEligibility {
        ready: reason == CleanupBlockReason::Ready,
        reason,
        note,
        observed_logical_bytes: observation.observed_logical_bytes,
        observed_allocated_bytes: observation.observed_allocated_bytes,
        size_check_complete: observation.size_check_complete,
    };

    if let Err(reason) = allowlisted_cleanup_kind(candidate) {
        return result(reason, reason.label().into());
    }
    if let Err(error) = validate_relative_cleanup_path(&candidate.path) {
        return result(CleanupBlockReason::NotAllowlisted, error);
    }
    if is_protected_cleanup_path(&format!(
        "{}\\{}",
        scan_root.trim_end_matches(['\\', '/']),
        candidate.path
    )) {
        return result(
            CleanupBlockReason::ProtectedPath,
            "The path is inside a protected, system or personal location.".into(),
        );
    }
    if !observation.exists {
        return result(
            CleanupBlockReason::Missing,
            "The path no longer exists.".into(),
        );
    }
    if !observation.accessible {
        return result(
            CleanupBlockReason::Inaccessible,
            "The path could not be opened with delete access.".into(),
        );
    }
    if observation.is_reparse_point {
        return result(
            CleanupBlockReason::ReparsePoint,
            "The candidate is a symbolic link, junction or reparse point.".into(),
        );
    }
    if observation.parent_reparse {
        return result(
            CleanupBlockReason::ParentReparsePoint,
            "An ancestor is a symbolic link, junction or reparse point.".into(),
        );
    }
    if !observation.is_directory {
        return result(
            CleanupBlockReason::NotDirectory,
            "Only directory artifacts are supported.".into(),
        );
    }
    if observation.outside_root {
        return result(
            CleanupBlockReason::OutsideScanRoot,
            "The candidate is outside the scanned folder.".into(),
        );
    }
    if observation.remote_volume {
        return result(
            CleanupBlockReason::NetworkVolume,
            "Network volumes are not cleanup targets.".into(),
        );
    }
    if observation.locked {
        return result(
            CleanupBlockReason::Locked,
            "The filesystem denied delete access; a process may be using this directory.".into(),
        );
    }
    if !observation.marker_present || !observation.marker_regular || observation.marker_reparse {
        let kind = allowlisted_cleanup_kind(candidate).expect("allowlist was checked");
        return result(
            CleanupBlockReason::MissingMarker,
            format!(
                "The sibling {} project marker is missing, unreadable or not a regular file.",
                kind.marker()
            ),
        );
    }
    if !observation.recovery_same_volume {
        return result(
            CleanupBlockReason::RecoveryUnavailable,
            "The quarantine is not on the same volume, so an atomic recoverable move cannot be verified.".into(),
        );
    }
    match (&candidate.identity, &observation.identity) {
        (Some(expected), Some(observed)) if expected == observed => {}
        (Some(_), Some(_)) => {
            return result(
                CleanupBlockReason::IdentityChanged,
                "The filesystem identity changed; this is not the scanned directory.".into(),
            );
        }
        _ => {
            return result(
                CleanupBlockReason::MissingIdentity,
                "Filesystem identity was unavailable for one side of the check.".into(),
            );
        }
    }

    if observation.size_check_complete {
        let expected = candidate.allocated_bytes.unwrap_or(candidate.logical_bytes);
        let observed = observation
            .observed_allocated_bytes
            .unwrap_or(observation.observed_logical_bytes);
        let delta = expected.abs_diff(observed);
        let threshold =
            (expected * CLEANUP_RECLAIM_DELTA_PERCENT / 100).max(CLEANUP_RECLAIM_DELTA_BYTES);
        if delta > threshold {
            return result(
                CleanupBlockReason::ChangedSincePreview,
                format!(
                    "Observed size changed by {delta} bytes since the scan; prepare a fresh preview."
                ),
            );
        }
    }

    result(
        CleanupBlockReason::Ready,
        observation.note.clone().unwrap_or_else(|| {
            if observation.size_check_complete {
                "Identity, project marker, reparse state, size and same-volume recovery verified."
                    .into()
            } else {
                "Identity, project marker, reparse state and same-volume recovery verified; the bounded size recheck was incomplete."
                    .into()
            }
        }),
    )
}

pub fn build_cleanup_preview(
    scan: &ScanResult,
    selected_paths: &[String],
    observations: &BTreeMap<String, CleanupObservation>,
    input: &CleanupPreviewInput,
) -> Result<CleanupPreview, String> {
    if input.preview_id.is_empty() || input.preview_id.len() > 128 {
        return Err("the preview identifier is invalid".into());
    }
    if selected_paths.is_empty() {
        return Err("select at least one candidate for cleanup review".into());
    }
    if selected_paths.len() > MAX_CLEANUP_TARGETS {
        return Err(format!(
            "at most {MAX_CLEANUP_TARGETS} cleanup targets can be reviewed at once"
        ));
    }
    if input.recovery.method.trim().is_empty() {
        return Err("the recovery method is not described".into());
    }

    let by_path: BTreeMap<&str, &StorageCandidate> = scan
        .candidates
        .iter()
        .map(|candidate| (candidate.path.as_str(), candidate))
        .collect();
    let mut seen = BTreeSet::new();
    for path in selected_paths {
        if !seen.insert(path.as_str()) {
            return Err(format!("'{path}' was selected more than once"));
        }
        if !by_path.contains_key(path.as_str()) {
            return Err(format!("'{path}' is not a candidate from this scan"));
        }
    }
    for (index, path) in selected_paths.iter().enumerate() {
        for other in &selected_paths[index + 1..] {
            if is_within(path, other) || is_within(other, path) {
                return Err(format!(
                    "'{path}' and '{other}' overlap; select only one of them"
                ));
            }
        }
    }

    let mut targets = Vec::new();
    let mut blocked = Vec::new();
    let mut warnings = Vec::new();
    let mut hard_linked = 0u64;
    for path in selected_paths {
        let candidate = by_path
            .get(path.as_str())
            .copied()
            .ok_or_else(|| format!("'{path}' disappeared from the scan result"))?;
        let kind = allowlisted_cleanup_kind(candidate).ok();
        let observation = observations.get(path.as_str()).cloned().unwrap_or_default();
        let eligibility = if observations.contains_key(path.as_str()) {
            evaluate_cleanup_target(candidate, &scan.root, &observation)
        } else {
            CleanupEligibility {
                ready: false,
                reason: CleanupBlockReason::NotChecked,
                note: "The candidate was not checked by the platform adapter.".into(),
                observed_logical_bytes: 0,
                observed_allocated_bytes: None,
                size_check_complete: false,
            }
        };
        if !eligibility.ready {
            blocked.push(CleanupBlockedTarget {
                path: path.clone(),
                kind,
                reason: eligibility.reason,
                note: eligibility.note,
            });
            continue;
        }
        let kind = kind.expect("a ready candidate has an allowlisted kind");
        let identity = candidate
            .identity
            .clone()
            .expect("a ready candidate has an identity");
        let allocated = candidate.allocated_bytes.unwrap_or(candidate.logical_bytes);
        hard_linked = hard_linked.saturating_add(candidate.linked_files);
        targets.push(CleanupPreviewTarget {
            path: candidate.path.clone(),
            kind,
            identity,
            logical_bytes: candidate.logical_bytes,
            allocated_bytes: allocated,
            observed_logical_bytes: eligibility.observed_logical_bytes,
            observed_allocated_bytes: eligibility.observed_allocated_bytes,
            size_check_complete: eligibility.size_check_complete,
            confidence: candidate.classification.confidence,
            risk: candidate.classification.risk,
            evidence: candidate.classification.reason.clone(),
            impact: candidate.classification.impact.clone(),
            regeneration: candidate.classification.regeneration.clone(),
            limitations: candidate.classification.limitations.clone(),
            hard_linked_files: candidate.linked_files,
        });
    }

    if !scan.complete {
        warnings.push(format!(
            "The scan is not complete ({:?}); unrelated folders were not examined, and the preview only covers selected candidates.",
            scan.termination
        ));
    }
    if scan.link_tracking_limited {
        warnings.push(
            "Hard-link tracking reached its limit; sizes may overstate unique storage.".into(),
        );
    }
    if hard_linked > 0 {
        warnings.push(format!(
            "{hard_linked} hard-linked file(s) are inside the selected candidates; moving the directory does not free their shared storage."
        ));
    }
    if targets.iter().any(|target| !target.size_check_complete) {
        warnings.push(
            "A bounded size recheck did not complete for at least one target; identity and project evidence were still verified."
                .into(),
        );
    }
    if targets
        .iter()
        .any(|target| target.observed_allocated_bytes.is_none())
    {
        warnings.push(
            "Allocated size was unavailable for at least one target; logical size is the ceiling."
                .into(),
        );
    }
    if targets.is_empty() {
        warnings.push("No selected candidate passed the allowlist and preflight checks.".into());
    }

    let estimated_reclaim_bytes = targets.iter().fold(0u64, |sum, target| {
        sum.saturating_add(target.allocated_bytes)
    });
    let preview = CleanupPreview {
        schema_version: CLEANUP_PREVIEW_SCHEMA_VERSION,
        preview_id: input.preview_id.clone(),
        created_at_unix_ms: input.created_at_unix_ms,
        expires_at_unix_ms: input
            .created_at_unix_ms
            .saturating_add(CLEANUP_PREVIEW_TTL_MS),
        scan_root: scan.root.clone(),
        scan_finished_at_unix_ms: scan.finished_at_unix_ms,
        scan_complete: scan.complete,
        targets,
        blocked,
        estimated_reclaim_bytes,
        warnings,
        limitations: vec![
            "This is a same-volume move, not deletion. The files remain on disk in the local quarantine and can be restored.".into(),
            "Space is not reclaimed until the quarantine is emptied; Phase 2C has no automatic purge or permanent-delete action.".into(),
            "The destination is never overwritten, and locked files are not forced.".into(),
            "A preview expires after two minutes and can be used for one operation only; exported plans cannot authorize it.".into(),
            "Regeneration is likely for the allowlisted artifacts but is not guaranteed; reinstall time and network access may be required.".into(),
            "No process is terminated to make cleanup succeed.".into(),
        ],
        recovery: input.recovery.clone(),
    };
    validate_cleanup_preview(&preview)?;
    Ok(preview)
}

fn validate_cleanup_preview(preview: &CleanupPreview) -> Result<(), String> {
    if preview.schema_version != CLEANUP_PREVIEW_SCHEMA_VERSION {
        return Err("the cleanup preview has an unsupported schema".into());
    }
    if preview.targets.len() > MAX_CLEANUP_TARGETS {
        return Err("the cleanup preview has too many targets".into());
    }
    if preview.expires_at_unix_ms <= preview.created_at_unix_ms {
        return Err("the cleanup preview has an invalid lifetime".into());
    }
    let mut seen = BTreeSet::new();
    for target in &preview.targets {
        validate_relative_cleanup_path(&target.path)?;
        if !seen.insert(target.path.as_str()) {
            return Err(format!("'{}' appears twice in the preview", target.path));
        }
        if !target
            .path
            .rsplit(['\\', '/'])
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case(target.kind.expected_name()))
        {
            return Err(format!(
                "'{}' does not match the allowlisted artifact name",
                target.path
            ));
        }
        if target.identity.file_id.is_empty() || target.identity.file_id.len() > 32 {
            return Err(format!("'{}' has an invalid identity", target.path));
        }
    }
    for blocked in &preview.blocked {
        validate_relative_cleanup_path(&blocked.path)?;
    }
    Ok(())
}

/// Redeem a preview exactly once. The shell keeps the issued preview
/// separately; this function validates the request that is about to execute.
pub fn validate_cleanup_redeem(
    preview: &CleanupPreview,
    preview_id: &str,
    confirmed: bool,
    now_unix_ms: u64,
    scan_root: &str,
    scan_finished_at_unix_ms: u64,
) -> Result<(), CleanupBlockReason> {
    if !confirmed {
        return Err(CleanupBlockReason::NotChecked);
    }
    if preview.preview_id != preview_id {
        return Err(CleanupBlockReason::ScanMismatch);
    }
    if now_unix_ms > preview.expires_at_unix_ms {
        return Err(CleanupBlockReason::PreviewExpired);
    }
    if preview.scan_root != scan_root
        || preview.scan_finished_at_unix_ms != scan_finished_at_unix_ms
    {
        return Err(CleanupBlockReason::ScanMismatch);
    }
    if preview.targets.is_empty() {
        return Err(CleanupBlockReason::NotChecked);
    }
    Ok(())
}

pub fn journal_to_json(journal: &CleanupJournal) -> Result<Vec<u8>, String> {
    validate_journal(journal)?;
    serde_json::to_vec_pretty(journal)
        .map_err(|error| format!("could not serialize the audit journal: {error}"))
}

pub fn journal_from_json(json: &str) -> Result<CleanupJournal, String> {
    if json.len() > MAX_CLEANUP_JOURNAL_BYTES {
        return Err("the audit journal exceeds its size limit".into());
    }
    let journal: CleanupJournal = serde_json::from_str(json)
        .map_err(|error| format!("the audit journal is not valid schema 1 JSON: {error}"))?;
    validate_journal(&journal)?;
    Ok(journal)
}

pub fn validate_journal(journal: &CleanupJournal) -> Result<(), String> {
    if journal.schema_version != CLEANUP_JOURNAL_SCHEMA_VERSION {
        return Err(format!(
            "unsupported audit journal schema {} (expected {CLEANUP_JOURNAL_SCHEMA_VERSION})",
            journal.schema_version
        ));
    }
    if journal.operations.len() > MAX_CLEANUP_OPERATIONS {
        return Err(format!(
            "the audit journal has more than {MAX_CLEANUP_OPERATIONS} operations"
        ));
    }
    let mut ids = BTreeSet::new();
    for operation in &journal.operations {
        if operation.id.is_empty() || operation.id.len() > 128 {
            return Err("an audit operation has an invalid identifier".into());
        }
        if !ids.insert(operation.id.as_str()) {
            return Err(format!("audit operation '{}' appears twice", operation.id));
        }
        if operation.scan_root.is_empty()
            || operation.scan_root.chars().count() > MAX_CLEANUP_PATH_CHARS
        {
            return Err(format!(
                "operation '{}' has an invalid scan root",
                operation.id
            ));
        }
        if operation.recovery_root.is_empty()
            || operation.recovery_root.chars().count() > MAX_CLEANUP_PATH_CHARS
        {
            return Err(format!(
                "operation '{}' has an invalid recovery root",
                operation.id
            ));
        }
        if operation.targets.len() > MAX_CLEANUP_TARGETS {
            return Err(format!("operation '{}' has too many targets", operation.id));
        }
        if operation
            .note
            .as_ref()
            .is_some_and(|note| note.chars().count() > MAX_CLEANUP_NOTE_CHARS)
        {
            return Err(format!(
                "operation '{}' has an oversized note",
                operation.id
            ));
        }
        let mut paths = BTreeSet::new();
        for target in &operation.targets {
            validate_relative_cleanup_path(&target.path)?;
            if !paths.insert(target.path.as_str()) {
                return Err(format!(
                    "operation '{}' lists '{}' twice",
                    operation.id, target.path
                ));
            }
            if target.identity.file_id.is_empty() || target.identity.file_id.len() > 32 {
                return Err(format!(
                    "operation '{}' has an invalid identity for '{}'",
                    operation.id, target.path
                ));
            }
            if target.note.chars().count() > MAX_CLEANUP_NOTE_CHARS {
                return Err(format!(
                    "operation '{}' has an oversized note for '{}'",
                    operation.id, target.path
                ));
            }
            for (field, value) in [
                ("evidence", target.evidence.as_ref()),
                ("impact", target.impact.as_ref()),
                ("regeneration", target.regeneration.as_ref()),
                ("limitations", target.limitations.as_ref()),
            ] {
                if value.is_some_and(|value| value.chars().count() > MAX_CLEANUP_NOTE_CHARS) {
                    return Err(format!(
                        "operation '{}' has oversized {field} metadata for '{}'",
                        operation.id, target.path
                    ));
                }
            }
            if target
                .quarantine_path
                .as_ref()
                .is_some_and(|path| path.chars().count() > MAX_CLEANUP_PATH_CHARS)
            {
                return Err(format!(
                    "operation '{}' has an oversized quarantine path for '{}'",
                    operation.id, target.path
                ));
            }
            let needs_quarantine = matches!(
                target.outcome,
                CleanupTargetOutcome::Moving
                    | CleanupTargetOutcome::Moved
                    | CleanupTargetOutcome::Restoring
                    | CleanupTargetOutcome::Restored
                    | CleanupTargetOutcome::RestoreInterrupted
            );
            if needs_quarantine && target.quarantine_path.is_none() {
                return Err(format!(
                    "operation '{}' has a missing quarantine path for '{}'",
                    operation.id, target.path
                ));
            }
        }
        if operation.state.is_terminal() && operation.finished_at_unix_ms.is_none() {
            return Err(format!(
                "terminal operation '{}' has no finish time",
                operation.id
            ));
        }
    }
    Ok(())
}

/// Mark non-terminal operations from a previous process as interrupted. A
/// `Moving` target is left for the platform reconciliation step, which checks
/// the recorded quarantine path and identity before changing the outcome.
pub fn reconcile_interrupted_journal(journal: &mut CleanupJournal, now_unix_ms: u64) -> bool {
    let mut changed = false;
    for operation in &mut journal.operations {
        if matches!(
            operation.state,
            CleanupOperationState::Running | CleanupOperationState::Restoring
        ) {
            let was_restoring = operation.state == CleanupOperationState::Restoring;
            operation.state = CleanupOperationState::Interrupted;
            operation.finished_at_unix_ms = Some(now_unix_ms);
            operation.note = Some(if was_restoring {
                "The application stopped while a restore was in progress; the original and quarantine paths must be inspected.".into()
            } else {
                "The application stopped while this operation was in progress. Moved targets remain in quarantine; verify before acting.".into()
            });
            changed = true;
        }
        for target in &mut operation.targets {
            if target.outcome == CleanupTargetOutcome::Restoring {
                target.outcome = CleanupTargetOutcome::RestoreInterrupted;
                target.note = "The application stopped while a restore was in progress; the original and quarantine paths must be inspected.".into();
                changed = true;
            }
        }
    }
    changed
}

/// Keep the journal bounded without discarding a record that still points at
/// recoverable files. Returns false when no safe slot can be made.
pub fn prune_journal(journal: &mut CleanupJournal) -> bool {
    while journal.operations.len() >= MAX_CLEANUP_OPERATIONS {
        let candidate = journal.operations.iter().position(|operation| {
            operation.state.is_terminal() && !operation.has_recoverable_targets()
        });
        let Some(index) = candidate else {
            return false;
        };
        journal.operations.remove(index);
    }
    true
}

fn is_within(path: &str, ancestor: &str) -> bool {
    let prefix = format!(
        "{}\\",
        ancestor.trim_end_matches(['\\', '/']).to_ascii_lowercase()
    );
    let path = path.to_ascii_lowercase();
    path.len() > ancestor.len() && path.starts_with(&prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Classification, RegenerationEffort, ScanState, ScanTermination};
    use crate::storage::{FolderSize, ScanResult};

    fn candidate(path: &str, kind: &str) -> StorageCandidate {
        StorageCandidate {
            path: path.into(),
            kind: kind.into(),
            logical_bytes: 40 * 1024 * 1024,
            allocated_bytes: Some(42 * 1024 * 1024),
            files: 100,
            modified_at_unix_ms: None,
            identity: Some(FileIdentity::from_u64(7, 0x1234)),
            incomplete: false,
            linked_files: 0,
            link_tracking_limited: false,
            classification: Classification {
                risk: CandidateRisk::LikelyRegenerable,
                confidence: Confidence::Medium,
                reason: "A build directory alongside a Rust manifest".into(),
                limitations: "Point-in-time.".into(),
                impact: "Rebuild is expensive.".into(),
                regeneration: "cargo build".into(),
                regeneration_effort: RegenerationEffort::Expensive,
                requires_manual_review: false,
            },
        }
    }

    fn observation() -> CleanupObservation {
        CleanupObservation {
            exists: true,
            is_directory: true,
            accessible: true,
            identity: Some(FileIdentity::from_u64(7, 0x1234)),
            observed_logical_bytes: 40 * 1024 * 1024,
            observed_allocated_bytes: Some(42 * 1024 * 1024),
            marker_present: true,
            marker_regular: true,
            recovery_same_volume: true,
            size_check_complete: true,
            ..CleanupObservation::default()
        }
    }

    fn scan() -> ScanResult {
        ScanResult {
            root: "C:\\dev\\project".into(),
            state: ScanState::Complete,
            termination: ScanTermination::Completed,
            complete: true,
            started_at_unix_ms: 1,
            finished_at_unix_ms: 2,
            duration_ms: 1,
            limits: Default::default(),
            root_identity: Some(FileIdentity::from_u64(7, 99)),
            volume: None,
            files_examined: 10,
            directories_examined: 2,
            logical_bytes: 100,
            allocated_bytes: 100,
            unknown_allocation_files: 0,
            duplicate_links: 0,
            skipped_reparse: 0,
            skipped_cloud: 0,
            inaccessible: 0,
            disappeared: 0,
            truncated: false,
            link_tracking_limited: false,
            issues: Vec::new(),
            folders: vec![FolderSize {
                path: "target".into(),
                parent: Some(String::new()),
                logical_bytes: 1,
                allocated_bytes: 1,
                incomplete: false,
            }],
            files: Vec::new(),
            categories: Vec::new(),
            candidates: vec![candidate("target", "rust_target")],
        }
    }

    fn preview_input() -> CleanupPreviewInput {
        CleanupPreviewInput {
            preview_id: "preview-1".into(),
            created_at_unix_ms: 10_000,
            recovery: CleanupRecoveryInfo {
                method: "Same-volume quarantine".into(),
                location: "C:\\Users\\test\\AppData\\Local\\SystemDoctor\\quarantine".into(),
                automatic_purge: false,
                note: "Restore is available until the quarantine is removed.".into(),
            },
        }
    }

    #[test]
    fn only_strong_rust_and_node_candidates_are_allowlisted() {
        assert_eq!(
            allowlisted_cleanup_kind(&candidate("target", "rust_target")),
            Ok(CleanupTargetKind::RustTarget)
        );
        assert_eq!(
            allowlisted_cleanup_kind(&candidate("node_modules", "node_modules")),
            Ok(CleanupTargetKind::NodeModules)
        );
        assert_eq!(
            allowlisted_cleanup_kind(&candidate("build", "rust_target")),
            Err(CleanupBlockReason::NameMismatch)
        );
        assert_eq!(
            allowlisted_cleanup_kind(&candidate("dist", "build_output")),
            Err(CleanupBlockReason::NotAllowlisted)
        );
        let mut weak = candidate("target", "rust_target");
        weak.classification.confidence = Confidence::Low;
        assert_eq!(
            allowlisted_cleanup_kind(&weak),
            Err(CleanupBlockReason::InsufficientEvidence)
        );
        weak.classification.confidence = Confidence::Medium;
        weak.classification.requires_manual_review = true;
        assert_eq!(
            allowlisted_cleanup_kind(&weak),
            Err(CleanupBlockReason::InsufficientEvidence)
        );
    }

    #[test]
    fn complete_evidence_is_required() {
        let mut incomplete = candidate("target", "rust_target");
        incomplete.incomplete = true;
        assert_eq!(
            allowlisted_cleanup_kind(&incomplete),
            Err(CleanupBlockReason::IncompleteEvidence)
        );
        let mut no_identity = candidate("target", "rust_target");
        no_identity.identity = None;
        assert_eq!(
            allowlisted_cleanup_kind(&no_identity),
            Err(CleanupBlockReason::MissingIdentity)
        );
    }

    #[test]
    fn protected_paths_are_rejected_textually() {
        for path in [
            "C:\\Windows\\temp\\target",
            "C:\\Program Files\\App\\node_modules",
            "C:\\Users\\me\\Documents\\project\\target",
            "C:\\Users\\me",
            "C:\\Users\\me\\AppData\\Local\\project\\node_modules",
            "C:\\Users\\me\\Desktop\\project\\target",
            "C:\\dev\\project\\.git\\node_modules",
            "C:\\$Recycle.Bin\\x\\target",
            "\\\\server\\share\\target",
            "C:\\",
        ] {
            assert!(
                is_protected_cleanup_path(path),
                "{path} should be protected"
            );
        }
        for path in [
            "C:\\dev\\project\\target",
            "D:\\source\\repos\\app\\node_modules",
            "C:\\Users\\me\\source\\repos\\app\\target",
        ] {
            assert!(!is_protected_cleanup_path(path), "{path} should be allowed");
        }
    }

    #[test]
    fn relative_path_validation_rejects_escapes() {
        assert!(validate_relative_cleanup_path("project\\target").is_ok());
        for path in [
            "",
            "\\absolute",
            "C:\\absolute",
            "a\\..\\b",
            "a\\\\b",
            "a\\.",
            "a\\b ",
            "a\\b.",
        ] {
            assert!(validate_relative_cleanup_path(path).is_err(), "{path}");
        }
    }

    #[test]
    fn a_ready_target_passes_every_gate() {
        let eligibility = evaluate_cleanup_target(
            &candidate("target", "rust_target"),
            "C:\\dev\\project",
            &observation(),
        );
        assert!(eligibility.ready);
        assert_eq!(eligibility.reason, CleanupBlockReason::Ready);
    }

    #[test]
    fn reparse_marker_lock_and_recovery_gates_block_individually() {
        let base = candidate("target", "rust_target");
        let cases = [
            (
                CleanupObservation {
                    is_reparse_point: true,
                    ..observation()
                },
                CleanupBlockReason::ReparsePoint,
            ),
            (
                CleanupObservation {
                    parent_reparse: true,
                    ..observation()
                },
                CleanupBlockReason::ParentReparsePoint,
            ),
            (
                CleanupObservation {
                    marker_present: false,
                    ..observation()
                },
                CleanupBlockReason::MissingMarker,
            ),
            (
                CleanupObservation {
                    marker_reparse: true,
                    ..observation()
                },
                CleanupBlockReason::MissingMarker,
            ),
            (
                CleanupObservation {
                    locked: true,
                    ..observation()
                },
                CleanupBlockReason::Locked,
            ),
            (
                CleanupObservation {
                    recovery_same_volume: false,
                    ..observation()
                },
                CleanupBlockReason::RecoveryUnavailable,
            ),
            (
                CleanupObservation {
                    remote_volume: true,
                    ..observation()
                },
                CleanupBlockReason::NetworkVolume,
            ),
            (
                CleanupObservation {
                    identity: Some(FileIdentity::from_u64(7, 999)),
                    ..observation()
                },
                CleanupBlockReason::IdentityChanged,
            ),
            (
                CleanupObservation {
                    observed_allocated_bytes: Some(100 * 1024 * 1024),
                    ..observation()
                },
                CleanupBlockReason::ChangedSincePreview,
            ),
        ];
        for (observation, expected) in cases {
            let eligibility = evaluate_cleanup_target(&base, "C:\\dev\\project", &observation);
            assert_eq!(eligibility.reason, expected);
            assert!(!eligibility.ready);
        }
    }

    #[test]
    fn size_change_inside_five_percent_is_tolerated() {
        let mut observation = observation();
        observation.observed_allocated_bytes = Some(43 * 1024 * 1024);
        let eligibility = evaluate_cleanup_target(
            &candidate("target", "rust_target"),
            "C:\\dev\\project",
            &observation,
        );
        assert!(eligibility.ready);
    }

    #[test]
    fn preview_requires_scan_candidates_and_rejects_overlap() {
        let scan = scan();
        let mut observations = BTreeMap::new();
        observations.insert("target".into(), observation());
        let preview =
            build_cleanup_preview(&scan, &["target".into()], &observations, &preview_input())
                .expect("preview");
        assert_eq!(preview.targets.len(), 1);
        assert_eq!(preview.estimated_reclaim_bytes, 42 * 1024 * 1024);

        assert!(
            build_cleanup_preview(&scan, &["missing".into()], &observations, &preview_input())
                .is_err()
        );
        assert!(
            build_cleanup_preview(
                &scan,
                &["target".into(), "target".into()],
                &observations,
                &preview_input()
            )
            .is_err()
        );
    }

    #[test]
    fn preview_blocks_unsafe_candidate_instead_of_silently_dropping_it() {
        let scan = scan();
        let observations = BTreeMap::new();
        let preview =
            build_cleanup_preview(&scan, &["target".into()], &observations, &preview_input())
                .expect("preview");
        assert!(preview.targets.is_empty());
        assert_eq!(preview.blocked.len(), 1);
        assert_eq!(preview.blocked[0].reason, CleanupBlockReason::NotChecked);
        assert!(
            preview
                .warnings
                .iter()
                .any(|warning| warning.contains("No selected"))
        );
    }

    #[test]
    fn preview_is_one_shot_and_bound_to_the_scan() {
        let scan = scan();
        let mut observations = BTreeMap::new();
        observations.insert("target".into(), observation());
        let preview =
            build_cleanup_preview(&scan, &["target".into()], &observations, &preview_input())
                .expect("preview");
        assert_eq!(
            validate_cleanup_redeem(&preview, "preview-1", true, 20_000, &scan.root, 2),
            Ok(())
        );
        assert_eq!(
            validate_cleanup_redeem(&preview, "other", true, 20_000, &scan.root, 2),
            Err(CleanupBlockReason::ScanMismatch)
        );
        assert_eq!(
            validate_cleanup_redeem(&preview, "preview-1", true, 20_000, "C:\\other", 2),
            Err(CleanupBlockReason::ScanMismatch)
        );
        assert_eq!(
            validate_cleanup_redeem(&preview, "preview-1", false, 20_000, &scan.root, 2),
            Err(CleanupBlockReason::NotChecked)
        );
        assert_eq!(
            validate_cleanup_redeem(&preview, "preview-1", true, 999_999, &scan.root, 2),
            Err(CleanupBlockReason::PreviewExpired)
        );
    }

    #[test]
    fn quarantine_inventory_classifies_captured_missing_and_ambiguous_entries() {
        let mut operation = operation();
        let target = operation.targets[0].clone();
        let captured = QuarantineObservation {
            exists: true,
            accessible: true,
            is_directory: true,
            identity_matches: true,
            ..QuarantineObservation::default()
        };
        let item = classify_quarantine_target(&operation, &target, &captured, 50).unwrap();
        assert_eq!(item.status, QuarantineStatus::Captured);
        assert!(item.can_restore);
        assert_eq!(item.allocated_bytes, 42 * 1024 * 1024);

        let missing =
            classify_quarantine_target(&operation, &target, &QuarantineObservation::default(), 51)
                .unwrap();
        assert_eq!(missing.status, QuarantineStatus::Missing);
        assert!(!missing.can_restore);

        let collision = classify_quarantine_target(
            &operation,
            &target,
            &QuarantineObservation {
                original_exists: true,
                ..captured.clone()
            },
            52,
        )
        .unwrap();
        assert_eq!(collision.status, QuarantineStatus::Inconsistent);
        assert!(!collision.can_restore);

        let mismatch = classify_quarantine_target(
            &operation,
            &target,
            &QuarantineObservation {
                identity_matches: false,
                error: Some("identity mismatch".into()),
                ..captured.clone()
            },
            53,
        )
        .unwrap();
        assert_eq!(mismatch.status, QuarantineStatus::Inconsistent);
        assert!(!mismatch.can_restore);

        operation.targets[0].outcome = CleanupTargetOutcome::Pending;
        assert!(
            classify_quarantine_target(&operation, &operation.targets[0], &captured, 54).is_none()
        );
    }

    #[test]
    fn quarantine_inventory_handles_restore_states_and_totals() {
        let operation = operation();
        let mut target = operation.targets[0].clone();
        target.outcome = CleanupTargetOutcome::Restored;
        let restored = classify_quarantine_target(
            &operation,
            &target,
            &QuarantineObservation {
                original_exists: true,
                ..QuarantineObservation::default()
            },
            60,
        )
        .unwrap();
        assert_eq!(restored.status, QuarantineStatus::Restored);
        assert!(!restored.can_restore);

        target.outcome = CleanupTargetOutcome::RestoreInterrupted;
        let interrupted = classify_quarantine_target(
            &operation,
            &target,
            &QuarantineObservation {
                exists: true,
                accessible: true,
                is_directory: true,
                identity_matches: true,
                ..QuarantineObservation::default()
            },
            61,
        )
        .unwrap();
        assert_eq!(interrupted.status, QuarantineStatus::Uncertain);
        assert!(interrupted.can_restore);

        target.outcome = CleanupTargetOutcome::Moved;
        let modified = classify_quarantine_target(
            &operation,
            &target,
            &QuarantineObservation {
                exists: true,
                accessible: true,
                is_directory: true,
                identity_matches: true,
                modified_since_capture: true,
                ..QuarantineObservation::default()
            },
            62,
        )
        .unwrap();
        assert_eq!(modified.status, QuarantineStatus::Captured);
        assert!(modified.detail.contains("write time changed"));

        let inventory = summarize_quarantine(vec![restored, interrupted, modified], 2, 63);
        assert_eq!(inventory.restored_count, 1);
        assert_eq!(inventory.uncertain_count, 1);
        assert_eq!(inventory.captured_count, 1);
        assert_eq!(inventory.captured_allocated_bytes, 42 * 1024 * 1024);
        assert_eq!(inventory.unknown_entry_count, 2);
        assert!(
            inventory
                .detail
                .as_deref()
                .unwrap()
                .contains("2 unrecognised")
        );
    }

    #[test]
    fn interrupted_restore_is_recovered_only_with_matching_original_identity() {
        let operation = operation();
        let mut target = operation.targets[0].clone();
        target.outcome = CleanupTargetOutcome::RestoreInterrupted;
        let incomplete = QuarantineObservation {
            original_exists: true,
            ..QuarantineObservation::default()
        };
        let item = classify_quarantine_target(&operation, &target, &incomplete, 65).unwrap();
        assert_eq!(item.status, QuarantineStatus::Uncertain);

        let recovered = QuarantineObservation {
            original_exists: true,
            original_identity_matches: true,
            ..QuarantineObservation::default()
        };
        let item = classify_quarantine_target(&operation, &target, &recovered, 66).unwrap();
        assert_eq!(item.status, QuarantineStatus::Restored);
        assert!(!item.can_restore);
        assert!(
            item.detail
                .contains("Recovered after an interrupted restore")
        );
    }

    #[test]
    fn duplicate_journal_records_do_not_inflate_quarantine_space() {
        let operation = operation();
        let item = classify_quarantine_target(
            &operation,
            &operation.targets[0],
            &QuarantineObservation {
                exists: true,
                accessible: true,
                is_directory: true,
                identity_matches: true,
                ..QuarantineObservation::default()
            },
            70,
        )
        .unwrap();
        let mut duplicate = item.clone();
        duplicate.quarantine_path = item
            .quarantine_path
            .as_ref()
            .map(|path| path.to_uppercase());
        let inventory = summarize_quarantine(vec![item.clone(), duplicate, item], 0, 71);
        assert_eq!(inventory.captured_count, 3);
        assert_eq!(inventory.captured_allocated_bytes, 42 * 1024 * 1024);
        assert_eq!(inventory.captured_logical_bytes, 40 * 1024 * 1024);
    }

    #[test]
    fn journal_round_trips_and_rejects_unknown_fields() {
        let mut journal = CleanupJournal::default();
        journal.operations.push(operation());
        let json = String::from_utf8(journal_to_json(&journal).expect("serialize"))
            .expect("utf-8 journal");
        let parsed = journal_from_json(&json).expect("parse");
        assert_eq!(parsed.operations.len(), 1);
        let tampered = json.replace("\"state\"", "\"unexpected\": true, \"state\"");
        assert!(journal_from_json(&tampered).is_err());
    }

    #[test]
    fn interrupted_operations_and_restores_are_never_reported_successful() {
        let mut journal = CleanupJournal::default();
        let mut operation = operation();
        operation.state = CleanupOperationState::Running;
        operation.finished_at_unix_ms = None;
        operation.targets[0].outcome = CleanupTargetOutcome::Restoring;
        journal.operations.push(operation);
        assert!(reconcile_interrupted_journal(&mut journal, 50));
        assert_eq!(
            journal.operations[0].state,
            CleanupOperationState::Interrupted
        );
        assert_eq!(
            journal.operations[0].targets[0].outcome,
            CleanupTargetOutcome::RestoreInterrupted
        );
    }

    #[test]
    fn pruning_never_discards_a_recoverable_record() {
        let mut journal = CleanupJournal::default();
        let mut recoverable = operation();
        recoverable.id = "keep".into();
        recoverable.state = CleanupOperationState::Completed;
        recoverable.finished_at_unix_ms = Some(2);
        recoverable.targets[0].outcome = CleanupTargetOutcome::Moved;
        journal.operations.push(recoverable);
        for index in 0..MAX_CLEANUP_OPERATIONS {
            let mut old = operation();
            old.id = format!("old-{index}");
            old.state = CleanupOperationState::Completed;
            old.finished_at_unix_ms = Some(2);
            old.targets[0].outcome = CleanupTargetOutcome::Restored;
            journal.operations.push(old);
        }
        assert!(prune_journal(&mut journal));
        assert!(journal.operations.len() < MAX_CLEANUP_OPERATIONS);
        assert!(journal.operations.iter().any(|entry| entry.id == "keep"));
    }

    fn operation() -> CleanupOperation {
        CleanupOperation {
            id: "op-1".into(),
            created_at_unix_ms: 1,
            confirmed_at_unix_ms: Some(2),
            finished_at_unix_ms: Some(3),
            state: CleanupOperationState::Completed,
            scan_root: "C:\\dev\\project".into(),
            recovery_root: "C:\\Users\\test\\AppData\\Local\\SystemDoctor\\quarantine".into(),
            targets: vec![CleanupTargetRecord {
                path: "target".into(),
                kind: CleanupTargetKind::RustTarget,
                identity: FileIdentity::from_u64(7, 0x1234),
                allocated_bytes: 42 * 1024 * 1024,
                logical_bytes: Some(40 * 1024 * 1024),
                risk: Some(CandidateRisk::LikelyRegenerable),
                confidence: Some(Confidence::Medium),
                evidence: Some("fixture evidence".into()),
                impact: Some("fixture impact".into()),
                regeneration: Some("fixture regeneration".into()),
                limitations: Some("fixture limitations".into()),
                captured_dir_write_unix_ms: None,
                quarantine_path: Some(
                    "C:\\Users\\test\\AppData\\Local\\SystemDoctor\\quarantine\\op-1\\00-target"
                        .into(),
                ),
                outcome: CleanupTargetOutcome::Moved,
                note: "Moved and identity-verified.".into(),
                moved_at_unix_ms: Some(3),
                restored_at_unix_ms: None,
            }],
            requested_allocated_bytes: 42 * 1024 * 1024,
            before_available_bytes: Some(1000),
            after_available_bytes: Some(1000),
            note: None,
        }
    }
}
