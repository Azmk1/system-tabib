# Goal — System Doctor

## North Star

A free, open-source, local-first desktop application that **observes, explains
and safely improves** computer performance, stability, hardware health and
security, using measurable evidence and deterministic rules.

It must earn trust three ways at once:

1. **It is right** — findings are reproducible, evidence-backed and honest about
   uncertainty.
2. **It is cheap** — a background monitor that costs less than 1 % of a core and
   under 100 MB, so leaving it running is not a trade-off.
3. **It is safe** — no destructive action without specific consent, no hidden
   automation, no security theatre, no black box.

Success is not "it shows numbers". Success is: a user sees a finding, reads the
evidence, understands what it does and does not prove, and can decide what to do
without trusting us.

## Product constraints (standing)

- Windows first; macOS and Linux through adapters, not forks.
- Deterministic diagnosis. No AI/LLM, no cloud, no accounts, no telemetry, no
  network requirement.
- Read-only until a write action passes the [`SAFETY.md`](../SAFETY.md) gate.
- The app runs unelevated; privileged work is a per-action helper, never a
  service.
- Every number shown comes from a real OS source or a deterministic computation
  over one. Fixtures exist only in tests.
- Resource budgets are measured, published, and treated as requirements.

## Approved scope

**Phase 0 (approved with revisions):** research, architecture, contracts, safety
model, budgets, roadmap, and this document.

**Phase 1 spike (complete, verified):** tray lifecycle, destroy-on-close,
sampling continuation, reopen, explicit Quit and resource measurement
(`PROGRESS.md` §3.2).

**Phase 1 store/platform increment (complete):** SQLite 24 h history, retention,
hard caps, corruption recovery, restart recovery, store snapshot for the UI,
`doctor-platform` extraction, 20-cycle soak and persistence measurements
(`PROGRESS.md` §3.3).

**Phase 1 storage and gap-correctness increment (complete):** schema v2 stores
raw 1 Hz history in **20,156,416 B (19.22 MiB) per 24 h** in the conservative
six-volume fill, passing the 25 MiB target; main+WAL measured 22.69 MiB. Rule
windows now split at gaps and report `warming_up` on insufficient contiguous
evidence, and every finding carries explicit limitations (`PROGRESS.md` §3.4).
Background and all six foreground runs pass the CPU budget; foreground median
1.869 % is a recorded +0.166 pp regression from the prior 1.703 % baseline, with
tree private memory ranges 4.5–20.5 MB higher.

**Phase 1 process-investigation increment (complete):** a read-only native Win32
adapter samples processes every 5 s, independently of the 1 s system sampler.
It records PID + creation identity, one-core/all-core CPU deltas, working set,
private commit, access status and bounded history. Memory accounting separates
physical/available, process working sets, private commit, cache, kernel and
commit, and explicitly refuses to add incompatible counters. Two deterministic
rules surface sustained full-core CPU and private-commit growth as candidates,
never as proof of a leak. Background cost is **0.294 % one core / 13.47 MB**,
with zero process persistence; the original process probe reported 10.7 ms
median but 62.8 ms p95 on one host outlier (`PROGRESS.md` §3.5).

**Phase 1 foreground efficiency increment (complete):** the Memory Investigator
is mounted only when opened. Default foreground tree-private memory is
**195.8 MB p95** versus 241.4 MB when the panel was always mounted; opening it
on demand costs **252.6–260.9 MB**. A 150 ms retry feeds the first dashboard
sample instead of waiting the full 2 s presentation tick, and the system
collector no longer enumerates every process on startup. A 120-pass release
probe with process churn measured the process pass at **16.0 ms p95 / 28.1 ms
max** on a clean run; one first-execution run measured 322 ms p95 and is
preserved as an unresolved transient. Startup to the window is 418–512 ms and
tray-ready is 357–380 ms; the un-budgeted first-data readiness is 1.55–1.69 s
(`PROGRESS.md` §3.6).

**Phase 1 critical-notification increment (complete):** Rust-enforced
critical/high-confidence/evidence eligibility, 30-minute per-rule cooldown,
five-per-hour global limit, active dedupe, local snooze/resume and a bounded
"Why wasn't I notified?" log. The 606 s production run measured 0.441 % of one
core, 12.08 MB private p95, zero WebView2, 620 policy evaluations at 1 µs last /
23 µs peak and zero queue drops. A real Windows toast was accepted and retained
with silent audio; banner display is unconfirmed. The local suite is 110 tests
and the canonical production build is clean. Evidence: `PROGRESS.md` §3.8.

**Phase 2A Storage Investigator v1 (complete):** on-demand, read-only
folder/volume scan with handle-based traversal that never follows reparse points
or hydrates cloud placeholders, hard-link deduplication, logical/allocated size
split, bounded folder/file/candidate retention and evidence-based artifact
labels. A release scan of `C:\Windows` examined 220,731 files / 203,366 folders
in 27.16 s, deduplicated 64,263 links and reported 51 unreadable folders as
partial; scan CPU was 97.9 % of one core and returned to 0.46 % after
completion. A whole-volume `C:\` attempt hit the 4 M-entry cap after 466.6 s and
87 % of reported used space. Idle background monitoring stayed at 0.387 % one
core / 11.33 MB private p95. At that review the suite was 148 tests. No cleanup
or deletion exists.

**Phase 2B storage scale and cleanup planning (implemented, awaiting review):**
the scanner now streams a full-scale walk with no per-directory cap, lazy path
materialisation, a compact link-ID set, bounded top-N heaps, an 8 M-entry global
cap, a 15-minute guard and 4 M tracked link IDs. It reports the termination
reason and never presents a partial scan as a full inventory. A deterministic
schema-v1 cleanup plan includes selected candidates only, nested deduplication,
evidence, confidence, risk, consequences, reclaim ranges, exclusions and
bounded revalidation. Export is atomic and local; imported plans are validated
with unknown fields rejected. The dashboard has filtering, selection,
exclusions, revalidation and export, but no Delete, Execute, Clean Now or
automatic remediation. A warm whole-volume app run completed the reachable
traversal in 398.4 s (2.66 M files / 1.48 M folders), with no work cap and an
explicitly partial 590 protected folders; the suite is 170 tests. Real-machine
before/after evidence is in `PROGRESS.md`. The previously logged Phase 1
acceptance gaps are unchanged.

Remaining Phase 1 — hosted CI, the runtime network check and the unresolved
foreground/collector outliers — is not authorised. D2/D5/D6 were approved after
the spike review.

**Explicitly excluded:** security auditing, any write action, elevation, autostart,
GPU/thermal sensors, macOS/Linux support, installers.

## Phase 0 acceptance criteria

| # | Criterion | Status |
|---|---|---|
| 1 | Repository and environment inspected, including prototype capabilities and gaps | **Verified** |
| 2 | Reuse candidates compared on licence, maintenance and fit; rejects recorded | **Verified** |
| 3 | Module structure and dependency rule defined | **Verified** |
| 4 | Data contracts for collector → rules → policy → store → UI | **Verified** |
| 5 | Background lifecycle and process boundaries specified | **Verified** |
| 6 | Security posture sources and their limits documented | **Verified** |
| 7 | Consent, privilege, audit and emergency-stop model specified | **Verified** |
| 8 | Phase 1 criteria are objectively testable | **Verified** |
| 9 | Performance budgets with measurement methods | **Verified** |
| 10 | Risks and unresolved decisions listed for approval | **Verified** |
| 11 | Review revisions applied: D1/D3/D4/D7, consent vs authorization, budget units, retention split, privilege boundary, D2/D5/D6 wording | **Verified** |

Evidence: [`PROGRESS.md`](PROGRESS.md). Documents: [`ARCHITECTURE.md`](../ARCHITECTURE.md),
[`SAFETY.md`](../SAFETY.md), [`ROADMAP.md`](../ROADMAP.md),
[`DECISIONS.md`](../DECISIONS.md).

## Phase 1 acceptance criteria

Criterion 0 is the authorised feasibility spike; the store/platform increment
added 8–10; the storage/gap increment completed 11 and part of 12; the notification
increment completes 13 and raises the local test count in 14. The rest is still
gated by review.

| # | Criterion | How it is checked | Status |
|---|---|---|---|
| 0 | Lifecycle spike: tray, destroy-on-close, sampling continues, reopen, quit; budgets measured | harness + process inspection | **Verified** |
| 1 | App launches unelevated, no UAC prompt, tray icon present | manual + process token check | **Verified** |
| 2 | Close destroys the window; zero `msedgewebview2.exe` children after 10 s | process-tree inspection | **Verified in the clean rerun** — close 387–497 ms; one earlier run had a 10.1 s teardown (113 ms over the bound), recorded as a miss |
| 3 | Sampling continues with the window closed; tray reopens the dashboard | CDP + sample counter + UI | **Verified** |
| 4 | Quit stops sampler and store in < 2 s; no orphan process | timed quit, process check | **Verified** — 542–551 ms, exit 0, zero survivors |
| 5 | Background CPU ≤ 1 % of one core (10-min mean) at 1 s | `measure-spike.ps1` | **Verified** — 0.441 % over 606.0 s with notifications enabled |
| 6 | Background private memory ≤ 100 MB (p95, 10 min) | same harness | **Verified** — 12.08 MB p95 / 12.20 MB max |
| 7 | Real CPU, RAM, disk and process readings match Task Manager within stated tolerance | side-by-side capture | **Partial** — real process rows verified (working set, private commit, CPU); no side-by-side Task Manager capture yet |
| 8 | 24 h history survives restart; chart reads from the store | restart test | **Verified** |
| 9 | Rows older than 24 h evicted within 5 min; hard cap enforced | retention test + DB query | **Verified** — accelerated tests |
| 10 | DB ≤ 25 MiB/day and logical process writes ≤ 250 MB/day at 1 s | file/IO measurement | **Verified** — 19.22 MiB main / 22.69 MiB main+WAL per 24 h; 142 MB/day logical writes in the notification run (not physical disk writes) |
| 11 | A single spike, a brief burst and a sleep/resume gap produce no finding | unit tests (fixtures) | **Verified in tests** — gap, backwards clock and restart-style jump reset the window; physical sleep is manual |
| 12 | Every finding shows evidence, window, source, confidence basis and limitations | UI review + snapshot test | **Verified** — every system and process evidence row has an API source; limitations are rendered |
| 13 | Only critical, high-confidence findings notify; one per rule per 30 min | notification test with injected clock | **Verified** — 16 deterministic policy tests cover severity, evidence, stale, dedupe, cooldown, 5/hour, snooze/resume, restart/clock jumps, permission, delivery failure, bounded history, same-rule batch and shutdown. Real Windows toast accepted and retained; banner display not visually confirmed |
| 14 | Formatting, clippy, tests, typecheck and build clean on Windows CI | CI run | **Partial** — Windows workflow committed; local equivalent clean (110 tests); hosted run not executed |
| 15 | No runtime network connection | capture while idle | **Partial** — no network code; not captured |

## Definition of done for a phase

A phase is done when its gate in [`ROADMAP.md`](../ROADMAP.md) has been executed,
the results are recorded in [`PROGRESS.md`](PROGRESS.md), and the owner has
reviewed the result. Code existing is not done; a green check that was not run is
not evidence.

## Next approved action

**Review the critical-notification increment.** The 606 s production run passes
background CPU/memory, the 620-evaluation notification policy cost is 1 µs last /
23 µs peak with 0 queue drops, native tray Open/Quit passes, and the 110-test
local suite plus production build are clean. The real Windows toast is in Action
Center history with silent audio, but banner visibility is unconfirmed. The six-
launch startup probe is 415–506 ms to window and 1.53–1.77 s to first data; the
998 ms endurance first launch is retained as an outlier. Hosted CI, physical
sleep/logoff, Task Manager capture and network capture remain open.

If the increment is accepted, the next Phase 1 work should be a separately
reviewed **adaptive sampling** increment or a focused resolution of the remaining
acceptance items — not security auditing, cleanup, process termination or
remediation. Phase 3 (first write action) requires its own approval before any
mutation code is merged.
