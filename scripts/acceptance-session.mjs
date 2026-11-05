#!/usr/bin/env node
/**
 * Controlled real-machine acceptance for a slowdown investigation. Not shipped.
 *
 * It launches the release host with an isolated LOCALAPPDATA/WebView2 profile,
 * runs the user workflow through the real Tauri commands, and creates a bounded
 * PowerShell workload (about 192 MiB and one logical core) only after the
 * slowdown is marked. The workload stops through a control file or its bounded
 * natural completion, and the host is only ever stopped through its own Quit
 * command. Nothing is forcibly terminated: a process that survives is recorded
 * as a failure and left untouched.
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const arg = (name, fallback) => {
  const index = args.indexOf(name);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};
const exe = path.resolve(arg('--exe', 'target/release/system-doctor.exe'));
const port = Number(arg('--port', '9240'));
const outPath = path.resolve(arg('--out', 'artifacts/phase3c-session.json'));
const stamp = Date.now();
const runRoot = path.resolve('artifacts', `phase3c-session-${stamp}`);
const dataDir = path.join(runRoot, 'LocalAppData');
const webviewDir = path.join(runRoot, 'WebView2');
fs.mkdirSync(dataDir, { recursive: true });
fs.mkdirSync(webviewDir, { recursive: true });
fs.mkdirSync(path.dirname(outPath), { recursive: true });
const controlPath = path.join(runRoot, 'workload-stop.flag');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const psLiteral = (value) => `'${String(value).replace(/'/g, "''")}'`;

async function waitChildExit(child, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) return true;
    await sleep(200);
  }
  return child.exitCode !== null;
}

const app = spawn(exe, [], {
  env: {
    ...process.env,
    LOCALAPPDATA: dataDir,
    WEBVIEW2_USER_DATA_FOLDER: webviewDir,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  },
  stdio: 'ignore',
  windowsHide: false,
});
app.on('error', () => {});

let workload = null;
let socket = null;
const result = {
  mode: 'phase3c-session',
  startedAt: new Date().toISOString(),
  exe,
  dataDir,
  appPid: app.pid,
  workloadPid: null,
  failures: [],
};

async function page() {
  for (let attempt = 0; attempt < 60; attempt += 1) {
    if (app.exitCode !== null) throw new Error(`app exited early (${app.exitCode})`);
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
        signal: AbortSignal.timeout(1000),
      });
      if (response.ok) {
        const targets = await response.json();
        const pageTarget = targets.find((target) => target.type === 'page');
        if (pageTarget) return pageTarget;
      }
    } catch {
      // not ready yet
    }
    await sleep(500);
  }
  throw new Error('dashboard page was not reachable within 30 s');
}

async function connect() {
  const target = await page();
  socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, { once: true });
    socket.addEventListener('error', () => reject(new Error('CDP websocket failed')), { once: true });
  });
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
  if (reply.error) throw new Error(JSON.stringify(reply.error));
  return reply.result?.result?.value;
}

async function invoke(command, payload = {}) {
  return evaluate(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)}, ${JSON.stringify(payload)})`);
}

async function dashboard() {
  return invoke('get_dashboard_state');
}

async function quit() {
  try {
    await invoke('quit_app');
  } catch {
    // The process is allowed to close the transport as it exits.
  }
  for (let attempt = 0; attempt < 30; attempt += 1) {
    if (app.exitCode !== null) return true;
    await sleep(300);
  }
  return false;
}

try {
  await connect();
  let bridge = false;
  for (let attempt = 0; attempt < 40; attempt += 1) {
    bridge = await evaluate("typeof window.__TAURI_INTERNALS__ === 'object' && typeof window.__TAURI_INTERNALS__.invoke === 'function'");
    if (bridge) break;
    await sleep(500);
  }
  if (!bridge) throw new Error('Tauri IPC bridge was not available in the dashboard page');
  const ready = await dashboard();
  if (!ready?.investigation) throw new Error('dashboard has no investigation state');
  result.store = ready.store;

  await invoke('start_investigation');
  result.baselineStartedAt = new Date().toISOString();
  await sleep(22_000);
  const marked = await invoke('mark_slowdown');
  if (marked?.active?.state !== 'recording_slowdown') {
    throw new Error(`mark did not enter the slowdown window: ${JSON.stringify(marked?.active)}`);
  }
  result.markedAt = new Date().toISOString();

  // The controlled workload starts only after the user-visible mark. It is
  // bounded to 192 MiB and roughly one logical core for 55 seconds, and it also
  // stops when the harness writes the control file. The control file is the
  // cooperative channel; the workload is never signalled or terminated.
  const script = [
    `$stop=${psLiteral(controlPath)};`,
    '$end=(Get-Date).AddSeconds(55);',
    '$buffer=New-Object byte[] 201326592;',
    '$i=0;',
    'while((Get-Date) -lt $end){',
    '$i++;',
    'if(($i % 250000) -eq 0){ if(Test-Path -LiteralPath $stop){ break } }',
    'if(($i % 2000000) -eq 0){ $buffer[0]=1 }',
    '};',
    'Start-Sleep -Milliseconds 200;',
  ].join(' ');
  workload = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
    stdio: 'ignore',
    windowsHide: true,
  });
  result.workloadPid = workload.pid;

  await sleep(27_000);
  const ended = await invoke('end_investigation');
  result.endedAt = new Date().toISOString();
  result.session = ended?.latest ?? null;
  result.endStore = ended?.store ?? null;
  await sleep(3000);
  const session = ended?.latest;
  if (!session) throw new Error('end did not return a saved session');
  if (session.state !== 'completed' && session.state !== 'insufficient') {
    throw new Error(`unexpected final session state ${session.state}`);
  }
  if (session.state !== 'completed') {
    result.failures.push(`expected completed, got ${session.state}`);
  }
  if (!session.comparison?.processDeltas?.length) {
    result.failures.push('no process deltas were available');
  }
  if (session.comparison && session.comparison.availableChangeBytes === null) {
    result.failures.push('available-memory change was unavailable');
  }
  const workloadDelta = session.comparison?.processDeltas?.find(
    (delta) => delta.name.toLowerCase().includes('powershell'),
  );
  result.workloadDelta = workloadDelta ?? null;
  if (!workloadDelta) {
    result.failures.push('controlled PowerShell workload was not among the observed process deltas');
  } else {
    const changed =
      (workloadDelta.privateChangeBytes ?? 0) >= 32 * 1024 * 1024 ||
      (workloadDelta.workingChangeBytes ?? 0) >= 32 * 1024 * 1024 ||
      (workloadDelta.cpuChangeOneCorePct ?? 0) >= 25;
    if (!changed) result.failures.push('the controlled workload changed less than the reporting floor');
  }

  // Inspect the rendered result rather than only the returned document.
  const ui = await evaluate(`(async () => {
    const section = document.querySelector('section[aria-label="Slowdown investigation"]');
    if (!section) return { mounted: false };
    const toggle = section.querySelector('.process-gate__toggle');
    if (toggle && toggle.getAttribute('aria-expanded') !== 'true') toggle.click();
    await new Promise((resolve) => setTimeout(resolve, 500));
    const text = (section.innerText ?? '').replace(/\\s+/g, ' ').trim();
    return {
      mounted: true,
      hasResult: !!section.querySelector('.session-result'),
      hasFindings: section.querySelectorAll('.finding').length,
      hasComparison: text.includes('What changed after you marked the slowdown'),
      text: text.slice(0, 3000),
    };
  })()`);
  result.ui = ui;
  if (!ui?.hasResult) result.failures.push('UI did not render the completed session');
  if (!ui?.hasComparison) result.failures.push('UI did not render the before/after comparison');

  result.quit = await quit();
  if (!result.quit) result.failures.push('app did not exit after quit');
  result.passed = result.failures.length === 0;
} catch (error) {
  result.failures.push(error instanceof Error ? error.message : String(error));
  result.passed = false;
  try {
    result.quit = await quit();
  } catch {
    result.quit = false;
  }
} finally {
  if (socket) socket.close();
  // Cooperative workload stop through the control file. A workload that does
  // not observe it is reported and left to finish its own bounded run.
  if (workload) {
    if (workload.exitCode !== null) {
      result.workload = { pid: workload.pid, completedNaturally: true, leftRunning: false };
    } else {
      const stopWatch = Date.now();
      fs.writeFileSync(controlPath, 'stop');
      const stopped = await waitChildExit(workload, 15_000);
      result.workload = {
        pid: workload.pid,
        stoppedCooperatively: stopped,
        waitedMs: Date.now() - stopWatch,
        leftRunning: !stopped,
      };
      if (!stopped) {
        result.failures.push(
          `controlled workload pid ${workload.pid} did not stop cooperatively; it was left running and no forced termination was attempted`,
        );
      }
    }
  }
  if (app.exitCode === null) {
    result.appLeftRunning = true;
    result.failures.push(
      `owned app process ${app.pid} was still running after quit_app; it was left untouched and no forced termination was attempted`,
    );
  }
  result.passed = result.failures.length === 0;
  result.finishedAt = new Date().toISOString();
  fs.writeFileSync(outPath, JSON.stringify(result, null, 2));
  console.log(JSON.stringify(result, null, 2));
  process.exit(result.passed ? 0 : 1);
}
