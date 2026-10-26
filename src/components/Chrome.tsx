import { quitApp } from '../lib/api';
import { formatDuration } from '../lib/format';
import type { DashboardState } from '../lib/types';

const STATUS_TONE: Record<DashboardState['report']['status'], string> = {
  warming_up: 'warn',
  healthy: 'ok',
  attention: 'warn',
  degraded: 'crit',
};

export function TopBar({ state }: { state: DashboardState | null }) {
  const status = state?.report.status ?? 'warming_up';

  return (
    <header className="topbar">
      <div className="brand">
        <span className="brand__mark" aria-hidden="true" />
        <div className="brand__text">
          <h1 className="brand__name">System Doctor</h1>
          <span className="brand__tag">deterministic · local · explainable</span>
        </div>
      </div>
      <div className="topbar__right">
        <span className="chip chip--ghost">{state?.platform.hostName ?? 'establishing link'}</span>
        <span className="chip chip--ghost">
          session {state ? formatDuration(state.uptimeMs) : '—'}
        </span>
        <span className={`status-pill status-pill--${STATUS_TONE[status]}`}>
          <span className="status-pill__dot" aria-hidden="true" />
          {status.replace('_', ' ')}
        </span>
        <button
          className="topbar__quit"
          type="button"
          title="Stop monitoring and exit. Closing the window keeps monitoring in the tray."
          onClick={() => void quitApp()}
        >
          Quit
        </button>
      </div>
    </header>
  );
}

export function LoadingState() {
  return (
    <div className="boot">
      <div className="boot__frame">
        <span className="boot__mark" aria-hidden="true" />
        <p className="boot__title">Establishing link</p>
        <p className="boot__body">Reading OS counters and collecting the first baseline samples…</p>
        <div className="boot__bars" aria-hidden="true">
          {[0, 1, 2, 3, 4].map((i) => (
            <span key={i} style={{ animationDelay: `${i * 120}ms` }} />
          ))}
        </div>
      </div>
    </div>
  );
}

export function OfflineState({ message }: { message: string }) {
  return (
    <div className="boot">
      <div className="boot__frame boot__frame--error">
        <span className="boot__mark boot__mark--error" aria-hidden="true" />
        <p className="boot__title">Engine unreachable</p>
        <p className="boot__body">{message}</p>
        <p className="boot__hint">
          System Doctor never fabricates readings. Without the desktop engine there is nothing honest to display.
        </p>
      </div>
    </div>
  );
}
