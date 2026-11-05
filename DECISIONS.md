# Architecture Decisions

Format: context → decision → consequences. Each entry records what was rejected,
because "why not" is the part that gets lost.

---

## ADR-001 — Tauri 2 instead of Electron

**Context.** A desktop shell is needed for a local-first app that must feel native
and stay light. Electron bundles Chromium (~150 MB install, 80–150 MB idle RSS
before any app code); Tauri uses the OS webview (WebView2 / WKWebView / WebKitGTK)
and a Rust core (~3–10 MB binary, tens of MB RSS).

**Decision.** Tauri 2.12. Verified present here: WebView2 156, MSVC 2022 Build
Tools, Rust 1.98. The tray is a core feature (`tray-icon`); notifications,
autostart and single-instance use the official plugins (2.6.x, 2.7.x, 2.5.x at
the time of writing, to be pinned in `Cargo.lock`).

**Consequences.** Much smaller footprint and a real Rust backend. The cost is
platform webview variance (three engines instead of one) and WebView2 depending on
an OS component; both are acceptable for a monitoring tool and testable per OS.
Tauri 2's capability system also gives a precise permission boundary for free.

---

## ADR-002 — `sysinfo` as the Phase 1 sensor source

**Context.** CPU, memory and disk numbers are required on three platforms. Writing
Win32/IOKit/procfs plumbing for basic counters would be weeks of work for no
product benefit. `sysinfo` 0.39.6 is MIT, actively maintained, and reads native
counters on all three targets.

**Decision.** Use it, with `default-features = false` and only `system` + `disk`.

**Consequences.** CPU percentages are deltas between refreshes (so the first tick
is not trustworthy — the sampler waits one interval before collecting). GPU,
temperatures and fans are **not** covered; that is Phase 4's problem, isolated
behind the same `MetricSample` boundary. MIT is compatible with this project's MIT
licence; no notice obligations beyond attribution.

**Rejected:** hand-written Win32/PDH code (maintenance burden, three platforms),
`heim` (unmaintained), `systemstat` (thinner cross-platform coverage).

---

## ADR-003 — No SQLite in Phase 1

**Status: superseded by ADR-018.** The product now requires a 24-hour history that
survives restart, so Phase 1 includes SQLite.

**Context.** Historical metrics are a long-term requirement, but Phase 1 asks for a
small bounded in-memory history.

**Decision.** Ship a bounded ring buffer (`Vec` with front eviction, capacity
30–3600) and no database. `rusqlite` is deferred to Phase 2 where retention,
migration and write batching get designed together.

**Consequences.** Zero disk I/O, zero migration surface, and a smaller binary now.
History is lost on exit — stated openly in the UI ("no persistence"). The ring is
bounded by construction, so a long session cannot leak memory.

---

## ADR-004 — No async runtime, no `tokio` dependency

**Context.** Tauri brings its own runtime for IPC, but sampling is a periodic
blocking task: refresh counters, evaluate rules, publish.

**Decision.** One dedicated OS thread with a condvar for waiting. Rules run
synchronously.

**Consequences.** No extra dependency, no `Send` gymnastics, no executor
starvation, and shutdown is provably ordered. The cost is one thread (a few MB of
stack reserve) — cheaper than a runtime for this workload. `tokio` remains
available transitively through Tauri if a future feature genuinely needs it.

---

## ADR-005 — Interruptible wait instead of `sleep`

**Context.** With a 30 s interval, `thread::sleep` would delay both a shutdown and
an interval change by up to 30 s.

**Decision.** A `Mutex<ControlState> + Condvar` pair with a `wait_timeout`. Stop and
interval-change both notify; the loop re-checks its state.

**Consequences.** Shutdown is immediate (asserted by a test: a 30 s-interval monitor
stops in < 2 s), interval changes apply at once, and there is no polling to wake up.

---

## ADR-006 — Sustained windows, not instantaneous thresholds

**Context.** A single 100% CPU sample is normal (a build, a game loading, a virus
scanner). Reporting it as a bottleneck is the classic false positive that teaches
users to ignore a diagnostics tool.

**Decision.** Every utilisation rule requires (a) at least 6 samples, (b) at least
the full window of elapsed time, and (c) ≥ 80% of samples above threshold. Disk
capacity is the exception: it is a direct measurement, not a rate.

**Consequences.** Findings appear seconds later than a naive threshold would — by
design. A slow (5 s) sampling interval widens the window instead of silently
disabling the rule, so behaviour stays honest at every configurable interval. Tests
cover spike rejection, sustained detection, escalation, and slow-interval windows.

---

## ADR-007 — Health score with fixed, published penalties

**Context.** A dashboard needs one headline number, but an unexplained score is
exactly the kind of black box this project rejects.

**Decision.** `score = 100 − Σ(critical 25, warning 10, info 0)`, floored at 0, with
the formula printed in the UI. Status is derived from the worst finding, and a
history shorter than the minimum window reports `warming_up`, never `healthy`.

**Consequences.** Deterministic and explainable. The weights are a product
judgement, not a measurement; they are a single constant if users disagree. Two
findings can drop the score to 50, which is intended (two real problems).

---

## ADR-008 — No charting library; hand-rolled SVG

**Context.** One gauge, two sparklines, one meter, one bar strip.

**Decision.** ~90 lines of SVG components in `src/components/charts.tsx`. No
Recharts/Chart.js/D3.

**Consequences.** The entire frontend ships at 238 kB JS / 17.5 kB CSS (74 kB / 4.4 kB
gzipped), almost all of it React. Charts use fixed 0–100 scales so shapes compare
across panels, and they animate via CSS transitions rather than a render loop.

---

## ADR-009 — No CSS framework, no webfonts

**Context.** A distinctive dark UI with a specific visual identity, plus a privacy
requirement (no third-party requests) and a lightness requirement.

**Decision.** One hand-written stylesheet with CSS custom properties; system font
stacks only (`Segoe UI Variable`, `Cascadia Mono`, fallbacks).

**Consequences.** Zero network requests at runtime, no flash of unstyled text, a
few kilobytes of CSS, and full control over the aesthetic. Costs a little more CSS
authorship than utility classes would.

---

## ADR-010 — Polling from the UI, not pushed events

**Context.** Tauri can emit events on every tick; the UI can also invoke a command
on a timer.

**Decision.** The UI polls `get_dashboard_state` every 2 s, with one request in
flight at a time, while sampling stays at the user's 1–5 s interval. The window is
destroyed rather than hidden when closed, so there is no hidden polling path.

**Consequences.** The engine never needs to know a UI exists, no event queue can
back up, and a slow/failed render cannot slow sampling. Measured on the store
build, decoupling presentation from sampling reduced foreground tree CPU by about
10 % (1.88 % → 1.69–1.72 % of one core) with no change to samples or diagnosis.
If the payload grows (Phase 2 process lists), event coalescing becomes worth
reconsidering.

---

## ADR-011 — osquery not embedded (deferred)

**Context.** osquery offers a rich, queryable OS state model relevant to Phase 3
security checks.

**Decision.** Do not embed it. It is Apache-2.0 **or** GPL-2.0 (choose Apache), but
its normal deployment is a daemon/service (`osqueryd`) or a standalone binary with
Thrift IPC — not a library. It also requires a SYSTEM-level service install, which
conflicts with "no privileged services" for now.

**Consequences.** Phase 3 starts with direct OS APIs (Defender/firewall WMI, update
history, startup inventory). osquery may later be an *optional* external binary
queried read-only; it will never be a bundled always-on daemon.

---

## ADR-012 — Minimal Tauri capability surface and a strict CSP

**Context.** The frontend is the least trusted component: it renders strings derived
from OS data.

**Decision.** Capabilities grant `core:default` and nothing else — no fs, shell,
http, dialog or window management. Production CSP allows only `'self'` scripts and
styles, plus `ipc:` for the command bridge. Commands accept no paths and return
typed data.

**Consequences.** Even a compromised renderer cannot read files or spawn processes
beyond the two monitoring commands, which are read-only. Adding a plugin later
requires a visible capability change in review.

---

## ADR-013 — Read-only Phase 1, by construction

**Context.** Remediation is the dangerous part of this product category.

**Decision.** No write API, no elevation, no service, no autostart. Phase 1
persistence is append-only telemetry and a settings table; it exposes no mutation
surface. Every finding ends in advice a human executes.

**Consequences.** The riskiest code paths do not exist yet, so they cannot ship
half-designed. Phase 3 (remediation) is gated on explicit approval and its own
design (dry-run, consent, audit, rollback).

---

## ADR-014 — MIT licence, not dual MIT/Apache

**Context.** Rust projects often use `MIT OR Apache-2.0`. There is no patent-heavy
surface here and no corporate contributor agreement.

**Decision.** MIT, with the full text in `LICENSE`.

**Consequences.** Simplest possible compliance for users and downstream packagers.
All chosen dependencies are MIT/Apache-2.0 compatible. If LibreHardwareMonitor
(MPL-2.0) is integrated in Phase 4, its file-level obligations and third-party
notices must ship with the optional component — recorded in the roadmap.

---

## ADR-015 — Generated icons, committed artefacts

**Context.** Tauri requires PNG/ICO/ICNS icons; binary blobs with unknown provenance
are a supply-chain smell.

**Decision.** `scripts/generate-icons.mjs` draws the mark deterministically (pure
Node, no image dependency) into `app-icon.png`; `npm run icons` derives every
platform size with the official `tauri icon` tool.

**Consequences.** The icon can be regenerated and reviewed as code. The generated
files are committed because the Rust build embeds them.

---

## ADR-016 — Tauri debug builds load the dev server

**Context.** Discovered while verifying: a `cargo build` (debug) binary renders
`http://localhost:5183` rather than the bundled assets, because `tauri::generate_context!`
embeds `build.devUrl` for debug profiles.

**Decision.** Keep the standard behaviour (hot reload is worth it) and document it.
Verify the *release* binary for the real, bundled-asset experience.

**Consequences.** `./target/debug/system-doctor.exe` alone shows a connection error
unless `npm run dev` is running — that is expected, not a bug. `npm run tauri dev`
wires both together.

---

## ADR-017 — Tray-resident single process; closing the window destroys it

**Context.** Monitoring must continue with the dashboard closed, a tray must be
available, background memory must stay under 100 MB, and privileged work must be
isolated. A hidden window keeps the WebView2 process group (and its memory)
alive; a separate daemon adds IPC, a second lifecycle and a second crash surface.

**Decision.** One unelevated Tauri process. Closing the dashboard calls
`destroy()` on the window, not `hide()`, and the app refuses the resulting exit
request only when it has no exit code. Quit is a separate, explicit command. The
sampler lives in that process.

**Approved at review (D1).**

**Consequences.** Background footprint is the Rust host plus SQLite, not a
browser runtime; reopening rebuilds the view from Rust state. A crash of the app
stops monitoring (visible via the tray icon), and quitting stops it by design.
A true always-on service remains a different product.

**Verified in the Phase 1 spike:** close released all six WebView2 processes in
343–424 ms, background cost was 0.041 % of one core / 10.4 MB private, reopen took
621–651 ms, and Quit exited in 526 ms with code 0. Ten cycles, no orphans. The
store build repeated this over **20/20 cycles** (close 343–433 ms, reopen
446–654 ms, Quit 531 ms, exit 0, zero WebView2 survivors). The final committed
binary measured 0.103 % of one core / 11.24 MB private over 604 s; the earlier
store build measured 0.047 % / 11.86 MB over 603.8 s. Both pass.

**Rejected:** hide-to-tray (WebView2 stays resident and can be throttled), split
daemon (complexity with no capability gain), Windows service (privileged,
always-on, hostile to a monitoring tool).

---

## ADR-018 — SQLite (rusqlite, bundled) for 24-hour history

**Context.** ADR-003 deferred persistence. The specification now requires a
bounded 24-hour history that survives restart and supports after-the-fact
investigation.

**Decision.** `rusqlite` with the `bundled` feature (MIT; SQLite public domain),
WAL journal, one writer thread, batched commits every 15 s or 32 samples, raw
per-sample rows with an index on time, retention 24 h plus a hard 120 k row cap.
No rollup table until measurement demands one.

**Approved at review (D3), subject to measured storage, retention and write
overhead.** Storage-pressure behaviour is ADR-034.

**Consequences.** ~86 400 rows/day at 1 s. The original v1 JSON shape measured
**742 B/row and 52–64 MB/day**, a recorded miss; schema v2 later reduced this to
233.29 B/row / 19.22 MiB per 24 h without lowering fidelity (ADR-040). The 64 MiB
page cap bounds the file. A power cut loses at most 15 s of metrics (acceptable,
stated in the UI). The `bundled` feature needs a C compiler at build time, which
the Windows MSVC toolchain already provides. The writer never blocks the sampler:
a bounded 64-slot queue drops the oldest pending sample if the disk stalls, and a
storage-full database pauses writes instead of deleting history.

**Rejected:** SQLx (async runtime and pool for one local writer), redb (no SQL for
retention/aggregation, more code for the same result), an in-memory-only history
(cannot answer "what happened at 14:03").

---

## ADR-019 — Audit log is separate, append-only and hash-chained

**Context.** Interventions are the dangerous part of the product; their record is
the only way to explain or review what happened.

**Decision.** A separate `intervention` table, written with `synchronous=FULL`,
never updated or deleted by the app, with each row carrying `prev_hash` and
`hash`. Metrics retention never touches it. Export as JSONL; clearing is itself
an audited action.

**Consequences.** The log is tamper-evident, not tamper-proof: a local
administrator can rewrite the database, and the documentation says so. Audit
writes are synchronous, so they cost more than metric writes — they are rare.

**Rejected:** reusing the metrics table (different durability and retention),
Windows Event Log (needs elevation for a dedicated source), a plain text file
(no integrity, no query).

---

## ADR-020 — Policy gate: plans, not commands

**Context.** A UI that can say "delete this path" is an arbitrary-code-execution
surface with a nice theme.

**Decision.** The frontend can only request a plan for a compiled action id with
typed parameters. The core validates parameters against an allowlist, builds an
expiring plan with a hash, and the executor accepts only that plan. Consent is
per action and scope; remembering it creates an expiring grant.

**Consequences.** New actions require code, a descriptor, a plan builder and
tests — slower to add, far harder to abuse. The UI cannot express an operation
the core does not already know.

**Rejected:** shelling out to PowerShell/cmd from the UI, a generic "run command"
plugin, filesystem paths in IPC.

---

## ADR-021 — Privileged work is a per-action helper, never a service

**Context.** The product must not run as administrator, yet some future checks and
actions need elevation.

**Decision.** `doctor-elevate` is a separate executable that performs one
compiled action per invocation, validates parameters itself, writes its own audit
row and exits. No listener, no persistent state, no batch of unrelated work behind
one prompt. Phase 3's first action needs no elevation at all.

**Consequences.** Each privileged operation shows a real UAC prompt, which is
honest but slightly noisy. A compromised parent cannot escalate through the
helper because the helper does not accept arbitrary operations.

**Rejected:** running the app elevated (violates the model), a Windows service
(always-on privilege), a named-pipe admin daemon (persistent attack surface).

---

## ADR-022 — Notifications are a stateful policy, not a severity check

**Context.** "Critical" is not the same as "interrupt the user"; a persistent
problem would otherwise toast every second.

**Decision.** Notify only when severity is critical, confidence is high, the
finding carries evidence, limitations and an investigation path, the report is
current, 30 minutes have passed since that rule last notified, the finding is not
already active, and the global rate (5/hour) and snooze allow it. Dedupe per rule
and affected object. Warnings and info never notify.

**Consequences.** The policy is testable with an injected clock. Runtime
cooldowns/rate limits use the monotonic clock; the bounded state file persists
wall timestamps and active keys, so a restart cannot reset the five-per-hour
allowance or forget an active finding. A wall clock that jumps backwards is
treated as "no time has passed" and suppresses. Users get fewer, more meaningful
toasts, and the dashboard explains why something did not notify. A submitted
request is labelled "submitted to Windows", never "seen".

---

## ADR-023 — Windows never span a sleep/resume gap

**Context.** Timestamps alone would happily treat a sample before and after a
two-hour sleep as one 15-second window, producing a false sustained finding.

**Decision.** A gap is `> 3 × effective interval` (wall clock) or a monotonic
jump. The window builder splits at gaps; rate metrics reset their baseline.

**Consequences.** A laptop that sleeps loses continuity by design; the chart shows
a gap rather than interpolating. Tests cover the lid-close case explicitly.

---

## ADR-024 — Process attribution is corroboration, never a cause claim

**Context.** "chrome.exe used 60 % CPU" is evidence, not proof that Chrome caused
the slowdown; the process may be doing wanted work or be a symptom.

**Decision.** Process data is attached to findings with the wording "accounted
for" and a `limitations` line. It never sets severity on its own and never
triggers an automatic action.

**Consequences.** Some users will want a definitive culprit; we trade that for
not being wrong confidently. Deep diagnostics can strengthen the evidence but
still cannot establish causation without an intervention.

---

## ADR-025 — Security checks: unknown is not bad, and two sources for "disabled"

**Context.** WMI, Group Policy, third-party antivirus and domain management make
security state easy to misread. A false "your antivirus is off" is worse than no
check.

**Decision.** Prefer documented APIs (Security Center health, `INetFwPolicy2`
firewall state, WUA history, registry proxies with a stated caveat). A check that
cannot read its source returns `unverified`. Claiming a protection is disabled
requires a second independent observation or a sustained result.

**Consequences.** Some machines will show `unverified` where a naive tool shows
red. That is the intended trade. `root\SecurityCenter2` product state is treated
as best-effort inventory, not as truth.

---

## ADR-026 — LibreHardwareMonitor is an optional sidecar, not a dependency

**Context.** LHM is the practical route to motherboard temperatures and fans on
Windows, but it is .NET, MPL-2.0 and some sensors require administrator rights.

**Decision.** If adopted (Phase 4), it ships as an optional .NET sidecar that the
user starts explicitly for a bounded session, communicating over a local channel,
with MPL notices and source offer. It is never bundled silently, never launched
at startup, and never runs as a persistent admin service. Until then, sensors are
reported as unavailable.

**Consequences.** No thermal diagnosis out of the box; honest "unavailable"
instead of a fabricated zero. Adds a second runtime and a licence obligation that
must be reviewed before shipping.

**Rejected:** hosting the CLR in-process, an always-on LHM web server, bundling
the .NET runtime without an explicit opt-in.

---

## ADR-027 — `sysinfo` for basic counters; dedicated adapters for GPU and thermals

**Context.** `sysinfo` 0.39.6 is the maintained cross-platform source for CPU,
memory and disk capacity. Reading the local crate source confirms it has **no GPU
API**, and its Windows component support (the optional `component` feature) returns
at most a single generic "Computer" ACPI thermal zone — not per-core CPU or GPU
sensors. It cannot satisfy the hardware-health requirements on its own.

**Decision.** Keep `sysinfo` for the counters it does well, and isolate GPU
(PDH GPU Engine counters, DXGI memory, NVML where present) and thermals (LHM
sidecar, `/sys/class/hwmon`, SMC) behind platform adapters that fill the same
contract.

**Consequences.** No vendor lock-in and no admin requirement for GPU utilisation.
The generic ACPI zone can be probed cheaply and labelled as such, but it is not a
CPU package temperature. Sensor values remain `Option`, and absence is a
capability result, never zero.

---

## ADR-028 — `doctor-platform` owns OS access

**Context.** `doctor-core` originally contained `collector.rs` and therefore
depended on `sysinfo`, which weakened the "pure core" rule and would not scale to
registry, COM, PDH and ETW work.

**Decision.** Collection lives in `doctor-platform`, exposing `SysCollector` and
the same typed snapshots. Core defines a minimal `Collector` trait (`platform_info`
and `collect`), because core owns the sampling loop and must not depend on a
platform crate. The store uses a non-blocking sample observer instead of a trait.
There is still no generic multi-platform facade or plugin system.

**Consequences.** Core's only dependency is `serde`; platform code compiles per
target. The one trait exists to invert one real dependency edge, not to prepare
for hypothetical backends. The existing real-counter contract tests moved with
the collector and still pass.

---

## ADR-029 — Adaptive interval is a function of findings, not of load

**Context.** Sampling faster when the machine is busy is intuitive but circular:
the sampler's own decision changes the measurement, and it can oscillate.

**Decision.** The interval changes only on report state, with hysteresis
(≥ 2 evaluations and 60 s dwell); 1 s while a warning or worse persists, the
user's 1–5 s setting otherwise, 5 s on battery only if Phase 2 measurement
justifies it. Deep diagnostics use 500 ms for ≤ 60 s as an explicit session.

**Consequences.** Behaviour is explainable ("sampling at 1 s because memory has
been critical for 2 minutes") and testable with a fake clock. Slightly more work
during a problem, which is when the user wants detail.

---

## ADR-030 — Forward-only migrations; refuse a newer database

**Context.** A desktop app is updated while its data directory survives; schema
drift silently corrupting history is unacceptable.

**Decision.** Numbered, forward-only migrations inside a transaction, with
`schema_meta.version`. A binary that finds a newer version refuses to open and
tells the user to update, rather than downgrading data. A failed
`integrity_check` renames the file aside and starts fresh.

**Consequences.** Downgrades require a backup/export, which is honest. Users never
lose history to a half-applied migration; they may lose it to corruption, but the
old file is preserved and its location shown.

---

## ADR-031 — The dashboard is a stateless view

**Context.** The window can be destroyed at any time; a background process must
not depend on React state.

**Decision.** All authoritative state lives in Rust and SQLite. The UI polls one
snapshot command and renders it; destroying and recreating the window loses only
scroll position. No UI-owned timers drive sampling or notifications.

**Consequences.** Reopening is cheap in data terms and the background path has no
webview dependency. The cost is polling (accepted in ADR-010) and the need for a
store query that feeds the first paint.

---

## ADR-032 — First write action: an app-owned notification snooze (revised)

**Context.** The first remediation sets the safety precedent for everything that
follows. Review rejected disabling a startup entry as the first action: it
interferes with another application, and proving the pipeline should not require
that risk.

**Decision.** `settings.snooze_notifications` (v1): pause critical notifications
for a closed set of durations (15 min, 1 h, 4 h), with preview, one-shot consent,
read-back verification, audit, and immediate rollback. It writes only this
application's settings. It is deliberately not grantable.

**Consequences.** The full plan → preview → consent → execute → verify → audit →
rollback pipeline is proven with zero blast radius and no elevation. It is not a
system repair, and it is not presented as one. Startup management stays read-only
in Phase 3 and returns as a later action with publisher checks, machine-wide
handling, restore tests and interference confirmation.

**Implementation note (2026-10-28).** Notification snooze shipped as a direct,
reversible app-local preference (15 min / 1 h / 4 h, plus Resume), not through
the plan/consent pipeline. It changes only whether this application submits a
toast and writes only its bounded local notification state. The pipeline remains
the requirement for the first action that changes another application or system
state; it was not bypassed for one.

**Rejected as first action:** startup disable (interferes with another app; needs
its own safeguards), temp-file cleanup (deletion semantics, irreversibility),
service stop/disable (elevation), process termination (another application).

---

## ADR-033 — Consent and authorization are separate objects

**Context.** "Remember this action" can quietly become ambient authority. A UI
description is not proof of what the user approved, and a grant written for one
target must not authorize another.

**Decision.** Consent is a record bound to a specific `plan_hash`. Authorization
is derived at execution time from action id + version, typed target scope, risk
class, expiry, revocation state and live preconditions. Grants are
reversible-only, target-scoped, expiring and revocable; process interference is
never grantable. The UI cannot mint or widen a grant; only the consent flow can.

**Consequences.** A stale or mismatched plan fails even if a grant exists, and a
grant bug cannot authorize an unplanned target. The executor does more work per
action (re-validation), which is the point.

---

## ADR-034 — Retention: metrics evict oldest, audit fails closed

**Context.** The 24-hour history is bounded, but "bounded" must not mean
"silently discard the evidence that explains an intervention".

**Decision.** Metrics: 24 h plus a 120 000-row cap, deleting oldest first; on disk
full, pause writes, keep sampling in memory, and retry. Audit: its own cap (50 000
rows or 250 MB), warning at 80 %, and at 100 % **block new write actions** until
the user exports and explicitly clears. No automatic deletion of audit rows.

**Consequences.** Disk use is bounded for both stores, and the system prefers
refusing an action over losing its record. A user who fills the audit cap must
export or clear before acting again; read-only monitoring is unaffected.

---

## ADR-035 — Lifecycle measurement addresses the Tauri window by class

**Context.** The first harness called `.NET Process.CloseMainWindow()`. On this
build `MainWindowHandle` resolved to the single-instance plugin's hidden window
(`dev.systemdoctor.desktop-sic`), so `WM_CLOSE` never reached the dashboard and
the test silently measured nothing. Two further harness errors produced a fake
0.000 % CPU figure (`Math.Max(int, double)` truncation) and counted the reopened
window as a WebView leak.

**Decision.** Lifecycle tests enumerate top-level windows, match the visible
`Tauri Window` class, and post `WM_CLOSE` to that handle. CPU comes from
`Win32_Process.UserModeTime + KernelModeTime` with explicit `double` arithmetic.
Process I/O is reported as **total I/O (including IPC)**, not disk I/O, and the
closed-window configuration is sampled before reopening.

**Consequences.** Close/reopen results are trustworthy and the background write
figure is a true zero. Foreground `WriteTransferCount` (~8 KB/s) was confirmed to
be IPC, not disk: over a 120 s run the host counter rose ~0.94 MB while the
WebView2 profile directory shrank by 647 bytes. The store increment now reads
`WriteTransferCount` as real WAL/checkpoint I/O in the closed-window state (the
only writer is the store) and also records checked-point DB size. The old
foreground counter remains IPC, not disk.

---

## ADR-036 — The UI reads a writer snapshot, not a second SQLite connection

**Context.** Opening a second connection per poll would put SQLite work on the
command thread and create lock contention with the writer, even though WAL makes
reads concurrent. The dashboard only needs at most 180 chart points and a small
status object.

**Decision.** The writer thread owns the only connection. After each successful
batch it refreshes a cached chart projection and status under an `RwLock`; the
IPC command clones that snapshot. Pending samples are appended to a bounded
in-memory `recent` list so the chart does not lag a 15 s flush. There is no SQL in
the UI command and no second long-lived connection.

**Consequences.** UI reads are lock-only and cannot block on disk. The snapshot
can lag the live sample by up to one batch until `recent` catches it, which is
acceptable for a 2 s presentation; tests cover restart and concurrent reads.

---

## ADR-037 — Presentation cadence is decoupled from sampling

**Context.** At a 1 s interval every sample triggered a full React render of the
dashboard. The original spike measured 1.92–2.37 % of one core (one 3.05 % miss),
leaving little headroom for panels.

**Decision.** Sampling and diagnosis stay at the user's 1–5 s cadence. The
visible dashboard polls at **2 s** (never faster than sampling), and hidden
windows poll no faster than 2 s. The performance budget is unchanged.

**Consequences.** Measured foreground CPU fell from 1.881–1.882 % to
1.688–1.716 % in three paired runs, with the same 1 s sample count. Values may be
up to 2 s stale on screen, which is acceptable for a diagnostic dashboard and is
visible in the session cadence. Process panels must be measured against the 2 s
baseline, not the old 1 s one.

---

## ADR-038 — Full-detail rows stay raw; the 25 MB/day target is recorded as missed

> **Superseded by ADR-040** for the storage representation and size result. Kept
> as the record of the original miss and why no budget was rewritten.

**Context.** The approved D3 decision asked for raw 24 h samples first, subject to
measured storage. The implemented full `MetricSample` detail is 606 B of JSON per
row, 742 B/row with index/pages. The benchmark projects 52.6 MB/day; 624 real rows
project to 64.1 MB/day. The architecture target is 25 MB/day.

**Decision.** Do not silently drop detail, shorten retention, or raise the target
to make the number pass. Keep schema 1 raw, enforce the 64 MiB `max_page_count`
and 120 000-row caps, and publish the miss. At 1 s, 24 h fits just under the page
cap; at 500 ms it does not, and the UI must show the shorter effective window.

**Consequences.** There is a known 2.1–2.6× size miss and a functional 24 h
promise only at the default 1 s cadence. The next measured options are compacting
per-core detail, rollups, or an explicitly approved larger cap. No budget was
rewritten to hide the result.

**Rejected now:** compression or a compact schema without a measurement and
review, because it changes the approved persistence contract.

---

## ADR-039 — The store exposes a hard pause, not a silent cleanup

**Context.** A full disk or page cap must not cause history to be deleted outside
the 24 h/120 k policy just to keep writing.

**Decision.** SQLite `max_page_count` is set from 64 MiB on every open. On a write
error the writer keeps the failed batch, marks `Paused`, keeps the live UI/rule
ring running, and retries every 60 s. The queue is bounded at 64 and drops the
oldest pending sample with a counter; it never blocks the sampler. Retention only
deletes rows older than 24 h or beyond the 120 k row cap.

**Consequences.** History can stop growing while monitoring continues, and the UI
shows the reason and drop count. No valid history is deleted to recover space;
a user must free space or wait for retention. Tests cover the pause, caps, queue
saturation and shutdown flush.

---

## ADR-040 — Schema v2: typed rows and compact blobs; gap-split evidence

**Context.** ADR-038 left a measured 2.1–2.6× storage miss. Profiling a copy of
the real 624-row database showed **742 B/row**: 606 B of `detail_json` dominated
by repeated field names, a repeated CPU brand, repeated volume labels and
JSON float text. Table pages were 689 B/row and the time index 26.3 B/row. The
approved D3 requirement is 24 h of raw 1 s telemetry at ≤ 25 MiB/day, without
silently lowering fidelity. Separately, rules could join samples across a
sleep/resume or sampler stall because the window builder only looked at count
and elapsed time.

**Decision.**

- Store typed columns for CPU/memory values and exact byte counters. Per-core
  percentages use a fixed-point `u16` blob at 0.01 % resolution; six cores cost
  12 B and twelve cost 24 B.
- Store one compact disk blob with a version byte, volume count, and varint
  total/free/used bytes. Volume identity, label, filesystem and kind live in a
  `volume` dimension table keyed by immutable metadata revisions, so a later
  label change creates a new revision instead of rewriting the meaning of old
  samples. CPU brand is written once in `setting`.
- Migrate v1 row-by-row through the core `MetricSample` type, then drop the old
  table, build the new index and `VACUUM` once. A malformed row aborts the
  transaction and leaves the v1 file intact. New databases are created directly
  at v2, avoiding a zero-row copy and vacuum on first launch.
- Keep 24 h retention, the 120 k-row cap, 64 MiB page cap, one writer, WAL,
  bounded queue and corruption preservation unchanged.
- Add `interval_ms` and `gap_before_ms` to every sample. `contiguous_tail`
  starts a new evidence run at an explicit gap, a backwards/duplicate timestamp,
  or a delta over 3× the requested interval. Reports publish `evidence_span_ms`
  and stay `warming_up` until they have at least six samples and 15 s of
  contiguous evidence. No sustained rule can join the two sides of a gap.
- Add `limitations` to every finding. Direct disk capacity findings still fire
  after a gap and say they are point-in-time measurements.

**Rejected:** compression or a complex pipeline before profiling; rollups that
would replace full-resolution 24 h history; lowering the sampling rate; raising
the budget; restoring the rule window across restart without a gap model. Also
not claimed: a physical SSD write measurement. The available counters are
logical process I/O and database file sizes, not drive-level writes.

**Consequences.** Three independent 24 h fills produced byte-identical
**20,156,416 B / 86,400 rows (233.29 B/row)** files: 141 B/row of encoded
payload, 216.18 B/row of table pages and 16.83 B/row of time index. The
pre-checkpoint 24 h state was 19,636,224 B main + 4,152,992 B WAL = 23,789,216 B
(22.69 MiB), passing the 25 MiB target with 2.31 MiB headroom. After checkpoint
the main file is 20,156,416 B and WAL 0, with 5.78 MiB headroom. The final main
file already contains the 520,192 B the checkpoint moved, so 20,156,416 +
4,152,992 = 24,309,408 B is an invalid double-count, not a third state. `-shm` is
a transient 32,768 B index and is excluded. A real two-volume database measured
165.5 B/row (~14.3 MB/day).
The cost is per-core storage at 0.01 % resolution rather than raw `f32` bits, and
volume metadata is interpreted per revision. The v1→v2 migration took 0.389 s on
a copy of the real 624-row database and restored every row.

Gap behavior is deterministic and covered by fixtures for a five-minute gap,
explicit gap metadata with adjacent timestamps, a backwards clock, an interval
change, a short post-gap run and a direct disk finding across a gap. The
foreground median rose from 1.703 % to 1.869 %, and tree private memory ranges
rose 4.5–20.5 MB; all six runs remain under the 3 % CPU budget, but the increase
is recorded as a regression. Physical sleep/resume remained open at that point;
the collector source label was closed by ADR-041.

---

## ADR-041 — Read-only Windows process investigation, native Win32, 5 s and memory-only

**Context.** The product must explain unexplained idle RAM use without becoming a
heavier monitor. `sysinfo` is adequate for system totals but does not expose the
Windows distinction between resident working set and private commit, nor a
creation-time identity strong enough to distinguish PID reuse. Process
enumeration is also much more expensive than a 1 s system tick. The increment is
read-only: no termination, limiting, startup changes or remediation.

**Decision.**

- Add `ProcessCollector` to `doctor-core` and implement it with a Windows adapter
  using `CreateToolhelp32Snapshot`, `OpenProcess`, `GetProcessTimes` and
  `GetProcessMemoryInfo`. Do not use WMI on the sampling path.
- Key a process by `(pid, creation_time)`; use `working_set_bytes` for resident
  physical memory and `private_committed_bytes` (`PrivateUsage`) for commit
  charge. Never call the latter “private RAM”.
- Sample independently every 5 s, not on the 1 s system cadence. A first pass is
  a CPU baseline; a counter reset or non-positive interval yields `null`.
  Normalize one-core CPU from `(kernel + user)` deltas over wall time, then divide
  by logical processors for the all-core share. Derive the sustained-CPU
  all-core threshold from the logical-core count; a fixed 10 % would suppress a
  single busy core on a 12-thread machine.
- Open with `PROCESS_QUERY_INFORMATION | PROCESS_VM_READ`, fall back to
  `PROCESS_QUERY_LIMITED_INFORMATION`, and represent failure as
  `access_denied` with null counters. Never report inaccessible memory as zero.
- Bound one collection to 512 rows, the CPU baseline map to those rows, the
  shortlist to the union of three top-N rankings, and each history to 12 points
  (about one minute). Keep it in memory only; process data does not touch SQLite.
- Use `GlobalMemoryStatusEx` for total/available physical memory and
  `GetPerformanceInfo` for commit, system cache and kernel paged/nonpaged. State
  that process working-set sums, private commit, cache and kernel pages overlap
  and are not additive. Do not create an “unaccounted” category. Standby and
  compression are unavailable from this API pair and are labelled unavailable.
- Keep process rules separate from OS-wide rules. `process.private_growth` and
  `process.sustained_cpu` are `Info` findings with evidence, confidence and
  limitations; a growing process is a candidate, not a leak, and CPU use is not
  a fault.
- Do not retrieve paths, hashes or signatures on every pass. No persistence, no
  queue, no UI-thread collection.

**Rejected:** treating a growing process as a leak; fixed all-core thresholds;
using `sysinfo` for memory semantics it does not expose; persisting process
history without a separate approved budget; adding WMI, hashing or signature
checks to the periodic path; process termination or limiting in this increment.

**Consequences.** On the measured desktop 354–359 processes were enumerated per
pass, 185–201 had readable counters and 157–158 were protected/inaccessible.
The original release probe measured a **10.7 ms median** pass, but **62.8 ms p95**
from one cold transient in a 20-sample run. A 120-pass release probe with process
churn later measured **11.68 ms p50 / 18.06 ms p95 / 20.78 ms p99 / 27.41 ms
max**, meeting the 50 ms target; the original result is kept in §ADR-041 history.
Background cost rose from 0.036 % to **0.294 % of one core** and then measured
**0.289 % / 11.58 MB p95** on the final build, with zero WebView2 and no process
persistence. Foreground CPU is 2.0–2.1 % and tree memory is **200.8 MB default /
279.7 MB open** after conditional mounting (ADR-042), versus 235–270 MB when the
panel was always mounted. No process-level 24 h history exists, by design and by
budget.

## ADR-042 — Foreground efficiency: conditional process view, first-sample retry, no process enumeration in the system collector

**Context.** The process-investigation build mounted the Memory Investigator even
when it was below the fold. Tree-private memory rose to 235–270 MB and the
off-screen panel accounted for roughly 20–50 MB of WebView2 allocation. The first
dashboard poll also returned before the engine's first 1 s sample, then waited a
full 2 s presentation tick, so the loading state was visible for ~3 s. Separately,
`SysCollector::new()` used `System::new_all()`, which enumerated every process on
the startup path even though the independent process collector already owns that
work.

**Decision.**

- Mount the process table, detail pane and sparklines **only when the user opens
  the Memory Investigator**. Keep a compact live summary (process count,
candidate state, cadence) always visible. Do not virtualize eight rows.
- Keep the 2 s presentation cadence once data is flowing, but retry every 150 ms
  while `latest` is null, for at most 20 attempts before falling back to the
  normal cadence. Telemetry sampling remains at 1 s and is not changed.
- Let the system collector start from an empty `System`, refresh the CPU list,
  take a usage baseline and refresh memory. Process enumeration stays in
  `doctor-platform`'s process collector only.
- Keep the opt-in startup trace (`SYSTEM_DOCTOR_STARTUP_TRACE`) and the
  release-mode latency probe as measurement tooling, not product features.

**Rejected:** virtualizing the eight-row table; hiding process findings entirely;
changing the 2 s presentation cadence permanently to 150 ms; lowering the
sampling interval; raising the memory budget; adding a frontend test framework
just for the retry; moving safety or store initialization off the startup path.

**Consequences.** Default foreground tree-private p95 fell to **200.77 MB**
(prompt shell 196.6 MB in the state probe); opening the investigation view costs
**279.67 MB** and remains an explicit on-demand trade-off. Five and thirty
open/close cycles each added about **7 MB once**, not continuously. Dashboard
data-ready improved from 3.08–3.20 s to **1.55–1.76 s**; the recorded
tray-ready target remains 0.34–0.49 s. Startup window time was 416–632 ms across
six launches. The system collector no longer incurs a second process walk at
startup. The 150 ms retry is bounded to the empty state and stops as soon as the
first sample arrives (at most 20 attempts); no unbounded polling was introduced.

## ADR-043 — Acceptance gate: explicit production build, five-column SQLite accounting, Windows CI and native tray verification

**Context.** The acceptance gate exposed four ways a measured result could be
mistaken for a passing one. Tauri CLI 2.12 does not add this app's
`custom-protocol` feature automatically, so a plain `cargo build --release` can
produce a binary that points at the dev server. The older measurement script
named `total = main + WAL + SHM` as “combined”, which made 528,384 + 391,432
appear to disagree with 952,584. CI was absent. Tray Quit and Open had only been
exercised through equivalent application functions, not the native menu.

**Decision.**

- Make `npm run build:release` the canonical command and add a release-only
  `compile_error!` when `custom-protocol` is absent. CI builds the frontend and
  asserts `dist/index.html` exists. Do not rely on the CLI adding an app-defined
  feature.
- Record `mainBytes`, `walBytes`, `shmBytes`, `mainWalBytes` and `allFilesBytes`
  from one directory snapshot, and label the 25 MiB budget explicitly as
  main + WAL. SHM is transient and outside telemetry storage. Do not change the
  target.
- Add a lean `windows-latest` workflow for fmt, clippy, tests, typecheck and the
  production frontend build. It is not a release pipeline and does not sign or
  deploy.
- Treat the native tray menu as the acceptance path for Open and Quit. Clicking
  the real menu is not equivalent to calling the same handler from a test.
- Leave physical sleep/resume, logoff and Task Manager comparison as explicitly
  documented manual procedures until executed; do not simulate them.

**Rejected:** relying on the Tauri CLI feature default; counting SHM as durable
history or raising the 25 MiB budget; calling logical process I/O physical SSD
writes; treating a 10 s teardown outlier or a 322 ms first-execution probe as a
pass; adding a large CI framework, deployment or signing; treating a tray
handler call as a native interaction; automating sleep/logoff during the active
dev session.

**Consequences.** The production binary is 4,680,192 B with SHA-256
`6cd8dcc68824819e9b5eb4a778f0f66fa65f03fc68266aea25d473a8f33755a1`; plain
release cargo fails with an actionable message. Main + WAL remains **22.69 MiB
pre-checkpoint / 19.22 MiB post-checkpoint** per 24 h, with 2.31 / 5.78 MiB
headroom. Native tray interaction passed 5/5. The final endurance, lifecycle,
latency and foreground results are recorded in `docs/PROGRESS.md` §3.7. The
build command reproducibly selects the production configuration; it does not
promise a bit-for-bit identical PE hash (a comment-only rebuild changed it).
Hosted CI, physical sleep/logoff and Task Manager capture remain open.

---

## ADR-044 — Notification policy runs in Rust, off the sampler, and reports submission honestly

**Context.** A notification is an interruption, not a diagnosis. Delivering it on
the sampling thread could delay collection; recording a successful OS API call
as “the user saw it” would overstate what Windows acknowledges; and keeping
policy state only in memory would let a restart reset the five-per-hour limit.

**Decision.**

- Keep the deterministic policy in `doctor-core` with an injected clock and no
  Tauri/OS dependency. It gates critical severity, high confidence, evidence,
  limitations, a recommendation, a current report and source labels; it resolves
  active findings, applies a 30-minute per-rule cooldown and a five-per-hour
  global limit, and writes a bounded decision record.
- Feed it from a report observer on the sampler thread that only calls a bounded
  `try_send` (capacity 1). A dedicated `doctor-notifications` thread evaluates
  and submits; neither sampler can block on Windows or on a full queue. The
  process sampler is not involved at all.
- Persist settings, deliveries, active keys and the last 32 decisions in a small
  `notifications.json` beside the database. Runtime ages use monotonic time;
  persisted timestamps are wall-clock, and a backwards clock suppresses rather
  than bypasses. The file is not SQLite and does not consume the telemetry
  budget; it is local and bounded.
- Use `tauri-plugin-notification` with the app's Tauri 2 runtime. Permission
  state is read once at service start; unavailable/denied states produce an
  explicit decision and no submission. The requested sound is `silent`; the
  Windows toast XML is verified to contain `<audio silent="true"/>`.
- Record `submitted_to_windows` only after the builder accepts the request, with
  the detail “submitted; Windows display not confirmed”. A delivery error records
  `DeliveryFailed` and marks the finding active so it cannot retry in a storm.
- Expose the permission, snooze, decisions and bounded evaluation counters in the
  dashboard. Snooze changes only this app's preference and monitoring continues.

**Rejected:** evaluating or delivering on the sampler thread; a second
persistent process/service; polling notification state every second; using
SQLite for a handful of preferences; claiming a toast was displayed; allowing a
restart to clear rate history; adding a separate notification panel that could
keep WebView2 alive when the dashboard is closed.

**Consequences.** The policy is deterministic and testable without Windows; the
OS boundary is separate and its failure is visible. A dev/uninstalled build
submits through the PowerShell AppUserModelID, so Windows may attribute the toast
to PowerShell until the app is installed; the acceptance harness records Action
Center history as “submitted and retained”, not visual confirmation. Windows
Focus Assist can suppress banners even when a toast is accepted and retained.

---

## ADR-045 — Storage inspection is a bounded, read-only, handle-based walk with no persistence

**Context.** Phase 2A must explain years of accumulated disk use without deleting,
moving or modifying personal files. Naive recursive traversal would follow
junctions, double-count hard links, hydrate OneDrive placeholders, block the UI
thread, or store a huge inventory in the 25 MiB telemetry database. A path-based
`is_link` check followed by a separate open is also racy.

**Decision.**

- Keep scan contracts, category buckets and artifact classification in
  `doctor-core`; keep every Win32 call in `doctor-platform`; the Tauri shell owns
  one worker and bounded IPC, and React mounts the panel only on demand.
- Open directories with `FILE_FLAG_OPEN_REPARSE_POINT |
  FILE_FLAG_OPEN_NO_RECALL` and enumerate through the handle. Do not recurse into
  any entry with a reparse attribute; separately reject repeated directory file
  IDs. Skip recall/offline entries without reading file data.
- Deduplicate hard links by file ID within the scan, accumulate logical length
  and directory-entry allocation separately, and report duplicate-link counts.
  Refuse network/UNC and reparse-point roots; run unelevated.
- Bound work and output: 4 M entries, 15 min (checked during the walk), depth
  256, 200 k entries/dir, 2 M link IDs; retain 512 folders, 200 files, 100
  candidates, 20 issues; publish
  progress at most every 250 ms and poll at 600 ms only while running.
- Persist nothing. The result is an in-memory snapshot owned by one handle;
  closing the dashboard cancels it and Quit joins it. No cleanup or deletion
  action exists, and classification never produces a single "safe to delete"
  total.

**Measured.** On the release build, `C:\Windows` took 27.16 s for 220,731 files /
203,366 folders, deduplicated 64,263 hard links, reported 51 unreadable folders
as partial, and used 97.9% of one core with 276.8 MB tree-private p95 while the
dashboard was open. Cancelling at 3 s left 1.91% one core; a closed-dashboard
control was 0.49% / 11.12 MB. Volume total matched Windows exactly; the 21.7%
gap against a PowerShell sum is the expected hard-link double count. A whole
`C:\` scan still hit the 4 M-entry cap after 466.6 s and 87% of reported used
space, so it is a partial result; completing normal large volumes needs a faster
inventory path, not a larger unbounded walk.

**Rejected:** following links with a post-hoc cycle guard; reading contents to
identify duplicates; treating modification age as proof of disuse; storing an
inventory in SQLite; running scans on the sampler or UI thread; a background scan
schedule; any cleanup action in this milestone.

**Consequences.** The tool can explain large trees and likely regenerable
artifacts without claiming exact reclaimable space. Unelevated scans cannot see
protected folders, and allocated size is not a sparse/compressed physical
measurement; both are shown as limitations rather than guessed around.

---

## ADR-046 — Scale the existing handle walk; do not add MFT parsing or unbounded parallelism

**Context.** The Phase 2A whole-volume `C:\` scan stopped at 4 M entries after
466.6 s and used 317.3 MB private max. The per-directory 200,000-entry cap also
turned ordinary large folders into partial results. The hot path called the wall
clock and allocated a path string for every entry, and retained lists were
re-sorted on insertion. MFT/USN enumeration could be faster, but it is not
available unelevated on every volume, its record format is undocumented, and it
would bypass the handle-based reparse/cloud protections that make the walk safe.

**Decision.** Keep the same Win32 handle walk and make it scale:

- Remove the per-directory entry cap; keep a global entry cap and a depth cap.
- Raise the global cap to 8 M entries and link-ID tracking to 4 M, and keep the
  15-minute duration guard checked during the walk.
- Stop calling `SystemTime::now()` per entry and stop materialising a path until
  an entry can enter a bounded list. Reuse 64 KiB enumeration buffers.
- Use a compact open-addressed `IdSet` for file IDs and `BinaryHeap` top-N lists
  so memory and insertion cost stay bounded.
- Keep the result an in-memory point-in-time snapshot; report termination,
  truncation, unreadable/vanished folders and link-limit state independently.

**Measured.** The 2B release example scans the full `C:\` volume in the Phase 2B
acceptance run recorded in `docs/PROGRESS.md`; the before/after figures are kept
there rather than folded into one number. The 2A baseline remains 466.6 s and a
4 M-entry cap.

**Rejected:** MFT/USN as the primary path (elevation, undocumented format and
lost reparse safety); a fixed worker pool walking directories in parallel
(contention, nondeterministic aggregation and more peak memory for no proven
benefit); silently raising caps to make a run look complete; keeping a complete
filesystem inventory in SQLite.

---

## ADR-047 — Cleanup plans are a versioned, validated review document with no execution path

**Context.** Phase 2B must let a user review and export candidates without
implying that a candidate is safe to delete. A free-form export could be edited
into a destructive instruction, a total could double-count nested candidates or
hard links, and a stale plan could be mistaken for current evidence.

**Decision.** Build the plan in `doctor-core` from the latest terminal scan.
Only selected candidate paths are included; nested selections are counted once
at the shallowest path; exclusions may not overlap selections. Each candidate
carries the scanner's observed sizes, evidence, risk, confidence, impact,
regeneration effort, limitations and a low/high reclaim range. `low` is zero
when coverage, hard-link accounting or allocation is uncertain; there is no
single "safe to delete" total. The schema is versioned, `deny_unknown_fields`,
path-validated and size-bounded, and contains no executable instruction. Export
writes a pretty JSON file under the app-local `plans/` directory through a
same-directory temporary file, flush, `sync_all` and rename; it never uploads.
Revalidation is bounded to 50 candidates / 45 s per request and re-observes
metadata or a bounded subtree instead of trusting the prior size. The UI has no
Delete, Execute, Clean Now or automatic-remediation control.

**Rejected:** a CSV or shell script export (invites execution); storing the plan
in the telemetry database (an inventory is not telemetry); trusting imported
JSON; treating “likely regenerable” as authorization; persisting plans
automatically; calculating one total as “safe to delete”.

**Consequences.** A plan is reproducible from the same scan and request, can be
validated without trusting its contents, and stays visibly uncertain where the
filesystem is uncertain. It is still not a deletion contract: Phase 2C must
revalidate identity, path and policy again before any future action.

---

## ADR-048 — Phase 2C uses a verified same-volume quarantine, never the Recycle Bin or delete API

**Context.** The first cleanup action must be reversible on Windows without
administration. The Recycle Bin is familiar, but its behavior depends on the
volume, filesystem, size, shell configuration and item type; `IFileOperation` is
COM and shell-dependent, and a "successful" call does not establish that the
item is individually recoverable. The alternative is permanent deletion, which
this project does not permit. Cleanup also has to survive a crash between
validation and the move and remain explainable afterwards.

**Decision.** Phase 2C moves only two corroborated directory kinds
(`rust_target` and `node_modules`) into an app-owned quarantine on the same
volume. The candidate is opened with `DELETE` access, no delete sharing and
reparse-point/no-recall flags; its volume serial and file ID are checked, and
the **handle** is renamed with `SetFileInformationByHandle(FileRenameInfo)`
into `quarantine/<operation-id>/<index>-<name>`. The quarantine entry is
identity-verified after the move. There is no permanent-delete fallback, no
forced delete of locked files, no overwrite and no elevation. Restore is the
reverse verified handle rename and refuses an existing original path. The
journal is written atomically before the move and after every outcome; a
damaged journal blocks cleanup, and startup resolves an interrupted move only
after verifying the quarantine identity. The executor is one operation at a
time, cancels before the next target, and never starts from a scan completion,
startup event, notification or exported plan.

**Rejected:** Recycle Bin/`IFileOperation` as the v1 mechanism (recovery
semantics vary and cannot be verified per item with the same strength);
permanent deletion with a confirmation dialog; a quarantine that lives on
another volume (copying would consume space twice and lose identity); automatic
purging or a quarantine-emptying button (that is permanent deletion under
another name); a generic path-based recursive remover; retrying a failed move
automatically.

**Consequences.** A moved directory is recoverable while its quarantine entry
exists, and every refusal is a visible block reason rather than a silent skip.
Moving does not reclaim space until the quarantine is emptied, and Phase 2C has
no purge action, so this milestone proves safe capture and recovery rather than
actual storage reclamation. A future purge requires a new, separately reviewed
action and must not reuse this preview as authorization. The journal and
quarantine are bounded by the operation limit rather than by disk size; a
quarantine that grows without a future purge is an explicit limitation, not a
hidden cleanup success.

## ADR-049 — Quarantine inventory is metadata-only and classifies conservatively

**Context.** Phase 2C could move and restore, but the only way to see what was in
the quarantine was to read the operation list. Users need to know which entries
are still recoverable, which were already restored, and which are ambiguous after
a crash. Reading or hashing quarantined contents would turn an accountability view
into a second, potentially expensive scan of untrusted data.

**Decision.** Inventory reads the journal and observes each referenced entry with
metadata only: existence, accessibility, directory type, reparse state, file
identity, and the original path's existence and identity. It never recurses into
the entry and never reads file contents. `classify_quarantine_target` maps that
observation to `captured`, `restored`, `missing`, `inconsistent` or `uncertain`,
and sets `can_restore` only when a restore would not overwrite anything. Unknown
entries on disk are counted, not adopted. `restored` requires an identity match at
the original path; a recreated path stays `uncertain`.

**Rejected:** hashing or listing quarantined contents (cost, privacy and a second
unbounded walk); treating the journal's last outcome as the truth (it can be
stale after a crash); adopting unknown disk entries into the journal; offering a
"repair" action for ambiguous entries.

**Consequences.** The inventory is cheap, bounded by the journal and safe to
refresh while the dashboard is open. Ambiguity is surfaced as ambiguity rather
than resolved automatically, and some entries require manual inspection. A
quarantine entry older than the retained journal is only counted, not explained.

## ADR-050 — The purge contract is designed in core but deliberately not exposed

**Context.** Quarantine does not reclaim space, so a purge is the obvious next
action. It is also the first irreversible operation in the product, and the
project's own rule is that a new action needs a separate review, separate consent
and no reuse of an earlier authorization. Writing the policy under time pressure
next to a UI button is how irreversible actions become convenient.

**Decision.** `doctor-core::purge` defines a schema-v1 contract: only freshly
re-verified `captured` entries are eligible; ambiguous entries become blocked
items; the preview is fresh, one-shot, bounded to 32 items and consent-bound; the
audit record is bounded (50 attempts, 2 MiB) and rejects unknown fields; an
in-flight attempt is never promoted to success by a crash; cancellation reports
partial truthfully; size estimates saturate. The module has no platform adapter,
no Tauri command and no UI binding in this milestone.

**Rejected:** shipping a purge button because the contract exists; reusing the
cleanup preview or the operation confirmation as purge consent; deleting the
quarantine directory wholesale; a "dry run" that is actually a delete; exposing
the contract through the existing cleanup command.

**Consequences.** The risky half of the feature is specified and tested without
being reachable. Phase 2D still cannot reclaim space, and that limitation remains
visible in the UI and the progress record. Wiring purge requires a new review,
new consent language and its own acceptance evidence.

## ADR-051 — The foreground cleanup peak is a WebView2 GPU high-water mark, not an app leak

**Context.** Phase 2C measured 482–568 MB open-dashboard private peaks and recorded
them as unexplained. Without attribution, the next increment could either ignore a
real leak or "fix" a metric by changing rendering flags.

**Decision.** Profile by stage and by process across three release runs plus a
six-cycle probe. Report the host process, each WebView2 child, the JS heap and the
DOM node count separately. Attribute growth only where the evidence points.

**Rejected:** lowering the number with WebView2 flags or disabled GPU; calling the
peak a leak without per-process data; averaging runs; omitting the DevTools-port
limitation.

**Consequences.** The host stays at or below 12 MB private, the JS heap at or below
4.3 MB, and growth is confined to the GPU process, which plateaus after the second
cycle and is released when the dashboard closes. The peak is documented as an
environmental outlier on this software-rendered machine. Because the interactions
need the DevTools port, a CDP contribution cannot be excluded, and that is stated
with the numbers rather than hidden.

## ADR-052 — Permanent purge is denied in every layer, not just the UI

**Context.** Phase 2D defined a purge contract and Phase 2E prototyped an executor
and a panel. The executor deletes descendants through paths rather than a verified
non-following handle-relative chain, so a reparse or ancestor substitution between
verification and deletion can redirect it; nested content identity is unproven and
traversal can collect unbounded names. Irreversible deletion is the one action the
project cannot partially verify.

**Decision.** Deny purge independently in `doctor-core` policy, the
`doctor-platform` executor, the Tauri command surface and the frontend. Retain the
model, audit and reconciliation code for future review, retain every audit attempt,
and compile the destructive test source only under `#[cfg(any())]`. Tests must show
that malformed, expired, replayed and manually constructed authorization is refused,
and that unreadable audit history blocks inventory and restore.

**Rejected:** enabling behind a developer flag; treating the disabled button as the
gate; deleting the prototype and losing the design record; relaxing the
protected-path policy so fixtures can live under `Documents`.

**Consequences.** The quarantine still cannot reclaim space and must be emptied by
the user. The prototype stays in the tree as a liability that needs a separate
review, not as a feature awaiting a flag.

## ADR-053 — Acceptance fixtures use one authorized root and verified process ownership

**Context.** Earlier harnesses created fixtures under `C:\temp` and `%TEMP%`, shared
one status path, and identified WebView2 processes by a command-line marker, which
can match instances the harness did not start. The repository itself sits under
`Documents`, which production cleanup policy protects, so a fixture there can never
legitimately pass the policy.

**Decision.** Accept exactly one authorized root, `C:\SystemDoctorTestFixtures`, and
inside it create one exclusive `run-<guid>` directory per run with a marker file.
Refuse any other root, a preexisting fixture, a reparse point in the path chain and
an application-data directory outside the run. Scope `LOCALAPPDATA` and
`WEBVIEW2_USER_DATA_FOLDER` into the run. Track each launched process by PID and
creation time, derive WebView2 ownership from the launched process ancestor chain,
and refuse to terminate anything untracked. Prove the refusals with a self-test
before enabling a harness.

**Rejected:** adding `C:\temp` or the repository to the allowlist; recursive cleanup
of run directories; marker-based termination; running the original crash harness
unchanged.

**Consequences.** Acceptance runs require the authorized root to exist and leave
their fixture directories behind for manual removal. Harness reports now live with
their fixtures instead of in the repository. The irreversible and fault-injection
harnesses stay disabled until separately reviewed.

---

## ADR-054 — Reuse the process monitor's latest snapshot for startup investigation

**Context.** Phase 3A needs process CPU, private commit, working set, paths and
running-state associations. A second collector would double the cost, could
disagree with the Memory Investigator, and would create a continuous background
job the phase does not authorise.

**Decision.** Expose `investigation_snapshot()` on the existing
`ProcessMonitorHandle`: one read lock returns the latest collector pass and the
dashboard shortlist/history. The startup worker clones that snapshot once, adds
path/session only when the creation time still matches, and computes no CPU delta.

**Rejected:** a second five-second sampler; deriving CPU from two ad-hoc
`GetProcessTimes` calls; exposing process rows without creation-time identity.

**Consequences.** The two views cannot disagree about a sample. Inventory cost is
one bounded clone plus per-row queries, measured at 49 ms on the acceptance host.
The snapshot can be up to one interval old; the report shows its age and marks
samples older than 15 s stale.

---

## ADR-055 — TaskCache is partial evidence, never a task enumeration

**Context.** Synchronous Task Scheduler RPC can block indefinitely, hidden tasks
are common without elevation, and this phase forbids killing a helper. Presenting
cached task names as current tasks would overstate what was verified.

**Decision.** Read the bounded `TaskCache\Tree` registry tree, label the source
`partial` or `unavailable`, and state that triggers, actions, enablement and
current existence are unverified. Do not query Task Scheduler in v1.

**Rejected:** synchronous `ITaskService::Connect` in the request worker; a
throwaway helper process that would have to be terminated on timeout; treating an
empty cache as "no tasks".

**Consequences.** Task evidence is useful but incomplete, and the report is
`partial` on Windows whenever this source is present. Bounded enumeration belongs
to Phase 3B with its own timeout and safety review.

---

## ADR-056 — Defer publisher verification rather than infer it

**Context.** Signature verification needs a trust decision (which roots, revocation
and catalog handling), can block on network revocation checks, and a filename is
not identity. Phase 3A can ship useful inventory without it.

**Decision.** Mark publisher/signature as unverified in v1 and add no heuristic.
Whether to verify signatures and how to report untrusted-but-valid publishers is a
Phase 3B decision.

**Rejected:** "signed by Microsoft" inferred from a path; a filename allowlist;
calling WinVerifyTrust without a revocation/timeout policy.

**Consequences.** Users see commands and paths but not a trust badge. Nothing
claims an entry is trustworthy.

---

## ADR-057 — Acceptance shutdown is graceful-only

**Context.** Phase 3A forbids process termination. The inherited harness
`Stop-OwnedProcess` called `Stop-Process -Force`, which could kill the app and
its WebView2 children after a failed lifecycle check, hiding the failure and
violating the boundary.

**Decision.** `Stop-OwnedProcess` requests `CloseMainWindow` for the tracked
process, waits up to 15 s, and otherwise records a warning and leaves the process
untouched. Ownership is still checked by PID, creation time and name. Forced
termination is removed from the shared library and guarded against by the harness
self-test.

**Rejected:** killing only app-owned WebView2 children; terminating by executable
name; silently reusing an existing app instance.

**Consequences.** A failed graceful shutdown leaves a process for manual review,
which is the honest outcome. Crash and irreversible-purge harnesses stay disabled
because they require fault injection or deletion, not because they are needed for
this gate.

## ADR-058 — Performance analysis is a pure function over existing snapshots

**Context.** Phase 3B needs system-wide pressure, per-process attribution and CPU
history. A second sampler would double cost, drift from the process identities and
compete with the five-second cadence.

**Decision.** `doctor-core::performance::analyze` consumes the existing process
collector pass, the dashboard shortlist with history, the one-second system
history and the cached startup report. It starts no thread and reads no OS data.
The shell's `inspect_performance` only snapshots those existing structures.

**Rejected:** a new performance-monitor service; a second CPU delta; persisting
analysis snapshots per tick.

**Consequences.** The report is deterministic and cheap, but it cannot be fresher
than the retained sample. Staleness and sample age are part of the output.

## ADR-059 — Memory counters stay overlapping observations

**Context.** Windows exposes physical used, per-process working sets, private
commit, commit charge, system cache and kernel memory. Adding them produces a
number larger than RAM and invites false "unaccounted memory" claims.

**Decision.** The report displays each family separately. The only subtraction is
`used physical - readable working-set sum`, named `workingSetNotCoveredBytes` and
annotated as coverage, not an attributed partition. Pressure is the maximum of
physical and commit bands; commit-only pressure has its own finding.

**Rejected:** an additive memory pie chart; treating private commit as RAM;
printing a single "other processes" bucket.

**Consequences.** Users must read two or three numbers, but the tool does not
manufacture a partition it cannot measure.

## ADR-060 — Reuse process rules and identity for CPU attribution

**Context.** Phase 1 already classifies sustained CPU and private growth with
tested thresholds and PID/creation-time identity. Re-deriving them in Phase 3B
would drift and could attribute activity to a recycled PID.

**Decision.** Performance analysis merges history by `ProcessKey`, reuses the
process-rule findings, and counts sustained/repeated/transient activity with the
same thresholds. It never sums per-process CPU into the system total. Elevated
total CPU without a sustained lead is explicitly unattributed.

**Rejected:** a second normalization; attributing total CPU to the largest
process; treating one high sample as sustained.

**Consequences.** The Performance view and Memory Investigator agree by
construction, and both preserve the same uncertainty.

## ADR-061 — Startup correlation is path evidence, never causation

**Context.** A startup entry and a running process can share an executable path
because the entry launched it, because the user launched it, or because another
mechanism did.

**Decision.** Reuse only exact-path matches from the Startup Investigator, verify
the process identity again, and report confidence Medium for a fresh single match
or Low for stale/multiple matches. Wording says "associated" and states that a
path match does not prove launch. Disabled entries cannot generate a startup
resource finding. The cached report is cleared on window close, and "inventory not
run" is distinct from "no match".

**Rejected:** filename matching; parent-PID inference; treating a disabled entry's
running process as startup impact; claiming a startup cause.

**Consequences.** The correlation is useful but deliberately weak evidence, and
the UI must show the limitation every time.

## ADR-062 — Bounded synchronous analysis, no cancellation surface

**Context.** The startup inventory can block on OS calls and is cancellable. The
performance report is derived entirely from already-captured, capped structures.

**Decision.** Analyze synchronously in the command, cap contributors at 12,
startup associations at 20, system history at 60 and rely on the existing process
caps. Expose no cancel command, because there is no long-running work to cancel.

**Rejected:** a worker thread and cancellation flag for a milliseconds-scale
computation; unbounded contributor/association lists.

**Consequences.** The UI cannot hang on a second scan, and closing the dashboard
has nothing to clean up beyond the cached startup report.

## ADR-063 — Incomplete access is an explicit finding, not healthy silence

**Context.** On the acceptance host, 157 of the retained process rows were
inaccessible while physical use was 70.9 %. Reporting no finding implied a clean
bill of health that the evidence did not support.

**Decision.** At moderate or higher physical pressure, ten or more inaccessible
rows produce an Info finding that attribution is incomplete and that the rows are
absent from the sums, not zero. The tool does not elevate to reduce the gap.

**Rejected:** treating access denial as zero usage; suppressing the finding below
high pressure; elevating the collector.

**Consequences.** The report may say Attention on a machine with no actionable
pressure, but it no longer overstates coverage.

## ADR-064 — The shell owns the session; the core owns the comparison

**Context.** A session spans dashboard close/reopen and must use the existing
samplers without creating a second collector.

**Decision.** doctor-core::investigation is a pure state/comparison engine.
src-tauri/src/investigation.rs owns the active document, observes the existing
system and process streams, and persists transitions. No new sampler thread.

**Rejected:** a core service with its own timer; a browser-side session; a second
process collector.

**Consequences.** Comparison is deterministic and testable without Windows. The
session survives dashboard close because the tray process owns it; quitting still
interrupts it, as it must.

## ADR-065 — Persist summaries, not raw session telemetry

**Context.** A ten-minute session at process cadence could retain thousands of
rows, competing with the 24 h metric budget and the 64 MiB ceiling.

**Decision.** Store one bounded summary document per session at start, mark, end
and interruption. Keep the active observation vectors in memory only, capped at
512 observations and 24 process rows each.

**Rejected:** persisting every process observation; reusing the metric-sample
table; unbounded histories.

**Consequences.** A restart preserves the report but cannot resume the window.
The storage cost is one small row per session; raw evidence is intentionally lost
when the process exits, which is stated in the UI limitations.

## ADR-066 — Windows are split by the mark, identities by PID and creation time

**Context.** Wall-clock polling and PID reuse can make a process look continuous
when it is not, and can make a reused PID inherit another process baseline.

**Decision.** The user mark splits observations; each window reports its own
first/last timestamp and gaps. Process joins use (pid, started_at_ms). A process
without a baseline is appeared with a null baseline, never zero.

**Rejected:** PID-only joins; interpolating missing samples; treating a gap as
sustained load.

**Consequences.** Identity-safe comparisons and honest churn. A short-lived
process can be missed at the five-second cadence, and the report says so.

## ADR-067 — Findings are observational, including when the workload is obvious

**Context.** The acceptance workload is a controlled PowerShell process, so it is
tempting to call it the cause. Real slowdowns have many contributors.

**Decision.** Findings may report memory pressure, process growth, unattributed
CPU, churn and insufficient evidence. They always carry severity, confidence,
both windows, metrics, identities, limitations and a safe next step. No finding
claims causation or recommends termination.

**Rejected:** causal language for the largest delta; a likely-culprit label; a
one-click close suggestion.

**Consequences.** The report can be less satisfying but remains defensible. A
process that grew during the slowdown is a lead for the user investigation, not a
verdict.

## ADR-068 — Session jobs share the writer with explicit priority and retention

**Context.** Session summaries are rare and user-visible; metric batches are
frequent and lossy by design. A blocked metric queue must not lose a just-ended
session.

**Decision.** Session transitions are jobs in the existing writer queue, drained
before metric batches, retried on failure and pruned after a successful write.
The cap is 12 summaries and 30 days. The writer reports queue failure rather than
blocking the UI.

**Rejected:** a second SQLite writer; synchronous UI-thread writes; unbounded
session history.

**Consequences.** One connection and one WAL remain. A full database can still
refuse a session write; the live session remains usable and the failure is shown.

## ADR-069 — A tray trial needs observed activation, not an assumed click

**Context.** A native tray Quit trial ended as a release blocker: the harness
waited 15 s, recorded a null exit code and left the owned process running. The
harness returned `clicked = true` after moving the pointer and clicking the
recorded item rectangle, but it ignored whether the menu dismissed, so an
activation that never reached the menu was indistinguishable from a click.

**Diagnosis.** With dismissal verification the failing path shows the menu item
never being activated; when the activation is delivered, the application's own
shutdown chain completes in about 107 ms (`exit-begin` through `store-done`)
and exits with code 0. A wrong trace-marker pattern
(`shutdown-trace exit-begin` against the emitted
`shutdown-trace <milliseconds> exit-begin`) briefly made delivered Quits look
absent; it was corrected before any conclusion was recorded. The application's
shutdown order was not changed and its timeout was not raised.

**Decision.** A tray trial passes only when (a) the menu was observed to dismiss
after the activation, (b) the process exited, and (c) the exit code was read as
0. The harness first performs the user pointer click; if the menu ignores it, it
delivers the same button messages to the menu window, which still exercises the
menu hit testing and the application's handler. Every trial records the pid,
creation time, menu method, visibility, foreground owner, item id, dispatch
method, dismissal latency, exit code, exit latency and remaining WebView2
processes. The rules live in `scripts/tray-evidence.ps1` and are asserted by
the harness self-test, so an unverified activation can never pass again.

**Rejected:** increasing the Quit timeout; retrying until a trial passes;
terminating the leftover process; trusting the click return value.

**Consequences.** A UI-automation failure can no longer be reported as an
application shutdown failure, and a real shutdown defect can no longer hide
behind a click the menu never received. A process left running by a failing
trial is reported and stops the run; it is never killed.

## ADR-070 — Phase 3C acceptance has no termination fallback

**Context.** ADR-057 removed forced termination from `Stop-OwnedProcess`, but the
Phase 3C controlled session still called Node's `kill()` on its workload and, if
Quit failed, on the application. The tray rule accepted a trial without proving
that owned WebView2 descendants were gone, and the five-trial evidence was
produced by a temporary script that was not committed. A failed graceful
shutdown could therefore still be hidden by a forced one, and the standard
Phase 3C gate had no single entry point.

**Decision.**

- The controlled workload stops through a control file written by the harness,
  with its existing 55 s bound as natural completion. It is never signalled. A
  workload that does not stop within 15 s is recorded as a failure and left
  running.
- The application is only asked to Quit through its own `quit_app` command. A
  host that is still running after that request is recorded as a failure and
  left untouched.
- A tray trial passes only when the activation dismissed the menu, the process
  exited, the exit code is 0, and the observed owned-WebView2 count is 0. A
  missing count fails; it is not read as zero.
- `scripts/acceptance-phase3c.ps1` is the standard gate: it runs the safety
  self-test, N native tray trials and the controlled session, and re-applies
  `scripts/tray-evidence.ps1` to every trial rather than trusting a child
  script's verdict. A trial that leaves the host running stops further trials.
- The self-test statically rejects termination primitives in the session script
  and exercises an identity-changed owned process, a surviving process, an
  undispatched activation, a missing descendant count and a path outside the
  run.

**Rejected:** terminating only the harness's own children; adding a longer Quit
timeout; retrying until a trial passes; treating a missing WebView2 sample as
zero; trusting the child's `passed` field alone.

**Consequences.** A hung process now blocks acceptance and is left for manual
review instead of being cleaned up. A workload that ignores the control file
adds at most a 15 s wait and is reported. The evidence rules are executable and
tested without launching the application. The crash and irreversible-purge
harnesses still terminate processes deliberately; they are fault-injection
acceptance for recovery, not Phase 3C shutdown, and are not part of this gate.
