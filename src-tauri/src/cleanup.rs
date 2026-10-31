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
    CleanupRecoveryInfo, CleanupTargetOutcome, CleanupTargetRecord, allowlisted_cleanup_kind,
    build_cleanup_preview, evaluate_cleanup_target, journal_from_json, journal_to_json,
    prune_journal, reconcile_interrupted_journal, validate_cleanup_redeem,
};
use doctor_core::storage::{Classification, RegenerationEffort, ScanResult, StorageCandidate};
use doctor_platform::{
    available_bytes, inspect_target, planned_quarantine_path, quarantine_target, restore_target,
    verify_quarantine_target,
};
use tauri::{AppHandle, Manager};

static PREVIEW_SEQ: AtomicU64 = AtomicU64::new(1);
static OPERATION_SEQ: AtomicU64 = AtomicU64::new(1);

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
}

struct IssuedPreview {
    preview: CleanupPreview,
    targets: Vec<CleanupPreviewTarget>,
}

struct RunHandle {
    operation_id: String,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<CleanupProgress>>,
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
        inner.run = Some(RunHandle {
            operation_id: operation_id.clone(),
            cancel: Arc::clone(&cancel),
            progress: Arc::clone(&progress),
            thread: None,
        });
        let recovery_root = inner.recovery_root.clone();
        let root = PathBuf::from(&scan.root);
        let targets = issued.targets;
        let service = self.clone();
        let worker_operation_id = operation_id.clone();
        drop(inner);

        let spawned = thread::Builder::new()
            .name("doctor-cleanup".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                service.run_operation(
                    worker_operation_id,
                    root,
                    recovery_root,
                    targets,
                    cancel,
                    progress,
                );
            });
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
        let mut inner = self.lock();
        if let Some(run) = &inner.run {
            run.cancel.store(true, Ordering::Relaxed);
            let mut progress = run
                .progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            progress.cancel_requested = true;
        }
        self.dashboard_locked(&mut inner)
    }

    pub fn status(&self) -> CleanupDashboard {
        let mut inner = self.lock();
        self.reap_finished(&mut inner);
        self.dashboard_locked(&mut inner)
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
        let (operation_index, target_index, root, quarantine, identity, recovery_root) = {
            let mut inner = self.lock();
            if let Some(error) = &inner.journal_error {
                return Err(error.clone());
            }
            if inner.run.as_ref().is_some_and(RunHandle::running) {
                return Err("a cleanup operation is running; wait for it to finish".into());
            }
            if inner.restoring {
                return Err("another restore is already in progress".into());
            }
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
            let current_recovery_root = inner.recovery_root.clone();
            let (root, quarantine, identity, recovery_root) = {
                let operation = &inner.journal.operations[operation_index];
                let target = &operation.targets[target_index];
                if target.outcome != CleanupTargetOutcome::Moved {
                    return Err(format!(
                        "only an identity-verified moved target can be restored (current state: {})",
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
            {
                let target = &mut inner.journal.operations[operation_index].targets[target_index];
                target.outcome = CleanupTargetOutcome::Restoring;
                target.note = "Restore is in progress.".into();
            }
            if let Err(error) = save_locked(&mut inner) {
                let target = &mut inner.journal.operations[operation_index].targets[target_index];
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
            )
        };

        let result = restore_target(&root, relative, &quarantine, &identity, &recovery_root);
        let mut inner = self.lock();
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
                        operation.note =
                            Some("All moved targets were restored to their original paths.".into());
                    }
                }
                Err(failure) => {
                    target.outcome = if failure.message.contains("verification failed") {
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
        }
        result.map_err(|failure| failure.message)?;
        Ok(self.dashboard_locked(&mut inner))
    }

    pub fn invalidate_preview(&self) {
        self.lock().preview = None;
    }

    pub fn shutdown(&self) {
        let run = self.lock().run.take();
        if let Some(mut run) = run {
            run.cancel.store(true, Ordering::Relaxed);
            if let Some(handle) = run.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn run_operation(
        &self,
        operation_id: String,
        root: PathBuf,
        recovery_root: PathBuf,
        targets: Vec<CleanupPreviewTarget>,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<CleanupProgress>>,
    ) {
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
            if !self.mark_moving(&operation_id, &target.path, &planned) {
                stopped = true;
                break;
            }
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
                    if !self.complete_move(
                        &operation_id,
                        &target.path,
                        &movement.quarantine_path,
                        movement.moved_at_unix_ms,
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

#[path = "cleanup_tests.rs"]
#[cfg(test)]
mod tests;
