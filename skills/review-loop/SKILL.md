---
name: review-loop
description: Run a bounded produce/revise and fresh read-only review loop over the same target (plan, spec, design, code change, or analysis) to discover defects independently and converge under explicit sealing rules. Enforces a fresh reviewer per round, exact baseline evidence, single authoritative round ledger, executor refusal right, domain-drift and circuit breakers, parent adjudication with a single +1 final round cap, and root-only human escalation. Do not use for low-risk edits meeting a domain exemption, picking one winner from competing candidates (use best-of-n), parallel disjoint slices (use parallel-work), or open-ended evidence-steered exploration (use hypothesis-testing or research-loop).
---

# Review Loop

Produce/revise <-> fresh read-only review loop separating core invariants from the default note workflow and §7 overrides.

> **Prerequisite**: Shared launcher, entry/claim/recovery, worker, and parent loops live in [`../villv/references/execution.md`](../villv/references/execution.md); topology and Flows A–D live in [`../villv/adapters.md`](../villv/adapters.md).
> At a fresh `root` start, skip `vlv init` for simple work, defer to matching domain skills, and share one `vlv` run when combining Vill-V skills (do not bounce back to `villv` for pattern selection). Already-dispatched nodes preserve their claim/continuation/recovery route without re-initializing.

## 1. Purpose & Roles

Use for plans, specs, designs, or analyses needing independent defect discovery and bounded convergence. **Skip for:** low-risk edits meeting a domain exemption, or picking a winner ([best-of-n](../best-of-n/SKILL.md)).

| Role | `vlv` State | Duty |
|:---|:---|:---|
| **Coordinator / Driver** | `active` (`root`/container) | Own review record, fix/delegate, read reports, check drift, enforce refusal/breakers, route to §6 (effort >= `high` when exercising parent adjudication) |
| **Producer** | `active` child (`$PARENT` inline) | Produce/revise target in scope |
| **Fresh Reviewer** | New child/round (or script-held evaluator) | Read-only audit writing single-body report at persistent path (heterogeneous model scaled to target difficulty/risk, effort >= `high`; §7) |

- **Core invariants**: Use a fresh independent reviewer each round. Preserve the original baseline, exact reviewed revision and verifiable evidence. Keep the target read-only. Changing owner, model, session or run never resets the round budget for the same work. Keep one authoritative record of revisions, rounds and dispositions. Preserve the executor's refusal right (§4) and explicit non-passing exit (§6).
- **Defaults & claim/isolation**: Unless [§7](#7-domain-hooks--composability) overrides, use direct-claim leaves, heterogeneous model, `review-ledger:<review_id>` `subtree` note (`round_cap: 3`), 4-slot brief, 5-section report (`$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/review.md`), and `0` Verified in-scope `Blocker`/`High`/`Medium` to seal. Direct vs. script-held claim ownership, blind-evaluator input limits, and domain anonymization vs. host isolation follow [adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes).

## 2. Topology & Note-Backed Round Ledger

Flow: `producer_r1 -> reviewer_r1 (--after producer_r1) -> producer_r2 -> reviewer_r2`

- **`--after` rule**: Pass `--after "$PRODUCER_ID"` only for a sibling child producer; omit for inline `$PARENT` edits (never `--after "$PARENT"`).
- **Default ledger (`review-ledger:<review_id>`)**: One `subtree` note on `$PARENT` (`round`, `round_cap` default `3`, `status`: `"in_review"`, `open_blocking`, `dispositions`; omit `--attempt` for `root`), updated via `--supersedes "$PREV_LEDGER_NOTE_ID"` (`--include-superseded` for history). Non-blind readers fetch bodies via `vlv note list --node "$SELF" --topic "review-ledger:<review_id>"` ([execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop)). A §7 domain record tracing original version, round, and dispositions needs no second ledger.
- **Cross-node continuation**: Never `--supersedes` across mount nodes ([cli-reference.md §2](../villv/references/cli-reference.md#2-commands--non-obvious-semantics)). Read prior ledger (`vlv note list --node "$OLD_OWNER" --scope subtree --topic "review-ledger:<review_id>"`) and follow [adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes) for reuse if acceptance requires both ledgers. Mount fresh on `$NEW_OWNER` (or local `--supersedes`) with `"prior_ledger_note_id"` and `"carried_from_node"`, keeping `status`, `open_blocking`, `round`, `round_cap`, `adjudication_used`, and `dispositions` without resetting rounds.
- **Budgets & crashes**: `max_children` caps non-`cancelled` children; `max_retries` caps retries. Missing-report crashes follow [Flow C](../villv/adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) or `cancel` + replacement (0 round cost).

## 3. Fresh Reviewer Brief & 5-Section Output Contract

Spawn a fresh read-only reviewer per round at effort **at least `high`**, choosing a heterogeneous model/tier matched to the target's actual complexity and risk rather than assigning one model to every review (`vlv spawn "$PARENT" [--attempt "$PARENT_ATTEMPT"] [--after "$PRODUCER_R2"] --contract r2.json --key "review-<review_id>-r2" --as "$PARENT"`) with a 5-field `Contract` and 4 slots (unless §7 overrides):
1. **Slot 1 (Objective, Scope & Path)**: Goal, read-only targets, scope, persistent path outside worktrees (`$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/review.md`).
2. **Slot 2 (Round & Ledger)**: `Round k/N`, `review-ledger:<review_id>` (`note list`), prior findings (`ID | Round | Severity | Location | Issue | Disposition & Evidence`). Group cross-round findings by root cause: same root cause with varied input/wording and no new impact reuses original ID and appends evidence; distinct root causes, post-fix recurrences, or new impacts stay separate and are re-evaluated rather than auto-ignored on matching theme. *(Blind reviews omit `k/N` and ledger history; coordinator performs cross-round grouping and drift checks.)*
3. **Slot 3 (Boundary Contract)**: Introduced-here vs. pre-existing debt; Single-Boundary Principle (`Architecture Escalation`), no speculative creep, require 5-Section Contract (or domain rubric).
4. **Slot 4 (Exact Baseline / Artifact)**: Original baseline vs. candidate paths/revisions for cumulative audit.

**Single-Body Report & Submission** (`None` when empty; never pad):
- Keep target read-only; write 5-section body once to attempt-scoped path (never duplicate in `summary`, chat, or `vlv note`).
- **Submission** ([adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes)). For direct claims, put candidate artifacts in `contract.inputs`. Run `vlv report "$SELF" --file - --attempt "$ATTEMPT" --contract-version "$CONTRACT_VER" --as "$SELF"` with `status`, concise `summary`, and only the absolute path to the reviewer's own `review.md` in `outputs`. Script-held evaluators return the assigned artifact for the script to verify and report.
- **Summary**: `Blocker <a> · High <b> · Medium <c> · Suggestion <d>` (or `0 issues — Clean Review`).
1. **Findings** (in-scope, introduced here): `ID`, `Severity` (`Blocker`/`High`/`Medium`/`Suggestion`), `Confidence` (`Verified`/`Unverified`), `Location`, `Trigger -> Failure`, `Evidence`, `Minimal Fix`. Ground severity in verifiable trigger, target, and consequence; separate verified impact from speculation (never equate text resembling sensitive data with actual read/leak). Audit explicitly for **constraint/verification evasion** of a still-applicable invariant (weakening type/schema/contract checks, removing or relaxing tests/assertions without equivalent coverage, or adding silent lint/rule suppressions or bypasses — always `Blocker` when Verified). Default blocking = `Verified + In-Scope + Blocker/High/Medium` (`Suggestion` max 3; `Unverified` closes with explanation).
2. **Architecture Escalation**: Cross-cutting defects needing synchronized changes beyond boundary.
3. **Out-of-Scope Follow-up**: Pre-existing debt or out-of-scope items (non-blocking).
4. **Over-engineering / Defensive Creep**: Audit cumulative changes vs. original baseline — challenge self-authored brief/plan clauses exceeding the user's goal as well as added branches, checks, and tests; flag redundant, over-scoped, or mergeable items to narrow/delete (via existing records, no fixed LOC thresholds).
5. **Review Baseline & Verification Boundary**: Name the exact artifact and checks, including how you tried to disprove the key claims on the final version and what remains unverified.

## 4. Author Processing, Refusal Right & Sealing

- **Inspect, drift check & seal**: Read `vlv show "$REV_ID"` (`last_report` `summary`, `outputs`) AND the referenced report file; missing/unreadable reports block acceptance (**never equate `done` with approval**). Group findings against prior rounds by root cause and update the authoritative review record (default: `--supersedes` `review-ledger:<review_id>`). Before sealing or reworking, check §5 **Domain Drift** first: if triggered on a normal round, halt and route immediately to §6 (after §6 adjudication, always apply §6's final-round closure order without spawning another round). Otherwise, bind sealing strictly to the examined revision: if it satisfies the sealing threshold (default `0` Verified in-scope `Blocker`/`High`/`Medium`), seal immediately ([execution.md](../villv/references/execution.md#dedicated-container-vs-inline-coordinator-lifecycle)):
  - **Dedicated container**: confirm `can_report_done: true` in `vlv next "$PARENT"`, run `report "$PARENT" --status done ...`.
  - **Inline loop**: keep `$PARENT` `active`, mark the review record sealed (default: `--supersedes` `review-ledger:<review_id>` with `"status":"sealed"`, `"open_blocking":0`, `dispositions`).
- **Executor Refusal Right**: Refuse in-place fixes and reclassify to Follow-up / Architecture Escalation (with evidence) for: (1) pre-existing debt; (2) out-of-scope edits (including non-zero-cost `Suggestion`s crossing planned/expected `0 diff` boundaries); (3) cross-boundary redesign; (4) speculative checks or domain special-casing in a generic layer without concrete failure; (5) even `Verified` findings whose proposed patch drags a focused task out of its original problem domain into a new intermediate state machine or concurrency layer — replace with a clean-slate minimal fix removing the triggering premise (or defer secondary UX goals to Follow-up).
- **Before rework**: Check §5 first. Locate the defect in the work, the check, the reviewer's demand or the brief itself. If the proposed fix needs new state or references, introduces a second mechanism that creates further blockers, or hits a structural red flag, stop patching. Remove the unsupported premise within scope or invoke §6. If the assignment conflicts with the goal or a binding constraint, resolve it with the authorized owner and update affected instructions before resuming that work.
- **Scope by cause**: Group verified findings by cause. For a repeatable error, check other in-scope instances sharing that premise. Pass the original requirement, failing examples and invariants to the owner. Fix only proven deviations. A reviewer's suggested patch carries no authority.
- **Recurrence after rework**: When the same kind of issue returns, recheck its premise against the original goal. Preserve key counterevidence and unresolved disagreements in the ledger. For a recurring blocking defect (including a blocking Medium), explain the missed detection, revise the check and show it catches the old error and accepts a valid control. Apply it to all affected final outputs, including later edits. If evidence cannot resolve the dispute, use §6. Recurrence alone changes neither severity nor round limits.
- **Next round**: Reassess the cumulative diff for removable changes, verify, update the ledger and recheck §5. Substantive edits require a fresh review before sealing.

## 5. Circuit Breakers

Compare against prior-round related findings each round and update the record (coordinator checks drift under blind review; dedup must not mask drift). Route triggered **Domain Drift** to **§6** immediately before sealing or reworking; apply continuation limits (round/child/retry caps, stalemate, churn) when unsealed and more work is needed (`vlv ask` only for §7 rules or post-adjudication `Blocker`/`High`):

| Breaker | Threshold | Action |
|:---|:---|:---|
| **Round Cap** (`ledger`/`budget`) | Cap reached unsealed, or `max_children`/`max_retries` hit | §6 |
| **Domain Drift & Structural Red Flags** (model) | `2` consecutive rounds yield new edge-case `High` in same theme; new intermediate mechanism spawns `>= 2` secondary blockers / pulls unrelated core functions into scope; **Red Flag 1**: repeated workaround/state flag across unrelated modules compensating for an unresolved root cause; **Red Flag 2**: constraint/verification evasion of a still-applicable invariant (weakening type/schema/contract checks, removing or relaxing tests/assertions without equivalent coverage, or adding silent suppressions/bypasses) | Immediate §6 |
| **Excessive Revision Churn** (model) | Non-converging churn grows disproportionately or fails cumulative subtraction | §6 |
| **Scope Creep / Stalemate** (model) | Fix exits scope, leaks domain logic, needs cross-boundary redesign, or stalls on rebutted item | Refuse; §6 (§7 ask) |

## 6. Parent Adjudication & Human Escalation

- **Governance**: Follow [the mandate](../villv/references/execution.md#mandate-and-decisions). The immediate parent adjudicates within its grant and §7, or relays unresolved decisions up the same chain. `root` may rule inline within its authority. Keep adjudicators at effort ≥ `high`. Only the user can make reserved decisions.
- **Non-root handoff**: Check [Flow C](../villv/adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) first. Without a valid return path, escalate if authorized or `close_unsealed` instead of yielding a breaker. Otherwise freeze the exact reviewed revision. Never fold in unreviewed post-cap changes. Stay `active` and yield a `subtree` note `breaker:<review_id>` to your parent. Include `attempt`, `breaker`, `round`, original and current refs, review record ref, `unresolved[]`, `rebuttals[]` and `options[]` (include `prune_and_verify` for cumulative expansion). Supersede your prior active breaker when updating.
- **Parent audit & 5 rulings**: Read the original baseline and cumulative revision, primary report, ledger and pending breaker (`vlv note list --node "$TARGET" --scope subtree`). Before ruling, record three checks in `ruling:<review_id>` using direct evidence.
  1. `baseline_delta`: Trace added state, references, persisted fields, error codes and unrelated functions to the requirements that drove them. Compare with the simplest viable baseline. Line counts alone are insufficient.
  2. `domain_drift_audit`: Check whether the upstream plan or split assigned the wrong responsibility. If repeated fixes serve only an added mechanism, stop patching and revisit the originating premise.
  3. `defensive_creep_audit`: Check disputed premises against user decisions, established contracts or concrete counterexamples. A plan, implementation and tests derived from one assumption cannot independently confirm it. Show what required behavior narrowing would lose or how it remains covered. Prefer justified removal or narrowing, including reviewer proposals.

  Choose one authorized outcome.
  - `seal`: ONLY if domain-authorized and an **already-reviewed, unedited** revision meets threshold after the 3-field audit confirms no unpruned drift/bloat (forbidden on unreviewed edits or if §7 disallows parent override/sealing).
  - `prune_and_verify`: Drift/creep or Verified evasion present, no extra round used: strip the entire offending secondary mechanism/bloat or narrow the self-authored premise (or remove the bypass and restore the evaded check), keep valid core fixes, log deferred items, run final round (`current_round + 1`; `max_children` check below).
  - `grant_one_round`: Converging (`0` Blockers), no extra round used: grant `+1` final round (`current_round + 1`; `max_children` check below).
  - `escalate_human`: ONLY if authorized Human Escalation holds; state rule so loop owner opens `vlv ask`.
  - `close_unsealed`: Cannot seal, no extra round allowed (or override forbidden), no escalation holds: mark the review record unsealed (`"status":"unsealed"`, `dispositions`, `open_blocking`). Inline: keep parent `active`, return unsealed. Dedicated container: settle/cancel children ([Flow D](../villv/adapters.md#flow-d-safe-early-pruning)), `report "$SELF" --status failed --attempt "$ATTEMPT" --summary "Closed unsealed; <record_ref>" --as "$SELF"` (default `review-ledger:<review_id> (<note_id>)`).
- **Mounting `ruling:<review_id>`**: Follow Flow C for child mounts/handback (keeping `breaker_note_id`, target node, and prior `attempt` bindings, plus mandatory `baseline_delta`, `domain_drift_audit`, and `defensive_creep_audit` fields). Inline `root` exception: when `$TARGET == "$ROOT"`, mount `ruling:<review_id>` on `"$ROOT"` citing the review record ref (default `"ledger_note_id"`) instead of `"breaker_note_id"` and act same turn.
- **Single final round**: Before `prune_and_verify` or `grant_one_round`, check domain authority and effective child budgets including ancestor limits. Resolve limits within authority or refer upward. If authorized and feasible, set `adjudication_used: true` and `round_cap: current_round + 1` on the existing ledger. After that round, apply required human gates first, then seal only if eligible, otherwise close unsealed. Never award another extension by changing owner or run.
- **Human escalation**: Required for §7 triggers and for verified in-scope `Blocker`/`High` after adjudication is exhausted. Route the decision up the parent chain. The active loop owner records `vlv ask` with rounds, record and breaker/ruling references, findings, rebuttals and options including any narrowing, then yields. Human extensions and waivers require the actual answer via `vlv answer` by `root`. Resume per the [re-dispatch rule](../villv/references/execution.md#parent-re-dispatch-rule), matching ask ID and asking attempt. Inline root continues in place.

## 7. Domain Hooks & Composability

- **Domain overrides** (at domain entry under user authorization and hard gates; no policy DSL): record medium (`review-ledger:<review_id>` vs. auditable domain record), claim ownership ([adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes)), role/model routing, visible history & blind review (anonymization vs. host isolation; omitting `k/N` and full ledger), brief/report templates, sealing threshold & Slot 3/4 criteria, adjudication authority (including forbidding parent override/sealing), round cap, and Human Escalation triggers, without changing `vlv` semantics.
- **Composability**: Nests in [pipeline](../pipeline/SKILL.md) or downstream of [best-of-n](../best-of-n/SKILL.md) (`depth=1`: `root` hosts inline via `review-ledger:<review_id>` without `report done` on itself).
