# Pattern: `review-loop`

Iterative produce/revise ↔ fresh read-only independent review loop with tool-enforced round caps, `differ_from` heterogeneity checks, 4-slot review briefs, 5-section reviewer output, executor refusal right, and hard circuit breakers.

## 1. Purpose & When to Use

Use `review-loop` for any high-value plan, diff, specification, or analysis requiring independent defect discovery, scope discipline, and verified convergence across bounded rounds.

**When NOT to use:**
- Low-risk mechanical edits meeting an explicit exemption predicate defined by the parent template (e.g., [`mr-delivery.md`](mr-delivery.md) plan-review exemption).
- Selecting one winner among competing parallel drafts — use [`best-of-n.md`](best-of-n.md).

## 2. Roles & Routing (`run.roles`)

| Role Key | Node Kind | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| `driver` | `thread` (parent) | Own Disposition Ledger, apply or delegate fixes, enforce refusal right & circuit breakers | Long-lived orchestrator tracking round counts and cumulative fix size |
| `producer` | `worker` or `thread` | Produce or revise the artifact/diff strictly within the approved allowlist | Domain-appropriate author/implementer |
| `reviewer` | `worker` (fresh every round) | Read-only independent audit returning the 5-section output contract | Strong reasoning model **heterogeneous** from `producer` via `differ_from` |

- **Model heterogeneity**: Every reviewer contract MUST set `role: <reviewer_role>` and `differ_from: [<producer_node_id...>]`. When the reviewer executes `vlv resume <node> --model <actual_model>`, `vlv` emits a read-only `warnings` entry if its actual model matches any listed producer node.

## 3. Topology, Stages, Dependencies & Gathering

```text
producer_r1 ──▶ reviewer_r1 (fresh worker, --round review, differ_from: [producer_r1])
                    │ [if Verified in-scope Blocker/High/Medium remain]
                    ▼
producer_r2 ──▶ reviewer_r2 (fresh worker, --round review, differ_from: [producer_r1, producer_r2])
```
- Note: Pass `--after <producer_id>` **only** when the producer is a separate child/sibling node distinct from `$PARENT`. When `$PARENT` itself authored the artifact or applied an inline revision (e.g., `mr_driver` authoring a plan or small inline fix), wait until the artifact is ready and spawn `reviewer` **without `--after`**, while still setting `"differ_from": ["<parent_id>"]` (`vlv spawn` rejects `--after <parent>` with `INVALID_DEPENDENCY`, exit `3`).

### A. Tool-Enforced Round Cap (`max_rounds.<loop>`)
Declare `budget.max_rounds.<loop>` (e.g., `max_rounds.review = 3`) on the loop parent and spawn each review attempt with `--round <loop>`:
```json
{
  "goal": "Round 2/3 independent read-only review",
  "scope": "Read-only audit of target files; return 5-section review report",
  "acceptance": "Complete 5-section review bound to baseline and disposition ledger",
  "budget": { "max_depth": 1 },
  "role": "reviewer",
  "differ_from": ["producer_r1", "producer_r2"],
  "inputs": ["briefs/round2_4slots.md", "baseline_ref"]
}
```
```sh
# When producer is a separate child/sibling node distinct from $PARENT:
vlv --state "$STATE" --as "$SELF" spawn "$PARENT" \
  --kind worker --role reviewer --after "$PRODUCER_R2" --round review \
  --contract review_r2.json --key "review-r2"

# When $PARENT itself authored the artifact / inline fix, omit --after (after artifact is ready)
# and set "differ_from": ["<parent_id>"] in the contract (since --after "$PARENT" exits 3 / INVALID_DEPENDENCY):
vlv --state "$STATE" --as "$SELF" spawn "$PARENT" \
  --kind worker --role reviewer --round review \
  --contract review_r2.json --key "review-r2"
```
- `vlv` counts only **non-`cancelled`** nodes per `(parent, loop)`:
  - If a reviewer crashes or times out without returning a valid 5-section review, run `vlv cancel <rev_id>` before re-spawning with the same `--round <loop>` and a **new `--key`** (e.g., `--key "review-r2-b"`), because `vlv spawn` looks up `(parent, key)` across all nodes including `cancelled` and would otherwise return `idempotent_reused: true` on the cancelled node; calling `vlv resume` on a `cancelled` node returns exit code `0` (`ok: true`) with a `TERMINAL_NODE` warning while leaving the node `cancelled` (do NOT rely on a non-zero exit code to detect that the node cannot continue). Only reuse the exact same `--key` when retrying the identical `spawn` request itself, or reset a transient error in place via `vlv retry <rev_id>` — neither `cancel` + new-key replacement nor `retry` consumes an extra round.
  - Attempting to spawn beyond `max_rounds.<loop>` exits `3` (rule rejection).

### B. Fresh Reviewer & 4-Slot Review Brief
Every round MUST spawn a **brand-new** read-only `worker` (never reuse or debate in a prior reviewer session). Include all **4 mandatory slots** in the reviewer's `contract` / referenced brief:
1. **Slot 1 — Objective & Explicit Allowlist**: Concrete goal, exact editable paths, and explicit `0 diff` redlines.
2. **Slot 2 — Round & Disposition Ledger**: Current round (`Round k/N`) plus full prior rounds' findings table, instructing the reviewer not to re-raise closed items:
   ```markdown
   | ID | Round | Severity | Location | Issue | Disposition & Evidence |
   | :--- | :--- | :--- | :--- | :--- | :--- |
   | R1-H1 | 1 | High | `src/a.rs:42` | Nil check missing | Fixed in `<ref>`: added guard + unit test |
   | R1-M1 | 1 | Medium | `src/b.rs:10` | Pre-existing lint | Rebutted: outside diff baseline; logged Follow-up |
   ```
3. **Slot 3 — Review Boundary Contract**:
   - Separate **introduced by this plan/diff** vs. **pre-existing debt** (only verified, in-scope regressions introduced or widened here may block).
   - Enforce the **Single-Boundary Principle** for cross-cutting invariants (redaction, isolation, permissions, shared filters): fixes requiring synchronized patches or state flags across `>= 2` upstream callers/modules MUST be filed under `Architecture Escalation`, never patched in place.
   - Prohibit speculative defensive creep (redundant fallbacks, duplicate guards, uncontracted pre-reads, domain hacks in generic layers).
   - Mandate the 5-Section Output Contract below.
4. **Slot 4 — Exact Review Baseline**: Concrete `<BASE_SHA>...<HEAD_SHA>` range or exact plan/artifact path so pre-existing code is not misattributed.

### C. 5-Section Reviewer Output Contract
Require every reviewer to output these exact sections in order (write `None` when empty — never pad):
- **Summary Line**: `Blocker <a> · High <b> · Medium <c> · Suggestion <d>` (or `0 issues — Clean Review`).
1. **Findings** (in-scope, introduced by this revision only): Each item requires `ID`, `Severity` (`Blocker`/`High`/`Medium`/`Suggestion`), `Confidence` (`Verified` vs. `Unverified`), `Location`, `Trigger → Failure`, `Evidence` (call chain read or command run), and `Minimal Fix`. Only `Verified + In-Scope + Blocker/High/Medium` block sealing (`Suggestion` max 3, non-blocking; `Unverified` closes with an author explanation).
2. **Architecture Escalation**: Cross-cutting defects requiring `>= 2` upstream patches or a single-boundary redesign.
3. **Out-of-Scope Follow-up**: Pre-existing debt or out-of-scope improvements (non-blocking).
4. **Over-engineering / Defensive Creep** (mandatory subtraction check): Redundant guards, duplicate validation, or complexity to remove.
5. **Review Baseline & Verification Boundary**: Exact baseline reviewed plus checks actually run vs. unverified boundaries.

### D. Author Processing, Round Transitions & Executor Refusal Right
- **Wait & recover cleanly**: Monitor each reviewer via `vlv --state "$STATE" wait "$PARENT" --since "$CURSOR" --timeout <T>`. If a reviewer crashes or times out without returning a valid 5-section review, run `vlv cancel <rev_id>` before re-spawning with the same `--round <loop>` and a **new `--key`** (e.g., `--key "review-r2-b"`), or reset a transient failure in place via `vlv retry <rev_id>`, so the round budget is preserved without colliding with a `cancelled` node key.
- **Ledger update**: Log every `Architecture Escalation` and `Out-of-Scope Follow-up` immediately (or via `vlv note add`), and track cumulative fix net LOC against the original submission.
- **Executor Refusal Right**: Refuse in-place fixes and reclassify items into Follow-up / Architecture Escalation (with code, allowlist, or boundary evidence) when a finding:
  1. Is pre-existing system debt not introduced or widened by this diff;
  2. Requires editing directories/modules outside the approved allowlist;
  3. Requires patching or adding state flags across `>= 2` upstream callers/modules;
  4. Requests speculative defensive checks or domain special-casing inside a generic layer without a concrete failure path.
- **Fix & seal**: Never trade scope integrity to buy approval. Fix valid blocking items, re-run verification, update the Disposition Ledger, check all 4 circuit breakers below, and spawn Round `k+1` (or seal immediately when `0` Verified in-scope blocking items remain):
  - **Dedicated review-loop container (`$PARENT`)**: Submit `vlv report "$PARENT" --file sealed_report.json` (`status: done`) **only** when `$PARENT` is a dedicated review-loop container node.
  - **Inline-hosted review under a longer-lived thread** (e.g., `mr_driver` hosting Plan Review or Code Review directly under itself as `$PARENT`): Do **not** call `vlv report "$PARENT"` (marking `$PARENT` `done` puts it in a terminal state so subsequent implementation/delivery `spawn` calls fail with `INVALID_PARENT`, exit `3`). Instead, record the passing verdict in the driver's ledger and/or emit a `review_sealed` event so `$PARENT` stays `running`:
  ```sh
  # Dedicated review-loop container ONLY:
  vlv --state "$STATE" --as "$SELF" report "$PARENT" --file sealed_report.json

  # Inline-hosted review under a longer-lived thread (keeps $PARENT running):
  vlv --state "$STATE" --as "$SELF" event "$PARENT" review_sealed \
    --data '{"loop": "code_review", "round": 2, "head_sha": "<HEAD_SHA>"}'
  ```

## 4. Human Ask Points

- Call `vlv ask` immediately whenever any hard circuit breaker trips, attaching round counts, disposition ledger, unresolved findings, refusal rebuttals, and decision options.
- Resume, amend scope, or terminate only after `vlv answer <ask_id>` persists the human ruling.

## 5. Check & Verification Nodes

- The fresh heterogeneous `reviewer` (`differ_from`) is the round check node.
- Bind every sealing decision strictly to the exact revision/SHA examined; a fresh review round is mandatory whenever the **reviewed diff** changes (if a clean rebase changes only the commit SHA and repository rules confirm the reviewed diff is unchanged, prior approval may be carried forward by recording `<old_SHA> -> <new_SHA>`).

## 6. Circuit Breakers

Track these metrics in the `driver`'s ledger after every round. Stop immediately and call `vlv ask` when **any** breaker triggers:

| Breaker | Threshold | Immediate Action |
| :--- | :--- | :--- |
| **Round Cap** (tool) | `budget.max_rounds.<loop>` (e.g. `3/3`) ends unsealed | Stop loop; `vlv ask` with unresolved findings & options |
| **Domain Drift** (model) | `2` consecutive rounds spawn new edge-case `High` findings in the same domain | Halt loop; escalate as design flaw or split candidate |
| **Fix Bloat** (model) | Cumulative fix net LOC `> 50%` of original net LOC (or additions `> 50%` of original changed lines if net `<= 0`) | Halt loop before further code bloat |
| **Scope Creep / Stalemate** (model) | Fix exits allowlist, injects domain hacks into shared layers, needs `>= 2` upstream patches, or reviewer blocks on rebutted out-of-scope item | Refuse expansion; escalate via `vlv ask` |

## 7. Domain Hooks & Composability

- **Domain hooks**: Repositories may supply binding review policies (e.g., `REVIEW.md` / `AGENTS.md`) in Slot 3 and customize the sealing gate.
- **Composability**: Nested inside [`pipeline.md`](pipeline.md) stages and [`mr-delivery.md`](mr-delivery.md) (for both Plan Review and Code Review loops).
