# Progress

**North Star:** [`GOAL.md`](GOAL.md).
**Current milestone:** Phase 0 conditionally approved; revisions applied.
**Phase 1:** only the lifecycle/resource-budget feasibility spike is authorised;
the rest is not started.

This file records what was executed and observed, not what was written. The
prototype described in §3 was built and measured in a previous session on this
machine; its numbers are real but its scope is narrower than the new Phase 1.

Environment: Windows 11 Home 26300, Intel Core i5-10500H (6C/12T), 15.8 GiB RAM,
WebView2 156.0.4314.42, Rust 1.98.1, Node 24.21.0, Tauri 2.12.5.
Workspace: `C:\Users\azmrk\Documents\GitHub\something` — **not a git repository**
(the `.git` directory is absent; there were no commits to lose).

---

## 1. Phase 0 — verified

| # | Criterion | Evidence |
|---|---|---|
| 1 | Repository and environment inspected | File tree, toolchain versions, OS build, existing crate and shell sources read; prototype gaps identified against the new spec |
| 2 | Reuse survey with licences and rejects | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §1.4, [`DECISIONS.md`](../DECISIONS.md) ADR-001…032 |
| 3 | Module structure and dependency rule | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §3 (core ← platform/store ← shell; no cycles) |
| 4 | Data contracts | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §4 (sample, process, report, policy, schema) |
| 5 | Process and lifecycle model | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §2 (single tray-resident process; state table; shutdown order) |
| 6 | Security sources and limits | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §9 (API, privilege, failure handling per check) |
| 7 | Safety model | [`SAFETY.md`](../SAFETY.md) (risk classes, consent, forbidden actions, audit, emergency stop, action gate) |
| 8 | Testable Phase 1 criteria | [`GOAL.md`](GOAL.md) — 15 criteria, each with a check |
| 9 | Budgets with methods | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §13 |
| 10 | Risks and open decisions | [`ARCHITECTURE.md`](../ARCHITECTURE.md) §15–16 |

These are documentation criteria; "verified" means the document exists, is
internally consistent, and every claim was checked against the repository or a
source, not that the design has been implemented.

### Research performed

| Question | Finding | Source |
|---|---|---|
| Tauri background/tray model | Tray is a core API (`tray-icon`); destroying the last window requests exit; `prevent_exit` must be limited to `ExitRequested { code: None }`; a hidden window keeps WebView2 alive and can be throttled | Tauri system-tray guide, `RunEvent` docs, issue #13511 |
| Does WebView2 exit when the window is destroyed? | Controller disposal shuts down the browser process group if no other webviews share it; Tauri offers no per-process guarantee, so it must be measured | Microsoft WebView2 process model + `ICoreWebView2Controller.Close` |
| Plugin versions | notification 2.6.x, autostart 2.7.x, single-instance 2.5.x; single-instance registers first | Tauri release index |
| Windows security data | Security Center health API; `INetFwPolicy2` (getters only); WUA history (≠ Settings history); Run keys + StartupApproved (undocumented bytes); Task Scheduler COM; `GetExtendedTcpTable` | Microsoft Learn |
| Hardware sensors | LibreHardwareMonitor is MPL-2.0, .NET, some sensors need admin; NVML for NVIDIA; PDH GPU Engine for utilisation; PresentMon (MIT) for frame timing | Project repo, Microsoft/NVIDIA docs |
| osquery | Apache-2.0 OR GPL-2.0; daemon/Thrift extension model, not an embeddable Rust library | osquery repo + SDK docs |
| SQLite choice | rusqlite 0.41 `bundled` (MIT) compiles SQLite from source via `cc`; WAL is a pragma; SQLite allows one writer | crates.io, SQLite WAL docs |
| sysinfo capability | 0.39.6 — **verified by reading the local crate source** — has no GPU API; its Windows `component` feature yields at most one generic "Computer" ACPI zone, not per-core or GPU sensors | `~/.cargo/registry/.../sysinfo-0.39.6/src/windows/component.rs` |

Key sources:
[Tauri system tray](https://v2.tauri.app/learn/system-tray/) ·
[Tauri `RunEvent`](https://docs.rs/tauri/latest/tauri/enum.RunEvent.html) ·
[Tauri release index](https://v2.tauri.app/release/) ·
[WebView2 process model](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model) ·
[Security Center health API](https://learn.microsoft.com/en-us/windows/win32/api/wscapi/nf-wscapi-wscgetsecurityproviderhealth) ·
[`INetFwPolicy2`](https://learn.microsoft.com/en-us/windows/win32/api/netfw/nn-netfw-inetfwpolicy2) ·
[Windows Update Agent](https://learn.microsoft.com/en-us/windows/win32/wua_sdk/portal-client) ·
[LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) ·
[PresentMon](https://github.com/GameTechDev/PresentMon) ·
[osquery](https://github.com/osquery/osquery) ·
[SQLite WAL](https://www.sqlite.org/wal.html) ·
[rusqlite](https://docs.rs/crate/rusqlite/latest).

Not researched further because it does not affect Phase 0 decisions: macOS SMC
crate selection, Linux distro packaging, installer signing.

---

## 2. Phase 1 — status against the new criteria

| # | Criterion | Status |
|---|---|---|
| 1 | Unelevated launch + tray icon | **Partial** — launches unelevated; no tray exists |
| 2 | Close destroys window, WebView2 exits | **No** — closing the window exits the app |
| 3 | Sampling continues with window closed | **No** |
| 4 | Quit < 2 s, no orphan | **Partial** — in-process shutdown measured 0–3 ms; no store to flush |
| 5 | Background CPU ≤ 1 % | **Not measured** — no background mode exists |
| 6 | Background memory ≤ 100 MB | **Not measured** — foreground is 193 MB private |
| 7 | Real CPU/RAM/disk/process match | **Partial** — CPU/RAM/disk verified; process metrics absent |
| 8 | 24 h history survives restart | **No** — bounded in-memory ring only |
| 9 | Retention and row cap | **No** |
| 10 | DB ≤ 25 MB/day, writes ≤ 250 MB/day | **No** |
| 11 | Spike, burst and gap never produce a finding | **Partial** — spike and burst tested; no gap logic |
| 12 | Evidence, window, confidence, limitations | **Partial** — first three exist; `limitations` is absent |
| 13 | Critical-only notifications, deduped | **No** |
| 14 | fmt, clippy, tests, typecheck, build clean in CI | **Partial** — clean locally; no CI |
| 15 | No runtime network connection | **Partial** — no network code exists; not captured on the wire |

Count: **0 of 15 fully verified, 7 partial, 8 not started.** Stated plainly so the
prototype is not mistaken for a finished Phase 1.

---

## 3. Prototype baseline (previous session, kept and extended)

What exists and works: Tauri 2 shell, one sampler thread with interruptible wait,
`sysinfo` CPU/memory/disk capacity, clamped 500 ms–30 s interval, bounded ring
buffer, three sustained-window rules, evidence/confidence UI, 3-column dashboard,
32 unit + 4 integration tests.

Measured (release build, window open, 1 s interval):

```text
sampler tick        0.45–0.55 ms warm, 1.2 ms peak
sampler duty        0.09 % of one core at 500 ms
foreground CPU      1.72–2.03 % of one core (whole tree)
Rust process        10.7 MB private / 33 MB working set
whole app           193–214 MB private / 437–450 MB working set (WebView2)
shutdown            0–3 ms
binary              3.2 MB; frontend 75 kB JS + 4 kB CSS gzipped
```

Two defects were found by measurement rather than review and are recorded because
they shaped the architecture:

1. A single-sample history panicked the window selector on the first tick; fixed
   and covered by a regression test.
2. The first dashboard burned **25 % of one core** idle: an infinite pulse
   animation plus per-update CSS transitions. Removing both (and avoiding SVG
   filters, masks and layout animations) brought it to **1.7–2.0 %**. The rules
   are now part of the design (`ARCHITECTURE.md` §12), not folklore.

### What this baseline does not prove

- Nothing about the closed-window configuration, which is the only configuration
  the background budget applies to.
- Nothing about persistence, retention, process enumeration cost or notifications.
- Nothing about macOS or Linux; those code paths have never run.
- No soak beyond a few minutes; no CI.

---

## 3.1 Review revisions applied

| Review item | Change |
|---|---|
| D1 explicit Quit | Recorded as approved; lifecycle treats Close and Quit as different operations |
| D3 raw 24 h samples | Approved subject to measurement; storage-pressure behaviour (cap, disk full, corruption) specified in ARCHITECTURE §6 |
| D4 first remediation | Replaced startup disable with `settings.snooze_notifications` (app-owned, harmless, reversible, not grantable); startup management deferred |
| D5/D6/D2 wording | Full question + recommendation published in ARCHITECTURE §16.2; explicitly **not** approved |
| Consent vs authorization | Separate concepts, executor-validated authorization, scoped/revocable/risk-limited grants, no grantable process interference (SAFETY §4, ADR-033) |
| Budgets | CPU in one-core and total-system units; private vs process-tree memory; disk writes; sampling overhead (ARCHITECTURE §13) |
| Retention | Metrics evict oldest; audit has its own cap and fails closed at 100 % (ADR-034, SAFETY §8) |
| Privilege boundary | Closed action enum, helper-side allowlist, no arbitrary op from UI (SAFETY §10.1) |
| D7 repository | `git init` + a Phase 0 commit with generated output and local data ignored; done before spike code |

## 4. Bugs and corrections in this Phase 0 pass

| Item | Correction |
|---|---|
| Prior docs claimed "Phase 1 complete" against a smaller definition | Rewritten: the prototype is a baseline, Phase 1 is pending the new gate |
| Prior docs listed "no background service" as a product property | Replaced: the app is tray-resident; only *Quit* stops monitoring (ADR-017) |
| Prior roadmap put security before remediation as separate phases | Merged per the specification: Phase 3 ships read-only checks plus one gated action |
| Prior docs said `sysinfo` covers GPU on Windows | Corrected after reading 0.39.6 source: it does not |
| `ADR-003` ("no SQLite in Phase 1") contradicted the new requirement | Marked superseded by ADR-018 |

---

## 5. Blocked / needs the owner

| Item | Why it blocks | Recommendation |
|---|---|---|
| Phase 1 start | The specification requires architecture approval | Approve, or answer D1–D7 |
| Repository under version control | No `.git`; Phase 1 changes would be unreviewable and unrevertable | Initialise and commit Phase 0 first |
| Phase 3 write path | Any mutation requires explicit approval | Approve the first action (ADR-032) when reached |
| Phase 4 sensors | Optional .NET sidecar, MPL obligations, possible elevation | Decide at Phase 4, not now |

---

## 6. Known limitations of the current documents

- Budgets for the background configuration are targets, not measurements; the
  measurement harness does not exist yet.
- WebView2 process exit on window destruction is documented behaviour, not
  something this workspace has yet observed.
- Windows toast behaviour for an unpackaged app is unverified; if it proves
  unreliable, the notification path needs a tray-native fallback.
- The Phase 1 estimate of DB size (~10–15 MB/day) is arithmetic from row layout,
  not a measurement.
