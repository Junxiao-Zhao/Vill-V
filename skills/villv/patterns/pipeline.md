# Pattern: `pipeline`

Linear or DAG multi-stage workflows expressed with repeatable single-value `spawn --after`, passing artifacts via `outputs` -> `inputs`, supporting dynamic `amend`, and preserving unbroken `--after` recovery.

## 1. Purpose & When to Use

Use `pipeline` when work moves through ordered stages (`A -> B -> C`) or a fan-in/fan-out DAG (`{A, B} -> C -> D`) where downstream stages require upstream outputs or gates before starting.

**When NOT to use:**
- All subtasks are independent and need no ordering — use [`fan-out.md`](fan-out.md).
- A stage iterates repeatedly against a critic until quality converges — use [`review-loop.md`](review-loop.md) (or compose it as a stage).

## 2. Harness-Side Execution Roles

| Conceptual Role | `vlv` Node State | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| **Coordinator** | `active` parent (`root` on `depth=1` hosts, or intermediate container on `depth>=2`) | Register DAG, inspect `vlv next`, dispatch ready stages, apply `retry` / `amend` / `cancel` | Persistent coordinator preserving DAG state across stages |
| **Stage Worker** | `active` child | Execute one stage (or return a proposed sub-DAG on `depth=1`) and publish `outputs` in `report done` | Host harness routes each stage to the appropriate domain model/agent |

## 3. Topology, Stages, Dependencies & Amendments

```text
stage_a ──┐
          ├──(--after stage_a --after stage_b)──▶ stage_c ──▶ stage_d (verifier)
stage_b ──┘
```

1. **DAG Registration (Repeatable `--after <id>`)**:
   Register stages under an `active` parent using repeatable single-value `--after <id>` flags (`--attempt "$PARENT_ATTEMPT"` is mandatory for non-`root` parents and optional for `root`):
   ```sh
   vlv --state "$STATE" spawn "$PARENT" --attempt "$PARENT_ATTEMPT" \
     --after "$STAGE_A" --after "$STAGE_B" \
     --contract stage_c.json --key "stage-c" --as "$PARENT"
   ```
   - `vlv next "$PARENT"` places a stage in `ready_to_start` only when every node in its `--after` list is `done` (`own_open_asks(parent) == 0` is also required before dispatching `resume`).
   - Whenever an expected stage sits in `waiting_deps` or `needs_action`, inspect deep dependency chains with:
     ```sh
     vlv --state "$STATE" next "$PARENT" --explain
     ```
     Common causes surfaced by `--explain`:
     - **`waiting_deps`**: An upstream stage is still `pending` or `active` (check `vlv tree` if an upstream stage has an `open_ask`).
     - **`needs_action` (`failed`)**: An upstream stage is `failed` and requires `vlv retry` (or `cancel` + downstream `amend --drop-after`).
     - **`needs_action` (`broken_dep`)**: An upstream `--after` dependency was `cancelled`.
     - **Locked after `best-of-n` / `explore` negative result**: Upstream container reported `failed` (zero qualifiers), keeping downstream `--after` stages out of `ready_to_start`.
2. **Artifact Handoff (`outputs` -> `inputs`) & Dynamic `amend`**:
   - Upstream stages list produced paths or artifact IDs in `report` `outputs`; the coordinator reads them via `vlv show "$STAGE_A"` before dispatching downstream stages.
   - Use the minimal 5-field `Contract` JSON (`goal`, `scope`, `acceptance`, `budget`, `inputs`) and `vlv amend` (callable by `target.parent_id` or `root` via `--as`):
     ```json
     {
       "goal": "Validate built package against schema",
       "scope": "Read-only verification of stage_a and stage_b outputs",
       "acceptance": "All contract assertions exit 0",
       "budget": { "max_depth": 0, "max_children": 0, "max_retries": 2 },
       "inputs": ["artifacts/build.tar.gz", "artifacts/manifest.json"]
     }
     ```
     - **Contract amendment (`pending | active | failed`)**: Passing `--contract` increments `contract_version += 1` and logs a snapshot in `events` (`amend` cannot relax `runs.max_depth`). Per [`../SKILL.md`](../SKILL.md) §4, `--contract-version` on `report done` represents the version actually fulfilled: if an `active` stage hits `CONFLICT` after an amendment, it MUST read the amended contract via `vlv show "$STAGE_C"` and verify or update its work against the revised criteria before re-reporting with the new `contract_version`:
       ```sh
       vlv --state "$STATE" amend "$STAGE_C" --attempt "$PARENT_ATTEMPT" \
         --contract stage_c_resolved.json --as "$PARENT"
       ```
     - **Pure dependency repair (`pending | failed` only)**: Passing `--drop-after` / `--add-after` without `--contract` repairs edges atomically (drops first, then idempotent additions checked for dependency cycles via `DEPENDENCY_CYCLE`, exit `3`) **without** bumping `contract_version`:
       ```sh
       vlv --state "$STATE" amend "$STAGE_C" --attempt "$PARENT_ATTEMPT" \
         --drop-after "$OLD_STAGE" --add-after "$NEW_STAGE" --as "$PARENT"
       ```
   - Record cross-stage caveats and environment constraints via `vlv note add "$STAGE" [--attempt "$ATTEMPT"] --scope run --topic "<tag>" --content "..." --as "$SELF"`.
3. **Recovery Without Breaking `--after`**:
   - **`failed` stage (`fail` + `retry`)**:
     - If a live host unit hung or crashed without reporting, stop it via the host harness and mark it `failed` using `--target-attempt` to reject stale callbacks:
       ```sh
       vlv --state "$STATE" fail "$STAGE_B" --attempt "$PARENT_ATTEMPT" \
         --target-attempt "$STAGE_B_ATTEMPT" --reason "host process crashed" --as "$PARENT"
       ```
     - Reset in place via `vlv retry`:
       ```sh
       vlv --state "$STATE" retry "$STAGE_B" --attempt "$PARENT_ATTEMPT" \
         --reason "transient network error" --as "$PARENT"
       ```
       `retry` verifies `retry_count < min(ancestors_including_self.budget.max_retries)` and all strict ancestors are `active`, resets `failed -> pending`, increments **both `retry_count += 1` and `attempt += 1`** (invalidating any late callback from the old attempt), preserves history, and keeps every downstream `--after "$STAGE_B"` link intact. Dispatch a host unit to run `vlv resume "$STAGE_B" --attempt <new_attempt> --as "$STAGE_B"`.
   - **Open `ask` (`ask` -> `root` `answer` -> `just_unblocked` -> `resume`)**:
     - The stage calls `vlv ask "$STAGE_B" --attempt "$STAGE_B_ATTEMPT" --question "..." --as "$STAGE_B"` (remaining `status: active`, with `asks.attempt` pinned to the current attempt) and ends its turn cleanly.
     - `root` reads `vlv tree` (`open_asks`) and persists `vlv answer "$ASK_ID" --text "..." --as "$ROOT"`.
     - Follow [`../SKILL.md`](../SKILL.md) §6: once `own_blockers_empty($STAGE_B)` holds (all open asks on `$STAGE_B` are answered and dependencies are `done`), `vlv next "$PARENT"` reports `$STAGE_B` in `active` with `just_unblocked: true`, and the parent (with `own_open_asks(parent) == 0`) dispatches a host unit with the **same logical node ID** executing `vlv resume "$STAGE_B" --attempt <current_attempt> --as "$STAGE_B"` (incrementing `attempt += 1` and resetting `just_unblocked` to `false`). Never spawn a replacement node with a new ID, or downstream `--after` edges remain waiting on the abandoned node.
4. **`depth=1` Flat Planner vs. `depth>=2` Nesting**:
   - **`depth=1` default (`init --max-depth 1`)**: `root` is the sole `spawn` caller. When a planning stage decomposes downstream work, the planner worker returns the proposed stage DAG in `report done` (`outputs` / `summary`); `root` reads it via `vlv show "$PLANNER"` and calls `vlv spawn "$ROOT" --after "$PLANNER" ... --as "$ROOT"` for the execution stages.
   - **`depth>=2` nesting**: An intermediate stage container spawns and converges its own sub-DAG only when the host harness satisfies both preconditions in [`../adapters.md`](../adapters.md): (a) waiting intermediate containers yield execution capacity to descendants, and (b) deep `open_asks` surface to `root` and `root` answers / cross-branch completions trigger ancestor schedulers to re-run `vlv next`. Otherwise use `depth=1`.

## 4. Human Ask Points

- Place explicit checkpoints either by having the coordinator call `vlv ask` (while `active`) between stages, or by inserting a gate stage that calls `vlv ask` and ends its turn while remaining `active` until `root` runs `vlv answer "$ASK_ID" ... --as "$ROOT"`.
- Independent DAG branches without `--after` on the waiting stage continue executing without deadlock.

## 5. Check & Verification Nodes

- Insert an independent verification stage (`--after "$STAGE_A" --after "$STAGE_B"`, routed to an independent model via the host harness) prior to irreversible actions or final synthesis.
- If an upstream stage or nested container (`best-of-n` / `explore`) terminates `failed`, all downstream `--after` stages stay locked in `waiting_deps` / `needs_action` automatically; the coordinator reads `vlv show` to decide whether to `retry`, `amend`, spawn a recovery stage, or escalate via `vlv ask`.

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: `budget.max_depth` (bounded by `runs.max_depth`), `budget.max_children`, `budget.max_retries`, and dependency cycle detection (`DEPENDENCY_CYCLE`, exit `3`) across `spawn`, `amend`, and `retry`.
- **Model-enforced**:
  - Cap `vlv retry` attempts per stage by failure class before cancelling or escalating via `vlv ask`.
  - Reject unilateral DAG edits by stage workers; workers report needed topology changes in `report` `escalations` or `vlv ask` so the coordinator applies `amend` / `cancel` / `spawn`.

## 7. Domain Hooks & Composability

- **Stage-level composition**: Any stage can host [`fan-out.md`](fan-out.md), [`review-loop.md`](review-loop.md), [`best-of-n.md`](best-of-n.md), or [`explore.md`](explore.md) — either as a nested container on `depth>=2` hosts or flattened directly under `root` on `depth=1` hosts.
