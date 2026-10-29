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
/**
 * The first sample lands one interval after the engine starts. Keep the
 * presentation cadence at 2 s once data is flowing, but do not make the user
 * wait a full presentation tick to see that first reading.
 */
const INITIAL_RETRY_MS = 150;
/** Bound the fast retry so a stalled engine falls back to the normal cadence. */
const INITIAL_RETRY_LIMIT = 20;

export interface MonitorHook {
  state: DashboardState | null;
  error: string | null;
  pending: boolean;
  changeInterval: (ms: number) => void;
  refresh: () => Promise<void>;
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
    let firstSampleRetries = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const schedule = (awaitingFirstSample = false) => {
      if (stopped) return;
      const sampling = intervalRef.current > 0 ? intervalRef.current : FALLBACK_INTERVAL_MS;
      const visibleCadence = Math.max(UI_REFRESH_MS, sampling);
      const hidden = typeof document !== 'undefined' && document.visibilityState === 'hidden';
      const delay = awaitingFirstSample && !hidden ? INITIAL_RETRY_MS : hidden ? Math.max(HIDDEN_POLL_MS, visibleCadence) : visibleCadence;
      timer = setTimeout(tick, delay);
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
        const awaiting = next.latest === null && firstSampleRetries < INITIAL_RETRY_LIMIT;
        firstSampleRetries = next.latest === null ? firstSampleRetries + 1 : 0;
        if (!stopped) schedule(awaiting);
      } catch (err) {
        if (stopped) return;
        setError(err instanceof Error ? err.message : String(err));
        if (!stopped) schedule();
      } finally {
        inFlight = false;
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

  const refresh = useCallback(async () => {
    try {
      const next = await fetchDashboard();
      setState(next);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  return { state, error, pending, changeInterval, refresh };
}
