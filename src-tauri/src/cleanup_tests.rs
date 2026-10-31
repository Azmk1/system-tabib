use super::*;

use doctor_core::cleanup::{
    CleanupJournal, CleanupOperation, CleanupTargetKind, CleanupTargetOutcome, CleanupTargetRecord,
    journal_to_json,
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
    service.run_operation(
        "op-cancel-test".into(),
        fixture.root.clone(),
        fixture.base.join("app").join("quarantine"),
        preview.targets,
        Arc::new(AtomicBool::new(true)),
        Arc::clone(&progress),
    );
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
    service.shutdown();
    restored.shutdown();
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
