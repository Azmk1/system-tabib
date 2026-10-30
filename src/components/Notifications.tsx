import { useState } from 'react';

import {
  resumeNotifications,
  setNotificationsEnabled,
  snoozeNotifications,
} from '../lib/api';
import type {
  NotificationDashboard,
  NotificationDecision,
  NotificationReason,
} from '../lib/types';
import { severityTone } from '../lib/format';
import { Panel } from './Panel';

const REASON: Record<NotificationReason, string> = {
  notifications_disabled: 'Notifications are off',
  not_critical: 'Not critical',
  insufficient_evidence: 'Insufficient evidence',
  stale_finding: 'Observation is stale',
  cooldown_active: '30-minute rule cooldown',
  global_rate_limit: '5-per-hour global limit',
  snoozed: 'Snoozed',
  duplicate_active: 'Finding is already active',
  permission_unavailable: 'Windows permission unavailable',
  delivery_failed: 'Delivery failed',
  persistence_uncertain: 'Notification state is paused',
  submitted_to_windows: 'Submitted to Windows',
};

const PERMISSION: Record<NotificationDashboard['permission'], string> = {
  granted: 'granted',
  denied: 'denied by Windows',
  unavailable: 'unavailable',
};

export function NotificationPanel({
  notifications,
  onRefresh,
}: {
  notifications: NotificationDashboard;
  onRefresh: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const snoozed =
    notifications.snoozedUntilMs !== null && notifications.snoozedUntilMs > Date.now();

  const act = (action: Promise<unknown>) => {
    setBusy(true);
    setError(null);
    void action
      .then(() => onRefresh())
      .catch((reason: unknown) => {
        setError(reason instanceof Error ? reason.message : String(reason));
      })
      .finally(() => setBusy(false));
  };

  return (
    <Panel
      title="Critical Notifications"
      code="NT"
      className="panel--notifications"
      meta={<span className="chip">{notifications.enabled ? 'armed' : 'off'}</span>}
    >
      <div className="notify">
        <div className="notify__row">
          <div>
            <span className="notify__label">Delivery</span>
            <p className="notify__value">
              {notifications.enabled ? 'Critical findings only' : 'Disabled'}
            </p>
          </div>
          <button
            type="button"
            className="notify__toggle"
            disabled={busy || (!notifications.enabled && notifications.permission !== 'granted')}
            aria-pressed={notifications.enabled}
            onClick={() => act(setNotificationsEnabled(!notifications.enabled))}
          >
            {notifications.enabled ? 'Turn off' : 'Turn on'}
          </button>
        </div>

        <p className="notify__status">
          Windows permission: <strong>{PERMISSION[notifications.permission]}</strong>. Submitting a
          notification is not proof that Windows displayed it.
          {notifications.detail ? ` ${notifications.detail}` : ''}
        </p>

        <div className="notify__row notify__row--snooze">
          <div>
            <span className="notify__label">Quiet period</span>
            <p className="notify__value">
              {snoozed
                ? `Until ${formatTime(notifications.snoozedUntilMs)}`
                : 'Not snoozed'}
            </p>
          </div>
          {snoozed ? (
            <button
              type="button"
              className="notify__toggle"
              disabled={busy}
              onClick={() => act(resumeNotifications())}
            >
              Resume
            </button>
          ) : null}
        </div>

        {!snoozed ? (
          <div className="notify__snooze">
            {[15, 60, 240].map((minutes) => (
              <button
                key={minutes}
                type="button"
                className="notify__snooze-button"
                disabled={busy || !notifications.enabled}
                onClick={() => act(snoozeNotifications(minutes))}
              >
                {minutes < 60 ? `${minutes}m` : `${minutes / 60}h`}
              </button>
            ))}
          </div>
        ) : null}

        <p className="notify__hint">
          Critical only · 30 min per rule · {notifications.globalLimit} per rolling hour · no
          sound. Policy runs in Rust; monitoring continues while snoozed.
        </p>
        {error ? (
          <p className="notify__error" role="status">
            {error}
          </p>
        ) : null}

        <div className="notify__decisions">
          <h3 className="notify__decisions-title">Why wasn't I notified?</h3>
          {notifications.decisions.length === 0 ? (
            <p className="notify__empty">
              No critical finding has reached the policy yet.
            </p>
          ) : (
            <ul className="notify__decision-list">
              {notifications.decisions.slice(0, 6).map((decision) => (
                <Decision key={`${decision.key}-${decision.reason}-${decision.decidedAtMs}`} decision={decision} />
              ))}
            </ul>
          )}
          {notifications.decisions.length > 6 ? (
            <p className="notify__more">
              {notifications.decisions.length - 6} earlier decision
              {notifications.decisions.length - 6 === 1 ? '' : 's'} retained in the bounded log.
            </p>
          ) : null}
        </div>
      </div>
    </Panel>
  );
}

function Decision({ decision }: { decision: NotificationDecision }) {
  const tone = severityTone(decision.severity);

  return (
    <li className={`notify__decision notify__decision--${tone}`}>
      <div className="notify__decision-head">
        <span className={`notify__reason notify__reason--${tone}`}>
          {REASON[decision.reason]}
        </span>
        <time className="notify__time" dateTime={new Date(decision.decidedAtMs).toISOString()}>
          {formatTime(decision.decidedAtMs)}
        </time>
      </div>
      <p className="notify__decision-title">{decision.title}</p>
      {decision.detail ? <p className="notify__decision-detail">{decision.detail}</p> : null}
    </li>
  );
}

function formatTime(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return '—';
  return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}
