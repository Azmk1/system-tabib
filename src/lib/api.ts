import { invoke } from '@tauri-apps/api/core';

import type { DashboardState, NotificationDashboard } from './types';

/**
 * The dashboard talks to the Rust engine through a small set of typed commands.
 * No plugin, filesystem or shell permissions are granted to the webview.
 */

export class EngineUnavailableError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'EngineUnavailableError';
  }
}

/** True only inside the Tauri shell (a plain browser cannot reach the engine). */
export function isDesktopShell(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export async function fetchDashboard(): Promise<DashboardState> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError(
      'The diagnostic engine is only reachable from the desktop shell. Run `npm run dev` inside a Tauri window (npm run tauri dev).',
    );
  }
  return invoke<DashboardState>('get_dashboard_state');
}

/** Explicit quit: stops sampling and exits. Closing the window does not. */
export async function quitApp(): Promise<void> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  await invoke('quit_app');
}

/** Returns the interval the engine actually applied (it clamps). */
export async function setSamplingInterval(intervalMs: number): Promise<number> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<number>('set_sampling_interval', { intervalMs });
}

export async function setNotificationsEnabled(enabled: boolean): Promise<NotificationDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<NotificationDashboard>('set_notifications_enabled', { enabled });
}

export async function snoozeNotifications(minutes: number): Promise<NotificationDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<NotificationDashboard>('snooze_notifications', { minutes });
}

export async function resumeNotifications(): Promise<NotificationDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<NotificationDashboard>('resume_notifications');
}
