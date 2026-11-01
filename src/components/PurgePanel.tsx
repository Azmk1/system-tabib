import { useEffect, useMemo, useRef, useState } from 'react';

import {
  cancelPermanentPurge,
  executePermanentPurge,
  fetchPurgeStatus,
  previewPermanentPurge,
} from '../lib/api';
import { formatBytes } from '../lib/format';
import type {
  PurgeAttemptState,
  PurgeAuditRecord,
  PurgeBlockReason,
  PurgeDashboard,
  PurgeItemOutcome,
  PurgePreview,
  QuarantineInventory,
  QuarantineItem,
} from '../lib/types';

const STATE_LABEL: Record<PurgeAttemptState, { label: string; tone: string }> = {
  pending: { label: 'authorized, not started', tone: 'warn' },
  running: { label: 'running', tone: 'warn' },
  completed: { label: 'completed', tone: 'ok' },
  partial: { label: 'partially purged', tone: 'warn' },
  failed: { label: 'failed', tone: 'crit' },
  cancelled: { label: 'cancelled', tone: 'warn' },
  interrupted: { label: 'interrupted', tone: 'crit' },
};

const ITEM_LABEL: Record<PurgeItemOutcome, { label: string; tone: string }> = {
  pending: { label: 'pending', tone: 'muted' },
  purging: { label: 'deleting', tone: 'warn' },
  purged: { label: 'purged', tone: 'ok' },
  partially_purged: { label: 'partially purged', tone: 'crit' },
  failed: { label: 'failed', tone: 'crit' },
  uncertain: { label: 'uncertain', tone: 'crit' },
  not_attempted: { label: 'not attempted', tone: 'muted' },
};

const BLOCK_LABEL: Record<PurgeBlockReason, string> = {
  permanently_disabled: 'permanent purge disabled',
  consent_required: 'irreversible consent missing',
  preview_expired: 'preview expired',
  preview_mismatch: 'preview mismatch',
  preview_already_used: 'authorization already used',
  authorization_invalid: 'authorization invalid',
  inventory_changed: 'inventory changed since review',
  no_items: 'no items',
  too_many_items: 'too many items',
  not_captured: 'not captured',
  already_purged: 'already purged',
  missing: 'missing',
  inaccessible: 'inaccessible or locked',
  identity_mismatch: 'identity changed',
  reparse_point: 'reparse point present',
  outside_recovery_root: 'outside quarantine root',
  original_path_exists: 'original path exists',
  duplicate_location: 'duplicate location',
  uncertain_quarantine_state: 'quarantine state uncertain',
  journal_unavailable: 'journal unavailable',
  operation_in_progress: 'operation in progress',
  purge_in_progress: 'purge in progress',
  subtree_incomplete: 'contents not fully inspectable',
  hard_link_ambiguous: 'hard-linked files present',
  read_only_content: 'read-only files present',
};

function key(item: QuarantineItem): string {
  return `${item.operationId}\n${item.path}`;
}

function purgeUnavailable(item: QuarantineItem): boolean {
  return (
    item.purge !== null &&
    ['purged', 'partially_purged', 'uncertain'].includes(item.purge.outcome)
  );
}

function signedBytes(value: number): string {
  if (value === 0) return '0 B';
  const sign = value > 0 ? '+' : '−';
  return `${sign}${formatBytes(Math.abs(value))}`;
}

export function PurgePanel({
  inventory,
  onChange,
}: {
  inventory: QuarantineInventory | null;
  onChange: () => void;
}) {
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [preview, setPreview] = useState<PurgePreview | null>(null);
  const [consent, setConsent] = useState(false);
  const [busy, setBusy] = useState(false);
  const [executing, setExecuting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [status, setStatus] = useState<PurgeDashboard | null>(null);
  const [error, setError] = useState<string | null>(null);
  const onChangeRef = useRef(onChange);
  const wasActive = useRef(false);
  onChangeRef.current = onChange;

  const eligible = useMemo(
    () =>
      (inventory?.items ?? []).filter(
        (item) => item.status === 'captured' && item.canRestore && !purgeUnavailable(item),
      ),
    [inventory],
  );

  useEffect(() => {
    let stopped = false;
    void (async () => {
      try {
        const next = await fetchPurgeStatus();
        if (!stopped) setStatus(next);
      } catch (reason) {
        if (!stopped) setError(reason instanceof Error ? reason.message : String(reason));
      }
    })();
    return () => {
      stopped = true;
    };
  }, []);

  useEffect(() => {
    if (!status?.active) {
      if (wasActive.current) {
        wasActive.current = false;
        onChangeRef.current();
      }
      return;
    }
    wasActive.current = true;
    const timer = setTimeout(async () => {
      try {
        setStatus(await fetchPurgeStatus());
      } catch (reason) {
        setError(reason instanceof Error ? reason.message : String(reason));
      }
    }, 750);
    return () => clearTimeout(timer);
  }, [status]);

  useEffect(() => {
    setSelected((current) => {
      const allowed = new Set(eligible.map(key));
      const next = new Set([...current].filter((value) => allowed.has(value)));
      return next.size === current.size ? current : next;
    });
    setPreview(null);
    setConsent(false);
  }, [eligible]);

  const active = status?.active ?? null;
  const unavailable = true; // Permanent purge remains disabled until its safety blockers are resolved.

  const toggle = (item: QuarantineItem) => {
    setSelected((current) => {
      const next = new Set(current);
      const id = key(item);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
    setPreview(null);
    setConsent(false);
  };

  const review = async () => {
    if (unavailable) return;
    const selection = eligible
      .filter((item) => selected.has(key(item)))
      .map((item) => ({ operationId: item.operationId, path: item.path }));
    if (selection.length === 0) return;
    setBusy(true);
    setError(null);
    setConsent(false);
    try {
      setPreview(await previewPermanentPurge(selection));
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  const execute = async () => {
    if (unavailable || !preview || !consent || preview.items.length === 0) return;
    setExecuting(true);
    setError(null);
    try {
      const next = await executePermanentPurge(
        preview.previewId,
        preview.authorizationToken,
        preview.consentStatement,
        true,
      );
      setStatus(next);
      setPreview(null);
      setConsent(false);
      setSelected(new Set());
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setExecuting(false);
    }
  };

  const stop = async () => {
    setCancelling(true);
    setError(null);
    try {
      setStatus(await cancelPermanentPurge());
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setCancelling(false);
    }
  };

  const attempts = useMemo(
    () => [...(status?.attempts ?? [])].reverse(),
    [status?.attempts],
  );

  return (
    <div className="storage__purge" aria-label="Permanent quarantine purge">
      <div className="storage__section-head">
        <h4 className="storage__title">Permanent purge</h4>
        <span className="storage__count">
          {eligible.length} capturable · irreversible
        </span>
      </div>
      <p className="storage__purge-warning">
        Permanent purge is disabled pending safety review. Quarantined entries are not deleted
        by this application; restore remains available when its safety checks pass.
      </p>

      {unavailable ? (
        <p className="notify__error" role="status">
          Permanent purge is unavailable: {status?.detail ?? 'disabled pending safety review'}.
        </p>
      ) : null}
      {error ? (
        <p className="notify__error" role="status">
          {error}
        </p>
      ) : null}

      {eligible.length === 0 ? (
        <p className="storage__hint">
          No captured quarantine entry is currently eligible. Restore an entry instead, or refresh
          the inventory above.
        </p>
      ) : (
        <>
          <ul className="storage__purge-list">
            {eligible.map((item) => {
              const id = key(item);
              return (
                <li key={id} className="storage__purge-item">
                  <label className="storage__purge-select">
                    <input
                      type="checkbox"
                      checked={selected.has(id)}
                      disabled={unavailable || Boolean(active) || executing}
                      onChange={() => toggle(item)}
                    />
                    <span className="storage__candidate-name">{item.path}</span>
                    <span className="storage__row-size">{formatBytes(item.allocatedBytes)}</span>
                  </label>
                  <span className="storage__hint">
                    {item.kind.replace('_', ' ')} · identity {item.identity.fileId} · captured{' '}
                    {item.capturedAtUnixMs
                      ? new Date(item.capturedAtUnixMs).toLocaleString()
                      : 'time not recorded'}
                  </span>
                </li>
              );
            })}
          </ul>
          <div className="storage__plan-actions">
            <button
              type="button"
              className="storage__button"
              disabled={selected.size === 0 || busy || executing || Boolean(active) || unavailable}
              onClick={() => void review()}
            >
              {busy ? 'Rechecking identities and contents…' : 'Review permanent purge'}
            </button>
            <button
              type="button"
              className="storage__button storage__button--ghost"
              disabled={selected.size === 0 || busy}
              onClick={() => {
                setSelected(new Set());
                setPreview(null);
                setConsent(false);
              }}
            >
              Clear selection
            </button>
          </div>
        </>
      )}

      {preview ? (
        <div className="storage__purge-review">
          <div className="storage__cleanup-summary">
            <span>
              {preview.items.length} eligible · {preview.blocked.length} blocked · up to{' '}
              {formatBytes(preview.estimatedAllocatedBytes)} recorded
            </span>
            <span>Review expires {new Date(preview.expiresAtUnixMs).toLocaleTimeString()}</span>
          </div>
          <p className="storage__purge-warning">
            No other recoverable copy is known. The original location is absent; the quarantine
            entry is the only copy System Doctor holds. Permanent loss begins as soon as the next
            step is confirmed.
          </p>
          {preview.warnings.map((warning) => (
            <p key={warning} className="storage__hint">
              {warning}
            </p>
          ))}

          {preview.items.length > 0 ? (
            <>
              <h5 className="storage__title">Selected for permanent removal</h5>
              <ul className="storage__purge-list">
                {preview.items.map((item) => (
                  <li key={item.operationId + item.path} className="storage__purge-item">
                    <details>
                      <summary>
                        <span className="storage__candidate-name">{item.path}</span>
                        <span className="storage__row-size">
                          {formatBytes(item.allocatedBytes)}
                        </span>
                      </summary>
                      <dl className="storage__cleanup-detail">
                        <dt>Original location</dt>
                        <dd>{item.path}</dd>
                        <dt>Quarantine copy</dt>
                        <dd>{item.quarantinePath}</dd>
                        <dt>Identity</dt>
                        <dd>
                          volume {item.identity.volumeSerial.toString(16)} · file{' '}
                          {item.identity.fileId}
                        </dd>
                        <dt>Observed contents</dt>
                        <dd>
                          {item.observedFiles.toLocaleString()} files ·{' '}
                          {item.observedDirectories.toLocaleString()} directories ·{' '}
                          {item.observedEntries.toLocaleString()} entries
                        </dd>
                        <dt>Why it is eligible</dt>
                        <dd>
                          Captured journal record, identity match, same-volume containment, no
                          reparse points, no hard-linked files, no read-only files, and a complete
                          bounded traversal.
                        </dd>
                        <dt>Recorded size</dt>
                        <dd>
                          {formatBytes(item.allocatedBytes)} allocated estimate
                          {item.logicalBytes === null
                            ? ''
                            : ` · ${formatBytes(item.logicalBytes)} logical`}
                        </dd>
                        <dt>After purge</dt>
                        <dd>
                          Permanent removal. The project may need to rebuild this artifact. No
                          System Doctor restore remains.
                        </dd>
                      </dl>
                    </details>
                  </li>
                ))}
              </ul>
            </>
          ) : (
            <p className="storage__hint">
              No selected entry passed the irreversible-action checks. Nothing can be deleted.
            </p>
          )}

          {preview.blocked.length > 0 ? (
            <>
              <h5 className="storage__title">Blocked</h5>
              <ul className="storage__blocked">
                {preview.blocked.map((entry) => (
                  <li key={entry.operationId + entry.path}>
                    <span className="storage__tag storage__tag--crit">
                      {BLOCK_LABEL[entry.reason]}
                    </span>
                    <span className="storage__candidate-name">{entry.path}</span>
                    <span className="storage__hint">{entry.note}</span>
                  </li>
                ))}
              </ul>
            </>
          ) : null}

          <details className="storage__plan-limits">
            <summary>Consequences and limitations</summary>
            <ul className="storage__issues">
              {preview.limitations.map((limitation) => (
                <li key={limitation}>{limitation}</li>
              ))}
            </ul>
          </details>

          {preview.items.length > 0 ? (
            <div className="storage__consent storage__purge-consent">
              <label>
                <input
                  type="checkbox"
                  checked={consent}
                  disabled={executing}
                  onChange={(event) => setConsent(event.target.checked)}
                />
                <span>{preview.consentStatement}</span>
              </label>
              <button
                type="button"
                className="storage__button storage__button--danger"
                disabled={unavailable || !consent || executing || Boolean(active)}
                onClick={() => void execute()}
              >
                {executing
                  ? 'Starting…'
                  : `Permanently delete ${preview.items.length} ${
                      preview.items.length === 1 ? 'entry' : 'entries'
                    }`}
              </button>
              <button
                type="button"
                className="storage__button storage__button--ghost"
                disabled={executing}
                onClick={() => {
                  setPreview(null);
                  setConsent(false);
                }}
              >
                Cancel review
              </button>
            </div>
          ) : null}
        </div>
      ) : null}

      {active ? (
        <div className="storage__purge-progress" role="status">
          <div className="storage__cleanup-summary">
            <span className="storage__eyebrow">
              {active.cancelRequested ? 'Stopping after the current entry' : 'Purging'}{' '}
              {active.completedItems} of {active.totalItems} ·{' '}
              {active.entriesDeleted.toLocaleString()} entries deleted
            </span>
            <span>{new Date(active.startedAtUnixMs).toLocaleTimeString()}</span>
          </div>
          {active.currentPath ? (
            <p className="storage__hint">Current entry: {active.currentPath}</p>
          ) : null}
          <p className="storage__hint">
            Cancellation is checked before each file or directory is marked for deletion. A
            delete-on-close already in progress is atomic and is not claimed to be interruptible.
            A cancelled item may be partially deleted and is not recoverable.
          </p>
          <button
            type="button"
            className="storage__button storage__button--ghost"
            disabled={cancelling || active.cancelRequested}
            onClick={() => void stop()}
          >
            {active.cancelRequested
              ? 'Stopping after the current entry…'
              : cancelling
                ? 'Stopping…'
                : 'Stop after the current entry'}
          </button>
        </div>
      ) : null}

      {attempts.length > 0 ? (
        <div className="storage__purge-audit">
          <div className="storage__section-head">
            <h5 className="storage__title">Purge audit</h5>
            <span className="storage__count">{attempts.length} shown</span>
          </div>
          <p className="storage__hint">
            Local only. Reclaimed space is the observed free-space delta on the quarantine volume,
            not a promise; concurrent disk activity can make it differ from the bytes removed. An
            interrupted attempt is never retried automatically.
          </p>
          <ul className="storage__operations">
            {attempts.map((attempt) => (
              <PurgeAttemptRow key={attempt.attemptId} attempt={attempt} />
            ))}
          </ul>
        </div>
      ) : null}
    </div>
  );
}

function PurgeAttemptRow({ attempt }: { attempt: PurgeAuditRecord }) {
  const state = STATE_LABEL[attempt.state];
  return (
    <li>
      <details className="storage__operation" open={attempt.state === 'running'}>
        <summary>
          <span className={`storage__tag storage__tag--${state.tone}`}>{state.label}</span>
          <span className="storage__candidate-name">{attempt.attemptId}</span>
          <span className="storage__hint">
            {new Date(attempt.startedAtUnixMs).toLocaleString()}
          </span>
        </summary>
        <div className="storage__operation-body">
          {attempt.note ? <p className="storage__hint">{attempt.note}</p> : null}
          <p className="storage__hint">
            Observed free space{' '}
            {attempt.beforeAvailableBytes === null
              ? 'not recorded'
              : formatBytes(attempt.beforeAvailableBytes)}{' '}
            →{' '}
            {attempt.afterAvailableBytes === null
              ? 'not recorded'
              : formatBytes(attempt.afterAvailableBytes)}
            {attempt.observedReclaimedBytes === null
              ? ''
              : ` · delta ${signedBytes(attempt.observedReclaimedBytes)}`}{' '}
            · logical bytes removed {formatBytes(attempt.removedLogicalBytes)}
          </p>
          <p className="storage__hint">
            Authorized identity set {attempt.authorizationFingerprint} · inventory revision{' '}
            {attempt.inventoryRevision}
          </p>
          <ul className="storage__operation-targets">
            {attempt.items.map((item) => {
              const outcome = ITEM_LABEL[item.outcome];
              return (
                <li key={item.operationId + item.path}>
                  <div className="storage__operation-target">
                    <span className={`storage__tag storage__tag--${outcome.tone}`}>
                      {outcome.label}
                    </span>
                    <span className="storage__candidate-name">{item.path}</span>
                    <span className="storage__row-size">
                      {item.removedFiles.toLocaleString()} files ·{' '}
                      {formatBytes(item.removedLogicalBytes)}
                    </span>
                  </div>
                  <p className="storage__hint">{item.note}</p>
                  {item.verification ? (
                    <p className="storage__hint">Verification: {item.verification}</p>
                  ) : null}
                </li>
              );
            })}
          </ul>
        </div>
      </details>
    </li>
  );
}
