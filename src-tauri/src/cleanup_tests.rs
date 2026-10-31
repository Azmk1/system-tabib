use super::*;

use doctor_core::cleanup::{
    CleanupJournal, CleanupOperation, CleanupTargetKind, CleanupTargetOutcome, CleanupTargetRecord,
    QuarantineStatus, journal_to_json,
};
use doctor_platform::{ScanLimits, scan_once};
use std::fs;
use std::time::Duration;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    base: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let base = PathBuf::from(format!(
            "C:\\temp\\system-doctor-p2c-{name}-{}-{id}",
            std::process::id()
        ));
        let root = base.join("work");
        fs::create_dir_all(&root).expect("fixture root");
        Self { base, root }
    }

    fn project(&self, name: &str) -> PathBuf {
        let project = self.root.join(name);
        let target = project.join("target");
        fs::create_dir_all(target.join("debug")).expect("fixture target");
        fs::write(
            project.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\n",
        )
        .expect("fixture manifest");
        fs::write(target.join("debug").join("artifact.bin"), vec![3u8; 8192])
            .expect("fixture artifact");
        target
    }

    fn scan(&self) -> ScanResult {
        scan_once(
            &self.root,
            ScanLimits::default(),
            Arc::new(AtomicBool::new(false)),
        )
    }

    fn service(&self) -> CleanupService {
        CleanupService::from_base(self.base.join("app"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn wait_terminal(service: &CleanupService) -> CleanupDashboard {
    for _ in 0..500 {
        let dashboard = service.status();
        if dashboard.active.is_none()
            && dashboard
                .operations
                .last()
                .is_some_and(|operation| operation.state.is_terminal())
        {
            return dashboard;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("cleanup did not reach a terminal state");
}

#[test]
fn preview_execute_and_restore_round_trip_through_the_shell() {
    let fixture = Fixture::new("roundtrip");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("preview");
    assert_eq!(preview.targets.len(), 1);
    assert!(preview.blocked.is_empty());
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("execute");
    let dashboard = wait_terminal(&service);
    let operation = dashboard.operations.last().expect("operation");
    assert_eq!(operation.state, CleanupOperationState::Completed);
    assert_eq!(operation.targets[0].outcome, CleanupTargetOutcome::Moved);
    assert!(!target.exists());
    let quarantine = operation.targets[0]
        .quarantine_path
        .as_ref()
        .expect("quarantine path");
    assert!(Path::new(quarantine).exists());
    service
        .restore(&operation.id, "project\\target", true, now_ms())
        .expect("restore");
    assert!(target.exists());
    assert!(!Path::new(quarantine).exists());
    let restored = service.status();
    let final_operation = restored.operations.last().expect("operation");
    assert_eq!(final_operation.state, CleanupOperationState::Recovered);
    assert_eq!(
        final_operation.targets[0].outcome,
        CleanupTargetOutcome::Restored
    );
    service.shutdown();
}

#[test]
fn wrong_preview_and_missing_consent_never_start_a_move() {
    let fixture = Fixture::new("consent");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("preview");
    assert!(
        service
            .execute("not-the-preview", true, &scan, now_ms())
            .is_err()
    );
    assert!(
        service
            .execute(&preview.preview_id, false, &scan, now_ms())
            .is_err()
    );
    assert!(target.exists());
    assert!(service.status().operations.is_empty());
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("the unconsumed preview remains usable");
    wait_terminal(&service);
    assert!(!target.exists());
    service.shutdown();
}

#[test]
fn nested_selection_is_rejected_before_any_preview_is_issued() {
    let fixture = Fixture::new("overlap");
    let target = fixture.project("a");
    let nested = target.join("node_modules");
    fs::create_dir_all(&nested).expect("nested artifact");
    fs::write(target.join("package.json"), "{\"name\":\"nested\"}\n").expect("package marker");
    let scan = fixture.scan();
    assert!(
        scan.candidates
            .iter()
            .any(|candidate| candidate.path == "a\\target\\node_modules"),
        "nested candidate should be classified"
    );
    let service = fixture.service();
    let error = service
        .preview(
            &fixture.root,
            &scan,
            vec!["a\\target".into(), "a\\target\\node_modules".into()],
            now_ms(),
        )
        .expect_err("overlap must be rejected");
    assert!(error.contains("overlap"), "unexpected error: {error}");
    service.shutdown();
}

#[test]
fn two_eligible_targets_are_moved_in_one_bounded_operation() {
    let fixture = Fixture::new("batch");
    let first = fixture.project("a");
    let second = fixture.project("b");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["a\\target".into(), "b\\target".into()],
            now_ms(),
        )
        .expect("preview");
    assert_eq!(preview.targets.len(), 2);
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("execute");
    let dashboard = wait_terminal(&service);
    let operation = dashboard.operations.last().expect("operation");
    assert_eq!(operation.state, CleanupOperationState::Completed);
    assert_eq!(
        operation
            .targets
            .iter()
            .filter(|target| target.outcome == CleanupTargetOutcome::Moved)
            .count(),
        2
    );
    assert!(!first.exists());
    assert!(!second.exists());
    service.shutdown();
}

#[test]
fn a_changed_second_target_stops_the_batch_as_partial() {
    let fixture = Fixture::new("partial");
    let first = fixture.project("a");
    let second = fixture.project("b");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["a\\target".into(), "b\\target".into()],
            now_ms(),
        )
        .expect("preview");
    fs::remove_dir_all(&second).expect("remove old target");
    fs::create_dir_all(&second).expect("replacement target");
    fs::write(second.join("replacement.txt"), b"changed").expect("replacement file");
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("execute");
    let dashboard = wait_terminal(&service);
    let operation = dashboard.operations.last().expect("operation");
    assert_eq!(operation.state, CleanupOperationState::Partial);
    assert_eq!(operation.targets[0].outcome, CleanupTargetOutcome::Moved);
    assert_eq!(operation.targets[1].outcome, CleanupTargetOutcome::Failed);
    assert!(!first.exists());
    assert!(second.exists());
    service.shutdown();
}

#[test]
fn cancellation_before_the_worker_starts_moves_nothing() {
    let fixture = Fixture::new("cancel");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("preview");
    let progress = Arc::new(Mutex::new(CleanupProgress {
        operation_id: "op-cancel-test".into(),
        state: CleanupOperationState::Running,
        started_at_unix_ms: now_ms(),
        current_path: None,
        completed_targets: 0,
        total_targets: preview.targets.len(),
        cancel_requested: true,
    }));
    service.run_operation(RunRequest {
        operation_id: "op-cancel-test".into(),
        root: fixture.root.clone(),
        recovery_root: fixture.base.join("app").join("quarantine"),
        targets: preview.targets,
        cancel: Arc::new(AtomicBool::new(true)),
        start_gate: Arc::new(Mutex::new(())),
        progress: Arc::clone(&progress),
    });
    assert_eq!(
        progress.lock().unwrap().state,
        CleanupOperationState::Cancelled
    );
    assert!(target.exists());
    service.shutdown();
}

#[test]
fn a_crash_during_move_is_resolved_only_after_quarantine_identity_verification() {
    let fixture = Fixture::new("crash-moved");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let candidate = scan
        .candidates
        .iter()
        .find(|candidate| candidate.path == "project\\target")
        .expect("candidate");
    let identity = candidate.identity.clone().expect("identity");
    let service = fixture.service();
    let recovery = fixture.base.join("app").join("quarantine");
    let moved = quarantine_target(
        &fixture.root,
        "project\\target",
        CleanupTargetKind::RustTarget,
        &identity,
        &recovery,
        "op-interrupted",
        0,
    )
    .expect("move");
    let journal = CleanupJournal {
        schema_version: 1,
        operations: vec![CleanupOperation {
            id: "op-interrupted".into(),
            created_at_unix_ms: 1,
            confirmed_at_unix_ms: Some(2),
            finished_at_unix_ms: None,
            state: CleanupOperationState::Running,
            scan_root: fixture.root.display().to_string(),
            recovery_root: recovery.display().to_string(),
            targets: vec![CleanupTargetRecord {
                path: "project\\target".into(),
                kind: CleanupTargetKind::RustTarget,
                identity,
                allocated_bytes: candidate.allocated_bytes.unwrap_or(candidate.logical_bytes),
                logical_bytes: Some(candidate.logical_bytes),
                risk: Some(candidate.classification.risk),
                confidence: Some(candidate.classification.confidence),
                evidence: Some(candidate.classification.reason.clone()),
                impact: Some(candidate.classification.impact.clone()),
                regeneration: Some(candidate.classification.regeneration.clone()),
                limitations: Some(candidate.classification.limitations.clone()),
                captured_dir_write_unix_ms: None,
                quarantine_path: Some(moved.quarantine_path.display().to_string()),
                outcome: CleanupTargetOutcome::Moving,
                note: "interrupted test record".into(),
                moved_at_unix_ms: None,
                restored_at_unix_ms: None,
            }],
            requested_allocated_bytes: 0,
            before_available_bytes: None,
            after_available_bytes: None,
            note: None,
        }],
    };
    fs::write(
        fixture.base.join("app").join("cleanup-journal.json"),
        String::from_utf8(journal_to_json(&journal).expect("journal")).expect("utf8"),
    )
    .expect("write journal");
    let restored = CleanupService::from_base(fixture.base.join("app"));
    let dashboard = restored.status();
    let operation = dashboard.operations.last().expect("reconciled operation");
    assert_eq!(operation.state, CleanupOperationState::Interrupted);
    assert_eq!(operation.targets[0].outcome, CleanupTargetOutcome::Moved);
    assert!(!target.exists());
    assert!(moved.quarantine_path.exists());
    restored
        .restore("op-interrupted", "project\\target", true, now_ms())
        .expect("explicit restore after restart reconciliation");
    assert!(target.exists());
    assert!(!moved.quarantine_path.exists());
    let recovered = restored.status();
    assert!(recovered.available);
    assert_eq!(
        recovered.operations.last().expect("operation").state,
        CleanupOperationState::Recovered
    );
    restored.shutdown();
    let reopened = CleanupService::from_base(fixture.base.join("app"));
    let persisted = reopened.status();
    assert!(persisted.available);
    assert_eq!(
        persisted.operations.last().expect("operation").state,
        CleanupOperationState::Recovered
    );
    reopened.shutdown();
    service.shutdown();
}

#[test]
fn a_crash_before_move_does_not_claim_a_move() {
    let fixture = Fixture::new("crash-pending");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let candidate = scan
        .candidates
        .iter()
        .find(|candidate| candidate.path == "project\\target")
        .expect("candidate");
    let journal = CleanupJournal {
        schema_version: 1,
        operations: vec![CleanupOperation {
            id: "op-pending".into(),
            created_at_unix_ms: 1,
            confirmed_at_unix_ms: Some(2),
            finished_at_unix_ms: None,
            state: CleanupOperationState::Running,
            scan_root: fixture.root.display().to_string(),
            recovery_root: fixture
                .base
                .join("app")
                .join("quarantine")
                .display()
                .to_string(),
            targets: vec![CleanupTargetRecord {
                path: "project\\target".into(),
                kind: CleanupTargetKind::RustTarget,
                identity: candidate.identity.clone().expect("identity"),
                allocated_bytes: 0,
                logical_bytes: None,
                risk: None,
                confidence: None,
                evidence: None,
                impact: None,
                regeneration: None,
                limitations: None,
                captured_dir_write_unix_ms: None,
                quarantine_path: Some(
                    fixture
                        .base
                        .join("app")
                        .join("quarantine")
                        .join("op-pending")
                        .join("00-target")
                        .display()
                        .to_string(),
                ),
                outcome: CleanupTargetOutcome::Moving,
                note: "interrupted test record".into(),
                moved_at_unix_ms: None,
                restored_at_unix_ms: None,
            }],
            requested_allocated_bytes: 0,
            before_available_bytes: None,
            after_available_bytes: None,
            note: None,
        }],
    };
    fs::create_dir_all(fixture.base.join("app")).expect("app dir");
    fs::write(
        fixture.base.join("app").join("cleanup-journal.json"),
        String::from_utf8(journal_to_json(&journal).expect("journal")).expect("utf8"),
    )
    .expect("write journal");
    let service = CleanupService::from_base(fixture.base.join("app"));
    let operation = service
        .status()
        .operations
        .last()
        .cloned()
        .expect("operation");
    assert_eq!(operation.state, CleanupOperationState::Interrupted);
    assert_eq!(operation.targets[0].outcome, CleanupTargetOutcome::Failed);
    assert!(target.exists());
    service.shutdown();
}

#[test]
fn quarantine_inventory_tracks_captured_then_restored_metadata() {
    let fixture = Fixture::new("inventory");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("preview");
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("execute");
    let dashboard = wait_terminal(&service);
    let operation = dashboard.operations.last().expect("operation");
    let item = service
        .inventory()
        .expect("inventory")
        .items
        .into_iter()
        .find(|item| item.operation_id == operation.id)
        .expect("captured item");
    assert_eq!(item.status, QuarantineStatus::Captured);
    assert!(item.can_restore);
    assert_eq!(item.operation_state, CleanupOperationState::Completed);
    assert_eq!(item.kind, CleanupTargetKind::RustTarget);
    assert!(item.allocated_bytes >= 8192);
    assert_eq!(item.logical_bytes, Some(8192));
    assert!(item.risk.is_some());
    assert!(item.confidence.is_some());
    assert!(item.evidence.is_some());
    assert!(item.captured_at_unix_ms.is_some());
    assert!(item.last_verified_at_unix_ms > 0);

    service
        .restore(&operation.id, "project\\target", true, now_ms())
        .expect("restore");
    assert!(target.exists());
    let after = service.inventory().expect("inventory after restore");
    assert_eq!(after.captured_count, 0);
    assert_eq!(after.restored_count, 1);
    let item = after.items.first().expect("restored item");
    assert_eq!(item.status, QuarantineStatus::Restored);
    assert!(!item.can_restore);
    assert!(item.restored_at_unix_ms.is_some());
    service.shutdown();
}

#[test]
fn quarantine_inventory_flags_missing_collision_and_identity_changes() {
    let fixture = Fixture::new("inventory-bad");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("preview");
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("execute");
    let dashboard = wait_terminal(&service);
    let operation = dashboard.operations.last().expect("operation").clone();
    let quarantine = PathBuf::from(
        operation.targets[0]
            .quarantine_path
            .as_ref()
            .expect("quarantine path"),
    );
    assert!(!target.exists());

    fs::create_dir_all(&target).expect("recreated original");
    let collision = service.inventory().expect("inventory").items.remove(0);
    assert_eq!(collision.status, QuarantineStatus::Inconsistent);
    assert!(!collision.can_restore);
    fs::remove_dir_all(&target).expect("remove recreated original");

    fs::remove_dir_all(&quarantine).expect("remove quarantine");
    let missing = service.inventory().expect("inventory").items.remove(0);
    assert_eq!(missing.status, QuarantineStatus::Missing);
    assert!(!missing.can_restore);

    fs::create_dir_all(&quarantine).expect("replacement quarantine");
    let changed = service.inventory().expect("inventory").items.remove(0);
    assert_eq!(changed.status, QuarantineStatus::Inconsistent);
    assert!(!changed.can_restore);
    service.shutdown();
}

#[test]
fn invalidating_a_preview_rejects_the_pending_authorization() {
    let fixture = Fixture::new("invalidate");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("preview");
    service.invalidate_preview();
    assert!(
        service
            .execute(&preview.preview_id, true, &scan, now_ms())
            .is_err()
    );
    assert!(target.exists());
    assert!(service.status().operations.is_empty());
    service.shutdown();
}

#[test]
fn simultaneous_execute_requests_consume_the_preview_once() {
    use std::sync::Barrier;

    let fixture = Fixture::new("concurrent");
    let _first = fixture.project("a");
    let _second = fixture.project("b");
    let scan = Arc::new(fixture.scan());
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["a\\target".into(), "b\\target".into()],
            now_ms(),
        )
        .expect("preview");
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let service = service.clone();
        let scan = Arc::clone(&scan);
        let barrier = Arc::clone(&barrier);
        let preview_id = preview.preview_id.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            service
                .execute(&preview_id, true, &scan, now_ms())
                .map(|_| ())
        }));
    }
    let results: Vec<Result<(), String>> = handles
        .into_iter()
        .map(|handle| handle.join().expect("thread"))
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let dashboard = wait_terminal(&service);
    assert_eq!(dashboard.operations.len(), 1);
    assert_eq!(
        dashboard.operations[0]
            .targets
            .iter()
            .filter(|target| target.outcome == CleanupTargetOutcome::Moved)
            .count(),
        2
    );
    service.shutdown();
}

#[test]
fn expired_preview_is_rejected_without_moving_anything() {
    let fixture = Fixture::new("expired");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let service = fixture.service();
    let issued_at = now_ms();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            issued_at,
        )
        .expect("preview");
    let late = issued_at + preview.expires_at_unix_ms - preview.created_at_unix_ms + 1;
    let error = service
        .execute(&preview.preview_id, true, &scan, late)
        .expect_err("expired preview must not authorize a move");
    assert!(error.contains("expired") || error.contains("stale"));
    assert!(target.exists());
    assert!(service.status().operations.is_empty());
    service.shutdown();
}

#[test]
fn simultaneous_restores_of_one_target_are_serialized() {
    use std::sync::Barrier;

    let fixture = Fixture::new("restore-race");
    let target = fixture.project("project");
    let scan = fixture.scan();
    let service = fixture.service();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("preview");
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("execute");
    let dashboard = wait_terminal(&service);
    let operation_id = dashboard.operations.last().expect("operation").id.clone();

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let service = service.clone();
        let barrier = Arc::clone(&barrier);
        let operation_id = operation_id.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            service
                .restore(&operation_id, "project\\target", true, now_ms())
                .map(|_| ())
        }));
    }
    let results: Vec<Result<(), String>> = handles
        .into_iter()
        .map(|handle| handle.join().expect("thread"))
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(target.exists());
    let inventory = service.inventory().expect("inventory");
    assert_eq!(inventory.captured_count, 0);
    assert_eq!(inventory.restored_count, 1);
    assert!(!inventory.items[0].can_restore);
    service.shutdown();
}

#[test]
fn corrupt_journal_blocks_cleanup_instead_of_resetting_history() {
    let fixture = Fixture::new("corrupt");
    fs::create_dir_all(fixture.base.join("app")).expect("app dir");
    let path = fixture.base.join("app").join("cleanup-journal.json");
    fs::write(&path, b"{not valid json").expect("corrupt journal");
    let service = fixture.service();
    let dashboard = service.status();
    assert!(!dashboard.available);
    assert!(
        dashboard
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("could not be read"))
    );
    assert_eq!(
        fs::read_to_string(&path).expect("preserved journal"),
        "{not valid json"
    );
    let scan = fixture.scan();
    assert!(
        service
            .preview(
                &fixture.root,
                &scan,
                vec!["project\\target".into()],
                now_ms()
            )
            .is_err()
    );
    service.shutdown();
}
