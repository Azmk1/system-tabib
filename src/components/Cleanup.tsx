import { useEffect, useMemo, useState } from 'react';

import {
  cancelStorageCleanup,
  executeStorageCleanup,
  fetchCleanupStatus,
  fetchQuarantineInventory,
  previewStorageCleanup,
  restoreStorageCleanupTarget,
} from '../lib/api';
import { formatBytes } from '../lib/format';
import { PurgePanel } from './PurgePanel';
import type {
  CleanupBlockReason,
  CleanupDashboard,
  CleanupOperation,
  CleanupOperationState,
  CleanupPreview,
  CleanupTargetOutcome,
  QuarantineInventory,
  QuarantineItem,
  QuarantineStatus,
} from '../lib/types';

const STATE_LABEL: Record<CleanupOperationState, { label: string; tone: string }> = {
  running: { label: 'in progress', tone: 'warn' },
  restoring: { label: 'restore in progress', tone: 'warn' },
  completed: { label: 'completed', tone: 'ok' },
  partial: { label: 'partially completed', tone: 'warn' },
  failed: { label: 'failed', tone: 'crit' },
  cancelled: { label: 'cancelled', tone: 'warn' },
  interrupted: { label: 'interrupted', tone: 'crit' },
  recovered: { label: 'restored', tone: 'ok' },
};

const OUTCOME_LABEL: Record<CleanupTargetOutcome, { label: string; tone: string }> = {
  pending: { label: 'pending', tone: 'muted' },
  moving: { label: 'moving', tone: 'warn' },
  moved: { label: 'moved', tone: 'ok' },
  failed: { label: 'not moved', tone: 'crit' },
  verification_failed: { label: 'verification failed', tone: 'crit' },
  not_attempted: { label: 'not attempted', tone: 'muted' },
  restoring: { label: 'restoring', tone: 'warn' },
  restored: { label: 'restored', tone: 'ok' },
  restore_interrupted: { label: 'restore interrupted', tone: 'crit' },
};

const REASON_LABEL: Record<CleanupBlockReason, string> = {
  ready: 'ready',
  not_allowlisted: 'not on the cleanup allowlist',
  name_mismatch: 'folder name does not match its category',
  protected_path: 'protected or personal location',
  outside_scan_root: 'outside the scanned folder',
  network_volume: 'network volume',
  reparse_point: 'reparse point',
  parent_reparse_point: 'parent reparse point',
  missing_marker: 'project marker missing',
  insufficient_evidence: 'insufficient evidence',
  incomplete_evidence: 'incomplete evidence',
  missing_identity: 'identity unavailable',
  identity_changed: 'identity changed',
  missing: 'missing',
  inaccessible: 'not accessible',
  not_directory: 'not a directory',
  locked: 'in use or delete access denied',
  changed_since_preview: 'changed since preview',
  recovery_unavailable: 'recovery unavailable',
  not_checked: 'not checked',
  duplicate_selection: 'duplicate selection',
  nested_selection: 'overlapping selection',
  too_many_targets: 'too many targets',
  scan_mismatch: 'scan changed',
};

const KIND_LABEL = {
  rust_target: 'Rust target',
  node_modules: 'node_modules',
} as const;

const QUARANTINE_LABEL: Record<QuarantineStatus, { label: string; tone: string }> = {
  captured: { label: 'captured', tone: 'ok' },
  restored: { label: 'restored', tone: 'ok' },
  missing: { label: 'missing', tone: 'crit' },
  inconsistent: { label: 'inconsistent', tone: 'warn' },
  uncertain: { label: 'uncertain', tone: 'warn' },
};

export function CleanupPanel({
  selectedPaths,
  scanRoot,
}: {
  selectedPaths: string[];
  scanRoot: string;
}) {
  const [preview, setPreview] = useState<CleanupPreview | null>(null);
  const [status, setStatus] = useState<CleanupDashboard | null>(null);
  const [consent, setConsent] = useState(false);
  const [busy, setBusy] = useState(false);
  const [executing, setExecuting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [restoring, setRestoring] = useState<string | null>(null);
  const [restorePrompt, setRestorePrompt] = useState<{ operationId: string; path: string } | null>(
    null,
  );
  const [inventory, setInventory] = useState<QuarantineInventory | null>(null);
  const [inventoryBusy, setInventoryBusy] = useState(false);
  const [inventoryPrompt, setInventoryPrompt] = useState<{
    operationId: string;
    path: string;
  } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [epoch, setEpoch] = useState(0);

  const signature = useMemo(() => selectedPaths.join('\n'), [selectedPaths]);

  useEffect(() => {
    setPreview(null);
    setConsent(false);
    setError(null);
  }, [signature]);

  useEffect(() => {
    let stopped = false;
    void (async () => {
      try {
        const next = await fetchQuarantineInventory();
        if (!stopped) setInventory(next);
      } catch (reason) {
        if (!stopped) setError(reason instanceof Error ? reason.message : String(reason));
      }
    })();
    return () => {
      stopped = true;
    };
  }, [epoch]);

  useEffect(() => {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = async () => {
      try {
        const next = await fetchCleanupStatus();
        if (stopped) return;
        setStatus(next);
        if (next.active) timer = setTimeout(tick, 750);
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

  const prepare = async () => {
    if (selectedPaths.length === 0) return;
    setBusy(true);
    setError(null);
    setConsent(false);
    try {
      setPreview(await previewStorageCleanup(selectedPaths));
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  const execute = async () => {
    if (!preview || !consent || preview.targets.length === 0) return;
    setExecuting(true);
    setError(null);
    try {
      const next = await executeStorageCleanup(preview.previewId, true);
      setStatus(next);
      setPreview(null);
      setConsent(false);
      setEpoch((value) => value + 1);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setExecuting(false);
    }
  };

  const cancel = async () => {
    setCancelling(true);
    setError(null);
    try {
      setStatus(await cancelStorageCleanup());
      setEpoch((value) => value + 1);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setCancelling(false);
    }
  };

  const refreshInventory = async () => {
    setInventoryBusy(true);
    try {
      setInventory(await fetchQuarantineInventory());
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setInventoryBusy(false);
    }
  };

  const confirmInventoryRestore = async () => {
    if (!inventoryPrompt) return;
    const key = `${inventoryPrompt.operationId}\n${inventoryPrompt.path}`;
    setRestoring(key);
    setError(null);
    try {
      setStatus(
        await restoreStorageCleanupTarget(
          inventoryPrompt.operationId,
          inventoryPrompt.path,
          true,
        ),
      );
      setInventoryPrompt(null);
      setEpoch((value) => value + 1);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setRestoring(null);
    }
  };

  const confirmRestore = async () => {
    if (!restorePrompt) return;
    const key = `${restorePrompt.operationId}\n${restorePrompt.path}`;
    setRestoring(key);
    setError(null);
    try {
      setStatus(
        await restoreStorageCleanupTarget(
          restorePrompt.operationId,
          restorePrompt.path,
          true,
        ),
      );
      setRestorePrompt(null);
      setEpoch((value) => value + 1);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setRestoring(null);
    }
  };

  const operations = useMemo(
    () => [...(status?.operations ?? [])].reverse(),
    [status?.operations],
  );
  const active = status?.active ?? null;
  const unavailable = status !== null && !status.available;

  return (
    <section className="storage__section storage__cleanup" aria-label="Cleanup execution">
      <div className="storage__section-head">
        <h3 className="storage__title">Cleanup check</h3>
        <span className="storage__count">
          {preview
            ? `${preview.targets.length} eligible · ${preview.blocked.length} blocked`
            : `${selectedPaths.length} selected`}
        </span>
      </div>
      <p className="storage__plan-caution">
        Cleanup is a separate, fresh check from the review plan. It only supports corroborated Rust
        <code> target</code> and Node.js <code>node_modules</code> directories, moves them to a
        same-volume quarantine, and never deletes or overwrites. An exported plan cannot authorize
        this action.
      </p>

      {unavailable ? (
        <p className="notify__error" role="status">
          Cleanup is unavailable: {status?.detail ?? 'the local audit state could not be loaded'}.
        </p>
      ) : null}
      {error ? (
        <p className="notify__error" role="status">
          {error}
        </p>
      ) : null}

      <div className="storage__plan-actions">
        <button
          type="button"
          className="storage__button"
          disabled={selectedPaths.length === 0 || busy || executing || Boolean(unavailable)}
          onClick={() => void prepare()}
        >
          {busy ? 'Checking identity and recovery…' : 'Check selected for cleanup'}
        </button>
        {active ? (
          <button
            type="button"
            className="storage__button storage__button--ghost"
            disabled={cancelling || active.cancelRequested}
            onClick={() => void cancel()}
          >
            {active.cancelRequested
              ? 'Stopping after current target…'
              : cancelling
                ? 'Cancelling…'
                : 'Stop cleanup'}
          </button>
        ) : null}
      </div>

      {selectedPaths.length === 0 ? (
        <p className="storage__hint">
          Select candidates in the review list above, then run a fresh cleanup check. Selection is
          not authorization; the check below is the consent boundary.
        </p>
      ) : null}

      {preview ? (
        <div className="storage__cleanup-preview">
          <div className="storage__cleanup-summary">
            <span>
              Scan root <code>{preview.scanRoot || scanRoot}</code>
            </span>
            <span>
              Up to {formatBytes(preview.estimatedReclaimBytes)} in quarantine · expires{' '}
              {new Date(preview.expiresAtUnixMs).toLocaleTimeString()}
            </span>
          </div>
          {preview.warnings.length > 0 ? (
            <ul className="storage__issues">
              {preview.warnings.map((warning) => (
                <li key={warning}>{warning}</li>
              ))}
            </ul>
          ) : null}

          {preview.targets.length === 0 ? (
            <p className="storage__hint">
              No selected candidate passed the allowlist and preflight. Nothing can be moved.
            </p>
          ) : (
            <>
              <h4 className="storage__title">Targets</h4>
              <ul className="storage__cleanup-targets">
                {preview.targets.map((target) => (
                  <li key={target.path}>
                    <details className="storage__candidate">
                      <summary>
                        <span className="storage__tag storage__tag--ok">
                          {KIND_LABEL[target.kind]}
                        </span>
                        <span className="storage__candidate-name">{target.path}</span>
                        <span className="storage__row-size">
                          {formatBytes(target.allocatedBytes)}
                        </span>
                      </summary>
                      <dl className="storage__cleanup-detail">
                        <dt>Evidence</dt>
                        <dd>{target.evidence}</dd>
                        <dt>If moved</dt>
                        <dd>{target.impact}</dd>
                        <dt>Regeneration</dt>
                        <dd>{target.regeneration}</dd>
                        <dt>Limitations</dt>
                        <dd>{target.limitations}</dd>
                        <dt>Size recheck</dt>
                        <dd>
                          {target.sizeCheckComplete
                            ? `complete · ${formatBytes(
                                target.observedAllocatedBytes ?? target.observedLogicalBytes,
                              )} observed`
                            : 'bounded recheck incomplete; identity and project evidence still verified'}
                        </dd>
                        <dt>Identity</dt>
                        <dd>
                          volume {target.identity.volumeSerial.toString(16)} · file{' '}
                          {target.identity.fileId}
                        </dd>
                        {target.hardLinkedFiles > 0 ? (
                          <>
                            <dt>Hard links</dt>
                            <dd>
                              {target.hardLinkedFiles.toLocaleString()} linked file(s); moving does
                              not free their shared storage.
                            </dd>
                          </>
                        ) : null}
                      </dl>
                    </details>
                  </li>
                ))}
              </ul>
            </>
          )}

          {preview.blocked.length > 0 ? (
            <>
              <h4 className="storage__title">Blocked</h4>
              <ul className="storage__blocked">
                {preview.blocked.map((entry) => (
                  <li key={entry.path}>
                    <span className="storage__tag storage__tag--crit">
                      {REASON_LABEL[entry.reason]}
                    </span>
                    <span className="storage__candidate-name">{entry.path}</span>
                    <span className="storage__hint">{entry.note}</span>
                  </li>
                ))}
              </ul>
            </>
          ) : null}

          <div className="storage__recovery">
            <strong>{preview.recovery.method}</strong>
            <code>{preview.recovery.location}</code>
            <span>{preview.recovery.note}</span>
          </div>

          <details className="storage__plan-limits">
            <summary>Cleanup limitations</summary>
            <ul className="storage__issues">
              {preview.limitations.map((limitation) => (
                <li key={limitation}>{limitation}</li>
              ))}
            </ul>
          </details>

          {preview.targets.length > 0 ? (
            <div className="storage__consent">
              <label>
                <input
                  type="checkbox"
                  checked={consent}
                  disabled={executing}
                  onChange={(event) => setConsent(event.target.checked)}
                />
                <span>
                  I understand these directories will be moved out of their current location into
                  the local quarantine. They can be restored while the quarantine entry exists; no
                  permanent deletion happens.
                </span>
              </label>
              <button
                type="button"
                className="storage__button storage__button--danger"
                disabled={!consent || executing}
                onClick={() => void execute()}
              >
                {executing
                  ? 'Starting…'
                  : `Move ${preview.targets.length} to quarantine`}
              </button>
            </div>
          ) : null}
        </div>
      ) : null}

      {active ? (
        <div className="storage__cleanup-progress" role="status">
          <div className="storage__cleanup-summary">
            <span className="storage__eyebrow">
              {active.cancelRequested ? 'Stopping' : 'Moving'} {active.completedTargets} of{' '}
              {active.totalTargets}
            </span>
            <span>{new Date(active.startedAtUnixMs).toLocaleTimeString()}</span>
          </div>
          {active.currentPath ? (
            <p className="storage__hint">Current target: {active.currentPath}</p>
          ) : null}
          <p className="storage__hint">
            Each target is rechecked immediately before its handle is moved. A rename already in
            progress cannot be interrupted mid-operation.
          </p>
        </div>
      ) : null}

      <div className="storage__inventory" aria-label="Quarantine inventory">
        <div className="storage__section-head">
          <h4 className="storage__title">Quarantine inventory</h4>
          <button
            type="button"
            className="storage__button storage__button--ghost storage__button--small"
            disabled={inventoryBusy}
            onClick={() => void refreshInventory()}
          >
            {inventoryBusy ? 'Checking…' : 'Refresh'}
          </button>
        </div>
        {inventory ? (
          <>
            <p className="storage__cleanup-summary">
              <span>
                <strong>{inventory.capturedCount}</strong> captured ·{' '}
                <strong>{inventory.restoredCount}</strong> restored ·{' '}
                <strong>{inventory.missingCount}</strong> missing ·{' '}
                <strong>{inventory.inconsistentCount}</strong> inconsistent ·{' '}
                <strong>{inventory.uncertainCount}</strong> uncertain
              </span>
              <span>
                Est. captured {formatBytes(inventory.capturedAllocatedBytes)} · not reclaimed
              </span>
            </p>
            <p className="storage__hint">
              Verified {new Date(inventory.generatedAtUnixMs).toLocaleString()} · metadata only,
              no recursive content inspection.
              {inventory.capturedLogicalBytes > 0
                ? ` Logical recorded: ${formatBytes(inventory.capturedLogicalBytes)}.`
                : ''}
            </p>
            {inventory.detail ? <p className="storage__hint">{inventory.detail}</p> : null}
            {inventory.items.length > 0 ? (
              <ul className="storage__inventory-list">
                {inventory.items.map((item) => (
                  <InventoryRow
                    key={`${item.operationId}\n${item.path}`}
                    item={item}
                    restoring={restoring}
                    prompted={
                      inventoryPrompt?.operationId === item.operationId &&
                      inventoryPrompt.path === item.path
                    }
                    onPrompt={() =>
                      setInventoryPrompt({ operationId: item.operationId, path: item.path })
                    }
                    onCancelPrompt={() => setInventoryPrompt(null)}
                    onConfirm={() => void confirmInventoryRestore()}
                  />
                ))}
              </ul>
            ) : (
              <p className="storage__hint">No journal-known quarantine items yet.</p>
            )}
            <details className="storage__plan-limits">
              <summary>Inventory limitations</summary>
              <ul className="storage__issues">
                {inventory.limitations.map((limitation) => (
                  <li key={limitation}>{limitation}</li>
                ))}
              </ul>
            </details>
          </>
        ) : (
          <p className="storage__hint">Quarantine inventory is unavailable.</p>
        )}
      </div>

      <PurgePanel
        inventory={inventory}
        onChange={() => setEpoch((value) => value + 1)}
      />

      {operations.length > 0 ? (
        <div className="storage__audit">
          <div className="storage__section-head">
            <h4 className="storage__title">Recent cleanup audit</h4>
            <span className="storage__count">{operations.length} shown</span>
          </div>
          <p className="storage__hint">
            Local only. No data is uploaded. A moved directory remains on disk in quarantine until
            you restore it; this build has no purge or permanent-delete action.
          </p>
          <ul className="storage__operations">
            {operations.map((operation) => (
              <li key={operation.id}>
                <OperationRow
                  operation={operation}
                  restoring={restoring}
                  restorePrompt={restorePrompt}
                  onPrompt={(path) =>
                    setRestorePrompt({ operationId: operation.id, path })
                  }
                  onCancelPrompt={() => setRestorePrompt(null)}
                  onConfirm={() => void confirmRestore()}
                />
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </section>
  );
}

function InventoryRow({
  item,
  restoring,
  prompted,
  onPrompt,
  onCancelPrompt,
  onConfirm,
}: {
  item: QuarantineItem;
  restoring: string | null;
  prompted: boolean;
  onPrompt: () => void;
  onCancelPrompt: () => void;
  onConfirm: () => void;
}) {
  const status = QUARANTINE_LABEL[item.status];
  const operation = STATE_LABEL[item.operationState];
  const key = `${item.operationId}\n${item.path}`;
  return (
    <li className={`storage__inventory-item storage__inventory-item--${item.status}`}>
      <details className="storage__operation">
        <summary>
          <span className={`storage__tag storage__tag--${status.tone}`}>{status.label}</span>
          <span className="storage__candidate-name">{item.path}</span>
          <span className="storage__row-size">{formatBytes(item.allocatedBytes)}</span>
        </summary>
        <div className="storage__operation-body">
          <p className="storage__hint">{item.detail}</p>
          <dl className="storage__cleanup-detail">
            <dt>Original path</dt>
            <dd>{item.path}</dd>
            <dt>Quarantine</dt>
            <dd>{item.quarantinePath ?? 'not recorded'}</dd>
            <dt>Identity</dt>
            <dd>
              volume {item.identity.volumeSerial.toString(16)} · file {item.identity.fileId}
            </dd>
            <dt>Captured</dt>
            <dd>
              {item.capturedAtUnixMs
                ? new Date(item.capturedAtUnixMs).toLocaleString()
                : 'not recorded'}
            </dd>
            <dt>Restored</dt>
            <dd>
              {item.restoredAtUnixMs
                ? new Date(item.restoredAtUnixMs).toLocaleString()
                : 'not restored'}
            </dd>
            <dt>Sizes</dt>
            <dd>
              {formatBytes(item.allocatedBytes)} allocated estimate ·{' '}
              {item.logicalBytes === null
                ? 'logical size not recorded for this capture'
                : `${formatBytes(item.logicalBytes)} logical`}
            </dd>
            <dt>Classification</dt>
            <dd>
              {KIND_LABEL[item.kind]}
              {item.risk ? ` · ${item.risk.replaceAll('_', ' ')}` : ''}
              {item.confidence ? ` · ${item.confidence} confidence` : ''}
            </dd>
            <dt>Journal</dt>
            <dd>
              operation {item.operationId} · {operation.label} · target {item.outcome}
            </dd>
            <dt>Last verified</dt>
            <dd>{new Date(item.lastVerifiedAtUnixMs).toLocaleString()}</dd>
            {item.evidence ? (
              <>
                <dt>Evidence</dt>
                <dd>{item.evidence}</dd>
              </>
            ) : null}
            {item.impact ? (
              <>
                <dt>If removed</dt>
                <dd>{item.impact}</dd>
              </>
            ) : null}
            {item.regeneration ? (
              <>
                <dt>Regeneration</dt>
                <dd>{item.regeneration}</dd>
              </>
            ) : null}
            {item.limitations ? (
              <>
                <dt>Limitations</dt>
                <dd>{item.limitations}</dd>
              </>
            ) : null}
          </dl>
          <p className="storage__hint">{item.note}</p>
          {prompted ? (
            <div className="storage__consent storage__consent--restore">
              <span>
                Restore this directory only if the original path is still free. Restore will refuse
                to overwrite an existing path.
              </span>
              <button
                type="button"
                className="storage__button storage__button--danger"
                disabled={restoring === key}
                onClick={onConfirm}
              >
                {restoring === key ? 'Restoring…' : 'Confirm restore'}
              </button>
              <button
                type="button"
                className="storage__button storage__button--ghost"
                disabled={restoring === key}
                onClick={onCancelPrompt}
              >
                Cancel
              </button>
            </div>
          ) : item.canRestore ? (
            <button
              type="button"
              className="storage__button storage__button--ghost storage__button--small"
              disabled={restoring !== null}
              onClick={onPrompt}
            >
              Restore…
            </button>
          ) : null}
        </div>
      </details>
    </li>
  );
}

function OperationRow({
  operation,
  restoring,
  restorePrompt,
  onPrompt,
  onCancelPrompt,
  onConfirm,
}: {
  operation: CleanupOperation;
  restoring: string | null;
  restorePrompt: { operationId: string; path: string } | null;
  onPrompt: (path: string) => void;
  onCancelPrompt: () => void;
  onConfirm: () => void;
}) {
  const state = STATE_LABEL[operation.state];
  const moved = operation.targets.filter((target) => target.outcome === 'moved').length;
  const restored = operation.targets.filter((target) => target.outcome === 'restored').length;

  return (
    <details className="storage__operation" open={operation.state === 'running'}>
      <summary>
        <span className={`storage__tag storage__tag--${state.tone}`}>{state.label}</span>
        <span className="storage__candidate-name">{operation.id}</span>
        <span className="storage__hint">
          {moved} moved{restored > 0 ? ` · ${restored} restored` : ''} ·{' '}
          {new Date(operation.createdAtUnixMs).toLocaleString()}
        </span>
      </summary>
      <div className="storage__operation-body">
        {operation.note ? <p className="storage__hint">{operation.note}</p> : null}
        <p className="storage__hint">
          Requested {formatBytes(operation.requestedAllocatedBytes)} · available before{' '}
          {operation.beforeAvailableBytes === null
            ? 'unknown'
            : formatBytes(operation.beforeAvailableBytes)}{' '}
          · after{' '}
          {operation.afterAvailableBytes === null
            ? 'not recorded'
            : formatBytes(operation.afterAvailableBytes)}
        </p>
        <ul className="storage__operation-targets">
          {operation.targets.map((target) => {
            const outcome = OUTCOME_LABEL[target.outcome];
            const key = `${operation.id}\n${target.path}`;
            const prompted =
              restorePrompt?.operationId === operation.id && restorePrompt.path === target.path;
            return (
              <li key={target.path}>
                <div className="storage__operation-target">
                  <span className={`storage__tag storage__tag--${outcome.tone}`}>
                    {outcome.label}
                  </span>
                  <span className="storage__candidate-name">{target.path}</span>
                  <span className="storage__row-size">
                    {formatBytes(target.allocatedBytes)}
                  </span>
                  {target.outcome === 'moved' ? (
                    <button
                      type="button"
                      className="storage__button storage__button--ghost storage__button--small"
                      disabled={restoring !== null}
                      onClick={() => onPrompt(target.path)}
                    >
                      Restore…
                    </button>
                  ) : null}
                </div>
                <p className="storage__hint">{target.note}</p>
                {target.quarantinePath ? (
                  <p className="storage__hint">Quarantine: {target.quarantinePath}</p>
                ) : null}
                {prompted ? (
                  <div className="storage__consent storage__consent--restore">
                    <span>
                      Restore this directory only if the original path is still free. Restore will
                      refuse to overwrite an existing path.
                    </span>
                    <button
                      type="button"
                      className="storage__button storage__button--danger"
                      disabled={restoring === key}
                      onClick={onConfirm}
                    >
                      {restoring === key ? 'Restoring…' : 'Confirm restore'}
                    </button>
                    <button
                      type="button"
                      className="storage__button storage__button--ghost"
                      disabled={restoring === key}
                      onClick={onCancelPrompt}
                    >
                      Cancel
                    </button>
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
      </div>
    </details>
  );
}
