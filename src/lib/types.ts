/**
 * Mirror of the `doctor-core` wire contract (serde, camelCase fields,
 * snake_case enums). Keep in sync with `crates/doctor-core/src/diagnosis.rs`,
 * `metrics.rs` and `service.rs` — the integration test
 * `report_serializes_to_the_documented_wire_contract` guards the Rust side.
 */

export type Severity = 'info' | 'warning' | 'critical';
export type Confidence = 'low' | 'medium' | 'high';
export type HealthStatus = 'warming_up' | 'healthy' | 'attention' | 'degraded';

export interface CpuMetrics {
  totalUsagePct: number;
  perCoreUsagePct: number[];
  coreCount: number;
  brand: string;
}

export interface MemoryMetrics {
  totalBytes: number;
  usedBytes: number;
  availableBytes: number;
  usedPct: number;
  swapTotalBytes: number;
  swapUsedBytes: number;
}

export interface DiskMetrics {
  label: string;
  mountPoint: string;
  fileSystem: string;
  kind: string;
  removable: boolean;
  totalBytes: number;
  freeBytes: number;
  usedBytes: number;
}

export interface MetricSample {
  seq: number;
  capturedAtMs: number;
  intervalMs: number;
  gapBeforeMs: number;
  cpu: CpuMetrics;
  memory: MemoryMetrics;
  disks: DiskMetrics[];
}

export interface HistoryPoint {
  seq: number;
  capturedAtMs: number;
  cpuPct: number;
  memoryPct: number;
  maxDiskPct: number;
}

export interface Evidence {
  metric: string;
  observed: number;
  unit: string;
  threshold: number;
  comparator: string;
  windowMs: number | null;
  source: string;
  note: string | null;
}

export interface Finding {
  ruleId: string;
  severity: Severity;
  confidence: Confidence;
  title: string;
  summary: string;
  evidence: Evidence[];
  limitations: string[];
  recommendation: string;
  directMeasurement: boolean;
}

export interface DiagnosticReport {
  generatedAtMs: number;
  samplesAnalyzed: number;
  evidenceSpanMs: number;
  rulesEvaluated: number;
  healthScore: number;
  status: HealthStatus;
  findings: Finding[];
}

export interface SamplerStats {
  samplesCollected: number;
  lastSampleMicros: number;
  avgSampleMicros: number;
  peakSampleMicros: number;
  historyLen: number;
  historyCapacity: number;
  intervalMs: number;
}

export interface PlatformInfo {
  osName: string;
  osVersion: string;
  kernelVersion: string;
  hostName: string;
  cpuBrand: string;
  coreCount: number;
  totalMemoryBytes: number;
}

export interface EngineInfo {
  name: string;
  version: string;
  dataSource: string;
}

export interface MonitorConfig {
  intervalMs: number;
  historyCapacity: number;
}

export type StoreState = 'running' | 'paused' | 'unavailable';

export interface StoreStatus {
  state: StoreState;
  message: string | null;
  path: string;
  rows: number;
  oldestMs: number | null;
  dbBytes: number;
  mainDbBytes: number;
  walBytes: number;
  pending: number;
  peakPending: number;
  queueCapacity: number;
  dropped: number;
  clockRejected: number;
  lastFlushMs: number | null;
  flushCount: number;
  lastFlushMicros: number;
  avgFlushMicros: number;
  peakFlushMicros: number;
  retentionMs: number;
}

export type ProcessStatus = 'running' | 'access_denied' | 'exited' | 'unknown';
export type ProcessAccess = 'complete' | 'partial' | 'denied';

export interface ProcessHistoryPoint {
  capturedAtMs: number;
  cpuOneCorePct: number | null;
  cpuTotalPct: number | null;
  workingSetBytes: number | null;
  privateCommittedBytes: number | null;
}

export interface ProcessEntry {
  pid: number;
  startedAtMs: number;
  name: string;
  parentPid: number | null;
  status: ProcessStatus;
  access: ProcessAccess;
  accessNote: string | null;
  cpuOneCorePct: number | null;
  cpuTotalPct: number | null;
  workingSetBytes: number | null;
  privateCommittedBytes: number | null;
  source: string;
  history: ProcessHistoryPoint[];
}

export interface SystemMemoryBreakdown {
  totalPhysicalBytes: number;
  availablePhysicalBytes: number;
  committedBytes: number;
  commitLimitBytes: number;
  systemCacheBytes: number | null;
  kernelPagedBytes: number | null;
  kernelNonpagedBytes: number | null;
  processWorkingSetSumBytes: number;
  processPrivateCommittedSumBytes: number;
  observedProcesses: number;
  compressedBytes: number | null;
  source: string;
  notes: string[];
}

export interface ProcessReport {
  generatedAtMs: number;
  samplesAnalyzed: number;
  evidenceSpanMs: number;
  rulesEvaluated: number;
  status: HealthStatus;
  inaccessibleProcesses: number;
  findings: Finding[];
}

export interface ProcessSamplerStats {
  collections: number;
  lastCollectionMicros: number;
  avgCollectionMicros: number;
  peakCollectionMicros: number;
  trackedProcesses: number;
  historyCapacity: number;
}

export interface ProcessDashboard {
  sampledAtMs: number;
  intervalMs: number;
  gapBeforeMs: number;
  processes: ProcessEntry[];
  processCount: number;
  observedCount: number;
  deniedCount: number;
  memory: SystemMemoryBreakdown | null;
  report: ProcessReport;
  stats: ProcessSamplerStats;
  error: string | null;
}

export type NotificationPermission = 'granted' | 'denied' | 'unavailable';

export type NotificationReason =
  | 'notifications_disabled'
  | 'not_critical'
  | 'insufficient_evidence'
  | 'stale_finding'
  | 'cooldown_active'
  | 'global_rate_limit'
  | 'snoozed'
  | 'duplicate_active'
  | 'permission_unavailable'
  | 'delivery_failed'
  | 'persistence_uncertain'
  | 'submitted_to_windows';

export interface NotificationDecision {
  decidedAtMs: number;
  ruleId: string;
  key: string;
  title: string;
  severity: Severity;
  reason: NotificationReason;
  detail: string | null;
}

export interface NotificationDashboard {
  enabled: boolean;
  snoozedUntilMs: number | null;
  permission: NotificationPermission;
  cooldownMs: number;
  globalLimit: number;
  globalWindowMs: number;
  decisions: NotificationDecision[];
  evaluations: number;
  lastEvaluationMicros: number;
  peakEvaluationMicros: number;
  submitted: number;
  failed: number;
  queueCapacity: number;
  droppedReports: number;
  detail: string | null;
}

export interface DashboardState {
  config: MonitorConfig;
  platform: PlatformInfo;
  latest: MetricSample | null;
  history: HistoryPoint[];
  report: DiagnosticReport;
  stats: SamplerStats;
  uptimeMs: number;
  engine: EngineInfo;
  store: StoreStatus;
  processes: ProcessDashboard;
  notifications: NotificationDashboard;
  investigation: InvestigationDashboard;
}

export type ScanState = 'idle' | 'running' | 'complete' | 'cancelled' | 'failed';
export type ScanTermination =
  | 'completed'
  | 'cancelled'
  | 'entry_limit'
  | 'duration_limit'
  | 'depth_limit'
  | 'failed';

export interface ScanProgress {
  state: ScanState;
  root: string;
  filesExamined: number;
  directoriesExamined: number;
  logicalBytes: number;
  elapsedMs: number;
  message: string | null;
}

export type CandidateRisk =
  | 'likely_regenerable'
  | 'potentially_unnecessary'
  | 'needs_review'
  | 'protected_or_sensitive'
  | 'unknown';

export type RegenerationEffort = 'trivial' | 'moderate' | 'expensive' | 'unknown';
export type StorageConfidence = 'low' | 'medium' | 'high';

export interface FileIdentity {
  volumeSerial: number;
  fileId: string;
}

export interface StorageClassification {
  risk: CandidateRisk;
  confidence: StorageConfidence;
  reason: string;
  limitations: string;
  impact: string;
  regeneration: string;
  regenerationEffort: RegenerationEffort;
  requiresManualReview: boolean;
}

export interface StorageCandidate {
  path: string;
  kind: string;
  logicalBytes: number;
  allocatedBytes: number | null;
  files: number;
  modifiedAtUnixMs: number | null;
  identity: FileIdentity | null;
  incomplete: boolean;
  linkedFiles: number;
  linkTrackingLimited: boolean;
  classification: StorageClassification;
}

export interface FolderSize {
  path: string;
  parent: string | null;
  logicalBytes: number;
  allocatedBytes: number;
  incomplete: boolean;
}

export interface FileSize {
  path: string;
  logicalBytes: number;
  allocatedBytes: number | null;
}

export interface CategorySize {
  category: string;
  logicalBytes: number;
  allocatedBytes: number;
  files: number;
}

export interface VolumeCapacity {
  totalBytes: number;
  usedBytes: number;
  availableBytes: number;
  totalFreeBytes: number;
}

export interface ScanLimitsReport {
  maxEntries: number;
  maxDurationMs: number;
  maxLinkEntries: number;
  maxDepth: number;
}

export interface StorageScanResult {
  root: string;
  state: ScanState;
  termination: ScanTermination;
  complete: boolean;
  startedAtUnixMs: number;
  finishedAtUnixMs: number;
  durationMs: number;
  limits: ScanLimitsReport;
  rootIdentity: FileIdentity | null;
  volume: VolumeCapacity | null;
  filesExamined: number;
  directoriesExamined: number;
  logicalBytes: number;
  allocatedBytes: number;
  unknownAllocationFiles: number;
  duplicateLinks: number;
  skippedReparse: number;
  skippedCloud: number;
  inaccessible: number;
  disappeared: number;
  truncated: boolean;
  linkTrackingLimited: boolean;
  issues: string[];
  folders: FolderSize[];
  files: FileSize[];
  categories: CategorySize[];
  candidates: StorageCandidate[];
}

export interface StorageStatus {
  progress: ScanProgress;
  result: StorageScanResult | null;
}

export type RevalidationStatus =
  | 'current'
  | 'changed'
  | 'missing'
  | 'inaccessible'
  | 'partial'
  | 'not_checked';

export interface RevalidationRecord {
  path: string;
  checkedAtUnixMs: number;
  status: RevalidationStatus;
  identityMatched: boolean;
  observedLogicalBytes: number;
  observedAllocatedBytes: number | null;
  note: string;
}

export interface PlanExclusion {
  path: string;
  reason: string;
}

export interface StoragePlanRequest {
  selectedPaths: string[];
  excluded: PlanExclusion[];
  revalidations: RevalidationRecord[];
}

export interface PlanObserved {
  logicalBytes: number;
  allocatedBytes: number | null;
  files: number;
  incomplete: boolean;
  linkedFiles: number;
  linkTrackingLimited: boolean;
  modifiedAtUnixMs: number | null;
}

export interface ReclaimEstimate {
  lowBytes: number;
  highBytes: number;
  basis: string;
  uncertainty: string[];
}

export interface PlanCandidate {
  path: string;
  kind: string;
  risk: CandidateRisk;
  confidence: StorageConfidence;
  evidence: string;
  impact: string;
  regeneration: string;
  regenerationEffort: RegenerationEffort;
  limitations: string;
  requiresManualReview: boolean;
  identity: FileIdentity | null;
  observed: PlanObserved;
  reclaim: ReclaimEstimate;
  revalidation: RevalidationRecord | null;
}

export interface PlanScan {
  root: string;
  complete: boolean;
  termination: ScanTermination;
  volume: VolumeCapacity | null;
  filesExamined: number;
  directoriesExamined: number;
  logicalBytes: number;
  allocatedBytes: number;
  inaccessible: number;
  duplicateLinks: number;
  issues: string[];
}

export interface PlanReclaim {
  lowBytes: number;
  upperBytes: number;
  confirmedBytes: number;
  basis: string;
}

export interface StoragePlan {
  schemaVersion: number;
  tool: string;
  readOnly: boolean;
  generatedAtUnixMs: number;
  appVersion: string;
  scan: PlanScan;
  candidates: PlanCandidate[];
  excluded: PlanExclusion[];
  reclaim: PlanReclaim;
  warnings: string[];
  limitations: string[];
}

export interface PlanValidation {
  valid: boolean;
  errors: string[];
  warnings: string[];
  schemaVersion: number;
  candidateCount: number;
  scanRoot: string;
  scanComplete: boolean;
  reclaim: PlanReclaim | null;
}

export interface ExportedPlan {
  path: string;
  bytes: number;
  generatedAtUnixMs: number;
}

export type CleanupTargetKind = 'rust_target' | 'node_modules';

export type CleanupBlockReason =
  | 'ready'
  | 'not_allowlisted'
  | 'name_mismatch'
  | 'protected_path'
  | 'outside_scan_root'
  | 'network_volume'
  | 'reparse_point'
  | 'parent_reparse_point'
  | 'missing_marker'
  | 'insufficient_evidence'
  | 'incomplete_evidence'
  | 'missing_identity'
  | 'identity_changed'
  | 'missing'
  | 'inaccessible'
  | 'not_directory'
  | 'locked'
  | 'changed_since_preview'
  | 'recovery_unavailable'
  | 'not_checked'
  | 'duplicate_selection'
  | 'nested_selection'
  | 'too_many_targets'
  | 'scan_mismatch';

export interface CleanupRecoveryInfo {
  method: string;
  location: string;
  automaticPurge: boolean;
  note: string;
}

export interface CleanupPreviewTarget {
  path: string;
  kind: CleanupTargetKind;
  identity: FileIdentity;
  logicalBytes: number;
  allocatedBytes: number;
  observedLogicalBytes: number;
  observedAllocatedBytes: number | null;
  sizeCheckComplete: boolean;
  confidence: StorageConfidence;
  risk: CandidateRisk;
  evidence: string;
  impact: string;
  regeneration: string;
  limitations: string;
  hardLinkedFiles: number;
}

export interface CleanupBlockedTarget {
  path: string;
  kind: CleanupTargetKind | null;
  reason: CleanupBlockReason;
  note: string;
}

export interface CleanupPreview {
  schemaVersion: number;
  previewId: string;
  createdAtUnixMs: number;
  expiresAtUnixMs: number;
  scanRoot: string;
  scanFinishedAtUnixMs: number;
  scanComplete: boolean;
  targets: CleanupPreviewTarget[];
  blocked: CleanupBlockedTarget[];
  estimatedReclaimBytes: number;
  warnings: string[];
  limitations: string[];
  recovery: CleanupRecoveryInfo;
}

export type CleanupOperationState =
  | 'running'
  | 'restoring'
  | 'completed'
  | 'partial'
  | 'failed'
  | 'cancelled'
  | 'interrupted'
  | 'recovered';

export type CleanupTargetOutcome =
  | 'pending'
  | 'moving'
  | 'moved'
  | 'failed'
  | 'verification_failed'
  | 'not_attempted'
  | 'restoring'
  | 'restored'
  | 'restore_interrupted';

export interface CleanupTargetRecord {
  path: string;
  kind: CleanupTargetKind;
  identity: FileIdentity;
  allocatedBytes: number;
  logicalBytes: number | null;
  risk: CandidateRisk | null;
  confidence: StorageConfidence | null;
  evidence: string | null;
  impact: string | null;
  regeneration: string | null;
  limitations: string | null;
  capturedDirWriteUnixMs: number | null;
  quarantinePath: string | null;
  outcome: CleanupTargetOutcome;
  note: string;
  movedAtUnixMs: number | null;
  restoredAtUnixMs: number | null;
}

export interface CleanupOperation {
  id: string;
  createdAtUnixMs: number;
  confirmedAtUnixMs: number | null;
  finishedAtUnixMs: number | null;
  state: CleanupOperationState;
  scanRoot: string;
  recoveryRoot: string;
  targets: CleanupTargetRecord[];
  requestedAllocatedBytes: number;
  beforeAvailableBytes: number | null;
  afterAvailableBytes: number | null;
  note: string | null;
}

export interface CleanupProgress {
  operationId: string;
  state: CleanupOperationState;
  startedAtUnixMs: number;
  currentPath: string | null;
  completedTargets: number;
  totalTargets: number;
  cancelRequested: boolean;
}

export interface CleanupDashboard {
  available: boolean;
  detail: string | null;
  active: CleanupProgress | null;
  operations: CleanupOperation[];
  recoveryRoot: string;
}

export type QuarantineStatus =
  | 'captured'
  | 'restored'
  | 'missing'
  | 'inconsistent'
  | 'uncertain';

export interface QuarantineItem {
  operationId: string;
  operationState: CleanupOperationState;
  operationCreatedAtUnixMs: number;
  operationFinishedAtUnixMs: number | null;
  path: string;
  kind: CleanupTargetKind;
  identity: FileIdentity;
  logicalBytes: number | null;
  allocatedBytes: number;
  quarantinePath: string | null;
  outcome: CleanupTargetOutcome;
  note: string;
  capturedAtUnixMs: number | null;
  restoredAtUnixMs: number | null;
  risk: CandidateRisk | null;
  confidence: StorageConfidence | null;
  evidence: string | null;
  impact: string | null;
  regeneration: string | null;
  limitations: string | null;
  status: QuarantineStatus;
  detail: string;
  canRestore: boolean;
  lastVerifiedAtUnixMs: number;
  purge: QuarantinePurgeState | null;
}

export interface QuarantineInventory {
  generatedAtUnixMs: number;
  items: QuarantineItem[];
  capturedCount: number;
  restoredCount: number;
  missingCount: number;
  inconsistentCount: number;
  uncertainCount: number;
  capturedAllocatedBytes: number;
  capturedLogicalBytes: number;
  unknownEntryCount: number;
  limitations: string[];
  detail: string | null;
}

export type PurgeBlockReason =
  | 'permanently_disabled'
  | 'consent_required'
  | 'preview_expired'
  | 'preview_mismatch'
  | 'preview_already_used'
  | 'authorization_invalid'
  | 'inventory_changed'
  | 'no_items'
  | 'too_many_items'
  | 'not_captured'
  | 'already_purged'
  | 'missing'
  | 'inaccessible'
  | 'identity_mismatch'
  | 'reparse_point'
  | 'outside_recovery_root'
  | 'original_path_exists'
  | 'duplicate_location'
  | 'uncertain_quarantine_state'
  | 'journal_unavailable'
  | 'operation_in_progress'
  | 'purge_in_progress'
  | 'subtree_incomplete'
  | 'hard_link_ambiguous'
  | 'read_only_content';

export interface PurgePreviewItem {
  operationId: string;
  path: string;
  kind: CleanupTargetKind;
  quarantinePath: string;
  identity: FileIdentity;
  allocatedBytes: number;
  logicalBytes: number | null;
  risk: CandidateRisk | null;
  confidence: StorageConfidence | null;
  evidence: string | null;
  impact: string | null;
  warnings: string[];
  observedEntries: number;
  observedFiles: number;
  observedDirectories: number;
  hardLinkedFiles: number;
}

export interface PurgeBlockedItem {
  operationId: string;
  path: string;
  reason: PurgeBlockReason;
  note: string;
}

export interface PurgePreview {
  schemaVersion: number;
  previewId: string;
  authorizationToken: string;
  inventoryRevision: string;
  createdAtUnixMs: number;
  expiresAtUnixMs: number;
  irreversible: boolean;
  consentStatement: string;
  items: PurgePreviewItem[];
  blocked: PurgeBlockedItem[];
  estimatedAllocatedBytes: number;
  estimatedLogicalBytes: number;
  availableBytesAtPreview: number | null;
  warnings: string[];
  limitations: string[];
}

export type PurgeAttemptState =
  | 'pending'
  | 'running'
  | 'completed'
  | 'partial'
  | 'failed'
  | 'cancelled'
  | 'interrupted';

export type PurgeItemOutcome =
  | 'pending'
  | 'purging'
  | 'purged'
  | 'partially_purged'
  | 'failed'
  | 'uncertain'
  | 'not_attempted';

export interface PurgeAuditItem {
  operationId: string;
  path: string;
  quarantinePath: string;
  identity: FileIdentity;
  estimatedAllocatedBytes: number;
  estimatedLogicalBytes: number;
  outcome: PurgeItemOutcome;
  note: string;
  removedFiles: number;
  removedDirectories: number;
  removedLogicalBytes: number;
  verification: string | null;
}

export interface PurgeAuditRecord {
  schemaVersion: number;
  attemptId: string;
  previewId: string;
  authorizationFingerprint: string;
  inventoryRevision: string;
  consentStatement: string;
  consentedAtUnixMs: number;
  startedAtUnixMs: number;
  finishedAtUnixMs: number | null;
  state: PurgeAttemptState;
  items: PurgeAuditItem[];
  beforeAvailableBytes: number | null;
  afterAvailableBytes: number | null;
  observedReclaimedBytes: number | null;
  removedLogicalBytes: number;
  note: string | null;
}

export interface PurgeProgress {
  attemptId: string;
  state: PurgeAttemptState;
  startedAtUnixMs: number;
  currentOperationId: string | null;
  currentPath: string | null;
  completedItems: number;
  totalItems: number;
  entriesDeleted: number;
  cancelRequested: boolean;
}

export interface PurgeDashboard {
  available: boolean;
  detail: string | null;
  active: PurgeProgress | null;
  attempts: PurgeAuditRecord[];
  consentStatement: string;
  recoveryRoot: string;
}

export interface QuarantinePurgeState {
  attemptId: string;
  state: PurgeAttemptState;
  outcome: PurgeItemOutcome;
  recordedAtUnixMs: number;
  note: string;
  removedFiles: number;
  removedDirectories: number;
  removedLogicalBytes: number;
  verification: string | null;
}

export interface StartupItem {
  name: string;
  category: string;
  source: string;
  mechanism: string;
  command: string | null;
  enabled: boolean | null;
  runningPids: number[];
  runningKnown: boolean;
  confidence: string;
  evidence: string;
  limitation: string;
}

export type StartupSourceStatus = 'complete' | 'partial' | 'unavailable';

export interface StartupSource {
  name: string;
  status: StartupSourceStatus;
  items: number;
  detail: string;
}

export interface BackgroundProcess extends ProcessEntry {
  executable: string | null;
  sessionId: number | null;
}

export interface StartupReport {
  capturedAtMs: number;
  sampledAtMs: number;
  sampleAgeMs: number;
  items: StartupItem[];
  processes: BackgroundProcess[];
  findings: string[];
  limitations: string[];
  sources: StartupSource[];
  partial: boolean;
}

export type PressureLevel = 'low' | 'moderate' | 'high' | 'critical';
export type TrendDirection = 'rising' | 'falling' | 'flat';

export interface MemoryTrend {
  direction: TrendDirection;
  changePctPoints: number;
  fromPct: number;
  toPct: number;
  spanMs: number;
  samples: number;
}

export interface PrivateTrend {
  direction: TrendDirection;
  changeBytes: number;
  changePct: number;
  spanMs: number;
  samples: number;
}

export interface PerformanceMemory {
  totalPhysicalBytes: number;
  availablePhysicalBytes: number;
  usedPhysicalBytes: number;
  usedPct: number;
  committedBytes: number;
  commitLimitBytes: number;
  commitPct: number | null;
  systemCacheBytes: number | null;
  kernelPagedBytes: number | null;
  kernelNonpagedBytes: number | null;
  processWorkingSetSumBytes: number;
  processPrivateCommittedSumBytes: number;
  observedProcesses: number;
  inaccessibleProcesses: number;
  workingSetNotCoveredBytes: number | null;
  level: PressureLevel;
  trend: MemoryTrend | null;
  explanation: string;
  notes: string[];
}

export interface CpuImpact {
  totalPct: number | null;
  averagePct: number | null;
  peakPct: number | null;
  windowMs: number;
  samples: number;
  logicalCores: number;
  sustainedProcesses: number;
  repeatedHighProcesses: number;
  transientHighProcesses: number;
  explanation: string;
}

export interface ProcessContribution {
  pid: number;
  startedAtMs: number;
  name: string;
  privateCommittedBytes: number | null;
  workingSetBytes: number | null;
  cpuOneCorePct: number | null;
  cpuTotalPct: number | null;
  shareOfPrivateSumPct: number | null;
  shareOfWorkingSumPct: number | null;
  historySamples: number;
  privateTrend: PrivateTrend | null;
  startupItem: string | null;
}

export interface StartupSourceLine {
  name: string;
  status: StartupSourceStatus;
  items: number;
}

export interface StartupProcessMatch {
  pid: number;
  startedAtMs: number;
  name: string;
  privateCommittedBytes: number | null;
  workingSetBytes: number | null;
  cpuOneCorePct: number | null;
  cpuTotalPct: number | null;
  historySamples: number;
  confidence: Confidence;
  basis: string;
}

export interface StartupAssociation {
  name: string;
  source: string;
  mechanism: string;
  command: string | null;
  enabled: boolean | null;
  matches: StartupProcessMatch[];
}

export interface StartupImpact {
  ran: boolean;
  stale: boolean;
  partial: boolean;
  capturedAtMs: number;
  sampleAgeMs: number;
  itemCount: number;
  enabledCount: number;
  matchedItems: number;
  sources: StartupSourceLine[];
  associations: StartupAssociation[];
  limitations: string[];
}

export interface PerformanceReport {
  generatedAtMs: number;
  sampledAtMs: number;
  sampleAgeMs: number;
  logicalCores: number;
  memory: PerformanceMemory | null;
  cpu: CpuImpact;
  contributors: ProcessContribution[];
  startup: StartupImpact;
  findings: Finding[];
  rulesEvaluated: number;
  status: HealthStatus;
  limitations: string[];
}


export type SessionState =
  | 'recording_baseline'
  | 'recording_slowdown'
  | 'insufficient'
  | 'completed'
  | 'interrupted'
  | 'expired';

export interface SessionLimits {
  minBaselineMs: number;
  maxBaselineMs: number;
  minSlowdownMs: number;
  maxSlowdownMs: number;
  maxSamples: number;
  maxProcessesPerSample: number;
  maxSavedSessions: number;
  retentionMs: number;
}

export interface SessionWindow {
  startedAtMs: number;
  endedAtMs: number;
  durationMs: number;
  samples: number;
  processSamples: number;
  gaps: number;
  maxGapMs: number;
  contiguous: boolean;
  cpuAvgPct: number | null;
  cpuPeakPct: number | null;
  usedAvgPct: number | null;
  usedPeakPct: number | null;
  availableAvgBytes: number | null;
  availableMinBytes: number | null;
  commitAvgBytes: number | null;
  commitPeakBytes: number | null;
  commitAvgPct: number | null;
  privateAvgBytes: number | null;
  workingAvgBytes: number | null;
  processCountAvg: number;
  deniedAvg: number;
}

export interface SessionWindowRef {
  startedAtMs: number;
  endedAtMs: number;
  samples: number;
  processSamples: number;
  contiguous: boolean;
}

export interface ProcessIdentity {
  pid: number;
  startedAtMs: number;
  name: string;
}

export interface ProcessDelta {
  pid: number;
  startedAtMs: number;
  name: string;
  baselineCpuAvgOneCorePct: number | null;
  slowdownCpuAvgOneCorePct: number | null;
  cpuChangeOneCorePct: number | null;
  baselinePrivateCommittedBytes: number | null;
  slowdownPrivateCommittedBytes: number | null;
  privateChangeBytes: number | null;
  baselineWorkingSetBytes: number | null;
  slowdownWorkingSetBytes: number | null;
  workingChangeBytes: number | null;
  baselineObservations: number;
  slowdownObservations: number;
  appeared: boolean;
  disappeared: boolean;
  sustainedCpu: boolean;
  transientCpu: boolean;
  sustainedPrivateGrowth: boolean;
  sustainedWorkingGrowth: boolean;
}

export interface SessionComparison {
  availableChangeBytes: number | null;
  usedChangePctPoints: number | null;
  commitChangeBytes: number | null;
  commitChangePctPoints: number | null;
  cpuChangePctPoints: number | null;
  cpuChangeCorePoints: number | null;
  privateSumChangeBytes: number | null;
  workingSumChangeBytes: number | null;
  processDeltas: ProcessDelta[];
  appearedProcesses: number;
  disappearedProcesses: number;
  churnProcesses: number;
  sustainedCpuProcesses: number;
  transientCpuProcesses: number;
  unattributedCpu: boolean;
  evidenceSufficient: boolean;
}

export interface SessionMetric {
  metric: string;
  unit: string;
  baseline: number | null;
  slowdown: number | null;
  change: number | null;
  note: string;
}

export interface SessionFinding {
  ruleId: string;
  severity: Severity;
  confidence: Confidence;
  title: string;
  summary: string;
  baseline: SessionWindowRef;
  slowdown: SessionWindowRef;
  metrics: SessionMetric[];
  processes: ProcessIdentity[];
  limitations: string[];
  nextStep: string;
}

export interface InvestigationSession {
  schemaVersion: number;
  id: string;
  startedAtMs: number;
  markedAtMs: number | null;
  endedAtMs: number | null;
  updatedAtMs: number;
  state: SessionState;
  stateReason: string;
  baseline: SessionWindow;
  slowdown: SessionWindow;
  comparison: SessionComparison;
  findings: SessionFinding[];
  limitations: string[];
}

export interface SessionSummary {
  id: string;
  startedAtMs: number;
  endedAtMs: number | null;
  durationMs: number;
  state: SessionState;
  baselineSamples: number;
  slowdownSamples: number;
  availableChangeBytes: number | null;
  cpuChangePctPoints: number | null;
  topChangeName: string | null;
  findingCount: number;
}

export interface InvestigationProgress {
  id: string;
  startedAtMs: number;
  markedAtMs: number | null;
  state: SessionState;
  elapsedMs: number;
  baselineElapsedMs: number;
  baselineReady: boolean;
  baselineSamples: number;
  slowdownElapsedMs: number;
  slowdownReady: boolean;
  slowdownSamples: number;
  totalSamples: number;
}

export interface InvestigationDashboard {
  active: InvestigationProgress | null;
  latest: InvestigationSession | null;
  recent: SessionSummary[];
  limits: SessionLimits;
  message: string | null;
}
