# Pattern: review-loop

Iterative produce/revise <-> fresh read-only review loop with a note-backed round ledger, 4-slot briefs, 5-section output, refusal right, circuit breakers, and parent adjudication before human escalation.

## 1. Purpose & Roles

Use `review-loop` for plans, specs, designs, artifacts, or analyses needing independent defect discovery, scope discipline, and bounded convergence. **Skip for:** low-risk mechanical edits meeting an exemption predicate, or picking one winner among parallel drafts ([best-of-n.md](best-of-n.md)).

| Role | `vlv` State | Responsibility | Routing |
|:---|:---|:---|:---|
| **Coordinator / Driver** | `active` (`root`/container) | Own `review-ledger:<review_id>`, apply/delegate fixes, enforce refusal & breakers, route to adjudication or escalation | Long-lived orchestrator tracking rounds & churn |
| **Producer** | `active` child (or `$PARENT` inline) | Produce/revise target within allowlist | Domain author/implementer |
| **Fresh Reviewer** | Brand-new `active` child/round | Read-only audit returning 5-section contract | Host routes to model **heterogeneous** from producer |

- **Model heterogeneity**: `vlv` stores no model IDs; host MUST route each fresh reviewer to a model distinct from the producer's.

## 2. Topology & Note-Backed Round Ledger

```text
producer_r1 ──▶ reviewer_r1 (--after producer_r1) ──▶ [Verified Blocker/High/Medium] ──▶ producer_r2 ──▶ reviewer_r2
```

- **`--after` rule**: Pass `--after "$PRODUCER_ID"` ONLY if producer is a sibling child under `$PARENT`; omit `--after` when `$PARENT` authored/revised inline (never `--after "$PARENT"`).
- **Single authoritative ledger (`review-ledger:<review_id>`)**: Track `round`, `round_cap` (e.g. `3`), and cumulative `dispositions` in **one** `subtree`-scoped note on `$PARENT` (omit `--attempt` for `root`):
  ```sh
  vlv --state "$STATE" note add "$PARENT" [--attempt "$PARENT_ATTEMPT"] --scope subtree \
    --topic "review-ledger:<review_id>" --content '{"round":1,"round_cap":3,"status":"in_review","dispositions":[]}' --as "$PARENT"
  ```
  Update via `--supersedes "$PREV_LEDGER_NOTE_ID"`; view history via `--include-superseded`. On `omitted_notes>0`, recover via `vlv --state "$STATE" note list --node "$SELF" --topic "review-ledger:<review_id>"`.
- **Cross-node ledger continuation**: If a new owner continues the **same** review after a prior owner became terminal (`done`/`cancelled`) or was replaced, it does NOT inherit old `subtree` notes and CANNOT `--supersedes` across mount nodes (`GUARDRAIL_VIOLATION`; [cli-reference.md](../references/cli-reference.md#2-all-14-commands--flags)). Read the prior ledger (`vlv --state "$STATE" note list --node "$OLD_OWNER" --scope subtree --topic "review-ledger:<review_id>"`) and mount a fresh note on `$NEW_OWNER` carrying **`round`, `round_cap`, `adjudication_used`, cumulative `dispositions`, and `"prior_ledger_note_id":"<old_note_id>"`** (preserving any consumed `+1` adjudication round).
- **Budgets & crash recovery**: `budget.max_children` caps non-`cancelled` children (`cancelled` frees slots); `budget.max_retries` caps retries. On reviewer crash/timeout (`pending` or `active`) without a 5-section report, follow [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) (`fail --target-attempt` + `retry` + `resume`) OR `cancel "$REV_ID"` and spawn a replacement (same `--key` or new). Neither consumes a round.

## 3. Fresh Reviewer Brief & 5-Section Output Contract

Spawn a **brand-new** read-only reviewer each round (never reuse/debate in a prior session) with a 5-field `Contract` (`goal`, plain-text `scope`, `acceptance`, `budget`, `inputs`) and **4 mandatory slots**:
```sh
vlv --state "$STATE" spawn "$PARENT" [--attempt "$PARENT_ATTEMPT"] [--after "$PRODUCER_R2"] \
  --contract review_r2.json --key "review-<review_id>-r2" --as "$PARENT"
```
1. **Slot 1 — Objective & Scope/Allowlist**: Goal, read-only targets, non-modification boundaries.
2. **Slot 2 — Round & Disposition Ledger (`review-ledger:<review_id>`)**: `Round k/N`, topic `review-ledger:<review_id>` (`note list --node "$SELF" --topic "review-ledger:<review_id>"` if `omitted_notes>0`), and prior findings table (`ID | Round | Severity | Location | Issue | Disposition & Evidence`) barring re-raising closed items.
3. **Slot 3 — Review Boundary Contract**: Separate **introduced here** vs **pre-existing debt** (only verified in-scope regressions block). Enforce **Single-Boundary Principle** (fixes needing synchronized patches/flags across `>= 2` upstream callers/modules -> `Architecture Escalation`). Prohibit speculative defensive creep. Mandate 5-Section Output Contract.
4. **Slot 4 — Exact Baseline / Artifact Reference**: Baseline vs candidate paths, revisions, or snapshots.

**5-Section Output Contract** (write `None` when empty; never pad):
- **Summary Line**: `Blocker <a> · High <b> · Medium <c> · Suggestion <d>` (or `0 issues — Clean Review`).
1. **Findings** (in-scope, introduced here only): `ID`, `Severity` (`Blocker`/`High`/`Medium`/`Suggestion`), `Confidence` (`Verified`/`Unverified`), `Location`, `Trigger -> Failure`, `Evidence`, `Minimal Fix`. Only `Verified + In-Scope + Blocker/High/Medium` block sealing (`Suggestion` max 3, non-blocking; `Unverified` closes with author explanation).
2. **Architecture Escalation**: Cross-cutting defects needing `>= 2` upstream patches or single-boundary redesign.
3. **Out-of-Scope Follow-up**: Pre-existing debt or out-of-scope improvements (non-blocking).
4. **Over-engineering / Defensive Creep** (subtraction check): Redundant guards, duplicate validation, or bloat to remove.
5. **Review Baseline & Verification Boundary**: Baseline/artifact examined; checks run vs unverified boundaries.

## 4. Author Processing, Refusal Right & Sealing

- **Inspect**: Read `last_report` via `vlv --state "$STATE" show "$REV_ID"` when settled in `vlv next "$PARENT"`.
- **Executor Refusal Right**: Refuse in-place fixes and reclassify to Follow-up / Architecture Escalation (with evidence) when a finding: (1) is pre-existing debt not introduced/widened here; (2) needs edits outside allowlist/scope; (3) needs patching/flags across `>= 2` upstream callers/modules; or (4) asks for speculative defensive checks or domain special-casing in a generic layer without a concrete failure path.
- **Fix & Seal**: Never trade scope integrity for approval. Bind sealing strictly to the exact revision examined; any substantive change requires a fresh review round before sealing. Fix valid blocking items, re-verify, update `review-ledger:<review_id>` via `--supersedes`, check §5 breakers, and spawn Round `k+1` — or seal when `0` Verified in-scope blocking items remain ([../SKILL.md](../SKILL.md#dedicated-container-vs-inline-coordinator-lifecycle)):
  - **Dedicated container**: confirm `can_report_done: true` in `vlv next "$PARENT"`, call `report "$PARENT" --status done ...`.
  - **Inline loop**: keep `$PARENT` `active` (no `report done`) and seal `review-ledger:<review_id>` via `--supersedes "$PREV_LEDGER_NOTE_ID"` (`"status":"sealed"`, `"open_blocking":0`, cumulative `dispositions`).

## 5. Circuit Breakers

Update `review-ledger:<review_id>` metrics each round. Halt if **any** breaker trips and route to **Parent Adjudication (§6)** (reserving `vlv ask` for §7 rules or post-adjudication `Blocker`/`High`):

| Breaker | Threshold | Immediate Action |
|:---|:---|:---|
| **Round Cap** (ledger + `budget`) | Ledger hits cap unsealed, or `budget.max_children`/`max_retries` hit | Halt; route to §6 |
| **Domain Drift** (model) | `2` consecutive rounds spawn new edge-case `High` in same domain | Halt; route to §6 |
| **Excessive Revision Churn** (model) | Cumulative churn grows disproportionately without converging | Halt; route to §6 |
| **Scope Creep / Stalemate** (model) | Fix exits allowlist, leaks domain logic into shared layers, needs `>= 2` callers, or blocks on rebutted out-of-scope item | Refuse; route to §6 (or Human Escalation if §7 rule triggers) |

## 6. Parent Adjudication & Human Escalation

- **Governance roles**: **Parent Adjudication** runs in the enclosing parent (or `root` inline). **Human Escalation** uses `vlv ask` and is answered **only by the human** (`vlv answer ... --as "$ROOT"` — never self-answered).
- **Non-`root` container handoff**:
  - Verify handback per [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) FIRST. On fresh-only hosts, a childless node with no handback path (e.g., hitting `budget.max_children` before spawning its first reviewer) MUST NOT yield on an unclaimable `breaker:<review_id>`: escalate if authorized below, else `close_unsealed`.
  - Keep `$SELF` `active` (never `ask` or `report --status failed` on handoff). Write `subtree`-scoped `breaker:<review_id>` on `$SELF` (`--supersedes "$PREV_BREAKER_NOTE_ID"` if a prior active breaker exists on `$SELF`), then end turn cleanly:
    ```sh
    vlv --state "$STATE" note add "$SELF" --attempt "$ATTEMPT" --scope subtree --topic "breaker:<review_id>" \
      --content '{"attempt":'"$ATTEMPT"',"breaker":"round_cap","round":3,"ledger_note_id":"note_12","unresolved":["R3-M1"],"rebuttals":[],"options":["prune_and_verify","grant_one_round","close_unsealed"]}' --as "$SELF"
    ```
- **Parent Audit & 5 Rulings**: Inspect artifact/diff, `review-ledger:<review_id>`, and unadjudicated `breaker:<review_id>` (`show "$TARGET"` / `note list --node "$TARGET"`). Audit **Domain Drift** & **Defensive Programming Creep** while keeping §3/§4 invariants (`0` Verified in-scope `Blocker`/`High`/`Medium` to seal; fresh review per substantive change):
  - **`seal`**: ONLY if an already-reviewed revision has `0` Verified in-scope `Blocker`/`High`/`Medium` without editing it (e.g., confirmed rebuttals or clean rollback to a qualifying reviewed revision).
  - **`prune_and_verify`**: Drift/defensive creep present and no adjudication extra round used: prune bloat, retain valid fixes, log out-of-scope items, run the single final round (`current_round + 1`).
  - **`grant_one_round`**: Converging (`0` Blockers) and no adjudication extra round used: grant at most **`+1` single final round** (`current_round + 1`), ONLY if effective `max_children` allows the reviewer (or after authorized `amend` on `budget.max_children`).
  - **`escalate_human`**: ONLY if an authorized Human Escalation condition holds; state which applies so the loop owner opens `vlv ask`.
  - **`close_unsealed`**: Cannot seal, no extra round allowed, no Human Escalation condition holds: update `review-ledger:<review_id>` via `--supersedes` (`"status":"unsealed"`, cumulative `dispositions` & `open_blocking`). Inline loop: keep parent `active`, return unsealed outcome. Dedicated container: settle/cancel children ([Flow D](../adapters.md#flow-d-safe-early-pruning)), call `report "$SELF" --status failed --attempt "$ATTEMPT" --summary "Closed unsealed; review-ledger:<review_id> (<note_id>)" --as "$SELF"` so parent handles via `needs_action` or `cancel`.
- **Mounting `ruling:<review_id>`**: Follow [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) for child rulings (`root` on `$TARGET`; non-`root` parent on `$PARENT` with `"target_node_id"`, citing `"breaker_note_id"`) and handback. **Inline `root` exception**: when `root` hosts inline (`$TARGET == "$ROOT"`), mount `ruling:<review_id>` on `"$ROOT"` citing **`"ledger_note_id"`** instead of `"breaker_note_id"` and act in the same turn.
- **Single final round cap (`current_round + 1`) & closure priority**: Before spawning the final reviewer for `grant_one_round`/`prune_and_verify`, update `review-ledger:<review_id>` via `--supersedes` (`"round_cap": current_round + 1`, `"adjudication_used": true`). Once it settles, evaluate closure in strict order (never spawn another round):
  1. **Human Escalation (`vlv ask`)** if an explicit §7 rule or Verified in-scope `Blocker`/`High` applies;
  2. **`seal`** (§4) if `0` Verified in-scope `Blocker`/`High`/`Medium` remain on the reviewed revision;
  3. **`close_unsealed`**.
- **Human Escalation (`vlv ask` / `vlv answer`)**:
  - **Allowlist**: Escalate ONLY if (1) an explicit §7 rule triggers, OR (2) Parent Adjudication is exhausted and Verified in-scope `Blocker`/`High` remain.
  - **Single ask owner**: Loop owner (`$SELF`) ALWAYS opens `vlv ask` on itself while `active` (non-`root` passes `--attempt "$ATTEMPT"`; inline `root` omits it), attaching round counts, `review-ledger:<review_id>` note ID (plus `breaker:<review_id>`/`ruling:<review_id>` if present), unresolved findings, rebuttals, and options, then ends turn cleanly.
  - **Continuation**: After human reply, `root` runs `answer <ask_id> --text "<decision>" --as "$ROOT"`. Inline `root` continues directly; non-`root` containers resume when parent sees `just_unblocked: true` in `next` and dispatches `resume` ([Parent Re-Dispatch Rule](../SKILL.md#parent-re-dispatch-rule)).

## 7. Domain Hooks & Composability

- **Domain hooks**: Workflows supply Slot 3 policies, Slot 4 exact baselines, and an explicit **Human Escalation allowlist** without altering `vlv` semantics.
- **Composability**: Nests inside [pipeline.md](pipeline.md) stages or downstream of [best-of-n.md](best-of-n.md) (on `depth=1` hosts, `root` hosts inline via `review-ledger:<review_id>` without calling `report done` on itself).
