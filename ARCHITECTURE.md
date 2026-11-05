# System Doctor — Architecture

**Status:** Phase 0 approved with revisions. The **lifecycle/budget spike, the
store/platform increment and the Phase 1 notification increment are implemented**
(see §17.2–17.3 and [`docs/PROGRESS.md`](docs/PROGRESS.md) §3.8; the
notification increment awaits review). Phase 2A–2E are implemented and the
Phase 2E stabilization gate passed (§18). The Phase 3A read-only startup and
background investigator is implemented and awaits review (§19); the rest of
Phase 3, and Phase 1's remainder, are not started.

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
metrics and no notifications; the app exits when the window closes. Those gaps
were implemented in the later increments; the historical baseline is retained
for the resource comparison.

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
│   ├── metrics.rs            MetricSample, HistoryPoint
│   ├── processes.rs          ProcessEntry/Collection, bounded process monitor
│   ├── process_rules.rs      deterministic process investigation rules
│   ├── storage.rs            storage scan contracts + artifact classification
│   ├── diagnosis.rs          Finding, Evidence, Confidence, Report
│   ├── rules.rs              window primitives + OS-wide rule family
│   ├── policy.rs             risk classes, grants, consent decisions (pure)
│   ├── actions.rs            action descriptors, plans, precondition checks (pure)
│   └── config.rs             clamped settings and defaults
├── doctor-platform/          inbound adapters: OS → typed snapshots
│   ├── collector.rs          sysinfo system-metrics bridge
│   ├── processes.rs          Win32 process table, CPU deltas, memory accounting
│   ├── storage.rs            read-only Win32 storage walker and cancellation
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

Phase 1 has created `doctor-platform` and `doctor-store`, moved the system
collector out of core, and leaves `doctor-actions` / `doctor-elevate`
uncreated. Core exposes two narrow inbound traits: `Collector` for system
samples and `ProcessCollector` for the independent process pass;
`doctor-platform` implements them with `SysCollector` and
`WindowsProcessCollector`. The store is a concrete type and never reaches into
core's rules. No generic platform trait exists yet — the `cfg`-selected facade is
enough until a second real platform lands.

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

### 4.2 `ProcessCollection` — separate from the system sample

Process enumeration is the expensive part of a tick (hundreds of processes on a
developed desktop), so it runs on its own 5 s cadence and never inflates the 1 s
metric contract or the 24 h store.

```text
ProcessCollection {
  captured_at_ms, process_count, observed_count, denied_count,
  memory: SystemMemoryBreakdown?, error?, processes: [ProcessEntry ≤ 512]
}
ProcessEntry {
  pid, started_at_ms,                 // creation time; PID alone is not identity
  name, status (running|access_denied|exited|unknown),
  access (complete|partial|denied), access_note?,
  cpu_one_core_pct?, cpu_total_pct?,  // normalized deltas; null, never zero, when unreadable
  working_set_bytes?, private_committed_bytes?,
  source, history: [ProcessHistoryPoint ≤ 12]
}
ProcessDashboard { sampled_at_ms, interval_ms, gap_before_ms, processes[], counts,
                   memory?, report: ProcessReport, stats, error? }
```

`captured_at_ms` is wall clock for display; the CPU denominator is the elapsed
wall time between passes, and a backwards counter or non-positive interval yields
`null` rather than a spike. The first pass has no CPU baseline. `cpu_one_core_pct`
is `Δ(kernel+user) / elapsed × 100`; `cpu_total_pct` divides that by the logical
processor count. Values above 100% of one core are valid.

Windows terminology is deliberate. `working_set_bytes` is
`PROCESS_MEMORY_COUNTERS_EX.WorkingSetSize` — resident physical pages.
`private_committed_bytes` is `PrivateUsage` — commit charge, not resident RAM, so
it can exceed physical memory and must not be labelled “private RAM”. A full
`OpenProcess` handle is tried first; `PROCESS_QUERY_LIMITED_INFORMATION` is the
fallback. If neither opens, the row is `access_denied` with null counters, never
zero usage. Optional paths, hashes and signatures are not polled.

`SystemMemoryBreakdown` combines `GlobalMemoryStatusEx` (total/available physical)
and `GetPerformanceInfo` (commit, system cache, kernel paged/nonpaged). Process
working-set sums double-count shared pages; private commit is commit charge;
system cache and kernel pages overlap both. The dashboard says the counters are
**not additive** and does not invent an “unaccounted” remainder. Available
physical already includes standby pages; these APIs do not expose standby or
memory compression separately, so both are reported as unavailable rather than
guessed.

Process data is **corroboration, not proof**. A rule may say “process X grew its
private commit by 40 MiB over 45 s”; it may not say “process X is leaking” or
“process X caused the slowdown”. Snapshots and the short history stay in memory;
Phase 1 does not persist them, so they do not consume the 25 MiB telemetry
budget.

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
  evidence: [Evidence],          // each with metric, observed, unit, threshold, comparator, window_ms, source, note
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
`MAX_CHART_POINTS = 180` buckets over the observed span, so the UI never receives
86 400 rows. Migration 1 currently creates only `schema_meta`, `metric_sample`
and `setting`: there are no interventions in this increment, so the `intervention`
and `grant` shapes above remain reserved for Phase 3 and are not created. When
implemented, audit rows are append-only and hash-chained (each `hash` covers the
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
- No per-tick allocation beyond the sample, the store queue entry and the window
  slices; the queue drops the oldest entry rather than blocking the sampler.
- The dashboard rerenders at 2 s, not on every 1 s sample. The sampler still
  measures its own tick cost and publishes p50/p95/peak, and the store publishes
  flush cost, queue depth and drops; a budget breach is visible, not hidden.

---

## 6. Persistence and retention

- **Engine:** SQLite via `rusqlite` 0.41 with `bundled` (MIT; SQLite public
  domain). WAL, `synchronous=NORMAL` for metric rows (losing ≤ 15 s of metrics
  after a power cut is acceptable), `PRAGMA integrity_check` on open.
- **Writer:** one dedicated `doctor-store` thread owns the only write
  connection. The sampler calls a non-blocking observer; a bounded queue
  (capacity 64) drops the **oldest pending** sample when full, increments a
  counter, and never backpressures the sampler. The store thread flushes 32
  samples or 15 s, whichever comes first, in one transaction.
- **Read path:** the writer publishes a cached snapshot (history, rows, size,
  queue, drops, flush cost); the UI command clones it. There is intentionally
  **no second SQLite connection and no database call on the UI thread**. WAL
  remains available for external readers and tests.
- **Retention (metrics only):** every 5 minutes delete
  `captured_at_ms < now − 24 h`, then enforce a hard 120 000-row cap oldest-first.
  The time window is the product promise; the row cap is the guarantee. The
  newest row is never deleted.
- **Session retention:** at most 12 investigation summaries, 30-day metadata
  retention, pruned on session writes and startup. A summary is one bounded JSON
  document; raw observations are never persisted. Corrupt or unknown-version
  documents are skipped and counted rather than failing the load.
- **Storage ceiling:** SQLite’s per-connection `max_page_count` is set from a
  64 MiB budget. This is a hard stop, not a cleanup policy. Hitting it pauses
  writes and surfaces `history paused: <reason>`; the UI and rules keep running
  from the in-memory ring, and the writer retries every 60 s. Nothing is deleted
  to make room.
- **Corruption:** on `integrity_check` failure, rename the main file and its
  `-wal`/`-shm` companions to `metrics.corrupt-<timestamp>.db`, start a fresh
  database, and report the preserved path. Never silently delete user data.
- **Migration:** forward-only schema 2 inside a transaction, with
  `schema_meta.version`; a newer database refuses to open. A new database is
  created directly at v2. A v1 database is copied row-by-row through the core
  type, the old table is dropped, and the file is vacuumed once. The schema and
  version are read before switching journal mode, so a newer file is not
  rewritten.
- **Shutdown:** stop the sampler → drain the queue in batches → checkpoint WAL
  (`TRUNCATE`) → close. A write failure at shutdown is reported, not hidden.
- **Location:** `%LOCALAPPDATA%\SystemDoctor\metrics.db` (macOS:
  `~/Library/Application Support/SystemDoctor`, Linux:
  `$XDG_DATA_HOME/SystemDoctor`).
- **Notification state:** separate `notifications.json` in the same directory,
  not SQLite. It holds settings, wall timestamps, active keys and at most 32
  decisions; it does not consume the telemetry budget and is absent until a
  decision is written. It is a direct bounded small-file write, not an atomic
  replace; the normal restart path is tested, and a crash during the write can
  reset policy state (documented limitation).

**Schema v3 (Phase 3C, 2026-11-03):** migration 3 adds
`investigation_session(id TEXT PRIMARY KEY, started_at_ms INTEGER NOT NULL,`
`updated_at_ms INTEGER NOT NULL, doc_json TEXT NOT NULL)`. It stores one bounded
session summary per row, not observations. The current schema version is 3.
Existing v2 metric storage and its measurements are unchanged.

**Measured storage (2026-10-27, schema v2):** a 24 h fill at 1 Hz with 12 logical
cores and six volumes is **20,156,416 B (19.22 MiB)** after checkpoint —
**233.29 B/row** — against the **25 MiB/day** target. The encoded payload is
141 B/row; table pages are 216.18 B/row and the time index 16.83 B/row. The
pre-checkpoint 24 h state was 19,636,224 B main plus 4,152,992 B WAL = 23,789,216
B (22.69 MiB); after checkpoint the main file is 20,156,416 B and the WAL is 0.
Those two states must not be added: the final main file already contains the
520,192 B of pages the checkpoint moved out of the WAL, and the invalid
24,309,408 B sum has 1.82 MiB headroom but describes no observed state. Real
headroom is **2.31 MiB pre-checkpoint** and **5.78 MiB post-checkpoint**. Three
independent fills produced byte-identical files. A real 1,534-row, two-volume
database measured 165.5 B/row (~14.3 MB/day); the six-volume fill is the
conservative case. `-shm` is a transient index and is excluded from the budget.

The v1 shape stored the whole sample as JSON (606 B average) and cost
**742 B/row / 52–64 MB/day**; the profiling evidence and per-field split are in
[`docs/PROGRESS.md`](docs/PROGRESS.md) §3.4. Schema v2 adds no compression and no
rollups: percentages are typed columns, per-core readings are a fixed-point
`u16` blob (0.01 % resolution), volume identity is a revisioned dimension table,
and exact byte counters and disk readings are varints. Atomicity, 24 h retention,
the 120 k row cap and the 64 MiB page cap are unchanged.

Why raw samples and no rollups in Phase 1: D3 asked for raw history first. The
measured schema now fits 24 h at the default 1 s cadence without lowering
fidelity. The schema still leaves room for a `metric_minute` table, but no rollup
is required for the target.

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
3. **From where** — collector and API (`sysinfo` counter, PDH, registry). The
   contract has a source field, but the current findings do not yet populate it;
   that is why criterion 12 is partial.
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
 && finding.confidence == high
 && finding has evidence, a source, limitations and a recommendation
 && report is current (<= 3 intervals, at least 5 s)
 && state.enabled && permission granted && !snoozed
 && key not active
 && now_monotonic - state.last_notified[rule_id] >= 30 min
 && deliveries_in_last_hour + batch < 5
```

- Eligibility is strict: a critical finding with missing evidence, a missing
  source, no limitations, no supported investigation path, low/medium confidence
  or a stale report produces an explicit suppression decision and no toast.
  Capacity is a direct measurement, so it does not need a trend window; CPU and
  memory still need the normal contiguous-evidence floor. `warming_up` reports
  never qualify.
- Dedupe key is `rule_id` plus the affected object (e.g. volume), not the message
  text. A finding that stays critical does not re-toast until it resolves; then
  the per-rule cooldown still applies.
- At most 5 notifications per rolling hour, globally. Runtime ages use the
  monotonic clock; the bounded state file stores wall timestamps, active keys and
  the last 32 decisions. A restart therefore cannot reset the allowance or forget
  an active finding. A backward wall clock suppresses rather than bypasses.
- The policy lives in `doctor-core` and has no Tauri/OS dependency. The sampler
  hands each report to a `try_send` queue of capacity one; a separate
  `doctor-notifications` thread evaluates and submits. A full queue drops only a
  report snapshot (the next report is complete), and never blocks a sampler.
- `tauri-plugin-notification` is the delivery boundary. Permission is checked at
  startup; denied/unavailable is an explicit decision. The requested sound is
  `silent`, verified in the Windows toast XML. `submitted_to_windows` means the
  builder accepted the request, not that a banner was displayed; the dashboard
  and record say "display not confirmed". A delivery error becomes
  `DeliveryFailed` and marks the finding active to prevent retry storms.
- Snooze is an app-local preference (15 min / 1 h / 4 h, plus Resume) in
  `notifications.json`. Monitoring and diagnosis continue while snoozed. It does
  not use the action/consent pipeline because it changes no system or third-party
  state, and it never consumes the 25 MiB telemetry budget.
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

### 8.1 Storage Investigator (Phase 2A)

Storage analysis is a separate, user-initiated job, not part of the 1 s sampler.
The React panel is mounted only while opened. `start_storage_scan` validates an
absolute local directory (network/UNC/reparse-point roots are refused), starts one
named worker thread, and returns the initial status; later calls poll a bounded
snapshot and can set the atomic cancel flag. Closing the dashboard cancels the
scan; Quit joins it before the store closes. Results live in memory only and are
discarded on restart; no filesystem inventory enters the telemetry database.

The walker opens each directory with `FILE_FLAG_OPEN_REPARSE_POINT |
FILE_FLAG_OPEN_NO_RECALL` and enumerates it through that handle, so junctions are
read as links and never entered. Directory cycles are also rejected by file ID.
Entries carrying reparse/recall/offline attributes are skipped and counted;
cloud placeholders are never hydrated. File contents are never opened, so there
is no hashing or content read. Hard links are deduplicated by file ID; logical
length and directory-entry allocation are accumulated separately. Inaccessible
and vanished directories set `complete = false` and produce an explicit partial
result.

Phase 2B made the hot path scale without weakening those rules. The scanner no
longer calls the wall clock or builds a path string per entry, all retained
lists are bounded top-N heaps rather than re-sorted vectors, link IDs use a
compact open-addressed set (8 B/slot), directory buffers are recycled, and the
former 200,000-entry per-directory cap is gone so one large folder cannot turn a
complete volume into a partial one. Work is bounded by 8,000,000 entries, 15
minutes (checked during the walk) and depth 256, with 4,000,000 tracked link
IDs. Retained output is still 512 folders, 200 files, 100 candidates and 20
issues; progress is published at most every 250 ms and the UI polls every 600 ms
only while a scan runs. The scanner reports an explicit termination reason
(`completed`, `cancelled`, `entry_limit`, `duration_limit`, `depth_limit`,
`failed`); `complete` additionally requires no unreadable or vanished folders
and no link-tracking limit. An incomplete scan is labelled partial everywhere
and is never reconciled to volume-used bytes as if it were a full inventory.

Classification uses names plus project markers or environment files (for
example `package.json`, `Cargo.toml`, `pyvenv.cfg`), never names alone; Docker
data is labelled protected, and archives/installers are "needs review", never
safe to delete. Phase 2A/2B has no deletion, move, prune or elevation path;
Phase 2C adds only the separate allowlisted quarantine move described in §8.3.

### 8.2 Cleanup plans (Phase 2B)

The plan is a deterministic review document, not an action. `doctor-core`
builds schema v1 from the scanned candidates: selected paths only, nested
candidates counted once at the shallowest selected path, exclusions, evidence,
confidence, risk, consequences, regeneration effort, limitations, a reclaim
range (`low` is zero when coverage or hard-link accounting is uncertain) and
bounded revalidation records. The JSON has `deny_unknown_fields`, a size cap,
path validation, duplicate/nesting checks and a seven-day staleness warning; it
contains no command or executable instruction. The Tauri shell writes it only to
the app-local `plans/` directory using a same-directory temporary file, flush,
`sync_all` and rename, and it is never uploaded. Revalidation is bounded to 50
candidates and 45 s per request; a directory is re-walked with a 500,000-entry /
5 s budget, and a file candidate is checked by metadata only. The dashboard can
filter, select, exclude, preview, revalidate, validate imported JSON and export;
it has no Delete, Execute, Clean Now or automatic-remediation control.Real-machine Phase 2B result: the warm release app scan of `C:\` finished in
**398.4 s** (2,664,079 files / 1,479,494 folders), with no entry, link or
 duration cap and an explicitly partial 590 unreadable folders; tree-private
 memory was 262.29 MB p95 / 283.34 MB max and CPU 54.29% of one core. The Phase 2A
 baseline was a 27.16 s `C:\Windows` scan (220,731 files / 203,366 folders,
64,263 hard links deduplicated, 51 unreadable folders) and a whole-volume `C:\`
scan that hit the 4 M-entry cap after 466.6 s at 317.3 MB private max. A cold 2B
example took 613.9 s, so the before/after comparison is cache-sensitive and is
reported rather than averaged. Full evidence: `docs/PROGRESS.md` top section.

### 8.3 Reversible cleanup execution (Phase 2C)

Phase 2C adds exactly one filesystem action: moving an allowlisted, evidence-
corroborated development artifact into an app-owned same-volume quarantine. It
is not a deletion path, a generic recursive remover, or a background job.

`doctor-core::cleanup` owns every policy decision. Only `rust_target` and
`node_modules` candidates are eligible. The candidate must have passed the
scanner's `LikelyRegenerable` classification with non-low confidence, must not
require manual review, must have complete subtree and hard-link evidence, must
have a captured file identity, and must have a sibling regular `Cargo.toml` or
`package.json` marker. The folder name alone never authorizes anything. The
platform adapter additionally observes existence, directory type, delete
access, reparse state on the candidate and every ancestor, the scan-root
containment after canonicalisation, remote-volume state, the marker's own
regular/reparse state, and same-volume recovery support. AppData, Documents,
Downloads, Windows, Program Files, Git metadata and the other protected shell
locations are rejected even when a matching marker exists.

A preview is short-lived and in-memory only: a fresh ID, a 120 s lifetime, the
selected candidates and their re-observations. It cannot be exported, imported
or redeemed after another preview; an exported review plan has no code path
into the executor. Execution additionally requires `confirmed = true` in the
same request. Immediately before **each** target, the worker re-runs
`inspect_target` and `evaluate_cleanup_target`; identity, size class, marker,
reparse state, lock state and recovery support are checked again. The candidate
is opened with `DELETE` access, `FILE_SHARE_READ | FILE_SHARE_WRITE` (no delete
sharing), `FILE_FLAG_OPEN_REPARSE_POINT` and `FILE_FLAG_OPEN_NO_RECALL`; its
volume serial and file ID must match the scan. The **handle** is renamed with
`SetFileInformationByHandle(FileRenameInfo)`, so replacing the path after
validation cannot redirect the move. The quarantine destination is
`quarantine/<operation-id>/<index>-<name>` under app-local state, is created on
the same volume, must not already exist, and is verified by identity after the
move. There is no overwrite, no forced delete, no elevation and no process
termination.

One operation runs at a time on a named worker thread. Cancellation is an atomic
flag checked before each target; already-running Windows filesystem work is not
claimed to be interruptible. The operation stops at the first failed preflight
or move, marks later targets `not_attempted`, and keeps earlier verified moves
recoverable. The dashboard polls the bounded snapshot only while an operation is
active. Closing the dashboard invalidates the in-memory preview and requests
cancellation before the next target; Quit joins the worker before the store
closes. Restore is a separate confirmed request: it accepts only a `moved` target, re-verifies the quarantine
handle identity, refuses an existing original path, and performs the reverse
handle rename. Restoring one target does not overwrite anything.

The audit journal is local `cleanup-journal.json` (schema v1, 50 operations and
2 MiB limits). It is written before a move starts and after every outcome via a
same-directory temporary file, flush, `sync_all` and rename; the previous file
survives a failed replacement. A damaged or unreadable journal blocks cleanup
instead of silently resetting it. On startup, a target left `moving` is resolved
only if the quarantine entry can be identity-verified; otherwise the original
path or the absence of both is recorded explicitly. The UI calls the result
"moved to quarantine", never "deleted", and the preview states that space is
not reclaimed until the quarantine is emptied; v1 has no purge or permanent-
delete control.

### 8.4 Quarantine inventory and recovery proof (Phase 2D)

Phase 2D adds no second filesystem action. `quarantine_inventory` reads the
schema-v1 journal and observes each referenced quarantine entry from metadata
only: it never recurses into the entry and never reads file contents. It records
existence, accessibility, directory type, reparse state, file identity, whether
the original path exists, and whether that path carries the journal's identity.
`classify_quarantine_target` turns that into `captured`, `restored`, `missing`,
`inconsistent` or `uncertain`, plus a detail sentence and `can_restore` only when
a restore would not overwrite anything. The classification is conservative: a
recreated original path with a different identity is not called restored, and a
journal entry whose quarantine identity cannot be verified is not called
recoverable. Unknown entries found on disk are counted, not adopted into the
journal. Output is sorted by capture time and bounded by the 50-operation
journal; the Cleanup panel renders status, path, size and age and restores an
inventory item through the same confirmed command as an operation target.

Redeeming a preview is bound to the preview id, the scan root and the scan's
finish timestamp, and consumes the preview under the service lock. Expiry has its
own `PreviewExpired` reason. Restore is a single synchronous, confirmed,
identity-checked handle rename with a `restoring` guard: a second restore is
refused, execution is refused while a restore runs, and the journal is written to
`restoring` before the rename so an interruption is explainable. A new scan and
dashboard close/Quit invalidate the in-memory preview.

The `purge` module in `doctor-core` is a versioned contract for the irreversible
follow-up the quarantine eventually needs, but it is not exposed: no platform
adapter, Tauri command or UI control calls it. It accepts only freshly verified
`captured` entries, converts anything ambiguous into a visible blocked item,
requires a fresh one-shot consent-bound preview, writes a bounded audit record,
never promotes an interrupted attempt to success, and reports cancellation as
partial truthfully. Reading the module is not authorization to run it.

Recovery is now proven by killing the real process. `scripts/crash-cleanup.ps1`
builds with the `cleanup-faults` test hook, drives disposable fixtures through
the shipped UI, terminates the process at four deterministic points (before and
after the quarantine rename, before and after the restore rename), restarts it,
and verifies the journal, filesystem and inventory. All four reconcile as
documented in `PROGRESS.md`.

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

The first app-owned setting remains **notification snooze** — pause critical
notifications for a bounded duration, with local persistence, one-shot consent
and an immediate resume. It changes no OS state and requires no elevation.

Phase 2C adds a second, deliberately separate write path: the reversible
quarantine move in §8.3. It is not the Phase 3 remediation catalogue and does not
use `doctor-elevate`. Its action allowlist is two directory kinds, its consent is
a fresh in-memory preview plus a per-request confirmation, and its only
filesystem operation is a verified same-volume handle rename. The generic
planner/executor pipeline above remains the target for Phase 3 actions; the
cleanup executor is intentionally smaller and fails closed.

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

- Polling, not pushed events: the UI calls one snapshot command with one request
  in flight. Presentation runs at **2 s** while sampling stays at the user's
  1–5 s cadence; a full React render on every 1 s tick was measurable overhead.
  It pauses entirely when the window is hidden. If payloads grow (process lists),
  switch to coalesced events with a sequence number — the contract already
  carries `seq`.
- Rendering budget is a product constraint, measured (§13). The Phase 1 prototype
  proved the point: infinite animation + per-update transitions cost 10× the
  sampler. Rules: no infinite animations, no transitions on data visualisation,
  no SVG filters/masks/backdrop-filter, no layout animation.
- Charts come from ≤ 180 downsampled points, bucketed by the **observed span**
  rather than the 24 h retention window; the full history is a query, not a
  payload. The UI reads the writer's cached snapshot, never SQLite directly.
- The window is destroyed on close. Reopening rebuilds from the store in well
  under a second of data work; first paint is WebView2's cost, measured and
  reported.
- Notifications are critical-only via the policy in §7.4; the dashboard shows the
  same findings with full evidence, plus a "why wasn't I notified?" decision log.
  The panel labels delivery as submitted to Windows, not seen, and exposes
  permission, snooze, the 30-minute/5-per-hour policy and recent suppression
  reasons. It is mounted with the dashboard (and therefore dies with it); no
  notification state keeps WebView2 alive.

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
| Logical process writes | `Win32_Process.WriteTransferCount` delta of the tree; **not physical disk writes** | < 250 MB/day at 1 s | same run |
| Store flush | wall time of one 15 s batch | < 20 ms | traced + test |
| Notification policy | one report evaluation on the notifier thread | < 5 ms; bounded queue; no sampler work | `NotificationDashboard` counters |
| DB size | file + WAL | < 25 MB/day, cap 120 k rows | retention test + query |
| Sampling overhead | tick p50/p95/p99, duty cycle, wakeups/min | p95 < 5 ms; duty < 1 % of one core | `SamplerStats` + bench |
| Process pass | wall time of one 5 s Win32 enumeration + memory read | p95 < 50 ms; ≤ 1 % duty; no UI-thread work | `ProcessSamplerStats` + release probe |
| Storage scan | on-demand, user-started, cancellable; idle cost must stay zero | report CPU/memory; never part of background budgets | `scripts/measure-storage.ps1` |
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

**Storage/gap measurement (2026-10-27, final release build):** background over
605.9 s with the window destroyed: **0.036 % of one core / 0.003 % of total**,
**12.40 MB private p95**, zero WebView2 processes, 4 → 626 samples, reopen 647 ms.
Foreground over six 121 s runs at 2 s presentation: **1.869 % median** (1.640–2.138 %),
all under 3 %, tree private 197.7–213.7 MB. The previous 2 s baseline was 1.703 %
median / 193.2 MB max; the **+0.166 pp and 4.5–20.5 MB higher memory ranges are
recorded regressions**, not averaged away. Store batches: **356–361 µs p50 / 468–598 µs p95**
for 32 rows; the app observed 2.741 ms average / 3.296 ms peak per flush in the
instrumented lifecycle run. History is **233.29 B/row → 19.22 MiB per 24 h**
(22.69 MiB with WAL), inside the 25 MiB target. Logical process writes were
782,800 B over 605.9 s (~111.6 MB/day); these are process I/O counters, not a
physical SSD-write measurement.

**Process investigation measurement (2026-10-27, process build):** background over
303.3 s with the process sampler running: **0.294 % of one core / 0.0245 % of
total**, **13.47 MB private p95**, 0 WebView2, 321 new system samples, 8 process
rows rendered. A release probe originally measured a **10.7 ms median process
pass** over 20 passes, with **p95 62.8 ms** from one cold transient; that result
is preserved in §17.5 and was superseded, not deleted.

**Foreground efficiency measurement (2026-10-28, final release build):**
background over **302.6 s**: **0.289 % one core / 0.0241 % total**, **11.58 MB
private p95**, 0 WebView2, main DB file unchanged at 528,384 B, WAL 391,432 B.
Process collection over **120 release passes with process churn**: p50 11.68 ms,
**p95 18.06 ms**, p99 20.78 ms, max 27.41 ms; enumeration is the dominant stage
(p95 13.70 ms), open 1.53 ms, CPU 0.46 ms, memory 0.94 ms. Foreground over two
matched 120 s runs: **2.137 % one core / 0.1781 % total** with the panel collapsed
and **2.035 % / 0.1696 %** with it open, both under 3 %. Tree private p95 is
**200.77 MB collapsed** and **279.67 MB open**, versus 235–270 MB when the panel
was always mounted. The panel is now conditionally mounted behind a compact live
summary; opening it on demand is the remaining memory trade-off, and no
foreground memory gate was invented. Startup across six launches: window
416–632 ms, tray-ready 341–491 ms, first data 1,548–1,760 ms. One data-ready miss
against a hypothetical 1.5 s target is reported as an observation; the recorded
startup-to-tray target passes and was not changed. Full evidence:
[`docs/PROGRESS.md`](docs/PROGRESS.md) §3.6.

**Acceptance measurement (2026-10-28, final production build):** background over
**615.9 s**: **0.289 % one core / 0.0241 % total**, **12.54 MB private p95**,
0 WebView2, 627 samples, 0 drops, 126 process passes (one 488 ms peak, last
11.2 ms). SQLite ended at main 864,256 B + WAL 1,062,992 B + SHM 32,768 B; the
25 MiB budget is main + WAL and is unchanged. Clean lifecycle rerun: close
387–497 ms, Quit 542 ms, 0 survivors; native tray 5/5. Full evidence:
[`docs/PROGRESS.md`](docs/PROGRESS.md) §3.7.

**Notification measurement (2026-10-29, final production build with the
notification thread):** background over **606.0 s**: **0.441 % one core /
0.0367 % total**, **12.08 MB private p95**, 0 WebView2, 620 system samples and
620 notification evaluations, **last policy evaluation 1 µs / peak 23 µs**,
**queue capacity 1 / 0 dropped reports**, 0 decisions and 0 submissions because
no critical finding occurred. Process collection: 124 passes, last 10.39 ms,
peak 27.07 ms. SQLite: main unchanged at 864,256 B, WAL 885,832 B, SHM 32,768 B
(main + WAL 1,750,088 B); the notification state file was not created because no
decision was written. The pre-checkpoint 1,428.8 B/sample is a WAL state, not a
24 h projection; the established post-checkpoint 233.29 B/row / 19.22 MiB/day
budget is unchanged. Logical process writes were 994,992 B / 606 s (~141.9 MB/day,
not physical SSD writes). Six-launch startup: window 415–506 ms, first data
1,533–1,766 ms (median 1,547), `notifications_ready` 53.4–57.6 ms (about +0.5 ms
after the store). One endurance first launch took 998 ms to show the window; it
is retained as an outlier within the 1.5 s target, not averaged away. Native tray
Open/Quit passed: reopen 58 ms, Quit 650 ms, exit 0, 0 WebView2 survivors. Full
evidence: [`docs/PROGRESS.md`](docs/PROGRESS.md) §3.8.

---

**Foreground cleanup memory (2026-10-30, release build, three runs plus a six-cycle
probe):** the host Rust process never exceeded **12.0 MB private** and the JS heap
stayed at **2.2–4.3 MB** over 295–668 DOM nodes. The 482–568 MB Phase 2C peak is
confined to WebView2's **GPU process** (102–115 MB at dashboard idle, 239–246 MB
after a cleanup preview, 495–528 MB on the second full cycle, then a 414–441 MB
plateau across cycles 3–6). Closing the dashboard released every WebView2 child
(tree back to 11.4–12.6 MB). No per-cycle growth was observed, so this is recorded
as a software-rasteriser high-water mark and an environmental outlier, not an
app-side leak. All interactive stages require the DevTools port, so a CDP
contribution cannot be excluded; that limitation is published with the numbers.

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
`cargo test`, `npm run build`, plus an assertion that `dist/index.html` exists.
The workflow is [`.github/workflows/ci.yml`](.github/workflows/ci.yml). A hosted
run is still pending; local equivalents pass. macOS/Linux are added when their
adapters exist, not before.

---

## 15. Risk register

| # | Risk | Impact | Mitigation | Gate |
|---|---|---|---|---|
| 1 | WebView2 does not release memory when the window is destroyed | Background budget missed | **Measured release in 402–771 ms (avg 444), zero processes.** Re-check after any Tauri/WebView2 upgrade | Phase 1 budget test |
| 2 | Tauri tray/event-loop bugs on Windows | No background mode | Pin current Tauri + tray-icon; test close/reopen/quit 20×; allow explicit Quit path | Phase 1 lifecycle test |
| 3 | SQLite writes cause I/O spikes on low-end machines | Perceived slowdown, SSD wear | Batch 15 s, WAL; measured ~111.6 MB logical writes/day and **19.22 MiB DB/day (22.69 MiB with WAL)**, inside the 25 MiB target. 64 MiB page cap remains the hard bound | Phase 1 measurement (pass) |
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
| D3 | Raw 24 h samples first, subject to measured storage, retention and write overhead. Storage-pressure behaviour is specified in §6. | **Approved and met.** Schema v2 keeps raw 1 Hz history at 19.22 MiB/day; rollups are not required. |
| D4 | First remediation is **not** startup management. It is an application-owned, harmless, reversible setting (`settings.snooze_notifications`) that exercises the full pipeline. Startup management moves later with its own safeguards. | **Approved and revised.** See §10, SAFETY.md §7, ROADMAP Phase 3. |
| D7 | Initialise git and commit Phase 0 before product code changes. `.gitignore` covers generated artifacts, secrets and local diagnostic data. | **Approved.** Done before spike code. |

### 16.2 Approved after the lifecycle-spike review (2026-10-26)

**D2 — Dashboard direction.** Should Phase 1 extend the current dashboard's
visual system — the three-column layout, near-black/cyan palette, typography and
hand-written CSS — rather than commission a replacement design?

**Approved: extend it.** The history and engine surfaces were added to the same
components; no redesign. A redesign would change component structure without
improving the data contracts.

**D5 — Notification defaults.** Critical-only notifications enabled by default,
no sound, a 30-minute per-rule cooldown, a global cap of five per hour, and quiet
hours off until configured?

**Approved as written and implemented.** The Rust policy, per-rule cooldown,
global five-per-hour limit, silent local delivery, snooze and decision log are in
§7.4; the actual Windows toast was accepted and retained in Action Center
history. Warnings and info remain dashboard-only; visible banner confirmation
remains a manual OS acceptance item.

**D6 — Autostart.** Off by default and offered only as an explicit opt-in in
Phase 2, starting in the tray without a window?

**Approved as written.** No autostart code exists yet; the tray process is
launched manually. Registering without a user decision remains forbidden.

Two implementation decisions were made because they are reversible and forced by
the targets, and are recorded rather than hidden: the tray-resident single
process (§2) and moving the `sysinfo` collector out of `doctor-core` into
`doctor-platform` (§3). Both are now implemented.

---

## 17. Phase 1 scope (lifecycle, storage, gaps, process investigation and notifications done; remainder awaiting authorisation)

Status:

1. **Tray-resident lifecycle — done.** Close destroys the window, sampling
   continues, Quit stops cleanly; single instance.
2. **Adaptive 1–5 s sampling and gap-aware windows — partial.** Configurable
   sampling and gap-aware rule windows exist and every sample carries its
   requested interval and explicit gap. There is still no adaptive policy.
3. **SQLite 24 h history — done.** Typed schema v2, retention, restart recovery,
   hard caps, corruption recovery and a chart fed by the writer snapshot.
4. **Process investigation — done.** Top CPU/memory, working set, private commit,
   access state and a bounded history at a separate 5 s cadence (§17.5).
5. **Rules — done for the current five.** Three OS-wide rules and two process
   rules split windows at gaps, carry `limitations` and sources, and report
   `warming_up` instead of healthy on insufficient evidence. No root-cause claim.
6. **Notifications — implemented, acceptance partial.** D5 policy in Rust,
   bounded decision log, local snooze and silent Windows submission; crash-safe
   persistence and remaining delivery limitations are in
   [`docs/PROGRESS.md`](docs/PROGRESS.md) §3.9.
7. **Measured background budgets — done** for the process build (§17.5).
8. **Tests and CI — local pass, hosted run pending.** The Windows workflow is
   committed; no GitHub run has executed yet. Current local results are in
   [`docs/PROGRESS.md`](docs/PROGRESS.md) §3.9.

Explicitly **not** in Phase 1: security auditing, any write action, elevation,
autostart, GPU/thermal sensors, macOS/Linux.

### 17.1 Implementation order

Each step ends with a measurement or a test, not a demo.

1. **Lifecycle spike** — **done (§17.2).**
2. **Store** — **done.** Migration 1, writer thread, batching, retention,
   restart, corruption recovery, hard caps (§17.3).
3. **Platform crate** — **done.** The collector moved, contract tests run against
   real counters.
4. **Process investigation** — **done.** 5 s independent sampler; measured
   process-pass cost and background delta in §17.5.
5. **Rules** — **done for the current five.** Process growth and sustained CPU
   are separate `Info` candidates with sources and limitations.
6. **Notifications** — **done.** Policy with an injected clock, bounded state,
   decision log and real Windows toast acceptance (§3.8).
7. **Dashboard** — process panel, tray controls, source labels and full evidence
   are wired. Foreground tree memory is the open regression.
8. **Evidence of cost** — Windows CI, longer soak and a memory follow-up.

Remaining risks include the **on-demand Memory Investigator cost**
(252.6–260.9 MB), the unexplained 10.1 s teardown/488 ms process tail, real
release notification delivery and visible-banner acceptance, and hosted CI.
Installed-path synthetic notification attribution was confirmed under the app ID,
not visual delivery. CPU headroom is intact; the earlier 606 s notification run
measured 0.441 % of one core and 12.08 MB.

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

### 17.3 Store/platform result (v1 baseline, verified; size superseded by §17.4)

| Measurement | Result |
|---|---|
| 20-cycle soak with store | 20/20; close 343–433 ms; reopen 446–654 ms; quit 531 ms, exit 0 |
| Background, final build, 604.0 s | 0.103 % one core / 0.0086 % total; 11.24 MB; 0 WebView2 |
| Process writes | 1.10 MB / 604.0 s (~157 MB/day) |
| DB after checkpoint | 462 848 B for 624 rows (~742 B/row) — v1 |
| Projected 24 h DB at 1 s | ~64.1 MB (benchmark: 52.6 MB) vs 25 MB target — v1 miss, fixed in §17.4 |
| Store flush | 243 µs p50 / 441 µs p95 standalone; 848 µs avg / 1.38 ms peak in app |
| Queue | 64 slots; observed 10 pending; 0 dropped; 0 clock rejects |
| Foreground, 2 s presentation | 1.688–1.716 % tree CPU; all pass |
| Foreground, 1 s presentation | 1.881–1.882 % tree CPU; all pass |

Tests cover migrations, restart/sequence continuity, retention boundary, row and
page caps, storage-full pause, corruption preservation, unavailable paths,
shutdown flush, queue saturation, backwards clocks, gaps, concurrent reads and
chart bucketing. Full evidence: [`docs/PROGRESS.md`](docs/PROGRESS.md) §3.3.

### 17.4 Storage/gap result (verified)

| Measurement | Result |
|---|---|
| 24 h fill, 1 Hz, 12 cores, six volumes | **20,156,416 B / 86,400 rows** (233.29 B/row), byte-identical over three fills |
| Pre-checkpoint main + WAL at 24 h | 19,636,224 + 4,152,992 = **23,789,216 B (22.69 MiB)** |
| Post-checkpoint main | **20,156,416 B**, WAL 0 |
| Payload | 141 B/row; table pages 216.18 B/row; index 16.83 B/row |
| 20-cycle lifecycle | **20/20**; close 402–771 ms (avg 444); reopen 615–654 ms (avg 634); Quit 533 ms, exit 0 |
| Background, 605.9 s | **0.036 % one core / 0.003 % total**; 12.40 MB private p95; 0 WebView2; 4 → 626 samples; reopen 647 ms |
| Foreground, six 121 s runs | **1.869 % median** one core, 1.640–2.138 %; tree private 197.7–213.7 MB |
| Store flush | 356–361 µs p50 / 468–598 µs p95 standalone; 2.741 ms avg / 3.296 ms peak in app |
| Queue | 64 slots; 10 pending observed; 0 dropped; 0 clock rejects |
| Gap tests | five-minute gap, explicit gap, backwards clock, interval change, direct disk finding |

The storage gate passes without a budget change, and the v1→v2 migration restored
all 624 rows. The foreground median is **+0.166 pp above the prior 2 s baseline**
and tree private memory ranges are **4.5–20.5 MB higher**; all runs remain under
the 3 % CPU budget, but both increases are published. Full evidence:
[`docs/PROGRESS.md`](docs/PROGRESS.md) §3.4.

### 17.5 Process investigation result (2026-10-27 baseline; superseded by §17.6)

| Measurement | Result |
|---|---|
| Process adapter | native Win32; 5 s independent cadence; 512-row/12-point bounds |
| Real process rows | 354–359 enumerated, 185–201 readable, 157–158 protected; 8 shown / 12–14 tracked |
| Process pass (original release probe, 20 passes) | **10.7 ms median**; **p95 62.8 ms** from one cold transient; preserved as history |
| Process pass (final probe, 120 passes with churn) | **11.68 ms p50 / 18.06 ms p95 / 20.78 ms p99 / 27.41 ms max** — target met |
| App-observed pass | 9.20–11.15 ms last; no UI-thread collection |
| Background, 303.3 s (process build) | **0.294 % one core / 0.0245 % total**; **13.47 MB private p95**; 0 WebView2 |
| Background, 302.6 s (final build) | **0.289 % one core / 0.0241 % total**; **11.58 MB private p95**; 0 WebView2 |
| Foreground, 120 s final | **2.137 % / 200.77 MB p95** panel collapsed; **2.035 % / 279.67 MB** open; all under 3 % CPU |
| Foreground tree memory | Default **200.77 MB**, open **279.67 MB**, versus 235–270 MB always-mounted; no budget rewritten |
| Startup, six launches | Window 416–632 ms; tray-ready 341–491 ms; first data 1,548–1,760 ms |
| Storage effect | process data is memory-only; main file unchanged at 528,384 B, WAL 391,432 B |
| Tests | **89 passed, 0 failed**; clippy/fmt/typecheck/build clean |
| Lifecycle | 20/20; 8 UI rows, 14 tracked; Quit 561 ms/exit 0; no survivors |

The CPU and process-pass p95 targets are met on the final build. The 62.8 ms
value was a cold second-pass transient in a 20-sample run; the 120-pass churn
probe supersedes it while preserving the original result. **Default foreground
tree memory is 195.8 MB**, down from the always-mounted 241.4 MB median; the
explicit investigation view costs 252.6–260.9 MB and has no gate. Full evidence:
[`docs/PROGRESS.md`](docs/PROGRESS.md) §3.6.

### 17.6 Reliability/acceptance result (verified, with recorded misses)

| Measurement | Result |
|---|---|
| Background, 615.9 s, production binary | **0.289 % one core / 0.0241 % total**; **12.54 MB private p95**; 0 WebView2; 627 samples; 0 drops |
| Process passes, production run | 126; last 11.2 ms; **one 488.45 ms peak**; no UI-thread collection |
| Process probes | 16.0 ms p95 / 28.1 ms max with churn; 16.8 ms / 33.0 ms without; one first churn run 321.9 ms p95 (preserved) |
| SQLite at end | main 864,256 B; WAL 1,062,992 B; SHM 32,768 B; main+WAL 1,927,248 B; WAL-only growth 1,062,992 B |
| 24 h projection (fill) | **19.22 MiB main / 22.69 MiB main+WAL**, 2.31 MiB headroom pre-checkpoint; target unchanged |
| Lifecycle | 20/20 twice; clean rerun close 387–497 ms (p95 497), reopen 617–645 ms, Quit 542 ms, 0 survivors. Run 1 had one 10.1 s teardown (113 ms over the 10 s bound), recorded as a miss |
| Native tray | **5/5**; both real menu items clicked; 217–234 ms Quit, exit 0, 0 survivors |
| Production build | `npm run build:release` exit 0; bare release cargo exits 101 with an actionable `compile_error!` |
| CI | Windows workflow committed; local fmt/clippy/89 tests/typecheck/build pass; hosted run pending |

The 25 MiB budget still covers main + WAL; SHM is a transient 32,768 B index and
is reported separately. The 10.1 s teardown is a recorded miss of the 10 s bound;
the 488 ms pass is a max outlier below the p95 position, not a p95 miss. Neither
changed a budget. Full evidence: [`docs/PROGRESS.md`](docs/PROGRESS.md) §3.7.

---

## 18. Phase 2E stabilization (verified 2026-11-01)

Phase 2E changed no write capability. It added a dormant purge prototype and then
denied it at every boundary, hardened the cleanup audit and restore paths, and
rebuilt the acceptance harnesses.

**Boundaries.** `doctor-core::purge` keeps the model, reconciliation and audit
retention, but the policy denies every preview. `doctor-platform` returns a denial
before touching the filesystem and compiles its destructive test source only under
`#[cfg(any())]`. The shell's `require_purge_safety()` refuses both preview and
execution, and the React panel disables and guards its controls. No layer accepts
an exported plan, replay or hand-built token as authorization.

**Audit.** Attempts are retained; a full journal refuses new ones. Unreadable or
corrupt audit history fails closed: inventory, restore and purge are blocked, and
restore is refused for any recorded outcome other than `NotAttempted`.

**Harnesses.** Acceptance fixtures are confined to one authorized root
(`C:\SystemDoctorTestFixtures`) with one exclusive run directory per run, a marker
file, reparse-point refusal and isolated `LOCALAPPDATA`/`WEBVIEW2_USER_DATA_FOLDER`.
Processes are tracked by PID and creation time; WebView2 ownership follows the
launched process's ancestor chain; termination refuses untracked processes. A
self-test proves the refusals. Irreversible purge and the fault-injection crash
harness remain disabled.

**Measured.** Release `system-doctor.exe` 5,491,200 B,
`b1d998c6d542515966cad91b9e5df270cc2c731b4d788f92cad283470540303e`; 236 workspace
tests; 20/20 lifecycle cycles twice; tray reopen 86 ms, quit 220 ms; 605.9 s closed
dashboard at 0.284 % of one core and 11.93 MB private p95; 3 fixture moves and 3
restores with an empty quarantine. Details: `docs/PROGRESS.md` Phase 2E.

---

## 19. Phase 3A — Startup and background investigator (read-only, verified 2026-11-02)

Phase 3A is an on-demand read path. `doctor-platform::startup` owns the inventory
and the process-context lookup; the Tauri command `inspect_startup` takes one
`investigation_snapshot()` from the existing `ProcessMonitorHandle`, runs the
worker on `spawn_blocking`, and registers a cancellation flag that window close
sets. There is no second sampler and no background inventory.

**Inventory.** Registry Run values are read once for HKCU and in both views for
HKLM. StartupApproved values supply enabled/disabled state when their binary
prefix is recognised; everything else is `unknown`. Startup folders contribute
directory entries, not resolved shortcut targets. The service registry supplies
configured Start/Type/ImagePath for Automatic, Manual and Disabled services;
boot/system/driver types are excluded and runtime state is not queried. Scheduled
tasks are read from the TaskCache tree and are explicitly partial evidence.

**Snapshot contract.** The process view carries PID + creation time identity,
CPU share, private commit, working set, access state, path and session. Path and
session are returned only when the process creation time still matches the sampled
identity, so a recycled PID cannot contribute a misleading path. A sample older
than 15 s is stale, and matches are labelled as belonging to that sample. The
collector's 512-row cap and the inventory's 2,048-item/10 s bounds are reported
rather than silently truncating.

**Observations.** Running-entry associations require an unambiguous absolute
`.exe` command and a fresh sample. Sustained CPU and memory-growth findings come
from the existing process rules; private commit at or above 1 GiB is added as a
direct observation, with single-sample and sustained wording kept distinct.
Publisher identity is not inferred. No finding recommends disabling a service.

**Read-only enforcement.** The module performs no registry, service, task,
filesystem or process mutation. A unit test scans its own source for those APIs so
a future edit fails the suite instead of silently widening the surface.

## 20. Phase 3B — Performance impact analysis (read-only, 2026-11-03)

Phase 3B is an analysis layer, not a collector. `doctor-core::performance::analyze`
is a pure function of one process snapshot, one system dashboard snapshot, the
existing process rules and optional cached startup evidence. The Tauri command
`inspect_performance` reads those snapshots under their existing locks and returns
the report; it starts no thread, opens no OS counter, writes no file and performs
no network I/O.

### Inputs and identity

- `PerformanceInput.processes` is the full bounded collector pass.
- `tracked_processes` is the dashboard shortlist with retained history. History is
  merged by `ProcessKey {pid, started_at_ms}`, never by PID alone.
- `system_history` is the existing one-second chart window, capped at 60
  downsampled points for direction only.
- `memory` is the existing `SystemMemoryBreakdown` from the process collector.
- `process_report` is the existing deterministic process rule result.
- `startup` is mapped from the last successful startup inventory; the full startup
  report is cached only in memory and cleared when the dashboard closes.

`StartupContext` contains only item metadata and matched `(pid, creation time)`
keys. `performance_context` in `doctor-platform` does the mapping; the core does
not depend on the platform crate.

### Accounting

The report keeps physical used/available, process working-set sums, private
commit, commit charge/limit, system cache and kernel paged/nonpaged as separate
observations. They are deliberately not additive. `workingSetNotCoveredBytes` is
`used physical - readable working-set sum` only when positive; it is named as
coverage, and the notes explain that shared pages are counted more than once and
that cache/kernel/unreadable processes can account for the remainder.

`PressureLevel` is the maximum of the physical-use band (70/85/92 %) and the
commit-ratio band (75/90/95 %). A pressure finding is emitted only for high
physical use; a high commit ratio gets a separate finding because commit charge is
not resident memory. At moderate physical use with at least ten inaccessible rows,
an Info coverage finding says attribution is incomplete rather than implying a
clean bill of health.

### CPU

Total CPU comes from the existing system sample and history. Per-process CPU is
the existing `GetProcessTimes` delta normalized to one logical core, with the
machine share derived from the logical-core count. Sustained classification reuses
the process-rule thresholds (one core, five points, 20 s, 80 % of points). The
analysis counts sustained, repeated-high and transient processes separately. It
does not sum per-process CPU into a system total, and it never assigns system CPU
to a process that was not observed in the relevant interval. Elevated total CPU
with no sustained lead becomes an explicit unattributed-low-confidence finding.

### Contributors and startup

The contributor list is the union of the top six private-commit and top six
working-set readable rows, deduplicated and capped at 12. Each row carries its
identity, both counters, CPU, share of the readable sums, at most one private
trend, history depth and optional startup item.

Startup associations require an exact executable-path match already established
by the Startup Investigator and a fresh process sample. The core re-checks the
`(pid, started_at_ms)` key. A match is medium confidence only when the sample is
fresh and the entry has one match; stale or multiple matches are low confidence.
A disabled entry is shown but cannot produce a resource-heavy finding. Wording is
"associated" and "does not prove the entry launched it".

### Findings and bounds

Rules cover stale/missing telemetry, unavailable memory accounting, physical
pressure, commit pressure, unsatisfied attribution, rising memory, incomplete
coverage, startup-associated heavy processes and unattributed elevated CPU.
Sustained CPU and private-growth findings are reused from `process_rules` rather
than recomputed. A report contains at most 12 contributors, 20 startup
associations, 12 process history points and 60 system history points. Findings are
sorted by severity, rule id and title, then deduplicated.

The analysis is synchronous and bounded by its inputs. There is no cancellation
callback because there is no long-running operation; closing the dashboard clears
the startup cache and the command has no background lifetime.

## 21. Phase 3C — Slowdown investigation sessions (read-only, 2026-11-03)

Phase 3C is a session layer over the existing samplers, not a second collector.
It has two parts: a pure comparison/state engine in doctor-core::investigation,
and a shell runtime in src-tauri/src/investigation.rs that owns the active
session and persistence.

### Ownership and lifetime

The shell creates one InvestigationService beside the dashboard state. While a
session is active, it receives the already-published system samples through
observe_system and already-published process passes through a ProcessObserver.
No sampler thread, timer or OS counter is added. Closing the dashboard only
drops the webview; the service and the existing samplers remain in the tray
process. Quitting saves an interrupted summary and stops cleanly.

The active window is in memory. On restart, load reads saved summaries, and an
active document left by a crash is rewritten as interrupted with its last known
phase. It cannot resume sampling across process death, and the UI says so.

### Session document and sampling

An observation combines the freshest system sample (one-second cadence) with one
process pass (five-second cadence). A system sample older than 15 s is rejected
rather than borrowed; absent process data is represented as null, not zero. Each
process row carries (pid, started_at_ms), name, CPU, private commit, working set
and accessibility.

The retained process rows per observation are the union of the top CPU,
private-commit and working-set rows, capped at 24. Observations are capped at
512. This bounds memory during a 300 s slowdown without pretending to retain the
full process table.

The engine splits observations at the mark, not by arrival time. Baseline and
slowdown each carry their own start/end, observation count, gaps, available RAM,
physical use, commit bytes/ratio, total CPU, private sum, working sum, appeared
and disappeared identities, and missing-signal flags. Observations after a gap
remain visible; the engine does not bridge a gap to manufacture sustained CPU.

### Comparison and evidence

Window summaries use the observations actually retained. Process deltas join on
(pid, started_at_ms), so a reused PID is not the same process. A process with no
baseline observation is appeared; its baseline stays null. A process absent from
the slowdown is disappeared; this is not evidence that it exited voluntarily.
CPU is normalized to one logical core, with machine share derived from the
logical CPU count.

The comparison does not add private commit, working sets, cache or kernel memory
into physical RAM. It does not sum process CPU into the total. A high total CPU
without a retained process lead is unattributed, not a guessed owner. Disk
activity and hard-fault/paging counters are absent from the existing sample
contract and are listed as missing evidence.

Findings are deterministic and bounded. Each includes severity, confidence,
baseline/slowdown references, metrics, affected identities, limitations and a
safe next step. The vocabulary is observational: increased, appeared,
associated. A process cannot be labelled the cause, malicious, unnecessary or
safe to terminate. Severity and confidence are independently calibrated; a
large delta with sparse or gapped evidence degrades confidence.

### States and bounds

- recording_baseline: minimum 20 s, user mark required, maximum 120 s.
- recording_slowdown: minimum 20 s, maximum 300 s, then automatic completion.
- completed: both windows met the minimum and a comparison exists.
- insufficient: the session ended before the minimum evidence was available.
- interrupted: the app quit or restarted before a clean end.
- expired: the baseline maximum elapsed without a mark.

A second active session is rejected. Commands validate the session id and phase,
and analysis is a bounded pure function of the retained vectors. Cancellation
discards the active window; persistence of a cancelled session is not attempted.

### Persistence and retention

Schema v3 adds investigation_session (id text primary key, started_at_ms,
updated_at_ms, doc_json). The document is written on start, mark, end and
interruption, not per observation. The existing store writer owns the connection,
drains session jobs before metric batches, retries failures, and prunes after a
successful session write. At most 12 summaries and 30 days of metadata are kept.
WAL, the 64 MiB page cap, integrity checking and corrupt-file preservation are
unchanged.

### Verification shape

The pure engine has tests for phase transitions, minimum/maximum bounds,
PID-plus-creation-time identity, appeared/disappeared semantics, missing samples,
gaps, CPU normalization, memory accounting, insufficient evidence, findings and
caps. Store integration covers v2 to v3, round-trip, corrupt rows, pruning and
queue priority. Shell tests cover observation assembly and interruption. A
controlled PowerShell workload is used only for real-machine acceptance, then
removed; it is not a product dependency.
