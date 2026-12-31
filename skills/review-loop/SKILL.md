---
name: review-loop
description: Run a bounded produce/revise and fresh read-only review loop over one target (plan, spec, design, code or analysis) to find defects independently and converge under explicit sealing rules. Enforces a fresh reviewer per round, exact baseline evidence, one authoritative round ledger, executor refusal right, domain-drift and circuit breakers, parent adjudication with a default single +1 final round cap, and root-only human escalation. Do not use for low-risk exempt edits, picking a winner (best-of-n), parallel slices (parallel-work), or open-ended exploration (hypothesis-testing or research-loop).
---

# Review Loop

Produce/revise <-> fresh read-only review loop separating core invariants from default note workflow and §7 overrides.

> **Prerequisite**: Shared launcher, entry/claim/recovery, worker, and parent loops live in [`../villv/references/execution.md`](../villv/references/execution.md); topology and Flows A–D live in [`../villv/adapters.md`](../villv/adapters.md).
> At a fresh `root` start, skip `vlv init` for simple work, defer to matching domain skills, and share one `vlv` run when combining Vill-V skills (do not bounce back to `villv` for pattern selection). Already-dispatched nodes preserve their claim/continuation/recovery route without re-initializing.

## 1. Purpose & Roles

Use for plans, specs, designs, or analyses needing independent defect discovery and bounded convergence. **Skip for:** low-risk edits meeting a domain exemption, or picking a winner ([best-of-n](../best-of-n/SKILL.md)).

| Role | `vlv` State | Duty |
|:---|:---|:---|
| **Coordinator / Driver** | `active` (`root`/container) | Own review record, fix/delegate, read reports, check drift, enforce refusal/breakers, route to §6 (effort >= `high` when exercising parent adjudication) |
| **Producer** | `active` child (`$PARENT` inline) | Produce/revise target in scope |
| **Fresh Reviewer** | New child/round (or script-held evaluator) | Read-only audit writing single-body report at persistent path (heterogeneous model scaled to target difficulty/risk, effort >= `high`; §7) |

- **Core invariants**: Use a fresh independent reviewer each round. Preserve original baseline, exact reviewed revision and verifiable evidence. Keep target read-only. Changing owner, model, session or run never resets the round budget for the same work. Keep one authoritative record of revisions, rounds and dispositions. Preserve the executor's refusal right (§4) and explicit non-passing exit (§6).
- **Defaults & claim/isolation**: Unless [§7](#7-domain-hooks--composability) overrides, use direct-claim leaves, heterogeneous model, `review-ledger:<review_id>` `subtree` note (`round_cap: 3`), 4-slot brief, 5-section report (`$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/review.md`), and `0` Verified in-scope `Blocker`/`High`/`Medium` to seal. Direct vs. script-held claim ownership, blind-evaluator input limits, and domain anonymization vs. host isolation follow [adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes).

## 2. Topology & Note-Backed Round Ledger

Flow: `producer_r1 -> reviewer_r1 (--after producer_r1) -> producer_r2 -> reviewer_r2`

- **`--after` rule**: Pass `--after "$PRODUCER_ID"` only for a sibling child producer; omit for inline `$PARENT` edits (never `--after "$PARENT"`).
- **Default ledger (`review-ledger:<review_id>`)**: One `subtree` note on `$PARENT` (`round`, `round_cap` default `3`, `status`: `"in_review"`, `open_blocking`, `dispositions`; omit `--attempt` for `root`), updated via `--supersedes "$PREV_LEDGER_NOTE_ID"` (`--include-superseded` for history). Non-blind readers fetch bodies via `vlv note list --node "$SELF" --topic "review-ledger:<review_id>"` ([execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop)). A §7 domain record tracing version, round and dispositions needs no second ledger.
- **Cross-node continuation**: Never `--supersedes` across mount nodes ([cli-reference.md §2](../villv/references/cli-reference.md#2-commands--non-obvious-semantics)). Read prior ledger (`vlv note list --node "$OLD_OWNER" --scope subtree --topic "review-ledger:<review_id>"`) and follow [adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes) for reuse if acceptance requires both ledgers. Mount fresh on `$NEW_OWNER` (or local `--supersedes`) with `"prior_ledger_note_id"` and `"carried_from_node"`, keeping `status`, `open_blocking`, `round`, `round_cap`, `adjudication_used`, and `dispositions` without resetting rounds.
- **Budgets & crashes**: `max_children` caps non-`cancelled` children; `max_retries` caps retries. Missing-report crashes follow [Flow C](../villv/adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) or `cancel` + replacement (0 round cost).

## 3. Fresh Reviewer Brief & 5-Section Output Contract

Spawn a fresh read-only reviewer per round at effort **at least `high`**, choosing a heterogeneous model/tier matched to target complexity and risk, not one model for every review (`vlv spawn "$PARENT" [--attempt "$PARENT_ATTEMPT"] [--after "$PRODUCER_R2"] --contract r2.json --key "review-<review_id>-r2" --as "$PARENT"`) with a 5-field `Contract` and 4 slots (unless §7 overrides):
1. **Slot 1 (Objective, Scope & Path)**: Goal, read-only targets, scope, persistent path outside worktrees (`$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/review.md`).
2. **Slot 2 (Round & Ledger)**: `Round k/N`, `review-ledger:<review_id>` (`note list`), prior findings (`ID | Round | Severity | Location | Issue | Disposition & Evidence`). Group cross-round findings by root cause: same root cause with varied input/wording and no new impact reuses original ID and appends evidence; distinct root causes, post-fix recurrences, or new impacts stay separate and are re-evaluated rather than auto-ignored on matching theme. *(Blind reviews omit `k/N` and ledger history; coordinator performs cross-round grouping and drift checks.)*
3. **Slot 3 (Boundary Contract)**: Introduced-here vs. pre-existing debt; Single-Boundary Principle (`Architecture Escalation`), no speculative creep, require 5-Section Contract (or domain rubric).
4. **Slot 4 (Exact Baseline / Artifact)**: Original baseline vs. candidate paths/revisions for cumulative audit.

**Single-Body Report & Submission** (`None` when empty; never pad):
- Keep target read-only; write 5-section body once to attempt-scoped path (never duplicate in `summary`, chat, or `vlv note`).
- **Submission** ([adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes)). For direct claims, put candidate artifacts in `contract.inputs`. Run `vlv report "$SELF" --file - --attempt "$ATTEMPT" --contract-version "$CONTRACT_VER" --as "$SELF"` with `status`, concise `summary`, and only the absolute path to its `review.md` in `outputs`. Script-held evaluators return the artifact for the script to verify and report.
- **Summary**: `Blocker <a> · High <b> · Medium <c> · Suggestion <d>` (or `0 issues — Clean Review`).
1. **Findings** (in-scope, introduced here): `ID`, `Severity` (`Blocker`/`High`/`Medium`/`Suggestion`), `Confidence` (`Verified`/`Unverified`), `Location`, `Trigger -> Failure`, `Evidence`, `Minimal Fix`. Ground severity in trigger, target and consequence; separate verified impact from speculation (text resembling sensitive data is not a read/leak). Audit for **constraint/verification evasion** of a still-applicable invariant (weakening type/schema/contract checks, relaxing tests/assertions without equivalent coverage, or silent lint/rule suppressions/bypasses — always `Blocker` when Verified). Default blocking = `Verified + In-Scope + Blocker/High/Medium` (`Suggestion` max 3; `Unverified` closes with explanation).
2. **Architecture Escalation**: Cross-cutting defects needing synchronized changes beyond boundary.
3. **Out-of-Scope Follow-up**: Pre-existing debt or out-of-scope items (non-blocking).
4. **Over-engineering / Defensive Creep**: Audit cumulative changes vs. original baseline — challenge self-authored brief/plan clauses exceeding the user's goal as well as added branches, checks, and tests; flag redundant, over-scoped, or mergeable items to narrow/delete (via existing records, no fixed LOC thresholds).
5. **Review Baseline & Verification Boundary**: Name the exact artifact and checks, including how you tried to disprove the key claims on the final version and what remains unverified.

## 4. Author Processing, Refusal Right & Sealing

- **Inspect, drift check & seal**: Read `vlv show "$REV_ID"` and the referenced report. Missing or unreadable reports block acceptance. Group findings by cause and update the ledger each round, retaining key counterevidence and open disputes. Check §5 before sealing or rework. Route drift immediately to §6. Otherwise seal the exact reviewed revision as soon as it meets the threshold (default `0` Verified in-scope `Blocker`/`High`/`Medium`) and all mandatory gates ([execution.md](../villv/references/execution.md#dedicated-container-vs-inline-coordinator-lifecycle)):
  - **Dedicated container**: confirm `can_report_done: true` in `vlv next "$PARENT"`, run `report "$PARENT" --status done ...`.
  - **Inline loop**: keep `$PARENT` `active`, mark the review record sealed (default: `--supersedes` `review-ledger:<review_id>` with `"status":"sealed"`, `"open_blocking":0`, `dispositions`).
- **Executor Refusal Right**: Refuse in-place fixes and reclassify to Follow-up / Architecture Escalation (with evidence) for: (1) pre-existing debt; (2) out-of-scope edits (including non-zero-cost `Suggestion`s crossing expected `0 diff` boundaries); (3) cross-boundary redesign; (4) speculative checks or domain special-casing in a generic layer without concrete failure; (5) even `Verified` findings whose patch drags a focused task into a new intermediate state machine or concurrency layer — replace with a clean-slate minimal fix removing the triggering premise (or defer secondary UX goals).
- **Before rework**: Check §5. Test the proposed fix against the original problem. Locate the defect in the work, check, reviewer demand or brief. If the fix needs new state/references, introduces a second mechanism creating further blockers, or hits a structural red flag, stop patching; remove the unsupported premise within scope or invoke §6.
- If the assignment conflicts with the goal or a binding constraint, have the authorized owner resolve the conflict and update the affected brief, contract (`amend` where applicable) and acceptance criteria before that work resumes. Justify corrections to checks with independent evidence and preserve coverage of every still-applicable requirement.
- **Scope by cause**: Group verified findings by cause. For a repeatable error, check other in-scope instances sharing that premise. Pass the original requirement, failing examples and invariants to the owner. Fix only proven deviations. A reviewer's suggested patch carries no authority.
- **Recurrence after rework**: When the same issue returns, recheck its premise against the original goal, binding constraints and evidence independent of that premise. For a recurring blocking defect (including Medium), explain the missed detection, revise the check and show it catches the old error and accepts a valid control. Apply it to all affected final outputs, including later edits. If evidence cannot resolve the dispute, use §6. Recurrence alone changes neither severity nor round limits.
- **Next round**: Reassess the cumulative diff for removable changes, verify, update the ledger and recheck §5. Substantive edits require fresh independent review before sealing.

## 5. Circuit Breakers

Compare related findings across rounds (coordinator under blind review). Deduplication must preserve drift evidence. Route drift to §6 immediately. Check continuation limits only if more work is needed. Apply §6 human gates throughout.

| Breaker | Threshold | Action |
|:---|:---|:---|
| **Round Cap** (`ledger`/`budget`) | Cap reached unsealed, or `max_children`/`max_retries` hit | §6 |
| **Domain Drift & Structural Red Flags** (model) | `2` consecutive rounds yield new edge-case `High` in same theme; new intermediate mechanism spawns `>= 2` secondary blockers / pulls unrelated core functions into scope; **Red Flag 1**: repeated workaround/state flag across modules compensating for an unresolved root cause; **Red Flag 2**: constraint/verification evasion of a still-applicable invariant (weakening type/schema/contract checks, removing or relaxing tests/assertions without equivalent coverage, or adding silent suppressions/bypasses) | Immediate §6 |
| **Excessive Revision Churn** (model) | Non-converging churn grows disproportionately or fails cumulative subtraction | §6 |
| **Scope Creep / Stalemate** (model) | Fix exits scope, leaks domain logic, needs cross-boundary redesign, or stalls on rebutted item | Refuse; §6 (§7 ask) |

## 6. Parent Adjudication & Human Escalation

- **Governance**: Follow [the mandate](../villv/references/execution.md#mandate-and-decisions). The immediate parent adjudicates within its grant and §7, or relays unresolved decisions upward. `root` may rule inline within its authority. Keep adjudicators at effort ≥ `high`. Only the user can make reserved decisions.
- **Non-root handoff**: Check [Flow C](../villv/adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) first. Without a valid return path, escalate if authorized or `close_unsealed` instead of yielding a breaker. Otherwise freeze the reviewed revision; never fold unreviewed post-cap changes. Stay `active` and yield a `subtree` note `breaker:<review_id>` to your parent, including `attempt`, `breaker`, `round`, original/current refs, review record ref, `unresolved[]`, `rebuttals[]` and `options[]` (`prune_and_verify` for cumulative expansion). Supersede your prior active breaker when updating.
- **Parent audit**: Read the original baseline and cumulative revision, primary report, ledger and pending breaker (`vlv note list --node "$TARGET" --scope subtree`). Before ruling, record three checks in `ruling:<review_id>` using direct evidence.
  1. `baseline_delta`: Trace added state, references, fields, error codes and unrelated functions to the requirements driving them. Compare with the simplest viable baseline. Line counts alone are insufficient.
  2. `domain_drift_audit`: Do repeated blockers concern the original problem? Did an upstream plan or split misassign responsibility? Stop patching secondary problems caused by an added mechanism and revisit its premise.
  3. `defensive_creep_audit`: Inspect actual sources. Check disputed premises against user decisions, established contracts or independent counterexamples. Justify retaining or narrowing each constraint. Keep protections needed for correctness even if unstated. Prefer removal or narrowing, including reviewer proposals, where required behavior remains covered.

  Check authority and effective child budgets including ancestors before any new round. Resolve limits within the grant or refer upward. Before the normal cap, an identified cause and minimal bounded remedy permit correction within remaining normal rounds, even for a fixable `Blocker`. Record the audited correction while preserving `round_cap` and `adjudication_used`. At the cap or on verified same-cause failure after that correction, make a final decision under the limits below.
  - `seal`: ONLY if domain-authorized and an **already-reviewed, unedited** revision meets threshold after the 3-field audit confirms no unpruned drift/bloat (forbidden on unreviewed edits or if §7 disallows parent override/sealing).
  - `prune_and_verify`: For drift, creep or verified evasion remove the secondary mechanism, narrow the unsupported premise or restore the evaded check. Keep valid fixes and record deferrals. Verify in the remaining budget or under an authorized extension.
  - `grant_one_round`: Allow one extra independent review for converging work with zero Blockers, subject to the limits below.
  - `escalate_human`: ONLY if authorized Human Escalation holds; state rule so loop owner opens `vlv ask`.
  - `close_unsealed`: Cannot seal, no extra round (or override forbidden), no escalation holds: mark the record unsealed (`"status":"unsealed"`, `dispositions`, `open_blocking`). Inline: keep parent `active`, return unsealed. Dedicated container: settle/cancel children ([Flow D](../villv/adapters.md#flow-d-safe-early-pruning)), `report "$SELF" --status failed --attempt "$ATTEMPT" --summary "Closed unsealed; <record_ref>" --as "$SELF"` (default `review-ledger:<review_id> (<note_id>)`).
- **Mounting `ruling:<review_id>`**: Follow Flow C for child mounts/handback (keeping `breaker_note_id`, target node, and prior `attempt` bindings, plus mandatory `baseline_delta`, `domain_drift_audit`, and `defensive_creep_audit` fields). Inline `root` exception: when `$TARGET == "$ROOT"`, mount `ruling:<review_id>` on `"$ROOT"` citing the review record ref (default `"ledger_note_id"`) instead of `"breaker_note_id"` and act same turn.
- **Extensions**: By default, `prune_and_verify` and `grant_one_round` share a single final `+1` beyond the normal cap. An explicit bounded user grant lets `root` authorize one round at a time within its scope and total, inclusive of the default extension. Apply any per-MR limit across stages and handoffs. Require convergence, unchanged outcomes and gates, and a fresh independent reviewer each round. Record the basis and usage in the same ledger. Only when extending a spent cap set `adjudication_used: true` and `round_cap: current_round + 1`. Never reset by changing owner or run.
- **Human escalation**: Apply mandatory gates first. Stop for a human decision on §7 triggers, repeated nonconvergence, proposed changes to user requirements or agreed acceptance criteria, weakening checks, skipping independent review, continuing beyond authorized limits and verified in-scope `Blocker`/`High` after authority runs out. No automatic waivers. Otherwise seal if eligible or close unsealed when no further round is allowed. Record delegated rulings directly, without a synthetic ask. For required decisions relay up the parent chain. The active loop owner opens `vlv ask` with rounds, record, breaker/ruling refs, findings, rebuttals and options including narrowing, then yields. Only `root` records the actual user reply via `vlv answer`. Resume via [re-dispatch](../villv/references/execution.md#parent-re-dispatch-rule), matching ask ID and asking attempt. Inline root continues in place.

## 7. Domain Hooks & Composability

- **Domain overrides** (at domain entry under user authorization and hard gates; no policy DSL): record medium (`review-ledger:<review_id>` vs. auditable domain record), claim ownership ([adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes)), role/model routing, visible history & blind review (anonymization vs. host isolation; omitting `k/N` and full ledger), brief/report templates, sealing threshold & Slot 3/4 criteria, adjudication authority (including forbidding parent override/sealing), round cap, and Human Escalation triggers, without changing `vlv` semantics.
- **Composability**: Nests in [pipeline](../pipeline/SKILL.md) or downstream of [best-of-n](../best-of-n/SKILL.md) (`depth=1`: `root` hosts inline via `review-ledger:<review_id>` without `report done` on itself).
