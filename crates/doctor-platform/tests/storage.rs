//! Filesystem fixtures for the read-only storage scanner.
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use doctor_core::storage::{
    CandidateRisk, ScanResult, ScanState, ScanTermination, StorageCandidate,
};
use doctor_platform::{ScanLimits, StorageScanHandle, revalidate_candidate, scan_once};

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "doctor-storage-{}-{tag}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("fixture root");
        Self { root }
    }

    fn file(&self, rel: &str, bytes: usize) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("fixture parent");
        }
        fs::write(path, vec![b'x'; bytes]).expect("fixture file");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn scan(root: &Path) -> ScanResult {
    scan_once(
        root,
        ScanLimits::default(),
        Arc::new(AtomicBool::new(false)),
    )
}

fn folder<'a>(result: &'a ScanResult, rel: &str) -> Option<&'a doctor_core::storage::FolderSize> {
    result.folders.iter().find(|entry| entry.path == rel)
}

fn candidate<'a>(result: &'a ScanResult, rel: &str) -> Option<&'a StorageCandidate> {
    result.candidates.iter().find(|entry| entry.path == rel)
}

#[test]
fn nested_directory_totals_and_categories_are_accurate() {
    let fixture = Fixture::new("nested");
    fixture.file("a\\one.bin", 1_000);
    fixture.file("a\\b\\two.txt", 2_000);
    fixture.file("c\\three.jpg", 3_000);

    let result = scan(&fixture.root);
    assert_eq!(result.state, ScanState::Complete);
    assert!(result.complete, "unexpected issues: {:?}", result.issues);
    assert_eq!(result.logical_bytes, 6_000);
    assert_eq!(result.files_examined, 3);
    assert_eq!(result.directories_examined, 4);

    assert_eq!(folder(&result, "").map(|f| f.logical_bytes), Some(6_000));
    assert_eq!(folder(&result, "a").map(|f| f.logical_bytes), Some(3_000));
    assert_eq!(
        folder(&result, "a\\b").map(|f| f.logical_bytes),
        Some(2_000)
    );
    assert_eq!(folder(&result, "c").map(|f| f.logical_bytes), Some(3_000));

    let category = |name: &str| {
        result
            .categories
            .iter()
            .find(|entry| entry.category == name)
            .map(|entry| entry.logical_bytes)
    };
    assert_eq!(category("other"), Some(1_000));
    assert_eq!(category("documents"), Some(2_000));
    assert_eq!(category("images"), Some(3_000));
    assert_eq!(result.files[0].path, "c\\three.jpg");
    assert!(result.volume.is_some_and(|volume| volume.total_bytes > 0));
}

#[test]
fn hard_links_are_counted_once_and_reported() {
    let fixture = Fixture::new("hardlink");
    fixture.file("a\\data.bin", 5_000);
    let link = fixture.root.join("b\\copy.bin");
    fs::create_dir_all(link.parent().expect("parent")).expect("link dir");
    fs::hard_link(fixture.root.join("a\\data.bin"), &link).expect("hard link");

    let result = scan(&fixture.root);
    assert_eq!(result.state, ScanState::Complete);
    assert_eq!(
        result.logical_bytes, 5_000,
        "a hard link must not double count"
    );
    assert_eq!(result.duplicate_links, 1);
    assert_eq!(result.files_examined, 2);

    let combined = folder(&result, "a").map_or(0, |f| f.logical_bytes)
        + folder(&result, "b").map_or(0, |f| f.logical_bytes);
    assert_eq!(combined, 5_000);
}

#[test]
fn junctions_are_not_traversed_or_double_counted() {
    let fixture = Fixture::new("junction");
    fixture.file("target\\inside.bin", 4_000);
    let link = fixture.root.join("link");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(fixture.root.join("target"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("mklink");
    assert!(status.success(), "junction creation must succeed");

    let result = scan(&fixture.root);
    assert_eq!(
        result.logical_bytes, 4_000,
        "junction target must not be scanned twice"
    );
    assert!(result.skipped_reparse >= 1);
    assert!(
        result
            .folders
            .iter()
            .all(|entry| !entry.path.starts_with("link")),
        "the junction itself must not appear as a scanned folder"
    );

    let _ = fs::remove_dir(&link);
}

#[test]
fn cancellation_is_reported_and_partial() {
    let fixture = Fixture::new("cancel");
    fixture.file("one.bin", 10);
    let cancel = Arc::new(AtomicBool::new(true));
    let result = scan_once(&fixture.root, ScanLimits::default(), cancel);
    assert_eq!(result.state, ScanState::Cancelled);
    assert!(!result.complete);
}

#[test]
fn entry_limit_truncates_without_claiming_completeness() {
    let fixture = Fixture::new("limit");
    for index in 0..20 {
        fixture.file(&format!("file-{index}.bin"), 100);
    }
    let limits = ScanLimits {
        max_entries: 5,
        ..ScanLimits::default()
    };
    let result = scan_once(&fixture.root, limits, Arc::new(AtomicBool::new(false)));
    assert_eq!(result.state, ScanState::Complete);
    assert_eq!(result.termination, ScanTermination::EntryLimit);
    assert!(result.truncated);
    assert!(!result.complete);
    assert_eq!(result.limits.max_entries, 5);
    assert!(
        result
            .issues
            .iter()
            .any(|issue| issue.contains("entry limit"))
    );
}

#[test]
fn retained_results_are_bounded() {
    let fixture = Fixture::new("bounds");
    for index in 0..540 {
        fixture.file(&format!("dir-{index}\\file.bin"), 16);
    }
    let result = scan(&fixture.root);
    assert_eq!(result.state, ScanState::Complete);
    assert!(result.folders.len() <= doctor_core::storage::MAX_FOLDERS);
    assert!(result.files.len() <= doctor_core::storage::MAX_FILES);
    assert!(result.candidates.len() <= doctor_core::storage::MAX_CANDIDATES);
}

#[test]
fn development_artifacts_require_evidence_but_are_still_reported() {
    let fixture = Fixture::new("artifacts");
    fixture.file("project\\package.json", 20);
    fixture.file("project\\node_modules\\pkg\\index.js", 4_096);
    fixture.file("rustproj\\Cargo.toml", 20);
    fixture.file("rustproj\\target\\debug\\app.exe", 2_048);
    fixture.file("loose\\node_modules\\pkg\\index.js", 1_024);
    fixture.file("AppData\\Local\\Docker\\data.bin", 8_192);

    let result = scan(&fixture.root);
    let node = candidate(&result, "project\\node_modules").expect("node_modules candidate");
    assert_eq!(node.classification.risk, CandidateRisk::LikelyRegenerable);
    assert!(node.classification.reason.contains("manifest"));

    let target = candidate(&result, "rustproj\\target").expect("target candidate");
    assert_eq!(target.classification.risk, CandidateRisk::LikelyRegenerable);

    let loose = candidate(&result, "loose\\node_modules").expect("uncorroborated candidate");
    assert_eq!(loose.classification.risk, CandidateRisk::Unknown);

    let docker = candidate(&result, "AppData\\Local\\Docker").expect("docker candidate");
    assert_eq!(
        docker.classification.risk,
        CandidateRisk::ProtectedOrSensitive
    );
    assert!(docker.classification.impact.contains("irreplaceable"));
}

#[test]
fn empty_directory_completes_with_zero_bytes() {
    let fixture = Fixture::new("empty");
    let result = scan(&fixture.root);
    assert_eq!(result.state, ScanState::Complete);
    assert!(result.complete);
    assert_eq!(result.logical_bytes, 0);
    assert_eq!(result.files_examined, 0);
}

#[test]
fn missing_root_is_rejected_before_a_scan_starts() {
    let fixture = Fixture::new("missing-root");
    let missing = fixture.root.join("does-not-exist");
    assert!(StorageScanHandle::start(missing).is_err());
}

#[test]
fn a_relative_path_is_rejected() {
    assert!(StorageScanHandle::start(PathBuf::from("relative\\folder")).is_err());
}

#[test]
fn handle_publishes_completion_and_status() {
    let fixture = Fixture::new("handle");
    fixture.file("one.bin", 32);
    let handle = StorageScanHandle::start(fixture.root.clone()).expect("start");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = handle.status();
        if status.progress.state != ScanState::Running {
            assert_eq!(status.progress.state, ScanState::Complete);
            let result = status.result.expect("result");
            assert_eq!(result.logical_bytes, 32);
            break;
        }
        assert!(Instant::now() < deadline, "scan did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.shutdown();
}

#[test]
fn duration_limit_stops_the_scan_as_partial() {
    let fixture = Fixture::new("duration");
    fixture.file("one.bin", 10);
    let result = scan_once(
        &fixture.root,
        ScanLimits {
            max_duration_ms: 0,
            ..ScanLimits::default()
        },
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(result.state, ScanState::Complete);
    assert_eq!(result.termination, ScanTermination::DurationLimit);
    assert!(result.truncated, "a zero duration budget must truncate");
    assert!(!result.complete);
    assert!(
        result.issues.iter().any(|issue| issue.contains("duration")),
        "missing duration issue: {:?}",
        result.issues
    );
}

#[test]
fn limits_and_volume_accounting_are_explicit() {
    let fixture = Fixture::new("limits-report");
    fixture.file("one.bin", 10);
    let result = scan(&fixture.root);
    assert_eq!(result.termination, ScanTermination::Completed);
    assert_eq!(result.limits.max_entries, 8_000_000);
    assert_eq!(result.limits.max_duration_ms, 900_000);
    assert_eq!(result.limits.max_link_entries, 4_000_000);
    assert_eq!(result.limits.max_depth, 256);
    let volume = result.volume.expect("volume");
    assert_eq!(
        volume.used_bytes.saturating_add(volume.total_free_bytes),
        volume.total_bytes
    );
    assert!(volume.available_bytes <= volume.total_free_bytes);
}

#[test]
fn app_caches_are_reported_only_inside_app_data() {
    let fixture = Fixture::new("app-cache");
    fixture.file(
        "Users\\someone\\AppData\\Local\\Vendor\\Cache\\blob.bin",
        2_048,
    );
    fixture.file("projects\\Vendor\\Cache\\blob.bin", 1_024);

    let result = scan(&fixture.root);
    let cache = candidate(&result, "Users\\someone\\AppData\\Local\\Vendor\\Cache")
        .expect("app cache candidate");
    assert_eq!(cache.kind, "app_cache");
    assert_eq!(cache.classification.risk, CandidateRisk::NeedsReview);
    assert!(cache.classification.requires_manual_review);
    assert!(
        candidate(&result, "projects\\Vendor\\Cache").is_none(),
        "a cache name outside application data is not enough evidence"
    );
}

#[test]
fn thousands_of_directories_keep_retention_bounded() {
    let fixture = Fixture::new("many-dirs");
    for index in 0..3_000 {
        fixture.file(&format!("dir-{index:04}\\file.bin"), 8);
    }
    let result = scan(&fixture.root);
    assert_eq!(result.state, ScanState::Complete);
    assert_eq!(result.files_examined, 3_000);
    assert!(result.folders.len() <= doctor_core::storage::MAX_FOLDERS);
    assert!(result.files.len() <= doctor_core::storage::MAX_FILES);
}

#[test]
fn a_scan_survives_concurrent_creation_and_deletion() {
    let fixture = Fixture::new("churn");
    for index in 0..800 {
        fixture.file(&format!("churn\\seed-{index:04}.bin"), 32);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let root = fixture.root.clone();
    let worker_stop = Arc::clone(&stop);
    let worker = std::thread::spawn(move || {
        let mut index = 0u64;
        while !worker_stop.load(std::sync::atomic::Ordering::Relaxed) {
            let path = root.join("churn").join(format!("churn-{}.tmp", index % 40));
            let _ = fs::write(&path, vec![b'x'; 64]);
            if index.is_multiple_of(3) {
                let _ = fs::remove_file(&path);
            }
            index += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let result = scan(&fixture.root);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    worker.join().expect("churn worker");
    assert!(matches!(
        result.state,
        ScanState::Complete | ScanState::Cancelled | ScanState::Failed
    ));
    assert!(!result.complete || result.issues.is_empty());
}

#[test]
fn revalidation_detects_current_changed_and_missing_candidates() {
    let fixture = Fixture::new("revalidate");
    fixture.file("project\\package.json", 20);
    fixture.file("project\\node_modules\\pkg\\index.js", 1_000);
    let result = scan(&fixture.root);
    let target = candidate(&result, "project\\node_modules")
        .expect("node_modules candidate")
        .clone();

    let current = revalidate_candidate(&fixture.root, &target, 1);
    assert_eq!(
        current.status,
        doctor_core::storage_plan::RevalidationStatus::Current
    );

    fixture.file("project\\node_modules\\pkg\\large.bin", 2 * 1024 * 1024);
    let changed = revalidate_candidate(&fixture.root, &target, 2);
    assert_eq!(
        changed.status,
        doctor_core::storage_plan::RevalidationStatus::Changed
    );

    fs::remove_dir_all(fixture.root.join("project\\node_modules")).expect("remove candidate");
    let missing = revalidate_candidate(&fixture.root, &target, 3);
    assert_eq!(
        missing.status,
        doctor_core::storage_plan::RevalidationStatus::Missing
    );
}

#[test]
fn a_second_handle_can_scan_after_the_first_finishes() {
    let fixture = Fixture::new("restart");
    fixture.file("one.bin", 10);
    let first = StorageScanHandle::start(fixture.root.clone()).expect("first");
    first.shutdown();
    let second = StorageScanHandle::start(fixture.root.clone()).expect("second");
    second.shutdown();
}
