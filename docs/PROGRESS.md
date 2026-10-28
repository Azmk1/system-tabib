# Progress

**North Star:** [`GOAL.md`](GOAL.md).
**Current milestone:** Phase 1 **storage optimization and gap-aware correctness
increment complete**. The tray-resident lifecycle, typed SQLite 24 h history,
restart recovery, retention, hard caps, bounded queueing, gap-split diagnostic
windows and per-finding limitations are implemented and tested. Process metrics,
notifications and the rest of Phase 1 remain out of scope.

**Measured result:** the compact schema keeps 24 h of 1 Hz raw samples at
**20,156,416 B (19.22 MiB)** in the six-volume/12-core fill, below the 25 MiB
target; runtime main+WAL peaked at 23,789,216 B (22.69 MiB) before the final
checkpoint. Background CPU/memory and all six foreground runs pass. The previous
742 B/row / 52–64 MB/day result is preserved as history in §3.3 and was not
tuned away.

Environment: Windows 11 Home 26300, Intel Core i5-10500H (6C/12T), 15.8 GiB RAM,
WebView2 156.0.4314.42, Rust 1.98.1, Node 24.21.0, Tauri 2.12.5, single-instance
plugin 2.5.4, Balanced power plan. The app and the measuring shell ran
**unelevated** (`IsInRole(Administrator) = false`, no UAC prompt).

Repository: `C:\Users\azmrk\Documents\GitHub\something`. Phase 0 is
`c597a22`; the reviewed lifecycle spike is `aafd10e`; persistence/platform was
`bb50404` + `ded46dc`; this increment is **`9974894`** (implementation and
architecture record). The report-only update that adds this hash is a follow-up
commit so the measured tree is self-contained.

---

## 1. Phase 0 — verified

| # | Criterion | Evidence |
|---|---|---|
| 1 | Repository and environment inspected | File tree, toolchain versions, OS build; prototype gaps identified against the specification |
| 2 | Reuse survey with licences and rejects | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §1.4, [`DECISIONS.md`](../DECISIONS.md) ADR-001…035 |
| 3 | Module structure and dependency rule | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §3 |
| 4 | Data contracts | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §4 |
| 5 | Process and lifecycle model | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §2 |
| 6 | Security sources and limits | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §9 |
| 7 | Safety model | [`SAFETY.md`](../SAFETY.md) |
| 8 | Testable Phase 1 criteria | [`GOAL.md`](GOAL.md) |
| 9 | Budgets with methods | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §13 |
| 10 | Risks and open decisions | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §15–16 |
| 11 | Review revisions applied | Consent vs authorization, both CPU units, split retention, privilege boundary, revised first action, D2/D5/D6 wording |

### Research performed

| Question | Finding | Source |
|---|---|---|
| Tauri background/tray model | Tray is a core API behind `tray-icon`; destroying the last window requests exit; `prevent_exit` must be limited to `ExitRequested { code: None }` | Tauri tray guide, `RunEvent` docs (verified in local 2.12.5 source) |
| WebView2 on window destroy | Disposing the controller can shut down the browser process group if no other webviews share it — documented, not guaranteed, so it was measured | Microsoft WebView2 process model |
| Windows security data | Security Center health; `INetFwPolicy2` getters; WUA history; Run keys; Task Scheduler COM; `GetExtendedTcpTable` | Microsoft Learn |
| Hardware sensors | LHM is MPL-2.0/.NET, some sensors need admin; NVML; PDH GPU Engine; PresentMon | Project and vendor docs |
| osquery | Apache-2.0 OR GPL-2.0; daemon/Thrift, not an embeddable Rust library | osquery docs |
| SQLite | rusqlite 0.41 `bundled` (MIT) compiles SQLite via `cc`; WAL; one writer | crates.io, SQLite docs |
| sysinfo | 0.39.6 has **no GPU API**; Windows `component` is one generic ACPI zone | Local crate source (`windows/component.rs`) |

Key sources: [Tauri tray](https://v2.tauri.app/learn/system-tray/) ·
[Tauri `RunEvent`](https://docs.rs/tauri/latest/tauri/enum.RunEvent.html) ·
[Tauri releases](https://v2.tauri.app/release/) ·
[WebView2 process model](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model) ·
[Security Center health](https://learn.microsoft.com/en-us/windows/win32/api/wscapi/nf-wscapi-wscgetsecurityproviderhealth) ·
[`INetFwPolicy2`](https://learn.microsoft.com/en-us/windows/win32/api/netfw/nn-netfw-inetfwpolicy2) ·
[Windows Update Agent](https://learn.microsoft.com/en-us/windows/win32/wua_sdk/portal-client) ·
[LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) ·
[PresentMon](https://github.com/GameTechDev/PresentMon) ·
[osquery](https://github.com/osquery/osquery) ·
[SQLite WAL](https://www.sqlite.org/wal.html) ·
[rusqlite](https://docs.rs/crate/rusqlite/latest).

---

## 2. Phase 1 — status

Criterion 0 is the authorised spike; 1–11 are verified except the process part of
7. The store/platform increment added 8–10; this increment adds the storage gate,
gap splitting and limitations. Process expansion, notifications and network
capture are still outside this increment.

| # | Criterion | Status |
|---|---|---|
| 0 | Lifecycle/budget spike recorded | **Verified** — §3.2 |
| 1 | Unelevated launch, no UAC, tray present | **Verified** — no UAC; `tray_icon_app` window present before and after close |
| 2 | Close destroys window; zero WebView2 children | **Verified** — 402–771 ms across 20 cycles (avg 444), 0 `msedgewebview2.exe` |
| 3 | Sampling continues with the window closed | **Verified** — 4 → 19 samples while closed; `windowOpen=false` |
| 4 | Quit < 2 s, exit 0, no orphan | **Verified** — 533 ms, exit code 0, 0 WebView2 processes |
| 5 | Background CPU ≤ 1 % of one core | **Verified** — 0.036 % one core, 0.003 % of total system over 605.9 s |
| 6 | Background private memory ≤ 100 MB | **Verified** — 12.40 MB p95 |
| 7 | Real CPU/RAM/disk/process readings match | **Partial** — CPU/RAM/disk verified; process metrics absent |
| 8 | 24 h history survives restart; chart reads from the store | **Verified** — 712 rows / 98 chart points restored; integration tests |
| 9 | Retention and hard caps | **Verified** — time boundary, 120 k row cap and 64 MiB page cap tested |
| 10 | DB ≤ 25 MiB/day, logical process writes ≤ 250 MB/day | **Verified** — 19.22 MiB main / 22.69 MiB main+WAL for 24 h; ~112 MB/day logical writes, not physical disk writes |
| 11 | Spike, burst and sleep/resume gap never fire | **Verified in deterministic tests** — gap, restart-style jump and backwards clock reset the window; physical sleep/resume remains manual |
| 12 | Evidence, window, confidence, limitations | **Partial** — limitations added; collector/API source label still absent |
| 13 | Critical-only notifications, deduped | **No** — D5 approved, not implemented |
| 14 | fmt, clippy, tests, typecheck, build clean in CI | **Partial** — clean locally; no CI |
| 15 | No runtime network connection | **Partial** — no network code; not captured on the wire |

Count: **11 verified, 4 partial, 1 not started** (16 criteria). Criterion 7's
process half and criterion 12's source label are why it is not a clean pass.

---

## 3. Prototype baseline (earlier session)

The pre-spike build used a fixed window, no tray, no persistence. Its numbers are
superseded for lifecycle and background cost by §3.2; they remain the reference
for the original UI cost work.

```text
sampler tick        0.45–0.55 ms warm
foreground CPU      1.72–2.03 % of one core (whole tree)
Rust process        10.7 MB private / 33 MB working set
whole app           193–214 MB private / 437–450 MB working set (WebView2)
shutdown            0–3 ms
binary              3.2 MB
```

That build also produced two design rules by measurement: no infinite
animations, and no transitions on data visualisation. Both remain in
[`ARCHITECTURE.md`](../ARCHITECTURE.md) §12.

### 3.1 Review revisions applied

| Review item | Change |
|---|---|
| D1 explicit Quit | Approved; Close and Quit are separate operations |
| D3 raw samples | Approved subject to measurement; storage-pressure behaviour specified |
| D4 first remediation | Replaced startup disable with `settings.snooze_notifications` |
| D2/D5/D6 | Full wording + recommendation published **before** approval; approved after the spike review (§3.3) |
| Consent vs authorization | Split; executor validates scope, target, risk, expiry, preconditions |
| Budget units | One-core and total-system CPU; private vs tree memory; I/O; sampling overhead |
| Retention | Metrics evict oldest; audit fails closed at its own cap |
| Privilege boundary | Closed action enum; helper-side allowlist; no arbitrary op from UI |
| D7 repository | Git initialised; Phase 0 committed; generated/local data ignored |

---

## 3.2 Phase 1 lifecycle and resource-budget spike

Authorised scope only: tray lifecycle, destroy-on-close, sampling continuation,
reopen, explicit Quit, resource measurement. **No store, process expansion,
security or remediation code was added.**

Artifacts (generated, git-ignored, in `artifacts/`): `spike-lifecycle.json`,
`spike-budget-background.json`, `spike-budget-foreground.json`,
`measure-fg-final*.log` (all five foreground runs), `spike-write-check.json`,
`spike-dashboard.png`. Harnesses: `scripts/spike-lifecycle.ps1`,
`scripts/measure-spike.ps1`, `scripts/spike-cdp.mjs`, `scripts/spike-lib.ps1`.

### Lifecycle — 10 close/reopen cycles

| Measurement | Result |
|---|---|
| Startup → dashboard visible | 725–765 ms (two runs) |
| Close → dashboard gone + **0 WebView2 processes** | 374 ms first; 343–424 ms across the next 9 cycles (avg 369) |
| Host process after close | alive; tray window still present |
| Sampling with window closed | 4 → 19 samples over 11 s |
| Reopen (second launch → single-instance callback) | 621–651 ms (avg 631); 6 WebView2 processes |
| Duplicate windows after reopen | none (1 page target) |
| Explicit Quit (dashboard button → `app.exit(0)`) | 526 ms; exit code 0; 0 WebView2 processes |
| Cycles passed | **10 / 10** |

The second launch is the same `show_dashboard` path used by the tray click; the
physical tray-menu click was not automated (see §3.3).

### Background (window destroyed), 10-minute budget run

| Metric | Result | Budget |
|---|---|---|
| Duration | 604.6 s (warmup 15 s) | 600 s |
| CPU, one-core equivalent | **0.041 %** | < 1 % |
| CPU, total system (12 threads) | **0.0034 %** | report |
| Private memory p95 / max | **10.39 MB** | < 100 MB |
| Working set p95 | 31.16 MB | report |
| Process-tree memory p95 | 10.39 MB | — |
| WebView2 processes during run | **0** | 0 |
| Write I/O (all, incl. IPC) | **0 bytes** | < 250 MB/day |
| Samples collected | 4 → 623 (delta 619) | continuous |
| Reopen after 10 min | 651 ms | — |

### Foreground (window open, 1 s), five 120 s runs

| Run | Tree CPU, one core | Tree CPU, total system | Tree private p95 | Verdict (< 3 %) |
|---|---|---|---|---|
| 1 | 3.054 % | 0.2545 % | 191.05 MB | **fail** |
| 2 | 1.947 % | 0.1623 % | 187.22 MB | pass |
| 3 | 2.372 % | 0.1977 % | 190.14 MB | pass |
| 4 | 1.920 % | 0.1600 % | 187.12 MB | pass |
| 5 | 2.023 % | 0.1686 % | 195.09 MB | pass |
| Median | **2.023 %** | 0.1686 % | 190.14 MB | 4 / 5 |

Host CPU in these runs was 0.090–0.168 % of one core; host private memory
11.08–11.29 MB. Each run lasted 121.2 s after a 5 s warmup, 6 WebView2
processes, and collected ~128 samples (1 s interval).

### Sampling overhead

From the in-product `SamplerStats` during lifecycle runs: 622–633 µs average tick,
1.3–2.7 ms peak. Duty cycle at 1 s is ~0.06 % of one core, consistent with the
standalone 0.041 % measurement.

### Budget verdict

**Background passes with a wide margin.** CPU is 24× under the 1 % limit, memory
is 9.6× under 100 MB, WebView2 is fully released on close, and there are zero
writes.

**Foreground is marginal and one run failed.** Four of five runs measured
1.92–2.37 % (median 2.02 %); one measured **3.05 %**, over the self-imposed 3 %
target. The outlier was the first foreground run against the final binary and was
not reproduced, but the cause was not isolated, so it is published as a miss
rather than averaged away. At 1 Hz the UI poll plus full re-render leaves little
headroom for the Phase 1 history and process panels; those additions must be
measured against this baseline. §3.3 tested a 2 s presentation cadence while
keeping 1 s sampling: all six runs passed, with ~10 % lower foreground CPU.

### Unexpected behaviour and defects found

No product defects. The spike found four **harness** defects, all fixed:

1. `.NET Process.MainWindowHandle` pointed at the single-instance plugin's hidden
   window, so `CloseMainWindow()` never reached the dashboard. The harness now
   finds the visible `Tauri Window` by class and posts `WM_CLOSE`.
2. `[Math]::Max(0, 0.0156)` bound to the **int** overload and truncated CPU time
   to zero. Fixed with explicit doubles; this briefly produced a fake 0.000 %
   reading.
3. The WebView2 presence check ran after reopening the dashboard, so it counted
   the new window's processes. It now samples the closed state first.
4. A DevTools race (0 page targets at 646 ms) made the duplicate-window check
   flaky; it now waits up to 10 s for the endpoint.

Also noted: foreground `WriteTransferCount` is **not disk I/O**. The host counter
showed ~0.94–1.06 MB per 120 s, while the WebView2 profile directory shrank by
647 bytes over a separate 120 s run. It is per-second dashboard IPC. Background
I/O is a true zero. The store phase needs a disk-specific counter (or data
directory growth), not this one.

### What the spike does not cover

- A physical tray click or tray-menu Quit (the tray host window was verified and
  tray Quit calls the same `app.exit(0)` path as the tested dashboard button, but
  the native menu item was not clicked).
- The cause of the single 3.05 % foreground run; five runs are enough to publish
  the range, not to explain it.
- A run without WebView2 remote debugging. Foreground measurements used the
  harness's DevTools port, so their CPU is an upper bound for a normal user run.
- Windows shutdown/logoff while resident (`prevent_exit` is scoped to
  `code: None`; session-end behaviour is untested).
- Sleep/resume, long soak, low-memory or low-disk conditions.
- macOS/Linux.
- Store, notifications, process metrics — deliberately out of scope.

---

## 3.3 Phase 1 persistence and platform increment (historical)

> **Superseded by §3.4 for storage size and gap behaviour.** The numbers below are
the accepted baseline that motivated this increment: 742 B/row, 52–64 MB/day,
and rules that did not split on gaps. They remain published history, not the
current result.

Authorised after the spike review: D2/D5/D6 approved; D2 extended the existing
design. Scope was the SQLite 24 h store, the `doctor-platform` extraction, the
20-cycle soak, persistence measurements, and the foreground investigation. No
process expansion, notifications, security checks, remediation or autostart was
added.

### What changed

- **`doctor-store`**: rusqlite 0.41 (bundled SQLite), WAL,
  `synchronous=NORMAL`, forward-only schema 1, one writer connection, bounded
  64-sample queue, 32-sample/15 s batches, 24 h + 120 000-row retention,
  64 MiB SQLite page cap, corruption recovery, checkpoint on shutdown.
- **`doctor-platform`**: `SysCollector` moved out of core with the same typed
  contract; core now depends only on `serde` and exposes a small `Collector`
  trait. The sampler tests use the real OS adapter from this crate.
- **Store boundary**: the sampler calls a non-blocking observer that enqueues;
  it never opens SQLite. The UI receives the writer's cached snapshot, so the
  command thread never queries the database.
- **Dashboard**: history from the store, engine/history status (rows, size,
  queue, drops, flush cost), and an explicit banner when history is paused or
  unavailable. Presentation refresh is 2 s while sampling remains at 1 s.

### 20-cycle lifecycle soak, store attached

| Measurement | Result |
|---|---|
| Startup → dashboard visible | 709 ms |
| Close → dashboard + all WebView2 gone | 365 ms first; 343–433 ms over 19 more (avg 379.3) |
| Reopen (single-instance callback) | 446–654 ms (avg 624.4); 6 WebView2 processes |
| Sampling while closed | 4 → 19 samples |
| Explicit Quit | 531 ms; exit code 0; 0 WebView2 processes |
| Cycles passed | **20 / 20**, no failure recorded |
| Persisted rows after quit | 42 rows; 53 248 B; `nextSeq=43` |

The second launch still exits; no duplicate page target was recorded. A physical
tray-menu click remains untested (same `show_dashboard` / `app.exit` paths).

### Background with persistence, final binary, 604.0 s

| Metric | Result | Budget |
|---|---|---|
| CPU, one core | **0.103 %** | < 1 % |
| CPU, total system | **0.0086 %** | report |
| Private memory p95 / max | **11.24 / 11.24 MB** | < 100 MB |
| Working set p95 | 32.55 MB | report |
| Process-tree memory p95 | 11.24 MB | — |
| WebView2 processes | **0** | 0 |
| Process write I/O | **1 100 040 B** (~157 MB/day) | < 250 MB/day |
| Database after checkpoint | 462 848 B for 624 rows | — |
| Samples | 4 → 622 (delta 618) | continuous |
| Reopen after 10 min | 655 ms | — |

This run is on the committed binary (`artifacts/bg-final-commit.json`); the
20-cycle result is `artifacts/spike-lifecycle-final-20.json`. An earlier 603.8 s
store build measured 0.047 % / 11.86 MB; both remain in the record and both pass.
The final value is still 9.7× under the CPU budget and 8.9× under the memory
budget. The process I/O counter now reflects real SQLite WAL/checkpoint writes,
not IPC.

### Foreground: 1 s vs 2 s presentation

Each row is a 121.2 s window with six WebView2 processes; sampling stayed at 1 s
(138 new samples per run).

| Presentation cadence | Run 1 | Run 2 | Run 3 | Tree private p95 |
|---|---|---|---|---|
| 1 s (store attached) | 1.882 % | 1.882 % | 1.881 % | 190.5–193.6 MB |
| **2 s (kept)** | **1.716 %** | **1.703 %** | **1.688 %** | 188.8–193.2 MB |

All six pass the 3 % target. Decoupling presentation from sampling reduces CPU
by ~10 % (0.18 percentage points) with no change to sampling or diagnosis. The
old 3.054 % outlier was not reproduced against the store build (six runs,
1.688–1.882 %); the cause remains unisolated and the old miss remains published.

### Store cost and growth

- **Batch latency, 32 rows**: p50 **243 µs**, p95 **441 µs**, peak **583 µs**
  (standalone benchmark, 3 200 rows). The running app observed 848 µs average /
  1.38 ms peak per flush (includes live schema/index state). Both are far under
  the 20 ms budget.
- **Queue**: instrumented 120 s run observed 10 pending at the snapshot, peak
  capacity 64, **0 dropped**, 0 rejected clock samples, 133 rows flushed.
- **Row growth**: 624 real rows → 462 848 B after checkpoint = **742 B/row**;
  full 12-core detail JSON averages 606 B. Extrapolated 24 h at 1 s: **~64.1 MB**.
- **Benchmark extrapolation**: 609 B/row → **52.6 MB/day**. Both exceed the
  **25 MB/day** target by ~2.1–2.6×. The 64 MiB hard cap is therefore the
  effective bound; at 500 ms the cap is reached before 24 h, and the UI reports
  the shorter effective window. This is a **failed budget**, not a hidden one.
- **Writes**: 1.10 MB over 604.0 s = ~157 MB/day, under 250 MB/day. WAL
  amplification is why writes are ~2.4× the checked-point file growth.

### Verification executed

- Store: migration/reopen, restart sequence continuity, retention boundary,
  120 k row cap, 64 MiB page cap, storage-full pause, corrupt-file preservation,
  unavailable path, writer shutdown flush, backwards-clock rejection, gap
  recording, queue saturation, concurrent reader during writes, chart span.
- Platform: real CPU/memory/disk contract and sampler start/stop.
- App: 20-cycle soak; 604.0 s background on the final binary; six foreground
  runs; short instrumented queue run; `store_report` after quit; restart check
  with an existing 41-row
  database (engine showed 41 history rows and 51 sparkline points after ten live
  samples, proving the restored portion was rendered).

### Failures and defects

1. **DB-size budget failed** (above). No budget was changed to make it pass.
2. **Chart bucketing bug, fixed**: bucketing by `24 h / 180` collapsed 580 rows
   spanning ten minutes to three points. Buckets now follow the observed span;
   a regression test covers 400 rows / ten minutes.
3. **No diagnostic continuity across restart yet**: the chart restores from the
   store, but the rule engine starts with an empty in-memory window. Seeding it
   without gap-aware rules would risk a false sustained finding across downtime.
   This remains a documented limitation, not silently simulated continuity.
4. **Audit tables absent**: there are no interventions in this increment, so the
   store has no audit rows. Retention touches only `metric_sample`; the future
   audit table must remain outside this path.
5. **Sleep/resume** was not automated; it would interrupt the development
   session. The store records `gap_before_ms`, but rules are still gap-unaware.

---

## 3.4 Phase 1 storage optimization and gap-aware correctness

Authorised scope: profile the existing store, reduce 24 h 1 Hz storage to the
approved 25 MiB target without lowering fidelity, make rule windows gap-aware,
and re-run the lifecycle and resource regressions. No process expansion,
security checks, notifications, remediation, elevation or autostart was added.

Evidence files (git-ignored): `artifacts/storage-profile/final24-{1,2,3}.json`
(three 24 h fills), `final-24h-profile.json`, `final-migration-report.json`,
`artifacts/bg-v2.json`, `artifacts/fg-v2-{1..6}.json`,
`artifacts/lifecycle-v2b.json`, `artifacts/storage-v2-final-tests.log`.

### Original bottleneck (evidence)

A copy of the real 624-row v1 database was profiled read-only before any change.
The whole `MetricSample` was stored as JSON in `detail_json`, duplicating values
already in columns and repeating static strings on every row.

| Component | Measured |
|---|---|
| Main file / rows | 462,848 B / 624 = **742 B/row** |
| `detail_json` | 606.4 B average (613 B max) |
| JSON CPU subtree | 230.2 B (brand 43 B, per-core array 117.6 B) |
| JSON memory / disks | 143.7 B / 167.0 B |
| JSON sequence + timestamp | 16.0 B |
| Table pages | 430,080 B (689 B/row incl. page overhead) |
| Time index | 16,384 B (26.3 B/row) |

The cost was repeated field names, repeated CPU brand, repeated volume labels,
and JSON floating-point text—not measurement precision. SQLite row/page overhead
accounted for the remaining ~136 B/row.

### Selected optimization: schema v2 typed rows

No compression and no rollups. The full-resolution 1 Hz history is retained.

- Typed columns for CPU/memory percentages, exact byte counters, interval and gap.
- Per-core percentages in a **fixed-point `u16` blob** at 0.01 % resolution; this
  is finer than the source counters' practical resolution and does not affect the
  current total-CPU rules. Six-core arrays cost 12 B; twelve cores cost 24 B.
- One compact disk blob with exact varint total/free/used bytes per volume;
  six volumes cost 117 B/row. No capacity or usage field is dropped.
- `volume` is a small dimension table keyed by **immutable metadata revisions**
  (mount, label, filesystem, kind, removable). A later label change creates a new
  revision and does not rewrite what older samples meant.
- CPU brand is written once in `setting`, not per row.
- Schema 2 migration copies every v1 row through the core type, then `VACUUM`s to
  remove the old freelist; the original file remains recoverable until commit.
- Row cap (120 000), 24 h retention, 64 MiB page cap, queue and corruption policy
  are unchanged.

### 24 h fill at 1 Hz (12 logical cores, six volumes)

Three independent fills of `86,400` rows produced byte-identical files:

| Metric | Result |
|---|---|
| Main database after checkpoint | **20,156,416 B (19.22 MiB)** |
| Main + WAL at the 24 h mark (no final checkpoint) | 19,636,224 + **4,152,992** = **23,789,216 B (22.69 MiB)** |
| Table pages | 18,677,760 B = 216.18 B/row |
| Time index | 1,454,080 B = 16.83 B/row |
| Fixed schema/volume/setting pages | 20,480 B |
| Encoded payload | **141 B/row** (24 B per-core + 117 B disks) |
| Total | **233.29 B/row** |
| Projected 24 h | **20,156,416 B = 19.22 MiB** |

Against the **25 MiB (26,214,400 B)** target, the checkpointed main file has
6,057,984 B (5.78 MiB) of headroom; main+WAL has 2,425,184 B (2.31 MiB). This is
an **~68.6 % reduction** from the measured 64.1 MB/day v1 projection and passes
without changing the target. A real 1,534-row two-volume database measured
253,952 B = **165.5 B/row**, projecting ~14.3 MB/day; the six-volume fill is the
conservative case.

**WAL/checkpoint effect:** the WAL grew to 4,152,992 B at the 24 h mark before the
final checkpoint, then merged; auto-checkpoint bound was not measured over a
wall-clock day. The sizes above are file lengths, not drive-level writes. Process
`WriteTransferCount` is logical I/O including IPC; no physical SSD-write counter
is available from the harness, so no physical-write figure is claimed.

### Migration, restart and lifecycle regression

- A copy of the real 624-row v1 database migrated to 122,880 B in **0.389 s** in
  the standalone harness; all 624 rows reconstructed from typed columns, and the
  app's real database migrated on launch.
- Restart with the migrated database restored **712 rows** and a **98-point**
  chart; integration tests cover migration, reopen, sequence continuity and exact
  sample reconstruction.
- Fresh-database startup on the final binary: **692–794 ms** (background and
  20-cycle runs). The earlier v1→v2-on-first-launch path was 1,612 ms; the fresh
  path was split out so new installs do not pay for a zero-row copy or `VACUUM`.
- 20-cycle lifecycle on the final binary: **20/20**; close 402–771 ms (avg 444),
  reopen 615–654 ms (avg 634), sampling 4→19 while closed, Quit 533 ms, exit 0,
  zero WebView2 survivors.

### Gap-aware diagnostic behaviour

- Every sample now carries `interval_ms` and `gap_before_ms`; the sampler marks a
  gap when wall-clock delta exceeds `3 × interval` and leaves backwards/duplicate
  clocks for the window builder to reject.
- `contiguous_tail` resets the evidence run at an explicit gap, a backwards
  clock, or an excessive timestamp delta. No rule can join the two sides.
- `DiagnosticReport` now publishes `evidence_span_ms`; a report is `warming_up`
  until it has both six samples and **15 s** of contiguous evidence. Three hot
  samples after a sleep are insufficient evidence, not “healthy”.
- Direct capacity findings still fire after a gap; their limitations state that
  they are point-in-time measurements.
- Every `Finding` has explicit `limitations` rendered in the dashboard. CPU says
  busy time is not proof of a bottleneck; memory says usage is not proof of a
  leak; disk says free space is not a growth-rate or filesystem-health test.

Tests cover a five-minute gap, explicit gap metadata with adjacent timestamps, a
backwards clock, interval change versus a real stall, short post-gap evidence,
and a direct disk finding across a gap. Physical sleep/resume remains a manual
acceptance item.

### Batch latency and queue (final schema)

| Metric | Result |
|---|---|
| 32-row batch, three 24 h fills | p50 **356–361 µs**, p95 **468–598 µs** |
| Cold first batch | 3.6–5.8 ms (creates volume rows/setting) |
| Isolated slowest batch | 16.6–27.4 ms at indices 980, 2,218, 425 (host/Defender outlier, not p95) |
| Lifecycle instrumentation | tick 666 µs avg / 1.361 ms peak; queue 10 pending, peak 15/64, **0 dropped**, 0 clock rejects; flush avg 2.741 ms, peak 3.296 ms |
| Previous 2.4 h v2 benchmark | p50 242 µs, p95 419 µs |

### Background and foreground regression

**Background, window destroyed, 605.9 s (final binary):** CPU **0.036 % of one
core** (0.003 % total), private p95 **12.40 MB**, working set p95 35.34 MB, zero
WebView2, samples 4→626, reopen 647 ms, startup 692 ms. Logical process writes:
**782,800 B** (~111.6 MB/day), below 250 MB/day. WAL reached 791,072 B during the
run; after Quit the checkpointed database was 176,128 B with 716 retained rows.

**Foreground, six 121 s runs, 2 s presentation:** 1.662, 1.960, 2.133, 2.138,
1.640, 1.777 % of one core; median **1.869 %**, all below 3 %. Tree private memory
197.7–213.7 MB; host private 12.15–12.71 MB. The previous accepted 2 s baseline
was 1.688–1.716 % (median 1.703), tree p95 188.8–193.2 MB. The foreground median is
**+0.166 percentage points (+9.7 %)** and tree memory **4.5–20.5 MB higher**
across the run ranges—a recorded regression, still inside the CPU budget. The
larger restored chart (134 points vs the earlier short history) and WebView2
variance are the likely contributors; the budget was not changed.

### Verification executed

- `cargo test --workspace --all-targets`: **69 passed, 0 failed** (39 core unit,
  2 core integration, 1 platform unit, 2 platform real-counter integration,
  6 store unit, 19 store integration).
- `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --
  --check`, `npm run typecheck`, `npm run build`: clean.
- Store tests cover v1→v2 migration, reopen, retention, row/page caps, corrupt
  and unavailable databases, shutdown flush, queue saturation, concurrent reads,
  clock rejection, gap recording, volume-revision preservation and the 25 MiB
  daily projection.
- 20-cycle lifecycle, 605.9 s background, six foreground runs, restart recovery,
  and the three 24 h fills are recorded in `artifacts/` (git-ignored).

---

## 4. Bugs and corrections

| Item | Correction |
|---|---|
| Prior docs claimed "Phase 1 complete" against a smaller definition | Rewritten; prototype is a baseline, Phase 1 is now partially verified |
| Prior docs said "no background service" | Replaced by tray-resident lifecycle; only Quit stops monitoring |
| Prior roadmap merged security and remediation | Kept as Phase 3 per specification |
| Prior docs said `sysinfo` covers GPU | Corrected after reading the crate source: it does not |
| `ADR-003` contradicted the new persistence requirement | Superseded by ADR-018 |
| Dangling ADR-016 sentence ended up under ADR-032 | Restored to ADR-016 |
| Architecture estimated 10–15 MB/day for full-detail rows | Measured 52–64 MB/day; corrected in `ARCHITECTURE.md` §6/§13; then reduced to 19.22 MiB/day by schema v2 (§3.4) |
| Chart query bucketed by `24 h / 180`, collapsing short histories | Bucket by observed span; regression test added (§3.3) |
| Docs said D2/D5/D6 were unapproved | Approved after the spike review; implementation follows D2/D5/D6 |
| v1 JSON repeated static brand/labels and duplicated columns | Schema v2 typed rows + volume revisions; measured 742 → 233 B/row (§3.4) |
| Sustained rules could join samples across a sleep/stall | `contiguous_tail` + `evidence_span_ms`; post-gap short runs are `warming_up` (§3.4) |
| Findings had no stated limits | `limitations[]` in the contract and dashboard (§3.4) |
| 25 MB/day was a recorded miss | Passes at 20,156,416 B main / 23,789,216 B main+WAL per 24 h |

---

## 5. Blocked / needs the owner

| Item | Why it blocks | Recommendation |
|---|---|---|
| Remaining Phase 1 | This storage/gap slice is the only authorised increment | Review this increment; then authorise process metrics + notifications |
| Process metrics and notifications | Not implemented; criterion 7/13 remain partial | Next bounded slice, with the 2 s foreground baseline |
| Physical sleep/resume and physical tray interaction | Not safely automatable here | Manual acceptance before claiming those paths |
| Phase 3 write path | Requires separate approval | Approve the snooze action when reached |
| Phase 4 sensors | Optional sidecar, MPL obligations, possible elevation | Decide at Phase 4 |

---

## 6. Known limitations of the current state

- The rule engine does not restore its window on restart; only the chart does.
  Gap-aware windows reset rather than inventing continuity, so a restart is a
  deliberate `warming_up` period.
- The 24 h retention and size caps are proven by accelerated tests and a 24 h
  fill, not a wall-clock 24 h process run; process-level 24 h soak remains future.
  At 500 ms the 120 000-row cap (not the 64 MiB page cap) shortens history before
  24 h; the 1 Hz target is met.
- Per-core values are stored at 0.01 % resolution, not raw `f32` bits. Volume
  metadata is immutable per revision, but no historical data is discarded.
- Batch p95 is sub-millisecond, but isolated host/Defender outliers of 16–27 ms
  occurred during the 24 h fill; they are reported, not averaged away.
- Foreground median rose from 1.703 % to 1.869 % and tree private memory ranges
  rose 4.5–20.5 MB; all runs remain under the 3 % CPU budget, but the increase is
  a regression.
- Physical disk writes were not measured. Process write counters are logical I/O
  (including IPC); database file sizes and WAL growth are the storage evidence.
- Process metrics, notifications, security checks, remediation, autostart, CI,
  network capture and macOS/Linux remain absent.
- There is no audit table yet because there are no interventions. When one is
  added it must not share metric retention.
- The tray icon and menu are created by Tauri, but only the tray host window was
  asserted programmatically. Native menu interaction needs a manual pass.
- Sleep/resume, Windows shutdown/logoff and a physical tray Quit are manual
  acceptance items. The WAL was observed at 4.15 MB during the 24 h fill; its
  steady-state bound depends on SQLite's auto-checkpoint and was not measured over
  a wall-clock day.
- The env-gated status-file instrumentation remains in the shell for the
  measurement harness; it is not enabled in normal runs and must be removed or
  replaced by a trace sink before release hardening.
