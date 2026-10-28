import { Panel, Stat } from './Panel';
import { formatBytes, formatDuration, formatInterval, formatMicros } from '../lib/format';
import type { DashboardState } from '../lib/types';

const INTERVALS = [500, 1_000, 2_000, 5_000] as const;

interface IntervalControlProps {
  current: number;
  pending: boolean;
  onChange: (ms: number) => void;
}

export function IntervalControl({ current, pending, onChange }: IntervalControlProps) {
  return (
    <Panel title="Sampling" code="CFG" className="panel--control">
      <p className="control__hint">
        How often the engine reads OS counters. Shorter intervals react faster and cost slightly more. The engine
        clamps to 500 ms – 30 s.
      </p>
      <div className="segmented" role="group" aria-label="Sampling interval">
        {INTERVALS.map((interval) => (
          <button
            key={interval}
            type="button"
            className={`segmented__option${interval === current ? ' segmented__option--active' : ''}`}
            aria-pressed={interval === current}
            disabled={pending}
            onClick={() => onChange(interval)}
          >
            {formatInterval(interval)}
          </button>
        ))}
      </div>
      <p className="control__current">
        Active interval <strong>{formatInterval(current)}</strong>
      </p>
    </Panel>
  );
}

export function EnginePanel({ state }: { state: DashboardState }) {
  const { stats, config, engine, platform, uptimeMs } = state;

  return (
    <Panel title="Engine" code="SYS" className="panel--engine">
      <div className="stats-row">
        <Stat label="Samples" value={stats.samplesCollected} hint={`buffer ${stats.historyLen}/${config.historyCapacity}`} />
        <Stat
          label="Tick cost"
          value={formatMicros(stats.avgSampleMicros)}
          hint={`5-tick avg · peak ${formatMicros(stats.peakSampleMicros)}`}
        />
      </div>
      <div className="stats-row">
        <Stat label="Session" value={formatDuration(uptimeMs)} hint="since app start" />
        <Stat label="Source" value={<span className="stat__value--small">{engine.dataSource}</span>} />
      </div>
      <div className="stats-row">
        <Stat
          label="History"
          value={`${state.store.rows.toLocaleString()} rows`}
          hint={`${formatBytes(state.store.mainDbBytes)} main + ${formatBytes(
            state.store.walBytes,
          )} WAL · ${formatDuration(state.store.retentionMs)} retained`}
        />
        <Stat
          label="Store"
          value={<span className="stat__value--small">{state.store.state}</span>}
          hint={
            state.store.flushCount > 0
              ? `${formatMicros(state.store.avgFlushMicros)} flush avg · ${state.store.dropped} dropped`
              : `${state.store.pending} pending · ${state.store.dropped} dropped`
          }
        />
      </div>
      <dl className="kv">
        <div>
          <dt>Host</dt>
          <dd>{platform.hostName}</dd>
        </div>
        <div>
          <dt>OS</dt>
          <dd>
            {platform.osName} · {platform.kernelVersion}
          </dd>
        </div>
        <div>
          <dt>Engine</dt>
          <dd>
            {engine.name} v{engine.version}
          </dd>
        </div>
      </dl>
      <p className="muted muted--xs">
        Local only. History is a bounded 24-hour SQLite file on this machine. No network access, no telemetry,
        no account.
      </p>
    </Panel>
  );
}
