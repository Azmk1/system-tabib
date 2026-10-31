import { useEffect, useMemo, useState } from 'react';

import {
  cancelStorageScan,
  exportStoragePlan,
  fetchStorageStatus,
  previewStoragePlan,
  revalidateStorageCandidates,
  startStorageScan,
  validateStoragePlan,
} from '../lib/api';
import { formatBytes, formatDuration } from '../lib/format';
import type {
  CandidateRisk,
  ExportedPlan,
  FolderSize,
  PlanExclusion,
  PlanValidation,
  RevalidationRecord,
  ScanState,
  ScanTermination,
  StorageConfidence,
  StoragePlan,
  StoragePlanRequest,
  StorageScanResult,
  StorageStatus,
} from '../lib/types';
import { CleanupPanel } from './Cleanup';
import { Panel, Stat } from './Panel';

const RISK: Record<CandidateRisk, { label: string; tone: string }> = {
  likely_regenerable: { label: 'likely regenerable', tone: 'ok' },
  potentially_unnecessary: { label: 'potentially unnecessary', tone: 'warn' },
  needs_review: { label: 'needs review', tone: 'warn' },
  protected_or_sensitive: { label: 'protected / sensitive', tone: 'crit' },
  unknown: { label: 'unknown', tone: 'muted' },
};

const CATEGORY_COLOURS = [
  '#35e6ff',
  '#3ef0c0',
  '#ffb04d',
  '#ff4f6d',
  '#8d7bff',
  '#63b3ff',
  '#c8d6e5',
  '#7f8c9a',
];

const STATE_LABEL: Record<ScanState, string> = {
  idle: 'not scanned',
  running: 'scanning',
  complete: 'complete',
  cancelled: 'cancelled',
  failed: 'failed',
};

const TERMINATION_LABEL: Record<ScanTermination, string> = {
  completed: 'completed',
  cancelled: 'cancelled',
  entry_limit: 'entry limit',
  duration_limit: 'duration limit',
  depth_limit: 'depth limit',
  failed: 'failed',
};

const CONFIDENCE_LABEL: Record<StorageConfidence, string> = {
  low: 'low confidence',
  medium: 'medium confidence',
  high: 'high confidence',
};

const EFFORT_LABEL: Record<string, string> = {
  trivial: 'trivial',
  moderate: 'moderate',
  expensive: 'expensive',
  unknown: 'unknown',
};

const REVALIDATION: Record<string, { label: string; tone: string }> = {
  current: { label: 'current', tone: 'ok' },
  changed: { label: 'changed', tone: 'warn' },
  missing: { label: 'missing', tone: 'crit' },
  inaccessible: { label: 'inaccessible', tone: 'crit' },
  partial: { label: 'partial check', tone: 'warn' },
  not_checked: { label: 'not checked', tone: 'muted' },
};

/**
 * Storage scanning is on demand and its result never enters the telemetry
 * database. The panel is mounted only while open, like the process view, and
 * polls the bounded status only while a scan is actually running.
 */
export function StorageSection({ defaultRoot }: { defaultRoot: string }) {
  const [open, setOpen] = useState(false);

  return (
    <section className="process-section" aria-label="Storage investigation">
      <div className="process-gate">
        <div className="process-gate__copy">
          <span className="process-gate__eyebrow">Storage Investigator</span>
          <p className="process-gate__summary">
            On-demand folder scan · read-only analysis · cleanup requires separate consent
          </p>
        </div>
        <button
          type="button"
          className="process-gate__toggle"
          aria-expanded={open}
          aria-controls="storage-investigator"
          onClick={() => setOpen((value) => !value)}
        >
          {open ? 'Hide' : 'Open'}
        </button>
      </div>
      {open ? (
        <div id="storage-investigator">
          <StoragePanel defaultRoot={defaultRoot} />
        </div>
      ) : null}
    </section>
  );
}

function StoragePanel({ defaultRoot }: { defaultRoot: string }) {
  const [status, setStatus] = useState<StorageStatus | null>(null);
  const [root, setRoot] = useState(defaultRoot);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [epoch, setEpoch] = useState(0);
  const [focus, setFocus] = useState('');
  const running = status?.progress.state === 'running';

  useEffect(() => {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const tick = async () => {
      try {
        const next = await fetchStorageStatus();
        if (stopped) return;
        setStatus(next);
        setError(null);
        if (next.progress.state === 'running') {
          timer = setTimeout(tick, 600);
        }
      } catch (reason) {
        if (stopped) return;
        setError(reason instanceof Error ? reason.message : String(reason));
        timer = setTimeout(tick, 2_000);
      }
    };

    void tick();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [epoch]);

  const start = async () => {
    setBusy(true);
    setError(null);
    setFocus('');
    try {
      const next = await startStorageScan(root.trim());
      setStatus(next);
      setEpoch((value) => value + 1);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  const cancel = async () => {
    setError(null);
    try {
      setStatus(await cancelStorageScan());
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    }
  };

  const result = status?.result ?? null;

  return (
    <Panel
      title="Storage Investigator"
      code="SSD"
      className="panel--storage"
      meta={
        <span className="chip">
          {status
            ? status.progress.state === 'complete' &&
              status.result !== null &&
              !status.result.complete
              ? 'partial'
              : STATE_LABEL[status.progress.state]
            : 'idle'}
        </span>
      }
    >
      <p className="storage__readonly" role="note">
        Scanning is read-only. Cleanup execution is a separate, explicitly confirmed action below;
        it moves only verified allowlisted directories to a local quarantine and never permanently
        deletes. Reparse points, junctions, symlink targets and cloud placeholders are excluded;
        file contents are never read.
      </p>

      <div className="storage__controls">
        <label className="storage__field">
          <span>Folder or drive</span>
          <input
            type="text"
            value={root}
            spellCheck={false}
            disabled={running || busy}
            onChange={(event) => setRoot(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && !running && !busy && root.trim()) void start();
            }}
            placeholder="C:\Users"
            aria-label="Folder or drive to scan"
          />
        </label>
        <button
          type="button"
          className="storage__button"
          disabled={running || busy || root.trim().length === 0}
          onClick={() => void start()}
        >
          {busy ? 'Starting…' : 'Start scan'}
        </button>
        {running ? (
          <button type="button" className="storage__button storage__button--ghost" onClick={() => void cancel()}>
            Cancel
          </button>
        ) : null}
      </div>

      {error ? (
        <p className="notify__error" role="status">
          {error}
        </p>
      ) : null}

      {running && status ? (
        <div className="storage__progress" role="status">
          <div className="storage__progress-row">
            <span className="storage__eyebrow">Scanning</span>
            <span>{formatDuration(status.progress.elapsedMs)}</span>
          </div>
          <p className="storage__progress-counts">
            {status.progress.filesExamined.toLocaleString()} files ·{' '}
            {status.progress.directoriesExamined.toLocaleString()} folders ·{' '}
            {formatBytes(status.progress.logicalBytes)} logical
          </p>
          <p className="storage__hint">{status.progress.root}</p>
        </div>
      ) : null}

      {!result && !running ? (
        <p className="muted">
          Choose a local folder or drive and start a scan. Metadata only; large trees take time and
          can be cancelled at any point.
        </p>
      ) : null}

      {result ? (
        <StorageResult
          key={`${result.root}-${result.finishedAtUnixMs}-${result.durationMs}`}
          result={result}
          focus={focus}
          onFocus={setFocus}
          onRescan={() => void start()}
        />
      ) : null}
    </Panel>
  );
}

function StorageResult({
  result,
  focus,
  onFocus,
  onRescan,
}: {
  result: StorageScanResult;
  focus: string;
  onFocus: (path: string) => void;
  onRescan: () => void;
}) {
  const used = result.volume?.usedBytes ?? 0;
  const usedPct = result.volume && result.volume.totalBytes > 0 ? (used / result.volume.totalBytes) * 100 : 0;
  const totalLogical = result.categories.reduce((sum, entry) => sum + entry.logicalBytes, 0);

  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [excluded, setExcluded] = useState<PlanExclusion[]>([]);
  const [revalidations, setRevalidations] = useState<Record<string, RevalidationRecord>>({});
  const [preview, setPreview] = useState<StoragePlan | null>(null);
  const [planError, setPlanError] = useState<string | null>(null);
  const [planBusy, setPlanBusy] = useState(false);
  const [revalidating, setRevalidating] = useState(false);
  const [exported, setExported] = useState<ExportedPlan | null>(null);
  const [validation, setValidation] = useState<PlanValidation | null>(null);
  const [validationError, setValidationError] = useState<string | null>(null);
  const [filters, setFilters] = useState({
    kind: 'all',
    risk: 'all' as CandidateRisk | 'all',
    confidence: 'all' as StorageConfidence | 'all',
    minMb: 0,
  });

  const selectedPaths = useMemo(() => [...selected].sort(), [selected]);
  const revalidationList = useMemo(
    () => Object.values(revalidations).sort((left, right) => left.path.localeCompare(right.path)),
    [revalidations],
  );
  const request = useMemo<StoragePlanRequest>(
    () => ({
      selectedPaths,
      excluded,
      // Keep a record if the candidate is selected again, but never send a
      // revalidation for a path that is no longer in the plan request.
      revalidations: revalidationList.filter((record) => selected.has(record.path)),
    }),
    [selectedPaths, excluded, revalidationList, selected],
  );

  useEffect(() => {
    let cancelled = false;
    const timer = setTimeout(() => {
      setPlanBusy(true);
      previewStoragePlan(request)
        .then((next) => {
          if (cancelled) return;
          setPreview(next);
          setPlanError(null);
        })
        .catch((reason: unknown) => {
          if (cancelled) return;
          setPlanError(reason instanceof Error ? reason.message : String(reason));
        })
        .finally(() => {
          if (!cancelled) setPlanBusy(false);
        });
    }, 150);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [request]);

  const previewByPath = useMemo(
    () => new Map((preview?.candidates ?? []).map((candidate) => [candidate.path, candidate])),
    [preview],
  );
  const excludedPaths = useMemo(() => new Set(excluded.map((entry) => entry.path)), [excluded]);
  const kinds = useMemo(
    () => Array.from(new Set(result.candidates.map((candidate) => candidate.kind))).sort(),
    [result.candidates],
  );
  const visible = useMemo(
    () =>
      result.candidates.filter((candidate) => {
        if (filters.kind !== 'all' && candidate.kind !== filters.kind) return false;
        if (filters.risk !== 'all' && candidate.classification.risk !== filters.risk) return false;
        if (
          filters.confidence !== 'all' &&
          candidate.classification.confidence !== filters.confidence
        ) {
          return false;
        }
        return candidate.logicalBytes >= filters.minMb * 1024 * 1024;
      }),
    [result.candidates, filters],
  );
  const selectedHasParent = (path: string) =>
    selectedPaths.some((candidate) => candidate !== path && isWithin(path, candidate));
  const canExclude = (path: string) =>
    !selectedPaths.some(
      (candidate) => candidate === path || isWithin(path, candidate) || isWithin(candidate, path),
    );

  const toggleSelected = (path: string) => {
    if (excludedPaths.has(path)) return;
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
    setExported(null);
  };

  const excludeCandidate = (path: string) => {
    if (!canExclude(path)) {
      setPlanError('Deselect this candidate and its selected parent before excluding it.');
      return;
    }
    setSelected((current) => {
      const next = new Set(current);
      next.delete(path);
      return next;
    });
    setExcluded((current) =>
      current.some((entry) => entry.path === path)
        ? current
        : [...current, { path, reason: 'Excluded by user' }],
    );
    setRevalidations((current) => {
      if (!(path in current)) return current;
      const next = { ...current };
      delete next[path];
      return next;
    });
    setExported(null);
  };

  const restoreCandidate = (path: string) => {
    setExcluded((current) => current.filter((entry) => entry.path !== path));
    setExported(null);
  };

  const revalidate = async () => {
    if (selectedPaths.length === 0) return;
    setRevalidating(true);
    setPlanError(null);
    try {
      const records = await revalidateStorageCandidates(selectedPaths);
      setRevalidations((current) => {
        const next = { ...current };
        for (const record of records) next[record.path] = record;
        return next;
      });
    } catch (reason) {
      setPlanError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setRevalidating(false);
    }
  };

  const exportPlan = async () => {
    setPlanBusy(true);
    setPlanError(null);
    try {
      setExported(await exportStoragePlan(request));
    } catch (reason) {
      setPlanError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setPlanBusy(false);
    }
  };

  const validatePlanFile = async (file: File | undefined) => {
    if (!file) return;
    setValidation(null);
    setValidationError(null);
    if (file.size > 2 * 1024 * 1024) {
      setValidationError('The plan file is larger than the 2 MiB validation limit.');
      return;
    }
    try {
      setValidation(await validateStoragePlan(await file.text()));
    } catch (reason) {
      setValidationError(reason instanceof Error ? reason.message : String(reason));
    }
  };

  const children = useMemo(
    () =>
      result.folders
        .filter((folder) => folder.path !== '' && (folder.parent ?? '') === focus)
        .sort((a, b) => b.logicalBytes - a.logicalBytes),
    [result.folders, focus],
  );
  const focused = result.folders.find((folder) => folder.path === focus) ?? null;
  const files = useMemo(() => {
    const prefix = focus === '' ? '' : `${focus}\\`;
    return result.files
      .filter((file) => file.path.startsWith(prefix))
      .sort((a, b) => b.logicalBytes - a.logicalBytes)
      .slice(0, 8);
  }, [result.files, focus]);

  return (
    <div className="storage">
      <div className={`storage__coverage${result.complete ? ' storage__coverage--ok' : ' storage__coverage--warn'}`}>
        <strong>
          {result.complete
            ? 'Complete scan'
            : `Partial scan — ${TERMINATION_LABEL[result.termination]}; do not read this as a full drive total`}
        </strong>
        <span>
          {result.filesExamined.toLocaleString()} files · {result.directoriesExamined.toLocaleString()} folders ·{' '}
          {formatDuration(result.durationMs)}
          {result.truncated ? ` · stopped at ${TERMINATION_LABEL[result.termination]}` : ''}
          {result.state === 'cancelled' ? ' · cancelled' : ''}
        </span>
        {result.issues.length > 0 ? (
          <ul className="storage__issues">
            {result.issues.map((issue) => (
              <li key={issue}>{issue}</li>
            ))}
          </ul>
        ) : null}
        <span className="storage__hint">
          Limits: {result.limits.maxEntries.toLocaleString()} entries ·{' '}
          {formatDuration(result.limits.maxDurationMs)} · depth {result.limits.maxDepth} · link tracking{' '}
          {result.limits.maxLinkEntries.toLocaleString()}
        </span>
      </div>

      {result.volume ? (
        <div className="storage__capacity">
          <div className="storage__capacity-head">
            <span>{result.root}</span>
            <span>
              {formatBytes(result.volume.availableBytes)} available of {formatBytes(result.volume.totalBytes)}
            </span>
          </div>
          <div
            className="storage__bar"
            role="img"
            aria-label={`${usedPct.toFixed(0)}% of the volume is in use`}
          >
            <span style={{ width: `${Math.min(100, usedPct)}%` }} />
          </div>
          <p className="storage__hint">
            Windows reports {formatBytes(used)} used. The observed total is not a coverage
            percentage: protected folders, excluded links, cloud placeholders and filesystem
            metadata are outside it.
          </p>
        </div>
      ) : null}

      <div className="storage__stats">
        <Stat label="Logical size" value={formatBytes(result.logicalBytes)} hint="observed file lengths" />
        <Stat
          label="On disk"
          value={formatBytes(result.allocatedBytes)}
          hint="allocated size from directory entries"
        />
        <Stat
          label="Hard links"
          value={result.duplicateLinks.toLocaleString()}
          hint="counted once"
        />
        <Stat
          label="Excluded"
          value={`${result.skippedReparse.toLocaleString()} links`}
          hint={`${result.skippedCloud.toLocaleString()} cloud placeholder(s)`}
        />
        <Stat
          label="Unreadable"
          value={`${result.inaccessible.toLocaleString()} folders`}
          hint={`${result.disappeared.toLocaleString()} vanished during scan`}
        />
      </div>

      {result.categories.length > 0 ? (
        <div className="storage__section">
          <h3 className="storage__title">By file type</h3>
          <div className="storage__cat-bar" aria-hidden="true">
            {result.categories.map((category, index) => (
              <span
                key={category.category}
                style={{
                  width: `${totalLogical > 0 ? (category.logicalBytes / totalLogical) * 100 : 0}%`,
                  background: CATEGORY_COLOURS[index % CATEGORY_COLOURS.length],
                }}
              />
            ))}
          </div>
          <ul className="storage__cat-list">
            {result.categories.map((category, index) => (
              <li key={category.category}>
                <span
                  className="storage__swatch"
                  style={{ background: CATEGORY_COLOURS[index % CATEGORY_COLOURS.length] }}
                />
                <span className="storage__cat-name">{category.category}</span>
                <span className="storage__cat-files">{category.files.toLocaleString()} files</span>
                <span className="storage__cat-size">{formatBytes(category.logicalBytes)}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      <div className="storage__layout">
        <section className="storage__section" aria-label="Largest folders">
          <h3 className="storage__title">Folders</h3>
          <Breadcrumb focus={focus} onFocus={onFocus} />
          {focused ? (
            <p className="storage__hint">
              {focused.path === '' ? 'Scan root' : focused.path} · {formatBytes(focused.logicalBytes)}
              {focused.incomplete ? ' · incomplete' : ''}
            </p>
          ) : null}
          {children.length === 0 ? (
            <p className="storage__hint">
              No retained subfolders here. Only the largest folders are kept, so some entries may be
              missing.
            </p>
          ) : (
            <ul className="storage__list">
              {children.map((folder) => (
                <li key={folder.path}>
                  <button type="button" className="storage__row" onClick={() => onFocus(folder.path)}>
                    <span className="storage__row-name">{folderName(folder)}</span>
                    <span className="storage__row-size">{formatBytes(folder.logicalBytes)}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>

        <section className="storage__section" aria-label="Largest files">
          <h3 className="storage__title">Largest retained files</h3>
          {files.length === 0 ? (
            <p className="storage__hint">No retained files under this folder.</p>
          ) : (
            <ul className="storage__list">
              {files.map((file) => (
                <li key={file.path} className="storage__file">
                  <span className="storage__row-name" title={file.path}>
                    {relativeName(file.path, focus)}
                  </span>
                  <span className="storage__row-size">{formatBytes(file.logicalBytes)}</span>
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>

      <section className="storage__section" aria-label="Cleanup candidates">
        <div className="storage__section-head">
          <h3 className="storage__title">Development artifacts</h3>
          <span className="storage__count">
            {visible.length} of {result.candidates.length}
          </span>
        </div>
        <p className="storage__hint">
          Metadata-based candidates, not deletion advice. A regenerable label is not a safety
          claim; every candidate keeps its own confidence, consequences and limitations.
        </p>
        {result.candidates.length === 0 ? (
          <p className="storage__hint">No known development artifacts were identified.</p>
        ) : (
          <>
            <div className="storage__filters" aria-label="Candidate filters">
              <label className="storage__filter">
                <span>Category</span>
                <select
                  value={filters.kind}
                  onChange={(event) =>
                    setFilters((current) => ({ ...current, kind: event.target.value }))
                  }
                >
                  <option value="all">All categories</option>
                  {kinds.map((kind) => (
                    <option key={kind} value={kind}>
                      {kind.replaceAll('_', ' ')}
                    </option>
                  ))}
                </select>
              </label>
              <label className="storage__filter">
                <span>Risk</span>
                <select
                  value={filters.risk}
                  onChange={(event) =>
                    setFilters((current) => ({
                      ...current,
                      risk: event.target.value as CandidateRisk | 'all',
                    }))
                  }
                >
                  <option value="all">All risks</option>
                  {Object.entries(RISK).map(([value, entry]) => (
                    <option key={value} value={value}>
                      {entry.label}
                    </option>
                  ))}
                </select>
              </label>
              <label className="storage__filter">
                <span>Confidence</span>
                <select
                  value={filters.confidence}
                  onChange={(event) =>
                    setFilters((current) => ({
                      ...current,
                      confidence: event.target.value as StorageConfidence | 'all',
                    }))
                  }
                >
                  <option value="all">All confidence</option>
                  <option value="high">high</option>
                  <option value="medium">medium</option>
                  <option value="low">low</option>
                </select>
              </label>
              <label className="storage__filter search__field--small">
                <span>Min size (MB)</span>
                <input
                  type="number"
                  min={0}
                  step={1}
                  value={filters.minMb}
                  onChange={(event) =>
                    setFilters((current) => ({
                      ...current,
                      minMb: Math.max(0, Number(event.target.value) || 0),
                    }))
                  }
                />
              </label>
              <div className="storage__filter-actions">
                <button
                  type="button"
                  className="storage__button storage__button--ghost"
                  onClick={() =>
                    setFilters({ kind: 'all', risk: 'all', confidence: 'all', minMb: 0 })
                  }
                >
                  Reset
                </button>
                <button
                  type="button"
                  className="storage__button storage__button--ghost"
                  onClick={() => {
                    setSelected(
                      new Set(
                        visible
                          .filter((candidate) => !excludedPaths.has(candidate.path))
                          .map((candidate) => candidate.path),
                      ),
                    );
                    setExported(null);
                  }}
                >
                  Select visible
                </button>
                <button
                  type="button"
                  className="storage__button storage__button--ghost"
                  onClick={() => {
                    setSelected(new Set());
                    setExported(null);
                  }}
                >
                  Clear selection
                </button>
              </div>
            </div>

            {visible.length === 0 ? (
              <p className="storage__hint">No candidates match these filters.</p>
            ) : (
              <ul className="storage__candidates">
                {visible.map((candidate) => {
                  const risk = RISK[candidate.classification.risk];
                  const previewCandidate = previewByPath.get(candidate.path) ?? null;
                  const record = previewCandidate?.revalidation ?? revalidations[candidate.path] ?? null;
                  const excludedHere = excludedPaths.has(candidate.path);
                  return (
                    <li key={candidate.path}>
                      <details className="storage__candidate">
                        <summary>
                          <input
                            type="checkbox"
                            className="storage__select"
                            checked={selected.has(candidate.path)}
                            disabled={excludedHere}
                            aria-label={`Select ${candidate.path} for the review plan`}
                            onClick={(event) => event.stopPropagation()}
                            onChange={() => toggleSelected(candidate.path)}
                          />
                          <span className={`storage__risk storage__risk--${risk.tone}`}>
                            {risk.label}
                          </span>
                          <span className="storage__candidate-name">{candidate.path}</span>
                          {selectedHasParent(candidate.path) ? (
                            <span className="storage__tag">covered by parent</span>
                          ) : null}
                          {candidate.classification.requiresManualReview ? (
                            <span className="storage__tag storage__tag--warn">manual review</span>
                          ) : null}
                          {record ? (
                            <span
                              className={`storage__tag storage__tag--${REVALIDATION[record.status]?.tone ?? 'muted'}`}
                            >
                              {REVALIDATION[record.status]?.label ?? record.status}
                            </span>
                          ) : null}
                          <span className="storage__row-size">
                            {formatBytes(candidate.logicalBytes)}
                          </span>
                        </summary>
                        <div className="storage__candidate-body">
                          <p>{candidate.classification.reason}.</p>
                          <dl>
                            <dt>Confidence</dt>
                            <dd>{CONFIDENCE_LABEL[candidate.classification.confidence]}</dd>
                            <dt>If removed</dt>
                            <dd>{candidate.classification.impact}</dd>
                            <dt>Regeneration</dt>
                            <dd>
                              {candidate.classification.regeneration} ·{' '}
                              {EFFORT_LABEL[candidate.classification.regenerationEffort] ??
                                candidate.classification.regenerationEffort}{' '}
                              effort
                            </dd>
                            <dt>Limits</dt>
                            <dd>{candidate.classification.limitations}</dd>
                            <dt>Observed</dt>
                            <dd>
                              {candidate.files.toLocaleString()} file(s) ·{' '}
                              {formatBytes(candidate.allocatedBytes ?? candidate.logicalBytes)} on disk
                              {candidate.incomplete ? ' · subtree incomplete' : ''}
                              {candidate.linkedFiles > 0
                                ? ` · ${candidate.linkedFiles.toLocaleString()} linked file(s)`
                                : ''}
                            </dd>
                            {previewCandidate ? (
                              <>
                                <dt>Plan range</dt>
                                <dd>
                                  {formatBytes(previewCandidate.reclaim.lowBytes)} –{' '}
                                  {formatBytes(previewCandidate.reclaim.highBytes)} ·{' '}
                                  {previewCandidate.reclaim.basis}
                                </dd>
                              </>
                            ) : null}
                            {record ? (
                              <>
                                <dt>Revalidation</dt>
                                <dd>
                                  {REVALIDATION[record.status]?.label ?? record.status} · {record.note}
                                </dd>
                              </>
                            ) : null}
                          </dl>
                          {previewCandidate && previewCandidate.reclaim.uncertainty.length > 0 ? (
                            <ul className="storage__issues">
                              {previewCandidate.reclaim.uncertainty.map((note) => (
                                <li key={note}>{note}</li>
                              ))}
                            </ul>
                          ) : null}
                          <div className="storage__candidate-actions">
                            {excludedHere ? (
                              <button
                                type="button"
                                className="storage__button storage__button--ghost"
                                onClick={() => restoreCandidate(candidate.path)}
                              >
                                Restore
                              </button>
                            ) : (
                              <button
                                type="button"
                                className="storage__button storage__button--ghost"
                                disabled={!canExclude(candidate.path)}
                                title={
                                  canExclude(candidate.path)
                                    ? 'Exclude this candidate from the plan'
                                    : 'Deselect this candidate and its parent first'
                                }
                                onClick={() => excludeCandidate(candidate.path)}
                              >
                                Exclude from plan
                              </button>
                            )}
                            <span className="storage__hint">
                              {selected.has(candidate.path)
                                ? 'Selected for review only; cleanup needs the separate explicit check.'
                                : 'Selection does not authorize cleanup.'}
                            </span>
                          </div>
                        </div>
                      </details>
                    </li>
                  );
                })}
              </ul>
            )}
          </>
        )}
      </section>

      <section className="storage__section storage__plan" aria-label="Cleanup plan review">
        <div className="storage__section-head">
          <h3 className="storage__title">Review plan</h3>
          <span className="storage__count">{selectedPaths.length} selected</span>
        </div>
        <p className="storage__plan-caution">
          Selection is a review action, not authorization to delete. Exporting a plan is not
          authorization either; cleanup requires the separate fresh check below. The exported plan
          contains no executable instructions.
        </p>
        <div className="storage__plan-totals">
          <Stat
            label="At least"
            value={formatBytes(preview?.reclaim.lowBytes ?? 0)}
            hint="conservative floor; uncertain candidates add zero"
          />
          <Stat
            label="Confirmed"
            value={formatBytes(preview?.reclaim.confirmedBytes ?? 0)}
            hint="fully evidenced candidates"
          />
          <Stat
            label="Up to"
            value={formatBytes(preview?.reclaim.upperBytes ?? 0)}
            hint="observed allocated ceiling"
          />
        </div>
        {planBusy ? <p className="storage__hint">Calculating plan…</p> : null}
        {planError ? (
          <p className="notify__error" role="status">
            {planError}
          </p>
        ) : null}
        {preview && preview.warnings.length > 0 ? (
          <ul className="storage__issues">
            {preview.warnings.map((warning) => (
              <li key={warning}>{warning}</li>
            ))}
          </ul>
        ) : null}
        {preview && preview.limitations.length > 0 ? (
          <details className="storage__plan-limits">
            <summary>Plan limitations</summary>
            <ul className="storage__issues">
              {preview.limitations.map((limitation) => (
                <li key={limitation}>{limitation}</li>
              ))}
            </ul>
          </details>
        ) : null}
        <div className="storage__plan-actions">
          <button
            type="button"
            className="storage__button"
            disabled={selectedPaths.length === 0 || planBusy || revalidating}
            onClick={() => void revalidate()}
          >
            {revalidating ? 'Revalidating…' : 'Revalidate selected'}
          </button>
          <button
            type="button"
            className="storage__button"
            disabled={selectedPaths.length === 0 || planBusy || revalidating}
            onClick={() => void exportPlan()}
          >
            Export plan
          </button>
        </div>
        {selectedPaths.length === 0 ? (
          <p className="storage__hint">Select candidates above to build a review plan.</p>
        ) : null}
        {preview && preview.candidates.length > 0 ? (
          <ul className="storage__plan-list">
            {preview.candidates.map((candidate) => (
              <li key={candidate.path}>
                <span className="storage__candidate-name">{candidate.path}</span>
                <span className="storage__row-size">
                  {formatBytes(candidate.reclaim.lowBytes)} –{' '}
                  {formatBytes(candidate.reclaim.highBytes)}
                </span>
                <span
                  className={`storage__tag storage__tag--${REVALIDATION[candidate.revalidation?.status ?? 'not_checked']?.tone ?? 'muted'}`}
                >
                  {REVALIDATION[candidate.revalidation?.status ?? 'not_checked']?.label ??
                    'not checked'}
                </span>
              </li>
            ))}
          </ul>
        ) : null}
        {exported ? (
          <p className="storage__export">
            Written locally: <code>{exported.path}</code> · {formatBytes(exported.bytes)} · no data
            was uploaded.
          </p>
        ) : null}
        {excluded.length > 0 ? (
          <div className="storage__exclusions">
            <h4 className="storage__title">Excluded</h4>
            <ul className="storage__plan-list">
              {excluded.map((entry) => (
                <li key={entry.path}>
                  <span className="storage__candidate-name">{entry.path}</span>
                  <span className="storage__tag">{entry.reason}</span>
                  <button
                    type="button"
                    className="storage__button storage__button--ghost"
                    onClick={() => restoreCandidate(entry.path)}
                  >
                    Restore
                  </button>
                </li>
              ))}
            </ul>
          </div>
        ) : null}
        <details className="storage__validation">
          <summary>Validate a plan file</summary>
          <p className="storage__hint">
            Parsing rejects unknown fields, unsafe paths, duplicate or nested candidates, malformed
            totals and unsupported schema versions. Validation checks the document, not the current
            filesystem state, and never authorizes deletion.
          </p>
          <input
            type="file"
            accept=".json,application/json"
            aria-label="Choose a plan file to validate"
            onChange={(event) => {
              const file = event.target.files?.[0];
              event.target.value = '';
              void validatePlanFile(file);
            }}
          />
          {validationError ? (
            <p className="notify__error" role="status">
              {validationError}
            </p>
          ) : null}
          {validation ? (
            <div className="storage__validation-result">
              <strong className={validation.valid ? 'storage__valid' : 'storage__invalid'}>
                {validation.valid ? 'Valid plan document' : 'Plan rejected'}
              </strong>
              <span>
                schema {validation.schemaVersion} · {validation.candidateCount} candidate(s) ·{' '}
                {validation.scanRoot || 'no scan root'}
              </span>
              {validation.errors.length > 0 ? (
                <ul className="storage__issues">
                  {validation.errors.map((error) => (
                    <li key={error}>{error}</li>
                  ))}
                </ul>
              ) : null}
              {validation.warnings.length > 0 ? (
                <ul className="storage__issues">
                  {validation.warnings.map((warning) => (
                    <li key={warning}>{warning}</li>
                  ))}
                </ul>
              ) : null}
            </div>
          ) : null}
        </details>
      </section>

      <CleanupPanel selectedPaths={selectedPaths} scanRoot={result.root} />

      <div className="storage__footer">
        <span>Metadata only · no hashing · no content reads</span>
        <button type="button" className="storage__button storage__button--ghost" onClick={onRescan}>
          Scan again
        </button>
      </div>
    </div>
  );
}

function Breadcrumb({ focus, onFocus }: { focus: string; onFocus: (path: string) => void }) {
  const parts = focus === '' ? [] : focus.split('\\');
  let accumulated = '';

  return (
    <nav className="storage__crumbs" aria-label="Folder path">
      <button type="button" onClick={() => onFocus('')}>
        Scan root
      </button>
      {parts.map((part) => {
        accumulated = accumulated === '' ? part : `${accumulated}\\${part}`;
        const target = accumulated;
        return (
          <span key={target}>
            <span className="storage__crumb-sep">\</span>
            <button type="button" onClick={() => onFocus(target)}>
              {part}
            </button>
          </span>
        );
      })}
    </nav>
  );
}

function isWithin(path: string, ancestor: string): boolean {
  const prefix = `${ancestor}\\`.toLowerCase();
  return path.length > ancestor.length && path.toLowerCase().startsWith(prefix);
}

function folderName(folder: FolderSize): string {
  const name = folder.path.split('\\').pop() ?? folder.path;
  return name === '' ? 'Scan root' : name;
}

function relativeName(path: string, focus: string): string {
  if (focus === '' || !path.startsWith(`${focus}\\`)) return path;
  return path.slice(focus.length + 1);
}
