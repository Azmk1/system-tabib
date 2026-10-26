import { useCallback, useEffect, useRef, useState } from 'react';

import { fetchDashboard, setSamplingInterval } from '../lib/api';
import type { DashboardState } from '../lib/types';

const FALLBACK_INTERVAL_MS = 1_000;
const HIDDEN_POLL_MS = 2_000;
/**
 * Presentation cadence, deliberately slower than the sampler. The engine still
 * collects and diagnoses at 1 s; rerendering the whole dashboard on every tick
 * was the largest avoidable foreground cost in the spike.
 */
const UI_REFRESH_MS = 2_000;

export interface MonitorHook {
  state: DashboardState | null;
  error: string | null;
  pending: boolean;
  changeInterval: (ms: number) => void;
}

/**
 * Polls the engine once per sampling interval.
 *
 * One request is in flight at a time, the next tick is scheduled only after the
 * previous one settles, and nothing touches state after unmount. While the window
 * is hidden the cadence drops to a slow poll: a minimised dashboard should not
 * cost anything.
 */
export function useMonitor(): MonitorHook {
  const [state, setState] = useState<DashboardState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const intervalRef = useRef(FALLBACK_INTERVAL_MS);

  useEffect(() => {
    let stopped = false;
    let inFlight = false;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const schedule = () => {
      if (stopped) return;
      const sampling = intervalRef.current > 0 ? intervalRef.current : FALLBACK_INTERVAL_MS;
      const visibleCadence = Math.max(UI_REFRESH_MS, sampling);
      const hidden = typeof document !== 'undefined' && document.visibilityState === 'hidden';
      timer = setTimeout(tick, hidden ? Math.max(HIDDEN_POLL_MS, visibleCadence) : visibleCadence);
    };

    const tick = async () => {
      if (stopped || inFlight) return;
      inFlight = true;
      try {
        const next = await fetchDashboard();
        if (stopped) return;
        intervalRef.current = next.config.intervalMs;
        setState(next);
        setError(null);
      } catch (err) {
        if (stopped) return;
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        inFlight = false;
        if (!stopped) schedule();
      }
    };

    const onVisibility = () => {
      if (document.visibilityState !== 'visible') return;
      clearTimeout(timer);
      void tick();
    };

    void tick();
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      stopped = true;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, []);

  const changeInterval = useCallback((ms: number) => {
    setPending(true);
    void (async () => {
      try {
        const applied = await setSamplingInterval(ms);
        intervalRef.current = applied;
        const next = await fetchDashboard();
        setState(next);
        setError(null);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setPending(false);
      }
    })();
  }, []);

  return { state, error, pending, changeInterval };
}
