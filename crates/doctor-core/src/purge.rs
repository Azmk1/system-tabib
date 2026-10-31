//! Policy model for a future, separately approved irreversible purge.
//!
//! This module is deliberately **inert**. It has no filesystem access, no
//! Tauri command, no UI and no generic delete helper. It defines the contract a
//! later purge milestone must satisfy before it is allowed to be built:
//!
//! * every item is re-identified immediately before it is shown;
//! * consent is explicit, fresh, one-shot and separate from selection;
//! * a preview is never authorization, and an exported preview is never
//!   redeemable;
//! * a crash or cancellation never turns an uncertain item into a success;
//! * permanent loss is stated, not inferred from a "regenerable" label.
//!
//! Keeping this model testable now means the dangerous executor can later be
//! reviewed against a fixed policy instead of inventing one while holding a
//! delete handle.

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

/// The only sentence a future consent control may present. The shell does not
/// decide this text; the core owns it so a UI change cannot quietly soften it.
pub const PURGE_CONSENT_STATEMENT: &str = "I understand these selected quarantine entries will be permanently removed and cannot be restored by System Doctor.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeBlockReason {
    ConsentRequired,
    PreviewExpired,
    PreviewMismatch,
    PreviewAlreadyUsed,
    NoItems,
    TooManyItems,
    NotCaptured,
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
}

impl PurgeBlockReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::ConsentRequired => "explicit irreversible consent was not given",
            Self::PreviewExpired => "the purge preview expired",
            Self::PreviewMismatch => "the purge preview does not match this request",
            Self::PreviewAlreadyUsed => "the purge preview was already consumed",
            Self::NoItems => "no purgeable items were selected",
            Self::TooManyItems => "too many items were selected for one purge",
            Self::NotCaptured => "the item is not a captured quarantine entry",
            Self::Missing => "the quarantine entry is missing",
            Self::Inaccessible => "the quarantine entry cannot be inspected",
            Self::IdentityMismatch => "the quarantine identity changed",
            Self::ReparsePoint => "the quarantine entry is a reparse point",
            Self::OutsideRecoveryRoot => "the entry is outside the recovery root",
            Self::OriginalPathExists => "the original path exists again",
            Self::DuplicateLocation => "two selected records point at the same quarantine location",
            Self::UncertainQuarantineState => "the quarantine inventory is uncertain",
            Self::JournalUnavailable => "the cleanup audit journal is unavailable",
            Self::OperationInProgress => "another cleanup or restore is in progress",
        }
    }
}

/// Fresh, metadata-only observation of one quarantine entry. A future platform
/// verifier must fill this immediately before a purge preview is issued. The
/// model never treats journal metadata as sufficient identity evidence.
#[derive(Debug, Clone, Default)]
pub struct PurgeObservation {
    pub exists: bool,
    pub accessible: bool,
    pub is_directory: bool,
    pub is_reparse_point: bool,
    pub identity_matches: bool,
    pub original_exists: bool,
    pub inside_recovery_root: bool,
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
    pub warnings: Vec<String>,
    pub limitations: Vec<String>,
}

impl PurgePreview {
    /// A preview is a review document. It carries no token that a different
    /// process, an export, or a later session may redeem.
    pub fn is_redeemable_after(&self, now_unix_ms: u64) -> bool {
        now_unix_ms < self.expires_at_unix_ms
    }
}

impl Default for PurgePreview {
    fn default() -> Self {
        Self {
            schema_version: PURGE_SCHEMA_VERSION,
            preview_id: String::new(),
            created_at_unix_ms: 0,
            expires_at_unix_ms: 0,
            irreversible: true,
            consent_statement: PURGE_CONSENT_STATEMENT.into(),
            items: Vec::new(),
            blocked: Vec::new(),
            estimated_allocated_bytes: 0,
            estimated_logical_bytes: 0,
            warnings: vec![
                "Permanent purge is not implemented in this build. This preview is policy data only."
                    .into(),
            ],
            limitations: Vec::new(),
        }
    }
}

/// Build the review-only preview. Any candidate that fails a fresh identity or
/// location check is listed as blocked, never silently dropped.
pub fn build_purge_preview(
    candidates: &[PurgeCandidate],
    preview_id: &str,
    now_unix_ms: u64,
) -> Result<PurgePreview, String> {
    if candidates.is_empty() {
        return Err(PurgeBlockReason::NoItems.label().into());
    }
    if candidates.len() > MAX_PURGE_ITEMS {
        return Err(PurgeBlockReason::TooManyItems.label().into());
    }
    if preview_id.is_empty() || preview_id.len() > 128 {
        return Err("the purge preview identifier is invalid".into());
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
                PurgeBlockReason::NotCaptured,
                format!(
                    "Only a captured entry that still passes restore safety can be considered; status is {}.",
                    item.status.label()
                ),
            ));
            continue;
        }
        if let Some(reason) = check_observation(observation) {
            blocked.push(blocked_item(item, reason, reason.label().into()));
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
                item.limitations
                    .clone()
                    .unwrap_or_else(|| "The recorded size is a scan-time estimate.".into()),
            ],
        });
    }

    let mut warnings = Vec::new();
    if items.is_empty() {
        warnings.push(
            "No selected record passed fresh identity checks. The preview remains review-only and cannot be redeemed."
                .into(),
        );
    }
    if !blocked.is_empty() {
        warnings.push(format!(
            "{} selected record(s) were blocked by fresh identity checks and will not be purged.",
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
        created_at_unix_ms: now_unix_ms,
        expires_at_unix_ms: now_unix_ms.saturating_add(PURGE_PREVIEW_TTL_MS),
        irreversible: true,
        consent_statement: PURGE_CONSENT_STATEMENT.into(),
        items,
        blocked,
        estimated_allocated_bytes: allocated,
        estimated_logical_bytes: logical,
        warnings,
        limitations: vec![
            "Permanent purge is not implemented in this build. Nothing in this preview can delete a file."
                .into(),
            "Sizes are journal-time estimates, not an exact measurement. Hard links, compression, sparse files and cluster slack can make reclaimed space differ."
                .into(),
            "A preview is not authorization. A future executor must re-verify every item and collect fresh one-shot consent."
                .into(),
            "Recovery alternatives: restore the entry first, or inspect it in the quarantine directory. Purge removes that option."
                .into(),
            "Locked or changed entries must fail closed; no force option exists in this contract."
                .into(),
        ],
    })
}

fn check_observation(observation: &PurgeObservation) -> Option<PurgeBlockReason> {
    if !observation.exists {
        return Some(PurgeBlockReason::Missing);
    }
    if !observation.accessible {
        return Some(PurgeBlockReason::Inaccessible);
    }
    if observation.is_reparse_point {
        return Some(PurgeBlockReason::ReparsePoint);
    }
    if !observation.is_directory {
        return Some(PurgeBlockReason::IdentityMismatch);
    }
    if !observation.identity_matches {
        return Some(PurgeBlockReason::IdentityMismatch);
    }
    if !observation.inside_recovery_root {
        return Some(PurgeBlockReason::OutsideRecoveryRoot);
    }
    if observation.original_exists {
        return Some(PurgeBlockReason::OriginalPathExists);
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

/// Validate a redemption attempt. The caller must also atomically mark the
/// token consumed on a success path; a `true` here is not itself execution.
pub fn validate_purge_redeem(
    preview: &PurgePreview,
    preview_id: &str,
    confirmed: bool,
    now_unix_ms: u64,
    consumed: bool,
) -> Result<(), PurgeBlockReason> {
    if !confirmed {
        return Err(PurgeBlockReason::ConsentRequired);
    }
    if consumed {
        return Err(PurgeBlockReason::PreviewAlreadyUsed);
    }
    if preview.preview_id != preview_id || preview.schema_version != PURGE_SCHEMA_VERSION {
        return Err(PurgeBlockReason::PreviewMismatch);
    }
    if now_unix_ms >= preview.expires_at_unix_ms {
        return Err(PurgeBlockReason::PreviewExpired);
    }
    if preview.items.is_empty() || !preview.irreversible {
        return Err(PurgeBlockReason::NoItems);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeAttemptState {
    Running,
    Completed,
    Partial,
    Failed,
    Cancelled,
    Interrupted,
}

impl PurgeAttemptState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeItemOutcome {
    Pending,
    Purging,
    Purged,
    Failed,
    VerificationFailed,
    NotAttempted,
}

/// Durable record a future executor must write before touching an item and
/// update after each outcome. The record is never inferred from a completed
/// process exit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeAuditItem {
    pub operation_id: String,
    pub path: String,
    pub quarantine_path: String,
    pub identity: FileIdentity,
    pub estimated_allocated_bytes: u64,
    pub outcome: PurgeItemOutcome,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PurgeAuditRecord {
    pub schema_version: u32,
    pub attempt_id: String,
    pub preview_id: String,
    pub consented_at_unix_ms: u64,
    pub started_at_unix_ms: u64,
    pub finished_at_unix_ms: Option<u64>,
    pub state: PurgeAttemptState,
    pub items: Vec<PurgeAuditItem>,
    pub before_available_bytes: Option<u64>,
    pub after_available_bytes: Option<u64>,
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
            consented_at_unix_ms: now_unix_ms,
            started_at_unix_ms: now_unix_ms,
            finished_at_unix_ms: None,
            state: PurgeAttemptState::Running,
            items: preview
                .items
                .iter()
                .map(|item| PurgeAuditItem {
                    operation_id: item.operation_id.clone(),
                    path: item.path.clone(),
                    quarantine_path: item.quarantine_path.clone(),
                    identity: item.identity.clone(),
                    estimated_allocated_bytes: item.allocated_bytes,
                    outcome: PurgeItemOutcome::Pending,
                    note: "Waiting to be re-verified.".into(),
                })
                .collect(),
            before_available_bytes,
            after_available_bytes: None,
            note: None,
        }
    }
}

/// Reconcile an audit record after a crash. A `Purging` item is never promoted
/// to `Purged`: without post-action verification its state is unknown. No item
/// is retried automatically.
pub fn reconcile_purge_attempt(record: &mut PurgeAuditRecord, now_unix_ms: u64) -> bool {
    if record.state != PurgeAttemptState::Running {
        return false;
    }
    record.state = PurgeAttemptState::Interrupted;
    record.finished_at_unix_ms = Some(now_unix_ms);
    record.note = Some(
        "The application stopped during the purge. Items marked purging have an unknown outcome; inspect the quarantine directory before taking further action. Nothing was retried."
            .into(),
    );
    for item in &mut record.items {
        match item.outcome {
            PurgeItemOutcome::Purging => {
                item.outcome = PurgeItemOutcome::VerificationFailed;
                item.note =
                    "The process stopped during this item; its permanent removal is unverified."
                        .into();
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

/// Whether the next item may start. Cancellation is checked at the boundary
/// between items; it never claims that an in-flight Windows operation can be
/// interrupted.
pub fn purge_may_start_next(record: &PurgeAuditRecord, cancel_requested: bool) -> bool {
    !cancel_requested
        && record.state == PurgeAttemptState::Running
        && record
            .items
            .iter()
            .any(|item| item.outcome == PurgeItemOutcome::Pending)
}

/// A successful purge is only terminal after verification; a cancelled or
/// interrupted attempt never reports success even if every started item
/// happened to finish.
pub fn purge_terminal_state(
    record: &PurgeAuditRecord,
    cancel_requested: bool,
) -> PurgeAttemptState {
    let completed = record
        .items
        .iter()
        .filter(|item| item.outcome == PurgeItemOutcome::Purged)
        .count();
    if cancel_requested {
        return PurgeAttemptState::Cancelled;
    }
    if record
        .items
        .iter()
        .any(|item| matches!(item.outcome, PurgeItemOutcome::VerificationFailed))
    {
        return PurgeAttemptState::Interrupted;
    }
    if completed == record.items.len() {
        PurgeAttemptState::Completed
    } else if completed > 0 {
        PurgeAttemptState::Partial
    } else {
        PurgeAttemptState::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::CleanupOperationState;
    use crate::diagnosis::Confidence;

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
            outcome: crate::cleanup::CleanupTargetOutcome::Moved,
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
        }
    }

    fn ready() -> PurgeObservation {
        PurgeObservation {
            exists: true,
            accessible: true,
            is_directory: true,
            identity_matches: true,
            inside_recovery_root: true,
            ..PurgeObservation::default()
        }
    }

    fn candidate() -> PurgeCandidate {
        PurgeCandidate {
            item: item("target", "C:\\quarantine\\op-1\\00-target"),
            observation: ready(),
        }
    }

    #[test]
    fn only_freshly_verified_captured_entries_become_preview_items() {
        let preview = build_purge_preview(&[candidate()], "pp-1", 10).expect("preview");
        assert_eq!(preview.items.len(), 1);
        assert!(preview.blocked.is_empty());
        assert_eq!(preview.estimated_allocated_bytes, 42 * 1024 * 1024);
        assert_eq!(preview.estimated_logical_bytes, 40 * 1024 * 1024);
        assert!(preview.irreversible);
        assert!(
            preview
                .limitations
                .iter()
                .any(|w| w.contains("not implemented"))
        );
        assert!(preview.limitations.iter().any(|w| w.contains("Hard links")));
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
        ];
        for (observation, expected) in cases {
            let preview = build_purge_preview(
                &[PurgeCandidate {
                    item: item("target", "C:\\quarantine\\op-1\\00-target"),
                    observation,
                }],
                "pp-2",
                10,
            )
            .expect("blocked items remain visible for review");
            assert!(preview.items.is_empty());
            assert_eq!(preview.blocked.len(), 1);
            assert_eq!(preview.blocked[0].reason, expected);
            assert_eq!(
                validate_purge_redeem(&preview, "pp-2", true, 20, false),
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
        let preview = build_purge_preview(&[first.clone(), second], "pp-3", 10).expect("preview");
        assert_eq!(preview.items.len(), 1);
        assert_eq!(preview.blocked.len(), 1);
        assert_eq!(
            preview.blocked[0].reason,
            PurgeBlockReason::DuplicateLocation
        );

        first.item.status = QuarantineStatus::Uncertain;
        let blocked = build_purge_preview(&[first], "pp-4", 10).expect("review preview");
        assert!(blocked.items.is_empty());
        assert_eq!(blocked.blocked[0].reason, PurgeBlockReason::NotCaptured);
    }

    #[test]
    fn preview_is_fresh_one_shot_and_consent_bound() {
        let preview = build_purge_preview(&[candidate()], "pp-5", 10).expect("preview");
        assert_eq!(
            validate_purge_redeem(&preview, "wrong", true, 20, false),
            Err(PurgeBlockReason::PreviewMismatch)
        );
        assert_eq!(
            validate_purge_redeem(&preview, "pp-5", false, 20, false),
            Err(PurgeBlockReason::ConsentRequired)
        );
        assert_eq!(
            validate_purge_redeem(&preview, "pp-5", true, 20, true),
            Err(PurgeBlockReason::PreviewAlreadyUsed)
        );
        assert_eq!(
            validate_purge_redeem(&preview, "pp-5", true, 10 + PURGE_PREVIEW_TTL_MS, false),
            Err(PurgeBlockReason::PreviewExpired)
        );
        assert_eq!(
            validate_purge_redeem(&preview, "pp-5", true, 10, false),
            Ok(())
        );
    }

    #[test]
    fn a_crash_never_promotes_an_inflight_purge_to_success() {
        let preview = build_purge_preview(&[candidate()], "pp-6", 10).expect("preview");
        let mut record = PurgeAuditRecord::new("op-1".into(), &preview, 20, Some(1000));
        record.items[0].outcome = PurgeItemOutcome::Purging;
        assert!(reconcile_purge_attempt(&mut record, 30));
        assert_eq!(record.state, PurgeAttemptState::Interrupted);
        assert_eq!(
            record.items[0].outcome,
            PurgeItemOutcome::VerificationFailed
        );
        assert!(!purge_may_start_next(&record, false));
        assert!(!reconcile_purge_attempt(&mut record, 31));
    }

    #[test]
    fn cancellation_stops_between_items_and_reports_partial_truthfully() {
        let preview = build_purge_preview(&[candidate()], "pp-7", 10).expect("preview");
        let mut record = PurgeAuditRecord::new("op-1".into(), &preview, 20, None);
        record.items[0].outcome = PurgeItemOutcome::Purged;
        assert_eq!(
            purge_terminal_state(&record, false),
            PurgeAttemptState::Completed
        );
        assert_eq!(
            purge_terminal_state(&record, true),
            PurgeAttemptState::Cancelled
        );
        assert!(!purge_may_start_next(&record, true));
    }

    #[test]
    fn audit_schema_round_trips_and_rejects_unknown_fields() {
        let preview = build_purge_preview(&[candidate()], "pp-8", 10).expect("preview");
        let record = PurgeAuditRecord::new("op-1".into(), &preview, 20, None);
        let json = serde_json::to_string(&record).expect("serialize");
        let parsed: PurgeAuditRecord = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed.items.len(), 1);
        let tampered = json.replace("\"state\"", "\"unexpected\": true, \"state\"");
        assert!(serde_json::from_str::<PurgeAuditRecord>(&tampered).is_err());
    }

    #[test]
    fn save_size_estimate_saturates_and_never_becomes_a_promise() {
        let mut a = candidate();
        a.item.allocated_bytes = u64::MAX;
        let mut b = candidate();
        b.item.path = "other".into();
        b.item.quarantine_path = Some("C:\\quarantine\\op-1\\01-target".into());
        b.item.allocated_bytes = 10;
        let preview = build_purge_preview(&[a, b], "pp-9", 10).expect("preview");
        assert_eq!(preview.estimated_allocated_bytes, u64::MAX);
        assert!(
            preview
                .limitations
                .iter()
                .any(|line| line.contains("not an exact"))
        );
    }
}
