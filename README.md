# System Doctor

Local-first, deterministic system diagnostics for Windows, macOS and Linux.
It measures, explains, and only changes something you explicitly approved.

No accounts. No cloud. No telemetry. No AI. No network code.

## Status

**Phase 0 — approved with revisions. Phase 1 — implemented with recorded acceptance gaps. Phase 2A Storage Investigator v1 — complete. Phase 2B scalable scan and cleanup planning — complete. Phase 2C safe cleanup execution v1 — implemented, awaiting review.**
The design covers the tray-resident monitor, 24-hour local history,
evidence-based diagnosis, security posture, and a consent-gated remediation
pipeline. See [`ARCHITECTURE.md`](ARCHITECTURE.md), [`SAFETY.md`](SAFETY.md),
[`ROADMAP.md`](ROADMAP.md) and [`docs/GOAL.md`](docs/GOAL.md).

A working **prototype** is in this repository: Tauri 2 shell, real CPU/memory/disk
readings, a bounded SQLite 24-hour history, conservative gap-aware rules, a
read-only process investigator, an on-demand read-only storage investigator, and
a tray-resident lifecycle. Closing the
dashboard destroys its WebView2 processes and keeps sampling; Quit stops it and
flushes the store. The typed schema keeps **86,400 raw 1 Hz samples in 19.22
MiB/day**, inside the 25 MiB target. Process data is memory-only and does not
consume that budget. Critical-only notifications are implemented with an
explicit policy and decision log. Phase 2C can move only corroborated Rust
`target` and Node.js `node_modules` directories into an app-owned quarantine after
a fresh preview and one-shot consent; it never deletes or purges them. Security
checks and general remediation remain absent. `docs/PROGRESS.md` §2–3 tracks the
evidence.

## What works today

- Real CPU (total and per-core), memory, swap and volume readings from OS
  counters, sampled in a dedicated thread with a bounded buffer.
- A tray-resident lifecycle: closing the dashboard destroys its WebView2
  processes (343–433 ms over 20 cycles) while sampling continues; a second launch
  reopens the dashboard; Quit stops monitoring and checkpoints the store.
- SQLite 24-hour history (rusqlite bundled, WAL), typed schema v2, 32-row/15 s
  batches, 120 k-row and 64 MiB hard limits, retention, restart recovery and a
  chart read from the writer snapshot. Corruption is preserved, not deleted.
- Three conservative sustained-window rules with evidence, confidence,
  limitations and a health score. Windows split at sampling gaps, backwards
  clocks and stalls; too little contiguous evidence reports `warming_up`, not
  healthy, and a single spike cannot produce a finding.
- **Memory Investigator (read-only):** native Win32 process enumeration every
  5 s, independent of the 1 s system sampler. Working set and private commit are
  labelled as different counters; inaccessible processes are null, never zero;
  system cache, kernel, commit, standby and compression limits are explained.
  Two bounded rules surface a process with sustained full-core CPU or growing
  private commit as a candidate for investigation, not a leak diagnosis.
- **Storage Investigator (read-only):** on-demand scan of a local folder or
  volume. A dedicated cancellable worker enumerates through Win32 directory
  handles, skips junctions/reparse points and cloud placeholders without
  hydrating them, deduplicates hard links by file ID, and reports logical versus
  allocated size separately. Phase 2B streams a full-scale walk with bounded
  top-N retention and explicit termination reasons; the previous per-directory
  cap is gone and an 8 M-entry global cap plus a 15-minute guard bound the work.
  The dashboard browses the largest folders and files, file-type categories, and
  development-artifact candidates with confidence, impact and limitations. It can
  filter, select and exclude candidates, revalidate them, and export a versioned
  review plan to a local JSON file. The plan is validated and never treated as
  authorization.
- **Reversible cleanup execution (Phase 2C):** after a fresh preview and explicit
  consent, only corroborated Rust `target` and Node.js `node_modules`
  directories can be moved by handle to a same-volume app quarantine. Identity,
  marker, reparse state, delete access and recovery support are re-checked per
  target; one operation runs at a time; the audit journal is written atomically;
  every moved target can be restored while its quarantine entry exists. There is
  no Delete, permanent deletion, purge, elevation or automatic cleanup, and moved
  space is not reclaimed until a future separately reviewed purge action.
- **Critical notifications:** Rust-enforced critical/high-confidence/evidence
  gate, 30-minute per-rule cooldown, five-per-hour global limit, active-finding
  dedupe, local snooze, and a bounded "Why wasn't I notified?" decision log.
  Delivery runs on its own thread behind a capacity-one report queue, requests no
  sound, and records "submitted to Windows" rather than claiming it was seen.
  A permission or delivery failure is visible instead of silently dropping.
- Measured background cost with persistence, process sampling and notification
  evaluation (final Phase 2C build, 605 s closed dashboard): **0.351 % of one
  core, 12.04 MB private p95**, zero WebView2 processes, **620 policy evaluations
  at 1 µs last / 9 µs peak, 0 queue drops**, and 124 process passes at 10.4 ms
  last / 27.2 ms peak. Foreground tree memory is **200.8 MB p95** with
  the Memory Investigator collapsed; opening it on demand costs 279.7 MB.
  Startup to the window is 415–506 ms; first data is 1.53–1.77 s.
- Store latency 356–361 µs p50 / 468–598 µs p95 per 32-row batch; queue 64,
  zero dropped in the instrumented run; raw history 233.29 B/row. The
  foreground panel is mounted only when opened; five and thirty navigation
  cycles both added about 7 MB once, not growing with use.

Still missing: security checks and general remediation. Process investigation is
read-only and notification delivery only submits local toasts; the app never
terminates or limits a process. Storage analysis can now move the two allowlisted
artifact kinds into quarantine after explicit consent, but it never deletes,
permanently removes, prunes or automatically cleans anything, and v1 has no
quarantine purge control.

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
npm run tauri dev                  # hot-reloading desktop app
npm run build:release              # target/release/system-doctor.exe
```

> `build:release` is `tauri build --no-bundle --features custom-protocol`. The
> feature is what embeds the frontend; Tauri CLI 2.12 does not add this app's
> feature automatically. A bare `cargo build --release` is rejected at compile
> time so it cannot be mistaken for a distributable binary (ADR-016/043).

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
cargo run --release -p doctor-store --example store_profile -- path/to/metrics.db # schema/page profile
cargo run --release -p doctor-store --example store_report -- path/to/metrics.db
powershell -File scripts/measure-app.ps1 -Seconds 20         # process tree CPU / memory
powershell -File scripts/spike-lifecycle.ps1 -Cycles 20      # close / reopen / quit
powershell -File scripts/measure-spike.ps1 -Mode background  # 10-min closed-window budget
node scripts/inspect-webview.mjs --port 9223                 # DOM + screenshot of a live app
powershell -File scripts/verify-notification.ps1             # real Windows toast history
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
| CPU, one core | **0.441 %** | 1.869 % median (1.640–2.138 %) |
| CPU, total system (12 threads) | 0.0367 % | 0.156 % |
| Private memory | **12.08 MB p95** | 12.15–12.71 MB host / 197.7–213.7 MB tree |
| Write I/O | ~142 MB/day logical process writes | IPC + SQLite; not a disk budget |
| WebView2 processes | **0** | 6 |
| Notification policy | 620 evaluations; 1 µs last / 23 µs peak; 0 drops | — |
| Store flush | 356–361 µs p50 / 468–598 µs p95 (32 rows) | 2.741 ms avg / 3.296 ms peak |
| DB growth | 233.29 B/row → **19.22 MiB / 24 h** after checkpoint; 22.69 MiB in the measured pre-checkpoint main+WAL state | — |
| Close → WebView2 gone | 402–771 ms (avg 444) | — |
| Reopen | 615–654 ms (avg 634) | — |
| Explicit Quit | 533 ms, exit 0 | — |
| Binary | 4.73 MiB, frontend 79 kB gzipped | — |

On-demand storage scan (Phase 2B release build, 2026-10-30): `C:\Windows` took
**24.5–25.7 s warm** and **57.2 s cold** for **220,736 files / 203,367 folders**,
deduplicated 64,263 hard links, and reported 51 unreadable folders as partial;
the cold app run used **56.9 % of one core**, **253 MB tree-private p95 / 294 MB
max**, with status probes at 112–129 ms. A warm whole-`C:\` app run traversed
**2,664,079 files / 1,479,494 folders** in **398.4 s** (the cold example took
613.9 s) and **368.3 / 370.1 GiB**, hitting no entry, link or duration cap; it is
still labelled partial because 590 protected folders were unreadable (88.3 % of
reported used space, not a coverage percentage). The repository scan was
359–433 ms for 35,289 files / 4,001 folders.
These are scan-time costs, not idle budgets. The dashboard can select, exclude,
revalidate and export a schema-v1 review plan locally; the export contains no
execution instruction and there is no cleanup control.

Background measured over 606.0 s on the final notification binary; foreground over
six 121 s runs at a 1 s sample interval on an i5-10500H, Balanced power plan. All foreground
runs pass the 3 % budget, but the median is **+0.166 pp above the prior 1.703 %**
2 s baseline and tree private memory ranges rose 4.5–20.5 MB; that regression is
published, not averaged away. The 24 h figure is a three-run synthetic fill with 12 cores and six volumes,
byte-identical each time; a 1,534-row real two-volume database projected
~14.3 MB/day. The 22.69 MiB number is the pre-checkpoint 19,636,224 B main plus
4,152,992 B WAL; the post-checkpoint 20,156,416 B main already contains those
pages, so the two states must not be added together. See [`docs/PROGRESS.md`](docs/PROGRESS.md) §3.4 for the full
evidence. Budgets and methods: [`ARCHITECTURE.md`](ARCHITECTURE.md) §13.

## Licence

MIT. See [`LICENSE`](LICENSE). Third-party obligations for optional components
(LibreHardwareMonitor, MPL-2.0) are recorded in the roadmap and will ship with
those components.
