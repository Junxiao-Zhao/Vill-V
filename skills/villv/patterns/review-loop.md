# Pattern: review-loop

Iterative produce/revise <-> fresh read-only review loop with a note-backed round ledger, single-body persistent reports, 4-slot briefs, 5-section output, refusal right, circuit breakers, and parent adjudication before human escalation.

## 1. Purpose & Roles

Use `review-loop` for plans, specs, designs, artifacts, or analyses needing independent defect discovery, scope discipline, and bounded convergence. **Skip for:** low-risk mechanical edits meeting a domain exemption predicate, or picking one winner among parallel drafts ([best-of-n.md](best-of-n.md)).

| Role | `vlv` State | Responsibility | Routing |
|:---|:---|:---|:---|
| **Coordinator / Driver** | `active` (`root`/container) | Own `review-ledger:<review_id>`, apply/delegate fixes, inspect referenced reports, enforce refusal & breakers, route to adjudication or escalation | Long-lived orchestrator tracking rounds & churn |
| **Producer** | `active` child (or `$PARENT` inline) | Produce/revise target within declared scope boundary | Domain author/implementer |
| **Fresh Reviewer** | Brand-new `active` child/round | Read-only audit writing single-body report at assigned persistent path | Host routes to model **heterogeneous** from producer (default; domain-overridable in §7) |

- **Generic core vs. domain overrides**: `review-loop` keeps its **core invariants** fixed across domains: a fresh reviewer session per round, explicit baseline/revision reference, bounded scoped inputs, read-only reviewed target, bounded rounds, evidence-based findings, refusal right, a single `review-ledger:<review_id>`, and explicit non-passing exit (`close_unsealed` or authorized escalation). Explicit **domain-overridable choices** (declared at domain entry under user authorization and hard domain gates; no policy DSL) are: round cap, sealing/acceptance threshold, model heterogeneity vs. same-model, blind review & history visibility, brief/report format, Slot 3 boundary thresholds, and parent adjudication authority (including forbidding parent override or sealing). When unoverridden, defaults remain: independent heterogeneous model, 4-slot brief, 5-section report, and `0` Verified in-scope `Blocker`/`High`/`Medium` to seal.
- **Model heterogeneity & blinding boundary**: `vlv` stores no model IDs and `vlv` note `scope` (`run`/`subtree`) controls query visibility only — it does **NOT** provide identity isolation or strong blinding (`topic`, `author_node_id`, `contract`, and `show`/`note list` metadata can expose provenance). Fresh session, model heterogeneity, and blind review are independent choices: domains requiring blind review MUST supply anonymized inputs externally, restrict host read access to unrelated files/state, and avoid forcing full ledger history or `k/N` round numbers onto blind reviewers.

## 2. Topology & Note-Backed Round Ledger

```text
producer_r1 ──▶ reviewer_r1 (--after producer_r1) ──▶ [Verified blocking finding] ──▶ producer_r2 ──▶ reviewer_r2
```

- **`--after` rule**: Pass `--after "$PRODUCER_ID"` ONLY if producer is a sibling child under `$PARENT`; omit `--after` when `$PARENT` authored/revised inline (never `--after "$PARENT"`).
- **Single authoritative ledger (`review-ledger:<review_id>`)**: Track `round`, `round_cap` (default `3`), `status`, `open_blocking`, and cumulative `dispositions` in **one** `subtree`-scoped note on `$PARENT` (omit `--attempt` for `root`; receipt returns `note_id`):
  ```sh
  vlv --state "$STATE" note add "$PARENT" [--attempt "$PARENT_ATTEMPT"] --scope subtree \
    --topic "review-ledger:<review_id>" --content '{"round":1,"round_cap":3,"status":"in_review","open_blocking":0,"dispositions":[]}' --as "$PARENT"
  ```
  Update via `--supersedes "$PREV_LEDGER_NOTE_ID"`; view history via `--include-superseded`. Because `resume` and default `show` return `NoteIndex` without `content` **even when `omitted_notes == 0`**, any reviewer or owner needing `review-ledger:<review_id>` MUST run `vlv --state "$STATE" note list --node "$SELF" --topic "review-ledger:<review_id>"` (raising `--limit` to `total_matching` if `omitted_notes > 0`), unless excluded by domain blind-review rules.
- **Cross-node ledger continuation**: If a new owner continues the **same** review revision after a prior owner is terminal (`done`/`cancelled`) or replaced, it does NOT inherit old `subtree` notes and MUST **never** `--supersedes` across mount nodes (`GUARDRAIL_VIOLATION` / `INVALID_STATUS`; [cli-reference.md](../references/cli-reference.md#2-all-14-commands--flags)). Keep the old ledger read-only (`vlv --state "$STATE" note list --node "$OLD_OWNER" --scope subtree --topic "review-ledger:<review_id>"`), and mount a fresh note on `$NEW_OWNER` (or `--supersedes` `$NEW_OWNER`'s own local note if present) carrying **`"prior_ledger_note_id":"<old_note_id>"`** and **`"carried_from_node":"<old_owner_id>"`**, while preserving **`status`** (e.g., `"sealed"` or `"in_review"`), **`open_blocking`** (when present), **`round`**, **`round_cap`**, **`adjudication_used`**, and cumulative **`dispositions`** across same-revision handoffs (never reset the same review's round budget by changing owner).
- **Budgets & crash recovery**: `budget.max_children` caps non-`cancelled` children (`cancelled` frees slots); `budget.max_retries` caps retries. On reviewer crash/timeout (`pending`/`active`) without its required report, follow [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) (`fail --target-attempt` + `retry` + `resume`) OR `cancel "$REV_ID"` and spawn replacement (same/new `--key`). Neither consumes a round.

## 3. Fresh Reviewer Brief & 5-Section Output Contract

Spawn a **brand-new** read-only reviewer each round (never reuse/debate in a prior session) with a 5-field `Contract` (`goal`, plain-text `scope`, `acceptance`, `budget`, `inputs`) and **4 mandatory slots** (unless overridden under §7):
```sh
vlv --state "$STATE" spawn "$PARENT" [--attempt "$PARENT_ATTEMPT"] [--after "$PRODUCER_R2"] \
  --contract review_r2.json --key "review-<review_id>-r2" --as "$PARENT"
```
1. **Slot 1 — Objective, Scope Boundary & Report Path**: Goal, read-only targets, declared modification/review boundaries, and the reviewer's assigned persistent report path outside temporary worktrees (e.g., `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/review.md`).
2. **Slot 2 — Round & Disposition Ledger (`review-ledger:<review_id>`)**: `Round k/N`, topic `review-ledger:<review_id>` (instruct non-blind reviewers to run `vlv note list --node "$SELF" --topic "review-ledger:<review_id>"` because `resume` omits note bodies even when `omitted_notes == 0`), and prior findings table (`ID | Round | Severity | Location | Issue | Disposition & Evidence`) barring re-raising closed items. *(For blind reviews, omit `k/N` and full ledger history, passing only domain-cropped anonymized evidence.)*
3. **Slot 3 — Review Boundary Contract**: Separate **introduced here** vs **pre-existing debt** (only verified in-scope regressions block). Enforce **Single-Boundary Principle** (fixes needing cross-cutting redesign beyond the current review boundary -> `Architecture Escalation`). Prohibit speculative defensive creep. Mandate the 5-Section Output Contract (or domain rubric).
4. **Slot 4 — Exact Baseline / Artifact Reference**: Baseline vs candidate paths, revisions, or snapshots.

**Single-Body Persistent Report & 5-Section Output Contract** (write `None` when empty; never pad):
- Reviewer writes **ONLY** its assigned persistent report file (per-attempt path so retries never overwrite prior attempts) and `vlv` state (keeping the reviewed target read-only).
- Write the full 5-section body **once** to the assigned persistent path; pipe JSON containing `status`, a concise `summary` (tally line + brief takeaway), and the persistent path in `outputs` (`["<persistent_report_path>"]`) via stdin to `vlv --state "$STATE" report "$SELF" --file - --attempt "$ATTEMPT" --contract-version "$CONTRACT_VER" --as "$SELF"`. No extra report file is needed; **never duplicate the full body** across `summary`, chat replies, and `vlv note` bodies.
- **Summary Line**: `Blocker <a> · High <b> · Medium <c> · Suggestion <d>` (or `0 issues — Clean Review`).
1. **Findings** (in-scope, introduced here only): `ID`, `Severity` (`Blocker`/`High`/`Medium`/`Suggestion`), `Confidence` (`Verified`/`Unverified`), `Location`, `Trigger -> Failure`, `Evidence`, `Minimal Fix`. By default, only `Verified + In-Scope + Blocker/High/Medium` block sealing (`Suggestion` max 3, non-blocking; `Unverified` closes with author explanation).
2. **Architecture Escalation**: Cross-cutting defects requiring synchronized changes beyond the current review boundary or single-boundary redesign.
3. **Out-of-Scope Follow-up**: Pre-existing debt or out-of-scope improvements (non-blocking).
4. **Over-engineering / Defensive Creep** (subtraction check): Redundant guards, duplicate validation, or bloat to remove.
5. **Review Baseline & Verification Boundary**: Baseline/artifact examined; checks run vs unverified boundaries.

## 4. Author Processing, Refusal Right & Sealing

- **Inspect**: When settled in `vlv next "$PARENT"`, read flat `data.last_report` (`summary`, `outputs`) via `vlv --state "$STATE" show "$REV_ID"` AND read the referenced persistent report file. Never accept from a short `summary` if the required report is missing or unreadable, and **never equate reviewer `status: "done"` with review approval**.
- **Executor Refusal Right**: Refuse in-place fixes and reclassify to Follow-up / Architecture Escalation (with evidence) when a finding: (1) is pre-existing debt not introduced/widened here; (2) needs edits outside the declared scope/target boundary; (3) needs cross-cutting changes beyond the current review boundary; or (4) asks for speculative defensive checks or domain special-casing in a generic layer without a concrete failure.
- **Fix & Seal**: Never trade scope integrity for approval. Bind sealing strictly to the exact revision examined; any substantive change needs a fresh review round before sealing. Fix valid blocking items, re-verify, update `review-ledger:<review_id>` via `--supersedes`, check §5 breakers, and spawn Round `k+1` — or seal when the qualifying threshold holds (default `0` Verified in-scope `Blocker`/`High`/`Medium`; [../SKILL.md](../SKILL.md#dedicated-container-vs-inline-coordinator-lifecycle)):
  - **Dedicated container**: confirm `can_report_done: true` in `vlv next "$PARENT"`, call `report "$PARENT" --status done ...`.
  - **Inline loop**: keep `$PARENT` `active` (no `report done`) and seal `review-ledger:<review_id>` via `--supersedes "$PREV_LEDGER_NOTE_ID"` (`"status":"sealed"`, `"open_blocking":0`, cumulative `dispositions`).

## 5. Circuit Breakers

Update `review-ledger:<review_id>` metrics each round. Halt if **any** breaker trips and route to **Parent Adjudication (§6)** (reserving `vlv ask` for §7 rules or post-adjudication `Blocker`/`High`):

| Breaker | Threshold | Immediate Action |
|:---|:---|:---|
| **Round Cap** (ledger + `budget`) | Ledger hits cap unsealed, or `budget.max_children`/`max_retries` hit | Halt; route to §6 |
| **Domain Drift** (model) | `2` consecutive rounds spawn new edge-case `High` or ungrounded expansion in same domain | Halt; route to §6 |
| **Excessive Revision Churn** (model) | Non-converging revision churn grows disproportionately across rounds | Halt; route to §6 |
| **Scope Creep / Stalemate** (model) | Fix exits declared scope, leaks domain logic across boundaries, requires cross-boundary redesign, or blocks on rebutted out-of-scope item | Refuse; route to §6 (or Human Escalation if §7 rule triggers) |

## 6. Parent Adjudication & Human Escalation

- **Governance roles**: **Parent Adjudication** runs in the enclosing parent (or `root` inline), bounded by any §7 domain restrictions (domains may forbid parent override or sealing). **Human Escalation** uses `vlv ask` and is answered **only by the human** (`vlv answer ... --as "$ROOT"` — never self-answered).
- **Non-`root` container handoff**:
  - Verify handback per [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) FIRST. On fresh-only hosts, a childless node without handback (e.g., hitting `budget.max_children` before its first reviewer) MUST NOT yield on an unclaimable `breaker:<review_id>`: escalate if authorized below, else `close_unsealed`.
  - Keep `$SELF` `active` (never `ask` or `report --status failed` on handoff). Write `subtree`-scoped `breaker:<review_id>` on `$SELF` (`--supersedes "$PREV_BREAKER_NOTE_ID"` if a prior active breaker exists on `$SELF`), then end turn cleanly:
    ```sh
    vlv --state "$STATE" note add "$SELF" --attempt "$ATTEMPT" --scope subtree --topic "breaker:<review_id>" \
      --content '{"attempt":'"$ATTEMPT"',"breaker":"round_cap","round":3,"ledger_note_id":"note_12","unresolved":["R3-M1"],"rebuttals":[],"options":["prune_and_verify","grant_one_round","close_unsealed"]}' --as "$SELF"
    ```
- **Parent Audit & 5 Rulings**: Inspect target artifact/revision, referenced review report, `review-ledger:<review_id>`, and unadjudicated `breaker:<review_id>` (`vlv note list --node "$TARGET" --scope subtree`, since `show "$TARGET"` returns `NoteIndex` without `content`). Audit **Domain Drift** & **Defensive Creep** while keeping §3/§4 invariants (default `0` Verified in-scope `Blocker`/`High`/`Medium` to seal unless overridden in §7; fresh review per substantive revision change):
  - **`seal`**: ONLY if authorized by domain rules and an already-reviewed revision meets the sealing threshold unedited (e.g., confirmed rebuttals or rollback to a qualifying reviewed revision). Forbidden where domain §7 disallows parent override/sealing.
  - **`prune_and_verify`**: Drift/defensive creep present, no extra round used: prune bloat, retain valid fixes, log out-of-scope items, run final round (`current_round + 1`; `max_children` precondition below).
  - **`grant_one_round`**: Converging (`0` Blockers), no extra round used: grant at most **`+1` final round** (`current_round + 1`; `max_children` precondition below).
  - **`escalate_human`**: ONLY if an authorized Human Escalation condition holds; state which applies so the loop owner opens `vlv ask`.
  - **`close_unsealed`**: Cannot seal, no extra round allowed (or parent override forbidden), no Human Escalation holds: update `review-ledger:<review_id>` via `--supersedes` (`"status":"unsealed"`, cumulative `dispositions` & `open_blocking`). Inline loop: keep parent `active`, return unsealed. Dedicated container: settle/cancel children ([Flow D](../adapters.md#flow-d-safe-early-pruning)), `report "$SELF" --status failed --attempt "$ATTEMPT" --summary "Closed unsealed; review-ledger:<review_id> (<note_id>)" --as "$SELF"` for parent `needs_action`/`cancel`.
- **Mounting `ruling:<review_id>`**: Follow [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) for child ruling mounts and handback. **Inline `root` exception**: when `root` hosts inline (`$TARGET == "$ROOT"`), mount `ruling:<review_id>` on `"$ROOT"` citing **`"ledger_note_id"`** instead of `"breaker_note_id"` and act in the same turn.
- **Single final round cap (`current_round + 1`) & closure priority**: Before recording `"adjudication_used": true` (`"round_cap": current_round + 1`) via `--supersedes` on `review-ledger:<review_id>` and spawning the final reviewer (`prune_and_verify` or `grant_one_round`), verify effective `budget.max_children` across target and ancestors allows spawning that reviewer (or raise via authorized `vlv amend` on `budget.max_children` within ancestor/run ceilings); else fall back to `close_unsealed` or authorized `escalate_human`. Once settled, evaluate closure in strict order (never spawn another round):
  1. **Human Escalation (`vlv ask`)** if an explicit §7 rule or Verified in-scope `Blocker`/`High` applies;
  2. **`seal`** (§4) if authorized and the reviewed revision satisfies the sealing threshold;
  3. **`close_unsealed`**.
- **Human Escalation (`vlv ask` / `vlv answer`)**:
  - **Authorized triggers**: Escalate ONLY if (1) an explicit §7 rule triggers, OR (2) Parent Adjudication is exhausted and Verified in-scope `Blocker`/`High` remain.
  - **Single ask owner**: Loop owner (`$SELF`) ALWAYS opens `vlv ask` on itself while `active` (non-`root` passes `--attempt "$ATTEMPT"`; inline `root` omits it), attaching round counts, `review-ledger:<review_id>` `note_id` (plus `breaker:<review_id>`/`ruling:<review_id>` if present), unresolved findings, rebuttals, and options, then ends turn cleanly.
  - **Continuation**: After human reply, `root` runs `answer <ask_id> --text "<decision>" --as "$ROOT"`. Inline `root` continues directly without `resume`; non-`root` containers resume when parent sees `just_unblocked: true` in `next` and dispatches CAS `resume` ([Parent Re-Dispatch Rule](../SKILL.md#parent-re-dispatch-rule)), reading answers from `data.asks[]` by `ask.attempt`.

## 7. Domain Hooks & Composability

- **Domain hooks** (declared explicitly at domain entry under user authorization and hard domain gates; no policy DSL): Workflows may override **round cap**, **sealing/acceptance threshold**, **model heterogeneity vs. same-model**, **blind review & history visibility** (supplying anonymized inputs and host read restrictions, since `vlv` note scopes do not isolate identity), **brief/report format**, **Slot 3 boundary thresholds**, **Slot 4 exact baselines**, **parent adjudication authority** (including forbidding parent override/sealing), and an explicit **Human Escalation trigger list** without altering `vlv` semantics.
- **Composability**: Nests inside [pipeline.md](pipeline.md) stages or downstream of [best-of-n.md](best-of-n.md) (on `depth=1` hosts, `root` hosts inline via `review-ledger:<review_id>` without calling `report done` on itself).
