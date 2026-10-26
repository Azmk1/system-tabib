# Progress

**North Star:** [`GOAL.md`](GOAL.md).
**Current milestone:** Phase 0 approved with revisions; **Phase 1 lifecycle and
resource-budget spike complete** (background passes; foreground marginal).
**Full Phase 1:** not started. Store, process expansion, security and remediation
remain unauthorised.

Environment: Windows 11 Home 26300, Intel Core i5-10500H (6C/12T), 15.8 GiB RAM,
WebView2 156.0.4314.42, Rust 1.98.1, Node 24.21.0, Tauri 2.12.5, single-instance
plugin 2.5.4, Balanced power plan. The app and the measuring shell ran
**unelevated** (`IsInRole(Administrator) = false`, no UAC prompt).

Repository: `C:\Users\azmrk\Documents\GitHub\something`, now a git repository.
Phase 0 is commit `c597a22`; spike changes are uncommitted for review.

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

Criterion 0 is the authorised spike; 1–6 are now verified for the no-store
configuration. 7–15 are the remaining Phase 1 work.

| # | Criterion | Status |
|---|---|---|
| 0 | Lifecycle/budget spike recorded | **Verified** — §3.2 |
| 1 | Unelevated launch, no UAC, tray present | **Verified** — no UAC; `tray_icon_app` window present before and after close |
| 2 | Close destroys window; zero WebView2 children | **Verified** — 343–424 ms, 0 `msedgewebview2.exe` |
| 3 | Sampling continues with the window closed | **Verified** — 4 → 19 samples while closed; `windowOpen=false` |
| 4 | Quit < 2 s, exit 0, no orphan | **Verified** — 526 ms, exit code 0, 0 WebView2 processes |
| 5 | Background CPU ≤ 1 % of one core | **Verified** — 0.041 % one core, 0.0034 % of total system |
| 6 | Background private memory ≤ 100 MB | **Verified** — 10.39 MB p95 |
| 7 | Real CPU/RAM/disk/process readings match | **Partial** — CPU/RAM/disk verified earlier; process metrics absent |
| 8 | 24 h history survives restart | **No** — no store yet |
| 9 | Retention and row cap | **No** |
| 10 | DB ≤ 25 MB/day, writes ≤ 250 MB/day | **No** |
| 11 | Spike, burst and sleep/resume gap never fire | **Partial** — spike and burst tested; gap logic absent |
| 12 | Evidence, window, confidence, limitations | **Partial** — first three exist; `limitations` absent |
| 13 | Critical-only notifications, deduped | **No** |
| 14 | fmt, clippy, tests, typecheck, build clean in CI | **Partial** — clean locally; no CI |
| 15 | No runtime network connection | **Partial** — no network code; not captured on the wire |

Count: **7 verified, 5 partial, 4 not started** (16 criteria including 0).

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
| D2/D5/D6 | Full wording + recommendation published, explicitly **not** approved |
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
measured against this baseline, and refreshing the view less often than the
sampler remains an option if they do not fit.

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

## 4. Bugs and corrections

| Item | Correction |
|---|---|
| Prior docs claimed "Phase 1 complete" against a smaller definition | Rewritten; prototype is a baseline, Phase 1 is now partially verified |
| Prior docs said "no background service" | Replaced by tray-resident lifecycle; only Quit stops monitoring |
| Prior roadmap merged security and remediation | Kept as Phase 3 per specification |
| Prior docs said `sysinfo` covers GPU | Corrected after reading the crate source: it does not |
| `ADR-003` contradicted the new persistence requirement | Superseded by ADR-018 |
| Dangling ADR-016 sentence ended up under ADR-032 | Restored to ADR-016 |

---

## 5. Blocked / needs the owner

| Item | Why it blocks | Recommendation |
|---|---|---|
| Full Phase 1 | Only the spike was authorised | Review the results, then authorise store/process/notifications |
| D2, D5, D6 | Explicitly not approved | Decide before the corresponding UI/notification work |
| Phase 3 write path | Requires separate approval | Approve the snooze action when reached |
| Phase 4 sensors | Optional sidecar, MPL obligations, possible elevation | Decide at Phase 4 |

---

## 6. Known limitations of the current state

- The app has no persistence; closing the window keeps monitoring, quitting ends
  it. That is the approved model, not a defect.
- The tray icon and menu are created by Tauri, but only the tray host window was
  asserted programmatically. Menu interaction needs a manual pass.
- The 10-minute run is a single sample on one machine; variance is unmeasured.
- The foreground tree memory (~195 MB) is WebView2's cost and is reported, not
  budgeted.
- The spike's status-file instrumentation is env-gated and marked for removal
  when the store lands.
