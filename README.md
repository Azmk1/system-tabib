# System Doctor

Local-first, deterministic system diagnostics for Windows, macOS and Linux.
It measures, explains, and only changes something you explicitly approved.

No accounts. No cloud. No telemetry. No AI. No network code.

![System Doctor dashboard](artifacts/spike-dashboard.png)

## Status

**Phase 0 — approved with revisions. Phase 1 lifecycle/budget spike — complete.**
The design covers the tray-resident monitor, 24-hour local history,
evidence-based diagnosis, security posture, and a consent-gated remediation
pipeline. See [`ARCHITECTURE.md`](ARCHITECTURE.md), [`SAFETY.md`](SAFETY.md),
[`ROADMAP.md`](ROADMAP.md) and [`docs/GOAL.md`](docs/GOAL.md).

A working **prototype** is in this repository: Tauri 2 shell, real CPU/memory/disk
readings, bounded in-memory history, three conservative rules, and a tray-resident
lifecycle. Closing the dashboard destroys its WebView2 processes and keeps
sampling; Quit stops it. It still has no persistence, process metrics,
notifications or remediation. `docs/PROGRESS.md` §2 tracks the remaining gap
criterion by criterion.

## What works today

- Real CPU (total and per-core), memory, swap and volume readings from OS
  counters, sampled in a dedicated thread with a bounded buffer.
- A tray-resident lifecycle: closing the dashboard destroys its WebView2
  processes (343–424 ms) while sampling continues; a second launch reopens the
  dashboard; Quit stops monitoring.
- Three conservative sustained-window rules with evidence, confidence and a
  health score. A single spike cannot produce a finding.
- Measured background cost of 0.041 % of one core and 10.4 MB private.

Still missing: persistence, process metrics, notifications, security checks and
any remediation.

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
cargo test -p doctor-core
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
npm run typecheck
npm run build
```

Measurement harnesses:

```sh
cargo run --release -p doctor-core --example sampler_bench   # tick cost, shutdown
powershell -File scripts/measure-app.ps1 -Seconds 20         # process tree CPU / memory
powershell -File scripts/spike-lifecycle.ps1 -Cycles 10      # close / reopen / quit
powershell -File scripts/measure-spike.ps1 -Mode background  # 10-min closed-window budget
node scripts/inspect-webview.mjs --port 9223                 # DOM + screenshot of a live app
```

The spike harness needs the release binary and drives the app through WebView2
DevTools; it is development tooling, not part of the shipped product.

## Layout

```text
crates/doctor-core/   pure domain: metrics, history, deterministic rules
src-tauri/            Tauri shell: tray lifecycle, destroy-on-close, typed IPC
src/                  React 19 + TypeScript dashboard (hand-written CSS)
scripts/              build, inspection and spike measurement tooling
```

`doctor-platform` and `doctor-store` are the next Phase 1 additions; they do not
exist yet.

## Measured footprint (Windows 11, release build)

| Metric | Background (window closed) | Foreground (window open, 1 s) |
|---|---|---|
| CPU, one core | **0.041 %** | 2.02 % median (1.92–3.05 % range) |
| CPU, total system (12 threads) | 0.0034 % | 0.169 % |
| Private memory | **10.4 MB** | 11.1 MB host / 187–195 MB tree |
| Write I/O | **0 bytes** | ~8 KB/s (IPC, not files) |
| WebView2 processes | **0** | 6 |
| Sampler tick | 622–633 µs avg, 1.3–2.7 ms peak | — |
| Close → WebView2 gone | 343–424 ms | — |
| Reopen | 621–651 ms | — |
| Explicit Quit | 526 ms, exit 0 | — |
| Binary | 3.41 MB, frontend 75 kB gzipped | — |

Background measured over 604.6 s, foreground over five 120 s runs, at a 1 s
interval on an i5-10500H, Balanced power plan. One foreground run reached 3.05 %
and missed the 3 % target; it is reported, not averaged away.
Budgets and methods: [`ARCHITECTURE.md`](ARCHITECTURE.md) §13; full evidence:
[`docs/PROGRESS.md`](docs/PROGRESS.md) §3.2.

## Licence

MIT. See [`LICENSE`](LICENSE). Third-party obligations for optional components
(LibreHardwareMonitor, MPL-2.0) are recorded in the roadmap and will ship with
those components.
