import { useState } from 'react';

import { LoadingState, OfflineState, TopBar } from './components/Chrome';
import { EnginePanel, IntervalControl } from './components/Controls';
import { FindingsPanel, StatusPanel } from './components/Diagnostics';
import { NotificationPanel } from './components/Notifications';
import { ProcessPanel } from './components/Processes';
import { PerformanceSection } from './components/Performance';
import { InvestigationSection } from './components/Investigation';
import { StorageSection } from './components/Storage';
import { StartupSection } from './components/Startup';
import { CpuPanel, DiskPanel, MemoryPanel } from './components/Telemetry';
import { useMonitor } from './hooks/useMonitor';
import type { DashboardState } from './lib/types';

export default function App() {
  const { state, error, pending, changeInterval, refresh } = useMonitor();

  return (
    <div className="app">
      <TopBar state={state} />

      {state === null ? (
        error ? (
          <OfflineState message={error} />
        ) : (
          <LoadingState />
        )
      ) : (
        <Dashboard
          state={state}
          error={error}
          pending={pending}
          onChangeInterval={changeInterval}
          onRefresh={refresh}
        />
      )}

      <footer className="footer">
        <span>System Doctor · Phase 3C · local history · read-only</span>
        <span>close → tray · quit stops monitoring · no network</span>
      </footer>
    </div>
  );
}

interface DashboardProps {
  state: DashboardState;
  error: string | null;
  pending: boolean;
  onChangeInterval: (ms: number) => void;
  onRefresh: () => Promise<void>;
}

function Dashboard({ state, error, pending, onChangeInterval, onRefresh }: DashboardProps) {
  const { latest, history, report } = state;

  if (!latest) {
    return <LoadingState />;
  }

  const cpuHistory = history.map((point) => point.cpuPct);
  const memoryHistory = history.map((point) => point.memoryPct);

  return (
    <main className="dashboard">
      {error ? (
        <p className="banner" role="status">
          {error} — showing the last successful reading.
        </p>
      ) : null}
      {state.store.state !== 'running' ? (
        <p className="banner banner--store" role="status">
          History {state.store.state}: {state.store.message ?? 'no reason reported'} — live readings continue
          {state.store.dropped > 0 ? `; ${state.store.dropped} samples were not queued` : ''}.
        </p>
      ) : null}

      <div className="dashboard__grid">
        <section className="column column--telemetry" aria-label="Live telemetry">
          <CpuPanel cpu={latest.cpu} cpuHistory={cpuHistory} />
          <MemoryPanel memory={latest.memory} memoryHistory={memoryHistory} />
        </section>

        <section className="column column--system" aria-label="Volumes and engine">
          <DiskPanel disks={latest.disks} />
          <EnginePanel state={state} />
        </section>

        <aside className="column column--diagnosis" aria-label="Diagnosis and settings">
          <StatusPanel report={report} />
          <FindingsPanel report={report} />
          <IntervalControl
            current={state.config.intervalMs}
            pending={pending}
            onChange={onChangeInterval}
          />
          <NotificationPanel notifications={state.notifications} onRefresh={onRefresh} />
        </aside>
      </div>

      <ProcessSection processes={state.processes} />
      <InvestigationSection investigation={state.investigation} onRefresh={onRefresh} />
      <PerformanceSection />
      <StartupSection />
      <StorageSection
        defaultRoot={
          latest.disks.find((disk) => !disk.removable)?.mountPoint ??
          latest.disks[0]?.mountPoint ??
          'C:\\'
        }
      />
    </main>
  );
}

/**
 * The process view is intentionally conditional. It is useful on demand but
 * costs WebView2 memory whenever it is mounted, even below the fold; keep a
 * compact live summary visible and mount the charts/table only when opened.
 */
function ProcessSection({ processes }: { processes: DashboardState['processes'] }) {
  const [open, setOpen] = useState(false);
  const candidateLabel = processes.error
    ? 'unavailable'
    : processes.report.status === 'warming_up'
      ? 'calibrating'
      : `${processes.report.findings.length} candidate${processes.report.findings.length === 1 ? '' : 's'}`;

  return (
    <section className="process-section" aria-label="Process investigation">
      <div className="process-gate">
        <div className="process-gate__copy">
          <span className="process-gate__eyebrow">Memory Investigator</span>
          <p className="process-gate__summary">
            {processes.processCount.toLocaleString()} processes · {candidateLabel} · 5s read-only
            {processes.error ? ` · ${processes.error}` : ''}
          </p>
        </div>
        <button
          type="button"
          className="process-gate__toggle"
          aria-expanded={open}
          aria-controls="process-investigator"
          onClick={() => setOpen((value) => !value)}
        >
          {open ? 'Hide' : 'Open'}
        </button>
      </div>
      {open ? (
        <div id="process-investigator">
          <ProcessPanel processes={processes} />
        </div>
      ) : null}
    </section>
  );
}
