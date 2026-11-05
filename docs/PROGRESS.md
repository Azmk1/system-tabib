# Progress

## Phase 3C — Slowdown investigation sessions (2026-11-03)

Phase 3C turns the existing samplers into a user-controlled before/after
investigation. It adds no collector, sampler thread, timer or network path. The
shell observes the existing one-second system samples and five-second process
passes only while a session is active, keeps a bounded in-memory window, and
persists one small summary document per session.

### Workflow and state machine

The user starts a session, records a baseline, marks the slowdown moment, keeps
observing, and ends. The states are `recording_baseline`, `recording_slowdown`,
`completed`, `insufficient`, `interrupted`, and `expired`.

- Baseline: minimum 20 s, marked by the user, maximum 120 s. A session not marked
  by the maximum expires and is saved without a comparison.
- Slowdown: minimum 20 s, maximum 300 s, then automatic completion.
- Active observations: hard cap 512; process rows per observation: 24, a union of
  the top CPU, private-commit and working-set rows.
- Closing the dashboard does **not** end a session. The tray process keeps the
  samplers and the active window. Quitting saves an interrupted session. A
  restart preserves the stored state and converts an active document to
  `interrupted` rather than pretending it continued while the process was gone.

### Comparison method

Each active observation combines the latest system sample (total CPU, physical
memory) with one process pass (commit, private/working sums, process identity
rows). If the system sample is older than 15 s it is not borrowed; missing
counters stay null. A process identity is `(pid, started_at_ms)`; PID alone is
never used, so reuse creates an appeared/disappeared pair.

The comparison reports average/peak available RAM, physical use, commit charge,
commit ratio, total CPU, private-commit sum and working-set sum for both windows.
Process deltas report first/last private and working values, CPU averages and
change, and whether the process had a sustained CPU pattern. A process that
appears in the slowdown has no invented baseline: its baseline is null and its
change is marked as an appearance, not a zero measurement. Working-set and
private-commit sums remain overlapping observations, never a RAM partition.

CPU remains one-core normalized where the sampler provides it; machine share is
derived from the logical-core count. Elevation of total CPU without a retained
process lead is explicitly `unattributed`. The engine does not sum process CPU
into the total and does not turn a correlation into a cause.

### Findings and missing signals

Findings carry severity, confidence, both window references, supporting metrics,
process identities, limitations, and a safe next step. Current rules cover:
memory pressure increasing, process growth, total CPU without an observed leader,
process churn, insufficient evidence, and no thresholded change. Every finding
says a change is a correlation. No finding recommends termination, startup
disabling, service changes or optimization.

Disk activity and hard-fault/paging counters are **not collected**. They are
listed as missing signals; Phase 3C does not invent them. Process samples are
five-second observations; window gaps split the evidence and are shown.

### Persistence and retention

SQLite schema v3 adds `investigation_session(id, started_at_ms, updated_at_ms,
doc_json)`. Only the bounded summary document is stored, at start, mark, end and
interruption; raw session observations stay in memory. The existing
`doctor-store` writer owns the only connection and gives session transitions
priority over telemetry batches. WAL and the 64 MiB page ceiling remain in force.

Saved summaries are capped at 12 and retained for 30 days; the writer prunes on
session writes and startup. Corrupt or future-format metadata is skipped and
counted, never allowed to abort startup. A failed queue write leaves the live
session usable in memory and reports that it could not be queued.

### Verification

| Gate | Result |
|---|---|
| Focused session tests | 16 passed: core state/evidence rules, store round-trip/retention/corrupt metadata, shell sample assembly and saved-order bounds |
| Full Rust workspace | 288 passed, 2 ignored live probes, 0 failed |
| Formatting / strict Clippy | clean |
| Frontend | typecheck clean; production build 351.70 kB JS / 42.50 kB CSS (gzip 98.82 / 7.74 kB) |
| Canonical release | 5,826,048 B; SHA-256 `0f72fd635854c19e8612b39f8620debc5f47b2b659a6950ff70831482bd1165f`; shutdown trace absent |
| Lifecycle ×2 | 20/20 cycles each. Run 1: startup 638 ms, first close 450 ms, close p95 640 ms, quit 599 ms. Run 2: 889 / 399 / 608 / 549 ms. Both: sampling and process sampling continued closed; 0 WebView2 survivors; exit 0 |
| Native tray (callback-opened menu, 5 trials) | 5/5: activation verified by menu dismissal, Quit 282–1,105 ms, exit 0, 0 WebView2 survivors, no trial left the host running. The earlier 15 s failure was an unverified synthetic click in the harness, not a shutdown defect (ADR-069) |
| Persistence (isolated data) | 4/4: an active session survived dashboard close/reopen with the same id and an advanced clock; graceful Quit persisted `interrupted` with the documented reason and no comparison claim; a completed session reloaded with 11 process deltas and 2 findings; a corrupt summary was counted, skipped and noted while valid history stayed readable; 23 stored rows were pruned to the 12-summary bound |
| Endurance (closed dashboard, 600 s) | 604.9 s uninterrupted (no interruptions); startup 878 ms; tree CPU 0.31 % of one core, memory p95 11.6 MB, 0 WebView2 processes for the whole window; budget overall true (CPU ≤ 1 %, memory ≤ 100 MB, WebView released); DB main −1,486,848 B and WAL +613,880 B (main+WAL −872,968 B); 610 rows stored, 0 dropped, peak pending 15/64; flush average 387 µs, peak 13,649 µs; 620 notification evaluations, 0 submitted, 0 failed |
| Harness self-test | 17 checks, 0 failures; unsafe inputs refused, unrelated processes survived, and tray evidence rejects an unverified Quit |
| Controlled real-machine session | completed: 22.0 s baseline (4 samples) and 27.0 s slowdown (6 samples); available RAM -33,202,859 B; commit 222,348,970 B; total CPU 18.20 pp; 0 appeared / 0 disappeared identities; PowerShell workload 264,421,376 B private and 76,288,000 B working set, 96.00 pp/core; UI rendered the comparison and 2 findings; quit exit 0 |

### Real-machine session reading

The controlled PowerShell workload was started **after** the user mark. It was
the top process change: roughly 253 MiB private, 73 MiB working set and 99 % of
one core. The report identified it as an appeared process and did not claim it
caused the slowdown. Physical memory changed by only about 13 MiB and physical
pressure did not rise; commit rose about 216 MiB. That is the expected limitation
of a bounded 192 MiB allocation against a 16 GiB machine, and it demonstrates why
the comparison separates available RAM, commit and per-process change.

### Remaining limits

- No disk-activity or hard-fault/paging counters; the report says this instead of
  inferring those signals.
- Five-second process cadence can miss a short-lived spike; only the top 24
  process rows per observation are retained.
- A session is observational. It cannot establish that a process, startup entry
  or service caused the slowdown.
- An application restart preserves the summary but cannot continue the sampling
  window; the session is marked interrupted.
- Session summaries share the 64 MiB database ceiling and are capped at 12; a
  storage failure is surfaced and does not silently rewrite old summaries.

### Proposed Phase 3D

Add disk/paging counters only with a measured, bounded source and clear sampling
semantics; add verified publisher/signature evidence and bounded Task Scheduler
enumeration; then consider a reviewed, reversible startup-management action.The next milestone must keep the observation/action boundary and the non-causal
language.

## Phase 3C.1 — Acceptance safety hardening (2026-11-05)

Phase 3C acceptance still contained the last forced-termination path. The
controlled session called Node's `kill()` on its workload and, after a failed
Quit, on the application, so a surviving process could be cleaned up instead of
failing the gate. The tray evidence stopped at exit code 0 and did not require
the owned WebView2 descendants to be gone, and the five-trial evidence came from
a temporary script that was not committed.

### Safety changes

- The controlled workload now stops through a control file written inside its
  run directory. Its 55 s bound remains as natural completion. The harness waits
  up to 15 s for the cooperative stop; a workload that does not stop is a
  recorded failure and is left running.
- The application is only asked to Quit through `quit_app`. A host still running
  afterwards is recorded (`appLeftRunning`) and left untouched. There is no
  termination fallback, by handle or by name.
- `Test-TrayQuitEvidence` now requires the observed owned-WebView2 count to be
  present and zero. A missing count fails instead of being read as zero.
- `scripts/acceptance-phase3c.ps1` is the standard gate: safety self-test, five
  native tray trials, then the controlled session. It re-applies the evidence
  rule to every trial and stops further trials if one leaves the host running.
  Tray results are written to explicit files, so a warning cannot corrupt the
  parsed evidence.
- The harness self-test now has 23 checks, including a static scan that rejects
  termination primitives in the session script, an identity-changed owned
  process that finishes naturally, a path outside the run, a surviving process,
  a WebView2 survivor and a missing descendant count.

### Verified results

| Gate | Result |
|---|---|
| Harness self-test | 23 checks, 0 failures |
| Phase 3C gate | passed: self-test + 5/5 native tray trials + controlled session |
| Native tray trials | 5/5: physical click dismissed the menu, Quit 78–313 ms, exit 0, 0 owned WebView2 descendants, no host left running |
| Controlled session | completed: 22.0 s baseline (4 samples), 27.0 s slowdown (5 samples); available RAM −1,912,832 B; commit +250,328,883 B; total CPU +6.07 percentage points; PowerShell workload +267,284,480 B private, +77,246,464 B working set, 99.54 pp of one core; 2 findings; comparison rendered; workload stopped cooperatively in 4.9 s; Quit exit 0 |
| Focused tests | 16 passed: 12 core investigation, 2 store round-trip/retention, 2 shell assembly/order |
| Full Rust workspace | 288 passed, 2 ignored live probes, 0 failed |
| Formatting / strict Clippy | clean |
| Frontend | typecheck clean; production build 351.70 kB JS / 42.50 kB CSS (gzip 98.82 / 7.74 kB) |

No application runtime code changed, so the canonical release was not rebuilt
and the ADR-069 lifecycle and endurance results remain the latest evidence for
the same binary (5,826,048 B, SHA-256
`0f72fd635854c19e8612b39f8620debc5f47b2b659a6950ff70831482bd1165f`). The gate
ran against that binary.

### Remaining limits

- The synthetic pointer click remains unreliable for a callback-opened menu; the
  harness falls back to menu messages and records which method worked.
- A process that survives Quit is deliberately left running. The gate reports it
  and stops; recovery is manual, by design.
- The cooperative workload channel is polled during its CPU loop; the observed
  stop took 4.9 s, inside the 15 s bound.
- The crash and irreversible-purge harnesses still terminate processes as
  deliberate fault injection; they are outside the Phase 3C acceptance gate and
  were not run here.


## Phase 3B — Performance impact and memory-pressure analysis (2026-11-03)

Phase 3B adds no collector and no write path. It turns the existing system
history, five-second process snapshot and cached startup inventory into one
deterministic explanation of memory pressure and CPU activity.

### Architecture

`doctor-core::performance` is a pure function. The shell takes one
`investigation_snapshot()` and the current system dashboard, maps the cached
startup report into compact path-match evidence, and calls `analyze` on demand.
There is no new thread, timer, database table, network call or continuous scan.
The startup inventory is still read only when the user asks for it; the
performance command reuses the last successful report and clears it when the
dashboard closes.

The report contains memory accounting, CPU activity, bounded contributors,
startup associations, deterministic findings, evidence sources, confidence and
limitations. It is recomputed from scratch for each request, so the same snapshot
always produces byte-identical JSON.

### Memory accounting

Four observations are kept separate: physical RAM used/available, process
working-set sums, private commit, and system-wide commit/cache/kernel counters.
The report never adds them into a physical-RAM total. `workingSetNotCoveredBytes`
is labelled as coverage, not an "unattributed" partition, because shared pages
appear in several working sets and cache/kernel memory is system-wide.

Pressure levels use physical use and commit ratio independently: moderate at
70 % / 75 %, high at 85 % / 90 %, critical at 92 % / 95 %. The explanation says
which thresholds drove the combined label. A high commit ratio is reported
separately when physical use is low, because commit charge is not residency.

### CPU attribution

The report reuses the existing one-second system history and the process rules'
sustained-CPU classification. Process CPU remains normalized to one logical core;
a per-machine share is derived from the logical-core count. It never sums process
CPU into a system total, never recomputes a delta from a second collector, and
never attributes activity between samples. Sustained, repeated and transient
highs are counted separately; elevated total CPU without a sustained process lead
is labelled unattributed rather than assigned to the largest process.

### Startup correlation

Only entries with an unambiguous absolute `.exe` path and an exact executable
path match in the reused sample are associated. The core verifies the PID +
creation-time identity again, so a recycled PID cannot inherit an association.
Confidence is Medium for a fresh single match and Low for stale or multiple
matches; path equality is never described as proof of launch. A disabled entry
is displayed but cannot produce a resource-heavy startup finding. The report
distinguishes "startup inventory not run" from "no match found".

### Bounds

Contributors are capped at 12 (top six private-commit plus top six working-set,
deduplicated); startup associations at 20; system history at 60 downsampled
points; process history remains the existing 12 points. A process sample older
than 15 s is stale evidence. The analysis is synchronous and bounded by these
inputs, so there is no cancel button and no hidden worker to leak.

### Verified results

| Gate | Result |
|---|---|
| Focused performance tests | 22 passed: physical vs private commit, commit-only pressure, overlapping counters, coverage, trends, stale/missing samples, identity reuse, missing access, CPU normalization, sustained vs transient, startup path/disabled/partial cases, determinism |
| Full Rust workspace | 272 passed, 2 ignored (live startup and live performance probes, run separately); 0 failed |
| Formatting / strict Clippy | clean (gate log) |
| Frontend | typecheck clean; production build 334.53 kB JS / 40.91 kB CSS |
| Canonical release | 5,650,432 B; SHA-256 `393b5ab3d505b9a013ca90174e33a831173b3c343685cdb38aede17f0d4c7ea4` |
| Lifecycle ×2 | 20/20 cycles each. Run 1: startup 1,351 ms, first close 1,909 ms, quit 536 ms. Run 2: 612 / 409 / 551 ms. Both: sampling and process sampling continued closed; 0 WebView2 survivors; exit 0 |
| Native tray | menu `Open Dashboard` / `Quit System Doctor`; reopen 70 ms, ready 543 ms, quit 218 ms, exit 0, 0 survivors |
| Endurance (closed dashboard, 600 s) | 604.6 s with the dashboard closed: 620 ms launch to window; 0.158 % of one core (0.0131 % of all cores); 11.43 MB private p95 (11.49 MB max); 34.21 MB working-set p95; WebView2 released; reopen 688 ms; pass |
| Harness self-test | 13/13 unsafe inputs refused; unrelated PowerShell and WebView2 processes survived |
| Real-machine analysis | 22 focused tests passed; live probe: 71.4 % physical use, 176 readable + 160 inaccessible rows, 5 startup matches, 9 contributors, 1 Info coverage finding; deterministic on repeat |

### Real-machine findings (acceptance host)

At the probe snapshot: 12.13 GB of 16.99 GB physical RAM in use (71.4 %),
4.86 GB available; commit 15.81 GB of 33.99 GB (46.5 %); readable private
commit sum 9.52 GB; readable working-set sum 10.87 GB; largest readable working
set 527 MB (ChatGPT); 176 readable processes and 160 inaccessible rows. One
finding: memory attribution is incomplete (Info), because 160 rows could not be
opened and cannot be counted as zero. No high/critical physical-pressure finding
passed its threshold.

Five startup entries matched running processes by exact executable path:
Adobe Acrobat Synchronizer (disabled, 2 PIDs), GlobalProtect (enabled, 1),
Microsoft Edge AutoLaunch (disabled, 19), RtkAudUService (enabled, 1) and
SecurityHealth (enabled, 1). The disabled Edge entry is shown with disabled
context and produced no startup-impact finding; its processes may have been
started another way. The startup source was partial (TaskCache unavailable), so
the report says partial rather than complete.

### Task Manager comparison

`Get-Process` returned 336 processes at the comparison moment; the report had 176 readable + 160 inaccessible rows, the same 336-row population. Top private bytes agree: Edge 626.6 MiB (report 626.6 MiB), ChatGPT 435.9 MiB (435.9 MiB), and three more Edge rows at 421.9 / 400.7 / 398.0 MiB (report 421.9 / 400.7 / 398.0 MiB). The report’s largest working set, ChatGPT at 502.8 MiB, matches `Get-Process.WorkingSet64` at 502.8 MiB. Sums differ because `Get-Process` still cannot read every protected process and working sets double-count shared pages: readable private sum 9,074 MiB vs 10,966 MiB across accessible rows, and readable working-set sum 10,367 MiB vs 13,799 MiB. Memory Compression (878.6 MiB) is system-managed, not a user process.

### Remaining limitations

- Working sets overlap; closing a process does not guarantee reclaiming its whole
  working set, and the analysis makes no reclaim promise.
- Commit charge can exceed physical RAM and is not a partition of it.
- System history is downsampled and only describes direction, not byte-precise
  accounting; process history is 12 points and resets at a gap.
- Foreground/background is not classified and short-lived processes can be missed.
- Startup correlation is path equality, not a launch record. Disabled/unknown
  entries remain ambiguous. TaskCache is still partial evidence and no task
  enumeration is attempted.
- Processes protected from a standard user token are absent from readable sums.
  The tool never elevates to fill the gap.

### Proposed Phase 3C

Verified publisher/signature and revocation evidence; bounded Task Scheduler
enumeration with an explicit timeout and no forced helper termination; shortcut
target resolution; service runtime/trigger state; and restart/impact evidence
from retained samples. Startup management and automatic optimization remain out
of scope.

## Phase 3A — Read-only startup and background-process investigator v1 (2026-11-02)

Phase 3A adds no write path. It inventories the sign-in mechanisms Windows exposes
without elevation and reuses the existing five-second process sampler for a
bounded background-process view.

### Supported sources

| Source | What is read | Status |
|---|---|---|
| HKCU Run | values once (the key is shared between registry views) | complete where readable |
| HKLM Run | 64-bit and 32-bit views | complete where readable |
| StartupApproved | Run and StartupFolder binary state | enabled, disabled or **unknown**; never guessed |
| Startup folders | current-user and common | directory entries; shortcut targets unresolved |
| Services | Start, Type, ImagePath, DisplayName | Automatic, Manual and Disabled; boot/system/driver entries excluded; runtime state not queried |
| Scheduled tasks | TaskCache registry tree | **partial evidence only**; Task Scheduler was not queried |

### Why scheduled tasks are partial

Task Scheduler enumeration can block indefinitely on a slow or protected task
store. This phase forbids killing a helper and forbids elevation, so it reads the
bounded `TaskCache\Tree` registry cache instead. That names cached tasks but does
not prove an action, trigger, enablement or current existence. The source is
labelled `partial` or `unavailable`, and the UI says the cache is not an
enumeration. On the acceptance machine the key was unreadable; the report said so
rather than presenting an empty list as truth.

### Process snapshot

The investigator calls `ProcessMonitorHandle::investigation_snapshot()` once. It
returns the latest collector pass and its shortlist/history under one lock. No
second sampler exists and no CPU delta is recomputed. Rows carry PID + creation
time, CPU, private commit, working set, access state and — only when the creation
time still matches — executable path and session. The collector's 512-row cap is
reported when it is hit.

### Honesty rules

- A sample older than 15 s is labelled stale; running matches describe that sample,
  not the present. A path match does not prove the Run entry launched the process.
- A missing match does not prove an app is stopped. Unknown approval is not
  disabled. A source that is missing, denied or capped is not an empty source.
- Findings reuse the existing sustained-CPU and private-growth rules. Additive
  observations cover 1 GiB+ private commit, labelled single-sample or sustained
  across retained history. No process is called unnecessary, malicious or safe to
  disable; a service is never recommended for disabling.
- Publisher/signature verification is deferred to Phase 3B. No filename heuristic
  stands in for a signature, and the UI marks the publisher as unverified.

### Bounds and cancellation

One on-demand worker, a cooperative cancellation flag, a 10 s elapsed budget
checked between registry, folder and task steps, and a 2,048-item cap. Win32
registry calls cannot be interrupted mid-call; the report says when the budget,
cap or cancellation stopped collection. Closing the window requests cancellation.

### Read-only guarantee

A unit test scans the platform source for mutating or terminating APIs (registry
write/delete, service control, process creation/termination, filesystem
write/delete, shell execute, Task Scheduler). Any future introduction fails the
suite. There is no elevation, no startup disabling, no service change, no registry
write and no automatic optimization.

### Acceptance infrastructure repaired

- Rust shell fixtures moved out of the user profile and into
  `C:\SystemDoctorTestFixtures\run-<id>`. One verified run is used per test
  binary, its marker content is checked, reparse points and redirected roots are
  refused, and no fixture is created outside that root.
- `Stop-OwnedProcess` is graceful-only: it requests that the tracked process's
  main window close and never calls `Stop-Process`. A failed request leaves the
  process untouched and is warned. The duplicate forced-stop helper in
  `spike-lib.ps1` was removed, with a graceful fallback for harnesses that do not
  source `acceptance-lib.ps1`.
- The harness self-test now also fails if `acceptance-lib.ps1` or the Phase 3A
  lifecycle/endurance harnesses reintroduce a forced `Stop-Process`.
- Crash and irreversible-purge harnesses remain disabled. No purge test ran and
  protected-path policy was not changed.

### Verified results

| Gate | Result |
|---|---|
| Focused startup tests | 14 passed: registry parsing, folder parsing, approval state, service/driver filtering, staleness, identity matching, caps, cancellation, partial sources, read-only source scan |
| Full Rust workspace | 250 passed, 1 ignored (the live-machine acceptance test, run separately); 0 failed |
| Formatting / strict Clippy | `cargo fmt --all -- --check` clean; `clippy --workspace --all-targets -D warnings` clean |
| Frontend | typecheck clean; production build 322.66 kB JS / 39.16 kB CSS |
| Canonical release | 5,550,080 B; SHA-256 `169c6ab0470cefd0f5bf6900fc466a634ed7a5812e8845266ae8d42968a8d719` |
| Lifecycle ×2 | 20/20 cycles each. Run 1: startup 795 ms, first close 1,119 ms, quit 560 ms. Run 2: 611 ms, 473 ms, 517 ms. Both: sampling and process sampling continued with the window closed; 0 WebView2 survivors; exit 0 |
| Native tray | menu `Open Dashboard` / `Quit System Doctor`; reopen 72 ms, ready 575 ms, quit 235 ms, exit 0, 0 survivors |
| Endurance (closed dashboard, 600 s) | 600 s with the dashboard closed: 607 ms launch to window; 0.337 % of one core (0.0281 % of all cores); 11.94 MB private p95 (12.44 MB max); 40.96 MB working-set p95; WebView2 released; pass |
| Harness self-test | 13/13 unsafe inputs refused; unrelated PowerShell and WebView2 processes survived |

### Real-machine inventory (acceptance host)

- 406 entries and 348 process rows in 49 ms, sample age 577 ms.
- 15 Run values: 10 current-user and 5 machine; StartupApproved marked 4 enabled,
  10 disabled and 1 unknown. 1 Startup-folder shortcut (Tailscale, disabled).
- 390 service entries; 447 boot/system/driver entries were excluded.
- Scheduled tasks: `unavailable` — the TaskCache key could not be read without
  elevation, so no task evidence was shown.
- 7 findings, all direct or reused evidence. Example: Adobe Acrobat Synchronizer's
  executable was sampled in two processes; the finding states that this does not
  prove the Run entry started them.

### Task Manager comparison

`Get-Process` reported 344 processes while the app retained 348 sampled rows;
the difference is inaccessible system processes and sampling skew. The top
working-set rows agree within measurement noise: Roblox Studio 2.13 GB vs 1.99 GB,
node 751 MB vs 674 MB, ChatGPT 484 MB vs 478 MB, Edge 429 MB vs 402 MB. Private
commit is deliberately not compared to Task Manager's private working set.

### Known limits and deferred work

- Task Scheduler enumeration, task actions/triggers and enablement.
- Shortcut (`.lnk`/`.url`) target resolution and per-user approval for shortcuts.
- Publisher/signature verification; service runtime state and triggers; delayed
  automatic starts.
- Foreground vs background classification and restart/impact history. The snapshot
  includes every sampled process, not only background ones.
- 32-bit-only Windows and localization of indirect service display names.
- TaskCache readability depends on privileges; the UI reports the gap.

### Proposed Phase 3B scope

Publisher and signature verification for inventory targets; bounded Task
Scheduler enumeration with an explicit timeout and no forced helper termination;
shortcut target resolution; service runtime state and trigger configuration;
per-user sessions; and restart/impact evidence from retained samples. Any startup
*management* remains a separate reviewed write phase.


## Phase 2E — stabilization gate passed, permanent purge still disabled

Phase 2E added no new write capability. Its only product change is that the
dormant permanent-purge prototype is now **denied in every layer** — core policy,
platform executor, Tauri command surface and the frontend — and the acceptance
harnesses were rebuilt around one authorized fixture root and verified process
ownership.

**Why purge is blocked.** The prototype deletes descendants through paths rather
than a fully verified non-following handle-relative chain, so a reparse or
ancestor substitution between verification and deletion can redirect it. Nested
content identity is not proven unchanged, and the traversal can collect unbounded
names. An irreversible action cannot be shipped on that evidence.

**How the gate is enforced.**

- `doctor-core::purge` keeps the dormant model and reconciliation logic but its
  policy denies every preview, including malformed, expired, replayed and
  manually constructed authorization. A full audit journal refuses new attempts;
  existing attempts are retained rather than pruned.
- `doctor-platform`'s executor returns a denial before any filesystem call. Its
  destructive test source is excluded with `#[cfg(any())]` so it can be reviewed
  but never compiled into a test binary.
- The Tauri command surface refuses preview and execution unconditionally, and
  the frontend disables review and execute controls and guards their handlers, so
  a stale or hand-built payload cannot reach the backend.
- Unreadable audit history fails closed: inventory and restore are blocked, and
  restore is refused for any recorded outcome other than `NotAttempted`.
- Protected-path policy was not weakened. Rust tests that need a cleanup fixture
  use an explicitly authorized root outside the repository.

**Acceptance harness repair.** Fixtures now live only in
`C:\SystemDoctorTestFixtures`, in one exclusively created `run-<guid>` directory
per run with a marker file. The shared library refuses an unverified root, a
preexisting fixture, a reparse-point path, a foreign application-data location and
an unrelated process. Application data and the WebView2 profile are scoped into
the run directory. Processes are tracked by PID and creation time, WebView2
ownership is derived from the launched process's ancestor chain, and termination
refuses anything the harness did not start. `scripts/crash-purge.ps1` (irreversible)
and `scripts/crash-cleanup.ps1` (needs a non-canonical fault build) remain
unconditionally disabled, and `scripts/spike-cdp.mjs` rejects every `purge*`
action.

**Verified results (final artifact `system-doctor.exe`, 5,491,200 B,
`b1d998c6d542515966cad91b9e5df270cc2c731b4d788f92cad283470540303e`).**

| Gate | Result |
|---|---|
| Harness self-test | 13/13 unsafe inputs refused; unrelated PowerShell and WebView2 processes survived |
| A — focused safety/audit | 35 tests: 13 core purge, 1 platform denial, 21 shell cleanup/audit |
| B — workspace/fmt/clippy | 236 tests passed; `fmt --check` clean; `clippy -D warnings` clean |
| C — frontend | typecheck clean; production build 313.89 kB JS / 39.16 kB CSS |
| D — canonical release | `tauri build --no-bundle --features custom-protocol`, 3 m 02 s |
| E — lifecycle ×2 | 20/20 cycles each; startup 708/661 ms; first close 427/470 ms; quit 555/539 ms; 0 WebView2 survivors |
| F — native tray | menu `Open Dashboard`/`Quit System Doctor`; reopen 86 ms; ready 984 ms; quit 220 ms, exit 0; 0 survivors |
| G — endurance (closed) | 605.9 s; 0.284 % of one core; 11.93 MB private p95; 34.18 MB tree p95; 618 samples; 0 WebView2 |
| H — quarantine/restore | 4 candidates, 3 moved and 3 restored; preview 0.52 s; execute 0.53 s; quarantine empty after restore |

**Remaining unfinished.** Permanent deletion is not implemented and must not be
enabled from this state: the traversal, content-identity and bounded-name problems
above still need a redesign and a separate safety review with irreversible-action
consent. Purge acceptance was never run. The two crash harnesses stay disabled.
Fixture run directories are intentionally left in place rather than recursively
deleted.


## Phase 2D — Quarantine inventory, recovery proof and purge contract (implemented 2026-10-31; awaiting review)

Phase 2D adds no second write action. It makes Phase 2C's quarantine accountable:
every journal-known entry is classified from metadata, a restore is serialized and
journaled before it starts, and the irreversible purge the quarantine will
eventually need exists only as a reviewed contract in `doctor-core` with no
platform, shell or UI binding. A real process-kill harness now exercises capture
and recovery at four crash points.

### Quarantine inventory

`quarantine_inventory` reads the schema-v1 journal and observes each referenced
entry without recursing into it and without reading file contents: existence,
accessibility, directory type, reparse state, file identity, whether the original
path exists, and whether that path carries the journal's identity. Each entry is
classified as `captured`, `restored`, `missing`, `inconsistent` or `uncertain`,
with a sentence of detail and `can_restore` only where a restore would not
overwrite anything. Entries on disk that no journal operation references are
counted, never adopted. The result is sorted by capture time and bounded by the
50-operation journal. The Cleanup panel shows original path, size, age and
status; restoring an inventory item uses the same two-step confirmation as an
operation target.

Classification is deliberately conservative. A completed but unrecorded restore
is reported as `restored` only when the original path carries the journal's file
identity; a recreated path with a different identity stays `uncertain`. An
interrupted restore whose quarantine entry survives can be retried; one where
both paths exist is `inconsistent` and refuses to act. A journal entry recorded
as `moved` whose quarantine entry cannot be identity-verified is not presented as
recoverable.

### Authorization and concurrency hardening

- Expiry is its own block reason (`PreviewExpired`) instead of the generic "not
  checked", so the UI can say the preview went stale without implying the
  candidate was never observed.
- Redeeming a preview also compares the scan root and the scan's finish timestamp,
  not only the preview id, so a preview cannot be replayed against a rescan of the
  same root.
- `execute` consumes the preview under the service lock; two simultaneous
  requests produce exactly one operation.
- A restore is one synchronous, confirmed, identity-checked handle rename. A
  `restoring` guard rejects a second restore and rejects execution while it runs,
  so two reverse renames cannot race.
- A new scan and dashboard close/Quit each invalidate the in-memory preview.

### Real process-kill recovery

`scripts/crash-cleanup.ps1` builds the shell with the `cleanup-faults` test hook,
drives disposable fixtures through the shipped UI, kills the real process at a
deterministic pause, restarts it, and checks the journal, the filesystem and the
inventory. Final run (`artifacts/p2d-crash-recovery.json`), all five checks true:

| Kill point | Recovered state |
|---|---|
| Before quarantine rename | original present, journal `failed`, no move claimed, no silent retry |
| After quarantine rename | journal `moved` only after identity verification; inventory `captured`; restore returns it |
| Before restore rename | journal `restore_interrupted`, entry intact and retryable; inventory `uncertain` with retry guidance |
| After restore rename | inventory `restored` by original identity; journal outcome deliberately not rewritten |

The audit journal was present in every scenario. This replaces the Phase 2C
limitation that crash behavior was only reconstructed from persisted journal
records: the process is now actually terminated mid-operation.

### Foreground memory attribution

Phase 2C recorded 482–568 MB open-dashboard peaks and left them unexplained.
`scripts/measure-foreground-memory.ps1` profiles three release runs by stage and
by process, plus one six-cycle probe:

| Stage | Host private | WebView2 GPU-process private | JS heap |
|---|---|---|---|
| Cold launch | 9.0–9.6 MB | 5.6–116 MB (startup sampling race) | 2.2 MB |
| Dashboard idle | 10.7–11.9 MB | 102–115 MB | 2.7–2.9 MB |
| After scan | 10.9–11.9 MB | 156–184 MB | 3.4–3.5 MB |
| After cleanup preview | 11.3–11.9 MB | 239–246 MB | 3.5–3.6 MB |
| After restore | 11.3–12.0 MB | 276–307 MB | 3.9–4.1 MB |
| Second cleanup cycle | 11.5–11.9 MB | 495–528 MB | 3.1–3.3 MB |
| Cycles 3–6 | 11.9 MB | 414–441 MB (plateau) | — |
| Dashboard closed | 11.4–12.6 MB | 0 (all children gone) | — |

The host never exceeds 12 MB private, the JS heap stays below 4.3 MB and the DOM
never exceeds 668 nodes. Growth is confined to WebView2's GPU process and
plateaus after the second full cycle rather than growing per cycle. No app-side
leak is present in the measurement; the peak is a software-rasteriser high-water
mark, recorded as an environmental outlier. Dashboard interactions require the
DevTools port, so a CDP contribution cannot be excluded and is stated as a
limitation rather than hidden.

### Purge contract (designed, not exposed)

`doctor-core::purge` is a schema-v1 contract with no platform, shell or UI
binding. It accepts only a `captured`, freshly re-verified entry; ambiguous
entries become blocked items rather than silently disappearing. The preview is
fresh, one-shot, item-bounded (32) and consent-bound; the audit record is bounded
(50 attempts, 2 MiB) and rejects unknown fields; an in-flight attempt is never
promoted to success by a crash; cancellation stops between items and reports
partial truthfully; size estimates saturate. Nothing in this milestone can purge:
the module is exported from `doctor-core` and unused elsewhere, and the UI still
states that this build has no purge or permanent-delete action.

### Gates

- `cargo test --workspace`: **224 passed, 0 failed** (54 cleanup-related: 17 core
  policy, 8 purge contract, 14 platform, 15 shell).
- `cargo fmt --all -- --check`: clean. `cargo clippy --workspace --all-targets --
  -D warnings`: clean; the cleanup worker input is bundled into `RunRequest`
  rather than suppressing `too_many_arguments`.
- `npm run build`: clean; 300.86 kB JS / 38.10 kB CSS.
- Canonical `npm run build:release`: clean. Binary 5,398,528 B, SHA-256
  `50b99e9458f1db2313a99c0626181d06c32d436d60e49aaabdd56225fef2b49f`.
- 20-cycle lifecycle, final build, two runs (`artifacts/p2d-lifecycle-final.json`,
  `...final2.json`): both 20/20 passed with no failures.
- Native tray, final build (`artifacts/p2d-tray-final.json`): passed; menu showed
  Open Dashboard and Quit System Doctor; reopen 66 ms, ready 890 ms, Quit 220 ms,
  exit 0, zero WebView2 children.
- Ten-minute closed-dashboard budget, final build
  (`artifacts/p2d-idle-budget.json`): **605.6 s uninterrupted**, **0.315 % of one
  core / 0.0262 % of total**, **12.42 MB private p95 / 12.52 MB max**, **33.25 MB
  working-set p95**, zero WebView2 processes, reopen 634 ms, 619 samples, 4,805
  rows, 0 dropped rows, 124 process passes (last 10.1 ms / peak 26.6 ms), store
  flushes 472 µs avg / 16.6 ms peak, 0 dropped. Budget passed.

### Known limits

- No purge exists, so quarantine still does not reclaim space. The contract is
  not an authorization and cannot be invoked.
- Inventory is bounded by the retained journal; quarantine entries older than the
  journal are reported as an unknown-entry count, never adopted.
- The crash harness uses a test-hook build; kill points are deterministic pauses,
  not random power loss or storage failure.
- Foreground stages require the DevTools port, so a CDP contribution to the GPU
  high-water mark cannot be excluded.
- Hosted CI, physical sleep/resume, logoff and the previous WebView2 teardown
  outliers remain open exactly as recorded in §3.9.

Next bounded milestone (2E, not implemented): bind the purge contract to a
separate irreversible-action review with its own consent language, per-item size
and age, an explicit "space is reclaimed now" statement, and a rehearsal against
a disposable quarantine. Until then the quarantine can only be emptied outside
the app.

## Phase 2C — Safe cleanup execution v1 (implemented 2026-10-30; awaiting review)

Phase 2C adds one write action, deliberately narrower than the Phase 3 remediation
catalogue: **move an allowlisted, identity-verified development artifact into an
app-owned same-volume quarantine**. It does not delete, overwrite, force, elevate,
prune or run in the background. Selection in the review list is not authorization;
a fresh in-memory preview and a per-request confirmation are required. See
`ARCHITECTURE.md` §8.3 and `SAFETY.md` §6.2.

### Execution path

1. The user selects candidates from the current terminal scan and requests a fresh
   cleanup check.
2. `doctor-core::cleanup` accepts only `rust_target` and `node_modules` candidates
   that are `LikelyRegenerable`, non-low confidence, not manual-review, complete
   in subtree/link evidence, carry an identity, and have a sibling regular
   `Cargo.toml` or `package.json`. The platform adapter re-observes each target:
   existence, directory type, delete access/lock state, reparse state on the
   candidate and ancestors, canonical containment, remote volume, marker state and
   same-volume recovery support. Protected/personal locations are refused.
3. A preview is issued in memory with a 120 s expiry, blocked reasons and bounded
   size observations. It is never persisted and cannot be authored by an exported
   plan.
4. Execution requires the same preview id and `confirmed = true`. Immediately
   before each target it repeats inspection and policy evaluation. The candidate
   is opened with delete access but no delete sharing, its volume serial/file ID
   is checked, and the **handle** is renamed into
   `quarantine/<operation-id>/<index>-<name>` with `SetFileInformationByHandle`.
   The quarantine entry is identity-verified; existing destinations are refused.
5. One named worker runs at most one operation. It checks cancellation before each
   target, stops on the first failure, marks later targets `not_attempted`, and
   leaves earlier verified moves recoverable. The UI polls only while active;
   closing the dashboard invalidates the preview and requests cancellation before
   the next target.
6. The local schema-v1 journal is written before a move and after every outcome via
   a same-directory temp file, flush, `sync_all` and rename. A damaged journal
   blocks cleanup; startup resolves `moving` entries only after quarantine
   identity verification.
7. Restore is a separate confirmed request for a `moved` target; it verifies the
   quarantine identity and refuses to overwrite an existing original path.

### Controlled fixture acceptance

The release binary was driven through the shipped dashboard via WebView2 DevTools
(`scripts/measure-cleanup.ps1`, `artifacts/cleanup-acceptance.json`):

- Disposable fixture: 1,403 files / 13 directories in 0.14 s, four candidates.
- Preview: 0.39 s; three eligible targets, one same-named `personal\target`
  blocked as `insufficient evidence`. Execute stayed disabled until the consent
  checkbox, and enabled only afterwards.
- Execution: 0.40 s; all three targets moved, with identity recorded and
  quarantine entries verified. `sourceRemovedAfterMove = true`,
  `quarantinePresentAfterMove = true`.
- Restore: three separate UI confirmations restored every target; operation state
  became `recovered`, `sourcesExistAfterRestore = true` and
  `quarantineEmptyAfterRestore = true`. The UI rendered the operation as restored,
  with no error.
- No real project, download, personal folder or system directory was used.

Automated cleanup coverage is 31 tests (13 core policy, 9 platform, 9 shell):
allowlist/marker/evidence gates, protected paths, nested/duplicate selection,
preview mismatch and missing consent, valid batch moves, a changed second target
becoming `partial`, cancellation before the worker starts, crash during/before a
move reconciled by quarantine identity, corrupt-journal refusal, junction and
locked-directory handling, missing recovery, restore collision, identity mismatch,
restore round-trip, malformed/stale plans, nested reclaim deduplication and
hard-link uncertainty. Process termination is simulated through persisted
`moving` journal records; no test kills the application mid-move.

### Regression results

- `cargo test --workspace`: **201 passed, 0 failed** (including 31 cleanup tests).
- `cargo fmt --all -- --check`: clean. `cargo clippy --workspace --all-targets --
  -D warnings`: clean.
- `npm run build` (typecheck + Vite production): clean; 294.51 kB JS / 37.58 kB CSS.
- Canonical `npm run build:release` (final): clean. Binary 5,357,568 B, SHA-256
  `ecbb2388ad05ef9878bc36b2f08c3336f11929fdaa754490e18c5b310c59a62e`.
- 20-cycle lifecycle, final build, two runs (`artifacts/p2c-lifecycle-final.json`,
  `...final2.json`): both 20/20 passed with no failures. Run 1: 19 measured closes
  median 391 ms / p95 **1,210 ms** / max 1,210 ms (one outlier); reopens median 434
  ms / p95 635 ms; Quit 517 ms. Run 2: closes median 394 ms / p95 539 ms / max
  539 ms; reopens median 435 ms / p95 629 ms; Quit 539 ms. Both runs kept sampling
  and process sampling after close, exited 0 and left zero WebView2 children. The
  1,210 ms close is retained as an outlier rather than averaged away; it did not
  recur in the second run.
- Native tray, final build (`artifacts/p2c-tray-final.json`): passed; menu showed
  Open Dashboard and Quit System Doctor, reopen 245 ms, ready 537 ms, Quit 232 ms,
  exit code 0, zero WebView2 children.
- Ten-minute closed-dashboard budget, final build (`artifacts/p2c-idle-budget.json`):
  **605 s uninterrupted**, **0.351 % of one core / 0.029 % of total**, **12.04 MB
  private p95 / 12.93 MB max**, **34.74 MB working-set p95**, zero WebView2
  processes, 5304 rows, 0 dropped rows, 124 process passes (last 10.4 ms / peak
  27.2 ms), 620 notification evaluations (last 1 µs / peak 9 µs, 0 queue drops),
  and 978,935 bytes of logical process writes. Budget passed.

### Execution cost and limitations

The final fixture dashboard run (host plus six WebView2 processes) measured 0.469
CPU-seconds across preview, execution and restore, with execution itself 0.40 s.
Tree-private memory was 252.02 MB before and 482.22 MB after, peak working set
712.76 MB. A preceding run of the same code measured 0.407 CPU-seconds and a
568.15 MB private peak, so the open-dashboard figure varies substantially between
runs. This is an on-demand figure, not the idle budget. The peak is **higher than
the Phase 2B scan-time 283.34 MB max** and is recorded as an unresolved
foreground-memory outlier; it was not investigated or tuned in this increment, and
no claim is made that the cleanup path is the cause.

Known limits:

- Moving to quarantine does not reclaim disk space in v1. There is no purge, empty
  or permanent-delete control, so the quarantine can only be emptied by a future
  separately reviewed action (or manually outside the app).
- Cancellation is deterministic before the next target, not during an in-flight
  Windows rename; no test interrupts a rename mid-call.
- Crash tests reconstruct journal state rather than killing a live process during
  a move. The reconciliation path is deterministic but not an OS-level kill test.
- Cleanup is exercised only on disposable fixtures. No real repository, user
  download, cloud placeholder, network share or protected system folder is ever
  targeted; those paths are asserted to be refused by policy/platform tests.
- The 568 MB open-dashboard peak is unexplained and above the Phase 2B scan-time
  maximum; treat foreground memory as a known measurement gap.
- Hosted CI, physical sleep/resume, Windows logoff, production toast visual
  confirmation and the earlier process-collector/WebView2 teardown outliers remain
  open exactly as recorded in §3.9; this increment does not claim them fixed.

Recommended next bounded milestone (2D, not implemented): a **quarantine inventory
and purge contract** — show every captured item with age, size, original path and
identity; require a fresh, separately reviewed irreversible-action consent to
empty selected entries; never reuse the cleanup preview as authorization. Until
that exists, 2C proves safe capture and recovery, not storage reclamation.

---

## Phase 2B — Scalable storage scan and cleanup planning (implemented 2026-10-30; awaiting review)

Phase 2B keeps the Phase 2A safety contract and adds scale plus a reviewable
cleanup plan. Scanning is still user-initiated, read-only, unelevated and
in-memory only. The scanner no longer materialises a path or reads the wall
clock for every entry, keeps retained lists as bounded top-N heaps, uses a
compact open-addressed 64-bit file-ID set, recycles 64 KiB directory buffers,
and no longer stops at an arbitrary per-directory entry count. Work is bounded
by **8,000,000 entries**, **15 minutes** (checked during the walk), **depth 256**
and **4,000,000 tracked link IDs**. The result reports termination, truncation,
unreadable/vanished folders and link-limit state separately; `complete` is true
only when all of those are clean. A full inventory is still never claimed for an
incomplete walk.

### Scanner measurements

Scanner measurements used the 18:05 release build (5,228,032 B, SHA-256
`720647426d115fe6e493800162e8c61c203e3c43c3ca19989c72f452f475a772`). The final
canonical build is the same size with SHA-256
`a9a9090263c1f7b5e85686ea0c66981ad2363188c515b580112a98c100093357`; the only
subsequent source changes were the dashboard's revalidation filter and a
plan-path validation hardening, neither scanner code. Both measured 2026-10-30 on the same Windows 11 / i5-10500H machine as
Phase 2A:

| Scan | Files / folders | Duration | Logical / allocated | Links deduped | Coverage |
|---|---:|---:|---:|---:|---|
| Repository (2A baseline) | 29,292 / 3,696 | 471 ms | 17.46 / 17.49 GiB | 4,001 | complete |
| Repository (2B, warm example) | 35,289 / 4,001 | 359–433 ms | 19.31 / 19.35 GiB | 6,438 | complete |
| `C:\Windows` (2A baseline) | 220,731 / 203,366 | 27.16 s | 39.93 / 39.32 GiB | 64,263 | partial: 51 unreadable |
| `C:\Windows` (2B, warm example) | 220,733 / 203,367 | 24.48–25.66 s | 39.93 / 39.32 GiB | 64,263 | partial: 51 unreadable |
| `C:\Windows` (2B app, cold) | 220,736 / 203,367 | 57.17 s | 39.93 / 39.32 GiB | 64,263 | partial: 51 unreadable |
| `C:\` (2A baseline) | 2,651,125 / 1,188,857 | 466.6 s | 366.7 / 368.5 GiB | 624,820 | partial: 4 M entry/directory caps, 590 unreadable |
| `C:\` (2B example, cold) | 2,662,572 / 1,479,358 | 613.9 s | 367.8 / 369.6 GiB | 625,266 | partial: 590 unreadable; no work cap reached |
| `C:\` (2B app, warm) | 2,664,079 / 1,479,494 | 398.4 s | 368.3 / 370.1 GiB | 626,749 | partial: 590 unreadable; no work cap reached |

The repository and `C:\Windows` warm runs are slightly faster than 2A for
slightly more files. The whole-volume comparison is cache-sensitive: the cold
example took 613.9 s, while the warm app run took **398.4 s** versus Phase 2A's
466.6 s. That app-to-app run is **14.6% faster while traversing 4.14 M entries
instead of 3.84 M**, and it reached no entry, link or duration cap; the cold
example is recorded rather than discarded. The 2A whole-volume result was 87.3%
/ 87.7% of Windows-reported used space; 2B observed 88.3% / 88.7% of 447.92 GB
used and still leaves 590 protected folders out. Neither figure is a
filesystem-coverage percentage.

The final-build `C:\Windows` app run (dashboard open) sampled 189 points at 250
ms: **56.94% of one core / 4.75% of the 12-thread machine**, 33.12 CPU-seconds,
**252.66 MB tree-private p95 / 293.66 MB max**, **483.41 MB working-set p95 /
531.53 MB max**, and six WebView2 processes. DevTools status probes were **112.5
ms p50 / 123.1 ms p95 / 129.3 ms max**, so the UI remained responsive while
counts advanced. After the terminal state the tree returned to **2.98% of one
core** over the 3 s idle sample, with private memory at 293.18 MB. This is an
on-demand scan cost, not an idle budget.

The whole-volume app run sampled **1,271 points** at 250 ms: **54.29% of one
core / 4.52% of the 12-thread machine**, **216.64 CPU-seconds**, **262.29 MB
tree-private p95 / 283.34 MB max**, **499.82 MB working-set p95 / 517.52 MB
max**, and six WebView2 processes. Status probes were **114.7 ms p50 / 207.8 ms
p95 / 569.9 ms max**; the p95 and max are retained as a UI-responsiveness
outlier rather than rounded away. After the terminal state the
tree returned to **0.99% of one core** and private memory fell from 220.63 MB to
210.13 MB. The Phase 2A scan-time p95 was 276.8 MB private / 97.9% one core over
28.55 s; 2B's `C:\Windows` cold run took about twice as long at roughly the same
total CPU, which is recorded as cache/load variance rather than tuned away.

Cancelling a `C:\Windows` scan at 3 s reached the terminal state after
**526.5 ms** (measured through the 250 ms status poll; the worker itself sets the
atomic flag per entry). It reported 19,813 files / 4,528 folders / 11.2 GiB as a
cancelled partial result, used 96% of one core during the 3 s, peaked at 246.08
MB tree-private memory, and returned to 2.99% one core after 3.15 s with private
memory falling from 310.61 MB to 298.70 MB. The final binary was also measured
closed after a completed repository scan: the dashboard closed, WebView2 reached
**zero**, and 60.7 s of host-only sampling measured **0.309% of one core** and
**11.72 MB private p95** (max 11.72 MB). That is the idle-budget check, distinct
from the on-demand scan cost.

The final 20-cycle lifecycle run passed with zero failures: close median 394 ms
/ p95 843 ms / max 843 ms, reopen median 620 ms / p95 652 ms, Quit 540 ms with
exit 0 and zero WebView2 survivors. An earlier 20-cycle run on the same scanner
build recorded two teardown outliers (2,123 and 2,167 ms at cycles 15–16); that
outlier is retained, not claimed fixed. Native tray Open/Quit passed on the final
build: Open 229 ms, Quit 238 ms, exit 0, zero WebView2 survivors.

### Cleanup plan and revalidation

`doctor-core` now owns `storage_plan.rs`: a deterministic schema-v1 document with
selected candidates only, nested selections counted once at the shallowest path,
exclusions that may not overlap selections, evidence, confidence, risk, impact,
regeneration effort, limitations, a low/high reclaim range and bounded
revalidation records. `low` is zero whenever coverage, hard-link accounting or
allocation is uncertain; there is no single safe-to-delete total. The JSON uses
`deny_unknown_fields`, a 2 MiB input cap, path/duplicate/nesting validation and a
seven-day staleness warning. It contains no command or executable instruction.
The Tauri shell writes it only under the app-local `plans/` directory with a
same-directory temporary file, flush, `sync_all` and rename; nothing is uploaded.
Revalidation is bounded to 50 candidates and 45 s per request; a file uses an
identity/attribute check, a directory uses a 500,000-entry / 5 s bounded walk,
and the command runs on Tauri's blocking pool rather than the UI thread.

The final repository acceptance selected three candidates; nested deduplication
produced two plan entries and one warning. The exported plan was **5,092 B**,
SHA-256 `e0a70d16a786c5a18309769b3f11171375beb1f405e69c7764cf6c245d9c1fbd`,
with `target` at **0 B – 19.2 GiB** (hard links/uncertainty keep the floor at
zero) and `node_modules` at **94 MiB – 94 MiB**. The plan total was **94 MiB
confirmed / 19.3 GiB upper**, and the exported document passed the untrusted
parser as schema 1 with 2 candidates and `readOnly: true`. The scan itself was
complete, so no partial-scan reclaim warning was attached. Revalidation marked
both entries `CURRENT` after the bounded walk. The dashboard rendered the plan,
selection count, warnings, limitations and local export line; no delete or
execution control exists.

### Tests

The workspace has **170 passing Rust tests** (22 more than Phase 2A), including
11 deterministic plan tests (nested deduplication, hard links, incomplete and
partial scans, exclusions, round-trip validation, malformed/unknown fields,
future timestamps), 18 Windows filesystem fixtures, cancellation, duration and
entry limits, bounded retention, a million-ID compact-set test, and the existing
store/notification/platform suites. Frontend typecheck and production build
pass; fmt and clippy `-D warnings` pass. The canonical production build passed
with the custom-protocol feature.

Limitations retained: the unelevated whole-volume scan is partial because 590
protected folders cannot be opened; hard-link tracking was not limited at 4 M
IDs; allocated size is directory-entry allocation, not a sparse/compressed
physical measurement; a pathological single directory is bounded by the global
entry/depth/time guards rather than a per-directory cap; the app can still show
cache-dependent scan duration variance; revalidation is bounded and is not a
fresh full inventory; the dashboard's file-picker validation path was exercised
through the exported document and the Rust validator, not by a manual file
dialog; and no cleanup, deletion, quarantine or execution path exists.

## Phase 2A — Storage Investigator v1 (complete 2026-10-29)

On-demand, read-only storage inspection is implemented across the established
layers: `doctor-core` owns the contracts and deterministic artifact
classification, `doctor-platform` owns the Windows walker, the Tauri shell owns
one cancellable worker and bounded IPC, and React mounts the view only while it
is open. The scan reads no file contents, writes nothing to the scanned tree,
adds nothing to the telemetry database, and never runs on a schedule. Reparse
points are opened with `FILE_FLAG_OPEN_REPARSE_POINT` and are not traversed;
directory cycles are also rejected by file ID. Hard links are counted once by
file ID, logical size is reported separately from allocated size, and cloud
placeholders are skipped without recall.

Measured on release builds (`npm run build:release`) on 2026-10-29:

| Scan | Files / folders | Duration | Logical / allocated | Links deduped | Coverage |
|---|---:|---:|---:|---:|---|
| Repository | 29,292 / 3,696 | 471 ms | 17.46 / 17.49 GiB | 4,001 | complete |
| `C:\Windows` | 220,731 / 203,366 | 27.16 s | 39.93 / 39.32 GiB | 64,263 | partial: 51 unreadable folders |

A repeat of the same `C:\Windows` scan on the final build took 97.3 s (220,732
files, same folders), so duration is cache- and load-dependent rather than a
fixed cost.
| `C:\` (whole volume) | 2,651,125 / 1,188,857 | 466.6 s | 366.7 / 368.5 GiB | 624,820 | partial: entry/directory caps, 590 unreadable folders |

The `C:\Windows` scan is deliberately a large non-private tree, not a full
volume scan. Its logical total is 21.7% below PowerShell's 54.76 GB sum because
PowerShell counts the 64,263 hard links again; the file count agrees exactly
(220,731). Volume capacity matched `Win32_LogicalDisk` exactly at
486,882,144,256 B; available space differed by 65,536 B between adjacent
instants. The repository's 1.89 GiB gap is the same hard-link effect.

The whole-volume `C:\` scan is also partial: it stopped at the **4,000,000-entry**
limit (and a 200,000-entry directory limit) after 2,651,125 files and 1,188,857
folders, skipped 22,794 reparse points, could not open 590 folders, and reached
the 2,000,000-file link-tracking limit. Its logical and allocated totals are
87.3% and 87.7% of the 420.1 GiB Windows reports used. The residual is expected:
inaccessible and excluded trees, the entry cap and filesystem metadata are not in
the walk, while late hard-link duplicates may be counted again after the link
cap. The UI therefore labels this result **partial / limit reached**, never a
complete drive analysis; it does not establish a reclaimable-space figure.

While scanning with the dashboard open (87 samples at ~250 ms), process-tree
private memory was **276.75 MB p95 / 276.82 MB max**, working set 497.21 MB max,
and **97.9% of one core / 8.16% of the 12-thread machine** over 28.55 s. This is
an on-demand scan cost, not an idle budget. CPU fell to 0.46% of one core after
the terminal state. Cancelling at 3 s ended `cancelled` with 45,360 files and
6,771 folders examined, 260.96 MB private p95, and 1.91% of one core after
cancellation. A final-build `C:\Windows` repeat used 254.63 MB tree-private p95
at 37.5% one core. The whole-volume scan took 466.6 s, averaged **41.2% of one
core / 3.43% of total**, peaked at **307.14 MB private p95 / 317.3 MB max**,
555.91 MB working set, and returned to 2.92% one core after completion; it
remains a partial result. A 60 s closed-dashboard control run measured **0.387% one core,
11.33 MB private p95 and zero WebView2 processes** (0.49% / 11.12 MB on the
preceding build), so the idle budgets are unchanged. DevTools status probes took 125.8 ms p50 / 149.1 ms p95 / 170.4 ms
max during the scan against a ~110–150 ms idle round trip; progress counts
advanced throughout.

Implementation commits: **`21519bc`** (scanner, UI, tests, evidence) and
**`9eca275`** (duration guard, volume limits, partial chip). Final release
binary: **5,050,880 B**, SHA-256
`1e05a1601feb1ca89543f7e2f6ffd7613737b1a3b653e259529c6ab68c3a4eda`.

Tests at the Phase 2A review: **148** Rust tests pass (including 13 Windows filesystem fixtures with a
real junction, hard links, cancellation, entry limits, duration limits and
retention caps), plus fmt, clippy `-D warnings`, typecheck, frontend build and the
canonical production build. Twenty lifecycle cycles passed with zero failures, continued system and
process sampling, and zero WebView2 survivors after Quit.

Phase 2A limitations (retained as history): unelevated scans cannot enter protected folders; allocated size is
the directory entry's allocation, not a sparse/compressed physical measurement;
hard-link tracking is capped at two million file IDs and reports when the cap is
reached; a whole-volume scan can still hit the four-million-entry or
200,000-entry-per-directory caps, so it is labelled partial rather than a drive
total; cloud detection depends on recall/offline attributes; retained paths
are relative to the root and bounded (512 folders, 200 files, 100 candidates,
20 issues); the dashboard is the only consumer, so closing it cancels a running
scan. No cleanup, deletion, quarantine, Docker pruning or privileged scan exists.

**North Star:** [`GOAL.md`](GOAL.md).
**Current milestone:** Phase 2B **scalable scan and cleanup planning, awaiting review**.
Phase 1 formal closure remains open; its recorded partial and manual checks
(toast visibility, hosted CI, physical sleep/resume, logoff and performance
outliers) are unchanged. The tray-resident lifecycle, typed SQLite 24 h history,
restart recovery, retention, hard caps, gap-split diagnostic windows, per-finding
limitations, Windows process collection, honest memory accounting, the Memory
Investigator, on-demand mounting and critical-only notifications are implemented
and tested. The canonical production build, five-column SQLite accounting,
native tray path and lean Windows CI workflow are also in place. Windows toast
acceptance is partial, as detailed in §3.9. Security checks, remediation and the rest of Phase 1 remain out of
scope.

**Measured result:** the compact schema still keeps 24 h of 1 Hz raw samples at
**20,156,416 B (19.22 MiB)** in the six-volume/12-core fill, below the 25 MiB
target; main+WAL measured 22.69 MiB. The final notification run over **606.0 s**
measured **0.441 % of one core / 0.0367 % of total**, **12.08 MB private p95**,
no WebView2 processes, 620 samples and **620 notification evaluations** at 1 µs
last / 23 µs peak with **0 queue drops**. The previous acceptance run over 615.9 s
measured 0.289 % / 12.54 MB; the +0.152 pp CPU and +0.50 MB memory are recorded
as measured, not averaged away. The process p95 target is met by the 120-pass
probes (**16.0 / 16.8 ms p95**, maxima 28.1 / 33.0 ms); the final endurance pass
peaked at 27.07 ms. Foreground tree memory is **195.8 MB p95** with the Memory
Investigator collapsed and **252.6–260.9 MB** when opened on demand. Six-launch
startup is **415–506 ms** to window and **1.53–1.77 s** to first data; the 998 ms
endurance first launch is retained as an outlier. Native tray Open/Quit passed
(58 ms / 650 ms, exit 0, zero survivors), and **110 local tests** plus typecheck,
fmt, clippy and the canonical production build pass; the current tree has **170**
tests after the storage increment. The previous 742 B/row,
62.8 ms and dev-server build results are preserved as history in §3.3, §3.5 and
§3.6, not tuned away.

Environment: Windows 11 Home 26300, Intel Core i5-10500H (6C/12T), 15.8 GiB RAM,
WebView2 156.0.4314.42, Rust 1.98.1, Node 24.21.0, Tauri 2.12.5, single-instance
plugin 2.5.4, Balanced power plan. The app and the measuring shell ran
**unelevated** (`IsInRole(Administrator) = false`, no UAC prompt).

Repository: `C:\Users\azmrk\Documents\GitHub\something`. Phase 0 is
`c597a22`; the reviewed lifecycle spike is `aafd10e`; persistence/platform was
`bb50404` + `ded46dc`; storage/gap was `9974894` + `7f7a43f`. The process
increment is **`9f597e0`** (implementation and architecture record); the
report-only follow-up records that hash so the measured tree stays self-contained.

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

Criterion 0 is the authorised spike; the store/platform increment added 8–10; the
storage/gap increment added the storage gate, gap splitting and limitations; the
process increment added real process rows, memory accounting, process rules, the
Memory Investigator and source labels; notification policy is implemented, but
criterion 13 remains partially verified. Security work remains outside scope;
network capture and a side-by-side Task Manager comparison remain pending.

| # | Criterion | Status |
|---|---|---|
| 0 | Lifecycle/budget spike recorded | **Verified** — §3.2 |
| 1 | Unelevated launch, no UAC, tray present | **Verified** — no UAC; `tray_icon_app` window present before and after close |
| 2 | Close destroys window; zero WebView2 children | **Verified in clean rerun** — 387–497 ms, 0 `msedgewebview2.exe`; one earlier cycle took 10.1 s (113 ms over the bound) and is recorded as a miss |
| 3 | Sampling continues with the window closed | **Verified** — 627 samples and 126 process collections in the acceptance run; `windowOpen=false` |
| 4 | Quit < 2 s, exit 0, no orphan | **Verified** — 542–551 ms, exit code 0, 0 WebView2 processes |
| 5 | Background CPU ≤ 1 % of one core | **Verified** — notification run 0.441 % one core / 0.0367 % total over 606.0 s |
| 6 | Background private memory ≤ 100 MB | **Verified** — 12.08 MB p95 / 12.20 MB max over 606.0 s |
| 7 | Real CPU/RAM/disk/process readings match | **Partial** — real process rows verified; 185–201 readable / 157–158 inaccessible; no side-by-side Task Manager capture yet |
| 8 | 24 h history survives restart; chart reads from the store | **Verified** — 712 rows / 98 chart points restored; integration tests |
| 9 | Retention and hard caps | **Verified** — time boundary, 120 k row cap and 64 MiB page cap tested |
| 10 | DB ≤ 25 MiB/day, logical process writes ≤ 250 MB/day | **Verified** — 19.22 MiB main / 22.69 MiB main+WAL for 24 h; 142 MB/day logical writes in the notification run, not physical disk writes; process and notification data are not in SQLite |
| 11 | Spike, burst and sleep/resume gap never fire | **Verified in deterministic tests** — gap, restart-style jump and backwards clock reset the window; physical sleep/resume remains manual |
| 12 | Evidence, window, confidence, limitations, source | **Verified** — every system and process evidence row carries an API source and is rendered in the dashboard |
| 13 | Critical-only notifications, deduped | **Partial** — policy and persistence tests pass; a synthetic installed-path probe was accepted and retained under the app ID, but a visible banner and release-path real-finding delivery remain unverified (§3.9) |
| 14 | fmt, clippy, tests, typecheck, build clean in CI | **Partial** — Windows workflow committed; local equivalent clean (127 tests); hosted run pending |
| 15 | No runtime network connection | **Partial** — no network code; not captured on the wire |

Count: **12 verified, 4 partial, 0 not started** (16 criteria). Criterion 7
lacks a Task Manager side-by-side comparison; 13 lacks visible-banner and real
release-finding confirmation; 14 lacks a hosted CI run; 15 lacks a runtime network
capture.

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

**WAL/checkpoint effect and arithmetic reconciliation:** the 23,789,216 B figure
is the **pre-checkpoint state**: 19,636,224 B main plus 4,152,992 B WAL. The
20,156,416 B main file is the **post-checkpoint state**, after those 520,192 B of
pages moved from the WAL into the main file. Adding the final main size
(20,156,416 B) to the pre-checkpoint WAL (4,152,992 B) produces 24,309,408 B,
but that state was never observed and double-counts 520,192 B. No budget number
uses it.

| State | Main | WAL | Combined | Headroom to 25 MiB |
|---|---:|---:|---:|---:|
| 24 h, after checkpoint | 20,156,416 B | 0 B | **20,156,416 B** | **6,057,984 B (5.78 MiB)** |
| 24 h, before checkpoint | 19,636,224 B | 4,152,992 B | **23,789,216 B** | **2,425,184 B (2.31 MiB)** |
| Invalid sum of final main + old WAL | 20,156,416 B | 4,152,992 B | 24,309,408 B | not a state |

`-shm` is a 32,768 B transient shared-memory index, not durable telemetry, and is
excluded from the budget. The 25 MiB budget covers the main database plus the
WAL while the WAL exists; it does not count `-shm`. A checkpoint can leave the
WAL file allocated until SQLite resets or truncates it, so file lengths can
briefly look larger than the live page set; the app checkpoints with `TRUNCATE`
on Quit. The automatic checkpoint bound was not measured over a wall-clock day.
The sizes above are file lengths, not drive-level writes. Process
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

## 3.5 Phase 1 process investigation increment

Authorised scope: reconcile the storage arithmetic, add read-only Windows process
collection, honest memory accounting, deterministic process rules, Memory
Investigator v1, and measure the cost. No security checks, remediation, process
termination, startup changes, notifications or privileged service were added.

Evidence files (git-ignored): `artifacts/lifecycle-process.json`,
`artifacts/bg-process.json`, `artifacts/fg-process-{1,2,3}.json`,
`artifacts/process-probe-latency.txt`, `artifacts/lifecycle-process.log`,
`artifacts/bg-process.log`, `artifacts/fg-process-*.log`.

### Storage arithmetic: confirmed, target not revised

The three reported byte counts describe two checkpoint states, not one:

| State | Main | WAL | Combined | Headroom to 25 MiB (26,214,400 B) |
|---|---:|---:|---:|---:|
| 24 h, before checkpoint | 19,636,224 B | 4,152,992 B | **23,789,216 B (22.69 MiB)** | **2,425,184 B (2.31 MiB)** |
| 24 h, after checkpoint | 20,156,416 B | 0 B | **20,156,416 B (19.22 MiB)** | **6,057,984 B (5.78 MiB)** |
| Final main + older WAL | 20,156,416 B | 4,152,992 B | 24,309,408 B | **not an observed state** |

The checkpoint moved 520,192 B from the WAL into the main file; the final main
file already contains those pages. Adding it to the older WAL double-counts them.
`-shm` is a transient 32,768 B shared-memory index and is outside the budget. The
25 MiB target covers main + WAL while the WAL exists; a checkpoint can leave the
WAL file allocated until reset/truncate, so file lengths can briefly exceed the
live page set. The target and headroom are unchanged.

### Implemented

- `doctor-core::processes`: `ProcessEntry`, `ProcessCollection`,
  `SystemMemoryBreakdown`, `ProcessKey`, `ProcessMonitorHandle` and a bounded
  12-point per-process history. One 5 s thread, no queue, no disk.
- `doctor-platform::processes`: Win32 `CreateToolhelp32Snapshot`,
  `OpenProcess`, `GetProcessTimes`, `GetProcessMemoryInfo`,
  `GlobalMemoryStatusEx` and `GetPerformanceInfo`.
- `doctor-core::process_rules`: `process.private_growth` and
  `process.sustained_cpu`, both `Info`, with evidence, confidence and limitations.
  Process reports are separate from the OS-wide health score.
- `src-tauri`: independent process sampler wired into the tray lifecycle and
  shutdown; the process dashboard is part of the typed IPC payload.
- `Memory Investigator` panel: top processes by private commit, working set or
  CPU; working-set/private-commit labels; system memory accounting; bounded
  detail charts; gap and access explanations.
- Every system-rule `Evidence` row now carries a collector/API source.

### Source APIs and definitions

| Quantity | API | Meaning / limit |
|---|---|---|
| Total physical RAM | `GlobalMemoryStatusEx.ullTotalPhys` | physical installed memory |
| Available physical | `GlobalMemoryStatusEx.ullAvailPhys` | free + standby; standby is not separately exposed here |
| Process working set | `GetProcessMemoryInfo(WorkingSetSize)` | resident physical pages; shared pages counted in each process |
| Private commit | `PROCESS_MEMORY_COUNTERS_EX.PrivateUsage` | commit charge, not resident RAM; can exceed physical memory |
| Commit total / limit | `PERFORMANCE_INFORMATION.CommitTotal/CommitLimit` × `PageSize` | system commit charge and limit |
| System cache | `PERFORMANCE_INFORMATION.SystemCache` × `PageSize` | overlaps available pages and process working sets |
| Kernel paged / nonpaged | `KernelPaged` / `KernelNonpaged` × `PageSize` | driver/kernel pools; not additive with cache |
| Memory compression / standby detail | not exposed by this API pair | reported unavailable, not guessed |
| Process identity | `GetProcessTimes` creation `FILETIME` | key `(pid, started_at_ms)` survives PID reuse |
| Process CPU | `GetProcessTimes` kernel + user delta | one-core % = delta / elapsed × 100; all-core % = ÷ logical processors; first pass is a baseline |

An inaccessible process has `status=access_denied`, `access=denied`, null CPU and
memory fields, and the Windows error in `access_note`; it is never rendered as
zero usage. Sums of working sets, private commit, cache and kernel pages are
displayed as overlapping observations. No “unaccounted memory” is invented.

### Real-machine process readings (release build, 12 threads)

The app's Memory Investigator rendered 8 of 12–14 tracked rows:

| Observation | Measured |
|---|---|
| Processes enumerated | 354–359 |
| Readable / inaccessible | 185–201 / 157–158 |
| Physical used / available | 10.8–12.8 GiB / 3.0–5.0 GiB of 15.8 GiB |
| Process working-set sum | 6.7–8.9 GiB (overlaps shared pages) |
| Private commit sum | 12.6–15.1 GiB (commit charge, can exceed RAM) |
| System cache | 3.1–3.6 GiB |
| Kernel nonpaged / paged | 687–698 MiB / 777–827 MiB |
| Commit used / limit | 19.1–22.3 GiB / 33.5 GiB |
| Example top rows | `RobloxStudioBeta.exe` 4.6–4.7 GiB private / 1.0–1.1 GiB working; `ChatGPT.exe` 569–583 MiB / 461–470 MiB; `bun.exe` 583–717 MiB / 260–339 MiB |

The memory categories visibly disagree by design: working-set sums omit
non-process kernel/cache pages and double-count shared pages; private commit is
larger and is not resident. The 157–158 inaccessible rows are protected system
processes; they remain visible as unavailable, not zero.

### Cost against the storage baseline

| Measurement | Prior storage build | Process build | Delta / verdict |
|---|---:|---:|---|
| Background CPU, one core / total | 0.036 % / 0.003 % | **0.294 % / 0.0245 %** | +0.258 pp; 3.4× under 1 % |
| Background private p95 | 12.40 MB | **13.47 MB** | +1.07 MB; 7.4× under 100 MB |
| Background working set p95 | 35.34 MB | 36.36 MB | +1.02 MB |
| WebView2 during background | 0 | **0** | pass |
| Logical process writes | 782,800 B / 605.9 s | **366,680 B / 303.3 s** | ~104.4 MB/day; no process persistence |
| Process pass, release probe | — | **10.7 ms median** (20 passes) | **p95 62.8 ms — miss vs 50 ms**, one host outlier; 29.4 ms without it |
| App-observed process pass | — | 9.99–14.12 ms last | 5 s cadence; ~0.2 % nominal duty |

Background run details: 303.3 s, 5 → 326 system samples (+321), 8 process rows,
reopen 843 ms, zero WebView2 at the end. Cold start in that run was 6,413 ms;
the 20-cycle lifecycle started in 501 ms and the three foreground runs in
722/495/1,882 ms, so the 6.4 s value is a cold-start/Defender outlier, not a
process-panel cost. Database main file was unchanged at 266,240 B; WAL grew
243,112 → 638,632 B; total grew 395,520 B. These are file and logical-process-I/O
counters, not physical SSD writes. Process rows are never persisted, so they add
**zero** bytes to the 24 h telemetry database.

### Foreground: process UI did not move CPU but raised tree memory

Three 121 s windows, 2 s presentation, six WebView2 processes, process panel
visible:

| Run | Tree CPU, one core | Total-system CPU | Tree private p95 | Host private p95 | Process rows |
|---|---:|---:|---:|---:|---:|
| 1 | 2.420 % | 0.2016 % | 269.91 MB | 12.87 MB | 8 |
| 2 | 1.892 % | 0.1577 % | 241.38 MB | 12.86 MB | 8 |
| 3 | 1.631 % | 0.1359 % | 235.05 MB | 12.94 MB | 8 |
| **Median** | **1.892 %** | — | **241.38 MB** | 12.87 MB | 8 |

All three pass the 3 % CPU target. Median CPU is **+0.023 pp (+1.2 %)** versus
the 1.869 % prior median: not a meaningful CPU regression. Tree private memory is
**+27.7 MB to +56.2 MB** above the prior 197.7–213.7 MB range. Host private rose
only 0.15–0.79 MB, so the increase is in WebView2, consistent with the larger
dashboard/DOM rather than the Rust process sampler. No foreground memory budget
exists and none was retro-fitted; this is recorded as a **memory regression** and
a candidate for collapsing or virtualising the off-screen process section.

### Tests and diagnostic edge cases

- `doctor-core` process tests: shortlist union by CPU/working set/private commit;
  bounded 3-point history; gap reset; PID reuse starts a new key/history; process
  exit removes its history; denied rows keep null counters; monitor stops
  collecting after shutdown; unavailable dashboard is `warming_up`.
- `doctor-platform` process tests: elapsed-wall-time CPU normalization (including
  the 12-core one-busy-core case), counter reset → `None`, creation-time
  conversion, inaccessible PID → denied with null fields, real current-process
  working set/private commit and real memory categories.
- `process_rules`: 12 contiguous growing points fire `process.private_growth`;
  short oscillation and a memory gap do not; sustained 120 % one-core CPU fires;
  a 100 % one-core process fires on a 12-core machine (8.33 % all-core);
  inaccessible-only input stays `warming_up`; evaluation is deterministic.
- Existing store, gap, platform, sampler and lifecycle suites were re-run; see
  §3.5 verification below.

### Failures and limitations in this increment

1. **Process-pass p95 missed**: 62.8 ms versus the 50 ms target, from one host
   outlier; median 10.7 ms and p95-without-outlier 29.4 ms. It is published as a
   miss, not averaged away. The next increment should isolate the cause (likely
   Defender/host scheduling during `OpenProcess` failures).
2. Foreground tree memory regressed to 235–270 MB; CPU is unchanged. No
   foreground memory budget was changed to make this pass.
3. **Startup target missed in two of six starts**: 1,882 ms and 6,413 ms versus
   <1.5 s; 495–754 ms was measured in the other four (including the final smoke).
   The cause was not isolated; the cold 6.4 s run is a first-launch outlier.
4. 157–158 protected processes are unreadable without elevation; they are
   explicit unavailable rows. No elevation was added.
5. Process history is ~1 minute at 5 s and resets at gaps/restart; no 24 h
   process history exists.
6. No side-by-side Task Manager capture, physical sleep/resume, physical tray
   interaction, installer, CI, runtime network capture or macOS/Linux adapter.
7. `PrivateUsage` is commit charge, not physical RAM; no claim of a process
   memory leak is made from growth alone.

### Verification executed (this increment)

- `cargo test --workspace --all-targets`: **87 passed, 0 failed** (53 core unit,
  2 core integration, 5 platform unit, 2 platform real-counter integration,
  6 store unit, 19 store integration; examples/doc-tests contain no tests).
- `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --
  --check`: clean.
- `npm run typecheck` and `npm run build`: clean.
- 20-cycle lifecycle: **20/20**; process UI 8 rows, 11 tracked; process collections
  1 → 4 while closed; close 386–461 ms, reopen 613–655 ms, Quit 519 ms/exit 0.
- Final release smoke after the clippy-only rebuild: **1/1**, startup 754 ms,
  close 412 ms, reopen 632 ms, Quit 529 ms, exit 0, 0 WebView2 survivors.
- 303.3 s background, three 121 s foreground runs, and a 20-pass release probe
  are the resource evidence above. Artifacts are git-ignored.

---

## 3.6 Phase 1 foreground efficiency and performance reliability increment (2026-10-28)

Authorised scope: investigate the foreground memory regression, process-pass
latency and startup outliers; apply only evidence-backed fixes; re-measure. No
feature panel, notification, security check, remediation, persistence or
privileged service was added. The five-second process cadence and every
diagnostic contract are unchanged.

### Root causes and fixes

1. **The Memory Investigator was mounted even when off-screen.** At 1320×844
   the process section sat below the fold but React, both sparklines, the table,
   the detail pane and its subscriptions were live. Conditional mounting behind
   a compact live summary removed **165 DOM nodes** (411 → 246) and moved the
   default tree-private p95 from **257.89 MB to 196.61 MB** in the matched probe.
   The summary still reports process count and candidate state, so information
   is not hidden; only the expensive table/charts are deferred until opened.
2. **The first dashboard poll waited one full presentation tick.** The window
   opens before the engine's first 1 s sample. The first `get_dashboard_state`
   therefore returned an empty state, and the next poll was 2 s away. A 150 ms
   retry now runs until `latest` is non-null (at most 20 attempts, then the
   normal 2 s cadence); the cadence returns to 2 s once data arrives, and
   telemetry sampling is untouched. In the 6-launch startup probe this cut
   dashboard-with-data from 3.08–3.20 s to 1.55–1.76 s.
3. **`System::new_all()` enumerated every process on the startup path.** The
   system collector needs only CPU and RAM; process enumeration belongs to the
   independent process collector. It now starts from an empty `System`, fills
   the CPU list, takes a usage baseline and refreshes memory. The stage trace
   puts store-open at ~53 ms, system-monitor start at ~356 ms, process-monitor
   start at +0.3 ms, tray at +9 ms and the window build at 786–956 ms after
   `run()` begins. The native window can be visible before `WebviewWindowBuilder::build()`
   returns (WebView2 setup continues), so the harness sees 416–632 ms while the
   trace records the later completion. No safety or store initialization was
   moved off the path.
4. **The 62.8 ms process-pass outlier was a one-off transient, not steady state.**
   In the original 20-pass probe it was pass 2 only; passes 3–20 were ~9–13 ms
   and pass 1 was 17.6 ms. A new release probe over **120 passes with continuous
   short-lived `cmd.exe` churn** produced p50 11.68 ms, p95 18.06 ms, p99 20.78 ms
   and max 27.41 ms. Stage medians: enumeration 8.52 ms, open/access 0.91 ms,
   CPU counters 0.33 ms, memory counters 0.53 ms. No scheduling change was
   justified; collection already runs on its own 5 s thread and never on the UI
   thread.

### Foreground memory and CPU states (release build, 120 s matched runs)

| State | Tree private p95 | Host private p95 | Tree CPU, one core | Total-system CPU |
|---|---:|---:|---:|---:|
| Dashboard default, panel collapsed | **200.77 MB** | 11.72 MB | **2.137 %** | 0.1781 % |
| Memory Investigator open | **279.67 MB** | 11.93 MB | **2.035 %** | 0.1696 % |
| Prior process build, panel always mounted (three 121 s runs) | 235–270 MB (median 241.38) | 12.86–12.94 MB | 1.631–2.420 % (median 1.892) | — |

Default tree memory is **40.6 MB (16.8 %) below** the prior always-mounted
median. Opening the panel still costs about 79 MB of WebView2 allocation; that
is the deliberate on-demand trade-off, not a hidden default. CPU differences of
±0.25 pp are within run-to-run variance; all runs are below the 3 % target.

A separate state probe at 15–32 s per phase measured top/visible/hidden/after
open-close/closed/reopened private p95 of **196.6 / 280.5 / 236.5 / 247.8 /
11.5 / 187.7 MB**, with 246 nodes collapsed and 417 when open; the JS heap was
only 2.97–4.58 MB, so the tree delta is WebView2/renderer allocation, not a
growing React object graph or retained chart data. Five open/close cycles moved
the tree **+7.09 MB**; thirty cycles moved it **+7.07 MB** (195.92 → 203.00 MB),
so the increase is a one-time allocator plateau, not continuous growth.

### Background, storage and queue (302.6 s, window destroyed)

| Measurement | Result |
|---|---|
| Host CPU | **0.289 % one core / 0.0241 % total** |
| Host private p95 / max | **11.58 MB / 11.58 MB** |
| Host working set p95 | 33.57 MB |
| WebView2 during measurement | 0 |
| Logical process write counters | 358,440 B over 302.6 s (~102.4 MB/day; not physical SSD writes) |
| Database main file | 528,384 B start and end (no growth) |
| WAL | 0 → 391,432 B; total 528,384 → 952,584 B (+424,200 B) |
| Store at lifecycle end | pending 0, peak pending 15 of 64, dropped 0, clock-rejected 0 |
| Flush latency | last 343 µs, average 2,082 µs, peak 3,032 µs (instrumented lifecycle status) |
| Process sampler | last pass 9.20 ms in background reading; 11.15 ms / 14 tracked at lifecycle end |

Background CPU is within 0.3 pp of the prior 0.294 %, and private p95 is
**1.89 MB lower** than the prior 13.47 MB. The main DB file is stable in this
window; WAL growth is normal checkpoint behaviour and is included in the total.
The main+WAL pair, not logical write counters, is the storage evidence.

### Startup cold/warm stage trace (6 releases)

| Stage | Measured |
|---|---|
| Window visible, harness | 416–632 ms (first launch 555 ms) |
| Tray ready, trace | 341–491 ms |
| Store ready | 52–160 ms |
| System monitor ready | 356–482 ms |
| Process monitor ready | +0.3–0.6 ms after system monitor |
| Dashboard window built | 786–956 ms from `run()` start |
| First sample rendered | 1,548–1,760 ms (first launch 1,716 ms) |

The old 1,882 ms and 6,413 ms window-start outliers did **not** reproduce in
six launches (max 632 ms). The evidence is consistent with a one-off host event
on the earlier first launch (Defender or page cache) rather than repeatable
blocking work, but that cause remains unproven. The defined "startup to tray"
target (process start → tray ready < 1.5 s) passes at 0.34–0.49 s. "First data ready"
(1.55–1.76 s) is reported as a new observation; it is not substituted for the
existing target and no budget was raised.

### Verification executed

- `cargo test --workspace --all-targets`: **89 passed, 0 failed** (53 core unit,
  2 core integration, 7 platform unit, 2 platform real-counter integration,
  6 store unit, 19 store integration; examples/doc-tests empty).
- `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all
  -- --check`: clean.
- `npm run typecheck` and `npm run build`: clean.
- 20-cycle lifecycle: **20/20**, startup 511 ms, close 412 ms, reopen
  642–649 ms, Quit 561 ms/exit 0, 0 WebView2 survivors, 8 UI rows, 14 tracked.
- 120-pass release probe with churn: p50 11.68 / p95 18.06 / p99 20.78 / max
  27.41 ms. Six-launch startup trace; 302.6 s background; two 120 s foreground
  runs; 5- and 30-cycle navigation probes. Artifacts are git-ignored.
- Final release smoke with the bounded retry and `custom-protocol`: **6/6
  phases**, 246 nodes collapsed / 417 open, 8 process rows, no failures. The
  phases were **10 s**, so this is functional evidence only, not a resource
  budget result; the 120 s matched runs above remain the CPU/memory evidence.

### Remaining failures / uncertainty

- The panel-open state is still 279.7 MB p95; no foreground memory budget exists.
  The next increment may add a gate only after deciding whether 280 MB is
  acceptable for an explicit investigation view.
- First data ready is 1.55–1.76 s. It misses a hypothetical 1.5 s data-ready
  target but meets the recorded tray-ready target; no budget was rewritten.
- The 6.4 s cold outlier was not reproduced, so its host/Defender cause remains
  unproven. Six launches are enough to publish the absence in this run, not to
  claim it can never recur. Launch 1 is "cold-ish" only: the OS file cache was
  not cleared before it, so this is not a controlled cold-boot measurement.
- Physical sleep/resume, native tray menu interaction, side-by-side Task Manager
  capture, CI and network capture remain manual/open. Measurements are
  unelevated; logical I/O counters are not physical disk writes.

---

## 3.7 Phase 1 reliability and acceptance gate (2026-10-28)

Authorised scope: one acceptance gate, not a feature increment. It covered the
full background endurance run, the SQLite arithmetic reconciliation, production
build identity, a lean Windows CI workflow, native tray interaction and manual
procedures for paths that cannot be automated safely. No notification, security,
remediation, cleanup, startup or persistence feature was added.

### Storage accounting: the 32,768 bytes are the SQLite SHM file

The previous report listed main 528,384 B, WAL 391,432 B and a "combined"
952,584 B. Main + WAL is **919,816 B**. The extra **32,768 B** is exactly the
`-shm` file, and the old `bg-final-perf.json` records `shmBytesEnd: 32768`.
The v1 harness computed `total = main + wal + shm`, so the published figure was
correct for all three files but mislabelled as main + WAL. It was one directory
snapshot, not a checkpoint mismatch.

| State | Main | WAL | SHM | Main + WAL | All files |
|---|---:|---:|---:|---:|---:|
| `bg-final-perf.json`, one instant | 528,384 | 391,432 | 32,768 | **919,816** | **952,584** |

The 24 h fill has a different, already-corrected reconciliation: 19,636,224 B
main + 4,152,992 B WAL = **23,789,216 B (22.69 MiB)** before checkpoint; after
checkpoint the main file is 20,156,416 B and WAL is 0. Adding the post-checkpoint
main file to the old WAL would double-count the 520,192 B the checkpoint moved.
The 25 MiB (26,214,400 B) target is unchanged and covers **main + WAL**. At 24 h
that leaves 2,425,184 B (2.31 MiB) pre-checkpoint or 6,057,984 B (5.78 MiB)
post-checkpoint. `-shm` is a transient 32,768 B shared-memory index, not durable
telemetry; it is reported separately and excluded. The new harness reads all
files from one directory snapshot and records `mainWalBytes` and
`allFilesBytes`, so this label cannot silently recur.

### Production build identity

`npm run build:release` is the canonical command:

```text
tauri build --no-bundle --features custom-protocol
```

The feature embeds `dist/`; Tauri CLI 2.12 does not add an app-defined feature
by itself. A release build without it now fails at compile time with the
canonical command in the message. Verified: `npm run build:release` exited 0 and
produced `target/release/system-doctor.exe` (4,680,192 B, SHA-256
`6cd8dcc68824819e9b5eb4a778f0f66fa65f03fc68266aea25d473a8f33755a1`);
`cargo build --release -p system-doctor` intentionally exited 101 with the
`compile_error!` message. CI also asserts that `dist/index.html` exists after the
frontend production build. A rebuild from the committed tree after comment-only
source edits also exited 0 but produced a different PE hash (`51064a…`), so this
is **configuration reproducibility**, not a bit-for-bit reproducible-build
claim. The hash identifies the measured artifact, not a promise that every link
is byte-identical.

### Measured background endurance

`measure-spike.ps1 -Mode background -Seconds 610` on the production binary,
dashboard destroyed, system sampling at 1 s, process sampling at 5 s, SQLite
persistence enabled, unelevated. The start/end files were read from one
directory snapshot each; the binary SHA-256, OS build, CPU, power plan and
sample counts are in `artifacts/bg-final-acceptance.json`.

| Metric | Result | Budget |
|---|---|---|
| Uninterrupted measurement | **615.9 s** | ≥ 600 s |
| CPU, one core / total | **0.289 % / 0.0241 %** | < 1 % |
| Private memory p95 / max | **12.54 / 12.58 MB** | < 100 MB |
| Working set p95 | 34.99 MB | report |
| WebView2 children | **0** | 0 |
| Process collections | **126**; last 11.2 ms; **peak 488.45 ms** | 5 s cadence |
| System samples | **627**; rows 4,691 | continuous |
| Dropped / peak queue | **0** / 15 of 64 | 0 dropped |
| Main / WAL / SHM at end | **864,256 / 1,062,992 / 32,768 B** | see below |
| Main + WAL growth | **1,062,992 B** over 626 samples (1,698.1 B/sample, WAL-only) | report |
| Startup / reopen | 766 ms / 625 ms | — |
| Quit (lifecycle, final binary) | 542 ms, exit 0 | < 2 s |

The run is compared with the previous 302.6 s baseline (0.289 % one core /
11.58 MB private p95, 0 WebView2) and the 615.1 s process-build run (0.32 % /
12.54 MB). CPU is unchanged and private memory is +0.96 MB at p95; the duration
difference is stated rather than treating a shorter run as a ten-minute pass.
Logical process writes were 1,121,106 B over 615.9 s (~157.3 MB/day), below the
250 MB/day logical-I/O budget; these are process counters, not physical SSD
writes. The main file did not grow in the window; the WAL did. That 1,698.1
B/sample is a pre-checkpoint WAL rate and must not be multiplied by 86,400; the
24 h projection remains the measured fill: 233.29 B/row, **19.22 MiB main /
22.69 MiB main+WAL** before checkpoint.

### Process-collector latency

The production collector is unchanged. The final 615.9 s run completed **126**
passes with no gap, last **11.2 ms**, but one pass peaked at **488.45 ms**. The
earlier 615.1 s run over the same code peaked at 27.3 ms. The endurance harness
records only last and peak, not a p95. Release probes:

| Probe | n | p50 | p95 | p99 | max |
|---|---:|---:|---:|---:|---:|
| No churn | 120 | 11.06 ms | **16.80 ms** | 27.14 ms | 33.02 ms |
| Churn, run 2 | 120 | 11.13 ms | **16.02 ms** | 25.79 ms | 28.10 ms |
| Churn, run 1 | 120 | 11.22 ms | **321.86 ms** | 384.16 ms | 386.69 ms |

The first churn run is not excluded. Its memory stage alone was 303 ms p95, while
open/CPU stayed sub-millisecond to low-millisecond; the second churn run and the
no-churn run were clean. The first run immediately followed a fresh release
build, which is consistent with a first-execution host scan, but that cause is
not proven. The final production run also produced one 488.45 ms pass while
Roblox was using 138 % of one core, so the tail is real and intermittent, not
only a probe artefact. It is 1 of 126 passes (below the p95 position), does not
run on the UI thread, and did not disturb the 1 s system sampler (627 samples,
no drops). A future strict-max gate should give the process pass a deadline and
publish partial results with the skipped processes marked unavailable; that
trades diagnostic completeness for a hard time bound and is not implemented in
this gate. No budget was changed.

### Foreground memory and navigation

Six states, 30 s each, same release binary, tree-private memory p95:

| State | Private p95 | Working set p95 | CPU, one core | Process panel |
|---|---:|---:|---:|---|
| Memory Investigator collapsed | **195.78 MB** | 423.35 MB | 1.82 % | unmounted |
| Memory Investigator visible | **260.90 MB** | 490.27 MB | 2.08 % | 8 rows |
| Hidden again | 239.05 MB | 474.96 MB | 1.63 % | unmounted |
| After 30 open/close cycles | 260.82 MB | 497.63 MB | 1.19 % | unmounted |
| Dashboard closed | **11.57 MB** | 31.85 MB | 0.45 % | none |
| Reopened | **193.52 MB** | 412.91 MB | 1.78 % | unmounted |

The JS heap stayed at 2.8–4.0 MB, so the extra tree memory is WebView2/native
allocation, not retained JavaScript data. Thirty cycles moved private memory
from 201.91 to 210.87 MB (+8.96 MB); a separate 100-cycle run moved 206.58 to
207.52 MB (+0.95 MB). That is a one-time allocator plateau, not continuous
growth. The open view costs 252.6–260.9 MB across the two runs. That is an
explicit on-demand diagnostic cost, not an approved permanent budget; no
virtualization was added for eight rows.

### Startup and lifecycle

Six launches on the final binary: window **418–512 ms** (cold-ish first 512 ms),
tray-ready **357–380 ms**, dashboard data-ready **1,551–1,693 ms** (warm median
1,603 ms). Stage trace: store 54.5–57.0 ms, system/process monitor 347–368 ms,
tray 358–380 ms, dashboard window built 811–879 ms. The recorded startup-to-tray
target (1.5 s) passes. First data still misses a hypothetical 1.5 s data-ready
target by 51–193 ms; that target was not changed. The delay is waiting for the
first 1 s sample and the bounded retry, not a blocking Rust initialization.Lifecycle: **20/20** cycles passed in both runs with no orphan host or WebView2
process. Run 1 had first close 416 ms and explicit Quit **551 ms**, but four
close cycles exceeded 1 s (1,118, 1,305, 3,581 and 10,113 ms; p50 513 ms). The
clean rerun had first close 397 ms, close **387–497 ms** (p50 414, p95 497),
reopen 617–645 ms, Quit **542 ms**, exit 0 and zero survivors. The 10.1 s
teardown is reported as a host/OS transient and did not reproduce; it is not
called a correctness pass or averaged away. Native tray menu interaction passed
**5/5**: both items were read from the real menu and clicked; 4 runs used the
tray icon's registered menu callback and 1 used a physical overflow right-click.
Reopen was 235–249 ms, ready 584–641 ms, native Quit 217–234 ms, exit 0, zero
WebView2 survivors.

### CI and local regression

`.github/workflows/ci.yml` runs on `windows-latest`: `npm ci`, `npm run
typecheck`, `npm run build`, a `dist/index.html` assertion, `cargo fmt --all --
--check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo
test --workspace --all-targets`. It has no deploy, signing or release step.

The local equivalent on Windows passed: fmt 0, clippy 0, **89 tests passed / 0
failed**, typecheck 0, production build 0. A hosted GitHub run has not been
executed because no push was authorised; the CI criterion remains **partial**.

### Manual acceptance procedure (not executed here)

Sleep/resume: start the release build, close the dashboard, wait for the sample
counter to advance, record it, sleep for 60 s, resume, wait 30 s, then reopen.
Expected: sample count advances, the gap is explicit, the process history resets,
and no sustained finding spans the gap. Windows logoff: with the app resident,
sign out and back in; verify one instance, the tray icon, no crash and a clean
Quit. These were not executed because they disrupt the active development
session. Side-by-side Task Manager capture remains unverified.

### Remaining failures and uncertainty

- The first lifecycle run's 10.1 s teardown missed the 10 s bound by 113 ms; it
  did not reproduce (clean rerun 387–497 ms) and is recorded as a miss, not
  averaged. The final endurance's 488 ms process pass and the first churn
  probe's 322 ms p95 are likewise preserved; the p95 probes remain below 50 ms.
- First data is 1.55–1.69 s; the 1.5 s data-ready figure is a hypothetical target,
  not an approved budget.
- The open Memory Investigator is ~253–261 MB; no foreground budget exists.
- Hosted CI, physical sleep/logoff, side-by-side Task Manager and runtime network
  capture remain manual or pending.
- The 25 MiB telemetry budget is unchanged; SHM is reported separately.

---

## 3.8 Phase 1 critical-notification increment (2026-10-29)

Authorised scope: critical-only notifications with a Rust policy, local snooze,
permission/status display, a bounded "why wasn't I notified?" record, actual
Windows delivery acceptance and resource measurement. No security audit, malware
scan, cleanup, process termination, startup change or remediation was added.

### Policy and persistence semantics

`crates/doctor-core/src/notifications.rs` owns a deterministic policy with an
injected wall clock, monotonic clock and permission state. It:

- accepts only `critical` findings with `high` confidence, at least one evidence
  row with a named source, stated limitations and a non-empty recommendation;
- rejects `warming_up`/stale reports (older than 3 sampling intervals, minimum
  5 s) and trend findings without the standard 6-sample/15 s contiguous window;
  disk capacity remains a point-in-time direct measurement and does not invent a
  sustained window;
- keys dedupe by rule plus affected object (disk title); an active finding is
  never re-submitted; a resolved-then-recurring finding must wait 30 minutes;
- enforces the 30-minute per-rule cooldown both against persisted deliveries and
  within one batch (two volumes from the same rule produce one toast);
- enforces five deliveries per rolling hour globally, counting requests already
  in the same batch;
- returns one of `notifications_disabled`, `not_critical`,
  `insufficient_evidence`, `stale_finding`, `cooldown_active`,
  `global_rate_limit`, `snoozed`, `duplicate_active`, `permission_unavailable`,
  `delivery_failed`, or `submitted_to_windows` for each decision.

Runtime ages use the monotonic clock. The bounded `notifications.json` beside
the database persists settings, wall timestamps, active keys and the last 32
decisions. A restart cannot reset the five-per-hour limit or forget an active
finding. A backwards wall clock is treated as "no time has passed" and
suppresses; a forward jump combined with a monotonic clock does not remove a live
cooldown. The file is not SQLite and is absent until a decision is written.

### Delivery, evidence and UI

- `doctor-core` emits each evaluated report through a `ReportObserver`; the
  sampler's only work is `sync_channel(1).try_send(report.clone())` after releasing
  the dashboard lock.
- `src-tauri/src/notifications.rs` runs one `doctor-notifications` thread. It
  evaluates the policy, invokes `tauri-plugin-notification` and records
  `submitted_to_windows` only after the builder returns success. A delivery error
  records `delivery_failed` and marks the finding active, preventing a retry
  storm. The queue has capacity one, so a stalled notifier drops a report
  snapshot, never a sample, and reports the drop.
- The Tauri permission state is read once at service start. Denied/unavailable
  produces an explicit decision and no submission. The requested sound is
  `silent`; Windows' toast XML contains `<audio silent="true"/>`.
- The dashboard's `Critical Notifications` panel shows armed/off, Windows
  permission, snooze 15 m/1 h/4 h and Resume, the 30-minute/5-per-hour rule, and
  the newest decisions. It says "Submitted to Windows"; the detail always says
  "display not confirmed". The panel is part of the destroyable dashboard; no
  notification state keeps WebView2 alive. Monitoring continues while snoozed.

### Real Windows acceptance (manual, debug shell)

`scripts/verify-notification.ps1` starts the debug shell with a synthetic
high-confidence critical finding through the normal service, using a unique
temporary policy file so the probe cannot consume the user's cooldown or rate
limit. It then reads
`Windows.UI.Notifications.ToastNotificationManager.History` and records the
result. Final run **2026-10-29**:

| Field | Result |
|---|---|
| History before / after | 6 / 7 |
| New toasts | **1** |
| Matching toasts before / after | 5 / 6 |
| Matching title | `System Doctor probe` |
| Body | acceptance summary + `Evidence: CPU busy time 99% >= 95% (source: notification probe)` |
| Audio element | **`<audio silent="true"/>`** |
| Conclusion | **submitted and retained by Windows** |

UI Automation did **not** find the banner in a parallel 12 s search, and a known
control PowerShell toast was also absent from UI Automation. The claim is
therefore limited to Windows accepting and retaining the toast. The test app is
an uninstalled debug build, so Windows uses the PowerShell AppUserModelID; Focus
Assist or notification settings can suppress the visible banner. The production
release was built and its UI inspected, but its probe path is debug-only.

A CDP inspection of the debug UI with the probe visible returned 8 panels,
`notificationPanelPresent=true`, one decision row and the exact text
`Submitted to Windows 00:14 System Doctor probe submitted; Windows display not confirmed`.
The release UI rendered the same panel with `ARMED`, permission `granted` and the
empty-history explanation.

### Tests

`cargo test --workspace --all-targets`: **110 passed, 0 failed** — 70 core unit,
2 core integration, 7 platform unit, 2 platform integration, 6 store unit,
19 store integration, 4 shell unit. New coverage: severity gating, insufficient
evidence, stale reports, active dedupe, resolved-then-recurring 30-minute
cooldown, same-rule batch cooldown, five-per-hour limit and its restart
invariant, snooze/resume, backward and forward clock jumps, denied/unavailable
permission, delivery error recording, bounded decisions, multiple critical
findings, queue overflow, shutdown with an in-flight delivery and process restart
state. `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`npm run typecheck` and `npm run build` are clean. The canonical
`npm run build:release` produced a 4,962,304 B binary with the embedded frontend.

### Ten-minute background endurance (release, window destroyed)

Harness: `scripts/measure-spike.ps1 -Mode background -Seconds 600`; Windows 11
build 26300, i5-10500H, 12 logical processors, Balanced power, unelevated.
Start `2026-10-29T00:00:34-04:00`, end `00:10:40-04:00`, **606.0 s uninterrupted**.

| Measurement | Result |
|---|---|
| Host CPU | **0.441 % one core / 0.0367 % total** (2.672 CPU-s) |
| Host private p95 / max | **12.08 MB / 12.20 MB** |
| Working set p95 | 34.64 MB |
| WebView2 during measurement | **0** |
| Logical process writes | **994,992 B / 606 s ≈ 141.9 MB/day** (not physical SSD writes) |
| Notification evaluations | **620**; last **1 µs**, peak **23 µs** |
| Notification queue | capacity 1; **0 dropped reports**, 0 submitted, 0 failed (no critical finding) |
| SQLite main start / end | 864,256 / **864,256 B** |
| SQLite WAL start / end | 0 / **885,832 B** |
| SQLite SHM start / end | 32,768 / **32,768 B** |
| Main + WAL | 864,256 → **1,750,088 B**; 1,428.8 B/sample is a pre-checkpoint WAL state, not a 24 h projection |
| Store queue | pending 10 at end, peak 15 of 64, **0 dropped**, 0 clock-rejected |
| Store flush | last 259 µs, average **355 µs**, peak **13,117 µs** |
| Process collector | 124 passes, last **14.24 ms**, peak **27.07 ms**, 15 tracked; 10.39 ms after reopen |
| System samples | 620 |
| Dashboard reopen | 656 ms; process UI rendered 8 rows |
| Startup in this launch | **998 ms** to window |

CPU is **+0.152 pp above** the prior 0.289 % acceptance run (still far below the
1 % budget); private memory is **+0.50 MB** above 11.58 MB. The notification
thread contributes one evaluation per second and no delivery in this run, so the
CPU delta is not attributed to a specific cause; the matched six-launch and
write/queue figures are reported as measured. The binary grew from 4,680,192 B to
4,962,304 B (+282,112 B) with the notification plugin.

Storage: the notification feature adds no SQLite table, column or row. The main
database was byte-identical at start/end; WAL growth is the existing telemetry
writer's pre-checkpoint state. The existing 19.22 MiB/day post-checkpoint budget
and 25 MiB cap are unchanged. `notifications.json` was absent because no critical
finding produced a decision.

### Startup and native lifecycle

Six-launch probe (`scripts/measure-startup.ps1`): window **415–506 ms**, first
data **1,533–1,766 ms** (warm median **1,547 ms**), no failures. Trace stage
`notifications_ready` was **53.4–57.6 ms**, about 0.5 ms after `store_ready`; the
notification service does not add a meaningful startup stage. The endurance
launch's **998 ms** window appearance is retained as an outlier; it is within the
1.5 s startup target but above the prior 416–632 ms window.

Native tray (`scripts/tray-lifecycle.ps1`): both menu items present (`Open
Dashboard`, `Quit System Doctor`), reopen **58 ms**, Quit **650 ms**, exit **0**,
**0** WebView2 survivors, no failures. The previously reported process-pass
27.07 ms peak is below the 50 ms target; the prior 488 ms outlier is not claimed
fixed.

The 20-cycle lifecycle harness against the same release binary
(`artifacts/spike-lifecycle-notifications.json`) also passed **20/20**: window
**504 ms**, samples continued **9 → 24** and process collections **1 → 4** while
the dashboard was destroyed, every second instance exited, reopen **621–667 ms**,
close **441–484 ms**, Quit **536 ms**, exit **0** and **0** WebView2 survivors.
The reopen figure measures a second-instance activation, not the native tray
menu path above, so the two are recorded separately.

### Remaining failures and uncertainty

- No visual banner confirmation: Windows Action Center history proves acceptance
  and retention, not that a banner was seen. UI Automation did not expose either
the probe or a known control toast.
- The uninstalled debug build is attributed to PowerShell by Windows. Production
  installation/AppUserModelID registration is not part of this increment.
- Windows permission is read once at service start; changing it later requires a
  restart. Focus Assist/notification settings are not polled.
- At the time of this earlier run, notification state used a direct write. The
  later reliability work and its remaining limits are recorded in §3.9.
- No real telemetry critical finding occurred during the endurance run; delivery
  was accepted through a synthetic probe that still ran the real policy and
  delivery path. The production release's probe is compiled out.
- Hosted CI, physical sleep/logoff, Task Manager capture and runtime network
  capture remain open. Foreground tree memory and the process collector's long
  tail retain their prior recorded status.

---

## 3.9 Notification reliability and Phase 1 closure gate

### Persistence and restart safety

Notification state is serialized to a sibling staging file, flushed and synced,
then replaced using Windows `ReplaceFileW` (or `MoveFileExW` for a first file).
The previous primary is kept as a backup on ordinary replacement. Windows does
not support `REPLACEFILE_WRITE_THROUGH`; syncing the staged file is not a promise
of durability through every power failure or storage-device failure. Windows can
move the old file to the backup on certain replacement errors; recovery does not
assume that the destination always remains in place. See
[Microsoft's ReplaceFileW documentation](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew).

A valid primary is loaded normally only when no interrupted staging/repair file
exists. A missing or corrupt primary with a valid backup recovers the older
settings but pauses delivery: a backup may predate a submission or snooze.
An interrupted write, unreadable state or failed write also pauses delivery. The
user must explicitly re-enable it; the repaired state reserves the entire global
allowance for one hour so lost rate-limit history cannot cause a storm. A
separate recovery staging file preserves evidence if recovery itself crashes.
On recovery replacement without a backup name, a rare Windows replacement error
can move the invalid primary; the valid backup is retained, and if neither it nor
the primary remains readable, delivery remains paused.
An absent primary, backup and staging files is treated as first launch; losing
all of them together is indistinguishable from first launch. Directory creation
failure leaves the notification service unavailable rather than affecting the
monitoring service.

Each eligible batch is reserved and persisted before any call to Windows. A
crash during the OS call therefore consumes the allowance without asserting that
the toast was displayed. A failed submission also consumes its reservation; a
crash before a submission may suppress a notification conservatively. Runtime
cooldowns for submissions made in the current run use monotonic time. Records
loaded after restart, including recovery reservations, continue to use wall time:
a backward jump suppresses, but a forward jump can prematurely expire their
limits, whether it happens across or after restart. It cannot be reliably
distinguished from elapsed time without a trusted persistent clock.

### Installed notification identity

The existing NSIS per-user installation generated a Start Menu shortcut with
AppUserModelID `dev.systemdoctor.desktop`. A debug probe launched from the
installed path through that shortcut produced one new silent toast in Windows
notification history under that app ID, not PowerShell. This proves OS
acceptance and retention attributed to the app ID for the synthetic probe; it
does not prove that a visible banner appeared. The probe binary was debug-only
and temporarily substituted at the installed path; the production binary was
restored afterward. A real critical finding through the final release has not
been observed.

### Acceptance checklist

- **Implemented and locally verified:** atomic replacement tests, policy gating,
  cooldown/snooze restart behavior, bounded history and queues, local full Rust
  and frontend checks, and the production build. Current run details follow below.
- **Partially verified:** installed-path synthetic toast attribution and Windows
  history; actual release finding and banner remain unobserved. Physical disk
  writes, 24-hour real-time retention and on-wire network behavior are not proven.
- **Known outliers retained:** 10.1 s WebView2 teardown and 488 ms process-pass
  peak in earlier runs; neither is claimed fixed. On-demand Memory Investigator
  tree private memory remains approximately 253–261 MB in prior measurements.
- **Manual / external acceptance pending:** hosted CI, physical sleep/resume,
  Windows logoff, Task Manager side-by-side comparison, network capture and a
  visually observed production toast. See the procedures in §3.7.
- **Deferred:** adaptive sampling and later-phase capabilities, including
  security, remediation, cleanup and startup management; none was added here.

### Local regression results

`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace --all-targets` (127 tests), `npm run typecheck`,
`npm run build`, and `npm run build:release` passed locally. The focused
notification runs passed 19 service tests and 18 core policy tests. Native tray
Open and Quit passed with actual overflow-menu clicks (62 ms reopen, 230 ms Quit),
exit 0 and no WebView2 survivors. A 20-cycle close/reopen run passed, with
continued system and process sampling and exit 0. These lifecycle checks were
performed on the preceding release build, not the later rebuilt binary.

### Production endurance and I/O

On Windows 11 Home 26300, i5-10500H, Balanced power and normal user permissions,
the canonical release binary (SHA-256
`12a8a22a71c26929044914548c99e28e259c8eb19b264aab0518bb4ecb9d72ac`)
ran for **604.8 uninterrupted seconds**, 2026-10-29 22:08:16–22:18:20 EDT,
with the dashboard destroyed, 1 s telemetry, 5 s process sampling and SQLite
persistence enabled. The harness uses an env-gated status file and remote
debugging for measurement; this is not an entirely uninstrumented run. Startup
was 525 ms, reopen 1,069 ms; 619 UI-observed samples and 124 process collections
were reported. Two earlier reliability attempts ended with `host exited during
measurement`; their cause was not established and they are not passing results.

| Measurement | Current run | Prior notification baseline |
|---|---:|---:|
| Duration | 604.8 s | 606.0 s |
| Background CPU, one core | 0.377% | 0.441% |
| Private memory p95 / maximum | 12.76 / 12.82 MiB | 12.08 / 12.20 MiB |
| Working set p95 | 35.06 MiB | 34.64 MiB |
| WebView2 at end of closed run | 0 | 0 |
| Logical process write I/O | 1,073,103 B | 994,992 B |

These are single runs on a busy desktop; differences are observations, not a
controlled speedup or isolated notification-persistence cost. No critical finding
occurred and the notification decision history stayed empty, so this run does not
measure I/O for an actual atomic notification-state write. Logical process write
counters include other writes and are not physical disk writes. Notification
policy evaluated 620 reports, last 0 µs / peak 24 µs, with capacity 1 and zero
report drops. The SQLite writer peaked at 15/64 queued samples, with zero drops;
the process collector's peak was 33.849 ms. Neither the earlier process latency
nor WebView2 teardown outlier is claimed resolved.

At the end snapshot, SQLite main was **864,256 B**, WAL **964,112 B** and SHM
**32,768 B**: main + WAL **1,828,368 B**, all three **1,861,136 B**. Since the
pre-launch snapshot, main + WAL grew 964,112 B; main + WAL + SHM grew 996,880 B.
The 25 MiB telemetry budget continues to cover main + WAL, not SHM or the
separate local notification state. This short run does not establish 24-hour
physical writes or an incremental persistence-I/O cost.

Formal Phase 1 closure remains a user decision after reviewing the remaining
partial and manual checks; implementation alone is not evidence that they passed.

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
| Fixed 10% all-core threshold would suppress one busy core on 12 threads | Derived threshold from logical processors; 100% one core = 8.33% all-core; regression test added |
| Process history could grow with every PID ever seen | Retain only current shortlist keys; CPU baseline map bounded to returned rows |
| Process sampler could be mistaken for a UI-thread cost | Independent 5 s thread, no queue, no SQLite, joined on Quit |
| Foreground memory rose with the new panel | Recorded as 235–270 MB versus 198–214 MB; no budget changed |
| Process panel mounted off-screen at all times | Conditional mount behind a live summary; default tree p95 257.9 → 200.8 MB (§3.6) |
| First dashboard poll waited a full 2 s presentation tick for sample one | 150 ms retry (max 20) until `latest` is non-null; data-ready 3.1 s → ~1.6 s (§3.6) |
| System startup enumerated every process via `System::new_all()` | Fill only CPU list/RAM for the system collector; process work stays in its own adapter (§3.6) |
| Process p95 was published from a 20-pass sample containing a cold second pass | 120-pass churn probe: p95 18.1 ms, max 27.4 ms; the 62.8 ms transient is preserved as history (§3.6) |
| Quit harness sampled WebView2 survivors in the same instant as host exit | Wait up to 10 s for zero; final smoke then passed with 0 survivors (529 ms Quit) |
| "Combined" SQLite total was actually main + WAL + SHM | 528,384 + 391,432 + 32,768 = 952,584 B; report columns separated in §3.7 and the budget is main + WAL |
| ADR-022 said notification state resets on restart | Runtime uses monotonic time, bounded JSON persists wall timestamps and active keys; restart and clock-jump tests added (§3.8) |
| Two volumes from one rule could both submit in one batch | Per-rule cooldown now also covers requests already in the current batch; regression test added (§3.8) |
| A successful OS call could be mistaken for a visible toast | Decision and UI say `submitted_to_windows` / "display not confirmed"; Action Center history is separate evidence (§3.8) |
| Plain `cargo build --release` produced a dev-server binary | Release-only `compile_error!` when `custom-protocol` is absent; canonical `npm run build:release` (§3.7) |
| Tray Open/Quit had only been tested through equivalent functions | Native menu items clicked in 5/5 runs; one physical overflow right-click (§3.7) |
| CI criterion was open | Lean Windows workflow added; local equivalent clean, hosted run pending (§3.7) |
| Process latency probe first churn run reached 322 ms p95 | Preserved, not averaged; two later 120-pass runs were 16.0/16.8 ms p95 and the product run peaked at 27.3 ms (§3.7) |
| Notification state was described as resetting on restart | Monotonic runtime + persisted wall timestamps/active keys; restart, cooldown and rate tests (§3.8) |
| Storage scan entry caps were incremented with the file counter | A separate per-directory entry counter drives the 4 M/200 k limits; fixture tests cover both |
| The first storage resource run sampled once because cached NTFS enumeration finished in 471 ms | Repeated on `C:\Windows` (27.16 s) with the sampler in the loop: 87 samples; cancellation run: 15 samples |
| Full-volume scan hit the 2 M cap at 56% and the configured 15-minute guard was never checked | Limits raised to 4 M entries / 2 M link IDs and the duration guard is enforced during the walk; the volume result is still partial and labelled so |
| The panel chip said `complete` while coverage said `Partial scan` | The chip now shows `partial` whenever a terminal result has `complete = false`; verified on the final build |
| Two same-rule objects in one report could both submit | Per-rule cooldown covers the whole batch; regression test (§3.8) |

---

## 5. Blocked / needs the owner

| Item | Why it blocks | Recommendation |
|---|---|---|
| Remaining Phase 1 | The notification increment is the only newly authorised slice | Review §3.8; then choose adaptive sampling or the remaining acceptance items |
| Hosted CI | CI has not executed on GitHub | Run the committed Windows workflow when a push is authorised |
| Notification banner visibility | Action Center history proves acceptance, not a visible banner | Treat as manual OS acceptance; Focus Assist and app identity can suppress it |
| Panel-open memory | 252.6–260.9 MB p95 when the Memory Investigator is explicitly opened; no foreground memory budget exists | Decide whether an on-demand investigation view needs a gate before adding one |
| Physical sleep/resume and Windows logoff | Not safely automatable without disrupting the session | Run the manual procedure in §3.7 before claiming those paths |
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
- Foreground default tree private memory is **195.8 MB p95** with the Memory
  Investigator collapsed; opening it on demand costs **252.6–260.9 MB**. The
  panel is no longer mounted off-screen. Thirty open/close cycles moved the tree
  by +8.96 MB once; 100 cycles moved it by +0.95 MB, a one-time allocator
  plateau rather than continuous growth. No foreground memory gate exists yet.
- "First data ready" is **1.53–1.77 s** (window 0.415–0.506 s, tray ready
  0.35–0.36 s). The 1.5 s target in ARCHITECTURE is startup-to-tray and passes;
  no data-ready budget has been invented or silently substituted. One endurance
  first launch showed the window at 998 ms; it is retained as an outlier.
- One lifecycle teardown in twenty took 10.1 s (three more took 1.1–3.6 s) and
  one first-execution process probe measured 322 ms p95. Neither left an orphan
  nor reproduced on later runs; both remain unexplained and are not averaged
  away.
- Physical disk writes were not measured. Process write counters are logical I/O
  (including IPC); database file sizes and WAL growth are the storage evidence.
- Process history is memory-only and resets at gaps/restart; 157–158 protected
  processes are unavailable without elevation and are shown as null, not zero.
- Security checks, remediation, autostart, hosted CI, network capture and
  macOS/Linux remain absent. The installed-path synthetic notification was
  attributed to the app ID, but a visible banner and a real critical finding
  through the final release remain unverified (§3.9). Crash-safe persistence is
  implemented with conservative recovery, subject to the stated limits.
- There is no audit table yet because there are no interventions. When one is
  added it must not share metric retention.
- Native tray Open and Quit passed 5/5 through a callback-opened menu, with the
  activation verified by the menu dismissing before the exit was accepted; the
  tray host window and both menu items were asserted. The synthetic pointer click
  is not reliable against a menu opened by a posted callback, so the harness
  reports an unverified activation as a failure instead of a click. Sleep/resume
  and Windows logoff remain manual acceptance items; physical tray Quit is no
  longer one.
- The WAL was observed at 4.15 MB during the 24 h fill; its steady-state bound
  depends on SQLite's auto-checkpoint and was not measured over a wall-clock day.
  SHM is a fixed 32,768 B transient file and is reported separately from the
  main + WAL budget.
- The env-gated status-file instrumentation remains in the shell for the
  measurement harness; it is not enabled in normal runs and must be removed or
  replaced by a trace sink before release hardening.
