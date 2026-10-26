# System Doctor

Local-first, deterministic system diagnostics for Windows, macOS and Linux.
It measures, explains, and only changes something you explicitly approved.

No accounts. No cloud. No telemetry. No AI. No network code.

![System Doctor dashboard](artifacts/dashboard-release.png)

## Status

**Phase 0 — architecture complete, awaiting review.** The design covers the
tray-resident monitor, 24-hour local history, evidence-based diagnosis, security
posture, and a consent-gated remediation pipeline. See
[`ARCHITECTURE.md`](ARCHITECTURE.md), [`SAFETY.md`](SAFETY.md),
[`ROADMAP.md`](ROADMAP.md) and [`docs/GOAL.md`](docs/GOAL.md).

A **prototype** from an earlier session is in this repository: a Tauri 2 shell,
real CPU/memory/disk readings, a bounded in-memory history, three conservative
rules and a dashboard. It is the starting point for Phase 1, not a finished
product: it has no tray, no persistence, no process metrics and no notifications,
and it exits when the window closes. `docs/PROGRESS.md` §2 tracks the gap
criterion by criterion.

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

- Run the app itself as administrator, install a service, or start a kernel driver. Any future privileged work is a per-action helper, not an ambient admin session.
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
node scripts/inspect-webview.mjs --port 9223                 # DOM + screenshot of a live app
```

## Layout

```text
crates/doctor-core/     pure domain: metrics, history, deterministic rules
crates/doctor-platform/ OS adapters (Phase 1; currently collector.rs lives in core)
crates/doctor-store/    SQLite history and audit (Phase 1)
src-tauri/              Tauri shell: lifecycle, tray, typed IPC, notifications
src/                    React 19 + TypeScript dashboard (hand-written CSS)
```

## Measured prototype footprint (Windows 11, release build, window open)

| Metric | Value |
|---|---|
| Sampler tick | 0.45–0.55 ms warm, 1.2 ms peak |
| Sampler CPU | 0.09 % of one core at 500 ms |
| Whole-window CPU (1 s) | 1.7–2.0 % of one core |
| Rust process | 10.7 MB private, 33 MB working set |
| Whole app | 193 MB private (WebView2 included) |
| Shutdown | 0–3 ms |
| Binary | 3.2 MB, frontend 75 kB gzipped |

The 193 MB figure is why the Phase 1 design destroys the dashboard window instead
of hiding it: the background budget applies to the configuration with no webview.
Budgets and methods: [`ARCHITECTURE.md`](ARCHITECTURE.md) §13.

## Licence

MIT. See [`LICENSE`](LICENSE). Third-party obligations for optional components
(LibreHardwareMonitor, MPL-2.0) are recorded in the roadmap and will ship with
those components.
