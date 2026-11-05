const KIB = 1024;
const MIB = KIB * 1024;
const GIB = MIB * 1024;

export type Tone = 'ok' | 'warn' | 'crit';

// Defensive: a missing or non-numeric field renders as a dash, never "NaN".
const isNumber = (value: number | null): boolean => typeof value === 'number' && Number.isFinite(value);

export function formatBytes(bytes: number | null): string {
  if (bytes === null || !isNumber(bytes)) return '—';
  if (bytes <= 0) return '0 B';
  if (bytes >= GIB) return `${(bytes / GIB).toFixed(1)} GiB`;
  if (bytes >= MIB) return `${(bytes / MIB).toFixed(0)} MiB`;
  return `${Math.max(1, Math.round(bytes / KIB))} KiB`;
}

export function formatPct(value: number | null, digits = 0): string {
  return value === null || !isNumber(value) ? '—' : `${value.toFixed(digits)}%`;
}

export function formatDuration(ms: number): string {
  if (!isNumber(ms)) return '—';
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  if (hours > 0) {
    return `${hours}h ${String(minutes).padStart(2, '0')}m`;
  }
  if (minutes > 0) {
    return `${minutes}m ${String(seconds).padStart(2, '0')}s`;
  }
  return `${seconds}s`;
}

export function formatMicros(micros: number): string {
  if (!isNumber(micros)) return '—';
  if (micros < 1000) return `${micros} µs`;
  return `${(micros / 1000).toFixed(2)} ms`;
}

export function formatInterval(ms: number): string {
  return ms >= 1000 ? `${(ms / 1000).toFixed(ms % 1000 === 0 ? 0 : 1)}s` : `${ms}ms`;
}

/**
 * Presentation tone only — deliberately independent of the diagnostic rule
 * thresholds. Colouring a bar orange is not a diagnosis; the rule engine decides
 * that, with evidence.
 */
export function usageTone(pct: number): Tone {
  if (pct >= 90) return 'crit';
  if (pct >= 75) return 'warn';
  return 'ok';
}

export function severityTone(severity: 'info' | 'warning' | 'critical'): Tone {
  if (severity === 'critical') return 'crit';
  if (severity === 'warning') return 'warn';
  return 'ok';
}
