#!/usr/bin/env node
/**
 * Dev helper: inspects the running System Doctor webview.
 *
 * A Tauri webview cannot be opened in a normal browser (the IPC bridge only
 * exists inside the shell), so the only way to see what the app really rendered
 * is the DevTools protocol. Launch the app with:
 *
 *   WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9223 \
 *     ./target/release/system-doctor.exe
 *
 * then run:
 *
 *   node scripts/inspect-webview.mjs --port 9223 --screenshot artifacts/ui.png
 *
 * Verification only: this script is not part of the shipped application.
 */

import { writeFileSync, mkdirSync } from 'node:fs';
import { dirname } from 'node:path';

const args = process.argv.slice(2);
const argValue = (name, fallback) => {
  const index = args.indexOf(name);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};

const port = Number(argValue('--port', '9223'));
const screenshot = argValue('--screenshot', '');

async function targets() {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
    signal: AbortSignal.timeout(5000),
  });
  if (!response.ok) throw new Error(`devtools endpoint returned ${response.status}`);
  return response.json();
}

async function main() {
  const list = await targets();
  const page = list.find((t) => t.type === 'page' && /^tauri:|localhost/.test(t.url));
  if (!page) {
    console.error('no app page found. targets:', JSON.stringify(list, null, 2));
    process.exitCode = 1;
    return;
  }

  const socket = new WebSocket(page.webSocketDebuggerUrl);
  let nextId = 1;
  const pending = new Map();
  const consoleErrors = [];

  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      socket.send(JSON.stringify({ id, method, params }));
    });

  socket.addEventListener('message', (event) => {
    const message = JSON.parse(event.data);
    if (message.id && pending.has(message.id)) {
      const { resolve, reject } = pending.get(message.id);
      pending.delete(message.id);
      if (message.error) reject(new Error(JSON.stringify(message.error)));
      else resolve(message.result);
      return;
    }
    if (message.method === 'Runtime.consoleAPICalled' && message.params.type === 'error') {
      consoleErrors.push(message.params.args.map((a) => a.value ?? a.description).join(' '));
    }
    if (message.method === 'Runtime.exceptionThrown') {
      consoleErrors.push(message.params.exceptionDetails.text);
    }
  });

  await new Promise((resolve, reject) => {
    socket.addEventListener('open', resolve, { once: true });
    socket.addEventListener('error', reject, { once: true });
  });

  await send('Runtime.enable');
  await send('Page.enable');
  await send('Page.reload', { ignoreCache: true });
  await new Promise((resolve) => setTimeout(resolve, 2500));

  const probe = await send('Runtime.evaluate', {
    expression: `(() => {
      const text = (selector) => document.querySelector(selector)?.innerText.trim() ?? null;
      return JSON.stringify({
        url: location.href,
        title: document.title,
        readyState: document.readyState,
        bodyText: document.body.innerText.replace(/\\n{3,}/g, '\\n\\n').slice(0, 4000),
        panels: document.querySelectorAll('.panel').length,
        findings: document.querySelectorAll('.finding').length,
        disks: document.querySelectorAll('.disk').length,
        coreBars: document.querySelectorAll('.cores__bar').length,
        health: text('.status__score-value'),
        status: text('.status__label'),
        interval: text('.control__current'),
        engine: text('.panel--engine .stat__value'),
        scrollHeight: document.documentElement.scrollHeight,
        viewport: [window.innerWidth, window.innerHeight],
        styleOk: getComputedStyle(document.body).backgroundColor,
      });
    })()`,
    returnByValue: true,
    awaitPromise: true,
  });

  console.log(JSON.stringify(JSON.parse(probe.result.value), null, 2));
  console.log('consoleErrors:', JSON.stringify(consoleErrors, null, 2));

  if (screenshot) {
    const shot = await send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    mkdirSync(dirname(screenshot), { recursive: true });
    writeFileSync(screenshot, Buffer.from(shot.data, 'base64'));
    console.log('screenshot:', screenshot);
  }

  socket.close();
}

main().catch((error) => {
  console.error('inspection failed:', error.message);
  process.exitCode = 1;
});
