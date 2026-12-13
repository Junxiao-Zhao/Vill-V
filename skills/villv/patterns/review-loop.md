# Pattern: review-loop

Produce/revise <-> fresh read-only review loop separating core invariants from the default note workflow and §7 overrides.

## 1. Purpose & Roles

Use for plans, specs, designs, or analyses needing independent defect discovery and bounded convergence. **Skip for:** low-risk edits meeting a domain exemption, or picking a winner ([best-of-n.md](best-of-n.md)).

| Role | `vlv` State | Duty |
|:---|:---|:---|
| **Coordinator / Driver** | `active` (`root`/container) | Own review record, fix/delegate, read reports, check drift, enforce refusal/breakers, route to §6 |
| **Producer** | `active` child (`$PARENT` inline) | Produce/revise target in scope |
| **Fresh Reviewer** | New child/round (or script-held evaluator) | Read-only audit writing single-body report at persistent path (heterogeneous model; §7) |

- **Core invariants**: (1) Fresh reviewer per round (never reuse/debate prior session); (2) Explicit baseline & verifiable evidence (exact revision; observed trigger, target, consequence); (3) Read-only target; (4) Bounded rounds without reset (owner/executor/model changes never reset the same revision's budget); (5) One authoritative record (`review-ledger:<review_id>` `subtree` note OR auditable domain record tracing original version, round, and dispositions — no second ledger or extra required fields); (6) Executor refusal right (§4); (7) Explicit non-passing exit (`close_unsealed` or authorized escalation; never equate `done` with approval).
- **Defaults & claim/isolation**: Unless [§7](#7-domain-hooks--composability) overrides, use direct-claim leaves, heterogeneous model, `review-ledger:<review_id>` `subtree` note (`round_cap: 3`), 4-slot brief, 5-section report (`$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/review.md`), and `0` Verified in-scope `Blocker`/`High`/`Medium` to seal. Direct vs. script-held claim ownership, blind-evaluator input limits, and domain anonymization vs. host isolation follow [adapters.md §2](../adapters.md#2-statehost-boundary--continuation-modes).

## 2. Topology & Note-Backed Round Ledger

Flow: `producer_r1 -> reviewer_r1 (--after producer_r1) -> producer_r2 -> reviewer_r2`

- **`--after` rule**: Pass `--after "$PRODUCER_ID"` only for a sibling child producer; omit for inline `$PARENT` edits (never `--after "$PARENT"`).
- **Default ledger (`review-ledger:<review_id>`)**: One `subtree` note on `$PARENT` (`round`, `round_cap` default `3`, `status`: `"in_review"`, `open_blocking`, `dispositions`; omit `--attempt` for `root`), updated via `--supersedes "$PREV_LEDGER_NOTE_ID"` (`--include-superseded` for history). Non-blind readers fetch bodies via `vlv note list --node "$SELF" --topic "review-ledger:<review_id>"` ([SKILL.md §3](../SKILL.md#3-core-task-model--worker-loop)). A §7 domain record tracing original version, round, and dispositions needs no second ledger.
- **Cross-node continuation**: Never `--supersedes` across mount nodes ([cli-reference.md §2](../references/cli-reference.md#2-all-14-commands--flags)). Read prior ledger (`vlv note list --node "$OLD_OWNER" --scope subtree --topic "review-ledger:<review_id>"`) and follow [adapters.md §2](../adapters.md#2-statehost-boundary--continuation-modes) for reuse if acceptance requires both ledgers. Mount fresh on `$NEW_OWNER` (or local `--supersedes`) with `"prior_ledger_note_id"` and `"carried_from_node"`, keeping `status`, `open_blocking`, `round`, `round_cap`, `adjudication_used`, and `dispositions` without resetting rounds.
- **Budgets & crashes**: `max_children` caps non-`cancelled` children; `max_retries` caps retries. Missing-report crashes follow [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) or `cancel` + replacement (0 round cost).

## 3. Fresh Reviewer Brief & 5-Section Output Contract

Spawn a fresh read-only reviewer per round (`vlv spawn "$PARENT" [--attempt "$PARENT_ATTEMPT"] [--after "$PRODUCER_R2"] --contract r2.json --key "review-<review_id>-r2" --as "$PARENT"`) with a 5-field `Contract` and 4 slots (unless §7 overrides):
1. **Slot 1 (Objective, Scope & Path)**: Goal, read-only targets, scope, persistent path outside worktrees (`$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/review.md`).
2. **Slot 2 (Round & Ledger)**: `Round k/N`, `review-ledger:<review_id>` (`note list`), prior findings (`ID | Round | Severity | Location | Issue | Disposition & Evidence`). Group cross-round findings by root cause: same root cause with varied input/wording and no new impact reuses original ID and appends evidence; distinct root causes, post-fix recurrences, or new impacts stay separate and are re-evaluated rather than auto-ignored on matching theme. *(Blind reviews omit `k/N` and ledger history; coordinator performs cross-round grouping and drift checks.)*
3. **Slot 3 (Boundary Contract)**: Introduced-here vs. pre-existing debt; Single-Boundary Principle (`Architecture Escalation`), no speculative creep, require 5-Section Contract (or domain rubric).
4. **Slot 4 (Exact Baseline / Artifact)**: Original baseline vs. candidate paths/revisions for cumulative audit.

**Single-Body Report & Submission** (`None` when empty; never pad):
- Keep target read-only; write 5-section body once to attempt-scoped path (never duplicate in `summary`, chat, or `vlv note`).
- **Submission** ([adapters.md §2](../adapters.md#2-statehost-boundary--continuation-modes)). For direct claims, put candidate artifacts in `contract.inputs`. Run `vlv report "$SELF" --file - --attempt "$ATTEMPT" --contract-version "$CONTRACT_VER" --as "$SELF"` with `status`, concise `summary`, and only the absolute path to the reviewer's own `review.md` in `outputs`. Script-held evaluators return the assigned artifact for the script to verify and report.
- **Summary**: `Blocker <a> · High <b> · Medium <c> · Suggestion <d>` (or `0 issues — Clean Review`).
1. **Findings** (in-scope, introduced here): `ID`, `Severity` (`Blocker`/`High`/`Medium`/`Suggestion`), `Confidence` (`Verified`/`Unverified`), `Location`, `Trigger -> Failure`, `Evidence`, `Minimal Fix`. Ground severity in verifiable trigger, target, and consequence; separate verified impact from speculation (never equate text resembling sensitive data with actual read/leak). Default blocking = `Verified + In-Scope + Blocker/High/Medium` (`Suggestion` max 3; `Unverified` closes with explanation).
2. **Architecture Escalation**: Cross-cutting defects needing synchronized changes beyond boundary.
3. **Out-of-Scope Follow-up**: Pre-existing debt or out-of-scope items (non-blocking).
4. **Over-engineering / Defensive Creep**: Audit cumulative changes vs. original baseline — verify added branches, checks, and tests stay justified; flag redundant/mergeable items to delete (via existing records, no fixed LOC thresholds).
5. **Review Baseline & Verification Boundary**: Baseline/artifact examined; checks vs. unverified boundaries.

## 4. Author Processing, Refusal Right & Sealing

- **Inspect, drift check & seal**: Read `vlv show "$REV_ID"` (`last_report` `summary`, `outputs`) AND the referenced report file; missing/unreadable reports block acceptance (**never equate `done` with approval**). Group findings against prior rounds by root cause and update the authoritative review record (default: `--supersedes` `review-ledger:<review_id>`). Before sealing or reworking, check §5 **Domain Drift** first: if triggered on a normal round, halt and route immediately to §6 (after §6 adjudication, always apply §6's final-round closure order without spawning another round). Otherwise, bind sealing strictly to the examined revision: if it satisfies the sealing threshold (default `0` Verified in-scope `Blocker`/`High`/`Medium`), seal immediately ([SKILL.md](../SKILL.md#dedicated-container-vs-inline-coordinator-lifecycle)):
  - **Dedicated container**: confirm `can_report_done: true` in `vlv next "$PARENT"`, run `report "$PARENT" --status done ...`.
  - **Inline loop**: keep `$PARENT` `active`, mark the review record sealed (default: `--supersedes` `review-ledger:<review_id>` with `"status":"sealed"`, `"open_blocking":0`, `dispositions`).
- **Executor Refusal Right**: Refuse in-place fixes and reclassify to Follow-up / Architecture Escalation (with evidence) for: (1) pre-existing debt; (2) out-of-scope edits; (3) cross-boundary redesign; (4) speculative checks or domain special-casing in a generic layer without concrete failure.
- **Continuation breakers & next round**: If unsealed, check remaining §5 continuation breakers **before** reworking (exhausted round/child/retry caps, stalemate -> route to §6 immediately). Otherwise fix valid blockers, run cumulative subtraction vs. original baseline, re-verify, update the review record, re-check §5 (e.g., churn), and spawn Round `k+1` (substantive edits need a fresh round before sealing).

## 5. Circuit Breakers

Compare against prior-round related findings each round and update the record (coordinator checks drift under blind review; dedup must not mask drift). Route triggered **Domain Drift** to **§6** immediately before sealing or reworking; apply continuation limits (round/child/retry caps, stalemate, churn) when unsealed and more work is needed (`vlv ask` only for §7 rules or post-adjudication `Blocker`/`High`):

| Breaker | Threshold | Action |
|:---|:---|:---|
| **Round Cap** (`ledger`/`budget`) | Cap reached unsealed, or `max_children`/`max_retries` hit | §6 |
| **Domain Drift** (model) | `2` consecutive rounds yield new edge-case `High` or ungrounded expansion in same theme | Immediate §6 |
| **Excessive Revision Churn** (model) | Non-converging churn grows disproportionately or fails cumulative subtraction | §6 |
| **Scope Creep / Stalemate** (model) | Fix exits scope, leaks domain logic, needs cross-boundary redesign, or stalls on rebutted item | Refuse; §6 (§7 ask) |

## 6. Parent Adjudication & Human Escalation

- **Governance**: Parent Adjudication runs in enclosing parent (`root` inline), bounded by §7 (domains may forbid parent override/sealing). Human Escalation uses `vlv ask`, answered only by human (`vlv answer ... --as "$ROOT"`).
- **Non-`root` handoff**: Check [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) eligibility first. If neither in-place continuation nor authorized handoff/handback is available (e.g., hitting `budget.max_children` before first reviewer), never yield on an unclaimable `breaker:<review_id>`: escalate if authorized, else `close_unsealed`. Otherwise keep `$SELF` `active` (never `ask` or `report --status failed`), write `--scope subtree` `breaker:<review_id>` (`--supersedes` active prior breaker if any) with `attempt` (`$ATTEMPT`), `breaker`, `round`, review record ref (default `ledger_note_id`), `unresolved[]`, `rebuttals[]`, `options[]`, and end turn.
- **Parent Audit & 5 Rulings**: Inspect target revision, cumulative delta vs. original baseline, report, authoritative review record (default `review-ledger:<review_id>` via `--supersedes`), and unadjudicated `breaker:<review_id>` (`vlv note list --node "$TARGET" --scope subtree`). Audit Domain Drift, Defensive Creep, and removable/mergeable branches, checks, and tests keeping §3/§4 invariants:
  - `seal`: ONLY if domain-authorized and an already-reviewed revision meets threshold unedited (forbidden if §7 disallows parent override/sealing).
  - `prune_and_verify`: Drift/creep present, no extra round used: prune bloat/branches, keep valid fixes, log out-of-scope items, run final round (`current_round + 1`; `max_children` check below).
  - `grant_one_round`: Converging (`0` Blockers), no extra round used: grant `+1` final round (`current_round + 1`; `max_children` check below).
  - `escalate_human`: ONLY if authorized Human Escalation holds; state rule so loop owner opens `vlv ask`.
  - `close_unsealed`: Cannot seal, no extra round allowed (or override forbidden), no escalation holds: mark the review record unsealed (`"status":"unsealed"`, `dispositions`, `open_blocking`). Inline: keep parent `active`, return unsealed. Dedicated container: settle/cancel children ([Flow D](../adapters.md#flow-d-safe-early-pruning)), `report "$SELF" --status failed --attempt "$ATTEMPT" --summary "Closed unsealed; <record_ref>" --as "$SELF"` (default `review-ledger:<review_id> (<note_id>)`).
- **Mounting `ruling:<review_id>`**: Follow Flow C for child mounts/handback (keeping `breaker_note_id`, target node, and prior `attempt` bindings). Inline `root` exception: when `$TARGET == "$ROOT"`, mount `ruling:<review_id>` on `"$ROOT"` citing the review record ref (default `"ledger_note_id"`) instead of `"breaker_note_id"` and act same turn.
- **Single final round cap (`current_round + 1`) & closure**: Before recording `"adjudication_used": true` (`"round_cap": current_round + 1`) in the review record and spawning final reviewer (`prune_and_verify`/`grant_one_round`), check effective `budget.max_children` across target/ancestors (or raise via authorized `vlv amend` within ceilings); else `close_unsealed` or authorized `escalate_human`. Close in order: (1) `vlv ask` if §7 rule or Verified in-scope `Blocker`/`High` remains; (2) `seal` (§4) if authorized and threshold holds; (3) `close_unsealed`.
- **Human Escalation (`vlv ask` / `vlv answer`)**: Escalate ONLY if (1) §7 triggers, OR (2) Parent Adjudication is exhausted and Verified in-scope `Blocker`/`High` remain. Loop owner (`$SELF`) opens `vlv ask` while `active` (`--attempt "$ATTEMPT"` non-`root`; omit inline `root`), citing rounds, review record ref (default `review-ledger:<review_id>` `note_id`) plus breaker/ruling `note_id`s if present, unresolved findings, rebuttals, and options, then ends turn. After `root` runs `answer <ask_id> --text "<decision>" --as "$ROOT"`, inline `root` continues; non-`root` resumes via [Parent Re-Dispatch Rule](../SKILL.md#parent-re-dispatch-rule), reading `data.asks[]` by `ask.attempt`.

## 7. Domain Hooks & Composability

- **Domain overrides** (at domain entry under user authorization and hard gates; no policy DSL): record medium (`review-ledger:<review_id>` vs. auditable domain record), claim ownership ([adapters.md §2](../adapters.md#2-statehost-boundary--continuation-modes)), role/model routing, visible history & blind review (anonymization vs. host isolation; omitting `k/N` and full ledger), brief/report templates, sealing threshold & Slot 3/4 criteria, adjudication authority (including forbidding parent override/sealing), round cap, and Human Escalation triggers, without changing `vlv` semantics.
- **Composability**: Nests in [pipeline.md](pipeline.md) or downstream of [best-of-n.md](best-of-n.md) (`depth=1`: `root` hosts inline via `review-ledger:<review_id>` without `report done` on itself).
