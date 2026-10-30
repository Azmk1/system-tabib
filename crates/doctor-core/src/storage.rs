//! Contracts and deterministic classification for on-demand storage scans.
//!
//! Values describe observed metadata, not what would actually be freed by a
//! deletion. Filesystem traversal and platform APIs belong in doctor-platform.

use serde::{Deserialize, Serialize};

use crate::diagnosis::Confidence;

pub const MAX_FOLDERS: usize = 512;
pub const MAX_FILES: usize = 200;
pub const MAX_CANDIDATES: usize = 100;
pub const MAX_ISSUES: usize = 20;

/// Work bounds chosen so a normal multi-million-entry volume can finish without
/// letting a pathological tree grow memory or runtime without limit.
pub const DEFAULT_MAX_ENTRIES: u64 = 8_000_000;
pub const DEFAULT_MAX_DURATION_MS: u64 = 900_000;
pub const DEFAULT_MAX_LINK_ENTRIES: usize = 4_000_000;
pub const DEFAULT_MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    #[default]
    Idle,
    Running,
    Complete,
    Cancelled,
    Failed,
}

/// Why the walk ended. `Completed` does not imply a complete inventory: the
/// scan can still be partial because folders were unreadable or disappeared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanTermination {
    #[default]
    Completed,
    Cancelled,
    EntryLimit,
    DurationLimit,
    DepthLimit,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub state: ScanState,
    pub root: String,
    pub files_examined: u64,
    pub directories_examined: u64,
    pub logical_bytes: u64,
    pub elapsed_ms: u64,
    pub message: Option<String>,
}

impl Default for ScanProgress {
    fn default() -> Self {
        Self {
            state: ScanState::Idle,
            root: String::new(),
            files_examined: 0,
            directories_examined: 0,
            logical_bytes: 0,
            elapsed_ms: 0,
            message: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStatus {
    pub progress: ScanProgress,
    pub result: Option<ScanResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateRisk {
    LikelyRegenerable,
    PotentiallyUnnecessary,
    NeedsReview,
    ProtectedOrSensitive,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegenerationEffort {
    Trivial,
    Moderate,
    Expensive,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    NodeModules,
    RustTarget,
    PythonEnvironment,
    BuildOutput,
    GeneratedCache,
    AppCache,
    Archive,
    Installer,
    DockerData,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Classification {
    pub risk: CandidateRisk,
    pub confidence: Confidence,
    pub reason: String,
    pub limitations: String,
    pub impact: String,
    pub regeneration: String,
    pub regeneration_effort: RegenerationEffort,
    pub requires_manual_review: bool,
}

/// A point-in-time filesystem identity. File IDs are hexadecimal, without a
/// prefix; directory IDs use the full 128-bit value, file candidates use the
/// 64-bit ID available from directory enumeration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileIdentity {
    pub volume_serial: u32,
    pub file_id: String,
}

impl FileIdentity {
    pub fn from_bytes(volume_serial: u32, bytes: &[u8]) -> Self {
        let mut file_id = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            use std::fmt::Write as _;
            let _ = write!(file_id, "{byte:02x}");
        }
        Self {
            volume_serial,
            file_id,
        }
    }

    pub fn from_u64(volume_serial: u32, value: u64) -> Self {
        Self {
            volume_serial,
            file_id: format!("{value:016x}"),
        }
    }
}

/// Names alone are weak signals. Project markers or environment metadata are
/// required before calling a directory likely regenerable.
pub fn classify_artifact(kind: ArtifactKind, corroborated: bool, old: bool) -> Classification {
    let (risk, confidence, reason, impact, regeneration, effort) = match (kind, corroborated, old) {
        (ArtifactKind::NodeModules, true, _) => (
            CandidateRisk::LikelyRegenerable,
            Confidence::Medium,
            "Dependency directory alongside a project manifest",
            "An active project may need these dependencies, local changes may be lost, and reinstalling may need network access",
            "Often reinstallable from the project manifest; exact versions and availability are not guaranteed",
            RegenerationEffort::Moderate,
        ),
        (ArtifactKind::RustTarget, true, _) => (
            CandidateRisk::LikelyRegenerable,
            Confidence::Medium,
            "Build directory alongside a Rust manifest",
            "Rebuilding can take substantial time and artifacts may include locally generated data",
            "Often rebuilt with the project toolchain",
            RegenerationEffort::Expensive,
        ),
        (ArtifactKind::PythonEnvironment, true, _) => (
            CandidateRisk::NeedsReview,
            Confidence::Medium,
            "Virtual environment configuration was observed",
            "Packages or local modifications may not be reproducible",
            "Recreation depends on available dependencies and configuration",
            RegenerationEffort::Moderate,
        ),
        (ArtifactKind::BuildOutput, true, _) => (
            CandidateRisk::NeedsReview,
            Confidence::Medium,
            "Build output name alongside a project manifest",
            "The directory may include the only copy of a release or generated data",
            "Often rebuildable, but not verified",
            RegenerationEffort::Moderate,
        ),
        (ArtifactKind::GeneratedCache, true, _) => (
            CandidateRisk::NeedsReview,
            Confidence::Medium,
            "A known cache name and associated project marker were observed",
            "Cached or locally generated data may be needed by the application",
            "May be regenerated, but this was not verified",
            RegenerationEffort::Moderate,
        ),
        (ArtifactKind::AppCache, true, _) => (
            CandidateRisk::NeedsReview,
            Confidence::Medium,
            "A known cache directory inside application data was observed",
            "Application settings, logs or offline data may share this location; the application may not recreate everything",
            "Often recreated by the application, but this was not verified",
            RegenerationEffort::Trivial,
        ),
        (ArtifactKind::Archive, _, true) => (
            CandidateRisk::NeedsReview,
            Confidence::Medium,
            "An older archive was identified by extension and modification time",
            "This may be the only backup or copy of personal files",
            "Regeneration is not known",
            RegenerationEffort::Unknown,
        ),
        (ArtifactKind::Installer, _, true) => (
            CandidateRisk::PotentiallyUnnecessary,
            Confidence::Low,
            "An older installer was identified by extension and modification time",
            "The installer may be needed to reinstall software or preserve a specific version",
            "Availability from the original source is not verified",
            RegenerationEffort::Unknown,
        ),
        (ArtifactKind::DockerData, _, _) => (
            CandidateRisk::ProtectedOrSensitive,
            Confidence::High,
            "Docker data can contain application volumes and databases",
            "Application data may be irreplaceable; internal Docker storage must not be modified directly",
            "Regeneration is not assumed",
            RegenerationEffort::Unknown,
        ),
        _ => (
            CandidateRisk::Unknown,
            Confidence::Low,
            "A name or extension resembles a development artifact without sufficient supporting evidence",
            "The item may contain personal or application data",
            "Regeneration is not established",
            RegenerationEffort::Unknown,
        ),
    };
    let requires_manual_review = matches!(
        risk,
        CandidateRisk::NeedsReview | CandidateRisk::ProtectedOrSensitive | CandidateRisk::Unknown
    ) || confidence == Confidence::Low;
    Classification {
        risk,
        confidence,
        reason: reason.into(),
        limitations: "Metadata is a point-in-time observation. Age does not prove disuse; links, compression and incomplete coverage limit size estimates.".into(),
        impact: impact.into(),
        regeneration: regeneration.into(),
        regeneration_effort: effort,
        requires_manual_review,
    }
}

/// Coarse buckets for the category overview. Unknown extensions are grouped so
/// the category list stays bounded regardless of how many file types exist.
pub fn category_for_extension(extension: &str) -> &'static str {
    match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" | "raw" | "tif" | "tiff"
        | "svg" => "images",
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "m4v" => "video",
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" => "audio",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "rtf" | "odt"
        | "csv" => "documents",
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "iso" => "archives",
        "exe" | "msi" | "msix" | "appx" => "installers",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "java" | "c" | "cpp" | "h" | "cs" | "go"
        | "rb" | "php" | "html" | "css" | "json" | "toml" | "yaml" | "yml" => "code",
        "dll" | "sys" | "mui" | "drv" | "ocx" => "system",
        "" => "no extension",
        _ => "other",
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanLimitsReport {
    pub max_entries: u64,
    pub max_duration_ms: u64,
    pub max_link_entries: usize,
    pub max_depth: usize,
}

impl ScanLimitsReport {
    pub fn default_limits() -> Self {
        Self {
            max_entries: DEFAULT_MAX_ENTRIES,
            max_duration_ms: DEFAULT_MAX_DURATION_MS,
            max_link_entries: DEFAULT_MAX_LINK_ENTRIES,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeCapacity {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub total_free_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSize {
    /// Relative to the scan root, so the report does not repeat the full path.
    pub path: String,
    pub parent: Option<String>,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub incomplete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSize {
    pub path: String,
    pub logical_bytes: u64,
    pub allocated_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCandidate {
    pub path: String,
    pub kind: String,
    pub logical_bytes: u64,
    pub allocated_bytes: Option<u64>,
    pub files: u64,
    pub modified_at_unix_ms: Option<i64>,
    pub identity: Option<FileIdentity>,
    pub incomplete: bool,
    pub linked_files: u64,
    pub link_tracking_limited: bool,
    pub classification: Classification,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategorySize {
    pub category: String,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub root: String,
    pub state: ScanState,
    pub termination: ScanTermination,
    pub complete: bool,
    pub started_at_unix_ms: u64,
    pub finished_at_unix_ms: u64,
    pub duration_ms: u64,
    pub limits: ScanLimitsReport,
    pub root_identity: Option<FileIdentity>,
    pub volume: Option<VolumeCapacity>,
    pub files_examined: u64,
    pub directories_examined: u64,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub unknown_allocation_files: u64,
    pub duplicate_links: u64,
    pub skipped_reparse: u64,
    pub skipped_cloud: u64,
    pub inaccessible: u64,
    pub disappeared: u64,
    pub truncated: bool,
    pub link_tracking_limited: bool,
    pub issues: Vec<String>,
    pub folders: Vec<FolderSize>,
    pub files: Vec<FileSize>,
    pub categories: Vec<CategorySize>,
    pub candidates: Vec<StorageCandidate>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corroboration_is_required_for_regenerable_classification() {
        assert_eq!(
            classify_artifact(ArtifactKind::NodeModules, false, true).risk,
            CandidateRisk::Unknown
        );
        assert_eq!(
            classify_artifact(ArtifactKind::NodeModules, true, false).risk,
            CandidateRisk::LikelyRegenerable
        );
        assert_eq!(
            classify_artifact(ArtifactKind::RustTarget, true, false).risk,
            CandidateRisk::LikelyRegenerable
        );
    }

    #[test]
    fn old_archive_and_docker_data_are_never_safe_deletion_claims() {
        let archive = classify_artifact(ArtifactKind::Archive, false, true);
        assert_eq!(archive.risk, CandidateRisk::NeedsReview);
        assert!(archive.impact.contains("backup"));
        assert!(archive.requires_manual_review);
        let docker = classify_artifact(ArtifactKind::DockerData, false, false);
        assert_eq!(docker.risk, CandidateRisk::ProtectedOrSensitive);
        assert!(docker.impact.contains("irreplaceable"));
        assert_eq!(docker.regeneration_effort, RegenerationEffort::Unknown);
    }

    #[test]
    fn age_and_names_alone_do_not_establish_regeneration() {
        for kind in [
            ArtifactKind::PythonEnvironment,
            ArtifactKind::BuildOutput,
            ArtifactKind::GeneratedCache,
            ArtifactKind::AppCache,
        ] {
            assert_eq!(
                classify_artifact(kind, false, true).risk,
                CandidateRisk::Unknown
            );
        }
        assert_eq!(
            classify_artifact(ArtifactKind::Archive, false, false).risk,
            CandidateRisk::Unknown
        );
    }

    #[test]
    fn categories_are_bounded_and_case_insensitive() {
        assert_eq!(category_for_extension("JPG"), "images");
        assert_eq!(category_for_extension("rs"), "code");
        assert_eq!(category_for_extension(""), "no extension");
        assert_eq!(category_for_extension("weirdfile"), "other");
    }

    #[test]
    fn limits_have_positive_defaults() {
        let limits = ScanLimitsReport::default_limits();
        assert_eq!(limits.max_entries, DEFAULT_MAX_ENTRIES);
        assert!(limits.max_duration_ms > 0);
        assert!(limits.max_link_entries > 0);
        assert!(limits.max_depth > 0);
    }

    #[test]
    fn identities_are_lowercase_hex() {
        let id = FileIdentity::from_u64(7, 0x00ab_cdef);
        assert_eq!(id.volume_serial, 7);
        assert_eq!(id.file_id, "0000000000abcdef");
        let wide = FileIdentity::from_bytes(7, &[0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(wide.file_id, "deadbeef");
    }
}
