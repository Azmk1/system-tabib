# System Doctor — Architecture

**Status:** Phase 0 approved with revisions. The **lifecycle and budget
feasibility spike passed** (see §17.2 and
[`docs/PROGRESS.md`](docs/PROGRESS.md)); the rest of Phase 1 is not started.

System Doctor observes a machine continuously, explains abnormal behaviour from
measurable evidence, and — only with explicit, scoped permission — performs a
small set of safe interventions and verifies whether they helped. No cloud, no
accounts, no telemetry, no AI, no network code.

Companion documents: [`SAFETY.md`](SAFETY.md) (the rules that constrain every
write path), [`DECISIONS.md`](DECISIONS.md) (ADRs and rejected alternatives),
[`ROADMAP.md`](ROADMAP.md) (phases and gates), [`docs/GOAL.md`](docs/GOAL.md)
(approved scope and acceptance criteria).

---

## 1. What the product requires, and what that forces

### 1.1 Requirement → mechanism

| Requirement | Mechanism | Enforced where |
|---|---|---|
| Background CPU < 1 % of one core | One sampler thread, adaptive 1–5 s interval, batched writes, no work when nothing changes | §5, §6 |
| Background memory < 100 MB | Dashboard window is **destroyed** when closed; no WebView2 resident in background | §2.2 |
| Monitoring survives dashboard close | Tray-resident host process owns the sampler; the window is a removable view | §2 |
| Critical-only notifications | A deterministic notification policy over findings, with cooldown and dedupe | §7.4 |
| 24 h bounded history | SQLite, WAL, batched inserts, time-based retention + hard row cap | §6 |
| Explainable findings | Every `Finding` carries observations, window, threshold, source, confidence basis and limits | §7 |
| No false bottleneck from one sample | Sustained-window rules; gaps split windows; direct measurements marked separately | §7.2 |
| Safe remediation | Plan → consent → precondition re-check → execute → verify → audit; no ambient authority | §10, SAFETY.md |
| Least privilege | App runs unelevated; privileged work is a per-action helper, never a service | §11 |
| Cross-platform | Core is pure; all OS access sits behind adapters that produce typed snapshots | §3, §4 |
| Deterministic | Same snapshot + same rule version + same config ⇒ byte-identical report | §7.5 |

### 1.2 Non-goals (architectural, not temporary)

- No plugin system, no scripting surface, no remote API. Every capability is
  compiled in and reviewable.
- No kernel driver, no ETW real-time consumer in the default path, no antivirus
  replacement, no privileged always-on service.
- No cloud sync, crash upload, account system or update ping in Phases 0–3.
- No "one-click optimise" that applies settings without showing evidence.

### 1.3 Prototype baseline (already in this repository)

A previous session built a working vertical slice: Tauri 2 shell, `sysinfo`
sampler, bounded in-memory history, three sustained-window rules, and a
dashboard. It is **kept and extended**, not rewritten. It does **not** yet meet
this specification: no tray, no background operation, no persistence, no process
metrics, no notifications, and the app exits when the window closes.

Measured on this machine (release build, window open): sampler tick 0.45–0.55 ms,
sampler duty 0.09 % of one core at 500 ms, whole-window cost 1.7–2.0 % of one
core at 1 s, Rust process 10.7 MB private, whole app 193 MB private (WebView2
included), shutdown 0–3 ms, binary 3.2 MB. These are the baseline the new
background targets are measured against; the 193 MB figure is exactly why the
window must be destroyed rather than hidden.

### 1.4 Reuse survey

| Need | Candidate | Licence | Verdict |
|---|---|---|---|
| Desktop shell | Tauri 2.12 + official tray/notification/autostart/single-instance | MIT / Apache-2.0 | **Adopt** (ADR-001, ADR-017) |
| CPU / RAM / disk counters | `sysinfo` 0.39.6 | MIT | **Adopt** for basic counters; no GPU API, and its Windows thermal support is one generic ACPI zone (ADR-027) |
| Local history | `rusqlite` 0.41 + bundled SQLite | MIT / public domain | **Adopt** (ADR-018) |
| Win32 / COM access | `windows` (windows-rs) | MIT / Apache-2.0 | **Adopt** |
| Registry inventory | `winreg` | MIT | **Adopt** (read-only keys) |
| WMI queries | `wmi` | MIT / Apache-2.0 | **Adopt**, best-effort only |
| Motherboard sensors | LibreHardwareMonitorLib | MPL-2.0 | **Defer**: optional .NET sidecar, Phase 4 (ADR-026) |
| NVIDIA telemetry | NVML / `nvml-wrapper` | MIT / Apache-2.0 | **Defer**: vendor-specific capability, Phase 4 |
| Frame timing | PresentMon | MIT | **Defer**: separate tool/service, Phase 4 |
| Security query model | osquery | Apache-2.0 OR GPL-2.0 | **Reject embedding**: daemon/Thrift, needs SYSTEM (ADR-011) |
| Async runtime | tokio | MIT | **Reject**: one blocking thread is simpler |
| Charts | Recharts / Chart.js / D3 | MIT / ISC | **Reject**: ~90 lines of SVG suffice |
| CSS framework | Tailwind / Bootstrap | MIT | **Reject**: no network fonts, full control, 4 kB |
| Shell | Electron | MIT | **Reject**: 10–50× the footprint (ADR-001) |
| DB alternatives | SQLx, redb | MIT / Apache-2.0 | **Reject** for Phase 1 (ADR-018) |

Native APIs called directly (through `windows-rs`), never through a shell:
PDH GPU Engine counters, DXGI video-memory query, `INetFwPolicy2` firewall
state, Windows Security Center health, Windows Update Agent history, Task
Scheduler COM, `GetExtendedTcpTable`, `GetSystemPowerStatus`. `IFileOperation`
is reserved for a future, separately approved deletion design.

---

## 2. Process, privilege and lifecycle

### 2.1 One process, one tray icon, an optional window

```text
┌──────────────────────── System Doctor host (unelevated) ───────────────────┐
│                                                                            │
│  main thread (Tauri event loop)                                            │
│    ├── tray icon + menu            open dashboard · pause · quit           │
│    ├── IPC command surface         typed, no paths, no shell               │
│    └── notification dispatcher     critical findings only                  │
│                                                                            │
│  doctor-sampler thread             collect → rules → publish → enqueue     │
│  doctor-store thread               owns the only SQLite writer connection  │
│  doctor-probe thread (on demand)   time-boxed deep diagnostics, ≤ 1 at once │
│                                                                            │
│  WebView2                         exists only while the dashboard is open  │
└────────────────────────────────────────────────────────────────────────────┘
```

There is deliberately **no separate daemon**. A tray icon requires a UI-capable
process anyway, so splitting monitoring into a second process would add an IPC
protocol, a second lifecycle and two failure modes for no capability gain. The
monitor is a thread inside the same process; the dashboard is a window that can
be created and destroyed.

The one thing a single process cannot do is survive a crash of the whole app.
That is accepted: a crashed monitor is visible (tray icon gone), and the next
launch reconstructs state from SQLite.

### 2.2 Lifecycle state machine

```text
            ┌──────────┐   window shown (manual launch / tray click)
            │ Starting │──────────────────────────────┐
            └────┬─────┘                              ▼
                 │ tray ready                  ┌────────────┐
                 ▼                             │ Dashboard  │
            ┌────────────┐  close window       │  (window)  │
            │ Background │◄────────────────────└────────────┘
            │ (tray only)│──── open dashboard ─────────┘
            └──┬──┬──┬───┘
               │  │  └── quit ─────────────────────► Quitting ─► Stopped
               │  └───── pause (user) ────────────► Paused
               └──────── action approved ─────────► Executing (bounded)
```

| State | Runs | Does not run |
|---|---|---|
| Starting | single-instance check, config load, migrations, sampler start, tray | window (unless manual launch) |
| Dashboard | everything in Background + WebView2 + UI polling | — |
| Background | sampler, rules, store writer, notifications, tray | WebView2, React, chart rendering |
| Paused | tray, store idle, no sampling | sampler ticks, rules, notifications |
| Executing | one bounded action + post-action verification | a second action |
| Quitting | sampler stop, queue flush, WAL checkpoint, DB close | new work |

Rules of the state machine:

1. **Close ≠ Quit.** Closing the dashboard destroys the window (so WebView2
   releases its process group) and returns to Background. Quit is explicit, from
   the tray menu or the dashboard, and stops monitoring.
2. **Quit is always available.** A second launch of the binary focuses the
   existing instance (single-instance plugin) instead of starting a second
   sampler.
3. **Shutdown order is fixed:** signal sampler → join (≤ 2 s) → flush pending
   samples → checkpoint WAL → close store → exit. A test asserts the order.
4. **Sleep/resume is a first-class event.** A tick gap larger than
   `3 × interval` is recorded as a gap; windows never span a gap, and rate-based
   metrics restart their baselines (§5.3).

Measured on the spike build: close → window destroyed and all six WebView2
processes gone in **343–424 ms**; reopen **621–651 ms**; explicit Quit **526 ms**
with exit code 0. A second launch does not create a second window (single page
target, second process exits).
5. **Autostart is off by default** and, when enabled later, starts in Background
   without stealing focus.
6. **OS shutdown is never blocked.** The exit-request guard applies to a
   dashboard-close request only; session-end and programmatic exits pass through.
   Tauri documents `code: None` for user interaction and `code: Some` for
   `app.exit()`, which is the discriminator the handler uses.

Implementation notes (verified against Tauri 2 docs): the tray is a core API
behind the `tray-icon` feature; destroying the last window normally requests
exit, so the handler must `prevent_exit()` **only** for the window-close request
(`ExitRequested { code: None }`) and allow `app.exit(0)` through. A hidden window
is not a solution: WebView2 keeps its process group alive and its page can be
throttled, so hidden-window monitoring would be both expensive and unreliable.

### 2.3 Why the UI is not the monitor

The React layer holds no authoritative state. Every number it shows comes from
one typed command that snapshots Rust state; every stored number comes from the
store. Destroying and recreating the window therefore loses nothing but scroll
position. This is what makes the tray-resident model safe.

---

## 3. Repository and module layout

The dependency rule is one-directional: **core knows nothing; adapters know
core; the shell knows both.** No cycles, no `cfg(windows)` in core.

```text
crates/
├── doctor-core/              pure domain: no OS, DB, Tauri, clock or I/O
│   ├── metrics.rs            MetricSample, ProcessSample, HistoryPoint
│   ├── diagnosis.rs          Finding, Evidence, Confidence, Report
│   ├── rules/                window primitives + one module per rule family
│   ├── policy.rs             risk classes, grants, consent decisions (pure)
│   ├── actions.rs            action descriptors, plans, precondition checks (pure)
│   └── config.rs             clamped settings and defaults
├── doctor-platform/          inbound adapters: OS → typed snapshots
│   ├── windows/              sysinfo bridge, process table, PDH, registry, COM
│   ├── macos/                (Phase 5)
│   └── linux/                (Phase 5)
├── doctor-store/             outbound adapter: SQLite
│   ├── migrations/           forward-only, numbered, tested
│   ├── metrics.rs            batched writer, retention, chart queries
│   └── audit.rs              append-only hash-chained intervention log
├── doctor-actions/           (Phase 3) execution of approved plans
├── src-tauri/                delivery: lifecycle, tray, IPC, notifications
└── doctor-elevate/           (Phase 4+) per-action privileged helper, no service
src/                          React 19 + TypeScript dashboard (stateless view)
```

Phase 1 creates `doctor-platform` and `doctor-store`, moves the existing
`collector.rs` out of core, and leaves `doctor-actions` / `doctor-elevate`
uncreated. **No trait is introduced for a single implementation**: the platform
facade and store are concrete types chosen by `cfg`; a trait appears only when a
second real implementation exists (it will, for macOS/Linux and for tests).

Internal core modules (rules, policy, actions) are modules, not crates, because
they share types and change together. Crates are split only where the dependency
edge is real (`sysinfo`/`windows` vs `rusqlite` vs Tauri).

---

## 4. Data contracts

All contracts are Rust types with `serde`, `camelCase` on the wire, and a
`schema` integer. Enum values are `snake_case`. A contract test serializes each
top-level type and compares the JSON keys, so the TypeScript mirror cannot drift.

### 4.1 `MetricSample` — what a collector produces

```text
MetricSample {
  schema: 1,
  seq: u64,                  // monotonic per process, not per boot
  captured_at_ms: u64,       // wall clock, for storage and display
  monotonic_ms: u64,         // for rate math, immune to clock changes
  interval_ms: u64,          // effective interval, so density is knowable
  gap_before_ms: u64,        // > 3× interval ⇒ sleep/resume or stall
  cpu    { total_usage_pct, per_core_usage_pct[], core_count, brand, frequency_mhz? },
  memory { total_bytes, used_bytes, available_bytes, used_pct, committed_bytes?, swap_total_bytes, swap_used_bytes },
  disks  [{ label, mount_point, file_system, kind, removable, total_bytes, free_bytes, used_bytes,
            read_bytes_per_s?, write_bytes_per_s?, latency_ms? }],
  network?,                 // Phase 2: rx/tx bytes per second, per interface
  gpu?,                     // Phase 2/3: per-adapter utilisation and VRAM
}
```

Rules:

- Only `seq`, timestamps and the fields present are guaranteed to exist. New
  optional fields may be added within `schema: 1`; removing or re-meaning a field
  requires a version bump and a migration.
- Platform absence is `None` plus a `Capability`, never a fabricated zero.
- Per-core and per-disk arrays are included only for the newest sample in the
  dashboard payload; history carries `HistoryPoint` (three percentages).

### 4.2 `ProcessSnapshot` — separate from the sample

Process enumeration is the expensive part of a tick (thousands of processes), so
it runs on its own slower cadence and never inflates the metric contract.

```text
ProcessSnapshot {
  captured_at_ms, total_processes, total_threads, top_cpu: [≤ 5],
  top_memory: [≤ 5], source: "sysinfo"
}
ProcessSample { pid, name, exe_path?, cpu_pct, memory_bytes, user?, is_elevated? }
```

Process CPU is a delta since the previous process refresh, so the first snapshot
after start is discarded rather than reported as a spike. Process data is
**corroboration, not proof**. A rule may say "process X accounted for 62 % of CPU
during the window"; it may not say "process X caused the slowdown". Snapshots are
kept in memory; Phase 1 does not persist them.

### 4.3 `DiagnosticReport` — what the engine says

```text
DiagnosticReport {
  schema: 1, rule_version: 1, generated_at_ms,
  samples_analyzed, rules_evaluated, health_score, status,
  findings: [Finding], capabilities: [Capability]
}
Finding {
  rule_id, severity (info|warning|critical), confidence (low|medium|high),
  title, summary,
  evidence: [Evidence],          // each with metric, observed, unit, threshold, comparator, window_ms, note
  limitations: [string],         // what this finding does NOT prove
  recommendation, direct_measurement: bool,
  notify: bool                   // policy hint; the dispatcher still applies cooldown
}
Capability { id, state: available|unavailable|denied, reason?, source, checked_at_ms }
```

`HealthStatus` is `warming_up | healthy | attention | degraded`. A report is
never `healthy` before the minimum window is available.

### 4.4 Policy and action contracts (Phase 3)

```text
ActionDescriptor { id, version, title, category, risk: read_only|reversible|irreversible,
                   requires_elevation, reversible, params_schema, preconditions,
                   verification_rule, allowlist }
ActionPlan { plan_id, descriptor_id, params, steps[], impact_summary,
             expires_at_ms, plan_hash }
ActionResult { plan_id, status: refused|dry_run|succeeded|failed|rolled_back,
               started_at_ms, finished_at_ms, verification, audit_id, error? }
Grant { id, action_id, scope, granted_at_ms, expires_at_ms, one_shot, revoked_at_ms }
```

A plan is the only thing the executor accepts. There is no command of the form
"run this path with these arguments".

### 4.5 Store schema (migration 1)

```sql
CREATE TABLE schema_meta (version INTEGER NOT NULL);

CREATE TABLE metric_sample (
  seq            INTEGER PRIMARY KEY,
  captured_at_ms INTEGER NOT NULL,
  interval_ms    INTEGER NOT NULL,
  gap_before_ms  INTEGER NOT NULL DEFAULT 0,
  cpu_pct        REAL    NOT NULL,
  memory_pct     REAL    NOT NULL,
  disk_pct       REAL    NOT NULL,
  detail_json    TEXT    NOT NULL           -- full sample, bounded by contract
);
CREATE INDEX metric_sample_time ON metric_sample(captured_at_ms);

CREATE TABLE setting (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at_ms INTEGER NOT NULL);

-- migration 2 (Phase 3), reserved now so the shape is reviewed early
CREATE TABLE intervention (
  id             INTEGER PRIMARY KEY,
  started_at_ms  INTEGER NOT NULL,
  finished_at_ms INTEGER,
  action_id      TEXT    NOT NULL,
  action_version INTEGER NOT NULL,
  params_json    TEXT    NOT NULL,
  plan_hash      TEXT    NOT NULL,
  decision       TEXT    NOT NULL,
  consent_kind   TEXT    NOT NULL,
  outcome        TEXT    NOT NULL,
  verification   TEXT,
  error          TEXT,
  before_json    TEXT,
  after_json     TEXT,
  app_version    TEXT    NOT NULL,
  prev_hash      TEXT,
  hash           TEXT    NOT NULL
);

CREATE TABLE grant (
  id           TEXT PRIMARY KEY,
  action_id    TEXT    NOT NULL,
  scope_json   TEXT    NOT NULL,
  granted_at_ms INTEGER NOT NULL,
  expires_at_ms INTEGER NOT NULL,
  one_shot     INTEGER NOT NULL,
  revoked_at_ms INTEGER
);
```

Metric rows are immutable after insert. The chart query returns at most
`MAX_CHART_POINTS = 180` buckets using SQL aggregation, so the UI never receives
86 400 rows. Audit rows are append-only and hash-chained (each `hash` covers the
row and `prev_hash`); the app never issues `UPDATE`/`DELETE` against them. This is
tamper-evident, not tamper-proof — a local administrator can rewrite the file, and
the document says so.

---

## 5. Sampling, gaps and adaptive intervals

### 5.1 Cadence

- User setting: **1–5 s** (default 1 s). The previous 500 ms floor moves to deep
  diagnostics only.
- Effective interval is stored with every sample, so a sparse period is explainable
  later.
- Deep diagnostics may use 500 ms for at most 60 s, one session at a time (§8).

### 5.2 Adaptive policy (deterministic, with hysteresis)

```text
effective(user, state) =
    1 s   if any finding ≥ warning persisted ≥ 2 evaluations, for ≥ 60 s
    5 s   if no findings for ≥ 5 min and the user chose "battery saver" (Phase 2)
    user otherwise
```

The decision is a pure function of the last report and a small state machine; it
is not derived from instantaneous load, so it cannot oscillate with the thing it
is measuring. Every change is logged at debug level and shown in the UI ("why is
it sampling at 1 s?").

### 5.3 Windows, gaps and clocks

- Rules receive samples oldest→newest plus the effective interval.
- A **gap** is `captured_at_ms - previous > 3 × interval` (or a monotonic jump).
  Windows are split at gaps: a 2 s spike before a 2 h sleep and a 2 s spike after
  it never form one "sustained" window. This is the laptop-lid false positive.
- Rate metrics (I/O, network, paging) reset their baseline after a gap or a
  backwards clock jump.
- Storage uses wall-clock time; arithmetic uses the monotonic timestamp.

### 5.4 Cost control

- One `System` refresh per tick; process enumeration every 5 s; volume
  enumeration every 15 s; battery/power state every 30 s.
- No per-tick allocation beyond the sample and the window slices.
- The sampler measures its own tick cost and publishes p50/p95/peak; a budget
  breach is visible in the UI, not hidden.

---

## 6. Persistence and retention

- **Engine:** SQLite via `rusqlite` with the `bundled` feature (MIT; SQLite
  public domain). WAL journal, `synchronous=NORMAL` for metric rows (losing
  ≤ 15 s of metrics after a power cut is acceptable), `FULL` for audit rows.
- **Writer:** a dedicated thread owns the write connection and receives samples
  through a bounded channel (capacity 64). If the channel is full the sampler
  drops the oldest pending sample and increments a counter; it never blocks.
- **Batching:** flush every 15 s or 32 samples, whichever comes first, in one
  transaction. At 1 s this is ~5 760 rows/hour, ~10–15 MB/day including the
  index. The dashboard reads through a second connection; WAL lets it proceed
  during writes.
-**Retention (metrics only):** every 5 minutes, delete `captured_at_ms < now − 24 h`,
then enforce a hard cap of 120 000 rows, oldest first. The cap is the guarantee;
the time window is the product promise. `DELETE` is ordered by timestamp and
never takes the newest row.

**When storage pressure is reached:**

- *Cap reached:* oldest samples are evicted; the newest are always kept. The UI
  shows the effective retention window if it is shorter than 24 h.
- *Disk full or write error:* stop writing, keep sampling into the in-memory ring
  (the UI stays live), surface `history paused: <reason>`, and retry every 60 s.
  Never delete anything outside the retention policy to make room, and never
  silently drop the newest sample.
- *Corruption:* preserve the file, start a new one, and tell the user where the
  old file is.

Metric rows are disposable by design. Audit rows are not, and have a separate
policy in §10 and SAFETY.md §8.
- **Migration:** forward-only numbered files, applied inside a transaction,
  with `schema_meta.version`. A newer DB than the binary refuses to open with a
  clear message rather than corrupting data.
- **Corruption:** `PRAGMA integrity_check` on open; on failure, rename the file
  to `metrics.corrupt-<ts>.db`, start fresh, and tell the user where the old file
  is. Never silently delete user data.
- **Location:** `%LOCALAPPDATA%\SystemDoctor\` (macOS: `~/Library/Application
  Support/SystemDoctor`, Linux: `$XDG_DATA_HOME/system-doctor`).

Why raw samples and no rollups in Phase 1: 24 h of 1 s rows is ~86 400 rows and
well under 25 MB. Rollups are a Phase 2 optimisation if measurement shows write
cost or size matters. The schema leaves room for a `metric_minute` table without
breaking the contract.

---

## 7. Diagnostic engine

### 7.1 Shape

```text
samples ──► window builder ──► rule fns ──► findings ──► report ──► notification policy
              (gap-aware)      (pure)                    (pure)      (stateful, tested)
```

Rules are pure functions of `(samples, config, snapshot)`. They may read a
process summary or a static fact, but never the clock, the disk, the network or a
random source. `rule_version` is bumped whenever a threshold or formula changes,
so an old stored report is still interpretable.

### 7.2 Sustained windows (false-positive defence)

A utilisation rule fires only when, inside a contiguous window:

| Condition | Value |
|---|---|
| samples | ≥ 6 |
| elapsed | ≥ 15 s (widened, not skipped, at slow intervals) |
| share above threshold | ≥ 80 % |
| gap inside window | none (> 3 × interval splits it) |

Severity escalation needs a second condition (mean ≥ 95 % for CPU; available
bytes < 512 MiB for RAM; absolute free bytes for disks). Disk capacity is a
direct measurement, marked `direct_measurement: true`.

### 7.3 Evidence and confidence

Every finding answers, in the UI's own words:

1. **What was observed** — metric, value, unit, window.
2. **Against what** — threshold and comparator.
3. **From where** — collector and API (`sysinfo` counter, PDH, registry).
4. **How strongly** — confidence from sample count and span, never a vibe.
5. **What it does not prove** — `limitations`, e.g. "busy CPU is not proof that
   CPU is the bottleneck; the machine may be busy doing wanted work".

Correlation is never rendered as causation. A process attribution says
"accounted for", not "caused".

### 7.4 Notification policy

Notifications are a separate, stateful decision, because "critical finding" is
not the same as "interrupt the user":

```text
notify(finding, now, state) =
    finding.severity == critical
 && finding.confidence >= high
 && finding.notify
 && now - state.last_notified[finding.rule_id] > 30 min
 && state.notifications_enabled
 && !state.quiet_hours(now)
```

- Dedupe key is `rule_id` plus the affected object (e.g. volume), not the message
  text. A finding that stays critical does not re-toast every tick.
- At most 5 notifications per hour, globally; excess is counted and shown in the
  dashboard.
- A resolved-then-recurring finding may notify again after the cooldown.
- Notifications are never used for warnings or info. Those live in the dashboard.
- Every notification includes the evidence sentence, not just the title.

### 7.5 Determinism test

The engine test asserts byte-identical JSON for two evaluations of the same
fixture, and a snapshot test pins the report for a canonical scenario. Clock,
locale and iteration order cannot influence output; findings are sorted by
severity, `rule_id`, then title.

### 7.6 Rule catalogue by phase

| Phase | Rules |
|---|---|
| 1 | `cpu.sustained_high`, `memory.sustained_high`, `disk.low_space` (existing), plus `io.sustained_queue` and `process.sustained_cpu_consumer` (corroborating only) |
| 2 | paging/commit pressure, disk latency vs queue depth, startup impact, session comparison, disk-fill trend |
| 3 | security posture checks (see §10); no performance rules there |
| 4 | frame-time consistency, GPU saturation, thermal throttling (only with real sensors) |

---

## 8. Deep diagnostics

Continuous monitoring is deliberately shallow. When a serious finding persists or
the user asks, a **bounded investigation** runs:

- Trigger: a critical finding lasting ≥ 60 s, or an explicit "investigate" action.
- Scope: one session, ≤ 60 s at 250–500 ms, one concurrent, cancelable.
- Extra inputs: process snapshot every 1 s, I/O counters, and (Phase 2) a
  short ETW/perf-counter trace.
- Output: a `DiagnosticSession` attached to the finding — method, inputs,
  observation, and an explicit statement of what it could not determine.
- Cost: the session measures its own duration and is force-stopped at the limit.
  The UI shows a banner while it runs.
- Never automatic-by-default for warnings; never continuous; never hidden.

This is how "investigate problems" is delivered without turning the monitor into a
profiler. ETW is a Phase 2 decision, gated on measured overhead.

---

## 9. Security posture (Phase 3, read-only first)

All checks are **observations with a source**, not verdicts.

| Check | Source | Privilege | Failure handling |
|---|---|---|---|
| Antivirus health | Windows Security Center `WscGetSecurityProviderHealth` | none | `unverified` with reason |
| AV products | WMI `root\SecurityCenter2` (best effort) | none | labelled best-effort |
| Defender detail | `Get-MpComputerStatus` via CIM | none | slow; cached, not on the hot path |
| Firewall per profile | `INetFwPolicy2::get_FirewallEnabled` | none | note Group Policy can override |
| Update recency | Windows Update Agent history (`IUpdateSearcher`) | none | caveat: WUA history ≠ Settings history |
| Secure Boot | registry `SecureBoot\State` | none | `unverified` if absent |
| UAC | registry `Policies\System\EnableLUA` | none | proxy, labelled |
| Startup inventory | `Run`/`RunOnce`, Startup folders, Task Scheduler COM | none | enable-state bytes are undocumented |
| Listening ports + owner | `GetExtendedTcpTable` + PID | none | UDP listed separately |
| BitLocker | WMI `Win32_EncryptableVolume` | admin | `denied`, never guessed |

Rules:

1. Unknown is not bad. A check that cannot read its source reports `unverified`.
2. Every result cites API, timestamp and machine state (e.g. domain-joined).
3. No check mutates anything. The firewall COM interface has setters; the
   adapter only calls getters, and that is enforced by review and a test that
   fails to compile if a mutator is referenced.
4. A single WMI read is not enough to claim a security product is disabled;
   confirmation requires a second independent source or a sustained (≥ 2 checks)
   observation.
5. Security findings never trigger automatic remediation. Ever.
6. osquery is **not embedded** (ADR-011); it remains an optional external binary
   at most.

---

## 10. Policy, consent and action execution

Detailed rules live in [`SAFETY.md`](SAFETY.md). The architecture is:

```text
UI: "disable this startup entry"
        │  plan(action_id, params)
        ▼
policy (core, pure)      validates params against allowlist, builds steps,
        │                estimates impact, declares reversibility, expires plan
        ▼
ActionPlan ──► user sees exact command/effect, risk, undo story ──► consent
        │
        ▼
executor (doctor-actions)  re-runs every precondition immediately before acting
        │                  (files, registry, service state, elevation)
        ├── dry run (always available, never writes)
        ├── execute with bounded scope
        ├── verify (re-measure the rule, re-enumerate the object)
        └── audit (append-only, hash-chained, written before and after)
```

Hard invariants:

- **No ambient authority.** The UI cannot pass a path or a command; it passes an
  action id and typed parameters that the planner validates.
- **Plans expire** (60 s) and are bound to a hash of their parameters. A changed
  parameter means a new plan and a new consent.
- **Consent is scoped.** Default is one-shot. "Remember" creates a `Grant` with
  an explicit action id, parameter scope, expiry (≤ 30 days) and a visible
  revocation list.
- **TOCTOU is handled by re-checking**, not by trusting the plan.
- **Partial failure is a first-class result.** Every step declares whether it is
  idempotent and what the recovery is; the executor stops at the first failure
  and reports the exact state.
- **Verification is not celebration.** After the action, the same rule is
  re-evaluated over a fresh window. The result is `improved | unchanged | worse |
  inconclusive`, with the measurement shown. A single sample never proves
  improvement.
- **Emergency stop** is available from the tray, the dashboard and a global
  shortcut. It revokes all grants, cancels queued plans, disables automation
  persistently, and runs rollback for the last action if it has one.

First write action (Phase 3), as revised by the review, is an
**application-owned setting**: `settings.snooze_notifications` — pause critical
notifications for a bounded duration, with a preview, one-shot consent, read-back
verification and an immediate undo. It changes no OS state, requires no
elevation, and exists solely to prove plan → preview → consent → execute → verify
→ audit → rollback end to end.

Startup-entry management moves to a later, separately reviewed action with its own
safeguards (see ROADMAP Phase 3 and SAFETY.md §7).

---

## 11. Privilege isolation

- The app runs **unelevated**. It must never request elevation at launch.
- Privileged work is a separate executable, `doctor-elevate`, launched per action
  by the user's explicit consent through the OS elevation prompt.
- The helper accepts **one compiled action id + typed parameters**, validates
  them against its own allowlist and preconditions, performs one operation,
  writes its own audit row, and exits. It has no listening socket, no pipe server
  that accepts arbitrary commands, and no persistent state.
- The parent never sends a shell string. The UAC prompt is a real trust boundary:
  the user sees the helper's name and must approve it.
- Because the helper re-derives its preconditions, a compromised parent cannot
  turn an approved "clean temp files" into a different operation.
- Until there is a genuinely privileged action worth shipping, `doctor-elevate`
  does not exist. Phase 3's first action needs no elevation.

---

## 12. Dashboard, rendering and notifications

- Polling, not pushed events: the UI calls one command per interval, with one
  request in flight; it pauses entirely when the window is hidden. If payloads
  grow (process lists), switch to coalesced events with a sequence number — the
  contract already carries `seq`.
- Rendering budget is a product constraint, measured (§13). The Phase 1 prototype
  proved the point: infinite animation + per-update transitions cost 10× the
  sampler. Rules: no infinite animations, no transitions on data visualisation,
  no SVG filters/masks/backdrop-filter, no layout animation.
- Charts come from ≤ 180 downsampled points; the full 24 h history is a query,
  not a payload.
- The window is destroyed on close. Reopening rebuilds from the store in well
  under a second of data work; first paint is WebView2's cost, measured and
  reported.
- Notifications are critical-only via the policy in §7.4; the dashboard shows the
  same findings with full evidence, plus a "why didn't I get a notification?"
  explanation.

---

## 13. Resource budgets and measurement

Targets are commitments with measurement methods, not aspirations.

Every number is reported in two units where they can be confused: **one-core
equivalent** and **share of total system capacity**.

| Metric | Definition | Budget | Method |
|---|---|---|---|
| Background CPU, one core | `Δ process CPU time / Δ wall time × 100` | < 1 %, 10-min mean | `measure-bg.ps1` |
| Background CPU, total system | one-core % ÷ logical processors | report; < 0.1 % on a 12-thread machine | same run |
| Foreground CPU, one core | same, window open | < 3 % | same run |
| Foreground CPU, total system | one-core % ÷ logical processors | report | same run |
| Background private memory | `PrivateMemorySize64` of the host | < 100 MB p95 | same run |
| Process-tree memory | host + all descendant `msedgewebview2.exe` private bytes | report (foreground is webview-dominated) | same run |
| Working set | host working set | report | same run |
| Disk writes | `Win32_Process.WriteTransferCount` delta of the tree | < 250 MB/day at 1 s | same run |
| Store flush | wall time of one 15 s batch | < 20 ms | traced + test |
| DB size | file + WAL | < 25 MB/day, cap 120 k rows | retention test + query |
| Sampling overhead | tick p50/p95/p99, duty cycle, wakeups/min | p95 < 5 ms; duty < 1 % of one core | `SamplerStats` + bench |
| Startup to tray | process start → tray ready | < 1.5 s, 10× | timestamped log |
| Quit | command → process exit | < 2 s | lifecycle test |
| Render cost | incremental CPU with window open | < 3 % one core | foreground run |
| Binary | release artifact | < 10 MB | `ls` |

Background CPU is measured with the dashboard **destroyed**, which is the only
configuration that matters for the < 1 % target. The foreground number is
reported separately and is dominated by WebView2; it is not allowed to hide
inside an average.

Method: release build, same machine, at least three runs, report median, range
and p95; record OS build, CPU, RAM, power plan and interval with every published
number. A single run over budget is published as a miss, never averaged away. The harness
asserts that no `msedgewebview2.exe` descendant exists before it starts timing —
a background measurement that silently includes a renderer is worse than no
measurement. I/O is read from Windows process I/O counters, not inferred from DB
size. Any budget miss is published with the phase result, not tuned away by
changing the window length.

---

## 14. Test strategy

| Layer | What is tested | How |
|---|---|---|
| Rules | sustained detection, spike rejection, gap splitting, severity escalation, determinism, ordering, slow intervals | unit tests on fixtures |
| Contracts | JSON keys and enum values for every top-level type | serde snapshot tests |
| Store | migrations up, retention eviction, row cap, chart query, corruption recovery, WAL crash | temp-dir integration tests, process kill |
| Sampler | prompt shutdown, interval change, pause/resume, no ticks after stop, queue-full drop | integration tests with a fake clock |
| Lifecycle | close destroys the window and keeps sampling; second launch focuses; quit stops threads | Windows integration test + CDP/process inspection |
| Security checks | fixture snapshots → expected `CheckResult`, including `unverified` | table tests; live checks behind `#[ignore]` |
| Policy | plan expiry, parameter tampering, consent refusal, grant revocation, emergency stop | pure unit tests |
| Actions (Phase 3) | dry run touches nothing, preconditions re-checked, partial failure, rollback restores exact prior state | integration tests on a temp registry hive / temp dir |
| Soak | 2 h at 1 s: RSS slope, DB growth, no fd/handle growth | manual/CI nightly |
| UI | types + build; no E2E runner in Phase 1 | `tsc`, `vite build` |

CI (Phase 1): Windows, `cargo fmt --check`, `cargo clippy -D warnings`,
`cargo test`, `npm run build`. macOS/Linux are added when their adapters exist,
not before.

---

## 15. Risk register

| # | Risk | Impact | Mitigation | Gate |
|---|---|---|---|---|
| 1 | WebView2 does not release memory when the window is destroyed | Background budget missed | **Spike verified release in 343–424 ms, zero processes.** Re-check after any Tauri/WebView2 upgrade | Phase 1 budget test |
| 2 | Tauri tray/event-loop bugs on Windows | No background mode | Pin current Tauri + tray-icon; test close/reopen/quit 20×; allow explicit Quit path | Phase 1 lifecycle test |
| 3 | SQLite writes cause I/O spikes on low-end machines | Perceived slowdown, SSD wear | Batch 15 s, WAL, measure bytes/day; escalate to rollups if > 25 MB/day | Phase 1 measurement |
| 4 | Rule false positives on dev/virtualised machines | Loss of trust | Sustained windows, gap splitting, confidence basis, visible evidence, per-rule disable, feedback captured in audit | Phase 2 |
| 5 | Process CPU semantics differ from Task Manager | Credibility | Compute our own deltas, document method, cross-check against Task Manager during acceptance | Phase 1 |
| 6 | Security checks misreport (GPO, third-party AV, WMI gaps) | Dangerous advice | Unknown ≠ bad; cite source; two-source confirmation for "disabled"; no auto-remediation | Phase 3 |
| 7 | LibreHardwareMonitor needs admin and is MPL/.NET | Elevation prompt, licence work | Optional sidecar, explicit session, notices, no bundle by default; documented as opt-in | Phase 4 |
| 8 | Elevated helper abused via TOCTOU | Privilege escalation by a compromised parent | Fixed action ids, helper-side validation, no arbitrary commands, audit | Phase 3–4 |
| 9 | Sleep/resume creates fake sustained findings | False alarms | Gap marker, window splitting, rate reset | Phase 1 |
| 10 | Scope creep into "PC cleaner" territory | Product/legal risk | SAFETY.md forbidden list; phase gates; no registry cleaning, no arbitrary deletion | every phase |
| 11 | Disk usage grows unbounded from audit log | Storage bloat | Separate retention policy, user-visible size, explicit export/clear | Phase 3 |
| 12 | macOS/Linux adapters diverge | Unmaintainable fork | Core stays pure; adapters produce the same contracts; CI matrix before claiming support | Phase 5 |
| 13 | Exit guard blocks Windows shutdown/logoff | Hostile behaviour | Guard only `code: None` dashboard closes; pass session-end through; verify shutdown with the app running | Phase 1 |

---

## 16. Decisions

### 16.1 Approved at review

| # | Decision | Status |
|---|---|---|
| D1 | Explicit **Quit** stops monitoring; closing the dashboard does not. | **Approved.** Implemented by the lifecycle design in §2.2. |
| D3 | Raw 24 h samples first, subject to measured storage, retention and write overhead. Storage-pressure behaviour is specified in §6. | **Approved.** Rollups remain a measured Phase 2 option. |
| D4 | First remediation is **not** startup management. It is an application-owned, harmless, reversible setting (`settings.snooze_notifications`) that exercises the full pipeline. Startup management moves later with its own safeguards. | **Approved and revised.** See §10, SAFETY.md §7, ROADMAP Phase 3. |
| D7 | Initialise git and commit Phase 0 before product code changes. `.gitignore` covers generated artifacts, secrets and local diagnostic data. | **Approved.** Done before spike code. |

### 16.2 Open — not approved, and not assumed

**D2 — Dashboard direction.**

> Should Phase 1 extend the current dashboard's visual system — the three-column
> layout, near-black/cyan palette, typography and hand-written CSS — rather than
> commission a replacement design?

**Recommendation:** extend it. Only additive surfaces are needed (history range,
process panel, finding detail, tray state). A redesign would change component
structure but not the data contracts.

**D5 — Notification defaults.**

> Should critical-only notifications be enabled by default, with no sound, a
> 30-minute per-rule cooldown, a global cap of five per hour, and quiet hours off
> until the user configures them?

**Recommendation:** yes. Background monitoring that cannot report a critical
event is pointless; the cooldown prevents repetition; silent operation respects
focus. Warnings and info remain dashboard-only either way.

**D6 — Autostart.**

> Should autostart be off by default and offered only as an explicit opt-in in
> Phase 2, starting in the tray without opening a window?

**Recommendation:** yes. Registering into startup without a user decision is
malware behaviour, and an opt-in is visible and reversible.

Until these three are approved, the implementation uses the recommended values
behind a single settings object, so changing them is a constant, not a refactor —
but the defaults are not treated as approved.

Two decisions I have made because they are reversible and forced by the targets,
noting them explicitly rather than silently: the tray-resident single process
(§2) and moving the `sysinfo` collector out of `doctor-core` into
`doctor-platform` (§3).

---

## 17. Phase 1 scope (spike done; remainder awaiting authorisation)

The lifecycle/budget spike verified item 1 and the resource targets (§17.2).
The remaining work:

1. Tray-resident lifecycle: close destroys the window, sampling continues, quit
   stops cleanly; single instance.
2. Adaptive 1–5 s sampling with gap handling and visible effective interval.
3. SQLite 24 h history with retention, restart recovery and a chart that reads
   from the store.
4. Process metrics (top CPU/memory, counts) at a 5 s cadence, in memory only.
5. Four rules: the existing three plus `process.sustained_cpu_consumer` as
   corroboration; gap-aware windows; `limitations` on every finding.
6. Critical-only notifications with cooldown and dedupe.
7. Measured background budgets with the window closed.
8. Tests and CI for the above.

Explicitly **not** in Phase 1: security auditing, any write action, elevation,
autostart, GPU/thermal sensors, macOS/Linux.

### 17.1 Implementation order

Each step ends with a measurement or a test, not a demo.

1. **Lifecycle spike** — **done (§17.2).** Tray, destroy-on-close, single
   instance, WebView2 exit and closed-window RSS/CPU all measured before the
   store is written.
2. **Store** — migration 1, writer thread, batching, retention, restart,
   corruption recovery.
3. **Platform crate** — move the collector, add contract tests.
4. **Process metrics** — 5 s cadence; measure tick p95 with enumeration.
5. **Rules** — gap-aware windows and `limitations`; extend fixtures.
6. **Notifications** — policy with an injected clock; verify Windows delivery.
7. **Dashboard** — history from SQLite, process panel, tray controls, evidence.
8. **Evidence of cost** — `measure-bg.ps1`, soak run, Windows CI; publish numbers.

Step 1 passed, so steps 2–8 stand as written. The remaining risk is not the tray
model; it is whether the store and rule expansion fit inside the measured
headroom.

### 17.2 Spike result (verified)

| Measurement | Result |
|---|---|
| Startup → dashboard | 725–765 ms |
| Close → 0 WebView2 processes | 343–424 ms (first 374) |
| Sampling while closed | 4 → 19 samples over 11 s |
| Reopen | 621–651 ms |
| Explicit Quit | 526 ms, exit 0 |
| Background CPU (604.6 s) | 0.041 % one core / 0.0034 % total |
| Background private memory | 10.39 MB p95 |
| Background write I/O | 0 bytes |
| Foreground tree CPU (5 × 120 s) | 2.02 % median, 1.92–3.05 % range |
| Foreground tree memory | 187–195 MB p95 |
| Sampler tick | 622–633 µs avg, 1.3–2.7 ms peak |

Ten close/reopen cycles passed with no duplicate window and no orphan process.
The background budget passes with margin. Foreground is **4 / 5 runs**: one run
reached 3.05 % against the 3 % target and is recorded as a miss, not averaged
away. Full evidence: [`docs/PROGRESS.md`](docs/PROGRESS.md) §3.2.
