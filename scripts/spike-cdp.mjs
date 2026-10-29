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

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const index = args.indexOf(name);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};

const port = Number(arg('--port', '9223'));
const action = arg('--action', 'status');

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
        params: { expression: EXPRESSIONS[action], returnByValue: true },
      }),
    );
  });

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
