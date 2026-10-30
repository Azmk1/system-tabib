//! Read-only storage scan summary for real-machine measurements.
//!
//! Usage: cargo run --release -p doctor-platform --example storage_scan -- C:\Windows

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use doctor_platform::{ScanLimits, scan_once};

fn main() {
    let root = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .expect("usage: storage_scan <absolute root>");
    let result = scan_once(
        &root,
        ScanLimits::default(),
        Arc::new(AtomicBool::new(false)),
    );
    println!("root={}", result.root);
    println!(
        "state={:?} termination={:?}",
        result.state, result.termination
    );
    println!(
        "complete={} truncated={} durationMs={}",
        result.complete, result.truncated, result.duration_ms
    );
    println!(
        "files={} directories={} logical={} allocated={}",
        result.files_examined,
        result.directories_examined,
        result.logical_bytes,
        result.allocated_bytes
    );
    println!(
        "duplicateLinks={} skippedReparse={} skippedCloud={} inaccessible={} disappeared={} linkLimited={}",
        result.duplicate_links,
        result.skipped_reparse,
        result.skipped_cloud,
        result.inaccessible,
        result.disappeared,
        result.link_tracking_limited
    );
    println!(
        "limits entries={} durationMs={} links={} depth={}",
        result.limits.max_entries,
        result.limits.max_duration_ms,
        result.limits.max_link_entries,
        result.limits.max_depth
    );
    if let Some(volume) = result.volume {
        println!(
            "volume total={} used={} available={} free={}",
            volume.total_bytes, volume.used_bytes, volume.available_bytes, volume.total_free_bytes
        );
    }
    println!("issues={:?}", result.issues);
    for folder in result.folders.iter().take(10) {
        println!("folder\t{}\t{}", folder.logical_bytes, folder.path);
    }
    for candidate in result.candidates.iter().take(20) {
        println!(
            "candidate\t{}\t{}\t{:?}\t{}",
            candidate.logical_bytes, candidate.path, candidate.classification.risk, candidate.kind
        );
    }
}
