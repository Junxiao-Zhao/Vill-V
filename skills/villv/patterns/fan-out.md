# Pattern: `fan-out`

Parallel decomposition of independent subtasks under an `active` parent, followed by single-owner convergence.

## 1. Purpose & When to Use

Use `fan-out` when a deliverable partitions cleanly into `N >= 2` independent, non-overlapping subtasks (disjoint modules, independent files, or parallel shards) whose outputs assemble into one integrated whole.

**When NOT to use:**
- Subtasks have sequential data or verification dependencies (`A -> B`) — use [`pipeline.md`](pipeline.md).
- Subtasks compete for selection or majority failure is expected — use [`best-of-n.md`](best-of-n.md) or [`explore.md`](explore.md).
- Splitting overhead exceeds single-unit execution (e.g., one trivial 1–2 file edit).

## 2. Harness-Side Execution Roles

`vlv` models pure task state without node kinds or role registries; the host harness assigns execution models and capabilities when dispatching each node:

| Conceptual Role | `vlv` Node State | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| **Coordinator / Container** | `active` parent (`root` on `depth=1` hosts, or intermediate container on `depth>=2`) | Partition work into disjoint plain-text `scope` contracts, monitor `vlv next`, audit `show`, and converge outputs | Context-capable coordinator able to spawn/dispatch workers and run final integration checks |
| **Slice Worker** | Leaf `active` child | Execute one isolated subtask strictly within its assigned `scope` and submit `vlv report` | Route each slice via the host harness to an appropriate model/agent for that subtask |

## 3. Topology, Contracts, Scheduling & Convergence

```text
parent / container (active)
  ├── child_1 (scope: "Only touch module A", inputs: ["docs/spec.md"])
  ├── child_2 (scope: "Only touch module B", inputs: ["docs/spec.md"])
  └── child_N (scope: "Only touch module C", inputs: ["docs/spec.md"])
        │
        ▼ (vlv next reports can_report_done: true — 0 open asks, all children done or cancelled)
  single-owner convergence in container (optional downstream --after <container> verifier)
```

1. **Disjoint Plain-Text `scope` Contracts & `spawn`**:
   Define a minimal 5-field `Contract` JSON (`goal`, plain-text `scope`, `acceptance`, `budget`, `inputs`) per slice, or pass inline `--goal` / `--scope` / `--acceptance` flags on `spawn`:
   ```json
   {
     "goal": "Implement module A according to spec.md",
     "scope": "Only touch src/mod_a and tests/mod_a; do not edit lockfiles or shared snapshots",
     "acceptance": "Unit tests for module A pass",
     "budget": { "max_depth": 0, "max_children": 0, "max_retries": 2 },
     "inputs": ["docs/spec.md"]
   }
   ```
   Spawn each child under the `active` container with an idempotency `--key` (pass `--attempt "$CONTAINER_ATTEMPT"` whenever `$CONTAINER` is non-`root`; omit it only when `$CONTAINER` is `root`):
   ```sh
   # Contract file form:
   vlv --state "$STATE" spawn "$CONTAINER" --attempt "$CONTAINER_ATTEMPT" \
     --contract slice_a.json --key "slice-a" --as "$CONTAINER"

   # Inline form:
   vlv --state "$STATE" spawn "$CONTAINER" --attempt "$CONTAINER_ATTEMPT" \
     --goal "Implement module B according to spec.md" \
     --scope "Only touch src/mod_b and tests/mod_b; no shared snapshots" \
     --acceptance "Unit tests for module B pass" \
     --key "slice-b" --as "$CONTAINER"
   ```
   - `vlv` stores `scope` as an opaque plain-text string without automated path-overlap checks; the parent MUST partition slice scopes cleanly before dispatch. If an overlap is discovered while a slice is still `pending` or `failed`, re-partition directly via `vlv amend "$CHILD" [--attempt "$PARENT_ATTEMPT"] --contract slice_a_revised.json --as "$PARENT"` (which increments `contract_version`) or serialize via `vlv amend "$CHILD_B" [--attempt "$PARENT_ATTEMPT"] --add-after "$CHILD_A" --as "$PARENT"`. If conflicting slices are already **live (`active`)**, `amend` alone cannot stop in-flight external file writes (`contract_version` is checked at `report done`): stop the conflicting host unit(s) first via the host harness, then `amend` and re-dispatch (or `fail`/`retry`/`cancel`) under the revised scopes.
2. **Shared Context (`inputs` & `vlv note`)**:
   - Pass stable references in `contract.inputs`.
   - **Parent-mounted `--scope subtree` notes** establish conventions local to that container and its descendants without leaking to unrelated sibling containers:
     ```sh
     vlv --state "$STATE" note add "$CONTAINER" --attempt "$CONTAINER_ATTEMPT" \
       --scope subtree --topic "conventions" \
       --content "Use error helper FooError across all slices in this module" \
       --as "$CONTAINER"
     ```
   - **Worker-mounted `--scope run` notes** (the default scope) broadcast cross-slice interface discoveries and environment quirks to all sibling slices in the run:
     ```sh
     vlv --state "$STATE" note add "$SELF" --attempt "$ATTEMPT" \
       --scope run --topic "interface" \
       --content "Shared trait Bar requires Send + Sync; adapt slice implementations accordingly" \
       --as "$SELF"
     ```
   - Each worker receives applicable notes automatically on `vlv resume` and can inspect full notes on demand via `vlv show "$SELF"` or `vlv note list`.
3. **Monitor `vlv next` (4 Buckets) & Recover**:
   Reconcile live host child executions with `vlv --state "$STATE" next "$CONTAINER"`:
   - **`ready_to_start`**: `pending` slices with satisfied dependencies; dispatch a host unit executing `vlv resume <child> --attempt <attempt> --as <child>` (initially `--attempt 0`).
   - **`active`**: Slices currently in progress. Wait for host callbacks while their execution unit is live; when a unit has ended without a terminal report, follow [`../SKILL.md`](../SKILL.md) §6's Parent Re-Dispatch Rule (`just_unblocked` / `needs_attention` with `own_open_asks(parent) == 0`).
   - **`needs_action`**:
     - `failed` slice: inspect `vlv show <child>`, reset transient errors in place via `vlv retry <child> [--attempt "$PARENT_ATTEMPT"] --reason "<cause>" --as "$PARENT"` (increments both `retry_count` and `attempt`), and dispatch `vlv resume <child> --attempt <new_attempt> --as <child>`.
     - `broken_dep` (`pending` slice whose `--after` dependency was `cancelled`): repair via `vlv amend <child> [--attempt "$PARENT_ATTEMPT"] --drop-after <cancelled_id> --as "$PARENT"` or prune via `vlv cancel`.
   - **`waiting_deps`**: `pending` slices still waiting on active `--after` predecessors.
   - **Hung or crashed live slice**: Stop the live host job via the harness, mark it `failed` safely with `--target-attempt` to prevent stale callback races, then `retry` or `cancel` (inspecting `affected_dependents` returned by `cancel`):
     ```sh
     vlv --state "$STATE" fail "$CHILD" --attempt "$PARENT_ATTEMPT" \
       --target-attempt "$CHILD_ATTEMPT" --reason "host job timed out" --as "$PARENT"
     vlv --state "$STATE" retry "$CHILD" --attempt "$PARENT_ATTEMPT" \
       --reason "fresh retry after timeout" --as "$PARENT"
     ```
4. **Single-Owner Convergence (Dedicated Container vs. Inline Parent)**:
   - Audit every `done` slice's `last_report` (`summary` and `outputs`) via `vlv --state "$STATE" show "$CHILD"` against its `scope` and `acceptance`.
   - Run shared schema/index/snapshot generators and integrated build/test checks once in the parent (never in parallel workers).
   - Follow [`../SKILL.md`](../SKILL.md) §4's lifecycle rule:
     - **Dedicated container (or `root` concluding the entire run)**: confirm `can_report_done: true` in `vlv next "$CONTAINER"` (never infer completion from empty buckets alone), then submit `report done` (non-`root` requires `--attempt` and `--contract-version`; `root` may omit both):
       ```sh
       # Dedicated container (or root concluding the entire run):
       vlv --state "$STATE" report "$CONTAINER" \
         --status done --summary "All slices audited and integrated tests passed" \
         --output "dist/integrated_bundle" \
         --attempt "$CONTAINER_ATTEMPT" --contract-version "$CONTRACT_VER" --as "$CONTAINER"
       ```
     - **Inline coordinator (`root` or longer-lived parent with other stages/verifiers remaining)**: converge only this fan-out's own slice nodes, keep the parent `active` (do not wait on whole-parent `can_report_done` or call `report done`), and hand the integrated result to the next stage.

## 4. Human Ask Points

- No mandatory human gate inside `fan-out` itself.
- If a slice hits an ambiguous spec or interface conflict, it calls `vlv ask "$SELF" --attempt "$ATTEMPT" --question "..." --as "$SELF"` (staying `status: active`) and ends its turn cleanly while unblocked siblings continue.
- `vlv tree` surfaces all `open_asks`; `root` records decisions atomically via `vlv answer <ask_id> --text "..." --as "$ROOT"`. Follow [`../SKILL.md`](../SKILL.md) §6: once `own_blockers_empty(child)` holds (all open asks on the slice are answered and dependencies are met), `vlv next` marks `just_unblocked: true` so the parent dispatches `vlv resume <child> --attempt <c.attempt> --as <child>` (when `own_open_asks(parent) == 0`).

## 5. Check & Verification Nodes

- **Pre-dispatch scope audit**: Review every slice's plain-text `scope` before dispatching host jobs so no two slices touch the same file or generated artifact.
- **No shared-artifact races**: Explicitly forbid slice workers from editing global lockfiles, generated registries, or shared snapshots.
- **Post-convergence verification (optional)**: For a dedicated container node, attach a downstream verifier with `--after "$CONTAINER"` (routed by the host harness to an independent model); when `root` hosts the fan-out inline, spawn the verifier directly under `root` once slices converge (never `--after "$ROOT"`). Alternatively, compose [`review-loop.md`](review-loop.md) on the converged deliverable.

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**:
  - `budget.max_children` caps non-`cancelled` direct children under the container.
  - `budget.max_depth` caps descendant nesting depth (and `runs.max_depth` from `init` cannot be exceeded or relaxed by `amend`).
  - `budget.max_retries` (tightest limit across ancestors including self) caps `vlv retry` (`BUDGET_EXCEEDED`, exit `3`).
- **Model-enforced**:
  - Serialize or re-partition via `amend` if disjoint scopes cannot be maintained.
  - Stop retrying after repeated deterministic failures with the same signature; `vlv cancel` obsolete slices or escalate via `vlv ask` while `active`.

## 7. Domain Hooks & Composability

- **Host-managed concurrency throttling**: When slices contend on scarce APIs or hardware, enforce concurrency caps in the host harness or serialize contended slices via `--after`.
- **Composability & `depth=1` hosts**: Nests cleanly as a stage inside [`pipeline.md`](pipeline.md) or wraps per-slice [`review-loop.md`](review-loop.md) containers when the host supports `depth >= 2` nesting (per [`../adapters.md`](../adapters.md)); on `depth=1` hosts (`init --max-depth 1`), `root` itself acts as the `fan-out` parent directly.
