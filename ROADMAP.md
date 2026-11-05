# Roadmap

Each phase ends with a gate that is checked by running something, not by
believing something. A phase does not begin until its predecessor's gate is met
and, where marked, approved.

Legend: **Gate** = objective exit criteria. **Approval** = a decision only the
project owner can make.

---

## Phase 0 — Research and architecture ☑ (approved with revisions)

Reuse and licence survey, runtime choice, process model, module boundaries, data
contracts, safety model, budgets, risk register, phase plan.

**Review outcome:** conditionally approved. D1, D3, D4 and D7 accepted; D4 revised
to an app-owned setting. The required revisions (consent vs authorization, budget
definitions, separate retention, privilege boundary) were applied, and a
lifecycle/budget feasibility spike was authorised. After that spike, D2, D5 and D6
were approved as recommended (see **Decisions** below).

**Gate:**

| # | Criterion | Where |
|---|---|---|
| 1 | Repository and environment inspected, including what the prototype does and does not do | `docs/PROGRESS.md` §1–2 |
| 2 | Reuse candidates compared on licence, maintenance, fit, and rejected with reasons | `ARCHITECTURE.md` §1, `DECISIONS.md` |
| 3 | Module structure with a one-directional dependency rule | `ARCHITECTURE.md` §3 |
| 4 | Data contracts for collectors, rules, policy, actions, store and UI | `ARCHITECTURE.md` §4 |
| 5 | Background lifecycle and process boundaries specified | `ARCHITECTURE.md` §2 |
| 6 | Security posture sources and their limits documented | `ARCHITECTURE.md` §9 |
| 7 | Permission, consent, audit, privilege and emergency-stop model | `SAFETY.md` |
| 8 | Phase 1 acceptance criteria, measurable | `docs/GOAL.md` |
| 9 | Performance budgets with measurement methods | `ARCHITECTURE.md` §13 |
| 10 | Risks and unresolved decisions listed | `ARCHITECTURE.md` §15–16 |

| 11 | Review revisions applied: consent vs authorization, both CPU units, separate retention, privilege boundary, revised first action | `SAFETY.md` §4, §7, §8, §10.1; `ARCHITECTURE.md` §6, §13, §16 |

**Decisions:** D2 (extend the dashboard), D5 (critical-only silent notifications,
30 min cooldown, 5/hour cap, quiet hours off) and D6 (autostart off; explicit
opt-in in Phase 2) were **approved after the spike review** (2026-10-26). See
`ARCHITECTURE.md` §16.2. D5 is implemented by the critical-notification
increment; D6 autostart remains unimplemented.

---

## Phase 1 — Windows monitoring foundation

**Goal:** a monitor that is genuinely resident, genuinely cheap, and trustworthy
enough to leave running.

**Spike result (verified, 2026-10-26):** tray present and resident; close destroys
the dashboard and **all 6 WebView2 processes in 343–424 ms** while sampling
continues (4 → 19 samples closed); reopen 621–651 ms; explicit Quit 526 ms with
exit code 0. Background 10-min: **0.041 % of one core, 10.4 MB private, 0 bytes
written, 0 WebView2 processes**. Foreground tree: median 2.02 % one core,
187–195 MB — **one of five runs measured 3.05 % and missed the 3 % target**.
Background budgets pass; foreground is marginal. Evidence: `docs/PROGRESS.md`
§3.2.

The store/platform increment is complete: SQLite 24 h history, retention, hard
caps, restart recovery, the `doctor-platform` extraction, a 20-cycle soak and a
10-minute background measurement are recorded in `docs/PROGRESS.md` §3.3. The
process-investigation increment is also complete: read-only Win32 process
collection, honest memory accounting, gap-aware process rules and the Memory
Investigator are recorded in §3.5. The critical-notification increment is
implemented: Rust-enforced eligibility, cooldown/rate limits, local snooze and
a decision log are recorded in §3.8; persistence hardening and partial Windows
acceptance are recorded in §3.9. Security checks and remediation are still not
authorised.

**Completed before this increment:**

- Tray-resident lifecycle (verified again over 20 cycles with the store attached).
- SQLite (rusqlite bundled, WAL) 24 h history: batched writes, retention sweep,
  row/page caps, restart recovery, chart from the writer snapshot.
- Platform extraction: `SysCollector` in `doctor-platform`, core free of
  `sysinfo`, real-counter contract tests preserved.
- 20-cycle lifecycle soak, 604 s background run on the final binary, six
  foreground runs, queue and flush-latency measurement.

**Storage/gap increment (complete):** profiling showed v1 cost 742 B/row because
`detail_json` repeated field names, CPU brand and volume labels. Schema v2 uses
typed columns and compact per-core/disk blobs, keeping every raw 1 Hz sample at
233.29 B/row — **20,156,416 B (19.22 MiB) per 24 h**, 22.69 MiB including WAL, all
three fills byte-identical. Rules now split windows at gaps, backward clocks and
stalls; reports carry `evidenceSpanMs` and stay `warming_up` without 15 s of
contiguous evidence; findings carry explicit limitations. Evidence:
`docs/PROGRESS.md` §3.4.

**Process investigation increment (complete):** a native Win32 adapter enumerates
processes every 5 s independently of the 1 s system sampler. It records PID +
creation identity, normalized one-core/all-core CPU deltas, working set, private
commit, status and access errors; inaccessible processes are null, never zero.
Memory accounting uses `GlobalMemoryStatusEx` and `GetPerformanceInfo` and states
which counters overlap. Two deterministic rules raise only investigation
candidates: sustained one-full-core CPU and private-commit growth over a
contiguous window. The Memory Investigator shows the top processes, a detail
history and explicit gaps/unavailable states. Process data stays in memory, so
the 25 MiB system-telemetry budget is untouched. Evidence: `docs/PROGRESS.md`
§3.5.

**Reliability/acceptance gate (complete):** the canonical
`npm run build:release` embeds the frontend and a bare release cargo build is
rejected; SQLite now reports main, WAL and SHM separately (the 32,768 B
“combined” difference was SHM, not a checkpoint mismatch); native tray Open and
Quit passed 5/5; a lean Windows CI workflow is committed; and the 615.9 s
background run measured **0.289 % one core / 12.54 MB private p95 / 0 WebView2**.
One lifecycle run had a 10.1 s teardown (113 ms over the 10 s bound) and one
process pass peaked at 488 ms; both are recorded, not averaged away. Evidence:
`docs/PROGRESS.md` §3.7.

**Critical-notification increment (complete):** the policy lives in
`doctor-core`, is fed by a capacity-one report queue, and runs on a separate
`doctor-notifications` thread. It gates critical/high-confidence evidence,
rejects stale/insufficient/unauthorized states, dedupes active findings, applies
a 30-minute per-rule cooldown and five-per-hour global limit, persists bounded
state across restart, and supports local snooze/resume. The dashboard has a
"Why wasn't I notified?" decision panel and labels delivery as submitted to
Windows, not seen. A real toast was accepted and retained in Windows Action
Center history with `<audio silent="true"/>`; banner visibility is unconfirmed.
Evidence: `docs/PROGRESS.md` §3.8.

**Remaining Phase 1 (not authorised / partial):**

- Adaptive 1–5 s sampling with hysteresis. Configurable intervals and gap-aware
  rule windows are done; the automatic policy is not.
- A hosted CI run and the runtime network capture. The Windows workflow is
  committed and its local equivalent passes; the longer process soak is now the
  615 s acceptance run.
- Foreground default tree memory is **195.8 MB p95** with the Memory Investigator
  collapsed. Opening the investigation view on demand costs **260.9 MB**; no
  foreground memory gate exists. Thirty open/close cycles added +8.96 MB once;
  100 cycles added +0.95 MB, so this is a plateau, not continuous growth.

**Gate:**

1. With the dashboard closed at 1 s: ≤ 1 % of one core (10-min mean) and
   ≤ 100 MB private; zero `msedgewebview2.exe` children after 10 s.
   **Verified: storage build over 605.9 s — 0.036 % of one core, 12.40 MB, zero
   processes. Process build over 303.3 s — 0.294 % / 13.47 MB, zero processes.
   Acceptance build over 615.9 s — 0.289 % / 12.54 MB, zero processes, 627
   samples, 0 drops. Notification build over 606.0 s — 0.441 % / 12.08 MB,
   zero processes, 620 notification evaluations, 0 queue drops.**
2. Close → reopen → quit loop × 20 leaves no orphan process and no orphan thread;
   quit completes in < 2 s. **Verified twice: 20/20 both runs, exit 0, zero
   survivors. Run 1 close 427–10,113 ms (four cycles >1 s), quit 551 ms; the clean
   rerun close 387–497 ms (p95 497), reopen 617–645 ms, quit 542 ms. Native tray
   Open/Quit passed 5/5, 217–234 ms native quit; the notification build's native
   rerun reopened in 58 ms and quit in 650 ms with zero survivors.**
3. History survives restart; rows older than 24 h are gone within 5 min; DB
   ≤ 25 MiB/day; system tick p95 < 5 ms with process sampling.
   **Pass on storage/restart/retention: 19.22 MiB/day (22.69 MiB with WAL).**
   The process pass is independent and does not run on the UI thread: **16.0 ms
   p95 / 28.1 ms max over 120 release passes with churn** and 16.8 ms p95
   without churn. One first-run churn probe measured 322 ms p95 and one final
   endurance pass peaked at 488 ms; both are preserved as intermittent host/OS
   tails, not p95 misses, and no pass ran on the UI thread. The prior system tick
   666 µs avg / 1.361 ms peak remains the last direct tick measurement. Startup
   to the window was 415–506 ms and tray-ready 353–365 ms across six notification-
   build launches, below the 1.5 s target; first data was 1.53–1.77 s, which misses
   a hypothetical 1.5 s data-ready target. One endurance first launch showed the
   window at 998 ms, retained as an outlier.
4. A single-sample spike, a brief burst and a sleep/resume gap each produce no
   finding; tests prove both. **Verified in deterministic tests: gap, explicit
   gap metadata, backward clock and interval change; physical sleep is manual.**
5. A critical finding produces exactly one notification in 30 min; warnings never
   notify. **Verified: 16 core policy tests plus 4 service tests; real Windows
   toast accepted and retained, silent audio confirmed, banner not visually
   confirmed.**
6. `cargo fmt`, `clippy -D warnings`, `cargo test`, `tsc`, `vite build` all clean;
   no runtime network connection (verified, not assumed). **Local equivalents
   clean on Windows: 110 tests, fmt, clippy, typecheck and production build. The
   Windows workflow is committed; a hosted run has not been executed. Network
   capture still open.**
7. Every finding in the UI shows evidence, window, confidence basis, limitations
   and source. **Verified: every system and process `Evidence` row carries a
   collector/API source; the dashboard renders it.**

**Not in Phase 1:** any write action, security checks, elevation, autostart, GPU
or thermal sensors, macOS/Linux.

---

## Phase 2 — Evidence depth and root-cause investigation

**Goal:** move from "something is wrong" to "this is the most likely explanation,
and here is what it is not".

Delivered:

- ☑ **Storage Investigator v1 (2026-10-29):** read-only, on-demand scan of a local
  folder or volume; handle-based traversal that never follows reparse points or
  hydrates cloud placeholders; hard-link deduplication; logical/allocated size;
  bounded folder/file/candidate retention; evidence-based artifact risk labels;
  explicit partial-coverage reporting. Release scan of `C:\Windows`: 220,731
  files / 203,366 folders in 27.16 s, 51 unreadable folders marked partial. A
  whole-`C:\` attempt reached the 4 M-entry cap after 466.6 s and is explicitly
  partial. No cleanup, deletion or persistence exists.
- ☑ **Storage scale and cleanup planning (Phase 2B, 2026-10-30):** streaming
  scanner with lazy path materialisation, compact link-ID set, bounded top-N
  heaps, no per-directory cap, 8 M entries / 15 min / 4 M link IDs, and explicit
  termination; deterministic schema-v1 review plans with nested-candidate
  deduplication, evidence, confidence, risk, reclaim ranges, exclusions and
  bounded revalidation; local atomic export and untrusted-plan validation. The
  dashboard has filters, selection, exclusions, revalidation and export, and no
  execution control. See `PROGRESS.md` for the current before/after run.
- ☑ **Safe cleanup execution v1 (Phase 2C, 2026-10-30):** fresh in-memory preview,
  one-shot consent, per-target identity/marker/reparse/delete-access/recovery
  revalidation, handle-based same-volume quarantine move, atomic local audit
  journal, startup reconciliation, bounded worker cancellation and confirmed
  restore. Only Rust `target` and Node.js `node_modules` are allowlisted; there is
  no permanent deletion, purge, elevation or automatic cleanup. Controlled fixture
  evidence is in `PROGRESS.md` §3.10. Quarantine purge is deliberately deferred.
- ☑ **Stabilization and purge denial (Phase 2E, 2026-11-01):** permanent purge is
  denied in core policy, platform executor, shell commands and frontend; audit and
  restore fail closed on unreadable history; acceptance harnesses were rebuilt
  around one authorized fixture root and ownership-verified process termination.
  Release gates: 236 Rust tests, strict Clippy, frontend build, 2 × 20 lifecycle
  cycles, native tray Open/Quit, 605.9 s closed-dashboard endurance at 0.284 % of
  one core, and a disposable quarantine/restore run (3 moved, 3 restored).
  Permanent deletion is **not** implemented; crash harnesses remain disabled.
  Details in `PROGRESS.md`.
- ☑ **Quarantine inventory and recovery proof (Phase 2D, 2026-10-31):** read-only,
  metadata-only inventory of every journal-known quarantine entry with
  conservative `captured`/`restored`/`missing`/`inconsistent`/`uncertain`
  classification and confirmed restore; preview redemption bound to the scan
  root and finish time; serialized restores; a real process-kill harness across
  four crash points; foreground memory attributed per process; and a bounded
  purge contract in `doctor-core` that is deliberately not exposed. No purge,
  deletion or space reclamation exists yet. Details in `PROGRESS.md`.

Scope (remaining):

- Process attribution attached to findings at finding time, with explicit
  correlation caveats and a "what this does not prove" line.
- Disk I/O counters (queue length, latency) and network rates; paging/commit
  pressure; rules for I/O saturation and fill-rate trend.
- Startup inventory (read-only): `Run`/`RunOnce`, Startup folders, scheduled-task
  logon triggers; estimated startup impact, labelled as an estimate.
- Bounded deep diagnostics: one 60 s session at 250–500 ms with process sampling,
  cancelable, result attached to the finding.
- Session/boot comparison from stored history; "what changed since yesterday".
- Rule management: per-rule disable, evidence export, and a false-positive
  feedback record.
- Battery/power-aware cadence (5 s idle) if measurement shows it pays.

**Gate:**

- Each new rule has a fixture test, a real-machine smoke test, and a documented
  false-positive analysis.
- Deep-diagnostic session overhead measured and bounded; can be cancelled mid-run
  and leaves nothing running.
- Correlation wording checked by review: no causal claim without an intervention.
- 24 h restart produces a correct "yesterday vs today" comparison.

---

## Phase 3 — Security posture and one safe remediation

**Approval needed before any write code is merged.**

Scope, read-only first:

- Defender/AV health via Security Center, firewall per profile, update recency,
  Secure Boot, UAC, startup inventory with signatures/publishers, listening ports
  with owning process.
- Every check returns `pass | attention | unverified | not_applicable` with API
  source, timestamp and privilege state. Unknown is never reported as bad.
- Security findings never auto-remediate.

Then exactly one write path, per `SAFETY.md` §7:

- `settings.snooze_notifications`: plan, preview, one-shot consent, execute,
  read-back verification, audit, immediate rollback.
- App-owned setting only; no registry, file, service, process or other app.
- Unelevated, reversible, audit-chained; not grantable.

Startup inventory stays read-only in Phase 3. Startup *management* moves to a
later phase with its own review (publisher identity, machine-wide entries,
restore tests, interference confirmation).

### Phase 3A — Startup and background investigator v1 (implemented 2026-11-02; awaiting review)

Read-only inventory of HKCU/HKLM Run keys, StartupApproved state, current-user and
common Startup folders, configured services and TaskCache evidence, with a reused
five-second process snapshot, sample-age and permission reporting, and
deterministic observations. Scheduled tasks are explicitly partial evidence and
publisher verification is deferred. Acceptance uses graceful-only shutdown and
fixtures only under `C:\SystemDoctorTestFixtures`. Startup management remains
out of scope.

**Phase 3B candidates:** publisher/signature verification; bounded Task Scheduler
enumeration; shortcut target resolution; service runtime and trigger state;
per-user sessions; restart and impact evidence from retained samples.

**Gate:**

- On a stock Windows 11 machine, zero critical false positives across all checks
  (verified by review of each output, not by assertion).
- The action refuses without consent, rejects out-of-set durations, re-checks
  preconditions, verifies by read-back, and restores the exact prior setting in a
  test.
- No command surface can name an arbitrary privileged operation; the helper
  rejects unknown ids and out-of-scope parameters (unit test + review).
- Audit row exists for refusal, success, failure and rollback; hash chain
  validates.
- Emergency stop revokes grants and blocks execution, including after restart.
- Security review of the diff, focused on mutators and TOCTOU.

---

### Phase 3B — Performance impact and memory-pressure analysis (implemented 2026-11-03; awaiting review)

Read-only explanation of why memory and CPU are high, built entirely from the
existing system sampler, five-second process snapshot and cached startup
inventory. The report separates physical RAM, working sets, private commit,
commit charge, cache and kernel memory; attributes contributors by stable
identity; reuses the sustained-CPU and growth rules; and associates startup
entries only by exact executable path with explicit non-causal language. No new
collector, write path, elevation or automatic optimization.

**Gate:**

- Memory accounting never adds private commit or working sets into physical RAM;
  commit-only pressure is distinguishable from physical pressure.
- A stale or missing process sample, unavailable memory counters and inaccessible
  rows are explicit, never presented as zero or healthy.
- CPU is attributed only to observed process identities; elevated total CPU with
  no sustained lead is labelled unattributed.
- Startup matches require path and PID/creation-time identity, are labelled
  Medium/Low confidence, and never claim launch causation.
- Findings are deterministic, carry severity, confidence, evidence, window,
  identity, uncertainty and a safe next step.
- Resource budgets, lifecycle, tray and ten-minute closed-dashboard endurance
  remain within the Phase 1/3A envelope.
- No process termination, startup disabling, service/registry write, purge,
  elevation or network telemetry is added.


## Phase 4 — Gaming and hardware health

**Goal:** useful gaming diagnostics without becoming a tweaker.

Scope:

- GPU utilisation/memory via PDH counters and DXGI (no vendor lock-in); NVML for
  NVIDIA telemetry where present.
- Optional thermal/fan sensors through a **separate, opt-in** LibreHardwareMonitor
  .NET sidecar (MPL-2.0 notices, explicit session, no admin at launch). A cheap
  first probe uses `sysinfo`'s generic ACPI zone where the platform exposes it,
  labelled as a zone reading rather than a CPU temperature.
- PresentMon-based frame-time capture for a user-initiated session only; frame
  pacing and 1 % lows, not synthetic scores.
- Thermal throttling diagnosis only with real sensor evidence; otherwise
  "unavailable".
- Performance profiles as *recommendations* first. Any system change follows the
  full action gate and is reversible; no undocumented tweaks.
- Elevated helper (`doctor-elevate`) only if a justified action needs it.

**Gate:**

- Sidecar failure or absence degrades to "sensor unavailable"; it can never stall
  sampling or block launch.
- Frame capture has a measurable, reported overhead and a hard stop.
- Licence notices and source offer for the MPL component ship with it.
- No profile applies a change without the SAFETY.md gate; rollback tested.

---

## Phase 5 — Cross-platform, packaging and hardening

Scope:

- macOS adapter: IOKit/SMC thermals, LaunchAgents/LaunchDaemons inventory,
  FileVault/Gatekeeper/SIP checks, notarised DMG.
- Linux adapter: `/sys/class/hwmon`, DRM fdinfo, systemd units, firewall/update
  checks, distro packaging.
- CI matrix on all three platforms; reproducible release builds; SBOM; third-party
  notices.
- Signed Windows installer; opt-in update check (off by default, no telemetry).
- Soak and long-duration reliability testing; crash recovery drill.

**Gate:**

- Each platform passes the same contract tests and a documented manual acceptance
  run on real hardware.
- Installer is signed and passes SmartScreen; macOS build notarised.
- With update checks disabled, a network capture shows zero outbound connections.
- SBOM matches the lockfile; licence audit clean.

---

## Deliberately out of scope, permanently

- AI/LLM diagnosis, cloud accounts, telemetry, remote crash reporting.
- Antivirus replacement, real-time protection, kernel drivers.
- Registry cleaning, "debloating", undocumented performance tweaks.
- Arbitrary file deletion or bulk cleanup.
- One-click optimisation bundles.
- Running the app or a persistent component as administrator.

### Phase 3C — Slowdown investigation sessions (implemented 2026-11-03; awaiting review)

Capture a real slowdown with an explicit baseline/mark/end workflow, then compare
the two windows from the existing samplers. The report separates available RAM,
commit, total CPU, process private commit and working set; joins processes by PID
plus creation time; distinguishes appeared/disappeared identities; and marks
disk/paging evidence as missing rather than inventing it. Sessions survive
dashboard close, are stored as bounded summaries (12 sessions, 30 days), and are
marked interrupted across app restart. No new collector, termination, startup
change, registry/service write, elevation or network telemetry.

**Gate:**

- State transitions handle start, mark, end, cancel, insufficient data,
  interruption and baseline expiry; a second active session is refused.
- Dashboard close/reopen and app restart preserve the correct state; a restart
  cannot silently continue an active sampling window.
- Comparison is deterministic and uses PID plus creation time; appeared processes
  have a null baseline, never zero.
- Missing samples, timestamp gaps, inaccessible rows and absent disk/paging
  signals are explicit; CPU is normalized consistently.
- Findings carry severity, confidence, both windows, metrics, identities,
  limitations and a safe next step, and never assert causation.
- Retention is bounded, corrupt metadata is skipped, and a failed write does not
  take down the live session.
- Focused/full tests, formatting, strict Clippy, frontend build, canonical release,
  two 20-cycle lifecycle runs, tray, ten-minute closed-dashboard endurance,
  harness self-test and a controlled real-machine session pass.

### Phase 3D — Evidence depth and reviewed startup action (proposed)

Add disk/paging counters only from a measured bounded source, publisher/signature
verification and bounded Task Scheduler enumeration. If the evidence is strong
enough, design one reviewed, reversible startup-management action behind the
existing plan/consent/verify/audit boundary. Investigation findings stay
observational and non-causal.

**Gate:** every new counter has measured overhead and documented semantics;
missing evidence is still explicit; the action is reversible, per-target, audited
and cannot run without fresh consent.
