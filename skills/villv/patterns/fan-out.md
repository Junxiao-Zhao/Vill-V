# Pattern: `fan-out`

Parallel decomposition of independent subtasks under an `all`-gather container, followed by single-owner convergence.

## 1. Purpose & When to Use

Use `fan-out` when a deliverable partitions cleanly into `N >= 2` independent, non-overlapping subtasks (disjoint modules, independent files, or parallel shards) whose outputs assemble into one integrated whole.

**When NOT to use:**
- Subtasks have sequential data or verification dependencies (`A -> B`) — use [`pipeline.md`](pipeline.md).
- Subtasks compete for selection or majority failure is expected — use [`best-of-n.md`](best-of-n.md) or [`explore.md`](explore.md).
- Splitting overhead exceeds single-unit execution (e.g., one trivial 1–2 file edit matching the parent's role).

## 2. Roles & Routing (`run.roles`)

| Role Key | Node Kind | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| `orchestrator` | `thread` (or container parent) | Partition work, enforce disjoint `scope` paths, wait, and converge outputs | Context-capable coordinator able to spawn workers and run final integration checks |
| `<slice_role>` | `worker` | Execute one isolated subtask strictly within its assigned `scope` | Map per slice via `run.roles` (e.g., implementation role vs. copy/doc role vs. test role) |

Register `run.roles` at `vlv init --roles roles.json` and pass `--role <slice_role>` on every `vlv spawn` so `vlv` includes the role hint in each child brief.

## 3. Topology, Stages, Dependencies & Gathering

```text
parent / container (--gather all)
  ├── child_1 (worker, scope: [path_a], inputs: [spec.md])
  ├── child_2 (worker, scope: [path_b], inputs: [spec.md])
  └── child_N (worker, scope: [path_c], inputs: [spec.md])
        │
        ▼ (all non-cancelled children reach done)
  single-owner convergence in container (optional external --after <container> verifier)
```

1. **Disjoint `scope` Contracts**: Create a contract JSON per slice with explicit `scope` path lists and shared `inputs`:
   ```json
   {
     "goal": "Implement module A according to spec.md",
     "scope": { "description": "Only touch module A files; no shared snapshots", "paths": ["src/mod_a", "tests/mod_a"] },
     "acceptance": "Unit tests for module A pass",
     "budget": { "max_depth": 2 },
     "report": "Include modified files in outputs and commands run in summary",
     "role": "implementer",
     "inputs": ["docs/spec.md"]
   }
   ```
   Spawn each child under the `--gather all` container with an idempotency `--key`:
   ```sh
   vlv --state "$STATE" --as "$SELF" spawn "$CONTAINER" \
     --kind worker --role implementer --contract slice_a.json --key "slice-a"
   ```
   - `vlv spawn` and `vlv amend` inspect `scope.paths` as normalized path-component prefixes (not globs—omit `/**`) across active (non-terminal) siblings under the same parent and emit read-only `warnings` on prefix overlap. When `warnings` flags an overlap, re-partition via `vlv amend --by parent` or serialize via `--after` before dispatching execution units.
2. **Shared Context (`inputs` & `vlv note`)**: Pass stable specs via `contract.inputs` and discovered cross-slice conventions via `vlv note add --scope <topic>` so every child reads bounded active notes on `vlv resume` (and can run `vlv note list` if `omitted_notes > 0`).
3. **Wait & Recover**: Monitor progress in a loop via `vlv wait`, advancing `--since` with `next_cursor`:
   ```sh
   vlv --state "$STATE" wait "$CONTAINER" --since "$CURSOR" --timeout 300
   ```
   - **Transient failure (`failed`)**: Reset in place with `vlv --state "$STATE" --as "$SELF" retry <child> --reason "<cause>"` and dispatch a fresh execution unit to `vlv resume <child>`.
   - **Question (`blocked`)**: Answer via `vlv answer <ask_id>` and dispatch a new execution unit with the **same logical node ID** to run `vlv resume <child>`.
   - **Spawn-to-claim interruption (`pending_confirmation`)**: Verify via harness whether the child execution unit already exists before re-dispatching or calling `vlv cancel` + re-spawn.
   - **Pagination (`has_more: true`)**: Immediately loop `vlv wait` using the returned `next_cursor` before making convergence decisions.
4. **Single-Owner Convergence Checklist**: Once `vlv tree` or the parent's `vlv resume` `direct_children` status table confirms all **non-`cancelled`** children have reached `done`:
   - Audit every child's `report.outputs` against its assigned `scope` and `acceptance`.
   - Run shared schema/index/snapshot generators once in the parent (never in parallel workers).
   - Run integrated build/test checks and emit the container's `vlv report`.

## 4. Human Ask Points

- No mandatory human gate inside `fan-out` itself.
- If any child hits an ambiguous spec or detects an undocumented conflict with a sibling's interface, it runs `vlv ask` and exits `status: blocked`. Unblocked siblings continue executing in parallel; `vlv wait` surfaces the open inbox item immediately.
- Persist every human decision atomically via `vlv --state "$STATE" --as "$SELF" answer <ask_id>` before resuming the blocked child.

## 5. Check & Verification Nodes

- **Pre-dispatch overlap check**: Inspect `warnings` on every `vlv spawn` / `vlv amend` for sibling path collisions.
- **No shared-artifact races**: Explicitly prohibit workers from editing global lockfiles, generated registries, or shared snapshots.
- **Post-convergence verification (optional)**: Attach a downstream verifier **outside** the fan-out container with `--after <container>` (`differ_from: [<child_1>, ...]`—so it waits for parent convergence and never deadlocks if a child is `cancelled`), or nest [`review-loop.md`](review-loop.md) on the converged deliverable.

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: `budget.max_children` (caps fan-out width), `budget.max_depth` (caps nesting).
- **Model-enforced**:
  - Escalate or serialize via `--after` if sibling `scope` path overlap cannot be eliminated.
  - Stop `vlv retry` after repeated deterministic failures (e.g., 2 retries with the same error signature) and escalate via `vlv ask` or fail the container.

## 7. Domain Hooks & Composability

- **Resource throttling**: When parallel workers share a scarce host/API resource, instruct workers to bracket only the contended command with `vlv lease <node> <slot>` / `vlv release <node> <slot>`.
- **Composability**: Nests cleanly inside a [`pipeline.md`](pipeline.md) stage (`contract.pattern: "fan-out"`), inside domain workflow implementation stages, or wrapping per-slice [`review-loop.md`](review-loop.md) containers.
