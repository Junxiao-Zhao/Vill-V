---
name: parallel-work
description: Split one deliverable into two or more independent, disjoint subtasks (separate modules, files, shards, or audit partitions) that run in parallel and converge through a single owner who verifies and integrates the whole. Use when subtasks have no sequential dependency and share one deliverable. Do not use for ordered or DAG stage handoffs (use pipeline), competing candidates picking one winner (use best-of-n), open-ended hypotheses where most branches may fail (use hypothesis-testing), iterative critique/revision of one target (use review-loop), or simple 1-2 file edits where splitting adds overhead.
---

# Parallel Work

Parallel decomposition of independent subtasks under an `active` parent, followed by single-owner convergence.

> **Prerequisite**: Shared launcher, entry/claim/recovery, worker, and parent loops live in [`../villv/references/execution.md`](../villv/references/execution.md); topology and Flows A–D live in [`../villv/adapters.md`](../villv/adapters.md).
> At a fresh `root` start, skip `vlv init` for simple work, defer to matching domain skills, and share one `vlv` run when combining Vill-V skills (do not bounce back to `villv` for pattern selection). Already-dispatched nodes preserve their claim/continuation/recovery route without re-initializing.

## 1. Purpose & When to Use

Use `parallel-work` when one deliverable splits into `N >= 2` independent, non-overlapping subtasks (disjoint modules, files, or shards) assembled into one whole.

**When NOT to use:**
- Sequential data or verification dependencies (`A -> B`) — use [pipeline](../pipeline/SKILL.md).
- Competing candidates or expected majority failure — use [best-of-n](../best-of-n/SKILL.md) or [hypothesis-testing](../hypothesis-testing/SKILL.md).
- Trivial 1–2 file edits where splitting adds overhead.

## 2. Roles & Topology

| Conceptual Role | `vlv` Node State | Responsibility |
| :--- | :--- | :--- |
| **Coordinator / Container** | `active` parent (`root` on `depth=1`, container on `depth>=2`) | Partition disjoint plain-text `scope` contracts, reconcile `vlv next`, audit `show`, converge |
| **Slice Worker** | Leaf `active` child | Execute one subtask strictly inside its `scope` and submit `vlv report` (or `vlv ask` and yield `active`) |

```text
container / root (active)
  ├── slice_a (scope: "Only src/mod_a, tests/mod_a", inputs: ["docs/spec.md"])
  ├── slice_b (scope: "Only src/mod_b, tests/mod_b", inputs: ["docs/spec.md"])
  └── slice_n (scope: "Only src/mod_n, tests/mod_n", inputs: ["docs/spec.md"])
        └──▶ single-owner convergence (optional verifier --after container)
```

## 3. Disjoint Contracts, Shared Notes & Overlap Mitigation

1. **Disjoint plain-text `scope` contracts**:
   Pass `--attempt "$CONTAINER_ATTEMPT"` for non-`root` containers (omit for `root`). Use `--key <idem>` and minimal 5-field `Contract` JSON (`goal`, `scope`, `acceptance`, `budget`, `inputs`) or inline flags:
   ```sh
   vlv --state "$STATE" spawn "$CONTAINER" --attempt "$CONTAINER_ATTEMPT" \
     --goal "Implement module A per spec.md" \
     --scope "Only touch src/mod_a and tests/mod_a; never edit lockfiles or shared snapshots" \
     --acceptance "Module A unit tests pass" \
     --max-depth 0 --max-children 0 --max-retries 2 --key "slice-a" --as "$CONTAINER"
   ```
   - **Live vs. `pending`/`failed` overlap resolution**: `vlv` stores `scope` as opaque plain text with zero automated path-overlap checks. If overlap appears while slices are `pending` or `failed`, re-partition via `vlv amend "$CHILD" ... --contract revised.json` (bumps `contract_version`) or serialize via `vlv amend "$CHILD_B" ... --add-after "$CHILD_A"`. For already **live (`active`)** conflicting slices, `amend` alone cannot halt in-flight file writes (`contract_version` is checked only at `report done`): stop conflicting host unit(s) first, then `amend` and re-dispatch (or `fail --target-attempt` / `retry` / `cancel`) under revised scopes.
2. **Shared context (`inputs` & `vlv note`)**:
   - Record key upstream files/versions in `contract.inputs` and deliverables in `report.outputs` per [execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop).
   - **Parent-mounted `--scope subtree` notes** set local conventions for that container and its descendants without leaking to sibling containers (`note add "$CONTAINER" ... --scope subtree --topic "conventions"`).
   - **Worker-mounted `--scope run` notes** (default) broadcast cross-slice interface discoveries and environment quirks to all siblings (`note add "$SELF" ... --scope run --topic "interface"`).
   - Default `resume`/`show` return note indices only; fetch required bodies via `vlv note list --node "$SELF" [--topic "<tag>"]` and track `latest_external_note_id` per [execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop).

## 4. Scheduling, Recovery & Single-Owner Convergence

1. **Monitor & recover**: Reconcile live host units against `vlv --state "$STATE" next "$CONTAINER"` per [Parent Re-Dispatch Rule](../villv/references/execution.md#parent-re-dispatch-rule) and [adapters.md Flow C](../villv/adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover):
   - `needs_action` (`failed`): inspect `show` + partial artifact; for transient errors, run `vlv retry` and dispatch `resume --attempt <new_attempt>`. For **oversized slices** that reported `failed` incomplete with a persisted remaining-items list, do **not** blindly `retry` the same oversized contract — `vlv cancel` the overloaded leaf and `spawn` smaller replacement leaves covering only the remaining slice.
   - `needs_action` (`broken_dep`): run `amend --drop-after <cancelled_id>` or `cancel`.
   - Hung/crashed live slice: stop host unit first, `vlv fail "$CHILD" --target-attempt "$CHILD_ATTEMPT"`, then `retry` or `cancel`.
   - **Worker exit discipline**: Claim once per dispatch (never call `resume` a second time inside an already-claimed attempt). Before ending the turn, either call `vlv report` (`done` when complete; `failed` with partial findings + explicit remaining-items list persisted on disk when incomplete — never exit silently after writing only a `vlv note`), or call `vlv ask` and yield while staying `active` (never `report failed` when awaiting human input).
2. **Single-owner convergence**:
   - Inspect every `done` slice via `vlv show "$CHILD"` (`last_report.summary`, `last_report.outputs`, and required primary artifacts) against `scope` and `acceptance` (**never** treat `status: "done"` alone as acceptance), following the read stop rule in [execution.md §3](../villv/references/execution.md#3-parent--root-scheduling-loop).
   - Run shared schema/index/snapshot generators and integrated build/test checks once in the parent (never in parallel workers).
   - Follow [Dedicated vs. Inline Lifecycle](../villv/references/execution.md#dedicated-container-vs-inline-coordinator-lifecycle): a dedicated container (or `root` closing the run) verifies `can_report_done: true` in `vlv next` before `report done`; an inline coordinator converges only its slices, keeps the parent `active`, and passes the integrated result downstream.

## 5. Human Asks, Verification & Circuit Breakers

- **Human asks**: No mandatory gate. A blocked slice calls `vlv ask` (stays `active`) and ends its turn while unblocked siblings continue; `root` answers via `vlv tree` + `vlv answer`, triggering `just_unblocked` -> `resume`.
- **Pre-dispatch audit & shared-artifact prohibition**: Audit plain-text `scope` before dispatch; forbid slice edits to shared lockfiles, generated registries, or shared snapshots.
- **Post-convergence verifier (optional)**: Attach a heterogeneous verifier `--after "$CONTAINER"` on a dedicated container (or spawn directly under `root` after convergence when inline — never `--after "$ROOT"`), or compose [review-loop](../review-loop/SKILL.md).
- **Circuit breakers**: `vlv` enforces `max_children`, `max_depth` (bounded by `runs.max_depth`), and `max_retries` ([cli-reference.md §4](../villv/references/cli-reference.md#4-budgets--scheduling-predicates)). Stop retrying deterministic failures; `cancel` obsolete slices or `ask` while `active`.

## 6. Composability

Throttle scarce API/hardware concurrency in the host harness or serialize via `--after`. Nests inside [pipeline](../pipeline/SKILL.md) or wraps per-slice [review-loop](../review-loop/SKILL.md) on `depth >= 2` ([adapters.md §1](../villv/adapters.md#1-topology-contract)); on `depth=1` hosts (`init --max-depth 1`), `root` acts as the `parallel-work` parent directly.
