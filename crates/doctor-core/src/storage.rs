//! Contracts and deterministic classification for on-demand storage scans.
//!
//! Values describe observed metadata, not what would actually be freed by a
//! deletion. Filesystem traversal and platform APIs belong in doctor-platform.

use serde::{Deserialize, Serialize};

pub const MAX_FOLDERS: usize = 512;
pub const MAX_FILES: usize = 200;
pub const MAX_CANDIDATES: usize = 100;
pub const MAX_ISSUES: usize = 20;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    NodeModules,
    RustTarget,
    PythonEnvironment,
    BuildOutput,
    GeneratedCache,
    Archive,
    Installer,
    DockerData,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Classification {
    pub risk: CandidateRisk,
    pub confidence: String,
    pub reason: String,
    pub limitations: String,
    pub impact: String,
    pub regeneration: String,
}

/// Names alone are weak signals. Project markers or environment metadata are
/// required before calling a directory likely regenerable.
pub fn classify_artifact(kind: ArtifactKind, corroborated: bool, old: bool) -> Classification {
    let (risk, confidence, reason, impact, regeneration) = match (kind, corroborated, old) {
        (ArtifactKind::NodeModules, true, _) => (
            CandidateRisk::LikelyRegenerable,
            "medium",
            "Dependency directory alongside a project manifest",
            "An active project may need these dependencies, local changes may be lost, and reinstalling may need network access",
            "Often reinstallable from the project manifest; exact versions and availability are not guaranteed",
        ),
        (ArtifactKind::RustTarget, true, _) => (
            CandidateRisk::LikelyRegenerable,
            "medium",
            "Build directory alongside a Rust manifest",
            "Rebuilding can take substantial time and artifacts may include locally generated data",
            "Often rebuilt with the project toolchain",
        ),
        (ArtifactKind::PythonEnvironment, true, _) => (
            CandidateRisk::NeedsReview,
            "medium",
            "Virtual environment configuration was observed",
            "Packages or local modifications may not be reproducible",
            "Recreation depends on available dependencies and configuration",
        ),
        (ArtifactKind::BuildOutput, true, _) => (
            CandidateRisk::NeedsReview,
            "medium",
            "Build output name alongside a project manifest",
            "The directory may include the only copy of a release or generated data",
            "Often rebuildable, but not verified",
        ),
        (ArtifactKind::GeneratedCache, true, _) => (
            CandidateRisk::NeedsReview,
            "medium",
            "A known cache name and associated project marker were observed",
            "Cached or locally generated data may be needed by the application",
            "May be regenerated, but this was not verified",
        ),
        (ArtifactKind::Archive, _, true) => (
            CandidateRisk::NeedsReview,
            "medium",
            "An older archive was identified by extension and modification time",
            "This may be the only backup or copy of personal files",
            "Regeneration is not known",
        ),
        (ArtifactKind::Installer, _, true) => (
            CandidateRisk::PotentiallyUnnecessary,
            "low",
            "An older installer was identified by extension and modification time",
            "The installer may be needed to reinstall software or preserve a specific version",
            "Availability from the original source is not verified",
        ),
        (ArtifactKind::DockerData, _, _) => (
            CandidateRisk::ProtectedOrSensitive,
            "high",
            "Docker data can contain application volumes and databases",
            "Application data may be irreplaceable; internal Docker storage must not be modified directly",
            "Regeneration is not assumed",
        ),
        _ => (
            CandidateRisk::Unknown,
            "low",
            "A name or extension resembles a development artifact without sufficient supporting evidence",
            "The item may contain personal or application data",
            "Regeneration is not established",
        ),
    };
    Classification {
        risk,
        confidence: confidence.into(),
        reason: reason.into(),
        limitations: "Metadata is a point-in-time observation. Age does not prove disuse; links, compression and incomplete coverage limit size estimates.".into(),
        impact: impact.into(),
        regeneration: regeneration.into(),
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeCapacity {
    pub total_bytes: u64,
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
    pub complete: bool,
    pub duration_ms: u64,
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
        let docker = classify_artifact(ArtifactKind::DockerData, false, false);
        assert_eq!(docker.risk, CandidateRisk::ProtectedOrSensitive);
        assert!(docker.impact.contains("irreplaceable"));
    }

    #[test]
    fn age_and_names_alone_do_not_establish_regeneration() {
        for kind in [
            ArtifactKind::PythonEnvironment,
            ArtifactKind::BuildOutput,
            ArtifactKind::GeneratedCache,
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
}
