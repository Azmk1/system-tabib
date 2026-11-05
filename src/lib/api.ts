import { invoke } from '@tauri-apps/api/core';

import type {
  CleanupDashboard,
  CleanupPreview,
  DashboardState,
  ExportedPlan,
  InvestigationDashboard,
  NotificationDashboard,
  PlanValidation,
  PerformanceReport,
  PurgeDashboard,
  PurgePreview,
  QuarantineInventory,
  RevalidationRecord,
  StoragePlan,
  StoragePlanRequest,
  StorageStatus,
  StartupReport,
} from './types';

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

export async function startStorageScan(root: string): Promise<StorageStatus> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<StorageStatus>('start_storage_scan', { root });
}

export async function fetchStorageStatus(): Promise<StorageStatus> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<StorageStatus>('storage_scan_status');
}

export async function cancelStorageScan(): Promise<StorageStatus> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<StorageStatus>('cancel_storage_scan');
}

export async function previewStoragePlan(request: StoragePlanRequest): Promise<StoragePlan> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<StoragePlan>('preview_storage_plan', { request });
}

export async function exportStoragePlan(request: StoragePlanRequest): Promise<ExportedPlan> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<ExportedPlan>('export_storage_plan', { request });
}

export async function validateStoragePlan(json: string): Promise<PlanValidation> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<PlanValidation>('validate_storage_plan', { json });
}

export async function revalidateStorageCandidates(
  paths: string[],
): Promise<RevalidationRecord[]> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<RevalidationRecord[]>('revalidate_storage_candidates', { paths });
}

export async function previewStorageCleanup(paths: string[]): Promise<CleanupPreview> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<CleanupPreview>('preview_storage_cleanup', { paths });
}

export async function executeStorageCleanup(
  previewId: string,
  confirmed: boolean,
): Promise<CleanupDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<CleanupDashboard>('execute_storage_cleanup', { previewId, confirmed });
}

export async function fetchCleanupStatus(): Promise<CleanupDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<CleanupDashboard>('storage_cleanup_status');
}

export async function cancelStorageCleanup(): Promise<CleanupDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<CleanupDashboard>('cancel_storage_cleanup');
}

export async function fetchQuarantineInventory(): Promise<QuarantineInventory> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<QuarantineInventory>('quarantine_inventory');
}

export async function restoreStorageCleanupTarget(
  operationId: string,
  path: string,
  confirmed: boolean,
): Promise<CleanupDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<CleanupDashboard>('restore_storage_cleanup_target', {
    operationId,
    path,
    confirmed,
  });
}

export async function previewPermanentPurge(
  selection: { operationId: string; path: string }[],
): Promise<PurgePreview> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<PurgePreview>('preview_permanent_purge', { selection });
}

export async function executePermanentPurge(
  previewId: string,
  authorizationToken: string,
  acknowledgement: string,
  confirmed: boolean,
): Promise<PurgeDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<PurgeDashboard>('execute_permanent_purge', {
    previewId,
    authorizationToken,
    acknowledgement,
    confirmed,
  });
}

export async function fetchPurgeStatus(): Promise<PurgeDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<PurgeDashboard>('purge_status');
}

export async function cancelPermanentPurge(): Promise<PurgeDashboard> {
  if (!isDesktopShell()) {
    throw new EngineUnavailableError('The diagnostic engine is not available in a browser.');
  }
  return invoke<PurgeDashboard>('cancel_purge');
}

export async function inspectStartup(): Promise<StartupReport> {
  if (!isDesktopShell()) throw new EngineUnavailableError('Desktop shell required.');
  return invoke<StartupReport>('inspect_startup');
}
export async function cancelStartupInventory(): Promise<void> {
  if (isDesktopShell()) await invoke('cancel_startup_inventory');
}

export async function inspectPerformance(): Promise<PerformanceReport> {
  if (!isDesktopShell()) throw new EngineUnavailableError('Desktop shell required.');
  return invoke<PerformanceReport>('inspect_performance');
}


export async function startInvestigation(): Promise<InvestigationDashboard> {
  if (!isDesktopShell()) throw new EngineUnavailableError('Desktop shell required.');
  return invoke<InvestigationDashboard>('start_investigation');
}

export async function markSlowdown(): Promise<InvestigationDashboard> {
  if (!isDesktopShell()) throw new EngineUnavailableError('Desktop shell required.');
  return invoke<InvestigationDashboard>('mark_slowdown');
}

export async function endInvestigation(): Promise<InvestigationDashboard> {
  if (!isDesktopShell()) throw new EngineUnavailableError('Desktop shell required.');
  return invoke<InvestigationDashboard>('end_investigation');
}

export async function cancelInvestigation(): Promise<InvestigationDashboard> {
  if (!isDesktopShell()) throw new EngineUnavailableError('Desktop shell required.');
  return invoke<InvestigationDashboard>('cancel_investigation');
}
