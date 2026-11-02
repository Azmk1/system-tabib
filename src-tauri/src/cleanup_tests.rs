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

/// The one authorized fixture root. Rust tests never create files outside it.
fn authorized_fixture_root() -> PathBuf {
    PathBuf::from(r"C:\SystemDoctorTestFixtures")
}

/// One run directory per test binary invocation, or the acceptance run named by
/// the harness. The marker and the absence of a reparse point are verified
/// before any fixture is created.
fn fixture_run() -> &'static PathBuf {
    static RUN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    RUN.get_or_init(|| {
        let root = authorized_fixture_root();
        assert!(
            root.is_dir(),
            "authorized fixture root {} is missing",
            root.display()
        );
        let (run_id, run) = match std::env::var("SYSTEM_DOCTOR_TEST_RUN_ID") {
            Ok(run_id) => {
                assert!(
                    run_id.len() == 32
                        && run_id
                            .bytes()
                            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
                    "invalid fixture run identifier"
                );
                let run = root.join(format!("run-{run_id}"));
                (run_id, run)
            }
            Err(_) => {
                let run_id = format!(
                    "{:032x}",
                    (u128::from(std::process::id()) << 64) ^ u128::from(now_ms())
                );
                let run = root.join(format!("run-{run_id}"));
                fs::create_dir(&run).expect("exclusive fixture run directory");
                fs::write(run.join("run.marker"), &run_id).expect("fixture run marker");
                (run_id, run)
            }
        };
        assert!(
            !doctor_core::cleanup::is_protected_cleanup_path(&run.to_string_lossy()),
            "fixture root is protected"
        );
        assert_eq!(
            run.parent(),
            Some(root.as_path()),
            "fixture run does not sit directly under the authorized root"
        );
        let metadata = fs::symlink_metadata(&run).expect("fixture run root");
        assert!(
            !metadata.file_type().is_symlink(),
            "fixture run root is a link"
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            assert_eq!(
                metadata.file_attributes() & 0x400,
                0,
                "fixture run root is a reparse point"
            );
        }
        let canonical = fs::canonicalize(&run).expect("canonical fixture run root");
        let normalize = |path: &std::path::Path| {
            let text = path.to_string_lossy();
            text.strip_prefix(r"\\?\")
                .unwrap_or(&text)
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        };
        assert_eq!(
            normalize(&canonical),
            normalize(&run),
            "fixture run root was redirected"
        );
        assert_eq!(
            fs::read_to_string(run.join("run.marker"))
                .expect("fixture run marker")
                .trim(),
            run_id,
            "fixture run marker does not match"
        );
        run
    })
}

impl Fixture {
    fn new(name: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let run = fixture_run();
        let base = run.join(format!(
            "shell-{name}-{}-{}-{id}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir(&base).expect("unique fixture root");
        let root = base.join("work");
        fs::create_dir(&root).expect("fixture work directory");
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
    fs::rename(&second, fixture.base.join("preserved-old-target")).expect("move old target aside");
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
    fs::remove_dir(&target).expect("remove empty recreated original");

    fs::rename(&quarantine, fixture.base.join("preserved-quarantine"))
        .expect("move quarantine aside");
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

use doctor_core::cleanup::QuarantineItem;

fn capture_one(service: &CleanupService, fixture: &Fixture) -> QuarantineItem {
    let scan = fixture.scan();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("cleanup preview");
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("cleanup execute");
    wait_terminal(service);
    let inventory = service.inventory().expect("inventory");
    assert_eq!(inventory.captured_count, 1);
    inventory.items.into_iter().next().expect("captured item")
}

fn selection(item: &QuarantineItem) -> Vec<PurgeSelection> {
    vec![PurgeSelection {
        operation_id: item.operation_id.clone(),
        path: item.path.clone(),
    }]
}

#[cfg(any())]
fn wait_purge(service: &CleanupService) -> PurgeDashboard {
    for _ in 0..500 {
        let dashboard = service.purge_status();
        if dashboard.active.is_none()
            && dashboard
                .attempts
                .last()
                .is_some_and(|attempt| attempt.state.is_terminal())
        {
            return dashboard;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("purge did not reach a terminal state");
}

// Future destructive prototype test: excluded while purge is disabled.
#[cfg(any())]
#[test]
fn purge_requires_token_sentence_and_confirmation_then_removes_only_quarantine() {
    let fixture = Fixture::new("purge-roundtrip");
    let target = fixture.project("project");
    let service = fixture.service();
    let item = capture_one(&service, &fixture);
    let quarantine = item.quarantine_path.clone().expect("quarantine path");

    let preview = service
        .purge_preview(selection(&item), now_ms())
        .expect("purge preview");
    assert_eq!(preview.items.len(), 1);
    assert_eq!(preview.consent_statement, PURGE_CONSENT_STATEMENT);
    assert!(preview.authorization_token.starts_with("ptk-"));
    assert!(!preview.inventory_revision.is_empty());
    assert!(quarantine_exists(&quarantine));

    assert!(
        service
            .purge_execute(
                &preview.preview_id,
                "wrong-token",
                PURGE_CONSENT_STATEMENT,
                true,
                now_ms(),
            )
            .is_err()
    );
    assert!(
        service
            .purge_execute(
                &preview.preview_id,
                &preview.authorization_token,
                "I agree",
                true,
                now_ms(),
            )
            .is_err()
    );
    assert!(
        service
            .purge_execute(
                &preview.preview_id,
                &preview.authorization_token,
                PURGE_CONSENT_STATEMENT,
                false,
                now_ms(),
            )
            .is_err()
    );
    assert!(quarantine_exists(&quarantine));
    assert!(service.purge_status().attempts.is_empty());

    service
        .purge_execute(
            &preview.preview_id,
            &preview.authorization_token,
            PURGE_CONSENT_STATEMENT,
            true,
            now_ms(),
        )
        .expect("authorized purge");
    let dashboard = wait_purge(&service);
    let attempt = dashboard.attempts.last().expect("attempt");
    assert_eq!(attempt.state, PurgeAttemptState::Completed);
    assert_eq!(attempt.items[0].outcome, PurgeItemOutcome::Purged);
    assert!(attempt.items[0].verification.is_some());
    assert!(attempt.observed_reclaimed_bytes.is_some());
    assert!(!quarantine_exists(&quarantine));
    assert!(!target.exists(), "the original path is never touched");

    let inventory = service.inventory().expect("inventory");
    let purged = inventory.items[0].purge.as_ref().expect("purge state");
    assert_eq!(purged.outcome, PurgeItemOutcome::Purged);
    assert!(
        service
            .restore(&item.operation_id, &item.path, true, now_ms())
            .is_err(),
        "a purged entry cannot be restored"
    );
    service.shutdown();
}

// Future destructive prototype test: excluded while purge is disabled.
#[cfg(any())]
#[test]
fn simultaneous_purge_redemption_consumes_the_token_once() {
    use std::sync::Barrier;

    let fixture = Fixture::new("purge-race");
    fixture.project("project");
    let service = fixture.service();
    let item = capture_one(&service, &fixture);
    let preview = service
        .purge_preview(selection(&item), now_ms())
        .expect("purge preview");
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let service = service.clone();
        let barrier = Arc::clone(&barrier);
        let preview_id = preview.preview_id.clone();
        let token = preview.authorization_token.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            service
                .purge_execute(&preview_id, &token, PURGE_CONSENT_STATEMENT, true, now_ms())
                .map(|_| ())
        }));
    }
    let results: Vec<Result<(), String>> = handles
        .into_iter()
        .map(|handle| handle.join().expect("thread"))
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let dashboard = wait_purge(&service);
    assert_eq!(dashboard.attempts.len(), 1);
    assert_eq!(
        dashboard.attempts[0]
            .items
            .iter()
            .filter(|item| item.outcome == PurgeItemOutcome::Purged)
            .count(),
        1
    );
    service.shutdown();
}

// Future destructive prototype test: excluded while purge is disabled.
#[cfg(any())]
#[test]
fn a_changed_inventory_revision_invalidates_the_purge_preview() {
    let fixture = Fixture::new("purge-revision");
    fixture.project("project");
    fixture.project("second");
    let service = fixture.service();
    let first = capture_one(&service, &fixture);
    let purge_preview = service
        .purge_preview(selection(&first), now_ms())
        .expect("purge preview");

    let scan = fixture.scan();
    let cleanup_preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["second\\target".into()],
            now_ms(),
        )
        .expect("second cleanup preview");
    service
        .execute(&cleanup_preview.preview_id, true, &scan, now_ms())
        .expect("second move");
    wait_terminal(&service);

    let error = service
        .purge_execute(
            &purge_preview.preview_id,
            &purge_preview.authorization_token,
            PURGE_CONSENT_STATEMENT,
            true,
            now_ms(),
        )
        .expect_err("a changed captured set must require a new review");
    assert!(
        error.contains("inventory changed") || error.contains("quarantine inventory changed"),
        "unexpected error: {error}"
    );

    let inventory = service.inventory().expect("inventory");
    let both = inventory.items.clone();
    assert_eq!(both.len(), 2);
    let fresh = service
        .purge_preview(
            both.iter()
                .map(|item| PurgeSelection {
                    operation_id: item.operation_id.clone(),
                    path: item.path.clone(),
                })
                .collect(),
            now_ms(),
        )
        .expect("fresh review");
    assert_eq!(fresh.items.len(), 2);
    service
        .purge_execute(
            &fresh.preview_id,
            &fresh.authorization_token,
            PURGE_CONSENT_STATEMENT,
            true,
            now_ms(),
        )
        .expect("fresh purge");
    let dashboard = wait_purge(&service);
    assert_eq!(dashboard.attempts.len(), 1);
    assert_eq!(dashboard.attempts[0].state, PurgeAttemptState::Completed);
    service.shutdown();
}

#[test]
fn a_corrupt_purge_audit_blocks_purge_but_not_reversible_cleanup() {
    let fixture = Fixture::new("purge-corrupt-audit");
    fs::create_dir_all(fixture.base.join("app")).expect("app dir");
    fs::write(
        fixture.base.join("app").join("purge-audit.json"),
        b"{not valid json",
    )
    .expect("corrupt audit");
    let service = fixture.service();
    let status = service.purge_status();
    assert!(!status.available);
    assert!(
        status
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("could not be read"))
    );

    fixture.project("project");
    let scan = fixture.scan();
    let preview = service
        .preview(
            &fixture.root,
            &scan,
            vec!["project\\target".into()],
            now_ms(),
        )
        .expect("cleanup remains available");
    service
        .execute(&preview.preview_id, true, &scan, now_ms())
        .expect("cleanup execute");
    wait_terminal(&service);
    assert!(service.inventory().unwrap_err().contains("purge audit"));
    let error = service
        .restore("any", "project\target", true, now_ms())
        .unwrap_err();
    assert!(error.contains("purge audit is unavailable"));
    assert_eq!(
        fs::read(fixture.base.join("app").join("purge-audit.json")).unwrap(),
        b"{not valid json"
    );
    service.shutdown();
}

#[test]
fn a_restart_reconciles_an_interrupted_purge_as_uncertain_and_never_retries() {
    check_interrupted_purge_restart(false);
}

#[test]
fn a_missing_quarantine_after_interruption_remains_uncertain() {
    check_interrupted_purge_restart(true);
}

fn check_interrupted_purge_restart(missing: bool) {
    let fixture = Fixture::new("purge-restart");
    fixture.project("project");
    let service = fixture.service();
    let item = capture_one(&service, &fixture);
    let quarantine = item.quarantine_path.clone().expect("quarantine path");
    if missing {
        fs::rename(&quarantine, fixture.base.join("preserved-missing-entry"))
            .expect("move fixture entry aside");
    }
    let attempt_id = "pa-interrupted".to_string();
    let mut audit = serde_json::json!({
        "schemaVersion": 1,
        "attempts": [{
            "schemaVersion": 1,
            "attemptId": attempt_id,
            "previewId": "pur-1",
            "authorizationFingerprint": "fingerprint",
            "inventoryRevision": "revision",
            "consentStatement": PURGE_CONSENT_STATEMENT,
            "consentedAtUnixMs": 1,
            "startedAtUnixMs": 1,
            "finishedAtUnixMs": null,
            "state": "running",
            "items": [{
                "operationId": item.operation_id,
                "path": item.path,
                "quarantinePath": quarantine,
                "identity": {
                    "volumeSerial": item.identity.volume_serial,
                    "fileId": item.identity.file_id
                },
                "estimatedAllocatedBytes": item.allocated_bytes,
                "estimatedLogicalBytes": item.logical_bytes.unwrap_or(0),
                "outcome": "purging",
                "note": "deletion was starting",
                "removedFiles": 0,
                "removedDirectories": 0,
                "removedLogicalBytes": 0,
                "verification": null
            }],
            "beforeAvailableBytes": 1024,
            "afterAvailableBytes": null,
            "observedReclaimedBytes": null,
            "removedLogicalBytes": 0,
            "note": null
        }]
    });
    let mut later = audit["attempts"][0].clone();
    later["attemptId"] = serde_json::json!("pa-later-not-attempted");
    later["state"] = serde_json::json!("failed");
    later["finishedAtUnixMs"] = serde_json::json!(2);
    later["items"][0]["outcome"] = serde_json::json!("not_attempted");
    audit["attempts"].as_array_mut().unwrap().push(later);
    fs::write(
        fixture.base.join("app").join("purge-audit.json"),
        serde_json::to_vec_pretty(&audit).expect("json"),
    )
    .expect("write audit");
    service.shutdown();
    drop(service);

    let restarted = fixture.service();
    let status = restarted.purge_status();
    assert!(!status.available);
    assert!(status.detail.as_deref().unwrap().contains("disabled"));
    let attempt = status.attempts.first().expect("attempt");
    assert_eq!(attempt.state, PurgeAttemptState::Interrupted);
    assert_eq!(attempt.items[0].outcome, PurgeItemOutcome::Uncertain);
    assert_eq!(attempt.after_available_bytes, None);
    assert_eq!(attempt.observed_reclaimed_bytes, None);
    assert!(
        attempt.items[0]
            .verification
            .as_deref()
            .is_some_and(|verification| verification.contains(if missing {
                "not found"
            } else {
                "still exists"
            }))
    );
    assert_eq!(quarantine_exists(&quarantine), !missing);
    if missing {
        assert_eq!(
            fs::read(
                fixture
                    .base
                    .join("preserved-missing-entry")
                    .join("debug")
                    .join("artifact.bin")
            )
            .unwrap(),
            vec![3u8; 8192]
        );
    }
    let inventory = restarted.inventory().expect("inventory");
    assert!(!inventory.items[0].can_restore);
    assert_eq!(
        inventory.items[0].purge.as_ref().map(|purge| purge.outcome),
        Some(PurgeItemOutcome::Uncertain)
    );
    assert!(
        restarted
            .purge_preview(selection(&inventory.items[0]), now_ms())
            .is_err(),
        "an uncertain irreversible outcome cannot be re-authorized"
    );
    assert!(
        restarted
            .restore(&item.operation_id, &item.path, true, now_ms())
            .is_err(),
        "an interrupted purge is not described as recoverable"
    );
    restarted.shutdown();
    drop(restarted);
    let again = fixture.service();
    let persisted = again.purge_status();
    assert_eq!(
        persisted.attempts[0].items[0].outcome,
        PurgeItemOutcome::Uncertain
    );
    assert_eq!(persisted.attempts[0].observed_reclaimed_bytes, None);
    assert!(
        again
            .restore(&item.operation_id, &item.path, true, now_ms())
            .is_err()
    );
    again.shutdown();
}

fn quarantine_exists(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

#[test]
fn purge_is_fail_closed_until_safety_guarantees_are_available() {
    let fixture = Fixture::new("purge-safety-gate");
    fixture.project("project");
    let service = fixture.service();
    let item = capture_one(&service, &fixture);
    let quarantine = item.quarantine_path.as_deref().unwrap();
    let evidence = Path::new(quarantine).join("debug").join("artifact.bin");
    assert_eq!(
        service
            .purge_preview(selection(&item), now_ms())
            .unwrap_err(),
        PURGE_SAFETY_BLOCKER
    );
    assert_eq!(
        service
            .purge_execute("preview", "token", PURGE_CONSENT_STATEMENT, true, now_ms())
            .unwrap_err(),
        PURGE_SAFETY_BLOCKER
    );
    for (preview, token, acknowledgement, confirmed, time) in [
        ("", "", "", false, 0),
        (
            "invented",
            "invented",
            PURGE_CONSENT_STATEMENT,
            true,
            u64::MAX,
        ),
        ("preview", "token", PURGE_CONSENT_STATEMENT, true, now_ms()),
    ] {
        for _ in 0..2 {
            assert_eq!(
                service
                    .purge_execute(preview, token, acknowledgement, confirmed, time)
                    .unwrap_err(),
                PURGE_SAFETY_BLOCKER
            );
        }
    }
    assert_eq!(
        service.purge_preview(Vec::new(), 0).unwrap_err(),
        PURGE_SAFETY_BLOCKER
    );
    assert_eq!(fs::read(&evidence).unwrap(), vec![3u8; 8192]);
    assert!(!service.purge_status().available);
    assert!(service.purge_status().attempts.is_empty());
    service
        .restore(&item.operation_id, &item.path, true, now_ms())
        .expect("restore remains available");
    assert!(
        fixture
            .root
            .join("project")
            .join("target")
            .join("debug")
            .join("artifact.bin")
            .exists()
    );
    service.shutdown();
}

#[test]
fn unreadable_purge_audit_blocks_inventory_and_restore() {
    let fixture = Fixture::new("purge-unreadable");
    let path = fixture.base.join("app").join("purge-audit.json");
    fs::create_dir_all(&path).expect("create directory at audit path");
    let service = fixture.service();
    assert!(!service.purge_status().available);
    assert!(service.inventory().unwrap_err().contains("purge audit"));
    assert!(
        service
            .restore("operation", "target", true, now_ms())
            .unwrap_err()
            .contains("purge audit")
    );
    assert!(path.is_dir());
    service.shutdown();
}

#[test]
fn restore_refuses_when_the_purge_audit_is_unavailable() {
    let service = CleanupService::unavailable("test".into());
    {
        let mut inner = service.lock();
        inner.journal_error = None;
        inner.purge_error = Some("corrupt purge audit".into());
    }
    let error = service
        .restore("operation", "target", true, now_ms())
        .unwrap_err();
    assert!(error.contains("restore is blocked because the purge audit is unavailable"));
    assert!(error.contains("corrupt purge audit"));
}
