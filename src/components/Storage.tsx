import { useEffect, useMemo, useState } from 'react';

import { cancelStorageScan, fetchStorageStatus, startStorageScan } from '../lib/api';
import { formatBytes, formatDuration } from '../lib/format';
import type {
  CandidateRisk,
  FolderSize,
  ScanState,
  StorageScanResult,
  StorageStatus,
} from '../lib/types';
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
            On-demand folder scan · read-only · no files changed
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
        Read-only analysis — no files changed. Reparse points, junctions, symlink targets and
        cloud placeholders are excluded; file contents are never read.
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
  const used = result.volume ? Math.max(0, result.volume.totalBytes - result.volume.availableBytes) : 0;
  const usedPct = result.volume && result.volume.totalBytes > 0 ? (used / result.volume.totalBytes) * 100 : 0;
  const totalLogical = result.categories.reduce((sum, entry) => sum + entry.logicalBytes, 0);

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
        <strong>{result.complete ? 'Complete scan' : 'Partial scan — do not read this as a full drive total'}</strong>
        <span>
          {result.filesExamined.toLocaleString()} files · {result.directoriesExamined.toLocaleString()} folders ·{' '}
          {formatDuration(result.durationMs)}
          {result.truncated ? ' · limit reached' : ''}
          {result.state === 'cancelled' ? ' · cancelled' : ''}
        </span>
        {result.issues.length > 0 ? (
          <ul className="storage__issues">
            {result.issues.map((issue) => (
              <li key={issue}>{issue}</li>
            ))}
          </ul>
        ) : null}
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
        <h3 className="storage__title">Candidates for investigation</h3>
        <p className="storage__hint">
          Metadata-based suggestions, not deletion advice. No total is shown because sizes can
          overlap or be uncertain.
        </p>
        {result.candidates.length === 0 ? (
          <p className="storage__hint">No known development artifacts were identified.</p>
        ) : (
          <ul className="storage__candidates">
            {result.candidates.slice(0, 25).map((candidate) => {
              const risk = RISK[candidate.classification.risk];
              return (
                <li key={candidate.path}>
                  <details className="storage__candidate">
                    <summary>
                      <span className={`storage__risk storage__risk--${risk.tone}`}>{risk.label}</span>
                      <span className="storage__candidate-name">{candidate.path}</span>
                      <span className="storage__row-size">{formatBytes(candidate.logicalBytes)}</span>
                    </summary>
                    <div className="storage__candidate-body">
                      <p>{candidate.classification.reason}.</p>
                      <dl>
                        <dt>Confidence</dt>
                        <dd>{candidate.classification.confidence}</dd>
                        <dt>If removed</dt>
                        <dd>{candidate.classification.impact}</dd>
                        <dt>Regeneration</dt>
                        <dd>{candidate.classification.regeneration}</dd>
                        <dt>Limits</dt>
                        <dd>{candidate.classification.limitations}</dd>
                      </dl>
                    </div>
                  </details>
                </li>
              );
            })}
          </ul>
        )}
        {result.candidates.length > 25 ? (
          <p className="storage__hint">
            {result.candidates.length - 25} more candidates are retained but not shown.
          </p>
        ) : null}
      </section>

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

function folderName(folder: FolderSize): string {
  const name = folder.path.split('\\').pop() ?? folder.path;
  return name === '' ? 'Scan root' : name;
}

function relativeName(path: string, focus: string): string {
  if (focus === '' || !path.startsWith(`${focus}\\`)) return path;
  return path.slice(focus.length + 1);
}
