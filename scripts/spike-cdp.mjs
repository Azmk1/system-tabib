#!/usr/bin/env node
/**
 * Lifecycle-spike helper. Not shipped.
 *
 * The dashboard is only reachable through WebView2's DevTools endpoint:
 *
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9223 \
 *     target/release/system-doctor.exe
 *
 *   node scripts/spike-cdp.mjs --port 9223 --action status
 *   node scripts/spike-cdp.mjs --port 9223 --action quit
 */

import fs from 'node:fs';

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const index = args.indexOf(name);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};

const port = Number(arg('--port', '9223'));
const action = arg('--action', 'status');
const root = arg('--root', '');
const count = Number(arg('--count', '3'));
const planPath = arg('--plan', '');
const operationId = arg('--operation', '');
const cleanupPath = arg('--path', '');
const previewId = arg('--preview', '');
const token = arg('--token', '');
const PURGE_CONSENT_STATEMENT =
  'I understand these selected quarantine entries will be permanently removed and cannot be restored by System Doctor.';

const STORAGE_SECTION = `document.querySelector('section[aria-label="Storage investigation"]')`;
const STORAGE_OPEN = `(() => {
  const button = ${STORAGE_SECTION}?.querySelector('.process-gate__toggle');
  if (!button) return 'missing';
  if (button.getAttribute('aria-expanded') !== 'true') button.click();
  return 'opened';
})()`;

const MEMORY_EXPRESSION = `JSON.stringify({
  url: location.href,
  title: document.title,
  heap: performance.memory ? {
    used: performance.memory.usedJSHeapSize,
    total: performance.memory.totalJSHeapSize,
    limit: performance.memory.jsHeapSizeLimit
  } : null,
  nodes: document.getElementsByTagName('*').length,
  panels: document.querySelectorAll('.panel').length,    processMounted: !!document.querySelector('.panel--processes'),
    processDisplayed: !!document.querySelector('.panel--processes') && getComputedStyle(document.querySelector('.process-section')).display !== 'none',
    processRows: document.querySelectorAll('.process-table tbody tr').length,
  processHeight: Math.round(document.querySelector('.process-section')?.getBoundingClientRect().height ?? 0),
  sparklinePoints: Array.from(document.querySelectorAll('.sparkline__line')).map((path) => (path.getAttribute('d')?.match(/[ML]/g) ?? []).length),
  scrollY: Math.round(window.scrollY),
  scrollHeight: document.documentElement.scrollHeight,
  viewport: [window.innerWidth, window.innerHeight]
})`;

const EXPRESSIONS = {
  quit: `(() => {
    const button = document.querySelector('.topbar__quit');
    if (!button) return 'missing';
    button.click();
    return 'clicked';
  })()`,
  memory: MEMORY_EXPRESSION,
  scrollTop: `(() => { window.scrollTo({ top: 0, behavior: 'instant' }); return 'top'; })()`,
  scrollProcess: `(() => {
    const section = document.querySelector('.process-section');
    if (!section) return 'missing';
    section.scrollIntoView({ block: 'start', behavior: 'instant' });
    return 'scrolled';
  })()`,
  openProcess: `(() => {
    const button = document.querySelector('.process-gate__toggle');
    if (!button) return 'missing';
    if (button.getAttribute('aria-expanded') !== 'true') button.click();
    return 'opened';
  })()`,
  closeProcess: `(() => {
    const button = document.querySelector('.process-gate__toggle');
    if (!button) return 'missing';
    if (button.getAttribute('aria-expanded') === 'true') button.click();
    return 'closed';
  })()`,
  hideProcess: `(() => {
    const section = document.querySelector('.process-section');
    if (!section) return 'missing';
    section.style.display = 'none';
    return 'hidden';
  })()`,
  showProcess: `(() => {
    const section = document.querySelector('.process-section');
    if (!section) return 'missing';
    section.style.display = '';
    return 'shown';
  })()`,
  openStorage: STORAGE_OPEN,
  closeStorage: `(() => {
    const button = ${STORAGE_SECTION}?.querySelector('.process-gate__toggle');
    if (!button) return 'missing';
    if (button.getAttribute('aria-expanded') === 'true') button.click();
    return 'closed';
  })()`,
  startStorage: `(async () => {
    ${STORAGE_OPEN}
    await new Promise((resolve) => setTimeout(resolve, 80));
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const input = panel.querySelector('input[aria-label="Folder or drive to scan"]');
    if (!input) return 'missing-input';
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(input, ${JSON.stringify(root)});
    input.dispatchEvent(new Event('input', { bubbles: true }));
    await new Promise((resolve) => setTimeout(resolve, 120));
    const button = Array.from(panel.querySelectorAll('.storage__button')).find((entry) =>
      (entry.textContent ?? '').includes('Start scan'),
    );
    if (!button) return 'missing-button';
    if (button.disabled) return 'disabled';
    button.click();
    return 'started';
  })()`,
  cancelStorage: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const button = Array.from(panel.querySelectorAll('.storage__button')).find((entry) =>
      (entry.textContent ?? '').trim() === 'Cancel',
    );
    if (!button) return 'not-running';
    button.click();
    return 'cancelled';
  })()`,
  storageSelect: `(async () => {
    ${STORAGE_OPEN}
    await new Promise((resolve) => setTimeout(resolve, 120));
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const boxes = Array.from(panel.querySelectorAll('.storage__select')).slice(0, ${count});
    for (const box of boxes) {
      if (!box.disabled && !box.checked) box.click();
    }
    await new Promise((resolve) => setTimeout(resolve, 350));
    return String(boxes.length);
  })()`,
  storageClear: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const button = Array.from(panel.querySelectorAll('.storage__button')).find((entry) =>
      (entry.textContent ?? '').trim() === 'Clear selection',
    );
    if (!button) return 'missing';
    button.click();
    return 'cleared';
  })()`,
  storageRevalidate: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const button = Array.from(panel.querySelectorAll('.storage__button')).find((entry) =>
      (entry.textContent ?? '').includes('Revalidate selected'),
    );
    if (!button) return 'missing';
    if (button.disabled) return 'disabled';
    button.click();
    return 'clicked';
  })()`,
  storageExport: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const button = Array.from(panel.querySelectorAll('.storage__button')).find((entry) =>
      (entry.textContent ?? '').trim() === 'Export plan',
    );
    if (!button) return 'missing';
    if (button.disabled) return 'disabled';
    button.click();
    return 'clicked';
  })()`,
  storagePlan: `JSON.stringify((() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return { mounted: false };
    const text = (selector) => (panel.querySelector(selector)?.innerText ?? '').replace(/\\s+/g, ' ').trim();
    return {
      mounted: true,
      selected: text('.storage__plan .storage__count'),
      totals: Array.from(panel.querySelectorAll('.storage__plan-totals .stat')).map((entry) => (entry.innerText ?? '').replace(/\\s+/g, ' ').trim()),
      warnings: Array.from(panel.querySelectorAll('.storage__plan > .storage__issues li')).map((entry) => (entry.innerText ?? '').trim()),
      planRows: Array.from(panel.querySelectorAll('.storage__plan-list li')).map((entry) => (entry.innerText ?? '').replace(/\\s+/g, ' ').trim()),
      exportText: text('.storage__export'),
      error: text('.notify__error'),
      revalidating: Array.from(panel.querySelectorAll('.storage__button')).some((entry) => (entry.textContent ?? '').includes('Revalidating')),
      exported: !!panel.querySelector('.storage__export code'),
      validation: text('.storage__validation-result')
    };
  })())`,
  storageRaw: `window.__TAURI_INTERNALS__.invoke('storage_scan_status').then((state) => JSON.stringify(state))`,
  storageProgress: `JSON.stringify((() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return { mounted: false };
    const text = (selector) => (panel.querySelector(selector)?.textContent ?? '').replace(/\\s+/g, ' ').trim();
    return {
      mounted: true,
      state: text('.panel__meta .chip'),
      running: !!panel.querySelector('.storage__progress'),
      counts: text('.storage__progress-counts'),
      elapsed: text('.storage__progress-row span:last-child'),
      error: text('.notify__error')
    };
  })())`,
  storageStatus: `JSON.stringify((() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return { mounted: false };
    const text = (selector) => (panel.querySelector(selector)?.innerText ?? '').replace(/\\s+/g, ' ').trim();
    return {
      mounted: true,
      stateText: text('.panel__meta .chip'),
      running: !!panel.querySelector('.storage__progress'),
      error: text('.notify__error'),
      coverage: text('.storage__coverage'),
      capacity: text('.storage__capacity-head'),
      stats: Array.from(panel.querySelectorAll('.storage__stats .stat')).map((entry) => (entry.innerText ?? '').replace(/\\s+/g, ' ').trim()),
      categories: Array.from(panel.querySelectorAll('.storage__cat-list li')).map((entry) => (entry.innerText ?? '').replace(/\\s+/g, ' ').trim()),
      folders: Array.from(panel.querySelectorAll('section[aria-label="Largest folders"] .storage__row')).map((entry) => (entry.innerText ?? '').replace(/\\s+/g, ' ').trim()),
      files: Array.from(panel.querySelectorAll('section[aria-label="Largest files"] .storage__file')).map((entry) => (entry.innerText ?? '').replace(/\\s+/g, ' ').trim()),
      candidates: Array.from(panel.querySelectorAll('.storage__candidate')).map((entry) => (entry.querySelector('summary')?.innerText ?? '').replace(/\\s+/g, ' ').trim()),
      candidateCount: panel.querySelectorAll('.storage__candidate').length,
      selectedCount: panel.querySelectorAll('.storage__select:checked').length,
      filters: Array.from(panel.querySelectorAll('.storage__filter')).map((entry) => (entry.innerText ?? '').replace(/\\s+/g, ' ').trim()),
      plan: text('.storage__plan'),
      footer: text('.storage__footer'),
      panelHeight: Math.round(panel.getBoundingClientRect().height)
    };
  })())`,
  cleanupPrepare: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const button = Array.from(panel.querySelectorAll('.storage__button')).find((entry) =>
      (entry.textContent ?? '').includes('Check selected for cleanup'),
    );
    if (!button) return 'missing';
    if (button.disabled) return 'disabled';
    button.scrollIntoView({ block: 'center', behavior: 'instant' });
    button.click();
    return 'clicked';
  })()`,
  cleanupConsent: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const box = panel.querySelector('.storage__cleanup-preview .storage__consent input[type="checkbox"]');
    if (!box) return 'missing';
    if (!box.checked) box.click();
    return box.checked ? 'checked' : 'unchecked';
  })()`,
  cleanupExecute: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const button = Array.from(panel.querySelectorAll('.storage__cleanup-preview .storage__button')).find((entry) =>
      (entry.textContent ?? '').includes('to quarantine'),
    );
    if (!button) return 'missing';
    if (button.disabled) return 'disabled';
    button.click();
    return 'clicked';
  })()`,
  cleanupCancel: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const button = Array.from(panel.querySelectorAll('.storage__button')).find((entry) =>
      (entry.textContent ?? '').includes('Stop cleanup'),
    );
    if (!button) return 'not-running';
    if (button.disabled) return 'disabled';
    button.click();
    return 'clicked';
  })()`,
  cleanupNewestRestorable: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const operation = panel.querySelector('.storage__audit .storage__operation');
    if (!operation) return 'missing';
    operation.open = true;
    return String(Array.from(operation.querySelectorAll('button')).filter((entry) =>
      (entry.textContent ?? '').includes('Restore'),
    ).length);
  })()`,
  cleanupRestorePrompt: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const operations = Array.from(panel.querySelectorAll('.storage__audit .storage__operation'));
    if (operations.length === 0) return 'missing';
    // Operations render newest first. Pick the newest operation that still has
    // a restorable target rather than an older journal entry with leftovers.
    for (let index = 0; index < operations.length; index += 1) {
      operations[index].open = true;
      const button = Array.from(operations[index].querySelectorAll('button')).find((entry) =>
        (entry.textContent ?? '').includes('Restore'),
      );
      if (button) {
        button.click();
        return 'clicked';
      }
    }
    return 'missing';
  })()`,
  cleanupRestoreConfirm: `(() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return 'not-open';
    const button = Array.from(panel.querySelectorAll('.storage__consent--restore .storage__button')).find((entry) =>
      (entry.textContent ?? '').includes('Confirm restore'),
    );
    if (!button) return 'missing';
    button.click();
    return 'clicked';
  })()`,
  cleanupState: `JSON.stringify((() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return { mounted: false };
    const text = (selector) => (panel.querySelector(selector)?.innerText ?? '').replace(/\\s+/g, ' ').trim();
    const preview = panel.querySelector('.storage__cleanup-preview');
    const consent = preview?.querySelector('.storage__consent input[type="checkbox"]');
    const execute = preview
      ? Array.from(preview.querySelectorAll('.storage__button')).find((entry) =>
          (entry.textContent ?? '').includes('to quarantine'),
        )
      : null;
    return {
      mounted: true,
      available: !text('.storage__cleanup > .notify__error').includes('Cleanup is unavailable'),
      preview: !!preview,
      targetCount: preview ? preview.querySelectorAll('.storage__cleanup-targets > li').length : 0,
      selectCount: panel.querySelectorAll('.storage__select').length,
      inputClasses: Array.from(panel.querySelectorAll('input')).map((entry) => entry.className),
      targets: preview
        ? Array.from(preview.querySelectorAll('.storage__cleanup-targets summary')).map((entry) =>
            (entry.innerText ?? '').replace(/\\s+/g, ' ').trim(),
          )
        : [],
      blocked: preview
        ? Array.from(preview.querySelectorAll('.storage__blocked li')).map((entry) =>
            (entry.innerText ?? '').replace(/\\s+/g, ' ').trim(),
          )
        : [],
      warnings: preview
        ? Array.from(preview.querySelectorAll('.storage__issues li')).map((entry) =>
            (entry.innerText ?? '').replace(/\\s+/g, ' ').trim(),
          )
        : [],
      consent: !!consent?.checked,
      executeDisabled: execute ? !!execute.disabled : true,
      active: text('.storage__cleanup-progress'),
      operations: Array.from(panel.querySelectorAll('.storage__operation')).map((entry) => ({
        summary: (entry.querySelector('summary')?.innerText ?? '').replace(/\\s+/g, ' ').trim(),
        targets: Array.from(entry.querySelectorAll('.storage__operation-target')).map((target) =>
          (target.innerText ?? '').replace(/\\s+/g, ' ').trim(),
        ),
        notes: Array.from(entry.querySelectorAll('.storage__operation-body > .storage__hint')).map((note) =>
          (note.innerText ?? '').replace(/\\s+/g, ' ').trim(),
        ),
      })),
      error: text('.notify__error'),
    };
  })())`,
  cleanupRaw: `window.__TAURI_INTERNALS__.invoke('storage_cleanup_status').then((state) => JSON.stringify(state))`,
  quarantineInventory: `window.__TAURI_INTERNALS__.invoke('quarantine_inventory').then((state) => JSON.stringify(state))`,
  inventoryUi: `JSON.stringify((() => {
    const panel = document.getElementById('storage-investigator');
    if (!panel) return { mounted: false };
    const text = (selector) => (panel.querySelector(selector)?.innerText ?? '').replace(/\\s+/g, ' ').trim();
    return {
      mounted: true,
      rows: Array.from(panel.querySelectorAll('.storage__inventory-item')).map((entry) => ({
        status: (entry.querySelector('summary .storage__tag')?.textContent ?? '').trim(),
        name: (entry.querySelector('summary .storage__candidate-name')?.textContent ?? '').trim(),
        detail: (entry.querySelector('.storage__hint')?.textContent ?? '').trim(),
        buttons: Array.from(entry.querySelectorAll('button')).map((button) => (button.textContent ?? '').trim())
      })),
      summary: text('.storage__inventory .storage__cleanup-summary'),
      limitations: text('.storage__inventory .storage__plan-limits'),
      error: text('.notify__error')
    };
  })())`,
  cleanupOperationHtml: `JSON.stringify(Array.from(document.querySelectorAll('.storage__operation')).map((entry) => ({
    open: entry.open,
    buttons: Array.from(entry.querySelectorAll('button')).map((button) => (button.textContent ?? '').trim()),
    html: entry.innerHTML.slice(0, 6000)
  })))`,
  cleanupRestoreRaw: `window.__TAURI_INTERNALS__.invoke('restore_storage_cleanup_target', { operationId: ${JSON.stringify(operationId)}, path: ${JSON.stringify(cleanupPath)}, confirmed: true }).then((value) => JSON.stringify(value))`,
  purgePreviewFromInventory: `(async () => {
    const inventory = await window.__TAURI_INTERNALS__.invoke('quarantine_inventory');
    const selection = inventory.items
      .filter((item) => item.status === 'captured' && !item.purge)
      .map((item) => ({ operationId: item.operationId, path: item.path }));
    return JSON.stringify(
      await window.__TAURI_INTERNALS__.invoke('preview_permanent_purge', { selection }),
    );
  })()`,
  purgeExecuteRaw: `window.__TAURI_INTERNALS__.invoke('execute_permanent_purge', { previewId: ${JSON.stringify(previewId)}, authorizationToken: ${JSON.stringify(token)}, acknowledgement: ${JSON.stringify(PURGE_CONSENT_STATEMENT)}, confirmed: true }).then((value) => JSON.stringify(value))`,
  purgeRaw: `window.__TAURI_INTERNALS__.invoke('purge_status').then((state) => JSON.stringify(state))`,
  status: `JSON.stringify({
    url: location.href,
    title: document.title,
    panels: document.querySelectorAll('.panel').length,
    processMounted: !!document.querySelector('.panel--processes'),
    cores: document.querySelectorAll('.cores__bar').length,
    quitButton: !!document.querySelector('.topbar__quit'),
    engine: (document.querySelector('.panel--engine')?.innerText ?? '').replace(/\\s+/g, ' ').trim(),
    processRows: Array.from(document.querySelectorAll('.process-table tbody tr')).map((row) =>
      Array.from(row.querySelectorAll('td')).map((cell) => (cell.innerText ?? '').replace(/\\s+/g, ' ').trim())
    ),
    processPanel: (document.querySelector('.panel--processes')?.innerText ?? '').replace(/\\s+/g, ' ').trim().slice(0, 2400),
    notificationPanelPresent: !!document.querySelector('.panel--notifications'),
    notificationPanel: (document.querySelector('.panel--notifications')?.innerText ?? '').replace(/\\s+/g, ' ').trim().slice(0, 1600),
    notificationDecisionRows: document.querySelectorAll('.notify__decision').length,
    sparklinePoints: Array.from(document.querySelectorAll('.sparkline__line')).map((path) => (path.getAttribute('d')?.match(/[ML]/g) ?? []).length),
    scrollHeight: document.documentElement.scrollHeight,
    viewport: [window.innerWidth, window.innerHeight]
  })`,
};

async function main() {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
    signal: AbortSignal.timeout(5000),
  });
  if (!response.ok) throw new Error(`devtools endpoint returned ${response.status}`);

  const targets = await response.json();
  const page = targets.find(
    (target) =>
      target.type === 'page' &&
      /^(tauri:|https?:\/\/(localhost|tauri\.localhost))/.test(target.url),
  );
  if (!page) throw new Error(`no app page; targets=${JSON.stringify(targets)}`);

  const socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, { once: true });
    socket.addEventListener('error', () => reject(new Error('websocket error')), { once: true });
  });

  let expression = EXPRESSIONS[action];
  if (action === 'purgeExecuteRaw' && (!previewId || !token)) {
    throw new Error('purgeExecuteRaw requires --preview and --token');
  }
  if (action === 'cleanupRestoreRaw' && (!operationId || !cleanupPath)) {
    throw new Error('cleanupRestoreRaw requires --operation and --path');
  }
  if (action === 'validatePlanFile') {
    if (!planPath) throw new Error('validatePlanFile requires --plan');
    const json = fs.readFileSync(planPath, 'utf8');
    expression = `window.__TAURI_INTERNALS__.invoke('validate_storage_plan', { json: ${JSON.stringify(json)} }).then((value) => JSON.stringify(value))`;
  }
  if (!expression) throw new Error(`unknown action: ${action}`);

  const reply = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('no reply from page')), 5000);
    socket.addEventListener('message', (event) => {
      const message = JSON.parse(event.data);
      if (message.id === 1) {
        clearTimeout(timer);
        resolve(message);
      }
    });
    socket.send(
      JSON.stringify({
        id: 1,
        method: 'Runtime.evaluate',
        params: { expression, returnByValue: true, awaitPromise: true },
      }),
    );
  });

  if (reply.result?.exceptionDetails) {
    const details = reply.result.exceptionDetails;
    throw new Error(details.exception?.description ?? details.text ?? 'page expression failed');
  }
  if (reply.error) throw new Error(JSON.stringify(reply.error));
  console.log(reply.result.result.value);
  socket.close();

  // Give the click a moment to reach the Rust command before the socket closes.
  if (action === 'quit') setTimeout(() => process.exit(0), 400);
}

main().catch((error) => {
  // stdout keeps PowerShell from treating this as a native-command error.
  console.log(JSON.stringify({ error: error.message }));
  process.exit(1);
});
