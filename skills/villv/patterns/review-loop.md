# Pattern: `review-loop`

Iterative produce/revise <-> fresh read-only independent review loop with a single authoritative note-backed round ledger, 4-slot review briefs, 5-section reviewer output, executor refusal right, and hard circuit breakers.

## 1. Purpose & When to Use

Use `review-loop` for any high-value plan, specification, design, artifact, or analysis requiring independent defect discovery, scope discipline, and verified convergence across bounded rounds.

**When NOT to use:**
- Low-risk mechanical edits meeting an explicit exemption predicate defined by the parent workflow.
- Selecting one winner among competing parallel drafts — use [`best-of-n.md`](best-of-n.md).

## 2. Conceptual Harness Roles & Model Heterogeneity

| Conceptual Role | `vlv` Node State | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| **Coordinator / Driver** | `active` parent (`root` or dedicated container) | Own the single note-backed `review-ledger:<review_id>`, apply or delegate fixes, enforce refusal right & circuit breakers | Long-lived orchestrator tracking round counts and cumulative revision churn |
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

## 4. Human Ask Points

- Call `vlv ask "$SELF" [--attempt "$ATTEMPT"] --question "..." --as "$SELF"` immediately (while `status: active`) whenever any hard circuit breaker trips, attaching round counts, the `review-ledger:<review_id>` note ID, unresolved findings, refusal rebuttals, and decision options, then end the turn cleanly.
- Resume, amend scope, or terminate only after `root` persists `vlv answer <ask_id> ... --as "$ROOT"`:
  - **When `root` hosts the loop inline**: `root` has no parent and never calls `resume`; once `root` records `vlv answer`, `root` continues directly in its own turn.
  - **When a non-`root` container hosts the loop**: follow [`../SKILL.md`](../SKILL.md) §6 — once `own_blockers_empty(container)` holds, its parent observes `just_unblocked: true` in `vlv next` and dispatches `vlv resume` with the container's current `attempt`.

## 5. Check & Verification Nodes

- The fresh heterogeneous reviewer (`--after <producer>` when producer is a sibling child) is the round check node.
- Bind every sealing decision strictly to the exact artifact revision examined; any substantive change to the reviewed artifact requires a fresh review round.

## 6. Circuit Breakers

Track these metrics in the `review-ledger:<review_id>` note after every round. Stop immediately and call `vlv ask` (while `active`) when **any** breaker triggers:

| Breaker | Threshold | Immediate Action |
| :--- | :--- | :--- |
| **Round Cap** (ledger + `budget`) | Ledger reaches round cap (e.g., `3/3`) unsealed, or `budget.max_children` / `budget.max_retries` ceiling reached | Stop loop; `vlv ask` with unresolved findings & options |
| **Domain Drift** (model) | `2` consecutive rounds spawn new edge-case `High` findings in the same domain | Halt loop; escalate as design flaw or split candidate |
| **Excessive Revision Churn** (model) | Cumulative revision scope or churn expands disproportionately relative to the original submission without converging | Halt loop before further bloat |
| **Scope Creep / Stalemate** (model) | Fix exits allowlist, injects domain special-cases into shared layers, needs `>= 2` upstream patches, or reviewer blocks on a rebutted out-of-scope item | Refuse expansion; escalate via `vlv ask` |

## 7. Domain Hooks & Composability

- **Domain hooks**: Domain-specific workflows may supply binding review policies in Slot 3 and exact artifact baselines in Slot 4 without altering `vlv` semantics.
- **Composability**: Nests inside [`pipeline.md`](pipeline.md) stages or downstream of [`best-of-n.md`](best-of-n.md) (on `depth=1` hosts, `root` hosts the loop inline using `review-ledger:<review_id>` without calling `report done` on itself).
