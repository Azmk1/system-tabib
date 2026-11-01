//! Phase 2C cleanup orchestration.
//!
//! The shell owns the short-lived preview token, the single execution worker
//! and the local audit journal. `doctor-core` decides eligibility and
//! `doctor-platform` performs the identity-checked quarantine move. No command
//! here deletes, overwrites, requests elevation or accepts an exported plan as
//! authorization.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use doctor_core::cleanup::{
    CleanupDashboard, CleanupJournal, CleanupObservation, CleanupOperation, CleanupOperationState,
    CleanupPreview, CleanupPreviewInput, CleanupPreviewTarget, CleanupProgress,
    CleanupRecoveryInfo, CleanupTargetOutcome, CleanupTargetRecord, QuarantineInventory,
    QuarantineStatus, allowlisted_cleanup_kind, build_cleanup_preview, classify_quarantine_target,
    evaluate_cleanup_target, journal_from_json, journal_to_json, prune_journal,
    reconcile_interrupted_journal, summarize_quarantine, validate_cleanup_redeem,
};
use doctor_core::purge::{
    MAX_PURGE_ITEMS, PURGE_CONSENT_STATEMENT, PurgeAttemptState, PurgeAuditItem, PurgeAuditJournal,
    PurgeAuditRecord, PurgeCandidate, PurgeDashboard, PurgeItemOutcome, PurgePreview,
    PurgePreviewItem, PurgeProgress, PurgeRedeem, build_purge_preview, inventory_revision,
    latest_purge_state, prune_purge_audit, purge_audit_from_json, purge_audit_to_json,
    purge_observation_block, purge_terminal_state, reconcile_purge_attempt,
    record_interrupted_observation, validate_purge_redeem,
};
use doctor_core::storage::{Classification, RegenerationEffort, ScanResult, StorageCandidate};
use doctor_platform::{
    available_bytes, count_unknown_quarantine_entries, inspect_quarantine_entry, inspect_target,
    observe_purge_entry, planned_quarantine_path, purge_quarantine_entry, quarantine_target,
    restore_target, verify_quarantine_target,
};
use tauri::{AppHandle, Manager};

static PREVIEW_SEQ: AtomicU64 = AtomicU64::new(1);
static OPERATION_SEQ: AtomicU64 = AtomicU64::new(1);
static PURGE_SEQ: AtomicU64 = AtomicU64::new(1);

const PURGE_SAFETY_BLOCKER: &str = "Permanent purge is disabled: unchanged subtree contents and safe non-following traversal cannot yet be verified.";

fn require_purge_safety() -> Result<(), String> {
    Err(PURGE_SAFETY_BLOCKER.into())
}

#[derive(Clone)]
pub struct CleanupService {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    journal: CleanupJournal,
    journal_path: PathBuf,
    recovery_root: PathBuf,
    journal_error: Option<String>,
    recovery_error: Option<String>,
    preview: Option<IssuedPreview>,
    run: Option<RunHandle>,
    restoring: bool,
    purge_audit: PurgeAuditJournal,
    purge_audit_path: PathBuf,
    purge_error: Option<String>,
    purge_preview: Option<IssuedPurgePreview>,
    purge_run: Option<PurgeRunHandle>,
}

struct IssuedPreview {
    preview: CleanupPreview,
    targets: Vec<CleanupPreviewTarget>,
}

/// Everything one cleanup worker needs. Passed by value so the thread does not
/// borrow the service state.
struct RunRequest {
    operation_id: String,
    root: PathBuf,
    recovery_root: PathBuf,
    targets: Vec<CleanupPreviewTarget>,
    cancel: Arc<AtomicBool>,
    start_gate: Arc<Mutex<()>>,
    progress: Arc<Mutex<CleanupProgress>>,
}

struct RunHandle {
    operation_id: String,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<CleanupProgress>>,
    /// Serialises "may a target start now?" against cancellation. If `cancel`
    /// returns, the worker has either already passed the gate (target in
    /// flight) or will see the flag and not start another one.
    start_gate: Arc<Mutex<()>>,
    thread: Option<JoinHandle<()>>,
}

impl RunHandle {
    fn running(&self) -> bool {
        self.progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .state
            == CleanupOperationState::Running
    }
}

impl CleanupService {
    pub fn start(app: &AppHandle) -> Self {
        #[cfg(feature = "cleanup-faults")]
        if let Some(directory) = std::env::var_os("SYSTEM_DOCTOR_CLEANUP_DATA_DIR") {
            return Self::from_base(PathBuf::from(directory));
        }
        let base = app
            .path()
            .app_local_data_dir()
            .map_err(|error| format!("the local app data directory is unavailable: {error}"));
        match base {
            Ok(base) => Self::from_base(base),
            Err(error) => Self::unavailable(error),
        }
    }

    fn unavailable(detail: String) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                journal: CleanupJournal::default(),
                journal_path: PathBuf::new(),
                recovery_root: PathBuf::new(),
                journal_error: Some(detail),
                recovery_error: None,
                preview: None,
                run: None,
                restoring: false,
                purge_audit: PurgeAuditJournal::default(),
                purge_audit_path: PathBuf::new(),
                purge_error: Some("the purge audit is unavailable".into()),
                purge_preview: None,
                purge_run: None,
            })),
        }
    }

    fn from_base(base: PathBuf) -> Self {
        let recovery_root = base.join("quarantine");
        let journal_path = base.join("cleanup-journal.json");
        let recovery_error = std::fs::create_dir_all(&recovery_root)
            .err()
            .map(|error| format!("the quarantine directory is unavailable: {error}"));

        let (mut journal, mut journal_error) = match std::fs::read_to_string(&journal_path) {
            Ok(json) => match journal_from_json(&json) {
                Ok(journal) => (journal, None),
                Err(error) => (
                    CleanupJournal::default(),
                    Some(format!(
                        "The cleanup audit journal could not be read; cleanup is blocked until it is repaired, and the existing file was not overwritten: {error}"
                    )),
                ),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (CleanupJournal::default(), None)
            }
            Err(error) => (
                CleanupJournal::default(),
                Some(format!(
                    "The cleanup audit journal could not be opened; cleanup is blocked: {error}"
                )),
            ),
        };

        let mut reconciled = false;
        if journal_error.is_none() {
            reconciled |= reconcile_interrupted_journal(&mut journal, now_ms());
            reconciled |= reconcile_moving_targets(&mut journal, now_ms(), &recovery_root);
            if reconciled && let Err(error) = save_journal(&journal_path, &journal) {
                journal_error = Some(format!(
                    "The cleanup audit journal could not be updated after recovery: {error}"
                ));
            }
        }

        let purge_audit_path = base.join("purge-audit.json");
        let (mut purge_audit, mut purge_error) = match std::fs::read_to_string(&purge_audit_path) {
            Ok(json) => match purge_audit_from_json(&json) {
                Ok(audit) => (audit, None),
                Err(error) => (
                    PurgeAuditJournal::default(),
                    Some(format!(
                        "The purge audit could not be read; permanent purge is blocked until it is repaired, and the existing file was not overwritten: {error}"
                    )),
                ),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (PurgeAuditJournal::default(), None)
            }
            Err(error) => (
                PurgeAuditJournal::default(),
                Some(format!(
                    "The purge audit could not be opened; permanent purge is blocked: {error}"
                )),
            ),
        };
        if purge_error.is_none() {
            let mut purge_reconciled = false;
            for attempt in &mut purge_audit.attempts {
                purge_reconciled |= reconcile_purge_attempt(attempt, now_ms());
                for index in 0..attempt.items.len() {
                    if attempt.items[index].outcome == PurgeItemOutcome::Uncertain {
                        let present = match std::fs::symlink_metadata(
                            &attempt.items[index].quarantine_path,
                        ) {
                            Ok(_) => Some(true),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                Some(false)
                            }
                            Err(_) => None,
                        };
                        record_interrupted_observation(attempt, index, present);
                        purge_reconciled = true;
                    }
                }
            }
            if purge_reconciled
                && let Err(error) = save_purge_audit(&purge_audit_path, &purge_audit)
            {
                purge_error = Some(format!(
                    "The purge audit could not be updated after recovery: {error}"
                ));
            }
        }

        Self {
            inner: Arc::new(Mutex::new(Inner {
                journal,
                journal_path,
                recovery_root,
                journal_error,
                recovery_error,
                preview: None,
                run: None,
                restoring: false,
                purge_audit,
                purge_audit_path,
                purge_error,
                purge_preview: None,
                purge_run: None,
            })),
        }
    }

    pub fn preview(
        &self,
        root: &Path,
        scan: &ScanResult,
        selected_paths: Vec<String>,
        now_unix_ms: u64,
    ) -> Result<CleanupPreview, String> {
        if scan.state == doctor_core::storage::ScanState::Failed {
            return Err(
                "the last storage scan failed; start a new scan before cleanup review".into(),
            );
        }
        {
            let inner = self.lock();
            if let Some(error) = &inner.journal_error {
                return Err(error.clone());
            }
            if let Some(error) = &inner.recovery_error {
                return Err(error.clone());
            }
            if inner.restoring {
                return Err("a restore is in progress; wait for it to finish".into());
            }
            if inner.run.as_ref().is_some_and(RunHandle::running) {
                return Err("a cleanup operation is already running".into());
            }
        }

        let recovery_root = self.lock().recovery_root.clone();
        let mut seen = BTreeSet::new();
        let mut observations = std::collections::BTreeMap::new();
        for path in &selected_paths {
            if !seen.insert(path.clone()) {
                return Err(format!("'{path}' was selected more than once"));
            }
            let Some(candidate) = scan
                .candidates
                .iter()
                .find(|candidate| candidate.path == *path)
            else {
                return Err(format!("'{path}' is not a candidate from this scan"));
            };
            let observation = if let Ok(kind) = allowlisted_cleanup_kind(candidate) {
                inspect_target(root, path, kind, &recovery_root)
            } else {
                CleanupObservation::default()
            };
            observations.insert(path.clone(), observation);
        }

        let preview_id = new_preview_id(now_unix_ms);
        let input = CleanupPreviewInput {
            preview_id,
            created_at_unix_ms: now_unix_ms,
            recovery: CleanupRecoveryInfo {
                method: "Same-volume quarantine".into(),
                location: recovery_root.display().to_string(),
                automatic_purge: false,
                note: "The verified directory is moved by handle into the local quarantine. You can restore it while the entry exists; nothing is permanently deleted and no automatic purge runs.".into(),
            },
        };
        let preview = build_cleanup_preview(scan, &selected_paths, &observations, &input)?;

        let mut inner = self.lock();
        if let Some(error) = &inner.journal_error {
            return Err(error.clone());
        }
        if inner.run.as_ref().is_some_and(RunHandle::running) {
            return Err("a cleanup operation is already running".into());
        }
        if inner
            .purge_run
            .as_ref()
            .is_some_and(PurgeRunHandle::running)
        {
            return Err("a permanent purge is in progress; wait for it to finish".into());
        }
        inner.preview = Some(IssuedPreview {
            preview: preview.clone(),
            targets: preview.targets.clone(),
        });
        Ok(preview)
    }

    pub fn execute(
        &self,
        preview_id: &str,
        confirmed: bool,
        scan: &ScanResult,
        now_unix_ms: u64,
    ) -> Result<CleanupDashboard, String> {
        let mut inner = self.lock();
        self.reap_finished(&mut inner);
        if let Some(error) = &inner.journal_error {
            return Err(error.clone());
        }
        if let Some(error) = &inner.recovery_error {
            return Err(error.clone());
        }
        if inner.restoring {
            return Err("a restore is in progress; wait for it to finish".into());
        }
        if inner.run.as_ref().is_some_and(RunHandle::running) {
            return Err("a cleanup operation is already running".into());
        }
        if inner
            .purge_run
            .as_ref()
            .is_some_and(PurgeRunHandle::running)
        {
            return Err("a permanent purge is in progress; wait for it to finish".into());
        }
        let preview = inner
            .preview
            .as_ref()
            .ok_or_else(|| "prepare a fresh cleanup preview first".to_string())?;
        if preview.preview.preview_id != preview_id {
            return Err("the cleanup preview is stale or does not match this request".into());
        }
        validate_cleanup_redeem(
            &preview.preview,
            preview_id,
            confirmed,
            now_unix_ms,
            &scan.root,
            scan.finished_at_unix_ms,
        )
        .map_err(|reason| reason.label().to_string())?;
        if preview.targets.is_empty() {
            return Err("the cleanup preview contains no eligible targets".into());
        }
        if !prune_journal(&mut inner.journal) {
            return Err(
                "the audit journal is full of recoverable operations; restore them before starting another cleanup"
                    .into(),
            );
        }
        let issued = inner.preview.take().expect("preview was checked");
        let operation_id = new_operation_id(now_unix_ms);
        let before = available_bytes(Path::new(&scan.root));
        let operation = CleanupOperation {
            id: operation_id.clone(),
            created_at_unix_ms: now_unix_ms,
            confirmed_at_unix_ms: Some(now_unix_ms),
            finished_at_unix_ms: None,
            state: CleanupOperationState::Running,
            scan_root: scan.root.clone(),
            recovery_root: inner.recovery_root.display().to_string(),
            targets: issued
                .targets
                .iter()
                .map(|target| CleanupTargetRecord {
                    path: target.path.clone(),
                    kind: target.kind,
                    identity: target.identity.clone(),
                    allocated_bytes: target.allocated_bytes,
                    logical_bytes: Some(target.logical_bytes),
                    risk: Some(target.risk),
                    confidence: Some(target.confidence),
                    evidence: Some(target.evidence.clone()),
                    impact: Some(target.impact.clone()),
                    regeneration: Some(target.regeneration.clone()),
                    limitations: Some(target.limitations.clone()),
                    captured_dir_write_unix_ms: None,
                    quarantine_path: None,
                    outcome: CleanupTargetOutcome::Pending,
                    note: "Waiting to start.".into(),
                    moved_at_unix_ms: None,
                    restored_at_unix_ms: None,
                })
                .collect(),
            requested_allocated_bytes: issued.targets.iter().fold(0u64, |sum, target| {
                sum.saturating_add(target.allocated_bytes)
            }),
            before_available_bytes: before,
            after_available_bytes: None,
            note: None,
        };
        inner.journal.operations.push(operation);
        if let Err(error) = save_locked(&mut inner) {
            inner.journal.operations.pop();
            inner.preview = Some(issued);
            return Err(format!(
                "the cleanup could not be audited, so it was not started: {error}"
            ));
        }

        let progress = Arc::new(Mutex::new(CleanupProgress {
            operation_id: operation_id.clone(),
            state: CleanupOperationState::Running,
            started_at_unix_ms: now_unix_ms,
            current_path: None,
            completed_targets: 0,
            total_targets: issued.targets.len(),
            cancel_requested: false,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let start_gate = Arc::new(Mutex::new(()));
        inner.run = Some(RunHandle {
            operation_id: operation_id.clone(),
            cancel: Arc::clone(&cancel),
            progress: Arc::clone(&progress),
            start_gate: Arc::clone(&start_gate),
            thread: None,
        });
        let request = RunRequest {
            operation_id: operation_id.clone(),
            root: PathBuf::from(&scan.root),
            recovery_root: inner.recovery_root.clone(),
            targets: issued.targets,
            cancel,
            start_gate,
            progress,
        };
        let service = self.clone();
        drop(inner);

        let spawned = thread::Builder::new()
            .name("doctor-cleanup".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(move || service.run_operation(request));
        match spawned {
            Ok(handle) => {
                let mut inner = self.lock();
                if let Some(run) = inner.run.as_mut()
                    && run.operation_id == operation_id
                {
                    run.thread = Some(handle);
                }
            }
            Err(error) => {
                let mut inner = self.lock();
                if let Some(operation) = inner
                    .journal
                    .operations
                    .iter_mut()
                    .find(|operation| operation.id == operation_id)
                {
                    operation.state = CleanupOperationState::Failed;
                    operation.finished_at_unix_ms = Some(now_ms());
                    operation.note = Some(format!("The cleanup worker could not start: {error}"));
                }
                let _ = save_locked(&mut inner);
                inner.run = None;
                return Err(format!("the cleanup worker could not start: {error}"));
            }
        }
        let mut inner = self.lock();
        Ok(self.dashboard_locked(&mut inner))
    }

    pub fn cancel(&self) -> CleanupDashboard {
        let target = {
            let inner = self.lock();
            inner.run.as_ref().map(|run| {
                (
                    Arc::clone(&run.start_gate),
                    Arc::clone(&run.cancel),
                    Arc::clone(&run.progress),
                )
            })
        };
        if let Some((gate, cancel, progress)) = target {
            // Acquire the start gate before publishing the flag. Once this
            // returns, the worker cannot cross the gate for a new target
            // without seeing cancellation; a target already past the gate is
            // explicitly in flight.
            let _gate = gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            cancel.store(true, Ordering::Relaxed);
            progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .cancel_requested = true;
        }
        self.status()
    }

    pub fn status(&self) -> CleanupDashboard {
        let mut inner = self.lock();
        self.reap_finished(&mut inner);
        self.dashboard_locked(&mut inner)
    }

    /// Read-only inventory of journal-known quarantine entries. Metadata only;
    /// it never walks unknown directories and never changes the journal.
    pub fn inventory(&self) -> Result<QuarantineInventory, String> {
        let (journal, purge_audit, recovery_root, generated_at) = {
            let mut inner = self.lock();
            self.reap_finished(&mut inner);
            if let Some(error) = &inner.journal_error {
                return Err(error.clone());
            }
            if let Some(error) = &inner.recovery_error {
                return Err(error.clone());
            }
            if let Some(error) = &inner.purge_error {
                return Err(format!(
                    "quarantine inventory is unavailable because the purge audit cannot be read: {error}"
                ));
            }
            (
                inner.journal.clone(),
                inner.purge_audit.clone(),
                inner.recovery_root.clone(),
                now_ms(),
            )
        };
        Ok(inventory_snapshot(
            &journal,
            &purge_audit,
            &recovery_root,
            generated_at,
        ))
    }
    pub fn restore(
        &self,
        operation_id: &str,
        relative: &str,
        confirmed: bool,
        now_unix_ms: u64,
    ) -> Result<CleanupDashboard, String> {
        if !confirmed {
            return Err("explicit confirmation is required to restore a quarantine entry".into());
        }
        let (
            operation_index,
            target_index,
            root,
            quarantine,
            identity,
            recovery_root,
            was_interrupted,
            previous_state,
            previous_finished_at,
        ) = {
            let mut inner = self.lock();
            if let Some(error) = &inner.journal_error {
                return Err(error.clone());
            }
            if let Some(error) = &inner.purge_error {
                return Err(format!(
                    "restore is blocked because the purge audit is unavailable: {error}"
                ));
            }
            if inner.run.as_ref().is_some_and(RunHandle::running) {
                return Err("a cleanup operation is running; wait for it to finish".into());
            }
            if inner
                .purge_run
                .as_ref()
                .is_some_and(PurgeRunHandle::running)
            {
                return Err("a permanent purge is in progress; restore is not allowed".into());
            }
            if inner.restoring {
                return Err("another restore is already in progress".into());
            }
            inner.purge_preview = None;
            let operation_index = inner
                .journal
                .operations
                .iter()
                .position(|operation| operation.id == operation_id)
                .ok_or_else(|| "the cleanup operation was not found".to_string())?;
            let target_index = inner.journal.operations[operation_index]
                .targets
                .iter()
                .position(|target| target.path == relative)
                .ok_or_else(|| "the cleanup target was not found".to_string())?;
            let purge_recorded = inner.journal.operations[operation_index].targets[target_index]
                .quarantine_path
                .as_deref()
                .and_then(|quarantine| {
                    latest_purge_state(&inner.purge_audit, operation_id, quarantine)
                });
            if let Some(purge) = purge_recorded
                && matches!(
                    purge.outcome,
                    PurgeItemOutcome::Pending
                        | PurgeItemOutcome::Purging
                        | PurgeItemOutcome::Purged
                        | PurgeItemOutcome::PartiallyPurged
                        | PurgeItemOutcome::Failed
                        | PurgeItemOutcome::Uncertain
                )
            {
                return Err(format!(
                    "this quarantine entry has a recorded irreversible purge outcome and cannot be restored: {}",
                    purge.note
                ));
            }
            let current_recovery_root = inner.recovery_root.clone();
            let (root, quarantine, identity, recovery_root) = {
                let operation = &inner.journal.operations[operation_index];
                let target = &operation.targets[target_index];
                if !matches!(
                    target.outcome,
                    CleanupTargetOutcome::Moved | CleanupTargetOutcome::RestoreInterrupted
                ) {
                    return Err(format!(
                        "only an identity-verified moved or interrupted-restore target can be restored (current state: {})",
                        target.outcome.label()
                    ));
                }
                let quarantine = target
                    .quarantine_path
                    .clone()
                    .map(PathBuf::from)
                    .ok_or_else(|| {
                        "the quarantine path is missing from the audit record".to_string()
                    })?;
                (
                    PathBuf::from(&operation.scan_root),
                    quarantine,
                    target.identity.clone(),
                    current_recovery_root,
                )
            };
            let was_interrupted = inner.journal.operations[operation_index].targets[target_index]
                .outcome
                == CleanupTargetOutcome::RestoreInterrupted;
            let previous_state = inner.journal.operations[operation_index].state;
            let previous_finished_at =
                inner.journal.operations[operation_index].finished_at_unix_ms;
            {
                let operation = &mut inner.journal.operations[operation_index];
                operation.state = CleanupOperationState::Restoring;
                operation.finished_at_unix_ms = None;
                let target = &mut operation.targets[target_index];
                target.outcome = CleanupTargetOutcome::Restoring;
                target.note = "Restore is in progress.".into();
            }
            if let Err(error) = save_locked(&mut inner) {
                let operation = &mut inner.journal.operations[operation_index];
                operation.state = previous_state;
                operation.finished_at_unix_ms = previous_finished_at;
                let target = &mut operation.targets[target_index];
                target.outcome = CleanupTargetOutcome::Moved;
                target.note =
                    "Restore was not started because the audit journal could not be updated."
                        .into();
                return Err(error);
            }
            inner.restoring = true;
            (
                operation_index,
                target_index,
                root,
                quarantine,
                identity,
                recovery_root,
                was_interrupted,
                previous_state,
                previous_finished_at,
            )
        };

        fault_trace("restore: before pause");
        fault_pause("before-restore", &quarantine);
        let result = restore_target(&root, relative, &quarantine, &identity, &recovery_root);
        fault_trace("restore: rename returned");
        if result.is_ok() {
            fault_pause("after-restore", &root.join(relative));
        }
        let mut inner = self.lock();
        fault_trace("restore: lock reacquired");
        inner.restoring = false;
        {
            let operation = &mut inner.journal.operations[operation_index];
            let target = &mut operation.targets[target_index];
            match &result {
                Ok(()) => {
                    target.outcome = CleanupTargetOutcome::Restored;
                    target.note =
                        "Restored by handle and identity-verified at the original path.".into();
                    target.restored_at_unix_ms = Some(now_unix_ms);
                    if operation
                        .targets
                        .iter()
                        .all(|target| target.outcome == CleanupTargetOutcome::Restored)
                    {
                        operation.state = CleanupOperationState::Recovered;
                        operation.finished_at_unix_ms = Some(now_unix_ms);
                        operation.note =
                            Some("All moved targets were restored to their original paths.".into());
                    } else {
                        operation.state = previous_state;
                        operation.finished_at_unix_ms = previous_finished_at;
                    }
                }
                Err(failure) => {
                    operation.state = previous_state;
                    operation.finished_at_unix_ms = previous_finished_at;
                    target.outcome =
                        if failure.message.contains("verification failed") || was_interrupted {
                            CleanupTargetOutcome::RestoreInterrupted
                        } else {
                            CleanupTargetOutcome::Moved
                        };
                    target.note = format!("Restore failed: {}", failure.message);
                }
            }
        }
        if let Err(error) = save_locked(&mut inner) {
            inner.journal_error = Some(format!(
                "The restore outcome could not be recorded in the audit journal: {error}"
            ));
        } else {
            fault_trace("restore: journal saved");
        }
        result.map_err(|failure| failure.message)?;
        Ok(self.dashboard_locked(&mut inner))
    }

    pub fn invalidate_preview(&self) {
        let mut inner = self.lock();
        inner.preview = None;
        inner.purge_preview = None;
    }

    pub fn shutdown(&self) {
        let (run, purge) = {
            let mut inner = self.lock();
            inner.preview = None;
            inner.purge_preview = None;
            (inner.run.take(), inner.purge_run.take())
        };
        if let Some(mut purge) = purge {
            purge.cancel.store(true, Ordering::Relaxed);
            if let Some(handle) = purge.thread.take() {
                let _ = handle.join();
            }
        }
        if let Some(mut run) = run {
            run.cancel.store(true, Ordering::Relaxed);
            if let Some(handle) = run.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn run_operation(&self, request: RunRequest) {
        let RunRequest {
            operation_id,
            root,
            recovery_root,
            targets,
            cancel,
            start_gate,
            progress,
        } = request;
        let root_text = root.display().to_string();
        let mut stopped = false;
        let mut cancelled = false;
        let mut moved = 0usize;
        let mut current_index = 0usize;

        for (index, target) in targets.iter().enumerate() {
            current_index = index;
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                stopped = true;
                break;
            }
            {
                let mut state = progress
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.current_path = Some(target.path.clone());
            }
            let observation = inspect_target(&root, &target.path, target.kind, &recovery_root);
            let candidate = candidate_from_preview(target);
            let eligibility = evaluate_cleanup_target(&candidate, &root_text, &observation);
            if !eligibility.ready {
                self.fail_target(
                    &operation_id,
                    &target.path,
                    format!("{}: {}", eligibility.reason.label(), eligibility.note),
                );
                stopped = true;
                break;
            }
            let planned =
                planned_quarantine_path(&recovery_root, &operation_id, index, target.kind);
            let _gate = start_gate
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                stopped = true;
                break;
            }
            if !self.mark_moving(&operation_id, &target.path, &planned) {
                stopped = true;
                break;
            }
            drop(_gate);
            fault_pause("before-move", &root.join(&target.path));
            match quarantine_target(
                &root,
                &target.path,
                target.kind,
                &target.identity,
                &recovery_root,
                &operation_id,
                index,
            ) {
                Ok(movement) => {
                    moved += 1;
                    fault_pause("after-move", &movement.quarantine_path);
                    if !self.complete_move(
                        &operation_id,
                        &target.path,
                        &movement.quarantine_path,
                        movement.moved_at_unix_ms,
                        movement.captured_dir_write_unix_ms,
                        movement.note,
                    ) {
                        stopped = true;
                        break;
                    }
                    let mut state = progress
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    state.completed_targets = moved;
                }
                Err(failure) => {
                    self.fail_target_moved(
                        &operation_id,
                        &target.path,
                        failure.quarantine_path,
                        failure.message,
                    );
                    stopped = true;
                    break;
                }
            }
        }

        let remaining_from = if cancelled {
            current_index
        } else {
            current_index + 1
        };
        if stopped {
            let mut inner = self.lock();
            if let Some(operation) = inner
                .journal
                .operations
                .iter_mut()
                .find(|operation| operation.id == operation_id)
            {
                for target in operation.targets.iter_mut().skip(remaining_from) {
                    if target.outcome == CleanupTargetOutcome::Pending {
                        target.outcome = CleanupTargetOutcome::NotAttempted;
                        target.note = "The operation stopped before this target started.".into();
                    }
                }
            }
            drop(inner);
        }

        let final_state = if cancelled {
            CleanupOperationState::Cancelled
        } else if stopped {
            if moved > 0 {
                CleanupOperationState::Partial
            } else {
                CleanupOperationState::Failed
            }
        } else {
            CleanupOperationState::Completed
        };
        let after = available_bytes(&root);
        {
            let mut inner = self.lock();
            if let Some(operation) = inner
                .journal
                .operations
                .iter_mut()
                .find(|operation| operation.id == operation_id)
            {
                operation.state = final_state;
                operation.finished_at_unix_ms = Some(now_ms());
                operation.after_available_bytes = after;
                operation.note = Some(match final_state {
                    CleanupOperationState::Completed => {
                        "All selected targets were moved to quarantine and identity-verified.".into()
                    }
                    CleanupOperationState::Cancelled => {
                        "Cancelled. Targets already moved remain recoverable in quarantine; no further target was started.".into()
                    }
                    CleanupOperationState::Partial => {
                        "Stopped after a target could not be completed. Moved targets remain recoverable; later targets were not attempted.".into()
                    }
                    _ => "No target was moved; the operation failed before a verified move.".into(),
                });
            }
            if let Err(error) = save_locked(&mut inner) {
                inner.journal_error = Some(format!(
                    "The operation ended but its final audit state could not be written: {error}"
                ));
            }
        }
        let mut state = progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.state = final_state;
        state.current_path = None;
        state.completed_targets = moved;
    }

    fn mark_moving(&self, operation_id: &str, path: &str, planned: &Path) -> bool {
        let mut inner = self.lock();
        if inner.journal_error.is_some() {
            return false;
        }
        let Some(operation) = inner
            .journal
            .operations
            .iter_mut()
            .find(|operation| operation.id == operation_id)
        else {
            return false;
        };
        let Some(target) = operation
            .targets
            .iter_mut()
            .find(|target| target.path == path)
        else {
            return false;
        };
        target.outcome = CleanupTargetOutcome::Moving;
        target.quarantine_path = Some(planned.display().to_string());
        target.note = "Preflight passed; handle-based move is starting.".into();
        if let Err(error) = save_locked(&mut inner) {
            inner.journal_error = Some(format!(
                "The audit journal could not record the move, so no further filesystem action was taken: {error}"
            ));
            return false;
        }
        true
    }

    fn complete_move(
        &self,
        operation_id: &str,
        path: &str,
        quarantine: &Path,
        moved_at: u64,
        captured_dir_write_unix_ms: Option<u64>,
        note: String,
    ) -> bool {
        let mut inner = self.lock();
        if inner.journal_error.is_some() {
            return false;
        }
        let Some(operation) = inner
            .journal
            .operations
            .iter_mut()
            .find(|operation| operation.id == operation_id)
        else {
            return false;
        };
        let Some(target) = operation
            .targets
            .iter_mut()
            .find(|target| target.path == path)
        else {
            return false;
        };
        target.outcome = CleanupTargetOutcome::Moved;
        target.quarantine_path = Some(quarantine.display().to_string());
        target.moved_at_unix_ms = Some(moved_at);
        target.captured_dir_write_unix_ms = captured_dir_write_unix_ms;
        target.note = note;
        if let Err(error) = save_locked(&mut inner) {
            inner.journal_error = Some(format!(
                "The move succeeded but the audit journal could not record it: {error}. The on-disk journal still says the target was moving, and startup will verify the quarantine entry."
            ));
            return false;
        }
        true
    }

    fn fail_target(&self, operation_id: &str, path: &str, note: String) {
        self.update_target(operation_id, path, |target| {
            target.outcome = CleanupTargetOutcome::Failed;
            target.note = note;
        });
    }

    fn fail_target_moved(
        &self,
        operation_id: &str,
        path: &str,
        quarantine: Option<PathBuf>,
        note: String,
    ) {
        self.update_target(operation_id, path, |target| {
            target.outcome = if quarantine.is_some() {
                CleanupTargetOutcome::VerificationFailed
            } else {
                CleanupTargetOutcome::Failed
            };
            target.quarantine_path = quarantine.map(|path| path.display().to_string());
            target.note = note;
        });
    }

    fn update_target(
        &self,
        operation_id: &str,
        path: &str,
        update: impl FnOnce(&mut CleanupTargetRecord),
    ) {
        let mut inner = self.lock();
        let Some(operation) = inner
            .journal
            .operations
            .iter_mut()
            .find(|operation| operation.id == operation_id)
        else {
            return;
        };
        let Some(target) = operation
            .targets
            .iter_mut()
            .find(|target| target.path == path)
        else {
            return;
        };
        update(target);
        if let Err(error) = save_locked(&mut inner) {
            inner.journal_error = Some(format!(
                "The cleanup audit journal could not be updated: {error}"
            ));
        }
    }

    fn reap_finished(&self, inner: &mut Inner) {
        let finished = inner.run.as_ref().is_some_and(|run| !run.running());
        if !finished {
            return;
        }
        if let Some(mut run) = inner.run.take()
            && let Some(thread) = run.thread.take()
        {
            let _ = thread.join();
        }
    }

    fn dashboard_locked(&self, inner: &mut Inner) -> CleanupDashboard {
        let mut operations: Vec<CleanupOperation> = inner
            .journal
            .operations
            .iter()
            .rev()
            .take(10)
            .cloned()
            .collect();
        operations.reverse();
        let active = inner.run.as_ref().and_then(|run| {
            let progress = run
                .progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (progress.state == CleanupOperationState::Running).then(|| progress.clone())
        });
        let detail = inner
            .journal_error
            .clone()
            .or_else(|| inner.recovery_error.clone());
        CleanupDashboard {
            available: detail.is_none(),
            detail,
            active,
            operations,
            recovery_root: inner.recovery_root.display().to_string(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// One irreversible purge of already-quarantined entries. Serialized with
/// cleanup and restore through the same service lock.
struct IssuedPurgePreview {
    preview: PurgePreview,
}

struct PurgeRunHandle {
    attempt_id: String,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<PurgeProgress>>,
    start_gate: Arc<Mutex<()>>,
    thread: Option<JoinHandle<()>>,
}

impl PurgeRunHandle {
    fn running(&self) -> bool {
        matches!(
            self.progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .state,
            PurgeAttemptState::Pending | PurgeAttemptState::Running
        )
    }
}

struct PurgeRunRequest {
    attempt_id: String,
    recovery_root: PathBuf,
    items: Vec<(PurgePreviewItem, PathBuf)>,
    cancel: Arc<AtomicBool>,
    start_gate: Arc<Mutex<()>>,
    progress: Arc<Mutex<PurgeProgress>>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeSelection {
    pub operation_id: String,
    pub path: String,
}

impl CleanupService {
    /// Observe the selected quarantine entries and issue a review-only purge
    /// preview bound to the current captured inventory revision.
    pub fn purge_preview(
        &self,
        selections: Vec<PurgeSelection>,
        now_unix_ms: u64,
    ) -> Result<PurgePreview, String> {
        require_purge_safety()?;
        if selections.is_empty() {
            return Err("select at least one captured quarantine entry to review".into());
        }
        if selections.len() > MAX_PURGE_ITEMS {
            return Err(format!(
                "a purge review can contain at most {MAX_PURGE_ITEMS} entries"
            ));
        }
        let mut inner = self.lock();
        self.reap_finished(&mut inner);
        self.reap_purge_finished(&mut inner);
        if let Some(error) = &inner.purge_error {
            return Err(error.clone());
        }
        if let Some(error) = &inner.journal_error {
            return Err(error.clone());
        }
        if let Some(error) = &inner.recovery_error {
            return Err(error.clone());
        }
        if inner.restoring {
            return Err("a restore is in progress; wait for it to finish".into());
        }
        if inner.run.as_ref().is_some_and(RunHandle::running) {
            return Err("a cleanup operation is in progress; wait for it to finish".into());
        }
        if inner
            .purge_run
            .as_ref()
            .is_some_and(PurgeRunHandle::running)
        {
            return Err("a permanent purge is already in progress".into());
        }

        let journal = inner.journal.clone();
        let purge_audit = inner.purge_audit.clone();
        let recovery_root = inner.recovery_root.clone();
        let inventory = inventory_snapshot(&journal, &purge_audit, &recovery_root, now_unix_ms);
        let revision = inventory_revision(&inventory.items);
        let available = available_bytes(&recovery_root);

        let mut seen = BTreeSet::new();
        let mut candidates = Vec::new();
        for selection in selections {
            if !seen.insert((selection.operation_id.clone(), selection.path.clone())) {
                return Err(format!("'{}' was selected more than once", selection.path));
            }
            let Some(item) = inventory.items.iter().find(|item| {
                item.operation_id == selection.operation_id && item.path == selection.path
            }) else {
                return Err(format!(
                    "'{}' is not a journal-known quarantine item",
                    selection.path
                ));
            };
            if item.status != QuarantineStatus::Captured || !item.can_restore {
                return Err(format!(
                    "'{}' is not in a captured, unambiguous state: {}",
                    selection.path, item.detail
                ));
            }
            if let Some(purge) = &item.purge
                && matches!(
                    purge.outcome,
                    PurgeItemOutcome::Purged
                        | PurgeItemOutcome::PartiallyPurged
                        | PurgeItemOutcome::Uncertain
                )
            {
                return Err(format!(
                    "'{}' has a recorded irreversible outcome ({}) and cannot be selected again",
                    selection.path, purge.note
                ));
            }
            let Some(quarantine) = item.quarantine_path.as_deref() else {
                return Err(format!(
                    "'{}' has no recorded quarantine path",
                    selection.path
                ));
            };
            let Some(operation) = journal
                .operations
                .iter()
                .find(|operation| operation.id == item.operation_id)
            else {
                return Err("the recorded cleanup operation is missing from the journal".into());
            };
            let original = Path::new(&operation.scan_root).join(&item.path);
            let observation = observe_purge_entry(
                &recovery_root,
                Path::new(quarantine),
                &original,
                &item.identity,
            );
            candidates.push(PurgeCandidate {
                item: item.clone(),
                observation,
            });
        }

        let preview = build_purge_preview(
            &candidates,
            &new_purge_preview_id(now_unix_ms),
            &new_purge_token(now_unix_ms),
            &revision,
            available,
            now_unix_ms,
        )?;
        inner.purge_preview = Some(IssuedPurgePreview {
            preview: preview.clone(),
        });
        Ok(preview)
    }

    /// Redeem an issued purge preview. The token, consent sentence, inventory
    /// revision and every item identity are rechecked in Rust before the first
    /// irreversible operation is recorded.
    pub fn purge_execute(
        &self,
        preview_id: &str,
        authorization_token: &str,
        acknowledgement: &str,
        confirmed: bool,
        now_unix_ms: u64,
    ) -> Result<PurgeDashboard, String> {
        require_purge_safety()?;
        let mut inner = self.lock();
        self.reap_finished(&mut inner);
        self.reap_purge_finished(&mut inner);
        if let Some(error) = &inner.purge_error {
            return Err(error.clone());
        }
        if let Some(error) = &inner.journal_error {
            return Err(error.clone());
        }
        if let Some(error) = &inner.recovery_error {
            return Err(error.clone());
        }
        if inner.restoring {
            return Err("a restore is in progress; wait for it to finish".into());
        }
        if inner.run.as_ref().is_some_and(RunHandle::running) {
            return Err("a cleanup operation is in progress; wait for it to finish".into());
        }
        if inner
            .purge_run
            .as_ref()
            .is_some_and(PurgeRunHandle::running)
        {
            return Err("a permanent purge is already in progress".into());
        }
        let issued_preview = {
            let Some(issued) = inner.purge_preview.as_ref() else {
                return Err("prepare a fresh permanent-purge preview first".into());
            };
            if issued.preview.preview_id != preview_id {
                return Err("the purge preview is stale or does not match this request".into());
            }
            issued.preview.clone()
        };
        let journal = inner.journal.clone();
        let purge_audit = inner.purge_audit.clone();
        let recovery_root = inner.recovery_root.clone();
        let inventory = inventory_snapshot(&journal, &purge_audit, &recovery_root, now_unix_ms);
        let revision = inventory_revision(&inventory.items);
        validate_purge_redeem(
            &issued_preview,
            PurgeRedeem {
                preview_id,
                authorization_token,
                confirmed,
                acknowledgement,
                now_unix_ms,
                inventory_revision: &revision,
                consumed: false,
            },
        )
        .map_err(|reason| reason.label().to_string())?;

        let mut checks = Vec::new();
        for item in &issued_preview.items {
            let Some(current) = inventory.items.iter().find(|current| {
                current.operation_id == item.operation_id && current.path == item.path
            }) else {
                inner.purge_preview = None;
                return Err(
                    "the quarantine inventory changed after review; prepare a new purge preview"
                        .into(),
                );
            };
            if current.status != QuarantineStatus::Captured || !current.can_restore {
                inner.purge_preview = None;
                return Err(format!(
                    "'{}' is no longer in a capturable state: {}",
                    item.path, current.detail
                ));
            }
            let Some(operation) = journal
                .operations
                .iter()
                .find(|operation| operation.id == item.operation_id)
            else {
                inner.purge_preview = None;
                return Err("the recorded cleanup operation disappeared".into());
            };
            let original = Path::new(&operation.scan_root).join(&item.path);
            let observation = observe_purge_entry(
                &recovery_root,
                Path::new(&item.quarantine_path),
                &original,
                &item.identity,
            );
            if let Some((reason, note)) = purge_observation_block(&observation) {
                inner.purge_preview = None;
                return Err(format!(
                    "'{}' failed a fresh irreversible-action check: {} — {}",
                    item.path,
                    reason.label(),
                    note
                ));
            }
            checks.push((item.clone(), original));
        }

        if !prune_purge_audit(&mut inner.purge_audit) {
            return Err(
                "the purge audit is full of interrupted or uncertain attempts; inspect it before purging"
                    .into(),
            );
        }
        let preview = issued_preview;
        let attempt_id = new_purge_attempt_id(now_unix_ms);
        let before = available_bytes(&recovery_root);
        let mut record = PurgeAuditRecord::new(attempt_id.clone(), &preview, now_unix_ms, before);
        record.state = PurgeAttemptState::Running;
        inner.purge_audit.attempts.push(record);
        if let Err(error) = save_purge_locked(&mut inner) {
            inner.purge_audit.attempts.pop();
            return Err(format!(
                "the purge could not be durably audited, so nothing was deleted: {error}"
            ));
        }
        inner.purge_preview = None;

        let progress = Arc::new(Mutex::new(PurgeProgress {
            attempt_id: attempt_id.clone(),
            state: PurgeAttemptState::Running,
            started_at_unix_ms: now_unix_ms,
            current_operation_id: None,
            current_path: None,
            completed_items: 0,
            total_items: checks.len(),
            entries_deleted: 0,
            cancel_requested: false,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let start_gate = Arc::new(Mutex::new(()));
        inner.purge_run = Some(PurgeRunHandle {
            attempt_id: attempt_id.clone(),
            cancel: Arc::clone(&cancel),
            progress: Arc::clone(&progress),
            start_gate: Arc::clone(&start_gate),
            thread: None,
        });
        let request = PurgeRunRequest {
            attempt_id: attempt_id.clone(),
            recovery_root: recovery_root.clone(),
            items: checks,
            cancel,
            start_gate,
            progress,
        };
        let service = self.clone();
        drop(inner);

        let spawned = thread::Builder::new()
            .name("doctor-purge".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(move || service.run_purge(request));
        match spawned {
            Ok(handle) => {
                let mut inner = self.lock();
                if let Some(run) = inner.purge_run.as_mut()
                    && run.attempt_id == attempt_id
                {
                    run.thread = Some(handle);
                }
            }
            Err(error) => {
                let mut inner = self.lock();
                if let Some(record) = inner
                    .purge_audit
                    .attempts
                    .iter_mut()
                    .find(|record| record.attempt_id == attempt_id)
                {
                    record.state = PurgeAttemptState::Failed;
                    record.finished_at_unix_ms = Some(now_ms());
                    record.note = Some(format!("The purge worker could not start: {error}"));
                }
                let _ = save_purge_locked(&mut inner);
                inner.purge_run = None;
                return Err(format!("the purge worker could not start: {error}"));
            }
        }
        let mut inner = self.lock();
        Ok(self.purge_dashboard_locked(&mut inner))
    }

    pub fn cancel_purge(&self) -> PurgeDashboard {
        let target = {
            let inner = self.lock();
            inner.purge_run.as_ref().map(|run| {
                (
                    Arc::clone(&run.start_gate),
                    Arc::clone(&run.cancel),
                    Arc::clone(&run.progress),
                )
            })
        };
        if let Some((gate, cancel, progress)) = target {
            let _gate = gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            cancel.store(true, Ordering::Relaxed);
            progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .cancel_requested = true;
        }
        self.purge_status()
    }

    pub fn purge_status(&self) -> PurgeDashboard {
        let mut inner = self.lock();
        self.reap_purge_finished(&mut inner);
        self.purge_dashboard_locked(&mut inner)
    }

    fn run_purge(&self, request: PurgeRunRequest) {
        let PurgeRunRequest {
            attempt_id,
            recovery_root,
            items,
            cancel,
            start_gate,
            progress,
        } = request;
        let mut stopped = false;
        let mut cancelled = false;
        let mut completed = 0usize;

        for (index, (item, original)) in items.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let _gate = start_gate
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            if !self.update_purge_item(&attempt_id, index, |record| {
                record.outcome = PurgeItemOutcome::Purging;
                record.note =
                    "A fresh identity check passed; irreversible deletion is starting.".into();
            }) {
                stopped = true;
                break;
            }
            {
                let mut state = progress
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.current_operation_id = Some(item.operation_id.clone());
                state.current_path = Some(item.path.clone());
            }
            drop(_gate);
            fault_pause("before-purge", Path::new(&item.quarantine_path));

            let progress_cb = Arc::clone(&progress);
            let mut first = true;
            let result = purge_quarantine_entry(
                &recovery_root,
                Path::new(&item.quarantine_path),
                original,
                &item.identity,
                &cancel,
                &mut |path| {
                    {
                        let mut state = progress_cb
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state.entries_deleted = state.entries_deleted.saturating_add(1);
                    }
                    if first {
                        first = false;
                        fault_pause("purge-mid", path);
                    }
                },
            );

            match result {
                Ok(stats) => {
                    if !self.update_purge_item(&attempt_id, index, |record| {
                        record.outcome = PurgeItemOutcome::Purged;
                        record.removed_files = stats.files_removed;
                        record.removed_directories = stats.directories_removed;
                        record.removed_logical_bytes = stats.logical_bytes_removed;
                        record.verification =
                            Some("the quarantine path is absent after deletion".into());
                        record.note = format!(
                            "Permanently removed {} file(s) and {} director{}; the quarantine path was verified absent.",
                            stats.files_removed,
                            stats.directories_removed,
                            if stats.directories_removed == 1 { "y" } else { "ies" }
                        );
                    }) {
                        stopped = true;
                        break;
                    }
                    completed += 1;
                    progress
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .completed_items = completed;
                    if cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                }
                Err(failure) => {
                    let partial = failure.files_removed > 0 || failure.directories_removed > 0;
                    let outcome = if partial {
                        PurgeItemOutcome::PartiallyPurged
                    } else {
                        PurgeItemOutcome::Failed
                    };
                    let reason = failure.reason.label().to_string();
                    let message = failure.message.clone();
                    let _ = self.update_purge_item(&attempt_id, index, |record| {
                        record.outcome = outcome;
                        record.removed_files = failure.files_removed;
                        record.removed_directories = failure.directories_removed;
                        record.removed_logical_bytes = failure.logical_bytes_removed;
                        record.verification = Some(if partial {
                            "the quarantine entry is partially deleted; it cannot be restored"
                                .into()
                        } else {
                            "no quarantine content was removed".into()
                        });
                        record.note = format!("{reason}: {message}");
                    });
                    stopped = true;
                    if failure.cancelled {
                        cancelled = true;
                    }
                    break;
                }
            }
        }

        {
            let mut inner = self.lock();
            if let Some(record) = inner
                .purge_audit
                .attempts
                .iter_mut()
                .find(|record| record.attempt_id == attempt_id)
            {
                for item in record.items.iter_mut() {
                    if item.outcome == PurgeItemOutcome::Pending {
                        item.outcome = PurgeItemOutcome::NotAttempted;
                        item.note = "The purge stopped before this item started.".into();
                    }
                }
                let terminal = if cancelled {
                    PurgeAttemptState::Cancelled
                } else {
                    purge_terminal_state(record, cancelled)
                };
                record.state = terminal;
                record.finished_at_unix_ms = Some(now_ms());
                // Give the filesystem a moment to publish the free-space change;
                // this is still a measured delta, never an inferred one.
                std::thread::sleep(std::time::Duration::from_millis(500));
                let after = available_bytes(&recovery_root);
                record.after_available_bytes = after;
                record.observed_reclaimed_bytes = match (record.before_available_bytes, after) {
                    (Some(before), Some(after)) => Some(after as i64 - before as i64),
                    _ => None,
                };
                record.removed_logical_bytes = record.items.iter().fold(0u64, |sum, item| {
                    sum.saturating_add(item.removed_logical_bytes)
                });
                record.note = Some(match record.state {
                    PurgeAttemptState::Completed => {
                        "Every selected quarantine entry was permanently removed and verified absent.".into()
                    }
                    PurgeAttemptState::Cancelled => {
                        "Cancelled. The item in flight may be partially deleted; no further item was started. The quarantine is not recoverable as it was.".into()
                    }
                    PurgeAttemptState::Partial => {
                        "Stopped after at least one item was permanently removed. Remaining items were not attempted; partial deletions cannot be restored.".into()
                    }
                    PurgeAttemptState::Interrupted => {
                        "The purge stopped with an unverified outcome. Inspect the quarantine directory; nothing is retried automatically.".into()
                    }
                    _ => {
                        "No quarantine content was permanently removed.".into()
                    }
                });
            }
            if let Err(error) = save_purge_locked(&mut inner) {
                inner.purge_error = Some(format!(
                    "The purge ended but its durable audit state could not be written: {error}"
                ));
            }
        }
        let mut state = progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.state = if cancelled {
            PurgeAttemptState::Cancelled
        } else if stopped {
            PurgeAttemptState::Partial
        } else {
            PurgeAttemptState::Completed
        };
        state.current_operation_id = None;
        state.current_path = None;
    }

    fn update_purge_item(
        &self,
        attempt_id: &str,
        index: usize,
        update: impl FnOnce(&mut PurgeAuditItem),
    ) -> bool {
        let mut inner = self.lock();
        if inner.purge_error.is_some() {
            return false;
        }
        let Some(record) = inner
            .purge_audit
            .attempts
            .iter_mut()
            .find(|record| record.attempt_id == attempt_id)
        else {
            return false;
        };
        let Some(item) = record.items.get_mut(index) else {
            return false;
        };
        update(item);
        if let Err(error) = save_purge_locked(&mut inner) {
            inner.purge_error = Some(format!(
                "The purge audit could not be updated, so no further irreversible action was taken: {error}"
            ));
            return false;
        }
        true
    }

    fn reap_purge_finished(&self, inner: &mut Inner) {
        let finished = inner.purge_run.as_ref().is_some_and(|run| !run.running());
        if !finished {
            return;
        }
        if let Some(mut run) = inner.purge_run.take()
            && let Some(thread) = run.thread.take()
        {
            let _ = thread.join();
        }
    }

    fn purge_dashboard_locked(&self, inner: &mut Inner) -> PurgeDashboard {
        let mut attempts: Vec<PurgeAuditRecord> = inner
            .purge_audit
            .attempts
            .iter()
            .rev()
            .take(10)
            .cloned()
            .collect();
        attempts.reverse();
        let active = inner.purge_run.as_ref().and_then(|run| {
            let progress = run
                .progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            matches!(
                progress.state,
                PurgeAttemptState::Pending | PurgeAttemptState::Running
            )
            .then(|| progress.clone())
        });
        let detail = inner
            .purge_error
            .clone()
            .or_else(|| inner.journal_error.clone())
            .or_else(|| inner.recovery_error.clone())
            .or_else(|| Some(PURGE_SAFETY_BLOCKER.into()));
        PurgeDashboard {
            available: detail.is_none(),
            detail,
            active,
            attempts,
            consent_statement: PURGE_CONSENT_STATEMENT.into(),
            recovery_root: inner.recovery_root.display().to_string(),
        }
    }
}

fn inventory_snapshot(
    journal: &CleanupJournal,
    purge_audit: &PurgeAuditJournal,
    recovery_root: &Path,
    generated_at: u64,
) -> QuarantineInventory {
    let known_ids: BTreeSet<String> = journal
        .operations
        .iter()
        .map(|operation| operation.id.clone())
        .collect();
    let mut items = Vec::new();
    for operation in &journal.operations {
        for target in &operation.targets {
            if !target.outcome.is_quarantine_tracked() {
                continue;
            }
            let observation = match target.quarantine_path.as_deref() {
                Some(quarantine) => inspect_quarantine_entry(
                    recovery_root,
                    Path::new(quarantine),
                    &Path::new(&operation.scan_root).join(&target.path),
                    &target.identity,
                    target.captured_dir_write_unix_ms,
                ),
                None => Default::default(),
            };
            if let Some(mut item) =
                classify_quarantine_target(operation, target, &observation, generated_at)
            {
                if let Some(quarantine) = item.quarantine_path.as_deref() {
                    item.purge = latest_purge_state(purge_audit, &item.operation_id, quarantine);
                    if item
                        .purge
                        .as_ref()
                        .is_some_and(|purge| purge.outcome != PurgeItemOutcome::NotAttempted)
                    {
                        item.can_restore = false;
                        item.detail = "Restore is blocked because a recorded purge may have modified this entry.".into();
                    }
                }
                items.push(item);
            }
        }
    }
    items.sort_by(|left, right| {
        left.captured_at_unix_ms
            .cmp(&right.captured_at_unix_ms)
            .then_with(|| left.operation_id.cmp(&right.operation_id))
            .then_with(|| left.path.cmp(&right.path))
    });
    let unknown = count_unknown_quarantine_entries(recovery_root, &known_ids);
    summarize_quarantine(items, unknown, generated_at)
}

fn save_purge_locked(inner: &mut Inner) -> Result<(), String> {
    if let Some(error) = &inner.purge_error {
        return Err(error.clone());
    }
    save_purge_audit(&inner.purge_audit_path, &inner.purge_audit)
}

fn save_purge_audit(path: &Path, journal: &PurgeAuditJournal) -> Result<(), String> {
    let bytes = purge_audit_to_json(journal)?;
    if bytes.len() > doctor_core::purge::MAX_PURGE_AUDIT_BYTES {
        return Err("the purge audit journal exceeds its size limit".into());
    }
    let directory = path
        .parent()
        .ok_or_else(|| "the purge audit path has no directory".to_string())?;
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    let temp = directory.join(format!(
        ".purge-audit-{}-{}.tmp",
        std::process::id(),
        PURGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let write = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if let Err(error) = write {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "could not write the purge audit to {}: {error}",
            path.display()
        ));
    }
    Ok(())
}

fn new_purge_preview_id(now_unix_ms: u64) -> String {
    format!(
        "pur-{now_unix_ms:x}-{:x}-{:x}",
        std::process::id(),
        PURGE_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn new_purge_token(now_unix_ms: u64) -> String {
    format!(
        "ptk-{now_unix_ms:x}-{:x}-{:x}-{:x}",
        std::process::id(),
        PURGE_SEQ.fetch_add(1, Ordering::Relaxed),
        now_unix_ms.rotate_left(17)
    )
}

fn new_purge_attempt_id(now_unix_ms: u64) -> String {
    format!(
        "pa-{now_unix_ms:x}-{:x}-{:x}",
        std::process::id(),
        PURGE_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn save_locked(inner: &mut Inner) -> Result<(), String> {
    if let Some(error) = &inner.journal_error {
        return Err(error.clone());
    }
    save_journal(&inner.journal_path, &inner.journal)
}

fn save_journal(path: &Path, journal: &CleanupJournal) -> Result<(), String> {
    let bytes = journal_to_json(journal)?;
    let directory = path
        .parent()
        .ok_or_else(|| "the audit journal path has no directory".to_string())?;
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    let temp = directory.join(format!(
        ".cleanup-journal-{}-{}.tmp",
        std::process::id(),
        PREVIEW_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let write = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if let Err(error) = write {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "could not write the cleanup audit journal to {}: {error}",
            path.display()
        ));
    }
    Ok(())
}

fn candidate_from_preview(target: &CleanupPreviewTarget) -> StorageCandidate {
    StorageCandidate {
        path: target.path.clone(),
        kind: target.kind.key().into(),
        logical_bytes: target.logical_bytes,
        allocated_bytes: Some(target.allocated_bytes),
        files: 0,
        modified_at_unix_ms: None,
        identity: Some(target.identity.clone()),
        incomplete: false,
        linked_files: target.hard_linked_files,
        link_tracking_limited: false,
        classification: Classification {
            risk: target.risk,
            confidence: target.confidence,
            reason: target.evidence.clone(),
            limitations: target.limitations.clone(),
            impact: target.impact.clone(),
            regeneration: target.regeneration.clone(),
            regeneration_effort: RegenerationEffort::Unknown,
            requires_manual_review: false,
        },
    }
}

fn reconcile_moving_targets(
    journal: &mut CleanupJournal,
    now_unix_ms: u64,
    recovery_root: &Path,
) -> bool {
    let mut changed = false;
    for operation in &mut journal.operations {
        for target in &mut operation.targets {
            if target.outcome != CleanupTargetOutcome::Moving {
                continue;
            }
            let original = Path::new(&operation.scan_root).join(&target.path);
            let quarantined = target
                .quarantine_path
                .as_ref()
                .map(PathBuf::from)
                .filter(|path| path.starts_with(recovery_root));
            if let Some(quarantined) = quarantined
                && verify_quarantine_target(&quarantined, &target.identity).is_ok()
            {
                target.outcome = CleanupTargetOutcome::Moved;
                target.moved_at_unix_ms = Some(now_unix_ms);
                target.note = "Recovered from an interrupted operation after the quarantine identity was verified.".into();
            } else if original.exists() {
                target.outcome = CleanupTargetOutcome::Failed;
                target.note = "The application stopped before the move; the original directory is still present.".into();
            } else {
                target.outcome = CleanupTargetOutcome::VerificationFailed;
                target.note = "The application stopped during the move; neither the original nor a verified quarantine entry was found. Inspect the quarantine directory before taking action.".into();
            }
            changed = true;
        }
        if operation.state == CleanupOperationState::Interrupted
            && operation
                .targets
                .iter()
                .all(|target| target.outcome != CleanupTargetOutcome::Moving)
        {
            // Preserve the interrupted state; only the only outcome is known.
        }
    }
    changed
}

fn new_preview_id(now_unix_ms: u64) -> String {
    format!(
        "cpv-{now_unix_ms:x}-{:x}-{:x}",
        std::process::id(),
        PREVIEW_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn new_operation_id(now_unix_ms: u64) -> String {
    format!(
        "op-{now_unix_ms:x}-{:x}-{:x}",
        std::process::id(),
        OPERATION_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

#[cfg(feature = "cleanup-faults")]
fn fault_pause(stage: &str, path: &Path) {
    let Some(directory) = std::env::var_os("SYSTEM_DOCTOR_CLEANUP_FAULT_DIR") else {
        return;
    };
    let directory = PathBuf::from(directory);
    let _ = std::fs::create_dir_all(&directory);
    let marker = directory.join(format!("{stage}.ready"));
    let _ = std::fs::write(&marker, path.display().to_string());
    // The harness either kills the process here or advances one pause by
    // creating `continue`. Consume the marker so the next pause still stops.
    // If the harness does neither, do not hang forever.
    let continue_path = directory.join("continue");
    for _ in 0..2_400 {
        if continue_path.exists() {
            let _ = std::fs::remove_file(&continue_path);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(feature = "cleanup-faults")]
fn fault_trace(stage: &str) {
    eprintln!("system-doctor-cleanup: {stage}");
}

#[cfg(not(feature = "cleanup-faults"))]
fn fault_pause(_stage: &str, _path: &Path) {}

#[cfg(not(feature = "cleanup-faults"))]
fn fault_trace(_stage: &str) {}

#[path = "cleanup_tests.rs"]
#[cfg(test)]
mod tests;
