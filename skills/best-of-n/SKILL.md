---
name: best-of-n
description: Generate N independent candidate solutions in parallel, score settled candidates with an independent judge against a shared acceptance rubric, and pick one winner. Use when delivery requires a winning variant of a known approach rather than assembling partitions. Do not use when subtasks divide one deliverable (use parallel-work), when competing hypotheses share dead-end findings toward up to k winners (use hypothesis-testing), when a zero-selection evidence report can satisfy the goal (use research-loop), or for simple single-session tasks.
---

# Best-of-N

Generate `N` independent candidates in parallel, evaluate settled `done` candidates with a heterogeneous judge against an `acceptance` rubric, select one winner or emit a zero-qualifying negative report, and satisfy `can_report_done`.

> Prerequisite: Uses the shared protocol in [`../villv/references/execution.md`](../villv/references/execution.md) (launcher, claim/recovery, worker & parent loops, lifecycle) and [`../villv/adapters.md`](../villv/adapters.md) (topology & Flows A–D). At a fresh `root` start, skip `vlv init` for simple tasks, defer to matching domain skills, and share one `vlv` run when combining Vill-V skills (no recursive re-selection through `villv`). Already-dispatched nodes preserve existing claim, continuation, and recovery routes without re-initializing.

## 1. Purpose & When to Use

Check whether delivery requires a winner before dispatch. Use `best-of-n` when it does and the problem benefits from comparing `N` independent candidates.

**When NOT to use:**
- The contract accepts a negative (zero-selection) assessment to satisfy delivery and evidence determines whether to continue or stop — use [research-loop](../research-loop/SKILL.md).
- Subtasks partition one deliverable — use [parallel-work](../parallel-work/SKILL.md).
- Open-ended hypotheses where shared findings can steer other branches toward up to `k` validated winners — use [hypothesis-testing](../hypothesis-testing/SKILL.md).

## 2. Roles & Topology

| Conceptual Role | `vlv` Node State | Responsibility |
| :--- | :--- | :--- |
| **Coordinator / Container** | `active` parent (`root` or dedicated container) | Define `acceptance`, spawn `N` candidates + judge, `cancel` dispensable non-terminal losers, converge |
| **Candidate Worker** | `active` child | Produce candidate `i` in isolated persistent paths and list artifacts in `report.outputs` with a concise `summary` |
| **Independent Judge** | `active` child (`--after` `done` candidates) | Verify and score `done` candidates against `acceptance` (heterogeneous model by default; domain rules may customize routing/blinding), writing the rubric evaluation to a persistent path in `report.outputs` with a concise `summary` |

```text
container (active)
  ├── cand_1 (done)   ──┐
  ├── cand_2 (done)   ──┼──(--after cand_1 --after cand_2)──▶ judge (done)
  └── cand_3 (failed) ─(cancel pending/active/failed losers; keep done losers intact)
```

## 3. Candidates, Judge Selection & 4-Step Rubric

1. **Parallel candidates & immediate dead-end `cancel`**:
   Spawn `N` independent candidates under `$CONTAINER` with isolated output paths in plain-text `scope` (no `--after` between candidates). Retry transient failures via `retry` + `resume`. If a candidate is permanently non-viable early, stop its live host unit (if any) and call `vlv cancel "$CAND" ... --as "$CONTAINER"` **before yielding turn and before opening any own `vlv ask`** (non-`root` `cancel` fails with `NOT_READY` while `own_open_asks > 0`; hold tied-candidate decisions until after `root` records `vlv answer`). Cancelling preserves `last_report` while preventing repeated `needs_attention` wakeups.
2. **Judge `--after` settled `done` candidates only**:
   Wait for candidates to settle. If **`0` reach `done`**, skip `judge` and jump to Section 4. If **`>= 1` reaches `done`**, spawn `judge` (heterogeneous model by default; domain rules may customize judge routing or blinding consistently from dispatch onward, e.g., anonymized inputs and host read limits) with repeatable `--after` over **`done` candidates only** (never include `failed` or `cancelled` IDs, or `judge` stalls in `waiting_deps` / `needs_action`). In `judge.json`, put candidate artifact paths, rubrics, and any benchmark scripts in `contract.inputs`. Assign an absolute `review.md` path outside the worktree in `scope`.
   ```sh
   vlv --state "$STATE" spawn "$CONTAINER" --attempt "$CONTAINER_ATTEMPT" \
     --after "$CAND_1" --after "$CAND_2" --contract judge.json --key "judge" --as "$CONTAINER"
   ```
3. **4-step judge rubric**:
   Before scoring, `judge` MUST:
   1. Run or inspect concrete acceptance checks and referenced candidate `outputs` artifacts for every `done` candidate (never trust unverified self-reports).
   2. Score strictly against `contract.acceptance` weights (`report.score` = winning score when qualifying), guarding against verbosity or formatting bias.
   3. Write each candidate's strengths, defects, and disqualifying failures once to the assigned `review.md`. A direct-claim judge submits a concise `summary` and lists only the absolute path to that file in `report.outputs`. A script-held evaluator returns the assigned artifact for the script to verify and report ([adapters.md §2](../villv/adapters.md#2-statehost-boundary--continuation-modes)).
   4. Recommend `<winner_id>` or `no_qualifying_candidate` (`judge` reports `status: "done"` upon completing evaluation either way).
4. **Winner cleanup & convergence (`can_report_done: true`)**:
   Inspect `vlv show "$JUDGE"` **and** read the referenced evaluation file from `last_report.outputs` to confirm a qualifying `<winner_id>` passed `acceptance` (**never** treat `judge` `status: "done"` as pass/selection — `judge` reports `done` even on `no_qualifying_candidate`). When a winner passes `acceptance`:
   1. Stop any live host units of dispensable candidates per [adapters.md Flow D](../villv/adapters.md#flow-d-safe-early-pruning).
   2. `vlv cancel` ALL remaining non-terminal dispensable candidates — **`pending`, `active`, AND permanently `failed`** (any `failed` descendant blocks `can_report_done: true` and `report done`).
   3. **Leave `done` losing candidates intact** (`cancel` on `done` fails with `INVALID_STATUS`, exit `3`).
   4. Inspect `affected_dependents` returned by `vlv cancel`.
   5. Follow [Dedicated vs. Inline Lifecycle](../villv/references/execution.md#dedicated-container-vs-inline-coordinator-lifecycle): a dedicated container (or `root` closing the run) verifies `can_report_done: true` in `vlv next` before `report done` with winner ID, score, and outputs; an inline coordinator keeps the parent `active` and forwards the winner. (If contract-permitted, a `--after "$JUDGE"` synthesizer or parent merge may port secondary improvements first.)

## 4. Zero-Qualifying Path & Human Asks

If **`0` candidates reach `done`** (judge skipped) OR **`0` pass `acceptance`** (judge ran), **never** pick a weak fallback:
- **Judge ran vs. skipped diagnostics**: When `>= 1` candidate reached `done`, inspect `vlv show "$JUDGE"` and its persistent evaluation file in `last_report.outputs` (never mistake `judge` `status: "done"` for selection when it recommends `no_qualifying_candidate`) and cite `judge` rubric diagnostics; when `0` reached `done`, **never** cite nonexistent `judge` outputs — cite per-candidate failure reports instead.
- **Dedicated container**: Settle/cancel `pending | active` descendants (`ACTIVE_DESCENDANTS` otherwise) and `cancel` permanently `failed` candidates before yielding/asking, then submit `vlv report "$CONTAINER" --status failed ...` (locking `--after "$CONTAINER"`). A `failed` node cannot call `vlv ask` (`INVALID_STATUS`, exit `3`), so `$CONTAINER`'s **`active` parent** reads `vlv show` and calls `vlv ask`.
- **Inline coordinator (`root` or longer-lived parent)**: `cancel` permanently `failed` candidates before `vlv ask` (non-`root` `cancel` rejects with `NOT_READY` while `own_open_asks > 0`), keep the parent `active` (no `report failed`), and call `vlv ask` directly.
- **Tie-breaker ask**: When top candidates tie with competing trade-offs, the `active` orchestrator calls `vlv ask` and `root` records `vlv answer` before cancelling non-winners and converging.

## 5. Verification, Circuit Breakers & Composability

- Pair with downstream [review-loop](../review-loop/SKILL.md) for defect review. Use `--after "$CONTAINER"` for a dedicated container or continue directly under `root` once selected.
- `vlv` enforces `max_children`, `max_depth`, and `max_retries` ([cli-reference.md §4](../villv/references/cli-reference.md#4-budgets--scheduling-predicates)); model rules disqualify unverified claims and forbid forced selection on zero qualifiers.
- Composes inside [pipeline](../pipeline/SKILL.md) or directly under `root` on `depth=1` ([adapters.md §1](../villv/adapters.md#1-topology-contract)).
