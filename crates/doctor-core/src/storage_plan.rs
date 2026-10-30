//! Deterministic cleanup-plan construction and validation.
//!
//! A plan is a point-in-time review document. It never contains a command,
//! executable instruction, deletion approval or cleanup action. The scanner's
//! observed sizes are carried forward unchanged; the only derived value is a
//! conservative reclaim range that becomes zero-low when coverage or hard-link
//! accounting is uncertain.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::diagnosis::Confidence;
use crate::storage::{
    CandidateRisk, FileIdentity, RegenerationEffort, ScanLimitsReport, ScanResult, ScanState,
    ScanTermination, StorageCandidate, VolumeCapacity,
};

pub const STORAGE_PLAN_SCHEMA_VERSION: u32 = 1;
pub const STORAGE_PLAN_TOOL: &str = "system-doctor.storage-investigator";
pub const MAX_PLAN_CANDIDATES: usize = 200;
pub const MAX_PLAN_EXCLUSIONS: usize = 100;
pub const MAX_PLAN_JSON_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PLAN_PATH_CHARS: usize = 2048;
pub const MAX_PLAN_TEXT_CHARS: usize = 4096;
const STALE_PLAN_MS: u64 = 7 * 86_400_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanScan {
    pub root: String,
    pub root_identity: Option<FileIdentity>,
    pub started_at_unix_ms: u64,
    pub finished_at_unix_ms: u64,
    pub duration_ms: u64,
    pub state: ScanState,
    pub termination: ScanTermination,
    pub complete: bool,
    pub limits: ScanLimitsReport,
    pub volume: Option<VolumeCapacity>,
    pub files_examined: u64,
    pub directories_examined: u64,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub duplicate_links: u64,
    pub skipped_reparse: u64,
    pub skipped_cloud: u64,
    pub inaccessible: u64,
    pub disappeared: u64,
    pub link_tracking_limited: bool,
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanObserved {
    pub logical_bytes: u64,
    pub allocated_bytes: Option<u64>,
    pub files: u64,
    pub incomplete: bool,
    pub linked_files: u64,
    pub link_tracking_limited: bool,
    pub modified_at_unix_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReclaimEstimate {
    pub low_bytes: u64,
    pub high_bytes: u64,
    pub basis: String,
    pub uncertainty: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanCandidate {
    pub path: String,
    pub kind: String,
    pub risk: CandidateRisk,
    pub confidence: Confidence,
    pub evidence: String,
    pub impact: String,
    pub regeneration: String,
    pub regeneration_effort: RegenerationEffort,
    pub limitations: String,
    pub requires_manual_review: bool,
    pub identity: Option<FileIdentity>,
    pub observed: PlanObserved,
    pub reclaim: ReclaimEstimate,
    pub revalidation: Option<RevalidationRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevalidationStatus {
    Current,
    Changed,
    Missing,
    Inaccessible,
    Partial,
    NotChecked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevalidationRecord {
    pub path: String,
    pub checked_at_unix_ms: u64,
    pub status: RevalidationStatus,
    pub identity_matched: bool,
    pub observed_logical_bytes: u64,
    pub observed_allocated_bytes: Option<u64>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanExclusion {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanReclaim {
    pub low_bytes: u64,
    pub upper_bytes: u64,
    pub confirmed_bytes: u64,
    pub basis: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoragePlan {
    pub schema_version: u32,
    pub tool: String,
    pub read_only: bool,
    pub generated_at_unix_ms: u64,
    pub app_version: String,
    pub scan: PlanScan,
    pub candidates: Vec<PlanCandidate>,
    pub excluded: Vec<PlanExclusion>,
    pub reclaim: PlanReclaim,
    pub warnings: Vec<String>,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoragePlanRequest {
    pub selected_paths: Vec<String>,
    pub excluded: Vec<PlanExclusion>,
    pub revalidations: Vec<RevalidationRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanValidation {
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub schema_version: u32,
    pub candidate_count: usize,
    pub scan_root: String,
    pub scan_complete: bool,
    pub reclaim: Option<PlanReclaim>,
}

/// A fresh observation for one candidate, produced by a bounded re-scan or by
/// metadata-only inspection of a file candidate.
#[derive(Debug, Clone)]
pub struct CandidateObservation {
    pub exists: bool,
    pub accessible: bool,
    pub identity: Option<FileIdentity>,
    pub logical_bytes: u64,
    pub allocated_bytes: Option<u64>,
    pub complete: bool,
}

pub fn build_storage_plan(
    result: &ScanResult,
    request: &StoragePlanRequest,
    generated_at_unix_ms: u64,
    app_version: &str,
) -> Result<StoragePlan, String> {
    if app_version.trim().is_empty() || app_version.len() > 64 {
        return Err("the application version is invalid for a plan".into());
    }
    if request.selected_paths.len() > MAX_PLAN_CANDIDATES {
        return Err(format!(
            "a plan can contain at most {MAX_PLAN_CANDIDATES} selected candidates"
        ));
    }
    if request.excluded.len() > MAX_PLAN_EXCLUSIONS {
        return Err(format!(
            "a plan can contain at most {MAX_PLAN_EXCLUSIONS} exclusions"
        ));
    }

    let by_path: BTreeMap<&str, &StorageCandidate> = result
        .candidates
        .iter()
        .map(|candidate| (candidate.path.as_str(), candidate))
        .collect();

    let mut selected = BTreeSet::new();
    for path in &request.selected_paths {
        if !selected.insert(path.as_str()) {
            return Err(format!("candidate '{path}' was selected more than once"));
        }
        if !by_path.contains_key(path.as_str()) {
            return Err(format!("'{path}' is not a candidate from this scan"));
        }
    }

    let mut excluded = Vec::with_capacity(request.excluded.len());
    let mut excluded_paths = BTreeSet::new();
    for exclusion in &request.excluded {
        validate_relative_path(&exclusion.path)
            .map_err(|error| format!("excluded path '{}': {error}", exclusion.path))?;
        if !excluded_paths.insert(exclusion.path.as_str()) {
            return Err(format!("'{}' was excluded more than once", exclusion.path));
        }
        if !by_path.contains_key(exclusion.path.as_str()) {
            return Err(format!(
                "'{}' is not a candidate from this scan",
                exclusion.path
            ));
        }
        if selected.contains(exclusion.path.as_str()) {
            return Err(format!(
                "'{}' is both selected and excluded",
                exclusion.path
            ));
        }
        for path in &selected {
            if is_within(path, &exclusion.path) {
                return Err(format!(
                    "selected candidate '{path}' is inside excluded path '{}'",
                    exclusion.path
                ));
            }
            if is_within(&exclusion.path, path) {
                return Err(format!(
                    "excluded path '{}' is inside selected candidate '{path}'",
                    exclusion.path
                ));
            }
        }
        excluded.push(PlanExclusion {
            path: exclusion.path.clone(),
            reason: if exclusion.reason.trim().is_empty() {
                "Excluded by the user".into()
            } else {
                exclusion.reason.chars().take(512).collect()
            },
        });
    }

    let mut revalidations = BTreeMap::new();
    for record in &request.revalidations {
        if !selected.contains(record.path.as_str()) {
            return Err(format!(
                "revalidation for '{}' does not match a selected candidate",
                record.path
            ));
        }
        if revalidations.insert(record.path.as_str(), record).is_some() {
            return Err(format!("'{}' was revalidated more than once", record.path));
        }
    }

    let mut selected_sorted: Vec<&str> = selected.iter().copied().collect();
    selected_sorted.sort_by_key(|path| (depth(path), *path));
    let mut kept: Vec<&str> = Vec::new();
    let mut nested_covered = 0usize;
    for path in selected_sorted {
        if kept.iter().any(|ancestor| is_within(path, ancestor)) {
            nested_covered += 1;
        } else {
            kept.push(path);
        }
    }
    kept.sort_by_key(|path| *path);

    let mut candidates = Vec::with_capacity(kept.len());
    for path in &kept {
        let candidate = by_path
            .get(path)
            .copied()
            .ok_or_else(|| format!("'{path}' disappeared from the scan result"))?;
        let reclaim = estimate_reclaim(candidate, result);
        candidates.push(PlanCandidate {
            path: candidate.path.clone(),
            kind: candidate.kind.clone(),
            risk: candidate.classification.risk,
            confidence: candidate.classification.confidence,
            evidence: candidate.classification.reason.clone(),
            impact: candidate.classification.impact.clone(),
            regeneration: candidate.classification.regeneration.clone(),
            regeneration_effort: candidate.classification.regeneration_effort,
            limitations: candidate.classification.limitations.clone(),
            requires_manual_review: candidate.classification.requires_manual_review,
            identity: candidate.identity.clone(),
            observed: PlanObserved {
                logical_bytes: candidate.logical_bytes,
                allocated_bytes: candidate.allocated_bytes,
                files: candidate.files,
                incomplete: candidate.incomplete,
                linked_files: candidate.linked_files,
                link_tracking_limited: candidate.link_tracking_limited,
                modified_at_unix_ms: candidate.modified_at_unix_ms,
            },
            reclaim,
            revalidation: revalidations.get(path).map(|record| (*record).clone()),
        });
    }
    candidates.sort_by(|left, right| {
        right
            .reclaim
            .high_bytes
            .cmp(&left.reclaim.high_bytes)
            .then_with(|| left.path.cmp(&right.path))
    });

    let mut plan_warnings = Vec::new();
    if !result.complete {
        plan_warnings.push(format!(
            "The scan is not complete ({}); sizes and reclaim estimates are lower bounds.",
            termination_label(result.termination)
        ));
    }
    if result.truncated {
        plan_warnings.push(
            "The scanner stopped at an explicit work limit; it did not examine the entire scope."
                .into(),
        );
    }
    if result.inaccessible > 0 {
        plan_warnings.push(format!(
            "{} folders were unreadable and their contents are not included.",
            result.inaccessible
        ));
    }
    if result.disappeared > 0 {
        plan_warnings.push(format!(
            "{} folders disappeared during the scan; the inventory is point-in-time.",
            result.disappeared
        ));
    }
    if result.link_tracking_limited {
        plan_warnings.push(
            "Hard-link tracking reached its limit; some linked files may be counted more than once."
                .into(),
        );
    }
    if nested_covered > 0 {
        plan_warnings.push(format!(
            "{nested_covered} selected candidate(s) were nested inside another selected candidate and were counted once."
        ));
    }
    let manual = candidates
        .iter()
        .filter(|candidate| candidate.requires_manual_review)
        .count();
    if manual > 0 {
        plan_warnings.push(format!(
            "{manual} selected candidate(s) require manual review before any future action."
        ));
    }
    let missing_revalidation = candidates
        .iter()
        .filter(|candidate| candidate.revalidation.is_none())
        .count();
    if missing_revalidation > 0 {
        plan_warnings.push(format!(
            "{missing_revalidation} selected candidate(s) were not revalidated in this session."
        ));
    }
    let stale_revalidation = candidates
        .iter()
        .filter(|candidate| {
            candidate
                .revalidation
                .as_ref()
                .is_some_and(|record| record.status != RevalidationStatus::Current)
        })
        .count();
    if stale_revalidation > 0 {
        plan_warnings.push(format!(
            "{stale_revalidation} selected candidate(s) are not current; revalidate before any future action."
        ));
    }
    if candidates.is_empty() {
        plan_warnings.push("No candidates were selected; this plan is empty.".into());
    }

    let reclaim = total_reclaim(&candidates);
    let scan = PlanScan {
        root: result.root.clone(),
        root_identity: result.root_identity.clone(),
        started_at_unix_ms: result.started_at_unix_ms,
        finished_at_unix_ms: result.finished_at_unix_ms,
        duration_ms: result.duration_ms,
        state: result.state,
        termination: result.termination,
        complete: result.complete,
        limits: result.limits,
        volume: result.volume,
        files_examined: result.files_examined,
        directories_examined: result.directories_examined,
        logical_bytes: result.logical_bytes,
        allocated_bytes: result.allocated_bytes,
        duplicate_links: result.duplicate_links,
        skipped_reparse: result.skipped_reparse,
        skipped_cloud: result.skipped_cloud,
        inaccessible: result.inaccessible,
        disappeared: result.disappeared,
        link_tracking_limited: result.link_tracking_limited,
        issues: result.issues.clone(),
    };

    let plan = StoragePlan {
        schema_version: STORAGE_PLAN_SCHEMA_VERSION,
        tool: STORAGE_PLAN_TOOL.into(),
        read_only: true,
        generated_at_unix_ms,
        app_version: app_version.into(),
        scan,
        candidates,
        excluded,
        reclaim,
        warnings: plan_warnings,
        limitations: vec![
            "Point-in-time metadata only; file contents were not read, hashed or uploaded."
                .into(),
            "Hard links, excluded reparse points and cloud placeholders can make the space actually freed differ from the estimate."
                .into(),
            "Allocated size comes from directory entries, not a sparse or compressed physical measurement."
                .into(),
            "A plan is a review document, not authorization to delete; this build has no cleanup action."
                .into(),
        ],
    };
    validate_plan(&plan, generated_at_unix_ms)
        .map_err(|errors| format!("the plan did not validate: {}", errors.join("; ")))?;
    Ok(plan)
}

fn estimate_reclaim(candidate: &StorageCandidate, result: &ScanResult) -> ReclaimEstimate {
    let high = candidate.allocated_bytes.unwrap_or(candidate.logical_bytes);
    let mut uncertainty = Vec::new();
    if candidate.incomplete {
        uncertainty.push("Subtree coverage is incomplete.".to_string());
    }
    if candidate.linked_files > 0 {
        uncertainty.push(format!(
            "{} hard-linked file(s) were seen; removing this path may not free their storage.",
            candidate.linked_files
        ));
    }
    if candidate.link_tracking_limited || result.link_tracking_limited {
        uncertainty.push(
            "Hard-link tracking reached its limit; linked bytes may be counted more than once."
                .into(),
        );
    }
    if candidate.allocated_bytes.is_none() {
        uncertainty.push("Allocated size was unavailable; logical size is an upper bound.".into());
    }
    ReclaimEstimate {
        low_bytes: if uncertainty.is_empty() { high } else { 0 },
        high_bytes: high,
        basis: if candidate.allocated_bytes.is_some() {
            "Allocated size from directory entries".into()
        } else {
            "Logical size; allocated size was unavailable".into()
        },
        uncertainty,
    }
}

fn total_reclaim(candidates: &[PlanCandidate]) -> PlanReclaim {
    let low = candidates.iter().fold(0u64, |sum, candidate| {
        sum.saturating_add(candidate.reclaim.low_bytes)
    });
    let upper = candidates.iter().fold(0u64, |sum, candidate| {
        sum.saturating_add(candidate.reclaim.high_bytes)
    });
    let confirmed = candidates
        .iter()
        .filter(|candidate| candidate.reclaim.low_bytes == candidate.reclaim.high_bytes)
        .fold(0u64, |sum, candidate| {
            sum.saturating_add(candidate.reclaim.high_bytes)
        });
    PlanReclaim {
        low_bytes: low,
        upper_bytes: upper,
        confirmed_bytes: confirmed,
        basis: "Low is zero when coverage, hard links or allocation is uncertain; upper is the observed allocated total.".into(),
    }
}

/// Compare a fresh observation with the candidate captured in the scan. The
/// rules are deliberately conservative: a changed identity or a material size
/// change outranks a partial walk, and a current result still says only that
/// the metadata matched, never that deleting the path is safe.
pub fn classify_revalidation(
    candidate: &StorageCandidate,
    observation: &CandidateObservation,
    checked_at_unix_ms: u64,
) -> RevalidationRecord {
    let record = |status, identity_matched, note: String| RevalidationRecord {
        path: candidate.path.clone(),
        checked_at_unix_ms,
        status,
        identity_matched,
        observed_logical_bytes: observation.logical_bytes,
        observed_allocated_bytes: observation.allocated_bytes,
        note,
    };
    if !observation.exists {
        return record(
            RevalidationStatus::Missing,
            false,
            "The path no longer exists.".into(),
        );
    }
    if !observation.accessible {
        return record(
            RevalidationStatus::Inaccessible,
            false,
            "The path exists but could not be read.".into(),
        );
    }

    let identity_matched = match (&candidate.identity, &observation.identity) {
        (Some(old), Some(new)) => old == new,
        _ => false,
    };
    if let (Some(old), Some(new)) = (&candidate.identity, &observation.identity)
        && old != new
    {
        return record(
            RevalidationStatus::Changed,
            false,
            "The filesystem identity changed; this is no longer the candidate that was scanned."
                .into(),
        );
    }

    let old_bytes = candidate.allocated_bytes.unwrap_or(candidate.logical_bytes);
    let new_bytes = observation
        .allocated_bytes
        .unwrap_or(observation.logical_bytes);
    let delta = old_bytes.abs_diff(new_bytes);
    let threshold = (old_bytes / 20).max(1024 * 1024);
    if delta > threshold {
        return record(
            RevalidationStatus::Changed,
            identity_matched,
            format!("Observed size changed by {delta} bytes since the scan."),
        );
    }
    if !observation.complete {
        return record(
            RevalidationStatus::Partial,
            identity_matched,
            "The revalidation walk was incomplete; only the observed part was compared.".into(),
        );
    }
    let note = if candidate.identity.is_some() && observation.identity.is_some() {
        "Identity and observed size still match. This is not authorization to delete."
    } else {
        "Size still matches; filesystem identity was unavailable for one side. This is not authorization to delete."
    };
    record(RevalidationStatus::Current, identity_matched, note.into())
}

/// Parse and validate a plan without trusting any field in it. Unknown fields
/// are rejected, so a plan containing a command or script fails at the schema
/// boundary rather than being interpreted later.
pub fn validate_storage_plan_json(json: &str, now_unix_ms: u64) -> PlanValidation {
    if json.len() > MAX_PLAN_JSON_BYTES {
        return invalid(format!(
            "the plan exceeds the {} byte limit",
            MAX_PLAN_JSON_BYTES
        ));
    }
    let plan: StoragePlan = match serde_json::from_str(json) {
        Ok(plan) => plan,
        Err(error) => return invalid(format!("the plan is not valid JSON for schema 1: {error}")),
    };
    let errors = validate_plan(&plan, now_unix_ms).err().unwrap_or_default();
    let mut warnings = plan.warnings.clone();
    if now_unix_ms.saturating_sub(plan.generated_at_unix_ms) > STALE_PLAN_MS {
        warnings
            .push("The plan is older than seven days; revalidate before any future action.".into());
    }
    if plan.generated_at_unix_ms > now_unix_ms.saturating_add(300_000) {
        warnings.push("The plan is timestamped in the future; check the system clock.".into());
    }
    if !plan.scan.complete {
        warnings.push("The plan describes a partial scan.".into());
    }
    PlanValidation {
        valid: errors.is_empty(),
        errors,
        warnings,
        schema_version: plan.schema_version,
        candidate_count: plan.candidates.len(),
        scan_root: plan.scan.root,
        scan_complete: plan.scan.complete,
        reclaim: Some(plan.reclaim),
    }
}

fn invalid(message: String) -> PlanValidation {
    PlanValidation {
        valid: false,
        errors: vec![message],
        warnings: Vec::new(),
        schema_version: 0,
        candidate_count: 0,
        scan_root: String::new(),
        scan_complete: false,
        reclaim: None,
    }
}

fn validate_plan(plan: &StoragePlan, now_unix_ms: u64) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if plan.schema_version != STORAGE_PLAN_SCHEMA_VERSION {
        errors.push(format!(
            "unsupported schema version {} (expected {STORAGE_PLAN_SCHEMA_VERSION})",
            plan.schema_version
        ));
    }
    if plan.tool != STORAGE_PLAN_TOOL {
        errors.push("the plan names an unknown tool".into());
    }
    if !plan.read_only {
        errors.push("the plan is not marked read-only".into());
    }
    if plan.generated_at_unix_ms == 0 {
        errors.push("the plan has no generation timestamp".into());
    }
    if plan.app_version.trim().is_empty() || plan.app_version.len() > 64 {
        errors.push("the application version is missing or too long".into());
    }
    if plan.candidates.len() > MAX_PLAN_CANDIDATES {
        errors.push(format!(
            "the plan contains more than {MAX_PLAN_CANDIDATES} candidates"
        ));
    }
    if plan.excluded.len() > MAX_PLAN_EXCLUSIONS {
        errors.push(format!(
            "the plan contains more than {MAX_PLAN_EXCLUSIONS} exclusions"
        ));
    }
    if plan.warnings.len() > 50 {
        errors.push("the plan contains too many warnings".into());
    }
    if plan.limitations.len() > 20 {
        errors.push("the plan contains too many limitations".into());
    }
    if plan.scan.root.trim().is_empty() || plan.scan.root.len() > MAX_PLAN_PATH_CHARS {
        errors.push("the scan root is missing or too long".into());
    }
    if plan.scan.root.chars().any(char::is_control) {
        errors.push("the scan root contains a control character".into());
    }
    if plan.scan.started_at_unix_ms > plan.scan.finished_at_unix_ms
        && plan.scan.finished_at_unix_ms != 0
    {
        errors.push("the scan finished before it started".into());
    }
    if plan.scan.limits.max_entries == 0
        || plan.scan.limits.max_duration_ms == 0
        || plan.scan.limits.max_link_entries == 0
        || plan.scan.limits.max_depth == 0
    {
        errors.push("the scan limits are invalid".into());
    }
    if plan.scan.complete {
        if plan.scan.state != ScanState::Complete
            || plan.scan.termination != ScanTermination::Completed
        {
            errors.push("a complete scan must have completed without a termination limit".into());
        }
        if plan.scan.inaccessible > 0
            || plan.scan.disappeared > 0
            || plan.scan.link_tracking_limited
        {
            errors
                .push("a scan with unreadable paths or limited tracking cannot be complete".into());
        }
    }
    for issue in &plan.scan.issues {
        if issue.len() > MAX_PLAN_TEXT_CHARS {
            errors.push("a scan issue is too long".into());
        }
    }
    if let Some(volume) = plan.scan.volume {
        if volume.used_bytes.saturating_add(volume.total_free_bytes) != volume.total_bytes {
            errors.push("the volume's used, free and total bytes disagree".into());
        }
        if volume.available_bytes > volume.total_free_bytes
            || volume.total_free_bytes > volume.total_bytes
        {
            errors.push("the volume's available or free space exceeds its total".into());
        }
    }

    let mut seen = BTreeSet::new();
    let mut paths = Vec::with_capacity(plan.candidates.len());
    for candidate in &plan.candidates {
        if let Err(error) = validate_relative_path(&candidate.path) {
            errors.push(format!("candidate '{}': {error}", candidate.path));
        }
        if !seen.insert(candidate.path.as_str()) {
            errors.push(format!("candidate '{}' appears twice", candidate.path));
        }
        paths.push(candidate.path.as_str());
        if candidate.kind.is_empty() || candidate.kind.len() > 64 {
            errors.push(format!(
                "candidate '{}' has an invalid kind",
                candidate.path
            ));
        }
        for (label, value) in [
            ("evidence", &candidate.evidence),
            ("impact", &candidate.impact),
            ("regeneration", &candidate.regeneration),
            ("limitations", &candidate.limitations),
        ] {
            if value.len() > MAX_PLAN_TEXT_CHARS {
                errors.push(format!(
                    "candidate '{}' has an overlong {label}",
                    candidate.path
                ));
            }
        }
        let expected_high = candidate
            .observed
            .allocated_bytes
            .unwrap_or(candidate.observed.logical_bytes);
        if candidate.reclaim.high_bytes != expected_high {
            errors.push(format!(
                "candidate '{}' has a reclaim high that does not match its observed size",
                candidate.path
            ));
        }
        if candidate.reclaim.low_bytes > candidate.reclaim.high_bytes {
            errors.push(format!(
                "candidate '{}' has a reclaim low above its high",
                candidate.path
            ));
        }
        if candidate.reclaim.low_bytes != 0
            && candidate.reclaim.low_bytes != candidate.reclaim.high_bytes
        {
            errors.push(format!(
                "candidate '{}' has a reclaim low that is neither zero nor the observed size",
                candidate.path
            ));
        }
        if candidate.reclaim.basis.is_empty() || candidate.reclaim.basis.len() > 512 {
            errors.push(format!(
                "candidate '{}' has an invalid reclaim basis",
                candidate.path
            ));
        }
        if candidate.reclaim.uncertainty.len() > 8 {
            errors.push(format!(
                "candidate '{}' has too many uncertainty notes",
                candidate.path
            ));
        }
        for note in &candidate.reclaim.uncertainty {
            if note.len() > 512 {
                errors.push(format!(
                    "candidate '{}' has an overlong uncertainty note",
                    candidate.path
                ));
            }
        }
        if let Some(record) = &candidate.revalidation {
            if record.path != candidate.path {
                errors.push(format!(
                    "candidate '{}' embeds a revalidation for another path",
                    candidate.path
                ));
            }
            if record.note.len() > 512 {
                errors.push(format!(
                    "candidate '{}' has an overlong revalidation note",
                    candidate.path
                ));
            }
        }
    }
    for left in 0..paths.len() {
        for right in left + 1..paths.len() {
            if is_within(paths[left], paths[right]) || is_within(paths[right], paths[left]) {
                errors.push(format!(
                    "candidates '{}' and '{}' overlap; a plan must count a nested path once",
                    paths[left], paths[right]
                ));
            }
        }
    }
    for exclusion in &plan.excluded {
        if let Err(error) = validate_relative_path(&exclusion.path) {
            errors.push(format!("excluded path '{}': {error}", exclusion.path));
        }
        if exclusion.reason.len() > 512 {
            errors.push(format!(
                "excluded path '{}' has an overlong reason",
                exclusion.path
            ));
        }
        if plan
            .candidates
            .iter()
            .any(|candidate| candidate.path == exclusion.path)
        {
            errors.push(format!(
                "'{}' is both in the plan and excluded",
                exclusion.path
            ));
        }
        if plan.candidates.iter().any(|candidate| {
            is_within(&candidate.path, &exclusion.path)
                || is_within(&exclusion.path, &candidate.path)
        }) {
            errors.push(format!(
                "excluded path '{}' overlaps a plan candidate",
                exclusion.path
            ));
        }
    }

    let expected_low = plan.candidates.iter().fold(0u64, |sum, candidate| {
        sum.saturating_add(candidate.reclaim.low_bytes)
    });
    let expected_upper = plan.candidates.iter().fold(0u64, |sum, candidate| {
        sum.saturating_add(candidate.reclaim.high_bytes)
    });
    let expected_confirmed = plan
        .candidates
        .iter()
        .filter(|candidate| candidate.reclaim.low_bytes == candidate.reclaim.high_bytes)
        .fold(0u64, |sum, candidate| {
            sum.saturating_add(candidate.reclaim.high_bytes)
        });
    if plan.reclaim.low_bytes != expected_low
        || plan.reclaim.upper_bytes != expected_upper
        || plan.reclaim.confirmed_bytes != expected_confirmed
    {
        errors.push("the plan reclaim totals do not match its candidates".into());
    }
    if plan.reclaim.basis.is_empty() || plan.reclaim.basis.len() > 512 {
        errors.push("the plan reclaim basis is invalid".into());
    }
    if plan.generated_at_unix_ms > now_unix_ms.saturating_add(300_000) {
        errors.push("the plan is timestamped in the future".into());
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn validate_relative_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("path is empty".into());
    }
    if path.len() > MAX_PLAN_PATH_CHARS {
        return Err("path is too long".into());
    }
    if path.chars().any(char::is_control) {
        return Err("path contains a control character".into());
    }
    if path.starts_with('\\') || path.starts_with('/') {
        return Err("path must be relative to the scan root".into());
    }
    if path.contains(':') {
        return Err("path must not contain a drive or alternate-stream separator".into());
    }
    if path.contains('/') {
        return Err("path must use Windows separators".into());
    }
    if path.ends_with('\\') {
        return Err("path must not end with a separator".into());
    }
    if path
        .chars()
        .any(|value| matches!(value, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err("path contains a character Windows does not allow in file names".into());
    }
    for component in path.split('\\') {
        if component.is_empty() || component == "." || component == ".." {
            return Err("path contains an empty or traversal component".into());
        }
    }
    Ok(())
}

fn is_within(path: &str, ancestor: &str) -> bool {
    if ancestor.is_empty() || path.len() <= ancestor.len() || !path.is_char_boundary(ancestor.len())
    {
        return false;
    }
    let (head, rest) = path.split_at(ancestor.len());
    head.eq_ignore_ascii_case(ancestor) && rest.starts_with('\\')
}

fn depth(path: &str) -> usize {
    path.split('\\').count()
}

fn termination_label(termination: ScanTermination) -> &'static str {
    match termination {
        ScanTermination::Completed => "completed",
        ScanTermination::Cancelled => "cancelled",
        ScanTermination::EntryLimit => "entry limit",
        ScanTermination::DurationLimit => "duration limit",
        ScanTermination::DepthLimit => "depth limit",
        ScanTermination::Failed => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::classify_artifact;
    use crate::storage::{ArtifactKind, CategorySize, FileSize, FolderSize, ScanLimitsReport};

    fn candidate(path: &str, allocated: u64, kind: ArtifactKind) -> StorageCandidate {
        StorageCandidate {
            path: path.into(),
            kind: format!("{kind:?}").to_ascii_lowercase(),
            logical_bytes: allocated,
            allocated_bytes: Some(allocated),
            files: 10,
            modified_at_unix_ms: None,
            identity: Some(FileIdentity::from_u64(1, 42)),
            incomplete: false,
            linked_files: 0,
            link_tracking_limited: false,
            classification: classify_artifact(kind, true, false),
        }
    }

    fn result_with(candidates: Vec<StorageCandidate>) -> ScanResult {
        ScanResult {
            root: "C:\\work".into(),
            state: ScanState::Complete,
            termination: ScanTermination::Completed,
            complete: true,
            started_at_unix_ms: 1_000,
            finished_at_unix_ms: 2_000,
            duration_ms: 1_000,
            limits: ScanLimitsReport::default_limits(),
            root_identity: Some(FileIdentity::from_u64(1, 1)),
            volume: Some(VolumeCapacity {
                total_bytes: 100_000,
                used_bytes: 50_000,
                available_bytes: 50_000,
                total_free_bytes: 50_000,
            }),
            files_examined: 100,
            directories_examined: 10,
            logical_bytes: candidates.iter().map(|c| c.logical_bytes).sum(),
            allocated_bytes: candidates.iter().filter_map(|c| c.allocated_bytes).sum(),
            unknown_allocation_files: 0,
            duplicate_links: 0,
            skipped_reparse: 0,
            skipped_cloud: 0,
            inaccessible: 0,
            disappeared: 0,
            truncated: false,
            link_tracking_limited: false,
            issues: Vec::new(),
            folders: Vec::<FolderSize>::new(),
            files: Vec::<FileSize>::new(),
            categories: Vec::<CategorySize>::new(),
            candidates,
        }
    }

    fn request(selected: &[&str]) -> StoragePlanRequest {
        StoragePlanRequest {
            selected_paths: selected.iter().map(|path| (*path).to_string()).collect(),
            excluded: Vec::new(),
            revalidations: Vec::new(),
        }
    }

    #[test]
    fn nested_selections_are_counted_once() {
        let result = result_with(vec![
            candidate("target", 5_000, ArtifactKind::RustTarget),
            candidate("target\\debug", 2_000, ArtifactKind::BuildOutput),
        ]);
        let plan = build_storage_plan(
            &result,
            &request(&["target", "target\\debug"]),
            10_000,
            "0.1.0",
        )
        .expect("plan");
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].path, "target");
        assert_eq!(plan.reclaim.upper_bytes, 5_000);
        assert!(
            plan.warnings
                .iter()
                .any(|warning| warning.contains("nested"))
        );
    }

    #[test]
    fn nested_paths_with_unicode_prefixes_do_not_panic() {
        let result = result_with(vec![
            candidate("项目\\target", 5_000, ArtifactKind::RustTarget),
            candidate("项目\\target\\debug", 2_000, ArtifactKind::BuildOutput),
        ]);
        let plan = build_storage_plan(
            &result,
            &request(&["项目\\target", "项目\\target\\debug"]),
            10_000,
            "0.1.0",
        )
        .expect("plan");
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].path, "项目\\target");
        assert_eq!(plan.reclaim.upper_bytes, 5_000);
    }

    #[test]
    fn hard_links_make_the_low_estimate_zero() {
        let mut linked = candidate("project\\target", 5_000, ArtifactKind::RustTarget);
        linked.linked_files = 2;
        let result = result_with(vec![linked]);
        let plan = build_storage_plan(&result, &request(&["project\\target"]), 10_000, "0.1.0")
            .expect("plan");
        assert_eq!(plan.candidates[0].reclaim.low_bytes, 0);
        assert_eq!(plan.candidates[0].reclaim.high_bytes, 5_000);
        assert_eq!(plan.reclaim.low_bytes, 0);
        assert_eq!(plan.reclaim.upper_bytes, 5_000);
        assert_eq!(plan.reclaim.confirmed_bytes, 0);
    }

    #[test]
    fn incomplete_candidates_are_not_confirmed() {
        let mut incomplete = candidate("project\\node_modules", 5_000, ArtifactKind::NodeModules);
        incomplete.incomplete = true;
        let result = result_with(vec![incomplete]);
        let plan = build_storage_plan(
            &result,
            &request(&["project\\node_modules"]),
            10_000,
            "0.1.0",
        )
        .expect("plan");
        assert_eq!(plan.reclaim.low_bytes, 0);
        assert_eq!(plan.reclaim.confirmed_bytes, 0);
        assert!(
            plan.candidates[0]
                .reclaim
                .uncertainty
                .iter()
                .any(|note| note.contains("incomplete"))
        );
    }

    #[test]
    fn a_partial_scan_produces_warnings_not_a_silent_total() {
        let mut result = result_with(vec![candidate("target", 5_000, ArtifactKind::RustTarget)]);
        result.complete = false;
        result.inaccessible = 2;
        result.termination = ScanTermination::EntryLimit;
        result.truncated = true;
        let plan =
            build_storage_plan(&result, &request(&["target"]), 10_000, "0.1.0").expect("plan");
        assert!(
            plan.warnings
                .iter()
                .any(|warning| warning.contains("not complete"))
        );
        assert!(
            plan.warnings
                .iter()
                .any(|warning| warning.contains("unreadable"))
        );
    }

    #[test]
    fn exclusions_must_not_overlap_selected_candidates() {
        let result = result_with(vec![
            candidate("target", 5_000, ArtifactKind::RustTarget),
            candidate("target\\debug", 2_000, ArtifactKind::BuildOutput),
        ]);
        let mut request = request(&["target"]);
        request.excluded.push(PlanExclusion {
            path: "target\\debug".into(),
            reason: "keep".into(),
        });
        assert!(build_storage_plan(&result, &request, 10_000, "0.1.0").is_err());
    }

    #[test]
    fn plan_round_trips_through_the_untrusted_parser() {
        let result = result_with(vec![
            candidate("target", 5_000, ArtifactKind::RustTarget),
            candidate("project\\node_modules", 4_000, ArtifactKind::NodeModules),
        ]);
        let plan = build_storage_plan(
            &result,
            &request(&["target", "project\\node_modules"]),
            10_000,
            "0.1.0",
        )
        .expect("plan");
        let json = serde_json::to_string_pretty(&plan).expect("json");
        let validation = validate_storage_plan_json(&json, 10_000);
        assert!(validation.valid, "{:?}", validation.errors);
        assert_eq!(validation.candidate_count, 2);
        assert_eq!(validation.reclaim.expect("reclaim").upper_bytes, 9_000);
    }

    #[test]
    fn malformed_and_unknown_fields_are_rejected() {
        let mut value = serde_json::json!({
            "schemaVersion": STORAGE_PLAN_SCHEMA_VERSION,
            "tool": STORAGE_PLAN_TOOL,
            "readOnly": true,
            "generatedAtUnixMs": 10_000,
            "appVersion": "0.1.0",
            "scan": {
                "root": "C:\\work",
                "rootIdentity": null,
                "startedAtUnixMs": 1_000,
                "finishedAtUnixMs": 2_000,
                "durationMs": 1_000,
                "state": "complete",
                "termination": "completed",
                "complete": true,
                "limits": {
                    "maxEntries": 8_000_000,
                    "maxDurationMs": 900_000,
                    "maxLinkEntries": 4_000_000,
                    "maxDepth": 256
                },
                "volume": null,
                "filesExamined": 1,
                "directoriesExamined": 1,
                "logicalBytes": 1,
                "allocatedBytes": 1,
                "duplicateLinks": 0,
                "skippedReparse": 0,
                "skippedCloud": 0,
                "inaccessible": 0,
                "disappeared": 0,
                "linkTrackingLimited": false,
                "issues": []
            },
            "candidates": [],
            "excluded": [],
            "reclaim": {
                "lowBytes": 0,
                "upperBytes": 0,
                "confirmedBytes": 0,
                "basis": "none"
            },
            "warnings": [],
            "limitations": []
        });
        value["command"] = serde_json::json!("delete everything");
        let validation = validate_storage_plan_json(&value.to_string(), 10_000);
        assert!(!validation.valid);
        assert!(validation.errors[0].contains("unknown field"));

        let validation = validate_storage_plan_json("{not json", 10_000);
        assert!(!validation.valid);
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        for path in [
            "..\\escape",
            "C:\\absolute",
            "foo:bar",
            "\\\\server\\share",
            "a\\\\b",
            "a/../b",
        ] {
            let source = candidate("target", 1, ArtifactKind::RustTarget);
            let reclaim = ReclaimEstimate {
                low_bytes: 1,
                high_bytes: 1,
                basis: "test".into(),
                uncertainty: Vec::new(),
            };
            let plan = StoragePlan {
                schema_version: STORAGE_PLAN_SCHEMA_VERSION,
                tool: STORAGE_PLAN_TOOL.into(),
                read_only: true,
                generated_at_unix_ms: 10_000,
                app_version: "0.1.0".into(),
                scan: PlanScan {
                    root: "C:\\work".into(),
                    root_identity: None,
                    started_at_unix_ms: 1,
                    finished_at_unix_ms: 2,
                    duration_ms: 1,
                    state: ScanState::Complete,
                    termination: ScanTermination::Completed,
                    complete: true,
                    limits: ScanLimitsReport::default_limits(),
                    volume: None,
                    files_examined: 1,
                    directories_examined: 1,
                    logical_bytes: 1,
                    allocated_bytes: 1,
                    duplicate_links: 0,
                    skipped_reparse: 0,
                    skipped_cloud: 0,
                    inaccessible: 0,
                    disappeared: 0,
                    link_tracking_limited: false,
                    issues: Vec::new(),
                },
                candidates: vec![PlanCandidate {
                    path: path.into(),
                    kind: "rust_target".into(),
                    risk: CandidateRisk::LikelyRegenerable,
                    confidence: Confidence::Medium,
                    evidence: "test".into(),
                    impact: "test".into(),
                    regeneration: "test".into(),
                    regeneration_effort: RegenerationEffort::Moderate,
                    limitations: "test".into(),
                    requires_manual_review: false,
                    identity: source.identity.clone(),
                    observed: PlanObserved {
                        logical_bytes: 1,
                        allocated_bytes: Some(1),
                        files: 1,
                        incomplete: false,
                        linked_files: 0,
                        link_tracking_limited: false,
                        modified_at_unix_ms: None,
                    },
                    reclaim,
                    revalidation: None,
                }],
                excluded: Vec::new(),
                reclaim: PlanReclaim {
                    low_bytes: 1,
                    upper_bytes: 1,
                    confirmed_bytes: 1,
                    basis: "test".into(),
                },
                warnings: Vec::new(),
                limitations: Vec::new(),
            };
            assert!(
                validate_plan(&plan, 10_000).is_err(),
                "unsafe path {path} was accepted"
            );
        }
    }

    #[test]
    fn stale_plans_warn_but_remain_parseable() {
        let result = result_with(vec![candidate("target", 5_000, ArtifactKind::RustTarget)]);
        let plan = build_storage_plan(&result, &request(&["target"]), 1, "0.1.0").expect("plan");
        let json = serde_json::to_string(&plan).expect("json");
        let validation = validate_storage_plan_json(&json, 1 + STALE_PLAN_MS + 1);
        assert!(validation.valid, "{:?}", validation.errors);
        assert!(
            validation
                .warnings
                .iter()
                .any(|warning| warning.contains("older than seven days"))
        );
    }

    #[test]
    fn revalidation_distinguishes_missing_changed_and_current() {
        let candidate = candidate("target", 5_000, ArtifactKind::RustTarget);
        let missing = classify_revalidation(
            &candidate,
            &CandidateObservation {
                exists: false,
                accessible: false,
                identity: None,
                logical_bytes: 0,
                allocated_bytes: None,
                complete: false,
            },
            10,
        );
        assert_eq!(missing.status, RevalidationStatus::Missing);

        let changed = classify_revalidation(
            &candidate,
            &CandidateObservation {
                exists: true,
                accessible: true,
                identity: Some(FileIdentity::from_u64(1, 99)),
                logical_bytes: 5_000,
                allocated_bytes: Some(5_000),
                complete: true,
            },
            10,
        );
        assert_eq!(changed.status, RevalidationStatus::Changed);

        let current = classify_revalidation(
            &candidate,
            &CandidateObservation {
                exists: true,
                accessible: true,
                identity: Some(FileIdentity::from_u64(1, 42)),
                logical_bytes: 5_000,
                allocated_bytes: Some(5_000),
                complete: true,
            },
            10,
        );
        assert_eq!(current.status, RevalidationStatus::Current);
        assert!(current.identity_matched);
        assert!(current.note.contains("not authorization"));
    }
}
