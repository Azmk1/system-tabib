import { useEffect, useState } from 'react';
import { cancelStartupInventory, inspectStartup } from '../lib/api';
import { formatBytes, formatPct } from '../lib/format';
import type { StartupItem, StartupReport } from '../lib/types';
import { Panel } from './Panel';

type Category = 'applications' | 'tasks' | 'services' | 'processes';
type Status = 'enabled' | 'disabled' | 'unknown';

const PAGE_SIZE = 40;

export function StartupSection() {
  const [open, setOpen] = useState(false);
  return (
    <section className="process-section" aria-label="Startup and background apps">
      <div className="process-gate">
        <div className="process-gate__copy">
          <span className="process-gate__eyebrow">Startup &amp; Background Apps</span>
          <p className="process-gate__summary">On-demand inventory · read-only · no automatic changes</p>
        </div>
        <button
          type="button"
          className="process-gate__toggle"
          aria-expanded={open}
          aria-controls="startup-inventory"
          onClick={() => setOpen((value) => !value)}
        >
          {open ? 'Hide' : 'Open'}
        </button>
      </div>
      {open ? (
        <div id="startup-inventory">
          <StartupPanel />
        </div>
      ) : null}
    </section>
  );
}

function StartupPanel() {
  const [report, setReport] = useState<StartupReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [category, setCategory] = useState<Category>('applications');
  const [query, setQuery] = useState('');
  const [sort, setSort] = useState('name');
  const [status, setStatus] = useState<'all' | Status>('all');
  const [page, setPage] = useState(0);

  useEffect(() => () => { void cancelStartupInventory().catch(() => undefined); }, []);

  async function refresh() {
    setBusy(true);
    setError(null);
    try {
      setReport(await inspectStartup());
      setPage(0);
    } catch (cause) {
      setError(String(cause));
    } finally {
      setBusy(false);
    }
  }

  const needle = query.toLocaleLowerCase();
  const allItems = report?.items ?? [];
  const items = allItems
    .filter((item) => item.category === category)
    .filter((item) => status === 'all' || itemStatus(item) === status)
    .filter((item) =>
      `${item.name} ${item.source} ${item.command ?? ''} ${item.mechanism}`
        .toLocaleLowerCase()
        .includes(needle),
    )
    .sort((a, b) => {
      if (sort === 'source') return a.source.localeCompare(b.source);
      if (sort === 'status') return itemStatus(a).localeCompare(itemStatus(b)) || a.name.localeCompare(b.name);
      if (sort === 'running') return Number(b.runningPids.length > 0) - Number(a.runningPids.length > 0) || a.name.localeCompare(b.name);
      return a.name.localeCompare(b.name);
    });
  const processes = (report?.processes ?? [])
    .filter((row) =>
      `${row.name} ${row.pid} ${row.executable ?? ''}`.toLocaleLowerCase().includes(needle),
    )
    .sort((a, b) => {
      if (sort === 'cpu') return (b.cpuOneCorePct ?? -1) - (a.cpuOneCorePct ?? -1);
      if (sort === 'memory') return (b.privateCommittedBytes ?? -1) - (a.privateCommittedBytes ?? -1);
      return a.name.localeCompare(b.name);
    });
  const total = category === 'processes' ? processes.length : items.length;
  const currentPage = Math.min(page, Math.max(0, Math.ceil(total / PAGE_SIZE) - 1));
  const parents = new Map((report?.processes ?? []).map((row) => [row.pid, row]));
  const stale = report !== null && report.sampledAtMs !== 0 && report.sampleAgeMs > 15_000;

  return (
    <Panel title="Startup & Background Apps" code="READ ONLY" className="panel--processes">
      <p className="muted">
        Inventory is collected only on request. This tool never terminates processes, changes
        startup settings, or modifies services. Working set includes shared pages; private commit is
        not resident RAM.
      </p>
      <button type="button" disabled={busy} onClick={() => void refresh()}>
        {busy ? 'Inspecting…' : report ? 'Refresh inventory' : 'Inspect this PC'}
      </button>
      {error ? <p role="alert">{error}</p> : null}
      {report ? (
        <>
          <p className="muted">
            Snapshot {new Date(report.capturedAtMs).toLocaleTimeString()} · process sample{' '}
            {report.sampledAtMs ? `${Math.round(report.sampleAgeMs / 1000)} s old` : 'not yet available'} ·{' '}
            {report.partial ? 'partial' : 'complete within supported sources'} · {report.items.length}{' '}
            entries / {report.processes.length} process rows
          </p>
          {stale ? (
            <p role="status">
              The process sample is {Math.round(report.sampleAgeMs / 1000)} s old. Process rows and
              running matches describe that sample, not the current moment.
            </p>
          ) : null}
          <details open={report.sources.some((source) => source.status !== 'complete')}>
            <summary>Source coverage</summary>
            <ul>
              {report.sources.map((source) => (
                <li key={source.name}>
                  <strong>{source.name}</strong> — {source.status} ({source.items} entries).{' '}
                  {source.detail}
                </li>
              ))}
            </ul>
            <p>
              A source marked partial or unavailable is not evidence that its entries are absent.
              Scheduled tasks are registry-cache evidence only; Task Scheduler was not queried.
            </p>
          </details>
          <details>
            <summary>Visibility and confidence limitations</summary>
            <ul>
              {report.limitations.map((line, index) => (
                <li key={index}>{line}</li>
              ))}
            </ul>
            <p>
              User account names, signatures, service runtime status, task actions and shortcut
              targets are not verified. A missing match is not proof that an application is stopped.
              All sampled processes are shown, not exclusively background processes.
            </p>
          </details>
          <details open>
            <summary>Evidence-backed observations ({report.findings.length})</summary>
            {report.findings.length ? (
              <ul>
                {report.findings.map((line, index) => (
                  <li key={index}>{line}</li>
                ))}
              </ul>
            ) : (
              <p className="muted">
                No observation met the available evidence thresholds. Short-lived processes may be
                missed by five-second samples.
              </p>
            )}
          </details>
          <div className="segmented" role="group" aria-label="Inventory category">
            {(['applications', 'tasks', 'services', 'processes'] as Category[]).map((value) => (
              <button
                key={value}
                type="button"
                className={`segmented__option${category === value ? ' segmented__option--active' : ''}`}
                aria-pressed={category === value}
                onClick={() => {
                  setCategory(value);
                  setSort('name');
                  setStatus('all');
                  setPage(0);
                }}
              >
                {value}
              </button>
            ))}
          </div>
          <label>
            Filter{' '}
            <input
              value={query}
              onChange={(event) => {
                setQuery(event.target.value);
                setPage(0);
              }}
            />
          </label>{' '}
          {category !== 'processes' ? (
            <label>
              State{' '}
              <select
                value={status}
                onChange={(event) => {
                  setStatus(event.target.value as 'all' | Status);
                  setPage(0);
                }}
              >
                <option value="all">All</option>
                <option value="enabled">Enabled / configured</option>
                <option value="disabled">Disabled</option>
                <option value="unknown">Unknown</option>
              </select>
            </label>
          ) : null}{' '}
          <label>
            Sort{' '}
            <select value={sort} onChange={(event) => setSort(event.target.value)}>
              <option value="name">Name</option>
              {category === 'processes' ? (
                <>
                  <option value="cpu">CPU</option>
                  <option value="memory">Private commit</option>
                </>
              ) : (
                <>
                  <option value="source">Source</option>
                  <option value="status">State</option>
                  <option value="running">Running match</option>
                </>
              )}
            </select>
          </label>
          <div style={{ overflowX: 'auto' }}>
            <table className="process-table">
              <thead>
                {category === 'processes' ? (
                  <tr>
                    <th>Process</th>
                    <th>CPU / core</th>
                    <th>Private commit</th>
                    <th>Working set</th>
                    <th>Context</th>
                  </tr>
                ) : (
                  <tr>
                    <th>Name / source</th>
                    <th>Mechanism</th>
                    <th>Enabled</th>
                    <th>Command</th>
                    <th>Evidence / limits</th>
                  </tr>
                )}
              </thead>
              <tbody>
                {category === 'processes'
                  ? processes
                      .slice(currentPage * PAGE_SIZE, (currentPage + 1) * PAGE_SIZE)
                      .map((row) => {
                        const parent = row.parentPid === null ? undefined : parents.get(row.parentPid);
                        const verifiedParent =
                          parent && parent.startedAtMs && row.startedAtMs && parent.startedAtMs <= row.startedAtMs
                            ? parent
                            : undefined;
                        return (
                          <tr key={`${row.pid}-${row.startedAtMs}`}>
                            <td>
                              {row.name}
                              <br />
                              PID {row.pid}
                            </td>
                            <td>{row.cpuOneCorePct === null ? 'unavailable' : formatPct(row.cpuOneCorePct, 1)}</td>
                            <td>
                              {row.privateCommittedBytes === null
                                ? 'unavailable'
                                : formatBytes(row.privateCommittedBytes)}
                            </td>
                            <td>{row.workingSetBytes === null ? 'unavailable' : formatBytes(row.workingSetBytes)}</td>
                            <td>
                              {row.executable ?? 'Path unavailable'}
                              <br />
                              Session {row.sessionId ?? 'unavailable'} · parent{' '}
                              {verifiedParent
                                ? `${verifiedParent.name} (${verifiedParent.pid}, plausible; PID reuse not excluded)`
                                : row.parentPid === null
                                  ? 'unknown'
                                  : `${row.parentPid} (unverified)`}
                              <br />
                              Age{' '}
                              {row.startedAtMs
                                ? `${Math.max(0, Math.floor((report.sampledAtMs - row.startedAtMs) / 1000))} s`
                                : 'unknown'}{' '}
                              · {row.accessNote ?? row.access}
                              {row.history.length ? ` · ${row.history.length} recent samples` : ' · no sustained history'}
                            </td>
                          </tr>
                        );
                      })
                  : items
                      .slice(currentPage * PAGE_SIZE, (currentPage + 1) * PAGE_SIZE)
                      .map((row, index) => (
                        <tr key={`${row.source}-${row.name}-${index}`}>
                          <td>
                            {row.name}
                            <br />
                            {row.source}
                          </td>
                          <td>{row.mechanism}</td>
                          <td>
                            {row.enabled === null ? 'unknown' : row.enabled ? 'enabled / configured' : 'disabled'}
                          </td>
                          <td>{row.command ?? 'unavailable'}</td>
                          <td>
                            {row.evidence}{' '}
                            {row.runningPids.length
                              ? `Running match: PID ${row.runningPids.join(', ')} in the ${Math.round(report.sampleAgeMs / 1000)} s-old sample.`
                              : row.runningKnown
                                ? 'No sampled process has this executable path.'
                                : 'Running state not checked.'}{' '}
                            {row.confidence} confidence. {row.limitation}
                          </td>
                        </tr>
                      ))}
              </tbody>
            </table>
          </div>
          <p>
            <button type="button" disabled={currentPage === 0} onClick={() => setPage(currentPage - 1)}>
              Previous
            </button>{' '}
            {total ? currentPage * PAGE_SIZE + 1 : 0}–{Math.min(total, (currentPage + 1) * PAGE_SIZE)} of{' '}
            {total}{' '}
            <button
              type="button"
              disabled={(currentPage + 1) * PAGE_SIZE >= total}
              onClick={() => setPage(currentPage + 1)}
            >
              Next
            </button>
          </p>
        </>
      ) : null}
    </Panel>
  );
}

function itemStatus(item: StartupItem): Status {
  if (item.enabled === null) return 'unknown';
  return item.enabled ? 'enabled' : 'disabled';
}
