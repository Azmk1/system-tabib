#!/usr/bin/env node
/**
 * Persistence acceptance for bounded investigation summaries. Not shipped.
 *
 * Every case runs against one isolated LOCALAPPDATA/WebView2 profile. The host
 * is only ever stopped through its own Quit command; this script never
 * terminates a process. A corrupt or oversized history is written into the
 * isolated SQLite file while the host is stopped, so the recovery path is the
 * real startup path.
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const index = args.indexOf(name);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};
const exe = path.resolve(arg('--exe', 'target/release/system-doctor.exe'));
const port = Number(arg('--port', '9244'));
const outPath = path.resolve(arg('--out', 'artifacts/phase3c-persistence.json'));
const runRoot = path.resolve('artifacts', `phase3c-persistence-${Date.now()}`);
const dataDir = path.join(runRoot, 'LocalAppData');
const webviewDir = path.join(runRoot, 'WebView2');
const dbPath = path.join(dataDir, 'SystemDoctor', 'metrics.db');
const stderrPath = path.join(runRoot, 'app-stderr.log');
fs.mkdirSync(dataDir, { recursive: true });
fs.mkdirSync(webviewDir, { recursive: true });
fs.mkdirSync(path.dirname(outPath), { recursive: true });

const MAX_SAVED_SESSIONS = 12;
const MIN_BASELINE_MS = 20_000;
const MIN_SLOWDOWN_MS = 20_000;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const result = {
  mode: 'phase3c-persistence',
  startedAt: new Date().toISOString(),
  exe,
  dataDir,
  dbPath,
  cases: [],
  failures: [],
  appStarts: [],
  leftRunning: false,
};
let app = null;
let socket = null;

const caseRecord = (name) => {
  const record = { name, passed: false, details: {}, failures: [] };
  result.cases.push(record);
  return record;
};
const failCase = (record, message) => {
  record.failures.push(message);
  result.failures.push(`${record.name}: ${message}`);
};

function environment() {
  return {
    ...process.env,
    LOCALAPPDATA: dataDir,
    WEBVIEW2_USER_DATA_FOLDER: webviewDir,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  };
}

async function pageTarget() {
  for (let attempt = 0; attempt < 80; attempt += 1) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
        signal: AbortSignal.timeout(1000),
      });
      if (response.ok) {
        const targets = await response.json();
        const page = targets.find((target) => target.type === 'page');
        if (page) return page;
      }
    } catch {
      // not ready yet
    }
    await sleep(400);
  }
  return null;
}

async function connect() {
  if (socket) {
    try { socket.close(); } catch { }
    socket = null;
  }
  const target = await pageTarget();
  if (!target) throw new Error('dashboard page was not reachable');
  socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, { once: true });
    socket.addEventListener('error', () => reject(new Error('CDP websocket failed')), { once: true });
  });
  for (let attempt = 0; attempt < 60; attempt += 1) {
    const bridge = await evaluate(
      "typeof window.__TAURI_INTERNALS__ === 'object' && typeof window.__TAURI_INTERNALS__.invoke === 'function'",
    );
    if (bridge) return true;
    await sleep(400);
  }
  throw new Error('Tauri IPC bridge was not available');
}

let nextId = 1;
async function evaluate(expression) {
  const id = nextId++;
  const reply = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('CDP reply timeout')), 8000);
    const listener = (event) => {
      const message = JSON.parse(event.data);
      if (message.id !== id) return;
      clearTimeout(timer);
      socket.removeEventListener('message', listener);
      resolve(message);
    };
    socket.addEventListener('message', listener);
    socket.send(JSON.stringify({
      id,
      method: 'Runtime.evaluate',
      params: { expression, returnByValue: true, awaitPromise: true },
    }));
  });
  if (reply.result?.exceptionDetails) {
    throw new Error(reply.result.exceptionDetails.exception?.description ?? 'page expression failed');
  }
  return reply.result?.result?.value;
}

async function invoke(command, payload = {}) {
  return evaluate(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)}, ${JSON.stringify(payload)})`);
}

async function launch(label) {
  const fd = fs.openSync(stderrPath, 'a');
  app = spawn(exe, [], { env: environment(), stdio: ['ignore', 'ignore', fd], windowsHide: false });
  app.on('error', () => {});
  result.appStarts.push({ label, pid: app.pid, at: new Date().toISOString() });
  await sleep(1200);
  if (app.exitCode !== null) throw new Error(`host exited during startup (${app.exitCode})`);
  await connect();
  return app.pid;
}

async function waitExit(timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (app && app.exitCode !== null) return true;
    await sleep(200);
  }
  return app ? app.exitCode !== null : true;
}

async function quit(label) {
  const pid = app?.pid ?? null;
  let resolved = false;
  try {
    await invoke('quit_app');
    resolved = true;
  } catch {
    // The transport is allowed to close while the host shuts down.
  }
  const exited = await waitExit(30_000);
  if (socket) {
    try { socket.close(); } catch { }
    socket = null;
  }
  const code = exited ? app.exitCode : null;
  if (exited) app = null;
  result.appStarts.push({ label: `quit:${label}`, pid, attempted: true, resolved, exited, exitCode: code });
  return { attempted: true, resolved, exited, exitCode: code };
}

async function reopen(label) {
  const second = spawn(exe, [], { env: environment(), stdio: 'ignore', windowsHide: true });
  second.on('error', () => {});
  const deadline = Date.now() + 20_000;
  while (second.exitCode === null && Date.now() < deadline) await sleep(200);
  const forwarded = second.exitCode !== null;
  await connect();
  result.appStarts.push({ label, secondPid: second.pid, forwarded, appPid: app.pid });
  return forwarded;
}

async function closeDashboard(pid) {
  return new Promise((resolve) => {
    const child = spawn('powershell.exe', [
      '-NoProfile', '-ExecutionPolicy', 'Bypass',
      '-File', path.resolve('scripts/close-dashboard.ps1'),
      '-ProcessId', String(pid),
    ], { stdio: 'ignore' });
    child.on('exit', (code) => resolve(code === 0));
    child.on('error', () => resolve(false));
  });
}

function openDatabase() {
  return new DatabaseSync(dbPath);
}

function insertSession(db, { id, startedAtMs, updatedAtMs, doc }) {
  db.prepare(
    'INSERT INTO investigation_session (id, started_at_ms, updated_at_ms, doc_json) VALUES (?, ?, ?, ?)',
  ).run(id, startedAtMs, updatedAtMs, JSON.stringify(doc));
}

try {
  // ---- A: an active session survives a dashboard close/reopen, and a repeated
  //         graceful Quit persists the documented interrupted terminal state.
  const active = caseRecord('active survives close/reopen and graceful Quit');
  await launch('a-start');
  const begun = await invoke('start_investigation');
  const activeId = begun?.active?.id ?? null;
  if (begun?.active?.state !== 'recording_baseline' || !activeId) {
    failCase(active, 'investigation did not start in the baseline window');
  }
  await sleep(4000);
  const before = (await invoke('get_dashboard_state'))?.investigation ?? {};
  active.details.activeBefore = before?.active ?? null;

  const closed = await closeDashboard(app.pid);
  await sleep(2000);
  const pagesGone = await (async () => {
    for (let attempt = 0; attempt < 25; attempt += 1) {
      const target = await pageTarget();
      if (!target) return true;
      await sleep(400);
    }
    return false;
  })();
  active.details.dashboardClosed = closed;
  active.details.webviewGoneBeforeReopen = pagesGone;
  if (!closed) failCase(active, 'dashboard did not accept the close request');
  if (!pagesGone) failCase(active, 'dashboard webview was still reachable after the close');

  const forwarded = await reopen('a-reopen');
  const after = (await invoke('get_dashboard_state'))?.investigation ?? {};
  active.details.activeAfterReopen = after?.active ?? null;
  active.details.forwarded = forwarded;
  if (!forwarded) failCase(active, 'the single-instance reopen did not forward to the running host');
  if (after?.active?.id !== activeId) {
    failCase(active, `reopened dashboard lost the active session (${after?.active?.id ?? 'none'})`);
  }
  if (after?.active?.state !== 'recording_baseline') {
    failCase(active, `reopened dashboard changed the session state to ${after?.active?.state}`);
  }
  if (!(after?.active?.elapsedMs >= before?.active?.elapsedMs)) {
    failCase(active, 'reopened dashboard rewound the session clock');
  }

  const quitA = await quit('a-active');
  active.details.quit = quitA;
  if (!quitA.exited) failCase(active, 'graceful Quit did not exit the host');
  if (quitA.exited && quitA.exitCode !== 0) failCase(active, `graceful Quit exited with ${quitA.exitCode}`);

  await launch('a-restart');
  const reloaded = (await invoke('get_dashboard_state'))?.investigation ?? {};
  active.details.reloaded = {
    active: reloaded?.active ?? null,
    latest: reloaded?.latest ?? null,
    recent: reloaded?.recent ?? [],
    message: reloaded?.message ?? null,
  };
  if (reloaded?.active !== null) failCase(active, 'a stale active session survived the restart');
  if (reloaded?.latest?.id !== activeId) {
    failCase(active, `restart did not reload the interrupted session (${reloaded?.latest?.id ?? 'none'})`);
  }
  if (reloaded?.latest?.state !== 'interrupted') {
    failCase(active, `restarted session state is ${reloaded?.latest?.state}, expected interrupted`);
  }
  if (!String(reloaded?.latest?.stateReason ?? '').includes('application exited before the investigation ended')) {
    failCase(active, `interrupted reason was not preserved: ${reloaded?.latest?.stateReason}`);
  }
  if (!(reloaded?.recent ?? []).some((entry) => entry.id === activeId)) {
    failCase(active, 'the interrupted session is missing from the recent list');
  }
  const interruptedComparison = reloaded?.latest?.comparison ?? {};
  const claimedDeltas =
    (interruptedComparison.processDeltas?.length ?? 0) +
    (interruptedComparison.appearedProcesses?.length ?? 0) +
    (interruptedComparison.disappearedProcesses?.length ?? 0) +
    (interruptedComparison.churnProcesses?.length ?? 0) +
    (interruptedComparison.sustainedCpuProcesses?.length ?? 0) +
    (interruptedComparison.transientCpuProcesses?.length ?? 0);
  if (claimedDeltas !== 0) {
    failCase(active, 'an interrupted session claimed process comparison evidence');
  }
  const interruptedFindings = reloaded?.latest?.findings ?? [];
  if (interruptedFindings.length !== 1 || interruptedFindings[0]?.ruleId !== 'session.incomplete') {
    failCase(active, 'an interrupted session did not report exactly the documented incomplete finding');
  }
  if ((interruptedFindings[0]?.processes?.length ?? 0) !== 0 ||
      (interruptedFindings[0]?.metrics?.length ?? 0) !== 0) {
    failCase(active, 'the incomplete finding carried evidence it cannot support');
  }
  active.passed = active.failures.length === 0;

  // ---- B: a completed investigation survives a restart with its comparison.
  const completed = caseRecord('completed survives restart');
  const startedB = await invoke('start_investigation');
  if (startedB?.active?.state !== 'recording_baseline') failCase(completed, 'baseline did not start');
  await sleep(MIN_BASELINE_MS + 1500);
  const marked = await invoke('mark_slowdown');
  if (marked?.active?.state !== 'recording_slowdown') {
    failCase(completed, 'mark did not enter the slowdown window');
  }
  await sleep(MIN_SLOWDOWN_MS + 1500);
  const ended = await invoke('end_investigation');
  const saved = ended?.latest ?? null;
  completed.details.saved = saved ? {
    id: saved.id,
    state: saved.state,
    processDeltas: saved.comparison?.processDeltas?.length ?? 0,
    findings: saved.findings?.length ?? 0,
    baselineSamples: saved.baseline?.samples ?? null,
    slowdownSamples: saved.slowdown?.samples ?? null,
  } : null;
  if (!saved) failCase(completed, 'end did not return a saved session');
  if (saved && saved.state !== 'completed') failCase(completed, `final state is ${saved.state}, expected completed`);

  const quitB = await quit('b-completed');
  completed.details.quit = quitB;
  if (!quitB.exited) failCase(completed, 'graceful Quit did not exit the host');

  await launch('b-restart');
  const rewritten = (await invoke('get_dashboard_state'))?.investigation ?? {};
  completed.details.reloaded = rewritten?.latest ? {
    id: rewritten.latest.id,
    state: rewritten.latest.state,
    processDeltas: rewritten.latest.comparison?.processDeltas?.length ?? 0,
    findings: rewritten.latest.findings?.length ?? 0,
  } : null;
  if (rewritten?.latest?.id !== saved?.id) failCase(completed, 'restart did not reload the completed session');
  if (rewritten?.latest?.state !== 'completed') {
    failCase(completed, `reloaded completed state is ${rewritten?.latest?.state}`);
  }
  if ((rewritten?.latest?.comparison?.processDeltas?.length ?? 0) !== (saved?.comparison?.processDeltas?.length ?? -1)) {
    failCase(completed, 'the process comparison changed across the restart');
  }
  if ((rewritten?.latest?.findings?.length ?? 0) !== (saved?.findings?.length ?? -1)) {
    failCase(completed, 'the findings changed across the restart');
  }
  if (!(rewritten?.recent ?? []).some((entry) => entry.id === saved?.id)) {
    failCase(completed, 'the completed session is missing from the recent list');
  }
  completed.passed = completed.failures.length === 0;

  // ---- C: a corrupt summary is counted, skipped, and does not block startup.
  const corrupt = caseRecord('corrupt summary fails safely');
  const quitC = await quit('c-prepare');
  if (!quitC.exited) failCase(corrupt, 'host did not exit before the corrupt row was written');
  completed.details.quitBeforeCorrupt = quitC;
  if (!quitC.exited) throw new Error('refusing to write into a live database');

  {
    const db = openDatabase();
    insertSession(db, {
      id: 'corrupt-persistence',
      startedAtMs: Date.now(),
      updatedAtMs: Date.now() + 60_000,
      doc: '{ this is not a session document',
    });
    db.close();
  }

  await launch('c-corrupt');
  const recovered = (await invoke('get_dashboard_state'))?.investigation ?? {};
  corrupt.details.dashboard = {
    latest: recovered?.latest?.id ?? null,
    recent: (recovered?.recent ?? []).length,
    message: recovered?.message ?? null,
  };
  if (recovered?.latest?.id === 'corrupt-persistence') {
    failCase(corrupt, 'the corrupt summary was served as the latest session');
  }
  if (!String(recovered?.message ?? '').includes('could not be read and was ignored')) {
    failCase(corrupt, `no user-facing note about the ignored summary: ${recovered?.message}`);
  }
  if ((recovered?.recent ?? []).length === 0) {
    failCase(corrupt, 'one corrupt summary hid the valid history');
  }
  if (!app || app.exitCode !== null) failCase(corrupt, 'the host exited on a corrupt summary');
  const quitC2 = await quit('c-corrupt');
  if (!quitC2.exited) failCase(corrupt, 'host did not exit after the corrupt-summary case');
  corrupt.passed = corrupt.failures.length === 0;

  // ---- D: the saved-session history stays bounded after an oversized set.
  const bounded = caseRecord('retention remains bounded');
  {
    const db = openDatabase();
    const source = db.prepare('SELECT doc_json FROM investigation_session WHERE id = ?').get(saved.id);
    if (!source) throw new Error('the completed session was not found for the retention fixture');
    const base = JSON.parse(source.doc_json);
    const now = Date.now();
    for (let index = 0; index < 20; index += 1) {
      const doc = {
        ...base,
        id: `retention-${index}`,
        startedAtMs: now - (20 - index) * 1000,
        updatedAtMs: now + index,
      };
      insertSession(db, {
        id: doc.id,
        startedAtMs: doc.startedAtMs,
        updatedAtMs: doc.updatedAtMs,
        doc,
      });
    }
    bounded.details.rowsBefore = db.prepare('SELECT COUNT(*) AS n FROM investigation_session').get().n;
    db.close();
  }

  await launch('d-retention');
  const trimmed = (await invoke('get_dashboard_state'))?.investigation ?? {};
  const recent = trimmed?.recent ?? [];
  bounded.details.recent = recent.length;
  bounded.details.latest = trimmed?.latest?.id ?? null;
  if (recent.length > MAX_SAVED_SESSIONS) {
    failCase(bounded, `${recent.length} summaries were served, above the ${MAX_SAVED_SESSIONS} bound`);
  }
  if (!String(trimmed?.latest?.id ?? '').startsWith('retention-')) {
    failCase(bounded, 'the newest retained summary was not served first');
  }
  if (new Set(recent.map((entry) => entry.id)).size !== recent.length) {
    failCase(bounded, 'the recent list contained duplicate session ids');
  }
  await sleep(2500);
  const quitD = await quit('d-retention');
  if (!quitD.exited) failCase(bounded, 'host did not exit after the retention case');
  {
    const db = openDatabase();
    bounded.details.rowsAfter = db.prepare('SELECT COUNT(*) AS n FROM investigation_session').get().n;
    db.close();
  }
  if (bounded.details.rowsAfter > MAX_SAVED_SESSIONS) {
    failCase(bounded, `${bounded.details.rowsAfter} rows were stored, above the ${MAX_SAVED_SESSIONS} bound`);
  }
  bounded.passed = bounded.failures.length === 0;

  result.passed = result.failures.length === 0;
} catch (error) {
  result.failures.push(error instanceof Error ? error.message : String(error));
  result.passed = false;
} finally {
  if (app && app.exitCode === null) {
    try {
      await invoke('quit_app');
    } catch { }
    const exited = await waitExit(20_000);
    if (!exited) {
      result.leftRunning = true;
      result.failures.push(`host pid ${app.pid} was left running; it was not terminated`);
      result.passed = false;
    }
  }
  if (socket) {
    try { socket.close(); } catch { }
  }
  result.finishedAt = new Date().toISOString();
  fs.writeFileSync(outPath, JSON.stringify(result, null, 2));
  console.log(JSON.stringify(result, null, 2));
  process.exit(result.passed ? 0 : 1);
}
