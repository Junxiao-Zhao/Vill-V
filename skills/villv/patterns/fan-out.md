# Pattern: fan-out

Parallel decomposition of independent subtasks under an `active` parent, followed by single-owner convergence. See [SKILL.md](../SKILL.md) for launcher/actor/scheduling loops and [adapters.md](../adapters.md) for topology and host flows.

## 1. Purpose & When to Use

Use `fan-out` when one deliverable splits into `N >= 2` independent, non-overlapping subtasks (disjoint modules, files, or shards) assembled into one whole.

**When NOT to use:**
- Sequential data or verification dependencies (`A -> B`) — use [pipeline.md](pipeline.md).
- Competing candidates or expected majority failure — use [best-of-n.md](best-of-n.md) or [explore.md](explore.md).
- Trivial 1–2 file edits where splitting adds overhead.

## 2. Roles & Topology

| Conceptual Role | `vlv` Node State | Responsibility |
| :--- | :--- | :--- |
| **Coordinator / Container** | `active` parent (`root` on `depth=1`, container on `depth>=2`) | Partition disjoint plain-text `scope` contracts, reconcile `vlv next`, audit `show`, converge |
| **Slice Worker** | Leaf `active` child | Execute one subtask strictly inside its `scope` and submit `vlv report` |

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
   - Pass known key upstream files/versions in `contract.inputs` (path presence does not imply downstream usage or require a reverse index) and deliverables in `report.outputs`. When reproducibility matters, preserve reported originals and save revisions separately citing the prior version.
   - **Parent-mounted `--scope subtree` notes** set local conventions for that container and its descendants without leaking to sibling containers (`note add "$CONTAINER" ... --scope subtree --topic "conventions"`).
   - **Worker-mounted `--scope run` notes** (default) broadcast cross-slice interface discoveries and environment quirks to all siblings (`note add "$SELF" ... --scope run --topic "interface"`).
   - On `resume` (and default `show`), `notes[]` returns `NoteIndex` entries **without `content`** even when `omitted_notes == 0`: fetch required note bodies via `vlv note list --node "$SELF" [--topic "<tag>"]` (raising `--limit` to `total_matching` if `omitted_notes > 0`) per [SKILL.md §3](../SKILL.md#3-core-task-model--worker-loop), and observe `latest_external_note_id` for newly visible external notes across turns.

## 4. Scheduling, Recovery & Single-Owner Convergence

1. **Monitor & recover**: Reconcile live host units against `vlv --state "$STATE" next "$CONTAINER"` per [Parent Re-Dispatch Rule](../SKILL.md#parent-re-dispatch-rule) and [adapters.md Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover):
   - `needs_action` (`failed`): inspect `show` + partial artifact; for transient errors, run `vlv retry` and dispatch `resume --attempt <new_attempt>`. For **oversized slices** that reported `failed` incomplete with a persisted remaining-items list, do **not** blindly `retry` the same oversized contract — `vlv cancel` the overloaded leaf and `spawn` smaller replacement leaves covering only the remaining slice.
   - `needs_action` (`broken_dep`): run `amend --drop-after <cancelled_id>` or `cancel`.
   - Hung/crashed live slice: stop host unit first, `vlv fail "$CHILD" --target-attempt "$CHILD_ATTEMPT"`, then `retry` or `cancel`.
   - **Worker exit discipline**: Claim once per dispatch (never call `resume` a second time inside an already-claimed attempt) and ALWAYS call `vlv report` before ending the turn (`done` when complete; `failed` with partial findings + explicit remaining-items list persisted on disk when incomplete — never exit silently after writing only a `vlv note`).
2. **Single-owner convergence**:
   - Inspect every `done` slice via `vlv show "$CHILD"` (`last_report.summary`, `last_report.outputs`, and required primary artifacts) against `scope` and `acceptance` (**never** treat `status: "done"` alone as acceptance). Stop once evidence decides acceptance or the next step; on gaps/contradictions, name the missing fact first and check primary artifacts/receipts before any targeted child-session snippet (`vlv show "$CONTAINER" --full` only for history or batch child reports).
   - Run shared schema/index/snapshot generators and integrated build/test checks once in the parent (never in parallel workers).
   - Follow [Dedicated vs. Inline Lifecycle](../SKILL.md#dedicated-container-vs-inline-coordinator-lifecycle): a dedicated container (or `root` closing the run) verifies `can_report_done: true` in `vlv next` before `report done`; an inline coordinator converges only its slices, keeps the parent `active`, and passes the integrated result downstream.

## 5. Human Asks, Verification & Circuit Breakers

- **Human asks**: No mandatory gate. A blocked slice calls `vlv ask` (stays `active`) and ends its turn while unblocked siblings continue; `root` answers via `vlv tree` + `vlv answer`, triggering `just_unblocked` -> `resume`.
- **Pre-dispatch audit & shared-artifact prohibition**: Audit plain-text `scope` before dispatch; forbid slice edits to shared lockfiles, generated registries, or shared snapshots.
- **Post-convergence verifier (optional)**: Attach a heterogeneous verifier `--after "$CONTAINER"` on a dedicated container (or spawn directly under `root` after convergence when inline — never `--after "$ROOT"`), or compose [review-loop.md](review-loop.md).
- **Circuit breakers**: `vlv` enforces `max_children`, `max_depth` (bounded by `runs.max_depth`), and `max_retries` ([cli-reference.md §4](../references/cli-reference.md#4-budgets--scheduling-predicates)). Stop retrying deterministic failures; `cancel` obsolete slices or `ask` while `active`.

## 6. Composability

Throttle scarce API/hardware concurrency in the host harness or serialize via `--after`. Nests inside [pipeline.md](pipeline.md) or wraps per-slice [review-loop.md](review-loop.md) on `depth >= 2` ([adapters.md §1](../adapters.md#1-topology-contract)); on `depth=1` hosts (`init --max-depth 1`), `root` acts as the `fan-out` parent directly.
