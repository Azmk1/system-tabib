import { Panel } from './Panel';
import { formatBytes, formatPct, severityTone } from '../lib/format';
import type { DiagnosticReport, Evidence, Finding, HealthStatus } from '../lib/types';

const STATUS: Record<HealthStatus, { label: string; tone: 'ok' | 'warn' | 'crit'; detail: string }> = {
  warming_up: {
    label: 'CALIBRATING',
    tone: 'warn',
    detail:
      'Not enough contiguous evidence yet. Trend rules stay silent after a gap or restart until a fresh baseline exists.',
  },
  healthy: {
    label: 'ALL SYSTEMS NOMINAL',
    tone: 'ok',
    detail: 'Every rule ran and none found evidence of a problem.',
  },
  attention: {
    label: 'ATTENTION ADVISED',
    tone: 'warn',
    detail: 'At least one rule found sustained evidence. Review the findings below.',
  },
  degraded: {
    label: 'DEGRADED',
    tone: 'crit',
    detail: 'A critical condition was measured. Act on the findings below.',
  },
};

export function StatusPanel({ report }: { report: DiagnosticReport }) {
  const status = STATUS[report.status];
  const critical = report.findings.filter((f) => f.severity === 'critical').length;
  const warnings = report.findings.filter((f) => f.severity === 'warning').length;

  return (
    <Panel title="System Status" code="DX" className="panel--status">
      <div className="status">
        <div className={`status__mark status__mark--${status.tone}`} aria-hidden="true" />
        <div className="status__copy">
          <span className={`status__label status__label--${status.tone}`}>{status.label}</span>
          <p className="status__detail">{status.detail}</p>
        </div>
        <div className="status__score">
          <span className="status__score-value">{report.healthScore}</span>
          <span className="status__score-label">health</span>
        </div>
      </div>
      <div className="status__grid">
        <div className="status__cell">
          <span className="status__cell-value">{report.findings.length}</span>
          <span className="status__cell-label">findings</span>
        </div>
        <div className="status__cell">
          <span className="status__cell-value">{critical}</span>
          <span className="status__cell-label">critical</span>
        </div>
        <div className="status__cell">
          <span className="status__cell-value">{warnings}</span>
          <span className="status__cell-label">warnings</span>
        </div>
        <div className="status__cell">
          <span className="status__cell-value">
            {report.rulesEvaluated}×{report.samplesAnalyzed}
          </span>
          <span className="status__cell-label">rules × samples</span>
        </div>
      </div>
      <p className="status__foot">
        Score = 100 − severity penalties (critical 25, warning 10). Evidence:{' '}
        {report.samplesAnalyzed} contiguous samples over {(report.evidenceSpanMs / 1000).toFixed(0)}s; a
        sampling gap resets the window. Deterministic: identical history always yields an identical score.
      </p>
    </Panel>
  );
}

export function FindingsPanel({ report }: { report: DiagnosticReport }) {
  return (
    <Panel
      title="Diagnostics"
      code={`${report.findings.length}`}
      className="panel--findings"
      meta={<span className="chip">evidence-based</span>}
    >
      {report.findings.length === 0 ? (
        <div className="empty">
          <span className="empty__icon" aria-hidden="true">
            ✓
          </span>
          <p className="empty__title">No findings</p>
          <p className="empty__body">
            {report.status === 'warming_up'
              ? 'Waiting for enough contiguous samples before issuing a verdict.'
              : `All ${report.rulesEvaluated} rules evaluated across ${report.samplesAnalyzed} samples without a sustained condition.`}
          </p>
        </div>
      ) : (
        <ul className="findings">
          {report.findings.map((finding) => (
            <FindingCard key={`${finding.ruleId}-${finding.title}`} finding={finding} />
          ))}
        </ul>
      )}
    </Panel>
  );
}

export function FindingCard({ finding }: { finding: Finding }) {
  const tone = severityTone(finding.severity);

  return (
    <li className={`finding finding--${tone}`}>
      <div className="finding__head">
        <span className={`badge badge--${tone}`}>{finding.severity}</span>
        <h3 className="finding__title">{finding.title}</h3>
      </div>
      <p className="finding__summary">{finding.summary}</p>
      <dl className="evidence">
        {finding.evidence.map((item) => (
          <EvidenceRow key={`${item.metric}-${item.threshold}`} evidence={item} />
        ))}
      </dl>
      {finding.limitations.length > 0 ? (
        <div className="finding__limits">
          <span className="finding__limits-label">What this does not prove</span>
          <ul>
            {finding.limitations.map((limitation) => (
              <li key={limitation}>{limitation}</li>
            ))}
          </ul>
        </div>
      ) : null}
      <div className="finding__tags">
        <span>confidence: {finding.confidence}</span>
        <span>{finding.directMeasurement ? 'direct measurement' : 'windowed trend'}</span>
        <span className="finding__rule">{finding.ruleId}</span>
      </div>
      <details className="finding__action">
        <summary>Recommended action</summary>
        <p>{finding.recommendation}</p>
      </details>
    </li>
  );
}

function EvidenceRow({ evidence }: { evidence: Evidence }) {
  const window = evidence.windowMs ? ` over ${(evidence.windowMs / 1000).toFixed(0)}s` : '';

  return (
    <div className="evidence__row">
      <dt>{evidence.metric}</dt>
      <dd>
        <strong>{formatValue(evidence.observed, evidence.unit)}</strong>
        <span className="evidence__cmp">
          {evidence.comparator} {formatValue(evidence.threshold, evidence.unit)}
        </span>
        {window ? <span className="evidence__window">{window}</span> : null}
        <span className="evidence__source">{evidence.source}</span>
        {evidence.note ? <span className="evidence__note">{evidence.note}</span> : null}
      </dd>
    </div>
  );
}

function formatValue(value: number, unit: string): string {
  if (unit === 'GiB') return formatBytes(value * 1024 ** 3);
  if (unit === '%') return formatPct(value, 1);
  return `${value} ${unit}`.trim();
}
