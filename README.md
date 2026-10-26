# System Doctor

Local-first, deterministic system diagnostics for Windows, macOS and Linux.
It measures, explains, and only changes something you explicitly approved.

No accounts. No cloud. No telemetry. No AI. No network code.

## Status

**Phase 0 — approved with revisions. Phase 1 store/platform increment — complete.**
The design covers the tray-resident monitor, 24-hour local history,
evidence-based diagnosis, security posture, and a consent-gated remediation
pipeline. See [`ARCHITECTURE.md`](ARCHITECTURE.md), [`SAFETY.md`](SAFETY.md),
[`ROADMAP.md`](ROADMAP.md) and [`docs/GOAL.md`](docs/GOAL.md).

A working **prototype** is in this repository: Tauri 2 shell, real CPU/memory/disk
readings, a bounded SQLite 24-hour history, three conservative rules, and a
tray-resident lifecycle. Closing the dashboard destroys its WebView2 processes
and keeps sampling; Quit stops it and flushes the store. The **25 MB/day database
size target is missed** (52–64 MB/day projected) and recorded as such; the 64 MiB
hard cap bounds the file. Process metrics, notifications, security checks and
remediation remain absent. `docs/PROGRESS.md` §2–3 tracks the evidence.

## What works today

- Real CPU (total and per-core), memory, swap and volume readings from OS
  counters, sampled in a dedicated thread with a bounded buffer.
- A tray-resident lifecycle: closing the dashboard destroys its WebView2
  processes (343–433 ms over 20 cycles) while sampling continues; a second launch
  reopens the dashboard; Quit stops monitoring and checkpoints the store.
- SQLite 24-hour history (rusqlite bundled, WAL), 32-row/15-second batches,
  120 k-row and 64 MiB hard limits, retention, restart recovery and a chart read
  from the writer snapshot. Corruption is preserved, not deleted.
- Three conservative sustained-window rules with evidence, confidence and a
  health score. A single spike cannot produce a finding.
- Measured background cost with persistence: 0.103 % of one core, 11.24 MB
  private, zero WebView2 processes; foreground 1.69–1.72 % with 2 s presentation.
- Store latency 243 µs p50 / 441 µs p95 per 32-row batch; queue 64, zero dropped
  in the instrumented run.

Still missing: process metrics, notifications, gap-aware rules, security checks
and any remediation.

## What it will do

- Keep a lightweight tray-resident monitor that survives closing the dashboard,
  without a service or administrator rights.
- Read real OS counters and keep a bounded 24-hour history locally.
- Diagnose from sustained evidence, not single readings, and show the numbers,
  window, source, confidence basis and limits behind every finding.
- Audit security posture read-only and report "unverified" rather than guess.
- Offer a small catalogue of reversible actions, each with a plan, dry run,
  scoped consent, audit record, verification and — where possible — rollback.

## What it will never do

- Run the app itself as administrator, install a service, or start a kernel
  driver. Any future privileged work is a per-action helper, not an ambient admin
  session.
- Disable Defender, the firewall, updates, UAC, Secure Boot or BitLocker.
- Clean the registry, delete arbitrary files, or apply undocumented tweaks.
- Kill processes or change another application's settings without a specific,
  per-target confirmation.
- Collect telemetry, require an account, or contact a server behind your back.

The full constraint list is [`SAFETY.md`](SAFETY.md).

## Try the prototype

Requirements: Rust 1.98 (MSVC), Node 24, MSVC Build Tools 2022, WebView2
(Windows 11 ships it).

```sh
npm install
npm run tauri dev                 # hot-reloading desktop app
npm run tauri build -- --no-bundle # target/release/system-doctor.exe
```

> A bare `cargo build` produces a binary that points at the dev server. Tauri
> embeds the frontend only with the `custom-protocol` feature, which the Tauri CLI
> supplies (ADR-016).

## Checks

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
npm run typecheck
npm run build
```

Measurement harnesses:

```sh
cargo run --release -p doctor-platform --example sampler_bench # tick cost, shutdown
cargo run --release -p doctor-store --example store_bench     # batch latency + growth
cargo run --release -p doctor-store --example store_report -- path/to/metrics.db
powershell -File scripts/measure-app.ps1 -Seconds 20         # process tree CPU / memory
powershell -File scripts/spike-lifecycle.ps1 -Cycles 20      # close / reopen / quit
powershell -File scripts/measure-spike.ps1 -Mode background  # 10-min closed-window budget
node scripts/inspect-webview.mjs --port 9223                 # DOM + screenshot of a live app
```

The spike harness needs the release binary and drives the app through WebView2
DevTools; it is development tooling, not part of the shipped product.

## Layout

```text
crates/doctor-core/       pure domain: metrics, history, deterministic rules
crates/doctor-platform/   OS adapters: SysCollector, real-counter contract tests
crates/doctor-store/      SQLite schema, writer, queue, retention, snapshot
src-tauri/                Tauri shell: tray lifecycle, destroy-on-close, typed IPC
src/                      React 19 + TypeScript dashboard (hand-written CSS)
scripts/                  build, inspection and measurement tooling
```

## Measured footprint (Windows 11, release build)

| Metric | Background (window closed) | Foreground (window open, 2 s UI) |
|---|---|---|
| CPU, one core | **0.103 %** | 1.70 % median (1.688–1.716 %) |
| CPU, total system (12 threads) | 0.0086 % | 0.142 % |
| Private memory | **11.24 MB** | 11.2 MB host / 189–193 MB tree |
| Write I/O | ~157 MB/day (SQLite) | IPC + SQLite; not a disk budget |
| WebView2 processes | **0** | 6 |
| Store flush | 243 µs p50 / 441 µs p95 (32 rows) | 848 µs avg / 1.38 ms peak |
| DB growth | 742 B/row → **~64 MB projected / 24 h** (target 25 MB) | — |
| Close → WebView2 gone | 343–433 ms | — |
| Reopen | 446–654 ms | — |
| Explicit Quit | 531 ms, exit 0 | — |
| Binary | 4.4 MB, frontend 75 kB gzipped | — |

Background measured over 604 s on the committed binary; an earlier 603.8 s store
build measured 0.047 % / 11.86 MB, and both are retained in the record. Foreground
over six 120 s runs (three at 1 s UI, three at 2 s UI), at a 1 s sample interval on
an i5-10500H, Balanced power plan. The 2 s presentation runs are the shipped
configuration. The old 1 s spike's single 3.05 % run was not reproduced in six
store-build runs and remains published as an unexplained miss. DB size exceeds its
target; see
[`docs/PROGRESS.md`](docs/PROGRESS.md) §3.3.
Budgets and methods: [`ARCHITECTURE.md`](ARCHITECTURE.md) §13.

## Licence

MIT. See [`LICENSE`](LICENSE). Third-party obligations for optional components
(LibreHardwareMonitor, MPL-2.0) are recorded in the roadmap and will ship with
those components.
