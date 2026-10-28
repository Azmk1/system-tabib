import { LoadingState, OfflineState, TopBar } from './components/Chrome';
import { EnginePanel, IntervalControl } from './components/Controls';
import { FindingsPanel, StatusPanel } from './components/Diagnostics';
import { ProcessPanel } from './components/Processes';
import { CpuPanel, DiskPanel, MemoryPanel } from './components/Telemetry';
import { useMonitor } from './hooks/useMonitor';
import type { DashboardState } from './lib/types';

export default function App() {
  const { state, error, pending, changeInterval } = useMonitor();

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
        />
      )}

      <footer className="footer">
        <span>System Doctor · Phase 1 · local history · read-only</span>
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
}

function Dashboard({ state, error, pending, onChangeInterval }: DashboardProps) {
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
        </aside>
      </div>

      <section className="process-section" aria-label="Process investigation">
        <ProcessPanel processes={state.processes} />
      </section>
    </main>
  );
}
