import { useState } from 'react';
import type { ReactNode } from 'react';

import { cancelInvestigation, endInvestigation, markSlowdown, startInvestigation } from '../lib/api';
import { formatBytes, formatPct } from '../lib/format';
import type {
  InvestigationDashboard,
  InvestigationSession,
  ProcessDelta,
  SessionFinding,
  SessionState,
} from '../lib/types';
import { Panel, Stat } from './Panel';

const STATE_LABEL: Record<SessionState, string> = {
  recording_baseline: 'Recording baseline',
  recording_slowdown: 'Recording slowdown',
  insufficient: 'Insufficient evidence',
  completed: 'Completed',
  interrupted: 'Interrupted',
  expired: 'Expired',
};

function signedBytes(value: number | null): string {
  if (value === null) return 'unavailable';
  return `${value >= 0 ? '+' : '−'}${formatBytes(Math.abs(value))}`;
}

function signedPoints(value: number | null): string {
  if (value === null) return 'unavailable';
  return `${value >= 0 ? '+' : '−'}${Math.abs(value).toFixed(1)} pp`;
}

function seconds(ms: number): string {
  return `${Math.max(0, Math.round(ms / 1000))} s`;
}

export function InvestigationSection({
  investigation,
  onRefresh,
}: {
  investigation: InvestigationDashboard;
  onRefresh: () => Promise<void>;
}) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const active = investigation.active;
  const latest = investigation.latest;

  async function run(action: () => Promise<unknown>) {
    setBusy(true);
    setError(null);
    try {
      await action();
      await onRefresh();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      await onRefresh();
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="process-section" aria-label="Slowdown investigation">
      <div className="process-gate">
        <div className="process-gate__copy">
          <span className="process-gate__eyebrow">Slowdown Investigation</span>
          <p className="process-gate__summary">
            {active
              ? `${STATE_LABEL[active.state]} · ${seconds(active.elapsedMs)} · ${active.totalSamples} samples`
              : latest
                ? `${STATE_LABEL[latest.state]} · ${seconds(latest.baseline.durationMs + latest.slowdown.durationMs)} · evidence kept locally`
                : 'Record a baseline, mark the slowdown, compare the windows · read-only'}
          </p>
        </div>
        <button
          type="button"
          className="process-gate__toggle"
          aria-expanded={open}
          aria-controls="slowdown-investigation"
          onClick={() => setOpen((value) => !value)}
        >
          {open ? 'Hide' : 'Open'}
        </button>
      </div>
      {open ? (
        <div id="slowdown-investigation">
          <PerformancePanel>
            <Panel title="Slowdown Investigation" code="LOCAL · READ ONLY" className="panel--processes">
              <p className="muted">
                Use this when the PC feels slow. Start recording, let the baseline collect for at
                least {seconds(investigation.limits.minBaselineMs)}, then mark the moment the
                slowdown is happening. System Doctor compares the two windows from the samplers that
                already run. It never terminates processes, changes startup, deletes files, or sends
                telemetry.
              </p>

              {investigation.message ? (
                <p className="banner banner--store" role="status">
                  {investigation.message}
                </p>
              ) : null}
              {error ? (
                <p className="banner banner--store" role="alert">
                  {error}
                </p>
              ) : null}

              <div className="session-actions">
                {!active ? (
                  <button type="button" disabled={busy} onClick={() => void run(startInvestigation)}>
                    {busy ? 'Starting…' : 'Start investigation'}
                  </button>
                ) : (
                  <>
                    <button
                      type="button"
                      className="session-actions__primary"
                      disabled={busy || active.state !== 'recording_baseline' || !active.baselineReady}
                      onClick={() => void run(markSlowdown)}
                    >
                      Mark slowdown
                    </button>
                    <button
                      type="button"
                      disabled={busy || active.state !== 'recording_slowdown' || !active.slowdownReady}
                      onClick={() => void run(endInvestigation)}
                    >
                      End and compare
                    </button>
                    <button
                      type="button"
                      className="session-actions__quiet"
                      disabled={busy}
                      onClick={() => void run(cancelInvestigation)}
                    >
                      Cancel
                    </button>
                  </>
                )}
              </div>

              {active ? <ActiveSession investigation={investigation} /> : null}
              {!active && latest ? <SessionView session={latest} /> : null}
              {!active && !latest ? (
                <p className="performance__empty">
                  No investigation has been recorded yet. Closing the dashboard does not stop an
                  active investigation; quitting the application ends it as interrupted and keeps the
                  partial session.
                </p>
              ) : null}

              {investigation.recent.length > 1 ? (
                <details className="process__notes">
                  <summary>Saved sessions ({investigation.recent.length})</summary>
                  <ul className="session-recent">
                    {investigation.recent.map((summary) => (
                      <li key={summary.id}>
                        <span>{new Date(summary.startedAtMs).toLocaleString()}</span>
                        <span className="chip">{STATE_LABEL[summary.state]}</span>
                        <span>{summary.findingCount} finding{summary.findingCount === 1 ? '' : 's'}</span>
                      </li>
                    ))}
                  </ul>
                </details>
              ) : null}
            </Panel>
          </PerformancePanel>
        </div>
      ) : null}
    </section>
  );
}

function ActiveSession({ investigation }: { investigation: InvestigationDashboard }) {
  const active = investigation.active!;
  const limits = investigation.limits;
  const baselinePct = Math.min(100, (active.baselineElapsedMs / limits.minBaselineMs) * 100);
  const slowdownPct = Math.min(100, (active.slowdownElapsedMs / limits.minSlowdownMs) * 100);
  const marking = active.state === 'recording_baseline';

  return (
    <section className="session-active" aria-label="Active investigation">
      <div className="session-active__head">
        <span className="badge badge--ok">{STATE_LABEL[active.state]}</span>
        <span className="chip">{seconds(active.elapsedMs)} elapsed</span>
        <span className="chip">{active.totalSamples} observations</span>
      </div>
      <h3>
        {marking
          ? 'Collect the normal baseline first'
          : 'The marked slowdown window is being recorded'}
      </h3>
      <p className="muted">
        {marking
          ? `Do not mark yet if nothing is slow. Marking is allowed after ${seconds(limits.minBaselineMs)} and before ${seconds(limits.maxBaselineMs)}.`
          : `Keep the slow condition going, then end after at least ${seconds(limits.minSlowdownMs)}. The window ends automatically at ${seconds(limits.maxSlowdownMs)}.`}
      </p>
      <div className="session-progress">
        <div className="session-progress__label">
          <span>Baseline</span>
          <span>
            {active.baselineSamples} samples · {seconds(active.baselineElapsedMs)}
          </span>
        </div>
        <div className="session-progress__track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(baselinePct)}>
          <span style={{ width: `${baselinePct}%` }} />
        </div>
        {!marking ? (
          <>
            <div className="session-progress__label">
              <span>Slowdown</span>
              <span>
                {active.slowdownSamples} samples · {seconds(active.slowdownElapsedMs)}
              </span>
            </div>
            <div className="session-progress__track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(slowdownPct)}>
              <span style={{ width: `${slowdownPct}%` }} />
            </div>
          </>
        ) : null}
      </div>
      {!active.baselineReady && marking ? (
        <p className="muted muted--xs">The mark button enables when the baseline has enough samples.</p>
      ) : null}
      {!active.slowdownReady && !marking ? (
        <p className="muted muted--xs">The compare button enables when the marked window has enough samples.</p>
      ) : null}
      <p className="session-note">
        Closing the dashboard keeps this session recording in the tray. Quitting stops monitoring
        and saves the session as interrupted; it does not claim a comparison.
      </p>
    </section>
  );
}

function SessionView({ session }: { session: InvestigationSession }) {
  if (session.state === 'interrupted' || session.state === 'expired') {
    return (
      <section className="session-active">
        <div className="session-active__head">
          <span className="badge badge--warn">{STATE_LABEL[session.state]}</span>
          <span className="chip">No comparison</span>
        </div>
        <h3>This session did not reach a comparable slowdown window</h3>
        <p className="muted">{session.stateReason}</p>
        <p className="muted">
          {session.baseline.samples} baseline samples and {session.slowdown.samples} slowdown
          samples were retained. They explain why the session is incomplete; they are not evidence
          that performance was healthy or faulty.
        </p>
        <button type="button" onClick={() => window.scrollTo({ top: 0, behavior: 'smooth' })}>
          Review the workflow above
        </button>
      </section>
    );
  }

  if (session.state === 'insufficient') {
    return (
      <section className="session-active">
        <div className="session-active__head">
          <span className="badge badge--warn">Insufficient evidence</span>
          <span className="chip">Saved locally</span>
        </div>
        <h3>The windows were too short or too sparse to compare</h3>
        <p className="muted">{session.stateReason}</p>
        <div className="stats-row">
          <Stat label="Baseline" value={`${session.baseline.samples} samples`} hint={`${session.baseline.processSamples} process passes`} />
          <Stat label="Slowdown" value={`${session.slowdown.samples} samples`} hint={`${session.slowdown.processSamples} process passes`} />
        </div>
        <p className="muted">
          Record at least 20 seconds in each window. The interface enables marking and comparison
          only after those minimums.
        </p>
        <Findings findings={session.findings} />
      </section>
    );
  }

  const comparison = session.comparison;
  return (
    <section className="session-result" aria-label="Session comparison">
      <div className="performance__headline">
        <div>
          <span className={`badge badge--${session.findings.some((finding) => finding.severity === 'warning') ? 'warn' : 'ok'}`}>
            {STATE_LABEL[session.state]}
          </span>
          <h3>What changed after you marked the slowdown</h3>
        </div>
        <span className="chip">
          {seconds(session.baseline.durationMs)} baseline → {seconds(session.slowdown.durationMs)} slowdown
        </span>
      </div>
      <p className="performance__explanation">
        These are measured changes between two observed windows. A change is a correlation, not a
        cause. Disk activity and paging/hard-fault counters are not collected, so the report cannot
        rule those in or out.
      </p>

      <div className="process__memory-grid">
        <Stat
          label="Available RAM"
          value={signedBytes(comparison.availableChangeBytes)}
          hint={`${formatBytes(session.baseline.availableAvgBytes)} → ${formatBytes(session.slowdown.availableAvgBytes)} average`}
        />
        <Stat
          label="Physical use"
          value={signedPoints(comparison.usedChangePctPoints)}
          hint={`${formatPct(session.baseline.usedAvgPct, 1)} → ${formatPct(session.slowdown.usedAvgPct, 1)}`}
        />
        <Stat
          label="Commit charge"
          value={signedBytes(comparison.commitChangeBytes)}
          hint={`${signedPoints(comparison.commitChangePctPoints)} of limit`}
        />
        <Stat
          label="Total CPU"
          value={signedPoints(comparison.cpuChangePctPoints)}
          hint={`${comparison.cpuChangeCorePoints === null ? 'unavailable' : `${comparison.cpuChangeCorePoints.toFixed(1)} core-equivalents`}`}
        />
        <Stat
          label="Private commit sum"
          value={signedBytes(comparison.privateSumChangeBytes)}
          hint="readable processes · not RAM"
        />
        <Stat
          label="Working-set sum"
          value={signedBytes(comparison.workingSumChangeBytes)}
          hint="shared pages repeat"
        />
        <Stat
          label="Process churn"
          value={`${comparison.appearedProcesses} appeared`}
          hint={`${comparison.disappearedProcesses} disappeared · PID + start time`}
        />
        <Stat
          label="Sustained CPU"
          value={`${comparison.sustainedCpuProcesses} process${comparison.sustainedCpuProcesses === 1 ? '' : 'es'}`}
          hint={`${comparison.transientCpuProcesses} transient · sampled process rows`}
        />
      </div>
      {!comparison.evidenceSufficient ? (
        <p className="banner banner--store" role="status">
          One or both windows lack usable samples. Treat the numbers as partial, not as a clean
          before/after result.
        </p>
      ) : null}
      {!session.baseline.contiguous || !session.slowdown.contiguous ? (
        <p className="banner banner--store" role="status">
          A timestamp gap splits at least one window. The averages still describe the observations,
          but they do not claim an uninterrupted interval.
        </p>
      ) : null}
      {comparison.unattributedCpu ? (
        <p className="session-note">
          Total CPU rose, but no retained process CPU change explained most of the increase. The
          unattributed finding is an attribution gap, not an invisible culprit.
        </p>
      ) : null}

      <section className="performance__block" aria-label="Top changing processes">
        <h3>Processes that changed most</h3>
        <p className="muted">
          Union of the largest private-commit, working-set and CPU changes. Identity is PID plus
          creation time, so PID reuse is not merged. Only top rows are retained.
        </p>
        {comparison.processDeltas.length === 0 ? (
          <p className="muted">No readable process row was present in both windows.</p>
        ) : (
          <div className="performance__table">
            <table className="process-table">
              <thead>
                <tr>
                  <th scope="col">Process</th>
                  <th scope="col">CPU / core</th>
                  <th scope="col">Private commit</th>
                  <th scope="col">Working set</th>
                  <th scope="col">Pattern</th>
                </tr>
              </thead>
              <tbody>
                {comparison.processDeltas.map((process) => (
                  <DeltaRow key={`${process.pid}:${process.startedAtMs}`} process={process} />
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <Findings findings={session.findings} />

      <details className="process__notes performance__limits-wrap">
        <summary>Method, windows and limitations</summary>
        <div className="session-windows">
          <p>
            <strong>Baseline</strong> {new Date(session.baseline.startedAtMs).toLocaleTimeString()}–
            {new Date(session.baseline.endedAtMs).toLocaleTimeString()} · {session.baseline.samples} samples ·{' '}
            {session.baseline.processSamples} process passes · {session.baseline.gaps} gaps
          </p>
          <p>
            <strong>Slowdown</strong> {new Date(session.slowdown.startedAtMs).toLocaleTimeString()}–
            {new Date(session.slowdown.endedAtMs).toLocaleTimeString()} · {session.slowdown.samples} samples ·{' '}
            {session.slowdown.processSamples} process passes · {session.slowdown.gaps} gaps
          </p>
        </div>
        <ul className="performance__limits">
          {session.limitations.map((limitation) => (
            <li key={limitation}>{limitation}</li>
          ))}
        </ul>
      </details>
    </section>
  );
}

function DeltaRow({ process }: { process: ProcessDelta }) {
  const pattern = process.sustainedCpu
    ? 'sustained CPU'
    : process.transientCpu
      ? 'transient CPU'
      : process.sustainedPrivateGrowth
        ? 'private growth'
        : process.sustainedWorkingGrowth
          ? 'working-set growth'
          : process.appeared
            ? 'appeared'
            : process.disappeared
              ? 'disappeared'
              : 'observed';
  return (
    <tr>
      <td>
        <span className="process-table__name">{process.name}</span>
        <span className="process-table__pid">
          PID {process.pid} · identity {process.startedAtMs > 0 ? process.startedAtMs : 'unknown'} ·{' '}
          {process.slowdownObservations} slowdown observations
        </span>
      </td>
      <td>
        {process.cpuChangeOneCorePct === null
          ? 'unavailable'
          : `${process.cpuChangeOneCorePct >= 0 ? '+' : '−'}${Math.abs(process.cpuChangeOneCorePct).toFixed(1)} pp / core`}
      </td>
      <td>
        {signedBytes(process.privateChangeBytes)}
        <span className="process-table__pid">
          {formatBytes(process.baselinePrivateCommittedBytes)} → {formatBytes(process.slowdownPrivateCommittedBytes)}
        </span>
      </td>
      <td>
        {signedBytes(process.workingChangeBytes)}
        <span className="process-table__pid">
          {formatBytes(process.baselineWorkingSetBytes)} → {formatBytes(process.slowdownWorkingSetBytes)}
        </span>
      </td>
      <td>{pattern}</td>
    </tr>
  );
}

function Findings({ findings }: { findings: SessionFinding[] }) {
  return (
    <section className="performance__block" aria-label="Investigation findings">
      <h3>Evidence-backed findings</h3>
      {findings.length === 0 ? (
        <p className="muted">No finding was produced; that is not proof the slowdown was unrelated.</p>
      ) : (
        <ul className="findings">
          {findings.map((finding) => (
            <li key={finding.ruleId} className={`finding finding--${finding.severity}`}>
              <div className="finding__head">
                <span className={`badge badge--${finding.severity === 'warning' ? 'warn' : finding.severity === 'critical' ? 'crit' : 'ok'}`}>
                  {finding.severity}
                </span>
                <span className="chip">{finding.confidence} confidence</span>
              </div>
              <h4>{finding.title}</h4>
              <p>{finding.summary}</p>
              <div className="session-windows">
                <p className="muted muted--xs">
                  Baseline {seconds(finding.baseline.endedAtMs - finding.baseline.startedAtMs)} ·{' '}
                  {finding.baseline.samples} samples · {finding.baseline.processSamples} process passes
                  {finding.baseline.contiguous ? '' : ' · gap'}
                </p>
                <p className="muted muted--xs">
                  Slowdown {seconds(finding.slowdown.endedAtMs - finding.slowdown.startedAtMs)} ·{' '}
                  {finding.slowdown.samples} samples · {finding.slowdown.processSamples} process passes
                  {finding.slowdown.contiguous ? '' : ' · gap'}
                </p>
              </div>
              {finding.metrics.length > 0 ? (
                <div className="performance__table">
                  <table className="process-table">
                    <thead>
                      <tr>
                        <th scope="col">Metric</th>
                        <th scope="col">Baseline</th>
                        <th scope="col">Slowdown</th>
                        <th scope="col">Change</th>
                      </tr>
                    </thead>
                    <tbody>
                      {finding.metrics.map((metric) => (
                        <tr key={`${finding.ruleId}-${metric.metric}`}>
                          <td>
                            {metric.metric}
                            <span className="process-table__pid">{metric.note}</span>
                          </td>
                          <td>{formatMetric(metric.baseline, metric.unit)}</td>
                          <td>{formatMetric(metric.slowdown, metric.unit)}</td>
                          <td>{formatMetric(metric.change, metric.unit, true)}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : null}
              {finding.processes.length > 0 ? (
                <p className="muted muted--xs">
                  Identities: {finding.processes.map((process) => `${process.name} (PID ${process.pid}, start ${process.startedAtMs})`).join(' · ')}
                </p>
              ) : null}
              <p className="session-note">
                <strong>Safe next step:</strong> {finding.nextStep}
              </p>
              <details className="process__notes">
                <summary>Limitations ({finding.limitations.length})</summary>
                <ul className="performance__limits">
                  {finding.limitations.map((limitation) => (
                    <li key={limitation}>{limitation}</li>
                  ))}
                </ul>
              </details>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function formatMetric(value: number | null, unit: string, signed = false): string {
  if (value === null) return 'unavailable';
  if (unit === 'bytes') {
    return signed ? signedBytes(value) : formatBytes(value);
  }
  if (unit === '%' || unit === '% of all cores' || unit === '% of limit') {
    return `${signed && value >= 0 ? '+' : ''}${value.toFixed(1)} ${unit}`;
  }
  if (unit === 'seconds') return `${value.toFixed(1)} s`;
  return `${signed && value >= 0 ? '+' : ''}${value.toFixed(1)} ${unit}`;
}

// The hook type is owned by useMonitor; keep this component independent of it.
function PerformancePanel({ children }: { children: ReactNode }) {
  return <>{children}</>;
}
