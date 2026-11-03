import { useEffect, useState } from 'react';

import { cancelStartupInventory, inspectPerformance, inspectStartup } from '../lib/api';
import { formatBytes, formatPct } from '../lib/format';
import type {
  PerformanceReport,
  ProcessContribution,
  StartupAssociation,
  TrendDirection,
} from '../lib/types';
import { FindingCard } from './Diagnostics';
import { Panel, Stat } from './Panel';

const TREND_LABEL: Record<TrendDirection, string> = {
  rising: 'rising',
  falling: 'falling',
  flat: 'flat',
};

export function PerformanceSection() {
  const [open, setOpen] = useState(false);
  return (
    <section className="process-section" aria-label="Performance impact">
      <div className="process-gate">
        <div className="process-gate__copy">
          <span className="process-gate__eyebrow">Performance Impact</span>
          <p className="process-gate__summary">
            On-demand memory and CPU explanation · reuses the 5 s process samples · read-only
          </p>
        </div>
        <button
          type="button"
          className="process-gate__toggle"
          aria-expanded={open}
          aria-controls="performance-impact"
          onClick={() => setOpen((value) => !value)}
        >
          {open ? 'Hide' : 'Open'}
        </button>
      </div>
      {open ? (
        <div id="performance-impact">
          <PerformancePanel />
        </div>
      ) : null}
    </section>
  );
}

function PerformancePanel() {
  const [report, setReport] = useState<PerformanceReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [phase, setPhase] = useState<'startup' | 'analysis' | null>(null);
  const [includeStartup, setIncludeStartup] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(
    () => () => {
      void cancelStartupInventory().catch(() => undefined);
    },
    [],
  );

  async function analyze() {
    setBusy(true);
    setError(null);
    try {
      if (includeStartup) {
        setPhase('startup');
        await inspectStartup();
      }
      setPhase('analysis');
      setReport(await inspectPerformance());
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
      setPhase(null);
    }
  }

  return (
    <Panel title="Performance Impact" code="READ ONLY" className="panel--processes">
      <p className="muted">
        This view adds no collector. It explains the existing system and process snapshots, and never
        terminates, disables, or optimizes anything. The analysis is bounded to the retained samples.
      </p>
      <div className="performance__actions">
        <button type="button" disabled={busy} onClick={() => void analyze()}>
          {busy
            ? phase === 'startup'
              ? 'Inspecting startup…'
              : 'Analyzing…'
            : report
              ? 'Analyze again'
              : 'Analyze this PC'}
        </button>
        {phase === 'startup' ? (
          <button type="button" onClick={() => void cancelStartupInventory()}>
            Cancel startup inventory
          </button>
        ) : null}
        <label>
          <input
            type="checkbox"
            checked={includeStartup}
            disabled={busy}
            onChange={(event) => setIncludeStartup(event.target.checked)}
          />
          Include startup correlation (runs the read-only startup inventory)
        </label>
      </div>
      {error ? (
        <p className="banner banner--store" role="alert">
          {error}
        </p>
      ) : null}
      {!report ? (
        <p className="performance__empty">
          Analyze to explain current memory pressure and CPU activity from one retained snapshot. High
          memory use is not automatically a fault; the report separates physical RAM, process working
          sets, private commit and system counters instead of adding them together.
        </p>
      ) : (
        <PerformanceBody report={report} />
      )}
    </Panel>
  );
}

function PerformanceBody({ report }: { report: PerformanceReport }) {
  const memory = report.memory;
  const pressureTone = memory
    ? memory.level === 'critical'
      ? 'crit'
      : memory.level === 'high'
        ? 'warn'
        : 'ok'
    : 'warn';
  const stale = report.sampleAgeMs > 15_000;

  return (
    <>
      <div className="performance__headline">
        <div>
          <span className={`badge badge--${pressureTone}`}>
            {memory ? `${memory.level} memory pressure` : 'memory unavailable'}
          </span>
          <h3>
            {memory
              ? `${formatBytes(memory.usedPhysicalBytes)} of ${formatBytes(memory.totalPhysicalBytes)} physical RAM in use`
              : 'System memory accounting is unavailable'}
          </h3>
        </div>
        <span className="chip">
          {report.sampledAtMs
            ? `process sample ${Math.round(report.sampleAgeMs / 1000)} s old`
            : 'no process sample'}{' '}
          · {report.status.replace('_', ' ')}
        </span>
      </div>
      {memory ? <p className="performance__explanation">{memory.explanation}</p> : null}
      {stale ? (
        <p className="banner banner--store" role="status">
          The process sample is stale. Contributors and startup matches describe that snapshot, not
          this moment.
        </p>
      ) : null}

      {memory ? (
        <section className="performance__block" aria-label="Memory accounting">
          <h3>Memory accounting</h3>
          <div className="process__memory-grid">
            <Stat
              label="Physical"
              value={`${formatBytes(memory.usedPhysicalBytes)} used`}
              hint={`${formatPct(memory.usedPct, 1)} · ${formatBytes(memory.availablePhysicalBytes)} available`}
            />
            <Stat
              label="Commit"
              value={
                memory.commitLimitBytes > 0
                  ? `${formatBytes(memory.committedBytes)} used`
                  : 'unavailable'
              }
              hint={
                memory.commitPct === null
                  ? 'commit limit unavailable'
                  : `${formatPct(memory.commitPct, 1)} of ${formatBytes(memory.commitLimitBytes)}`
              }
            />
            <Stat
              label="Process working sets"
              value={formatBytes(memory.processWorkingSetSumBytes)}
              hint={`${memory.observedProcesses} observed · shared pages repeat`}
            />
            <Stat
              label="Private commit"
              value={formatBytes(memory.processPrivateCommittedSumBytes)}
              hint="commit charge · can exceed RAM"
            />
            <Stat
              label="System cache"
              value={
                memory.systemCacheBytes === null ? 'unavailable' : formatBytes(memory.systemCacheBytes)
              }
              hint="overlaps available and process memory"
            />
            <Stat
              label="Kernel"
              value={
                memory.kernelNonpagedBytes === null
                  ? 'unavailable'
                  : `${formatBytes(memory.kernelNonpagedBytes)} nonpaged`
              }
              hint={
                memory.kernelPagedBytes === null
                  ? 'paged memory unavailable'
                  : `${formatBytes(memory.kernelPagedBytes)} paged`
              }
            />
            <Stat
              label="Not in readable working sets"
              value={
                memory.workingSetNotCoveredBytes === null
                  ? 'not attributable'
                  : formatBytes(memory.workingSetNotCoveredBytes)
              }
              hint="can include cache, kernel and inaccessible processes"
            />
            <Stat
              label="Inaccessible"
              value={memory.inaccessibleProcesses.toLocaleString()}
              hint="counters absent, never zero"
            />
          </div>
          <p className="process__memory-note">
            These counters overlap and are <strong>not additive</strong>. Private commit is not
            physical RAM, and working-set sums count shared pages more than once.
          </p>
          <details className="process__notes">
            <summary>Accounting sources and limits</summary>
            <ul>
              {memory.notes.map((note) => (
                <li key={note}>{note}</li>
              ))}
            </ul>
          </details>
        </section>
      ) : null}

      <section className="performance__block" aria-label="CPU activity">
        <h3>CPU activity</h3>
        <div className="stats-row">
          <Stat
            label="Total now"
            value={report.cpu.totalPct === null ? 'unavailable' : formatPct(report.cpu.totalPct, 1)}
            hint="all cores"
          />
          <Stat
            label="Average"
            value={
              report.cpu.averagePct === null ? 'warming' : formatPct(report.cpu.averagePct, 1)
            }
            hint={`${report.cpu.samples} samples · ${(report.cpu.windowMs / 1000).toFixed(0)} s`}
          />
          <Stat
            label="Sustained"
            value={report.cpu.sustainedProcesses}
            hint="≥1 core for the retained window"
          />
          <Stat
            label="Transient"
            value={report.cpu.transientHighProcesses + report.cpu.repeatedHighProcesses}
            hint="short or repeated highs, not sustained"
          />
        </div>
        <p className="performance__explanation">{report.cpu.explanation}</p>
      </section>

      <section className="performance__block" aria-label="Major process contributors">
        <h3>Major process contributors</h3>
        <p className="muted">
          The top private-commit and working-set contributors from this snapshot. Both columns are
          observations; they are not a physical-RAM partition.
        </p>
        {report.contributors.length === 0 ? (
          <p className="muted">No readable process rows were available.</p>
        ) : (
          <div className="performance__table">
            <table className="process-table">
              <thead>
                <tr>
                  <th scope="col">Process</th>
                  <th scope="col">CPU / core</th>
                  <th scope="col">Private commit</th>
                  <th scope="col">Working set</th>
                  <th scope="col">Private trend</th>
                  <th scope="col">Startup match</th>
                </tr>
              </thead>
              <tbody>
                {report.contributors.map((process) => (
                  <ContributionRow key={`${process.pid}:${process.startedAtMs}`} process={process} />
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <section className="performance__block" aria-label="Startup associations">
        <h3>Startup-associated processes</h3>
        {report.startup.ran ? (
          <>
            <p className="muted">
              {report.startup.itemCount.toLocaleString()} startup entries ·{' '}
              {report.startup.enabledCount.toLocaleString()} enabled/configured ·{' '}
              {report.startup.matchedItems.toLocaleString()} executable-path match(es) in the reused
              sample
              {report.startup.stale ? ' (stale sample)' : ''}
              {report.startup.partial ? ' · partial inventory' : ''}.
            </p>
            <ul className="performance__associations">
              {report.startup.associations.map((association) => (
                <StartupAssociationCard
                  key={`${association.name}:${association.source}`}
                  association={association}
                />
              ))}
            </ul>
            {report.startup.associations.length === 0 ? (
              <p className="muted">
                No startup entry has an executable-path match in this snapshot. That is not proof an
                application is stopped or absent from startup.
              </p>
            ) : null}
            <div className="performance__sources">
              {report.startup.sources.map((source) => (
                <span className="chip" key={source.name}>
                  {source.name}: {source.status} ({source.items})
                </span>
              ))}
            </div>
            <ul className="performance__limits">
              {report.startup.limitations.map((limitation) => (
                <li key={limitation}>{limitation}</li>
              ))}
            </ul>
          </>
        ) : (
          <p className="performance__empty">
            Startup inventory has not run in this dashboard session. Enable the checkbox above and
            analyze again to associate entries with running processes. Without it, a missing
            association means “not checked”, not “not running”.
          </p>
        )}
      </section>

      <section className="performance__block" aria-label="Findings">
        <div className="process__findings-head">
          <h3>Evidence-backed findings</h3>
          <span className="chip">
            {report.rulesEvaluated} rules · {report.sampledAtMs ? 'one snapshot + process history' : 'no sample'}
          </span>
        </div>
        {report.findings.length > 0 ? (
          <ul className="findings">
            {report.findings.map((finding) => (
              <FindingCard key={`${finding.ruleId}-${finding.title}`} finding={finding} />
            ))}
          </ul>
        ) : (
          <p className="muted">
            {report.status === 'warming_up'
              ? 'Not enough contiguous telemetry for a pressure finding. Absence of a finding is not evidence that memory or CPU use is healthy.'
              : 'No pressure, trend, attribution or startup finding passed its evidence threshold in this snapshot.'}
          </p>
        )}
      </section>

      <details className="process__notes performance__limits-wrap">
        <summary>Analysis limitations ({report.limitations.length})</summary>
        <ul className="performance__limits">
          {report.limitations.map((limitation) => (
            <li key={limitation}>{limitation}</li>
          ))}
        </ul>
      </details>
    </>
  );
}

function ContributionRow({ process }: { process: ProcessContribution }) {
  return (
    <tr>
      <td>
        <span className="process-table__name">{process.name}</span>
        <span className="process-table__pid">
          PID {process.pid} · start identity {process.startedAtMs > 0 ? process.startedAtMs : 'unknown'}
        </span>
      </td>
      <td>{process.cpuOneCorePct === null ? 'unavailable' : formatPct(process.cpuOneCorePct, 1)}</td>
      <td>
        {process.privateCommittedBytes === null
          ? 'unavailable'
          : `${formatBytes(process.privateCommittedBytes)}${process.shareOfPrivateSumPct === null ? '' : ` · ${process.shareOfPrivateSumPct.toFixed(1)}%`}`}
      </td>
      <td>
        {process.workingSetBytes === null
          ? 'unavailable'
          : `${formatBytes(process.workingSetBytes)}${process.shareOfWorkingSumPct === null ? '' : ` · ${process.shareOfWorkingSumPct.toFixed(1)}%`}`}
      </td>
      <td>
        {process.privateTrend
          ? `${TREND_LABEL[process.privateTrend.direction]} ${
              process.privateTrend.changeBytes >= 0 ? '+' : '−'
            }${formatBytes(Math.abs(process.privateTrend.changeBytes))} over ${Math.round(
              process.privateTrend.spanMs / 1000,
            )} s`
          : `no window (${process.historySamples} sample${process.historySamples === 1 ? '' : 's'})`}
      </td>
      <td>{process.startupItem ?? '—'}</td>
    </tr>
  );
}

function StartupAssociationCard({ association }: { association: StartupAssociation }) {
  const status =
    association.enabled === null ? 'unknown' : association.enabled ? 'enabled' : 'disabled';
  return (
    <li className="performance__association">
      <div className="performance__association-head">
        <strong>{association.name}</strong>
        <span className="chip">{status}</span>
      </div>
      <p className="muted muted--xs">
        {association.source} · {association.mechanism}
      </p>
      {association.command ? (
        <p className="performance__command">{association.command}</p>
      ) : null}
      <ul>
        {association.matches.map((match) => (
          <li key={`${match.pid}:${match.startedAtMs}`}>
            {match.name} (PID {match.pid}) · {match.cpuOneCorePct === null ? 'CPU unavailable' : formatPct(match.cpuOneCorePct, 1)} / core ·{' '}
            {match.privateCommittedBytes === null
              ? 'private commit unavailable'
              : `${formatBytes(match.privateCommittedBytes)} private`}{' '}
            · {match.confidence} confidence · {match.basis}
          </li>
        ))}
      </ul>
    </li>
  );
}
