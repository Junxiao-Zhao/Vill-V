# Pattern: `pipeline`

Linear or DAG multi-stage workflows expressed with `spawn --after`, passing artifacts via `report.outputs` → `contract.inputs` and supporting unbroken stage recovery.

## 1. Purpose & When to Use

Use `pipeline` when work moves through ordered stages (`A -> B -> C`) or a fan-in/fan-out DAG (`{A, B} -> D -> E`) where downstream stages require upstream outputs or gates before starting.

**When NOT to use:**
- All subtasks are independent and need no ordering — use [`fan-out.md`](fan-out.md).
- A stage iterates repeatedly against a critic until quality converges — use [`review-loop.md`](review-loop.md) (or nest it inside a pipeline stage).

## 2. Roles & Routing (`run.roles`)

| Role Key | Node Kind | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| `orchestrator` | `thread` | Register DAG, inspect `vlv next`, relay-dispatch ready stages, handle retries/amendments | Persistent coordinator preserving DAG state across stages |
| `<stage_role>` | `worker` or `thread` | Execute one stage (or nested sub-pattern) and publish `report.outputs` | Map each stage's `role` in `run.roles` to domain specialty (prep, build, audit, report) |

## 3. Topology, Stages, Dependencies & Gathering

```text
stage_a (worker) ──┐
                   ├──(--after stage_a stage_b)──▶ stage_c (pattern: fan-out) ──▶ stage_d (verifier)
stage_b (worker) ──┘
```

1. **DAG Registration (`--after`)**: Register stages under a `--gather all` parent using `--after <upstream_id...>`:
   ```sh
   vlv --state "$STATE" --as "$SELF" spawn "$PARENT" \
     --kind worker --role builder --after "$STAGE_A" "$STAGE_B" \
     --contract stage_c.json --key "stage-c"
   ```
   - `vlv next "$PARENT"` surfaces a stage **only** when every ID in its `--after` list is `done` and no open `ask` blocks it.
   - Whenever an expected stage is missing from `vlv next`, inspect blocking chains with:
     ```sh
     vlv --state "$STATE" next "$PARENT" --explain
     ```
     Common causes surfaced by `--explain`:
     - **Unmet `--after`**: An upstream node is still `running`, `failed` (needs `vlv retry`), or `blocked` (needs `vlv answer` + same-ID `vlv resume`).
     - **Open `ask`**: The stage itself or its dependency awaits `vlv answer <ask_id>`.
     - **Locked after `explore` failure**: Upstream `pick:k` container finished `failed` (0 picks), keeping downstream `--after` stages locked.
2. **Artifact Handoff (`outputs` → `inputs`)**:
   - Upstream stages list produced file paths or URIs in `report.outputs` via `vlv report <stage> --file report.json`.
   - Downstream stages declare static paths in `contract.inputs`; when upstream output paths are discovered dynamically at runtime, the parent amends the downstream contract before dispatch:
     ```json
     {
       "goal": "Validate built package against schema",
       "scope": { "text": "Read-only verification of stage_a and stage_b outputs" },
       "acceptance": "All contract assertions exit 0",
       "budget": { "max_depth": 1 },
       "role": "verifier",
       "differ_from": ["stage_a", "stage_b"],
       "inputs": ["artifacts/build.tar.gz", "artifacts/manifest.json"]
     }
     ```
     ```sh
     vlv --state "$STATE" --as "$SELF" amend "$STAGE_C" --contract stage_c_resolved.json --by parent
     ```
   - Store cross-stage caveats (data quirks, environment constraints) via `vlv note add --scope <stage_or_topic>`.
3. **Recovery Without Breaking `--after`**:
   - **`failed` stage (`vlv retry`)**: Reset in place:
     ```sh
     vlv --state "$STATE" --as "$SELF" retry "$STAGE_B" --reason "transient network error"
     ```
     `retry` transitions `failed -> pending`, preserves historical events/reports, and keeps every downstream `--after <stage_b>` link intact. Dispatch a fresh execution unit to `vlv resume "$STAGE_B"`.
   - **`blocked` stage (same-ID `vlv resume`)**: After persisting `vlv answer <ask_id>`, dispatch a new execution unit with the **same logical node ID** to run `vlv resume "$STAGE_B"` (`blocked -> running`). Never spawn a replacement node with a new ID, or downstream `--after` nodes remain permanently locked.

## 4. Human Ask Points

- Place explicit checkpoints either by having the `orchestrator` call `vlv ask` between stages, or by inserting a gate stage that calls `vlv ask` and exits `status: blocked` until `vlv answer <ask_id>` is recorded.
- Independent DAG branches without `--after` on the blocked node continue scheduling without deadlock; `vlv wait` immediately surfaces open asks.

## 5. Check & Verification Nodes

- Insert an independent verification stage (`--after <producer_stages>`, `differ_from: [<producer_ids...>]`) prior to irreversible actions or final synthesis.
- If a stage wraps an `explore` container (`--gather pick:k`) that terminates `failed` with zero selections, all downstream `--after` stages stay locked automatically; the `orchestrator` inspects the negative-result report to decide whether to `amend`, add new stages, or ask the human.

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: `budget.max_depth`, `budget.max_children` (bounds total stages and nested depth).
- **Model-enforced**:
  - Cap `vlv retry` attempts per stage (e.g., max 2 retries on the same failure class) before escalating via `vlv ask` or failing the pipeline.
  - Reject unilateral DAG edits by stage workers; workers must report needed pipeline changes in `report.escalations` for the parent to apply via `vlv amend` / `vlv cancel` / `vlv spawn`.

## 7. Domain Hooks & Composability

- **Stage-level pattern nesting**: Any stage contract can set `"pattern": "<name>"` (e.g., `"fan-out"`, `"review-loop"`, `"best-of-n"`, `"explore"` under `patterns/`) and use `--gather all` or `--gather pick:k` for its own sub-DAG.
- **Relay dispatch on flat harnesses**: If a nested stage is a `worker` that registers sub-nodes with `vlv spawn` and exits, the ancestor `thread` picks up those `pending` sub-nodes from `vlv next` and dispatches them.
