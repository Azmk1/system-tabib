//! Contract and policy for the explicitly authorized permanent purge of
//! identity-verified quarantine entries.
//!
//! The module still performs no filesystem action. It defines what a purge
//! preview may claim, when a one-shot authorization may be redeemed, and what
//! a durable audit record must say after success, cancellation, partial
//! deletion or a crash. The platform executor and the shell service are
//! reviewed against this model rather than inventing policy while holding a
//! delete handle.
//!
//! Invariants:
//!
//! * a preview is review, never authorization;
//! * consent is explicit, fresh, one-shot and separate from selection;
//! * authorization is bound to the selected identities and to the captured
//!   inventory revision it was shown against;
//! * every item is re-observed immediately before its irreversible deletion;
//! * a crash, cancellation or partial deletion never becomes a success;
//! * an interrupted purge is never described as recoverable or retried;
//! * sizes are estimates, and reclaimed space is always reported as a measured
//!   free-space delta, never as a promise.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::cleanup::{CleanupTargetKind, MAX_CLEANUP_PATH_CHARS, QuarantineItem, QuarantineStatus};
use crate::diagnosis::Confidence;
use crate::storage::{CandidateRisk, FileIdentity};

pub const PURGE_SCHEMA_VERSION: u32 = 1;
pub const PURGE_PREVIEW_TTL_MS: u64 = 120_000;
pub const MAX_PURGE_ITEMS: usize = 32;
pub const MAX_PURGE_ATTEMPTS: usize = 50;
pub const MAX_PURGE_AUDIT_BYTES: usize = 2 * 1024 * 1024;
/// Bounded subtree observation. A tree larger than this cannot be reviewed for
/// reparse points and hard links, so it cannot be purged.
pub const MAX_PURGE_TREE_ENTRIES: u64 = 200_000;
pub const MAX_PURGE_TREE_DEPTH: u32 = 64;

/// The only sentence a consent control may present. The shell does not decide
/// this text; the core owns it so a UI change cannot quietly soften it.
pub const PURGE_CONSENT_STATEMENT: &str = "I understand these selected quarantine entries will be permanently removed and cannot be restored by System Doctor.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeBlockReason {
    PermanentlyDisabled,
    ConsentRequired,
    PreviewExpired,
    PreviewMismatch,
    PreviewAlreadyUsed,
    AuthorizationInvalid,
    InventoryChanged,
    NoItems,
    TooManyItems,
    NotCaptured,
    AlreadyPurged,
    Missing,
    Inaccessible,
    IdentityMismatch,
    ReparsePoint,
    OutsideRecoveryRoot,
    OriginalPathExists,
    DuplicateLocation,
    UncertainQuarantineState,
    JournalUnavailable,
    OperationInProgress,
    PurgeInProgress,
    SubtreeIncomplete,
    HardLinkAmbiguous,
    ReadOnlyContent,
}

impl PurgeBlockReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::PermanentlyDisabled => "permanent purge is disabled pending safety review",
            Self::ConsentRequired => "explicit irreversible consent was not given",
            Self::PreviewExpired => "the purge preview expired",
            Self::PreviewMismatch => "the purge preview does not match this request",
            Self::PreviewAlreadyUsed => "the purge preview was already consumed",
            Self::AuthorizationInvalid => "the purge authorization is not valid for this session",
            Self::InventoryChanged => {
                "the quarantine inventory changed since the purge preview was prepared"
            }
            Self::NoItems => "no purgeable items were selected",
            Self::TooManyItems => "too many items were selected for one purge",
            Self::NotCaptured => "the item is not a captured quarantine entry",
            Self::AlreadyPurged => "the quarantine entry was already purged or partially purged",
            Self::Missing => "the quarantine entry is missing",
            Self::Inaccessible => "the quarantine entry cannot be inspected",
            Self::IdentityMismatch => "the quarantine identity changed",
            Self::ReparsePoint => "the quarantine entry or its contents contain a reparse point",
            Self::OutsideRecoveryRoot => "the entry is outside the recovery root",
            Self::OriginalPathExists => "the original path exists again",
            Self::DuplicateLocation => "two selected records point at the same quarantine location",
            Self::UncertainQuarantineState => "the quarantine inventory is uncertain",
            Self::JournalUnavailable => "the cleanup audit journal is unavailable",
            Self::OperationInProgress => "another cleanup or restore is in progress",
            Self::PurgeInProgress => "another purge is in progress",
            Self::SubtreeIncomplete => {
                "the quarantine contents could not be fully inspected, so deletion is blocked"
            }
            Self::HardLinkAmbiguous => {
                "the quarantine contents contain hard-linked files; reclaimed space is ambiguous"
            }
            Self::ReadOnlyContent => {
                "the quarantine contents contain read-only files; nothing was forced"
            }
        }
    }
}

/// Fresh, metadata-only observation of one quarantine entry and its bounded
/// subtree. The platform verifier fills this immediately before a preview is
/// issued and again immediately before deletion.
#[derive(Debug, Clone, Default)]
pub struct PurgeObservation {
    pub exists: bool,
    pub accessible: bool,
    pub is_directory: bool,
    pub is_reparse_point: bool,
    pub identity_matches: bool,
    pub original_exists: bool,
    /// Whether the containment check actually ran. A default observation did
    /// not check containment and must not be mislabelled as an escape.
    pub containment_checked: bool,
    pub inside_recovery_root: bool,
    pub traversal_complete: bool,
    pub entries_observed: u64,
    pub files_observed: u64,
    pub directories_observed: u64,
    pub reparse_points: u64,
    pub hard_linked_files: u64,
    pub read_only_files: u64,
    pub unexplained_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PurgeCandidate {
    pub item: QuarantineItem,
    pub observation: PurgeObservation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgePreviewItem {
    pub operation_id: String,
    pub path: String,
    pub kind: CleanupTargetKind,
    pub quarantine_path: String,
    pub identity: FileIdentity,
    pub allocated_bytes: u64,
    pub logical_bytes: Option<u64>,
    pub risk: Option<CandidateRisk>,
    pub confidence: Option<Confidence>,
    pub evidence: Option<String>,
    pub impact: Option<String>,
    pub warnings: Vec<String>,
    pub observed_entries: u64,
    pub observed_files: u64,
    pub observed_directories: u64,
    pub hard_linked_files: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeBlockedItem {
    pub operation_id: String,
    pub path: String,
    pub reason: PurgeBlockReason,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgePreview {
    pub schema_version: u32,
    pub preview_id: String,
    /// Opaque, session-scoped, one-shot. It is not a bearer credential for any
    /// other process and carries no meaning after expiry or consumption.
    pub authorization_token: String,
    /// Stable fingerprint of the captured inventory this preview was built
    /// from. A purge is refused if the captured set has changed since.
    pub inventory_revision: String,
    pub created_at_unix_ms: u64,
    pub expires_at_unix_ms: u64,
    pub irreversible: bool,
    pub consent_statement: String,
    pub items: Vec<PurgePreviewItem>,
    pub blocked: Vec<PurgeBlockedItem>,
    /// Journal-time allocated-size estimate. This is not a measurement of the
    /// bytes Windows will release after the purge.
    pub estimated_allocated_bytes: u64,
    pub estimated_logical_bytes: u64,
    /// Measured free space on the quarantine volume before review. The executor
    /// records its own before/after pair; this is context, not a promise.
    pub available_bytes_at_preview: Option<u64>,
    pub warnings: Vec<String>,
    pub limitations: Vec<String>,
}

impl PurgePreview {
    /// A preview is a review document. `is_redeemable_after` is a display aid;
    /// the shell validates the token, revision, acknowledgement and consumed
    /// flag together.
    pub fn is_redeemable_after(&self, now_unix_ms: u64) -> bool {
        purge_safety_gate().is_ok() && now_unix_ms < self.expires_at_unix_ms
    }
}

impl Default for PurgePreview {
    fn default() -> Self {
        Self {
            schema_version: PURGE_SCHEMA_VERSION,
            preview_id: String::new(),
            authorization_token: String::new(),
            inventory_revision: String::new(),
            created_at_unix_ms: 0,
            expires_at_unix_ms: 0,
            irreversible: true,
            consent_statement: PURGE_CONSENT_STATEMENT.into(),
            items: Vec::new(),
            blocked: Vec::new(),
            estimated_allocated_bytes: 0,
            estimated_logical_bytes: 0,
            available_bytes_at_preview: None,
            warnings: Vec::new(),
            limitations: Vec::new(),
        }
    }
}

/// Build the review-only preview. Any candidate that fails a fresh identity,
/// location, subtree or status check is listed as blocked, never silently
/// dropped. A preview with no eligible item is still returned for review, but
/// it can never be redeemed.
pub fn build_purge_preview(
    candidates: &[PurgeCandidate],
    preview_id: &str,
    authorization_token: &str,
    inventory_revision: &str,
    available_bytes: Option<u64>,
    now_unix_ms: u64,
) -> Result<PurgePreview, String> {
    purge_safety_gate().map_err(|reason| reason.label().to_string())?;
    build_purge_preview_model(
        candidates,
        preview_id,
        authorization_token,
        inventory_revision,
        available_bytes,
        now_unix_ms,
    )
}

// Model construction is private and does not issue authorization.
fn build_purge_preview_model(
    candidates: &[PurgeCandidate],
    preview_id: &str,
    authorization_token: &str,
    inventory_revision: &str,
    available_bytes: Option<u64>,
    now_unix_ms: u64,
) -> Result<PurgePreview, String> {
    if candidates.is_empty() {
        return Err(PurgeBlockReason::NoItems.label().into());
    }
    if candidates.len() > MAX_PURGE_ITEMS {
        return Err(PurgeBlockReason::TooManyItems.label().into());
    }
    if preview_id.is_empty()
        || preview_id.len() > 128
        || authorization_token.is_empty()
        || authorization_token.len() > 128
        || inventory_revision.is_empty()
        || inventory_revision.len() > 256
    {
        return Err("the purge preview authorization data is invalid".into());
    }

    let mut items = Vec::new();
    let mut blocked = Vec::new();
    let mut locations = BTreeSet::new();
    let mut allocated = 0u64;
    let mut logical = 0u64;

    for candidate in candidates {
        let item = &candidate.item;
        let observation = &candidate.observation;
        let quarantine = item.quarantine_path.as_deref().unwrap_or_default();
        if item.path.is_empty()
            || quarantine.is_empty()
            || item.path.len() > MAX_CLEANUP_PATH_CHARS
            || quarantine.len() > MAX_CLEANUP_PATH_CHARS
        {
            blocked.push(blocked_item(
                item,
                PurgeBlockReason::IdentityMismatch,
                "The journal path is missing or invalid.".into(),
            ));
            continue;
        }
        let location = quarantine.to_ascii_lowercase();
        if !locations.insert(location) {
            blocked.push(blocked_item(
                item,
                PurgeBlockReason::DuplicateLocation,
                "Another selected record points at the same quarantine entry; nothing is purged for either record."
                    .into(),
            ));
            continue;
        }
        if item.status != QuarantineStatus::Captured || !item.can_restore {
            blocked.push(blocked_item(
                item,
                if item.status == QuarantineStatus::Missing {
                    PurgeBlockReason::AlreadyPurged
                } else {
                    PurgeBlockReason::NotCaptured
                },
                format!(
                    "Only a captured entry that still passes restore safety can be considered; status is {}.",
                    item.status.label()
                ),
            ));
            continue;
        }
        if let Some((reason, note)) = purge_observation_block(observation) {
            blocked.push(blocked_item(item, reason, note));
            continue;
        }

        allocated = allocated.saturating_add(item.allocated_bytes);
        logical = logical.saturating_add(item.logical_bytes.unwrap_or(0));
        items.push(PurgePreviewItem {
            operation_id: item.operation_id.clone(),
            path: item.path.clone(),
            kind: item.kind,
            quarantine_path: quarantine.into(),
            identity: item.identity.clone(),
            allocated_bytes: item.allocated_bytes,
            logical_bytes: item.logical_bytes,
            risk: item.risk,
            confidence: item.confidence,
            evidence: item.evidence.clone(),
            impact: item.impact.clone(),
            warnings: vec![
                "Removal is permanent; no System Doctor restore is possible after a purge.".into(),
                "The recorded size is a scan-time estimate, not a measurement of reclaimed space."
                    .into(),
            ],
            observed_entries: observation.entries_observed,
            observed_files: observation.files_observed,
            observed_directories: observation.directories_observed,
            hard_linked_files: observation.hard_linked_files,
        });
    }

    let mut warnings = Vec::new();
    if items.is_empty() {
        warnings.push(
            "No selected record passed fresh identity and subtree checks. The preview cannot be redeemed."
                .into(),
        );
    }
    if !blocked.is_empty() {
        warnings.push(format!(
            "{} selected record(s) were blocked and will not be purged.",
            blocked.len()
        ));
    }
    if items
        .iter()
        .any(|item| item.confidence == Some(Confidence::Low))
    {
        warnings.push(
            "At least one item has low classification confidence. Regenerable does not mean safe to delete."
                .into(),
        );
    }
    warnings.push(
        "The original directory is no longer at its project location, but the parent project may still depend on rebuilding it."
            .into(),
    );

    Ok(PurgePreview {
        schema_version: PURGE_SCHEMA_VERSION,
        preview_id: preview_id.into(),
        authorization_token: authorization_token.into(),
        inventory_revision: inventory_revision.into(),
        created_at_unix_ms: now_unix_ms,
        expires_at_unix_ms: now_unix_ms.saturating_add(PURGE_PREVIEW_TTL_MS),
        irreversible: true,
        consent_statement: PURGE_CONSENT_STATEMENT.into(),
        items,
        blocked,
        estimated_allocated_bytes: allocated,
        estimated_logical_bytes: logical,
        available_bytes_at_preview: available_bytes,
        warnings,
        limitations: vec![
            "Purging deletes only the quarantine copy. The original directory is not touched, but System Doctor can no longer restore it.".into(),
            "Sizes are journal-time estimates, not an exact measurement. Hard links, compression, sparse files, cluster slack and concurrent disk activity mean reclaimed space can differ; the observed free-space delta is reported separately.".into(),
            "A preview is not authorization. The executor re-observes every item, rechecks the token and inventory revision, and requires the exact consent statement.".into(),
            "Recovery alternatives: restore the entry first, or copy it out of the quarantine directory. Purge removes those options.".into(),
            "Locked or changed entries fail closed. No force option exists, no privilege is requested, and no reparse point is followed.".into(),
        ],
    })
}

/// The single gate shared by preview and execution. Exposing it keeps the two
/// call sites from drifting apart as new subtree hazards are added.
pub fn purge_observation_block(
    observation: &PurgeObservation,
) -> Option<(PurgeBlockReason, String)> {
    if observation.containment_checked && !observation.inside_recovery_root {
        return Some((
            PurgeBlockReason::OutsideRecoveryRoot,
            "The entry is outside the configured quarantine root.".into(),
        ));
    }
    if !observation.exists {
        return Some((
            PurgeBlockReason::Missing,
            "The quarantine entry does not exist.".into(),
        ));
    }
    if !observation.accessible {
        return Some((
            PurgeBlockReason::Inaccessible,
            observation
                .unexplained_error
                .clone()
                .unwrap_or_else(|| "The quarantine entry cannot be opened.".into()),
        ));
    }
    if observation.is_reparse_point || observation.reparse_points > 0 {
        return Some((
            PurgeBlockReason::ReparsePoint,
            format!(
                "{} reparse point(s) were found in the quarantine entry. Junction, symlink and mount targets are never followed.",
                observation.reparse_points.max(1)
            ),
        ));
    }
    if !observation.is_directory {
        return Some((
            PurgeBlockReason::IdentityMismatch,
            "The quarantine entry is not a plain directory.".into(),
        ));
    }
    if !observation.identity_matches {
        return Some((
            PurgeBlockReason::IdentityMismatch,
            "The quarantine entry identity does not match the journal.".into(),
        ));
    }
    if !observation.inside_recovery_root {
        return Some((
            PurgeBlockReason::OutsideRecoveryRoot,
            "The entry is outside the configured quarantine root.".into(),
        ));
    }
    if observation.original_exists {
        return Some((
            PurgeBlockReason::OriginalPathExists,
            "The original path exists; restore has not completed, so the quarantine entry is not an isolated copy.".into(),
        ));
    }
    if observation.hard_linked_files > 0 {
        return Some((
            PurgeBlockReason::HardLinkAmbiguous,
            format!(
                "{} file(s) inside the entry have more than one hard link. Deleting this copy would not reclaim their storage and the ownership is ambiguous.",
                observation.hard_linked_files
            ),
        ));
    }
    if observation.read_only_files > 0 {
        return Some((
            PurgeBlockReason::ReadOnlyContent,
            format!(
                "{} read-only file(s) are present. Purge does not clear attributes or force deletion.",
                observation.read_only_files
            ),
        ));
    }
    if !observation.traversal_complete {
        return Some((
            PurgeBlockReason::SubtreeIncomplete,
            observation
                .unexplained_error
                .clone()
                .unwrap_or_else(|| {
                    format!(
                        "The entry contains more than {MAX_PURGE_TREE_ENTRIES} entries or exceeds {MAX_PURGE_TREE_DEPTH} levels; deletion cannot be reviewed safely."
                    )
                }),
        ));
    }
    None
}

fn blocked_item(item: &QuarantineItem, reason: PurgeBlockReason, note: String) -> PurgeBlockedItem {
    PurgeBlockedItem {
        operation_id: item.operation_id.clone(),
        path: item.path.clone(),
        reason,
        note,
    }
}

fn fnv1a(parts: impl IntoIterator<Item = String>) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Fingerprint of the captured inventory. Regenerated inventories produce the
/// same value while the captured entries and their identities are unchanged,
/// even if unrelated restored/missing records moved around.
pub fn inventory_revision(items: &[QuarantineItem]) -> String {
    let mut parts: Vec<String> = items
        .iter()
        .filter(|item| item.status == QuarantineStatus::Captured)
        .map(|item| {
            format!(
                "{}\u{1f}{}\u{1f}{}:{}\u{1f}{}",
                item.operation_id,
                item.quarantine_path
                    .as_deref()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
                item.identity.volume_serial,
                item.identity.file_id,
                item.status.label()
            )
        })
        .collect();
    parts.sort();
    fnv1a(parts)
}

/// Fingerprint of the exact selected items. Stored in the audit record so a
/// later reviewer can tell which identity set was authorized.
pub fn authorization_fingerprint(items: &[PurgePreviewItem]) -> String {
    let mut parts: Vec<String> = items
        .iter()
        .map(|item| {
            format!(
                "{}\u{1f}{}\u{1f}{}:{}",
                item.operation_id,
                item.quarantine_path.to_ascii_lowercase(),
                item.identity.volume_serial,
                item.identity.file_id
            )
        })
        .collect();
    parts.sort();
    fnv1a(parts)
}

pub struct PurgeRedeem<'a> {
    pub preview_id: &'a str,
    pub authorization_token: &'a str,
    pub confirmed: bool,
    pub acknowledgement: &'a str,
    pub now_unix_ms: u64,
    pub inventory_revision: &'a str,
    pub consumed: bool,
}

/// Validate a redemption attempt. The caller must atomically mark the token
/// consumed before starting; a `true` here is not itself execution.
pub fn purge_safety_gate() -> Result<(), PurgeBlockReason> {
    Err(PurgeBlockReason::PermanentlyDisabled)
}

pub fn validate_purge_redeem(
    preview: &PurgePreview,
    redeem: PurgeRedeem<'_>,
) -> Result<(), PurgeBlockReason> {
    purge_safety_gate()?;
    validate_purge_redeem_model(preview, redeem)
}

// Dormant model logic is not authorization while the policy gate is closed.
fn validate_purge_redeem_model(
    preview: &PurgePreview,
    redeem: PurgeRedeem<'_>,
) -> Result<(), PurgeBlockReason> {
    if !redeem.confirmed || redeem.acknowledgement != PURGE_CONSENT_STATEMENT {
        return Err(PurgeBlockReason::ConsentRequired);
    }
    if redeem.consumed {
        return Err(PurgeBlockReason::PreviewAlreadyUsed);
    }
    if preview.preview_id != redeem.preview_id || preview.schema_version != PURGE_SCHEMA_VERSION {
        return Err(PurgeBlockReason::PreviewMismatch);
    }
    if preview.authorization_token != redeem.authorization_token {
        return Err(PurgeBlockReason::AuthorizationInvalid);
    }
    if redeem.now_unix_ms >= preview.expires_at_unix_ms {
        return Err(PurgeBlockReason::PreviewExpired);
    }
    if preview.inventory_revision != redeem.inventory_revision {
        return Err(PurgeBlockReason::InventoryChanged);
    }
    if preview.items.is_empty() || !preview.irreversible {
        return Err(PurgeBlockReason::NoItems);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeAttemptState {
    Pending,
    Running,
    Completed,
    Partial,
    Failed,
    Cancelled,
    Interrupted,
}

impl PurgeAttemptState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeItemOutcome {
    Pending,
    Purging,
    Purged,
    PartiallyPurged,
    Failed,
    Uncertain,
    NotAttempted,
}

impl PurgeItemOutcome {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Purging)
    }
}

/// Durable record written before the first irreversible operation and updated
/// after each item. The record is never inferred from a completed process exit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeAuditItem {
    pub operation_id: String,
    pub path: String,
    pub quarantine_path: String,
    pub identity: FileIdentity,
    pub estimated_allocated_bytes: u64,
    pub estimated_logical_bytes: u64,
    pub outcome: PurgeItemOutcome,
    pub note: String,
    pub removed_files: u64,
    pub removed_directories: u64,
    pub removed_logical_bytes: u64,
    pub verification: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeAuditRecord {
    pub schema_version: u32,
    pub attempt_id: String,
    pub preview_id: String,
    pub authorization_fingerprint: String,
    pub inventory_revision: String,
    pub consent_statement: String,
    pub consented_at_unix_ms: u64,
    pub started_at_unix_ms: u64,
    pub finished_at_unix_ms: Option<u64>,
    pub state: PurgeAttemptState,
    pub items: Vec<PurgeAuditItem>,
    pub before_available_bytes: Option<u64>,
    pub after_available_bytes: Option<u64>,
    /// Raw before/after free-space delta. Concurrent disk activity can make
    /// this differ from the bytes this purge removed; it is reported, never
    /// promised.
    pub observed_reclaimed_bytes: Option<i64>,
    pub removed_logical_bytes: u64,
    pub note: Option<String>,
}

impl PurgeAuditRecord {
    pub fn new(
        attempt_id: String,
        preview: &PurgePreview,
        now_unix_ms: u64,
        before_available_bytes: Option<u64>,
    ) -> Self {
        Self {
            schema_version: PURGE_SCHEMA_VERSION,
            attempt_id,
            preview_id: preview.preview_id.clone(),
            authorization_fingerprint: authorization_fingerprint(&preview.items),
            inventory_revision: preview.inventory_revision.clone(),
            consent_statement: PURGE_CONSENT_STATEMENT.into(),
            consented_at_unix_ms: now_unix_ms,
            started_at_unix_ms: now_unix_ms,
            finished_at_unix_ms: None,
            state: PurgeAttemptState::Pending,
            items: preview
                .items
                .iter()
                .map(|item| PurgeAuditItem {
                    operation_id: item.operation_id.clone(),
                    path: item.path.clone(),
                    quarantine_path: item.quarantine_path.clone(),
                    identity: item.identity.clone(),
                    estimated_allocated_bytes: item.allocated_bytes,
                    estimated_logical_bytes: item.logical_bytes.unwrap_or(0),
                    outcome: PurgeItemOutcome::Pending,
                    note: "Waiting to be re-verified.".into(),
                    removed_files: 0,
                    removed_directories: 0,
                    removed_logical_bytes: 0,
                    verification: None,
                })
                .collect(),
            before_available_bytes,
            after_available_bytes: None,
            observed_reclaimed_bytes: None,
            removed_logical_bytes: 0,
            note: None,
        }
    }
}

/// Reconcile an audit record after a crash. A `Purging` item is never promoted
/// to `Purged` and never retried automatically: without a post-action
/// verification its exact content is unknown. The shell records whether the
/// entry is present or absent, but both remain uncertain until a human
/// inspects them.
pub fn reconcile_purge_attempt(record: &mut PurgeAuditRecord, now_unix_ms: u64) -> bool {
    if !matches!(
        record.state,
        PurgeAttemptState::Pending | PurgeAttemptState::Running
    ) {
        return false;
    }
    record.state = PurgeAttemptState::Interrupted;
    record.finished_at_unix_ms = Some(now_unix_ms);
    record.after_available_bytes = None;
    record.observed_reclaimed_bytes = None;
    record.note = Some(
        "The application stopped during the purge. Items marked purging have an unknown outcome and may be partially deleted. Nothing was retried; inspect the quarantine directory before taking further action."
            .into(),
    );
    for item in &mut record.items {
        match item.outcome {
            PurgeItemOutcome::Purging => {
                item.outcome = PurgeItemOutcome::Uncertain;
                item.note =
                    "The process stopped during this item; its permanent removal is unverified."
                        .into();
                item.verification = Some("unverified after interruption".into());
            }
            PurgeItemOutcome::Pending => {
                item.outcome = PurgeItemOutcome::NotAttempted;
                item.note = "The process stopped before this item started.".into();
            }
            _ => {}
        }
    }
    true
}

/// Record what a restarted process can actually see for an interrupted item.
/// This never changes the uncertain outcome; it only makes the note precise.
pub fn record_interrupted_observation(
    record: &mut PurgeAuditRecord,
    index: usize,
    present: Option<bool>,
) {
    let Some(item) = record.items.get_mut(index) else {
        return;
    };
    if item.outcome != PurgeItemOutcome::Uncertain {
        return;
    }
    let (verification, note) = match present {
        Some(true) => (
            "the quarantine entry still exists after restart; it may be partially deleted",
            "The application stopped during this item. The quarantine entry is still present and may be partially deleted; it is not recoverable as it was.",
        ),
        Some(false) => (
            "the quarantine entry was not found after restart; its outcome is uncertain",
            "The application stopped during this item. The quarantine entry was not found, but its removal was not verified.",
        ),
        None => (
            "the quarantine entry could not be inspected after restart",
            "The application stopped during this item. The quarantine entry could not be inspected; its outcome is uncertain.",
        ),
    };
    item.verification = Some(verification.into());
    item.note = note.into();
}

/// Whether the next item may start. Cancellation is checked at the boundary
/// between items; it never claims that an in-flight Windows filesystem
/// operation can be interrupted.
pub fn purge_may_start_next(record: &PurgeAuditRecord, cancel_requested: bool) -> bool {
    !cancel_requested
        && matches!(
            record.state,
            PurgeAttemptState::Pending | PurgeAttemptState::Running
        )
        && record
            .items
            .iter()
            .any(|item| item.outcome == PurgeItemOutcome::Pending)
}

/// A successful purge is terminal only after verification. A cancelled or
/// interrupted attempt never reports success even if every started item
/// happened to finish.
pub fn purge_terminal_state(
    record: &PurgeAuditRecord,
    cancel_requested: bool,
) -> PurgeAttemptState {
    if cancel_requested {
        return PurgeAttemptState::Cancelled;
    }
    if record
        .items
        .iter()
        .any(|item| item.outcome == PurgeItemOutcome::Uncertain)
    {
        return PurgeAttemptState::Interrupted;
    }
    let purged = record
        .items
        .iter()
        .filter(|item| item.outcome == PurgeItemOutcome::Purged)
        .count();
    let partial = record
        .items
        .iter()
        .filter(|item| item.outcome == PurgeItemOutcome::PartiallyPurged)
        .count();
    if purged == record.items.len() {
        PurgeAttemptState::Completed
    } else if purged > 0 || partial > 0 {
        PurgeAttemptState::Partial
    } else {
        PurgeAttemptState::Failed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeAuditJournal {
    pub schema_version: u32,
    pub attempts: Vec<PurgeAuditRecord>,
}

impl Default for PurgeAuditJournal {
    fn default() -> Self {
        Self {
            schema_version: PURGE_SCHEMA_VERSION,
            attempts: Vec::new(),
        }
    }
}

pub fn purge_audit_to_json(journal: &PurgeAuditJournal) -> Result<Vec<u8>, String> {
    validate_purge_audit(journal)?;
    serde_json::to_vec_pretty(journal)
        .map_err(|error| format!("could not serialize the purge audit journal: {error}"))
}

pub fn purge_audit_from_json(json: &str) -> Result<PurgeAuditJournal, String> {
    if json.len() > MAX_PURGE_AUDIT_BYTES {
        return Err("the purge audit journal exceeds its size limit".into());
    }
    let journal: PurgeAuditJournal = serde_json::from_str(json)
        .map_err(|error| format!("the purge audit journal is not valid schema 1 JSON: {error}"))?;
    validate_purge_audit(&journal)?;
    Ok(journal)
}

pub fn validate_purge_audit(journal: &PurgeAuditJournal) -> Result<(), String> {
    if journal.schema_version != PURGE_SCHEMA_VERSION {
        return Err(format!(
            "unsupported purge audit schema {} (expected {PURGE_SCHEMA_VERSION})",
            journal.schema_version
        ));
    }
    if journal.attempts.len() > MAX_PURGE_ATTEMPTS {
        return Err(format!(
            "the purge audit has more than {MAX_PURGE_ATTEMPTS} attempts"
        ));
    }
    let mut ids = BTreeSet::new();
    for attempt in &journal.attempts {
        if attempt.attempt_id.is_empty() || attempt.attempt_id.len() > 128 {
            return Err("a purge attempt has an invalid identifier".into());
        }
        if !ids.insert(attempt.attempt_id.as_str()) {
            return Err(format!(
                "purge attempt '{}' appears twice",
                attempt.attempt_id
            ));
        }
        if attempt.preview_id.is_empty() || attempt.preview_id.len() > 128 {
            return Err(format!(
                "purge attempt '{}' has an invalid preview identifier",
                attempt.attempt_id
            ));
        }
        if attempt.items.len() > MAX_PURGE_ITEMS {
            return Err(format!(
                "purge attempt '{}' has too many items",
                attempt.attempt_id
            ));
        }
        if attempt.state.is_terminal() && attempt.finished_at_unix_ms.is_none() {
            return Err(format!(
                "terminal purge attempt '{}' has no finish time",
                attempt.attempt_id
            ));
        }
        if attempt.state == PurgeAttemptState::Running && attempt.before_available_bytes.is_none() {
            return Err(format!(
                "running purge attempt '{}' has no starting free-space value",
                attempt.attempt_id
            ));
        }
        for item in &attempt.items {
            if item.operation_id.is_empty() || item.operation_id.len() > 128 {
                return Err(format!(
                    "purge attempt '{}' has an invalid operation identifier",
                    attempt.attempt_id
                ));
            }
            if item.quarantine_path.is_empty()
                || item.quarantine_path.len() > MAX_CLEANUP_PATH_CHARS
            {
                return Err(format!(
                    "purge attempt '{}' has an invalid quarantine path",
                    attempt.attempt_id
                ));
            }
            if item.identity.file_id.is_empty() || item.identity.file_id.len() > 32 {
                return Err(format!(
                    "purge attempt '{}' has an invalid identity",
                    attempt.attempt_id
                ));
            }
            if item.note.chars().count() > 4_096 {
                return Err(format!(
                    "purge attempt '{}' has an oversized item note",
                    attempt.attempt_id
                ));
            }
            if item.outcome == PurgeItemOutcome::Purged && item.verification.is_none() {
                return Err(format!(
                    "purge attempt '{}' records a purged item without verification",
                    attempt.attempt_id
                ));
            }
        }
        if attempt
            .note
            .as_ref()
            .is_some_and(|note| note.chars().count() > 4_096)
        {
            return Err(format!(
                "purge attempt '{}' has an oversized note",
                attempt.attempt_id
            ));
        }
    }
    Ok(())
}

/// Refuse new attempts when full: no purge history is safe to discard yet.
pub fn prune_purge_audit(journal: &mut PurgeAuditJournal) -> bool {
    journal.attempts.len() < MAX_PURGE_ATTEMPTS
}

/// Purge outcome attached to an inventory item so the UI can distinguish an
/// entry that was permanently removed from one that merely vanished.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuarantinePurgeState {
    pub attempt_id: String,
    pub state: PurgeAttemptState,
    pub outcome: PurgeItemOutcome,
    pub recorded_at_unix_ms: u64,
    pub note: String,
    pub removed_files: u64,
    pub removed_directories: u64,
    pub removed_logical_bytes: u64,
    pub verification: Option<String>,
}

/// Locate the latest purge outcome for one journal target. Shell inventory uses
/// this to distinguish "already purged" from "missing".
pub fn latest_purge_state(
    journal: &PurgeAuditJournal,
    operation_id: &str,
    quarantine_path: &str,
) -> Option<QuarantinePurgeState> {
    let matches = |item: &&PurgeAuditItem| {
        item.operation_id == operation_id
            && item.quarantine_path.eq_ignore_ascii_case(quarantine_path)
    };
    let found = journal
        .attempts
        .iter()
        .rev()
        .find_map(|attempt| {
            attempt
                .items
                .iter()
                .filter(matches)
                .find(|item| {
                    matches!(
                        item.outcome,
                        PurgeItemOutcome::Pending
                            | PurgeItemOutcome::Purging
                            | PurgeItemOutcome::Purged
                            | PurgeItemOutcome::PartiallyPurged
                            | PurgeItemOutcome::Failed
                            | PurgeItemOutcome::Uncertain
                    )
                })
                .map(|item| (attempt, item))
        })
        .or_else(|| {
            journal.attempts.iter().rev().find_map(|attempt| {
                attempt
                    .items
                    .iter()
                    .find(matches)
                    .map(|item| (attempt, item))
            })
        });
    found.map(|(attempt, item)| QuarantinePurgeState {
        attempt_id: attempt.attempt_id.clone(),
        state: attempt.state,
        outcome: item.outcome,
        recorded_at_unix_ms: attempt
            .finished_at_unix_ms
            .unwrap_or(attempt.started_at_unix_ms),
        note: item.note.clone(),
        removed_files: item.removed_files,
        removed_directories: item.removed_directories,
        removed_logical_bytes: item.removed_logical_bytes,
        verification: item.verification.clone(),
    })
}

/// In-memory progress for an active permanent purge. This is not persisted;
/// the durable record is [`PurgeAuditRecord`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeProgress {
    pub attempt_id: String,
    pub state: PurgeAttemptState,
    pub started_at_unix_ms: u64,
    pub current_operation_id: Option<String>,
    pub current_path: Option<String>,
    pub completed_items: usize,
    pub total_items: usize,
    pub entries_deleted: u64,
    pub cancel_requested: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeDashboard {
    pub available: bool,
    pub detail: Option<String>,
    pub active: Option<PurgeProgress>,
    pub attempts: Vec<PurgeAuditRecord>,
    pub consent_statement: String,
    pub recovery_root: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::{
        CleanupOperationState, CleanupTargetKind, CleanupTargetOutcome, QuarantineStatus,
    };

    fn item(path: &str, quarantine: &str) -> QuarantineItem {
        QuarantineItem {
            operation_id: "op-1".into(),
            operation_state: CleanupOperationState::Completed,
            operation_created_at_unix_ms: 1,
            operation_finished_at_unix_ms: Some(2),
            path: path.into(),
            kind: CleanupTargetKind::RustTarget,
            identity: FileIdentity::from_u64(7, 0x1234),
            logical_bytes: Some(40 * 1024 * 1024),
            allocated_bytes: 42 * 1024 * 1024,
            quarantine_path: Some(quarantine.into()),
            outcome: CleanupTargetOutcome::Moved,
            note: "captured".into(),
            captured_at_unix_ms: Some(3),
            restored_at_unix_ms: None,
            risk: Some(CandidateRisk::LikelyRegenerable),
            confidence: Some(Confidence::Medium),
            evidence: Some("Cargo manifest beside target".into()),
            impact: Some("Rebuild required".into()),
            regeneration: Some("cargo build".into()),
            limitations: Some("Point-in-time estimate".into()),
            status: QuarantineStatus::Captured,
            detail: "captured".into(),
            can_restore: true,
            last_verified_at_unix_ms: 4,
            purge: None,
        }
    }

    fn ready() -> PurgeObservation {
        PurgeObservation {
            exists: true,
            accessible: true,
            is_directory: true,
            identity_matches: true,
            containment_checked: true,
            inside_recovery_root: true,
            traversal_complete: true,
            entries_observed: 12,
            files_observed: 10,
            directories_observed: 2,
            ..PurgeObservation::default()
        }
    }

    fn candidate() -> PurgeCandidate {
        PurgeCandidate {
            item: item("target", "C:\\quarantine\\op-1\\00-target"),
            observation: ready(),
        }
    }

    fn preview() -> PurgePreview {
        build_purge_preview_model(&[candidate()], "pp-1", "tok-1", "rev-1", Some(10_000), 10)
            .expect("preview")
    }

    #[test]
    fn only_freshly_verified_captured_entries_become_preview_items() {
        let preview = preview();
        assert_eq!(preview.items.len(), 1);
        assert!(preview.blocked.is_empty());
        assert_eq!(preview.estimated_allocated_bytes, 42 * 1024 * 1024);
        assert_eq!(preview.estimated_logical_bytes, 40 * 1024 * 1024);
        assert!(preview.irreversible);
        assert_eq!(preview.items[0].observed_files, 10);
        assert_eq!(preview.items[0].observed_directories, 2);
        assert!(
            preview
                .limitations
                .iter()
                .any(|line| line.contains("observed free-space delta"))
        );
        assert!(
            preview
                .limitations
                .iter()
                .any(|line| line.contains("Hard links"))
        );
    }

    #[test]
    fn changed_or_ambiguous_quarantine_entries_are_blocked_not_dropped() {
        let cases = [
            (
                PurgeObservation {
                    exists: false,
                    ..ready()
                },
                PurgeBlockReason::Missing,
            ),
            (
                PurgeObservation {
                    accessible: false,
                    ..ready()
                },
                PurgeBlockReason::Inaccessible,
            ),
            (
                PurgeObservation {
                    identity_matches: false,
                    ..ready()
                },
                PurgeBlockReason::IdentityMismatch,
            ),
            (
                PurgeObservation {
                    is_reparse_point: true,
                    ..ready()
                },
                PurgeBlockReason::ReparsePoint,
            ),
            (
                PurgeObservation {
                    reparse_points: 1,
                    ..ready()
                },
                PurgeBlockReason::ReparsePoint,
            ),
            (
                PurgeObservation {
                    inside_recovery_root: false,
                    ..ready()
                },
                PurgeBlockReason::OutsideRecoveryRoot,
            ),
            (
                PurgeObservation {
                    original_exists: true,
                    ..ready()
                },
                PurgeBlockReason::OriginalPathExists,
            ),
            (
                PurgeObservation {
                    hard_linked_files: 1,
                    ..ready()
                },
                PurgeBlockReason::HardLinkAmbiguous,
            ),
            (
                PurgeObservation {
                    read_only_files: 1,
                    ..ready()
                },
                PurgeBlockReason::ReadOnlyContent,
            ),
            (
                PurgeObservation {
                    traversal_complete: false,
                    ..ready()
                },
                PurgeBlockReason::SubtreeIncomplete,
            ),
        ];
        for (observation, expected) in cases {
            let preview = build_purge_preview_model(
                &[PurgeCandidate {
                    item: item("target", "C:\\quarantine\\op-1\\00-target"),
                    observation,
                }],
                "pp-2",
                "tok-2",
                "rev-2",
                None,
                10,
            )
            .expect("blocked items remain visible for review");
            assert!(preview.items.is_empty());
            assert_eq!(preview.blocked.len(), 1);
            assert_eq!(preview.blocked[0].reason, expected);
            assert_eq!(
                validate_purge_redeem_model(
                    &preview,
                    PurgeRedeem {
                        preview_id: "pp-2",
                        authorization_token: "tok-2",
                        confirmed: true,
                        acknowledgement: PURGE_CONSENT_STATEMENT,
                        now_unix_ms: 20,
                        inventory_revision: "rev-2",
                        consumed: false,
                    }
                ),
                Err(PurgeBlockReason::NoItems)
            );
        }
    }

    #[test]
    fn duplicate_locations_and_unverified_statuses_are_rejected() {
        let mut first = candidate();
        let mut second = candidate();
        second.item.path = "other".into();
        second.item.quarantine_path = Some("c:\\QUARANTINE\\op-1\\00-target".into());
        let preview =
            build_purge_preview_model(&[first.clone(), second], "pp-3", "tok-3", "rev-3", None, 10)
                .expect("preview");
        assert_eq!(preview.items.len(), 1);
        assert_eq!(preview.blocked.len(), 1);
        assert_eq!(
            preview.blocked[0].reason,
            PurgeBlockReason::DuplicateLocation
        );

        first.item.status = QuarantineStatus::Uncertain;
        let blocked = build_purge_preview_model(&[first], "pp-4", "tok-4", "rev-4", None, 10)
            .expect("review preview");
        assert!(blocked.items.is_empty());
        assert_eq!(blocked.blocked[0].reason, PurgeBlockReason::NotCaptured);

        let mut missing = candidate();
        missing.item.status = QuarantineStatus::Missing;
        missing.item.can_restore = false;
        let blocked = build_purge_preview_model(&[missing], "pp-5", "tok-5", "rev-5", None, 10)
            .expect("review preview");
        assert_eq!(blocked.blocked[0].reason, PurgeBlockReason::AlreadyPurged);
    }

    #[test]
    fn preview_is_fresh_one_shot_and_bound_to_token_and_revision() {
        let preview = preview();
        let redeem = |token: &'static str,
                      acknowledgement: &'static str,
                      now: u64,
                      revision: &'static str,
                      consumed: bool| {
            validate_purge_redeem_model(
                &preview,
                PurgeRedeem {
                    preview_id: "pp-1",
                    authorization_token: token,
                    confirmed: true,
                    acknowledgement,
                    now_unix_ms: now,
                    inventory_revision: revision,
                    consumed,
                },
            )
        };
        assert_eq!(
            redeem("wrong", PURGE_CONSENT_STATEMENT, 20, "rev-1", false),
            Err(PurgeBlockReason::AuthorizationInvalid)
        );
        assert_eq!(
            redeem("tok-1", "I agree", 20, "rev-1", false),
            Err(PurgeBlockReason::ConsentRequired)
        );
        assert_eq!(
            redeem("tok-1", PURGE_CONSENT_STATEMENT, 20, "rev-1", true),
            Err(PurgeBlockReason::PreviewAlreadyUsed)
        );
        assert_eq!(
            redeem("tok-1", PURGE_CONSENT_STATEMENT, 20, "rev-other", false),
            Err(PurgeBlockReason::InventoryChanged)
        );
        assert_eq!(
            redeem(
                "tok-1",
                PURGE_CONSENT_STATEMENT,
                10 + PURGE_PREVIEW_TTL_MS,
                "rev-1",
                false
            ),
            Err(PurgeBlockReason::PreviewExpired)
        );
        assert_eq!(
            redeem("tok-1", PURGE_CONSENT_STATEMENT, 20, "rev-1", false),
            Ok(())
        );

        assert_eq!(
            validate_purge_redeem_model(
                &preview,
                PurgeRedeem {
                    preview_id: "pp-1",
                    authorization_token: "tok-1",
                    confirmed: false,
                    acknowledgement: PURGE_CONSENT_STATEMENT,
                    now_unix_ms: 20,
                    inventory_revision: "rev-1",
                    consumed: false,
                }
            ),
            Err(PurgeBlockReason::ConsentRequired)
        );
    }

    #[test]
    fn inventory_revision_is_order_independent_and_only_counts_captured_entries() {
        let a = item("a", "C:\\q\\op-1\\00-a");
        let mut b = item("b", "C:\\q\\op-1\\01-b");
        b.operation_id = "op-2".into();
        let forward = inventory_revision(&[a.clone(), b.clone()]);
        let reverse = inventory_revision(&[b.clone(), a.clone()]);
        assert_eq!(forward, reverse);

        b.status = QuarantineStatus::Missing;
        let without_b = inventory_revision(&[a.clone(), b]);
        assert_eq!(without_b, inventory_revision(&[a]));
        assert_ne!(forward, without_b);
    }

    #[test]
    fn a_crash_never_promotes_an_inflight_purge_to_success() {
        let preview = preview();
        let mut record = PurgeAuditRecord::new("pa-1".into(), &preview, 20, Some(1000));
        record.state = PurgeAttemptState::Running;
        record.items[0].outcome = PurgeItemOutcome::Purging;
        assert!(reconcile_purge_attempt(&mut record, 30));
        assert_eq!(record.state, PurgeAttemptState::Interrupted);
        assert_eq!(record.items[0].outcome, PurgeItemOutcome::Uncertain);
        assert_eq!(record.after_available_bytes, None);
        assert_eq!(record.observed_reclaimed_bytes, None);
        assert!(!purge_may_start_next(&record, false));
        assert!(!reconcile_purge_attempt(&mut record, 31));

        record_interrupted_observation(&mut record, 0, Some(true));
        assert!(record.items[0].note.contains("may be partially deleted"));
        record_interrupted_observation(&mut record, 0, Some(false));
        assert!(record.items[0].note.contains("not found"));
        record_interrupted_observation(&mut record, 0, None);
        assert!(record.items[0].note.contains("could not be inspected"));
        assert_eq!(record.items[0].outcome, PurgeItemOutcome::Uncertain);
    }

    #[test]
    fn cancellation_stops_between_items_and_reports_partial_truthfully() {
        let preview = preview();
        let mut record = PurgeAuditRecord::new("pa-1".into(), &preview, 20, None);
        record.state = PurgeAttemptState::Running;
        record.items[0].outcome = PurgeItemOutcome::Purged;
        record.items[0].verification = Some("absent after deletion".into());
        assert_eq!(
            purge_terminal_state(&record, false),
            PurgeAttemptState::Completed
        );
        assert_eq!(
            purge_terminal_state(&record, true),
            PurgeAttemptState::Cancelled
        );
        assert!(!purge_may_start_next(&record, true));

        record.items[0].outcome = PurgeItemOutcome::PartiallyPurged;
        assert_eq!(
            purge_terminal_state(&record, false),
            PurgeAttemptState::Partial
        );

        record.items[0].outcome = PurgeItemOutcome::Uncertain;
        assert_eq!(
            purge_terminal_state(&record, false),
            PurgeAttemptState::Interrupted
        );
    }

    #[test]
    fn audit_schema_round_trips_rejects_unknown_fields_and_requires_verification() {
        let preview = preview();
        let mut record = PurgeAuditRecord::new("pa-1".into(), &preview, 20, Some(1));
        record.state = PurgeAttemptState::Completed;
        record.finished_at_unix_ms = Some(21);
        record.items[0].outcome = PurgeItemOutcome::Purged;
        record.items[0].verification = Some("absent after deletion".into());
        let journal = PurgeAuditJournal {
            schema_version: PURGE_SCHEMA_VERSION,
            attempts: vec![record],
        };
        let json =
            String::from_utf8(purge_audit_to_json(&journal).expect("serialize")).expect("utf8");
        let parsed = purge_audit_from_json(&json).expect("parse");
        assert_eq!(parsed.attempts.len(), 1);
        let tampered = json.replace("\"state\"", "\"unexpected\": true, \"state\"");
        assert!(purge_audit_from_json(&tampered).is_err());

        let mut unverified = parsed;
        unverified.attempts[0].items[0].verification = None;
        assert!(validate_purge_audit(&unverified).is_err());
    }

    #[test]
    fn audit_pruning_never_discards_irreversible_outcomes() {
        let preview = preview();
        let mut journal = PurgeAuditJournal::default();
        for index in 0..MAX_PURGE_ATTEMPTS {
            let mut record =
                PurgeAuditRecord::new(format!("pa-{index}"), &preview, 20 + index as u64, Some(1));
            record.state = PurgeAttemptState::Completed;
            record.finished_at_unix_ms = Some(21);
            record.items[0].outcome = PurgeItemOutcome::Purged;
            record.items[0].verification = Some("absent".into());
            journal.attempts.push(record);
        }
        journal.attempts[5].state = PurgeAttemptState::Interrupted;
        journal.attempts[5].items[0].outcome = PurgeItemOutcome::Uncertain;
        journal.attempts[6].state = PurgeAttemptState::Partial;
        journal.attempts[6].items[0].outcome = PurgeItemOutcome::PartiallyPurged;
        assert!(!prune_purge_audit(&mut journal));
        assert_eq!(journal.attempts.len(), MAX_PURGE_ATTEMPTS);
        assert!(
            journal
                .attempts
                .iter()
                .any(|attempt| attempt.attempt_id == "pa-5")
        );
        assert!(
            journal
                .attempts
                .iter()
                .any(|attempt| attempt.attempt_id == "pa-6")
        );

        let mut all_uncertain = PurgeAuditJournal::default();
        for index in 0..MAX_PURGE_ATTEMPTS {
            let mut record =
                PurgeAuditRecord::new(format!("pa-{index}"), &preview, 20 + index as u64, Some(1));
            record.state = PurgeAttemptState::Interrupted;
            record.finished_at_unix_ms = Some(21);
            record.items[0].outcome = PurgeItemOutcome::Uncertain;
            all_uncertain.attempts.push(record);
        }
        assert!(!prune_purge_audit(&mut all_uncertain));
    }

    #[test]
    fn policy_rejects_even_valid_model_authorization() {
        let preview = preview();
        let result = validate_purge_redeem(
            &preview,
            PurgeRedeem {
                preview_id: &preview.preview_id,
                authorization_token: &preview.authorization_token,
                confirmed: true,
                acknowledgement: PURGE_CONSENT_STATEMENT,
                now_unix_ms: preview.created_at_unix_ms,
                inventory_revision: &preview.inventory_revision,
                consumed: false,
            },
        );
        assert_eq!(result, Err(PurgeBlockReason::PermanentlyDisabled));
        assert!(!preview.is_redeemable_after(preview.created_at_unix_ms));
        assert!(
            build_purge_preview(&[candidate()], "preview", "token", "revision", None, 10)
                .unwrap_err()
                .contains("disabled")
        );
    }

    #[test]
    fn disabled_policy_denies_malformed_expired_replayed_and_constructed_previews() {
        let valid = preview();
        let malformed = PurgePreview::default();
        let cases = [
            (
                &valid,
                "wrong",
                "wrong",
                "wrong",
                false,
                false,
                u64::MAX,
                "wrong",
            ),
            (
                &valid,
                valid.preview_id.as_str(),
                valid.authorization_token.as_str(),
                PURGE_CONSENT_STATEMENT,
                true,
                false,
                u64::MAX,
                valid.inventory_revision.as_str(),
            ),
            (
                &valid,
                valid.preview_id.as_str(),
                valid.authorization_token.as_str(),
                PURGE_CONSENT_STATEMENT,
                true,
                true,
                valid.created_at_unix_ms,
                valid.inventory_revision.as_str(),
            ),
            (
                &malformed,
                "",
                "",
                PURGE_CONSENT_STATEMENT,
                true,
                false,
                0,
                "",
            ),
        ];
        for (preview, id, token, acknowledgement, confirmed, consumed, now, revision) in cases {
            assert_eq!(
                validate_purge_redeem(
                    preview,
                    PurgeRedeem {
                        preview_id: id,
                        authorization_token: token,
                        confirmed,
                        acknowledgement,
                        now_unix_ms: now,
                        inventory_revision: revision,
                        consumed,
                    }
                ),
                Err(PurgeBlockReason::PermanentlyDisabled)
            );
            assert!(!preview.is_redeemable_after(now));
        }
    }

    #[test]
    fn later_non_attempt_cannot_hide_an_uncertain_outcome() {
        let preview = preview();
        let mut first = PurgeAuditRecord::new("first".into(), &preview, 20, Some(100));
        first.state = PurgeAttemptState::Interrupted;
        first.finished_at_unix_ms = Some(21);
        first.items[0].outcome = PurgeItemOutcome::Uncertain;
        let mut later = PurgeAuditRecord::new("later".into(), &preview, 22, Some(100));
        later.state = PurgeAttemptState::Failed;
        later.finished_at_unix_ms = Some(23);
        later.items[0].outcome = PurgeItemOutcome::NotAttempted;
        let operation = first.items[0].operation_id.clone();
        let path = first.items[0].quarantine_path.clone();
        let audit = PurgeAuditJournal {
            schema_version: PURGE_SCHEMA_VERSION,
            attempts: vec![first, later],
        };
        assert_eq!(
            latest_purge_state(&audit, &operation, &path)
                .unwrap()
                .outcome,
            PurgeItemOutcome::Uncertain
        );
    }

    #[test]
    fn save_size_estimate_saturates_and_never_becomes_a_promise() {
        let mut a = candidate();
        a.item.allocated_bytes = u64::MAX;
        let mut b = candidate();
        b.item.path = "other".into();
        b.item.quarantine_path = Some("C:\\quarantine\\op-1\\01-target".into());
        b.item.allocated_bytes = 10;
        let preview = build_purge_preview_model(&[a, b], "pp-9", "tok-9", "rev-9", None, 10)
            .expect("preview");
        assert_eq!(preview.estimated_allocated_bytes, u64::MAX);
        assert!(
            preview
                .limitations
                .iter()
                .any(|line| line.contains("not an exact"))
        );
    }
}
