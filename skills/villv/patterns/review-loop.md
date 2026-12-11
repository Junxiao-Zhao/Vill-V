# Pattern: `review-loop`

Iterative produce/revise <-> fresh read-only independent review loop with a single authoritative note-backed round ledger, 4-slot review briefs, 5-section reviewer output, executor refusal right, hard circuit breakers, and parent adjudication before human escalation.

## 1. Purpose & When to Use

Use `review-loop` for any high-value plan, specification, design, artifact, or analysis requiring independent defect discovery, scope discipline, and verified convergence across bounded rounds.

**When NOT to use:**
- Low-risk mechanical edits meeting an explicit exemption predicate defined by the parent workflow.
- Selecting one winner among competing parallel drafts — use [`best-of-n.md`](best-of-n.md).

## 2. Conceptual Harness Roles & Model Heterogeneity

| Conceptual Role | `vlv` Node State | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| **Coordinator / Driver** | `active` parent (`root` or dedicated container) | Own the single note-backed `review-ledger:<review_id>`, apply or delegate fixes, enforce refusal right & circuit breakers, and route tripped breakers to parent adjudication (or human escalation when explicit conditions apply) | Long-lived orchestrator tracking round counts and cumulative revision churn |
| **Producer** | `active` child (or `$PARENT` editing inline) | Produce or revise the target artifact strictly within the approved allowlist | Domain-appropriate author/implementer |
| **Fresh Independent Reviewer** | Brand-new `active` child every round | Read-only independent audit returning the 5-section output contract | Host harness routes to a strong reasoning model **heterogeneous** from the producer |

- **Model heterogeneity**: `vlv` does not store model identifiers. The host harness MUST route each fresh reviewer execution unit to a model distinct from the producer's model.

## 3. Topology, Stages & Note-Backed Round Ledger

```text
producer_r1 ──▶ reviewer_r1 (fresh worker, --after producer_r1)
                    │ [if Verified in-scope Blocker/High/Medium remain]
                    ▼
producer_r2 ──▶ reviewer_r2 (fresh worker, --after producer_r2)
```

- **When `--after` applies**: Pass `--after "$PRODUCER_ID"` ONLY when the producer is a sibling child node under `$PARENT`. When `$PARENT` itself authored the artifact or applied an inline revision, wait until the revision is ready and spawn the reviewer **without** `--after "$PARENT"` (a child cannot depend on its own parent).

### A. Single Authoritative Note-Backed Round Ledger (`review-ledger:<review_id>`)
Track round count, round cap (e.g., `round_cap = 3`), and the cumulative Disposition Ledger in **one** authoritative `subtree`-scoped note mounted on `$PARENT` scoped by `<review_id>` (e.g., `review-ledger:slice-a`) so multiple review loops under one parent/`root` never collide (do NOT maintain a duplicate ledger):
```sh
vlv --state "$STATE" note add "$PARENT" --attempt "$PARENT_ATTEMPT" \
  --scope subtree --topic "review-ledger:<review_id>" \
  --content '{"round":1,"round_cap":3,"status":"in_review","dispositions":[]}' \
  --as "$PARENT"
```
*(Omit `--attempt` when `$PARENT` is `root`.)*

On each subsequent round (or at sealing), `$PARENT` updates its own ledger note via `--supersedes "$PREV_LEDGER_NOTE_ID"` so newly spawned reviewers receive the current ledger on `vlv resume` (recovering it via `vlv --state "$STATE" note list --node "$SELF" --topic "review-ledger:<review_id>"` if `resume`'s default `--notes-limit 10` leaves `omitted_notes > 0`). Because `vlv note list` excludes superseded notes by default, inspect prior superseded snapshots explicitly with `vlv --state "$STATE" note list --node "$PARENT" --topic "review-ledger:<review_id>" --include-superseded`:
```sh
vlv --state "$STATE" note add "$PARENT" --attempt "$PARENT_ATTEMPT" \
  --scope subtree --topic "review-ledger:<review_id>" \
  --supersedes "$PREV_LEDGER_NOTE_ID" \
  --content '{"round":2,"round_cap":3,"status":"in_review","dispositions":[{"id":"R1-H1","disposition":"fixed","evidence":"..."}]}' \
  --as "$PARENT"
```

- **Tool-enforced safety bounds**: The coordinator enforces the round cap using the `review-ledger:<review_id>` note, while `vlv` enforces configured [`../SKILL.md`](../SKILL.md) §4 budgets on `$PARENT` (`budget.max_children` limits non-`cancelled` direct children — cancelled nodes free slots — and `budget.max_retries` caps in-place transient retries).
- **Clean reviewer crash/timeout recovery**:
  - If a reviewer crashes or times out without reporting a valid 5-section review (whether pre-claim `pending` or post-claim `active`), either follow [`../adapters.md`](../adapters.md) Flow C (stop live host job, `vlv fail "$REV_ID"` with `--target-attempt` bound to the failed execution, then `vlv retry "$REV_ID"` and dispatch `vlv resume "$REV_ID" --attempt <new_attempt> --as "$REV_ID"`), **OR** cancel via `vlv cancel "$REV_ID" [--attempt "$PARENT_ATTEMPT"] --as "$PARENT"` and spawn a fresh replacement (because `vlv` excludes `cancelled` nodes from the idempotency lookup, reusing the same `--key` or choosing a new one both work). Neither `retry` nor replacing a crashed `cancelled` reviewer consumes an extra review round in the `review-ledger:<review_id>` note.

### B. Fresh Reviewer & 4-Slot Review Brief
Every round MUST spawn a **brand-new** read-only reviewer node (never reuse or debate inside a prior reviewer session). Define the reviewer's minimal 5-field `Contract` (`goal`, plain-text `scope`, `acceptance`, `budget`, `inputs`) and pass all **4 mandatory slots** via `inputs` (naming `review-ledger:<review_id>`) and the ledger note:
```json
{
  "goal": "Round 2/3 independent read-only review",
  "scope": "Read-only audit of target artifact; do not modify files; return 5-section review report",
  "acceptance": "Complete 5-section review bound to exact baseline ref and disposition ledger",
  "budget": { "max_depth": 0, "max_children": 0, "max_retries": 1 },
  "inputs": ["briefs/round2_4slots.md", "note-topic:review-ledger:<review_id>", "artifact:baseline", "artifact:candidate_r2"]
}
```
```sh
# When producer is a sibling child node under $PARENT:
vlv --state "$STATE" spawn "$PARENT" --attempt "$PARENT_ATTEMPT" \
  --after "$PRODUCER_R2" --contract review_r2.json --key "review-<review_id>-r2" --as "$PARENT"

# When $PARENT itself authored the artifact or inline revision (omit --after):
vlv --state "$STATE" spawn "$PARENT" --attempt "$PARENT_ATTEMPT" \
  --contract review_r2.json --key "review-<review_id>-r2" --as "$PARENT"
```

Include all **4 mandatory slots** in the reviewer brief:
1. **Slot 1 — Objective & Explicit Scope/Allowlist**: Concrete goal, exact allowed/read-only target artifacts, and explicit non-modification boundaries.
2. **Slot 2 — Round & Disposition Ledger (`review-ledger:<review_id>`)**: Current round (`Round k/N`), the exact note topic `review-ledger:<review_id>` (so the reviewer can run `vlv --state "$STATE" note list --node "$SELF" --topic "review-ledger:<review_id>"` if `resume` reports `omitted_notes > 0`), and the full prior rounds' findings table instructing the reviewer not to re-raise closed items:
   ```markdown
   | ID | Round | Severity | Location | Issue | Disposition & Evidence |
   | :--- | :--- | :--- | :--- | :--- | :--- |
   | R1-H1 | 1 | High | `module_a:42` | Missing boundary check | Fixed in rev 2: added guard + verification |
   | R1-M1 | 1 | Medium | `module_b:10` | Pre-existing debt | Rebutted: outside target baseline; logged Follow-up |
   ```
3. **Slot 3 — Review Boundary Contract**:
   - Separate **introduced by this revision** vs. **pre-existing debt** (only verified, in-scope regressions introduced or widened here may block).
   - Enforce the **Single-Boundary Principle** for cross-cutting invariants (redaction, isolation, permissions, shared filters): fixes requiring synchronized patches or state flags across `>= 2` upstream callers/modules MUST be filed under `Architecture Escalation`, never patched in place.
   - Prohibit speculative defensive creep (redundant fallbacks, duplicate guards, uncontracted pre-reads, special-casing in generic layers).
   - Mandate the 5-Section Output Contract below.
4. **Slot 4 — Exact Baseline / Artifact Reference**: Concrete baseline vs. candidate artifact paths, revision IDs, or snapshot references so pre-existing issues are not misattributed.

### C. 5-Section Reviewer Output Contract
Require every reviewer to output these exact sections in order (write `None` when empty — never pad):
- **Summary Line**: `Blocker <a> · High <b> · Medium <c> · Suggestion <d>` (or `0 issues — Clean Review`).
1. **Findings** (in-scope, introduced by this revision only): Each item requires `ID`, `Severity` (`Blocker`/`High`/`Medium`/`Suggestion`), `Confidence` (`Verified` vs. `Unverified`), `Location`, `Trigger -> Failure`, `Evidence` (inspection trace or check run), and `Minimal Fix`. Only `Verified + In-Scope + Blocker/High/Medium` block sealing (`Suggestion` max 3, non-blocking; `Unverified` closes with an author explanation).
2. **Architecture Escalation**: Cross-cutting defects requiring `>= 2` upstream patches or a single-boundary redesign.
3. **Out-of-Scope Follow-up**: Pre-existing debt or out-of-scope improvements (non-blocking).
4. **Over-engineering / Defensive Creep** (mandatory subtraction check): Redundant guards, duplicate validation, or complexity to remove.
5. **Review Baseline & Verification Boundary**: Exact baseline/artifact examined plus checks actually run vs. unverified boundaries.

### D. Author Processing, Refusal Right & Sealing
- **Inspect reviewer output**: Read `last_report` via `vlv --state "$STATE" show "$REV_ID"` once `vlv next "$PARENT"` shows the reviewer settled.
- **Executor Refusal Right**: Refuse in-place fixes and reclassify items into Follow-up / Architecture Escalation (with concrete artifact, allowlist, or boundary evidence) when a finding:
  1. Is pre-existing system debt not introduced or widened by this revision;
  2. Requires editing artifacts/modules outside the approved scope/allowlist;
  3. Requires patching or adding state flags across `>= 2` upstream callers/modules;
  4. Requests speculative defensive checks or domain special-casing inside a generic layer without a concrete failure path.
- **Fix & Seal**: Never trade scope integrity to buy approval. Fix valid blocking items, re-run verification, update `review-ledger:<review_id>` via `--supersedes`, check all 4 circuit breakers below, and spawn Round `k+1` — or seal when `0` Verified in-scope blocking items remain per [`../SKILL.md`](../SKILL.md) §4's completion rule:
  - **Dedicated container**: verify `can_report_done: true` in `vlv next "$PARENT"` and call `vlv report "$PARENT"` (`status: done`).
  - **Inline-hosted review under `$PARENT`**: keep `$PARENT` `active` (do not call `report done`) and seal `review-ledger:<review_id>` via `--supersedes "$PREV_LEDGER_NOTE_ID"`, carrying forward cumulative `dispositions`:
    ```sh
    vlv --state "$STATE" note add "$PARENT" --attempt "$PARENT_ATTEMPT" \
      --scope subtree --topic "review-ledger:<review_id>" \
      --supersedes "$PREV_LEDGER_NOTE_ID" \
      --content '{"round":2,"round_cap":3,"status":"sealed","artifact_ref":"candidate_r2","open_blocking":0,"dispositions":[{"id":"R1-H1","disposition":"fixed","evidence":"..."}]}' \
      --as "$PARENT"
    ```

## 4. Parent Adjudication & Human Escalation

### 1. Governance Roles
- **Parent Adjudication**: Handled by the enclosing parent container, or directly by `root` when `root` hosts the loop inline (`depth=1`).
- **Human Escalation**: Persisted via `vlv ask` and answered **exclusively by the human** (recorded by `root` via `vlv answer --text ... --as "$ROOT"`). Neither `root` nor any parent may self-answer a `vlv ask`.

### 2. Default-to-Parent-Adjudication Flow
Whenever any §6 circuit breaker trips, **default to Parent Adjudication** unless a domain-defined explicit Human Escalation condition (§7) triggers directly.

- **Non-`root` container handoff** (without `vlv ask` or `report --status failed`):
  - **Verify handback availability first**: Confirm a parent handback path is available per [`../adapters.md`](../adapters.md) §2 & Flow C (host-level in-place continuation, or fresh dispatch once eligible under [`../SKILL.md`](../SKILL.md) §6's Parent Re-Dispatch Rule). If no handback path is available (for example, a childless node hitting `budget.max_children` before spawning its first reviewer on a fresh-dispatch-only host), do **not** yield on an unclaimable `breaker:<review_id>` note: apply §4's Human Escalation rules if an authorized escalation condition holds, or otherwise close unsealed (`close_unsealed`).
  - Keep `$SELF` `status = active` (never call `vlv ask` for routine breaker handoffs — avoids false human notification hooks; never call `vlv report --status failed` on handoff — preserves `retry_count` budget).
  - Record full breaker context (including the yielding `attempt`) in a `subtree`-scoped note on `$SELF` (if a prior `breaker:<review_id>` note exists on `$SELF`, pass `--supersedes "$PREV_BREAKER_NOTE_ID"` so only the active handoff remains un-superseded):
    ```sh
    vlv --state "$STATE" note add "$SELF" --attempt "$ATTEMPT" \
      --scope subtree --topic "breaker:<review_id>" \
      --content '{"attempt":'"$ATTEMPT"',"breaker":"round_cap","round":3,"ledger_note_id":"note_12","unresolved":["R3-M1"],"rebuttals":[],"options":["prune_and_verify","grant_one_round","close_unsealed"]}' \
      --as "$SELF"
    ```
  - End the turn cleanly so the parent reconciles eligibility and hands control back per [`../adapters.md`](../adapters.md) §2 & Flow C.

- **Parent Audit & Ruling** (executed by the parent container per [`../adapters.md`](../adapters.md) §2 & Flow C, or directly by `root` when hosting inline):
  - Inspect the candidate artifact/diff, `review-ledger:<review_id>`, and any unadjudicated `breaker:<review_id>` note (`vlv --state "$STATE" show "$TARGET"` and `vlv --state "$STATE" note list --node "$TARGET" --topic "breaker:<review_id>"` / `--topic "review-ledger:<review_id>"`).
  - Audit specifically for **Domain Drift** and **Defensive Programming Creep** (redundant guards, speculative fallbacks, duplicate validation, domain leaks into shared layers), while preserving both §3C (`0` Verified in-scope `Blocker`/`High`/`Medium` required to seal) and §5 (every substantive artifact change requires a fresh review round before sealing):
    - **`seal`**: Permitted ONLY when an already-reviewed artifact revision qualifies under §3C (`0` Verified in-scope `Blocker`/`High`/`Medium` remain without modifying the reviewed artifact — e.g., after confirming out-of-scope rebuttals in the disposition ledger, or rolling back cleanly to an unchanged earlier qualifying reviewed revision).
    - **`prune_and_verify`**: When domain drift or defensive programming creep is present (and no prior adjudication extra round has been used yet), rule to prune/roll back the bloat, retain valid in-scope fixes, log out-of-scope items to Follow-up / Architecture Escalation, and run the single permitted final review round (`current_round + 1`, subject to the budget rule below) to verify and seal the pruned revision.
    - **`grant_one_round`**: When findings are valid and converging (e.g., `0` Blockers remain) and no prior adjudication extra round has been used yet, grant **at most `+1` single final review round** (`current_round + 1`, hard cap — never open-ended), ONLY when the effective `max_children` budget across target and ancestors permits spawning the extra reviewer (or after an authorized `vlv amend` on the limiting node's `budget.max_children` within the run/ancestor ceiling).
    - **`escalate_human`**: Permitted ONLY when an authorized Human Escalation condition below holds (an explicit domain rule from §7, or Parent Adjudication is exhausted and Verified in-scope `Blocker` or `High` findings still remain). State which authorized condition applies so the loop owner opens the `vlv ask`.
    - **`close_unsealed`**: Apply whenever the candidate cannot seal under §3C/§5 (whether non-escalating blocking items such as Verified in-scope `Medium` remain, or a substantive revision cannot receive a required fresh review under an unraisable budget), no further review round is permitted, and no authorized Human Escalation condition holds. Do **not** bypass §3C/§5 to seal: update `review-ledger:<review_id>` via `--supersedes` with `"status":"unsealed"` (retaining cumulative `dispositions` and `open_blocking`), then close by topology:
      - **Inline-hosted loop**: keep the enclosing parent `active` and return the unsealed ledger outcome to the enclosing workflow.
      - **Dedicated review container** (whose contract requires sealing): settle all child nodes (or stop live units and `vlv cancel` non-terminal children per [`../adapters.md`](../adapters.md) Flow D), then call `vlv --state "$STATE" report "$SELF" --status failed --summary "Review loop closed unsealed; see review-ledger:<review_id> (<note_id>)" --attempt "$ATTEMPT" --as "$SELF"`. Because `failed` is recoverable (appearing in `needs_action` and still blocking `can_report_done` and `--after` dependents), the parent consumes the unsealed outcome from `needs_action` and either propagates failure or cancels the container via [`../adapters.md`](../adapters.md) Flow D (rewiring or cancelling `affected_dependents`) before continuing.
  - **Record the ruling note** (matching `vlv note add`'s `actor == target || actor == root` rule, and binding `"breaker_note_id"` for child handoffs to prevent replay):
    - When **`root` adjudicates a child container `$TARGET`**:
      ```sh
      vlv --state "$STATE" note add "$TARGET" \
        --scope subtree --topic "ruling:<review_id>" \
        --content '{"breaker_note_id":"note_15","action":"grant_one_round","rationale":"0 Blockers remain; converging on 1 verified High fix"}' \
        --as "$ROOT"
      ```
      *(When `root` hosts the loop inline where `$TARGET == "$ROOT"`, mount on `"$ROOT"` and replace `"breaker_note_id"` with `"ledger_note_id"` since inline loops emit no handoff breaker note.)*
    - When a **non-`root` parent `$PARENT` adjudicates child `$TARGET`**: mount `--scope subtree` on `$PARENT` itself (satisfying `actor == target`; `$TARGET` inherits the note via ancestor lookup; `"target_node_id"` + unique `<review_id>` topic prevent sibling collisions):
      ```sh
      vlv --state "$STATE" note add "$PARENT" --attempt "$PARENT_ATTEMPT" \
        --scope subtree --topic "ruling:<review_id>" \
        --content '{"target_node_id":"n4","breaker_note_id":"note_15","action":"prune_and_verify","rationale":"Roll back speculative guards in shared layer, retain R2-H1 fix, run final verification round"}' \
        --as "$PARENT"
      ```
  - **Executing the ruling**:
    - **Inline `root` loop (`depth=1`)**: `root` performs the audit directly, writes `ruling:<review_id>` on itself, does NOT call `vlv ask` (unless ruling `escalate_human`), and acts on its ruling in the same turn.
    - **Non-`root` container**: The parent hands control back per [`../adapters.md`](../adapters.md) §2 & Flow C.
    - **Single final round cap (`current_round + 1`)**: When executing `grant_one_round` or `prune_and_verify`, the loop owner updates `review-ledger:<review_id>` via `--supersedes` setting `"round_cap"` to **`current_round + 1`** and `"adjudication_used": true` before spawning that single final reviewer. Once that final round completes, evaluate closure in strict priority order — never spawning another round:
      1. Apply §4's Human Escalation rules (`vlv ask`) first if an explicit domain escalation rule (§7) or Verified in-scope `Blocker`/`High` finding applies;
      2. Otherwise **seal** per §3D if `0` Verified in-scope `Blocker`/`High`/`Medium` remain on the reviewed revision;
      3. Otherwise **`close_unsealed`**.

### 3. Human Escalation (`vlv ask` / `vlv answer`)
- Escalate to the human ONLY when one of these two authorized conditions holds:
  1. A domain-defined **Human Escalation** rule (§7) triggers (e.g., required human approval gate, unplanned cross-boundary expansion, relaxing a hard quality gate, or missing required verification hook); OR
  2. **Post-adjudication blocker**: Parent Adjudication (pruning/rollback or the single granted final round) is exhausted and Verified in-scope `Blocker` or `High` findings still remain.
- **Single ask owner**: The **loop owner** (`$SELF`) ALWAYS opens the `vlv ask` on itself while `status: active` (satisfying `actor == target` and ensuring `just_unblocked($SELF)` drives the unblock path). When a parent rules `escalate_human`, the ruling identifies which authorized condition (1 or 2) applies and hands control back to `$SELF` to open the ask:
  - **Non-`root` loop owner** (mandatory `--attempt "$ATTEMPT"`):
    ```sh
    vlv --state "$STATE" ask "$SELF" --attempt "$ATTEMPT" \
      --question "Post-adjudication blocker on <review_id> (ledger note_18, ruling note_19): <summary & decision options>" \
      --as "$SELF"
    ```
  - **Inline `root` loop owner** (omit `--attempt`):
    ```sh
    vlv --state "$STATE" ask "$ROOT" \
      --question "Post-adjudication blocker on <review_id> (ledger note_18, ruling note_19): <summary & decision options>" \
      --as "$ROOT"
    ```
- Attach round counts, the `review-ledger:<review_id>` note ID (plus `breaker:<review_id>` and `ruling:<review_id>` note IDs when present on the active path), unresolved findings, refusal rebuttals, and concrete options, then end the turn cleanly.
- `vlv ask` / `vlv answer` are **strictly human-only**: resume, amend scope, or terminate ONLY after the human replies and `root` persists:
  ```sh
  vlv --state "$STATE" answer <ask_id> --text "<human decision>" --as "$ROOT"
  ```
  - **Inline `root` loop**: `root` has no parent and never calls `resume`; after recording `vlv answer`, `root` continues directly in its own turn.
  - **Non-`root` container**: follow [`../SKILL.md`](../SKILL.md) §6 — once `own_blockers_empty(container)` holds, its parent observes `just_unblocked: true` in `vlv next` and dispatches `vlv resume` with the container's current `attempt`.

## 5. Check & Verification Nodes

- The fresh heterogeneous reviewer (`--after <producer>` when producer is a sibling child) is the round check node.
- Bind every sealing decision strictly to the exact artifact revision examined; any substantive change to the reviewed artifact requires a fresh review round.

## 6. Circuit Breakers

Track these metrics in the `review-ledger:<review_id>` note after every round. Stop immediately when **any** breaker triggers and route to **Parent Adjudication** by default (§4), reserving `vlv ask` strictly for explicit domain Human Escalation rules (§7) or post-adjudication `Blocker`/`High`:

| Breaker | Threshold | Immediate Action |
| :--- | :--- | :--- |
| **Round Cap** (ledger + `budget`) | Ledger reaches round cap (e.g., `3/3`) unsealed, or `budget.max_children` / `budget.max_retries` ceiling reached | Halt loop; route to Parent Adjudication per §4 |
| **Domain Drift** (model) | `2` consecutive rounds spawn new edge-case `High` findings in the same domain | Halt loop; route to Parent Adjudication per §4 to audit for drift or design flaws |
| **Excessive Revision Churn** (model) | Cumulative revision scope or churn expands disproportionately relative to the original submission without converging | Halt loop before further bloat; route to Parent Adjudication per §4 to audit defensive creep |
| **Scope Creep / Stalemate** (model) | Fix exits allowlist, injects domain special-cases into shared layers, needs `>= 2` upstream patches, or reviewer blocks on a rebutted out-of-scope item | Refuse expansion; route to Parent Adjudication per §4 (or direct §4 Human Escalation if an explicit §7 rule triggers) |

## 7. Domain Hooks & Composability

- **Domain hooks**: Domain-specific workflows may supply binding review policies in Slot 3, exact artifact baselines in Slot 4, and an explicit **Human Escalation allowlist** (conditions that bypass or follow Parent Adjudication to trigger `vlv ask`) without altering `vlv` semantics.
- **Composability**: Nests inside [`pipeline.md`](pipeline.md) stages or downstream of [`best-of-n.md`](best-of-n.md) (on `depth=1` hosts, `root` hosts the loop inline using `review-ledger:<review_id>` without calling `report done` on itself).
