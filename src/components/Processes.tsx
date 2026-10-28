import { useState } from 'react';

import { ValueSparkline } from './charts';
import { FindingCard } from './Diagnostics';
import { Panel, Stat } from './Panel';
import { formatBytes, formatInterval, formatMicros, formatPct } from '../lib/format';
import type { ProcessDashboard, ProcessEntry } from '../lib/types';

type Ranking = 'private' | 'working' | 'cpu';

const RANKINGS: { id: Ranking; label: string; hint: string }[] = [
  { id: 'private', label: 'Private commit', hint: 'commit charge, not resident RAM' },
  { id: 'working', label: 'Working set', hint: 'resident physical memory' },
  { id: 'cpu', label: 'CPU', hint: 'percent of one logical core' },
];

const STATUS: Record<ProcessEntry['status'], { label: string; tone: 'ok' | 'warn' | 'crit' }> = {
  running: { label: 'running', tone: 'ok' },
  access_denied: { label: 'access denied', tone: 'warn' },
  exited: { label: 'exited', tone: 'crit' },
  unknown: { label: 'unknown', tone: 'warn' },
};

export function ProcessPanel({ processes }: { processes: ProcessDashboard }) {
  const [ranking, setRanking] = useState<Ranking>('private');
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const accessible = processes.processes.filter(
    (process) => process.workingSetBytes !== null || process.privateCommittedBytes !== null || process.cpuOneCorePct !== null,
  );
  const ranked = [...accessible].sort((a, b) => {
    const left = rankValue(a, ranking);
    const right = rankValue(b, ranking);
    if (left === null && right === null) return a.pid - b.pid;
    if (left === null) return 1;
    if (right === null) return -1;
    return right - left || a.pid - b.pid;
  });
  const shown = ranked.slice(0, 8);
  const unavailable = processes.processes
    .filter((process) => process.status === 'access_denied' || process.status === 'exited')
    .slice(0, 3);
  const selected =
    processes.processes.find((process) => processKey(process) === selectedKey) ??
    shown[0] ??
    unavailable[0] ??
    null;

  return (
    <Panel
      title="Memory Investigator"
      code="PROC"
      className="panel--processes"
      meta={
        <span className="chip">
          {formatInterval(processes.intervalMs)} · read-only
        </span>
      }
    >
      {processes.error ? (
        <p className="banner banner--store" role="status">
          Process data unavailable: {processes.error}
        </p>
      ) : null}

      <div className="process__summary">
        <div>
          <span className="process__eyebrow">System memory accounting</span>
          <p className="process__lead">
            {processes.memory
              ? `${formatBytes(processes.memory.availablePhysicalBytes)} available of ${formatBytes(
                  processes.memory.totalPhysicalBytes,
                )} physical RAM`
              : 'The OS memory breakdown is unavailable on this pass.'}
          </p>
        </div>
        <div className="process__counts">
          <span>{processes.processCount.toLocaleString()} processes</span>
          <span>{processes.observedCount.toLocaleString()} observed</span>
          <span className={processes.deniedCount > 0 ? 'process__warn' : undefined}>
            {processes.deniedCount.toLocaleString()} inaccessible
          </span>
        </div>
      </div>

      {processes.memory ? <MemoryAccounting memory={processes.memory} /> : null}

      <div className="process__layout">
        <section className="process__list" aria-label="Top processes">
          <div className="segmented segmented--process" role="group" aria-label="Rank processes by">
            {RANKINGS.map((option) => (
              <button
                key={option.id}
                type="button"
                className={`segmented__option${ranking === option.id ? ' segmented__option--active' : ''}`}
                aria-pressed={ranking === option.id}
                onClick={() => setRanking(option.id)}
                title={option.hint}
              >
                {option.label}
              </button>
            ))}
          </div>

          {shown.length === 0 ? (
            <p className="muted">
              {processes.report.status === 'warming_up'
                ? 'Waiting for the second process sample before ranking CPU. Memory rankings are available immediately.'
                : 'No accessible process rows were returned.'}
            </p>
          ) : (
            <table className="process-table">
              <thead>
                <tr>
                  <th scope="col">Process</th>
                  <th scope="col">CPU / core</th>
                  <th scope="col">Working set</th>
                  <th scope="col">Private commit</th>
                </tr>
              </thead>
              <tbody>
                {shown.map((process) => {
                  const isSelected = selected !== null && processKey(selected) === processKey(process);
                  return (
                    <tr
                      key={processKey(process)}
                      className={isSelected ? 'process-table__row process-table__row--active' : 'process-table__row'}
                      tabIndex={0}
                      aria-selected={isSelected}
                      onClick={() => setSelectedKey(processKey(process))}
                      onKeyDown={(event) => {
                        if (event.key === 'Enter' || event.key === ' ') {
                          event.preventDefault();
                          setSelectedKey(processKey(process));
                        }
                      }}
                    >
                      <td>
                        <span className="process-table__name">{process.name}</span>
                        <span className="process-table__pid">PID {process.pid}</span>
                      </td>
                      <td>{formatOptionalPct(process.cpuOneCorePct, process)}</td>
                      <td>{formatOptionalBytes(process.workingSetBytes)}</td>
                      <td>{formatOptionalBytes(process.privateCommittedBytes)}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}

          {unavailable.length > 0 ? (
            <p className="muted muted--xs">
              {unavailable.length === 1 ? 'One process is' : `${unavailable.length} processes are`} protected or
              inaccessible; their counters are shown as unavailable, never as zero usage.
            </p>
          ) : null}
        </section>

        {selected ? <ProcessDetail process={selected} /> : null}
      </div>

      <div className="process__findings">
        <div className="process__findings-head">
          <h3>Candidates for investigation</h3>
          <span className="chip">
            {processes.report.rulesEvaluated} rules · {processes.report.samplesAnalyzed} samples
          </span>
        </div>
        {processes.report.findings.length > 0 ? (
          <ul className="findings">
            {processes.report.findings.map((finding) => (
              <FindingCard key={`${finding.ruleId}-${finding.title}`} finding={finding} />
            ))}
          </ul>
        ) : (
          <p className="muted">
            {processes.report.status === 'warming_up'
              ? 'Collecting enough contiguous process history before issuing a candidate. Inaccessible processes remain unavailable, not healthy.'
              : 'No process memory-growth or sustained-CPU candidate passed the evidence rules.'}
          </p>
        )}
      </div>

      <p className="muted muted--xs process__foot">
        Process sampling runs independently every {formatInterval(processes.intervalMs)}; the dashboard still refreshes
        every 2 s. A sleep, stall or clock jump clears the short process history. Collected locally, never persisted.
        {processes.stats.collections > 0
          ? ` Last pass ${formatMicros(processes.stats.lastCollectionMicros)}; tracking ${processes.stats.trackedProcesses} rows.`
          : ''}
      </p>
    </Panel>
  );
}

function MemoryAccounting({ memory }: { memory: NonNullable<ProcessDashboard['memory']> }) {
  const usedPhysical = Math.max(0, memory.totalPhysicalBytes - memory.availablePhysicalBytes);
  const usedPct =
    memory.totalPhysicalBytes > 0 ? (usedPhysical / memory.totalPhysicalBytes) * 100 : null;

  return (
    <div className="process__memory">
      <div className="process__memory-grid">
        <Stat
          label="Physical"
          value={`${formatBytes(usedPhysical)} used`}
          hint={`${usedPct === null ? 'ratio unavailable' : `${formatPct(usedPct, 1)} in use`} · ${formatBytes(
            memory.availablePhysicalBytes,
          )} available`}
        />
        <Stat
          label="Process working sets"
          value={formatBytes(memory.processWorkingSetSumBytes)}
          hint={`${memory.observedProcesses} observed · overlaps shared pages`}
        />
        <Stat
          label="Private commit"
          value={formatBytes(memory.processPrivateCommittedSumBytes)}
          hint="commit charge · can exceed RAM"
        />
        <Stat
          label="System cache"
          value={memory.systemCacheBytes === null ? 'unavailable' : formatBytes(memory.systemCacheBytes)}
          hint="overlaps available and process memory"
        />
        <Stat
          label="Kernel"
          value={
            memory.kernelPagedBytes === null || memory.kernelNonpagedBytes === null
              ? 'unavailable'
              : `${formatBytes(memory.kernelNonpagedBytes)} nonpaged`
          }
          hint={
            memory.kernelPagedBytes === null
              ? 'not exposed by this pass'
              : `${formatBytes(memory.kernelPagedBytes)} paged`
          }
        />
        <Stat
          label="Commit"
          value={memory.commitLimitBytes > 0 ? `${formatBytes(memory.committedBytes)} used` : 'unavailable'}
          hint={memory.commitLimitBytes > 0 ? `of ${formatBytes(memory.commitLimitBytes)} limit` : 'no commit data'}
        />
      </div>
      <p className="process__memory-note">
        These counters overlap; they are <strong>not additive</strong> and do not form a partition of RAM. Compression:{' '}
        {memory.compressedBytes === null ? 'not exposed by the selected APIs' : formatBytes(memory.compressedBytes)}.
      </p>
      <details className="process__notes">
        <summary>Where these numbers come from</summary>
        <p>{memory.source}</p>
        <ul>
          {memory.notes.map((note) => (
            <li key={note}>{note}</li>
          ))}
        </ul>
      </details>
    </div>
  );
}

function ProcessDetail({ process }: { process: ProcessEntry }) {
  const status = STATUS[process.status];
  const memoryHistory = process.history
    .filter((point) => point.privateCommittedBytes !== null)
    .map((point) => (point.privateCommittedBytes as number) / (1024 * 1024));
  const cpuHistory = process.history
    .filter((point) => point.cpuOneCorePct !== null)
    .map((point) => point.cpuOneCorePct as number);

  return (
    <aside className="process-detail" aria-label={`${process.name} detail`}>
      <div className="process-detail__head">
        <div>
          <h3 className="process-detail__name">{process.name}</h3>
          <span className="process-detail__meta">
            PID {process.pid} · start identity {process.startedAtMs > 0 ? formatStart(process.startedAtMs) : 'unavailable'}
          </span>
        </div>
        <span className={`badge badge--${status.tone}`}>{status.label}</span>
      </div>

      <div className="process-detail__stats">
        <Stat
          label="CPU / one core"
          value={formatOptionalPct(process.cpuOneCorePct, process)}
          hint={
            process.cpuTotalPct === null
              ? process.accessNote?.includes('CPU baseline pending')
                ? 'second sample required'
                : 'unavailable'
              : `${formatPct(process.cpuTotalPct, 1)} of all cores`
          }
        />
        <Stat
          label="Working set"
          value={formatOptionalBytes(process.workingSetBytes)}
          hint="resident physical"
        />
        <Stat
          label="Private commit"
          value={formatOptionalBytes(process.privateCommittedBytes)}
          hint="commit charge, not RAM"
        />
        <Stat label="Access" value={process.access} hint={process.accessNote ?? 'all queried counters readable'} />
      </div>

      <div className="process-detail__chart">
        <span className="spark__label">Private commit · last {process.history.length} samples</span>
        <ValueSparkline points={memoryHistory} tone="ok" label={`${process.name} private commit history`} />
      </div>
      <div className="process-detail__chart">
        <span className="spark__label">CPU · one logical core · local scale</span>
        <ValueSparkline
          points={cpuHistory}
          tone={(cpuHistory.at(-1) ?? 0) >= 100 ? 'warn' : 'ok'}
          label={`${process.name} CPU history`}
        />
      </div>

      <p className="muted muted--xs">
        Source: {process.source}. Working set is resident physical memory; private commit is commit charge and is not a
        subset of physical RAM. History is short and bounded; it resets at a sampling gap.
      </p>
    </aside>
  );
}

function rankValue(process: ProcessEntry, ranking: Ranking): number | null {
  if (ranking === 'cpu') return process.cpuOneCorePct;
  if (ranking === 'working') return process.workingSetBytes;
  return process.privateCommittedBytes;
}

function formatOptionalBytes(value: number | null): string {
  return value === null ? 'unavailable' : formatBytes(value);
}

function formatOptionalPct(value: number | null, process: ProcessEntry): string {
  if (value === null) {
    return process.accessNote?.includes('CPU baseline pending') ? 'warming' : 'unavailable';
  }
  return formatPct(value, 1);
}

function formatStart(ms: number): string {
  return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

function processKey(process: ProcessEntry): string {
  return `${process.pid}:${process.startedAtMs}`;
}
