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
sampling continuation, reopen, explicit Quit and resource measurement. All
measured budgets pass (`PROGRESS.md` §3.2). The rest of Phase 1 — adaptive
sampling, SQLite history, process metrics, gap-aware rules, notifications, CI —
remains unauthorised.

**Explicitly excluded from both:** security auditing, any write action, elevation,
autostart, GPU/thermal sensors, macOS/Linux support, installers.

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

Criterion 0 is the authorised feasibility spike; the rest are not started.

| # | Criterion | How it is checked | Status |
|---|---|---|---|
| 0 | Lifecycle spike: tray, destroy-on-close, sampling continues, reopen, quit; budgets measured | harness + process inspection | **Verified** |
| 1 | App launches unelevated, no UAC prompt, tray icon present | manual + process token check | Pending |
| 2 | Close destroys the window; zero `msedgewebview2.exe` children after 10 s | process-tree inspection | Pending |
| 3 | Sampling continues with the window closed; tray reopens the dashboard | CDP + sample counter + UI | Pending |
| 4 | Quit stops sampler and store in < 2 s; no orphan process | timed quit, process check | Pending |
| 5 | Background CPU ≤ 1 % of one core (10-min mean) at 1 s | `measure-bg.ps1` | Pending |
| 6 | Background private memory ≤ 100 MB (p95, 10 min) | same harness | Pending |
| 7 | Real CPU, RAM, disk and process readings match Task Manager within stated tolerance | side-by-side capture | Pending |
| 8 | 24 h history survives restart; chart reads from the store | restart test | Pending |
| 9 | Rows older than 24 h evicted within 5 min; hard cap enforced | retention test + DB query | Pending |
| 10 | DB ≤ 25 MB/day and disk writes ≤ 250 MB/day at 1 s | file/IO measurement | Pending |
| 11 | A single spike, a brief burst and a sleep/resume gap produce no finding | unit tests (fixtures) | Pending |
| 12 | Every finding shows evidence, window, source, confidence basis and limitations | UI review + snapshot test | Pending |
| 13 | Only critical, high-confidence findings notify; one per rule per 30 min | notification test with injected clock | Pending |
| 14 | Formatting, clippy, tests, typecheck and build clean on Windows CI | CI run | Pending |
| 15 | No runtime network connection | capture while idle | Pending |

## Definition of done for a phase

A phase is done when its gate in [`ROADMAP.md`](../ROADMAP.md) has been executed,
the results are recorded in [`PROGRESS.md`](PROGRESS.md), and the owner has
reviewed the result. Code existing is not done; a green check that was not run is
not evidence.

## Next approved action

**Review the completed spike and authorise the remainder of Phase 1.** Do not
proceed to SQLite, process monitoring expansion, security auditing or remediation
until that review. D2, D5 and D6 remain open decisions; the spike used recommended
defaults without treating them as approved. Phase 3 (first write action) requires
a separate approval before any mutation code is merged.
