# System Doctor — Safety Model

This document constrains every code path that can change the machine. If a
feature conflicts with this document, the feature does not ship. Read it with
[`ARCHITECTURE.md`](ARCHITECTURE.md) §10–11.

The product claim is narrow on purpose: **System Doctor observes, explains, and
performs a small set of explicitly approved, reversible actions.** It is not a
cleaner, a tweaker, or endpoint protection.

---

## 1. Non-negotiable rules

1. **Read-only by default.** No write path exists unless it is an approved action
   in the catalogue. Monitoring never mutates anything.
2. **No ambient authority.** The UI cannot pass a path, command, registry key or
   service name as free text. It passes an action id and typed parameters; the
   planner validates them.
3. **Consent is specific.** A grant covers one action id and a parameter scope,
   for a limited time. There is no "allow all", no blanket administrator mode and
   no remembered yes for a category that was not individually approved.
4. **Dry run first.** Every action must produce a plan showing exactly what will
   change and what will happen if it fails. Execution without a plan is a bug.
5. **Re-check before acting.** Every precondition is re-evaluated immediately
   before the first write (and before each destructive step). A plan is not
   permission to skip reality.
6. **Least privilege.** The app runs unelevated. No persistent service, no
   kernel driver, no always-on administrator helper.
7. **Never weaken security.** No disabling of Defender, firewall, updates, UAC,
   Secure Boot, BitLocker or audit policy. No exceptions, including "the user
   asked".
8. **No broad deletion.** No registry cleaners, no wildcard temp wipes, no
   "delete everything in this folder". Deletion is not in the Phase 3 catalogue
   at all.
9. **Audit everything that matters.** Every plan, consent, refusal, execution,
   verification and rollback is recorded before the UI reports a result.
10. **Honest reversibility.** If an action cannot be undone, the UI says
    "irreversible" in those words. We never promise a rollback we do not have.
11. **Emergency stop is always reachable** and survives restart.
12. **No silent automation.** Automatic actions are off by default; enabling one
    is a distinct, explicit, revocable choice.

---

## 2. Risk classes

| Class | Meaning | Examples | Consent | Rollback |
|---|---|---|---|---|
| `read_only` | Observes; no state change | read counters, enumerate startup entries | none | n/a |
| `reversible` | Changes state, with a tested undo | move a verified dev artifact to quarantine; disable a user startup entry | per action, dry run | required |
| `irreversible` | Cannot be restored exactly | delete files, uninstall software | per action, typed confirmation, export of affected data | none — must be declared |

No `irreversible` action exists in Phases 0–3. Introducing one requires a design
review, not just a code change.

---

## 3. Action lifecycle

```text
1. request     UI sends action_id + typed params
2. plan        core validates against the allowlist, builds ordered steps,
               estimates impact, declares reversibility, sets 60 s expiry
3. preview     UI shows: exact object, exact change, blast radius, undo story,
               verification method, and why the action is being suggested
4. consent     one-shot approval, or a scoped grant (opt-in, ≤ 30 days)
5. re-check    executor re-validates every precondition on the live system
6. execute     bounded steps; stop at the first failure; no retries without
               re-planning
7. verify      re-measure the affected object/rule over a fresh window
8. audit       append-only record of plan hash, consent, outcome, verification
9. report      improved | unchanged | worse | inconclusive — with numbers
```

Failure at any step produces a result, not an exception swallowed by the UI.
Steps 5–7 always run in that order, and the audit row is written even when the
action is refused.

---

## 4. Consent, authorization and grants

**Consent** is the human decision. **Authorization** is the technical permission
the executor checks. They are not the same object, and neither implies the other.

- Consent is recorded against a specific `plan_hash`. A plan that expired, or a
  plan whose parameters changed, has no valid consent.
- Authorization is evaluated at execution time from: action id **and version**,
  parameter scope, target identity, risk class, expiry, revocation state, and the
  current preconditions. The executor checks it; the UI's claim is not evidence.
- **Default:** one-shot consent, per invocation. No action is authorized because
  it was authorized before.
- **"Remember this action"** creates an authorization grant with:
  - `action_id` + `version` (exact),
  - a typed target scope (e.g. this one startup entry, not "all startup"),
  - expiry (default 7 days, maximum 30),
  - one-shot or recurring,
  - a risk ceiling of `reversible` — grants can never authorize irreversible
    actions or security-weakening changes,
  - a plain-language entry in Settings → Permissions, with Revoke.
- **Process interference is never grantable.** Terminating, suspending or
  changing another running application always requires a fresh, per-target
  confirmation, even with a grant for a related action.
- Grants are stored in SQLite, listed in the dashboard, and revoked by the
  emergency stop. Revocation takes effect immediately; an in-flight action stops
  at its next safe point.
- Changing an action's version invalidates its grants. A new version requires new
  consent.
- A grant never authorizes a *different* parameter value or a different target.
  The executor compares live parameters against the grant scope, not against the
  UI's description.
- Only the consent flow can mint a grant. Tauri commands cannot create, extend or
  widen one; they can only read the list and revoke an id.

---

## 5. Forbidden actions (permanent)

Regardless of user request, these are not implemented:

- Registry cleaning, "tweaks", or writing undocumented performance keys.
- Disabling or reconfiguring antivirus, firewall, Windows Update, UAC, Secure
  Boot, BitLocker, or audit policy.
- Killing processes automatically; terminating a process requires an explicit
  per-process confirmation and is never suggested as "optimisation".
- Deleting files outside a narrow, canonicalised allowlist — and in Phases 0–3,
  no deletion at all.
- Installing drivers, services, scheduled tasks, or startup entries.
- Changing boot configuration, page file, or CPU/GPU power limits.
- Automatic network access, telemetry, "phone home", remote control. A
  user-initiated update check (off by default, no identifiers) is the only
  possible exception, and it needs a separate approval before it is built.
- Running the app or any long-lived component as administrator.

If a future feature needs one of these, it is a product decision requiring
written approval and a new safety review — not an implementation detail.

---

## 6. File operations (when they are eventually allowed)

Even though Phase 3 has no file deletion, the rules are fixed now:

1. Resolve and canonicalise the path; reject symlinks, junctions and reparse
   points encountered while walking.
2. The canonical path must be under an allowlisted root (`%TEMP%`, app cache) and
   must remain under it after every step.
3. Only files older than a declared age threshold (default 7 days).
4. Skip files open by another process; skip anything with an executable
   extension; skip anything inside a known application directory.
5. Preview reports the exact count and total bytes; execution is capped by both.
6. The chosen recovery mechanism must be verified per target. Phase 2C uses the
   app-owned same-volume quarantine in §6.2; a future temp-file action would need
   its own verified recovery story. Permanent deletion requires a separate,
   explicit "irreversible" consent.
7. Never delete the allowlist root itself; never follow a path out of it.

A path that fails any check is skipped and counted, never "best effort deleted".

### 6.1 Read-only storage inspection (Phase 2A/2B)

Storage Investigator is discovery only. It has no delete, move, rename, prune,
quarantine or uninstall path, and it never asks for elevation.

1. A scan is user-started, runs on one cancellable worker, and is not scheduled.
2. Directories are opened with `FILE_FLAG_OPEN_REPARSE_POINT`; reparse points are
   counted and skipped, never traversed. Directory cycles are also rejected by
   file ID.
3. File contents are never opened, read or hashed. Cloud placeholders are
   skipped by attribute and never hydrated.
4. Hard links are counted once by file ID; logical and allocated sizes are kept
   separate. Sparse/compressed physical use is not claimed. Link tracking is
   capped and reaching the cap marks the scan partial.
5. Unreadable or vanished folders force a visible partial result; a partial scan
   is never presented as a complete drive analysis. The termination reason and
   limits are reported with the result.
6. Results stay in memory and never enter the telemetry database. Closing the
   dashboard cancels a running scan; Quit joins it.
7. Classification is evidence-based and bounded: "likely regenerable",
   "potentially unnecessary", "needs review", "protected/sensitive" or
   "unknown". No total is labelled safe to delete, and age never proves disuse.
8. A cleanup plan is a review document, not authorization. It contains selected
   candidates only, carries evidence, confidence, consequences and uncertainty,
   and has no command or executable instruction. Export is local-only, written
   through a temporary file and atomic rename; nothing is uploaded.
9. Revalidation re-reads metadata or a bounded subtree. It does not trust a
   prior size and does not modify the candidate. Nested candidates are counted
   once; revalidation never promotes an uncertain estimate to a certain one.
10. The UI exposes selection, exclusion, filtering, preview, revalidation and
    export, and deliberately has no Delete, Execute, Clean Now or automatic
    remediation control. Phase 2B writes only the exported plan file under the
    app's own local data directory; it makes no change to the scanned tree or
    any user file.

### 6.2 Reversible cleanup execution (Phase 2C)

Phase 2C has exactly one action: **move an allowlisted development artifact into
an app-owned same-volume quarantine**. It is a reversible move, not deletion.

1. **Allowlist.** Only `rust_target` and `node_modules` candidates. A candidate
   must already have non-low-confidence `LikelyRegenerable` classification, no
   manual-review flag, complete subtree/hard-link evidence, a captured identity
   and a sibling regular `Cargo.toml` or `package.json`. A matching folder name
   is never enough.
2. **Protected locations.** AppData, Documents, Downloads, Windows, Program
   Files, `$Recycle.Bin`, System Volume Information, Git metadata, network
   volumes and the other protected shell locations are refused even if they
   contain a matching marker. The scan root and canonical target must remain
   inside the selected root.
3. **Fresh consent.** Selection is not authorization. A preview is issued only
   in memory, expires after 120 s, is bound to the current scan and is consumed
   by one execution request with `confirmed = true`. An exported review plan
   cannot authorize execution, and there is no remembered grant for cleanup.
4. **Re-check per target.** Immediately before each move, the executor re-reads
   identity, size class, marker, reparse state, delete access, lock state and
   same-volume recovery support. A changed candidate stops the operation; later
   targets are `not_attempted`, never started.
5. **Identity-bound move.** The candidate is opened with delete access, no
   delete sharing, `FILE_FLAG_OPEN_REPARSE_POINT` and no-recall; the volume
   serial and file ID must match the scan; the handle is renamed into the
   quarantine. Replacing the path after validation cannot redirect it.
6. **Verified recovery.** The destination is on the same volume, must not already
   exist, and is identity-verified after the move. Restore is a separate
   confirmed request, accepts only a `moved` target, verifies the quarantine
   identity and refuses an existing original path. Nothing overwrites, and no
   process is terminated to force a move.
7. **No fallback.** If recovery support, identity or delete access cannot be
   established, the target is refused. There is no permanent-delete fallback, no
   forced deletion and no elevation.
8. **Audit first.** The journal is written before a move starts and after every
   outcome through a same-directory temporary file, flush, `sync_all` and atomic
   rename. A damaged journal blocks cleanup instead of resetting history. A
   crash-left `moving` entry is resolved only after quarantine identity
   verification; otherwise the uncertain state is recorded and surfaced.
9. **Bounded.** One operation at a time on a named worker, at most 32 targets and
   120 s preview lifetime. Cancellation stops before the next target; an
   already-running Windows rename is not claimed to be interruptible. The app is
   unelevated and adds no service or background cleanup.
10. **Honest language.** The UI says "moved to quarantine", never "deleted",
    and states that space is not reclaimed until the quarantine is emptied. v1
    has no purge, empty or permanent-delete control.

### 6.3 Quarantine inventory and purge contract (Phase 2D)

1. **Inventory is read-only.** `quarantine_inventory` reads the journal and
   observes referenced entries from metadata only. It never recurses into a
   quarantine entry, reads file contents, or moves anything. Its only action is a
   separate, confirmed restore that reuses the Phase 2C restore path.
2. **Classification is conservative.** `restored` requires the original path to
   carry the journal's file identity. A recreated path, a missing entry, a
   mismatched identity or an interrupted restore where both paths exist is
   reported as `missing`, `inconsistent` or `uncertain` with no implied repair.
   `can_restore` is true only when a restore cannot overwrite anything.
3. **Unknown entries are not adopted.** Quarantine items on disk that no journal
   operation references are counted and surfaced, never attached to an operation
   or made restorable.
4. **One restore at a time.** A restore is synchronous, requires explicit
   confirmation, is journaled as `restoring` before the rename, and holds a guard
   that refuses a concurrent restore or a cleanup execution. It never overwrites
   an existing original path.
5. **Preview redemption is bound to the scan.** A preview must match its id, the
   scan root and the scan's finish timestamp, and is consumed once under the lock.
   An expired preview reports `PreviewExpired`, not a generic refusal.
6. **Purge is not available.** The `doctor-core::purge` module is a reviewed
   contract only. No platform adapter, command or UI control invokes it; it cannot
   be reached from the dashboard, an exported plan or the cleanup preview. Wiring
   it requires a new review under §13 and its own irreversible-action consent.
7. **Recovery is proven by termination.** The crash harness kills the real
   process before and after the quarantine and restore renames and requires the
   journal, filesystem and inventory to reconcile on restart. A test that only
   reconstructs state from a persisted record is not accepted as equivalent.

---

### 6.4 Permanent purge is disabled (Phase 2E)

1. **No deletion path exists.** The dormant purge prototype is denied in the core
   policy, the platform executor, the Tauri command surface and the frontend. A
   preview, replay, expired token, exported plan or hand-constructed payload gets
   the same refusal as an unauthenticated request.
2. **The refusal is independent per layer.** Disabling a control in the UI is not
   the gate; each layer refuses on its own so a future UI bug cannot reach the
   executor.
3. **Audit fails closed.** Unreadable or corrupt audit history blocks inventory,
   restore and purge. A full audit journal refuses new attempts instead of
   discarding irreversible outcomes, and an interrupted attempt stays uncertain
   rather than being promoted to success.
4. **Restore is guarded.** Restore is refused for any recorded outcome other than
   `NotAttempted` and never overwrites an existing path.
5. **Acceptance isolation.** Destructive testing is confined to one explicitly
   authorized root (`C:\SystemDoctorTestFixtures`), one exclusive run directory at
   a time, with reparse refusal, isolated application data and ownership-verified
   process termination. Irreversible purge scenarios and the fault-injection crash
   harness are not run by any acceptance workflow. Fixture directories are left in
   place rather than recursively deleted, and production protected-path policy is
   never relaxed for a test.

---

## 7. App-owned setting: notification snooze

Implemented with the Phase 1 notification work and retained here as the model for
a write path that cannot damage the machine. Phase 2C's filesystem move is a
separate allowlist and consent path (§6.2), not an extension of this setting.

**Action id:** `settings.snooze_notifications` (v1)
**Risk:** reversible. **Elevation:** none. **Scope:** this application's settings.

This replaces the earlier startup-entry proposal, per review. Startup management
is useful but interferes with another application's behaviour and needs its own
safeguards (publisher identity, machine-wide entries, restore tests). The first
write path should instead prove the *pipeline* with something that cannot damage
the machine.

The action pauses critical notifications for a bounded duration. Monitoring and
findings continue; only the toast is suppressed, and the dashboard says so.

Plan:

1. Validate the duration against a closed set (15 min, 1 h, 4 h); anything else
   is refused before a plan exists.
2. Preview: "Critical notifications paused until 14:32. Monitoring continues;
   findings still appear in the dashboard. Warnings never notify anyway."
3. One-shot consent. This action is deliberately **not grantable**: a remembered
   "always snooze" is the opposite of what the user wants.
4. Re-check that notifications are currently enabled and that no snooze is active
   (or state that the new one replaces it).
5. Write `notifications.snoozed_until_ms` in the app's own settings store.
6. Verify by reading the value back and evaluating the notification policy with
   an injected clock: the policy returns suppressed, with the expiry shown.
7. Audit before/after, consent, outcome and verification.
8. Rollback clears the setting and re-evaluates the policy; the UI immediately
   reflects that notifications are active again.

It touches no registry key, file, service, process or other application. It
exercises every stage — plan, preview, consent, authorization, execute, verify,
audit, rollback — with zero blast radius. That is the point.

Startup acquisition and management remain read-only in Phase 3; the write action
moves to a later phase with a separate review.

---

## 8. Audit records

Written for every plan, consent, refusal, execution, verification and rollback.

| Field | Content |
|---|---|
| `id`, `started_at_ms`, `finished_at_ms` | identity and duration |
| `action_id`, `action_version` | exact operation |
| `params_json` | typed parameters, with secrets/paths redacted where sensitive |
| `plan_hash` | binds consent to the reviewed plan |
| `decision` | approved / denied / expired |
| `consent_kind` | one-shot / grant id |
| `outcome` | refused / dry_run / succeeded / failed / rolled_back / partially_applied |
| `before_json`, `after_json` | bounded state snapshots for verification |
| `verification` | improved / unchanged / worse / inconclusive + measurements |
| `error` | exact failure, no stack traces with personal paths in the UI |
| `app_version`, `os_version` | reproducibility |
| `prev_hash`, `hash` | hash chain over the row |

Properties and limits, stated honestly:

- The app has no `UPDATE`/`DELETE` path for audit rows; the chain makes edits
  detectable.
- It is **tamper-evident, not tamper-proof**. A local administrator can rewrite
  the database. We do not claim otherwise, and we do not pretend a local log is a
  compliance system.
- Audit rows use `synchronous=FULL`; metrics may lose ≤ 15 s on a power cut, audit
  may not.
- The user can export the log (JSONL) and can clear it only through an explicit
  "clear audit history" action that is itself audited first. Clearing is refused
  while an action is in progress.

**Retention is separate from metrics, and fails closed.** Audit rows are never
dropped by the metrics sweep. The audit store has its own cap (50 000 rows or
250 MB, whichever comes first). At 80 % the dashboard warns. At 100 %, new write
actions are **blocked** until the user exports and clears history explicitly — the
system does not silently discard evidence to make room. Read-only monitoring is
unaffected. Both caps and current sizes are visible in Settings → Storage.

---

## 9. Emergency stop

Available from the tray menu, the dashboard header and a global shortcut.

Effects, in order:

1. Set `automation_enabled = false` in settings (persists across restart).
2. Revoke every grant.
3. Cancel queued plans; refuse new plans until re-enabled.
4. If an action is mid-flight, let it reach a safe stopping point, then run its
   rollback if it has one.
5. Write an audit row describing what was stopped and what was rolled back.
6. Show a persistent banner until the user re-enables automation explicitly.

Emergency stop never attempts to undo monitoring or read-only checks; it stops
changes, not observation.

---

## 10. Privilege

- The app is unelevated, including at install and at autostart.
- Sensitivity is handled by *not doing* privileged things, not by asking for
  admin: the first remediation changes only an app-owned setting.
- When a privileged action is added (Phase 4+), it runs in `doctor-elevate`:
  one action per invocation, parameters validated helper-side, no listening
  endpoint, no persistence, its own audit row.
- The UAC prompt is shown for a specific, named operation. We do not hide it, and
  we do not batch unrelated operations behind one prompt.
- A failed elevation is a normal outcome ("not performed"), never a retry loop.

### 10.1 The UI cannot select an arbitrary privileged operation

The trust boundary is the command surface, not the HTML.

- Tauri commands accept an **action id from a closed enum** plus typed, bounded
  parameters. There is no `run`, `exec`, `path`, `command`, `key`, `service` or
  `url` parameter anywhere in the command surface.
- The policy layer maps the id to a compiled descriptor. An unknown id, a version
  mismatch, a parameter outside its declared set, or a target that fails
  validation is rejected before any OS call — including before an elevation
  prompt could appear.
- `doctor-elevate` has its own compiled allowlist. Even if the parent process is
  compromised, the helper will only perform operations it already knows; there is
  no passthrough mode and no argument that names an executable.
- The helper validates the caller-provided parameters again, checks preconditions
  against the live system, and refuses targets outside its declared scope.
- No Tauri command launches the helper directly from the UI. Only the Rust policy
  layer can request elevation, and only for a plan the user just approved.
- Elevation is never remembered. Each privileged invocation is a fresh UAC
  prompt; a grant authorizes the action, not a standing admin session.
- Both parent and helper write audit rows, so a mismatch between what was planned
  and what ran is visible.

This is why the frontend needs no filesystem, shell or process capability: it
cannot express a privileged operation in the first place.

---

## 11. Verification, not celebration

- Before/after measurements use the same rule, window length and sampling
  interval; otherwise the comparison is `inconclusive`.
- `improved` requires a change larger than the rule's noise band, sustained over
  the post-action window.
- A single sample after an action proves nothing and is never displayed as a fix.
- If the action succeeded but the metric did not improve, the UI says so and
  suggests the next diagnostic step. That is a useful result, not a failure to
  hide.
- Verification results are stored in the audit row and shown on the finding.

---

## 12. Language rules (user-facing)

- "Observed", "measured", "associated with" — not "caused" unless proven.
- "Unverified" — not "insecure" when a source could not be read.
- "Disabled", "not running" — only when directly observed, with timestamp.
- Never "fixed", "optimised", "cleaned" for an action whose effect was not
  measured.
- Every recommendation names its evidence and its uncertainty.
- No fear-based copy ("your PC is at risk") without a cited check and a concrete
  observation.

---

## 13. Review gate for any new action

An action may ship only with all of the following:

1. A written description of the exact state change and its blast radius.
2. A dry-run implementation that performs no writes.
3. A precondition list that is re-checked at execution time.
4. A tested rollback, or an explicit `irreversible` classification and separate
   consent (not allowed in Phases 0–3).
5. Integration tests for: happy path, refusal without consent, precondition
   failure, partial failure, rollback, and audit completeness.
6. A verification method that can return `inconclusive`.
7. A line in this document.
8. Confirmation that no forbidden action from §5 is involved.

If any item is missing, the action is not exposed in the UI at all — not hidden
behind a flag, not "experimental".

---

## 14. Read-only investigation (Phase 3A)

Startup and background-process investigation is a read-only feature and is
constrained accordingly:

- It reads Run values, StartupApproved metadata, Startup folder entries, service
  configuration and TaskCache entries. It never writes or deletes a registry
  value, changes a service, enables or disables a task, edits a shortcut, or
  resolves a shortcut by launching it.
- It reuses the existing process sampler. It never terminates, suspends or
  changes a process, and it never elevates.
- `TaskCache` records are displayed only as partial cache evidence. The product
  never presents them as verified scheduled tasks, and missing or denied data is
  shown as unavailable rather than as an empty result.
- Publisher and signature are unverified in v1. The UI says so; a filename is
  never treated as publisher evidence.
- Approval metadata that is absent or unrecognised is `unknown`, not enabled or
  disabled. A path match does not establish that a startup entry launched the
  process, and a missing match does not prove it is stopped.
- No finding labels a process unnecessary or malicious, and no service is
  recommended for disabling.
- Acceptance harnesses do not terminate processes. Lifecycle shutdown is a
  graceful window-close request; if it fails, the failure is recorded and the
  process is left untouched. Fixtures live only in the authorized root.

## 15. Performance analysis (Phase 3B)

Performance-impact analysis is read-only and bounded:

- It adds no collector, service, thread, timer or database table. It reuses the
  existing five-second process snapshot and one-second system history.
- It never terminates, suspends, prioritizes or changes a process; never disables
  startup entries; never changes a service or registry value; and never elevates.
- It performs no network request, upload, automatic optimization or cleanup.
- Working sets, private commit, cache, kernel memory and commit charge are shown
  as overlapping observations. The UI never presents their sum as physical RAM.
- It does not promise that closing an application will reclaim its whole working
  set, and it does not recommend closing a process it cannot identify.
- Startup association is executable-path equality plus PID/creation-time identity
  in one sample. It is not a launch record and cannot justify a causal claim.
  A disabled entry cannot produce a startup-impact finding.
- A process sample older than 15 s is stale; inaccessible rows are unavailable,
  never zero. At moderate pressure, ten or more inaccessible rows produce an
  explicit incomplete-attribution finding rather than silence.
- The on-demand analysis is synchronous and bounded by capped inputs. It has no
  background lifetime and nothing to cancel; the startup inventory it may reuse
  remains separately cancellable.
- All findings name the observation window and limitations. No finding labels a
  process malicious, unnecessary or safe to disable.

## 16. Slowdown investigation sessions (Phase 3C)

Investigation is observation only. It cannot terminate, suspend, prioritize or
modify a process; disable a startup entry; change a service or registry value;
delete data; elevate; or contact a network endpoint. The only write is one
bounded summary document to the existing local SQLite database.

- Collection reuses the existing system and process samplers. There is no second
  continuous collector and no high-frequency mode added for charts.
- Closing the dashboard does not silently end a session. Quitting records it as
  interrupted; restart never claims the sampling window continued.
- The active window is capped at 512 observations and 24 process rows per
  observation; the baseline is capped at 120 s and the slowdown at 300 s. A second
  active session is refused.
- Identity is PID plus process creation time. Processes that appear or disappear
  are reported as observations, never as exits, failures or causes.
- Missing disk and paging signals are named as missing. The engine never fills a
  gap with zero, a synthetic sample or an inferred cause.
- Findings use observational language, carry confidence and limitations, and may
  not claim that a process caused lag or is safe to terminate.
- Session summaries are capped at 12, retained 30 days and stored only as bounded
  metadata. Raw process histories are not persisted. A corrupt summary is skipped.
- The acceptance workload is bounded and owned by the harness. The harness never
  terminates unrelated processes and does not destabilize the machine.
