---
name: pipeline
description: Run ordered multi-stage workflows or fan-in/fan-out dependency DAGs where downstream stages require upstream outputs, dependency gates, or acceptance checks before starting. Covers repeatable --after registration, next --explain blocker diagnostics, outputs-to-inputs handoff, dynamic amend repair, and unbroken --after recovery across failed stages or human asks. Do not use for independent subtasks with no ordering (use parallel-work), iterative critique/revision of one target (use review-loop, or compose it as a stage), comparing competing candidates (use best-of-n), or single-stage work.
---

# Pipeline

Ordered or DAG multi-stage workflows using repeatable single-value `spawn --after`, `outputs` -> `inputs` artifact handoff, dynamic `amend`, and unbroken `--after` recovery.

> **Prerequisite**: Shared launcher, entry/claim/recovery, worker, and parent loops live in [`../villv/references/execution.md`](../villv/references/execution.md); topology and Flows A–D live in [`../villv/adapters.md`](../villv/adapters.md).
> At a fresh `root` start, skip `vlv init` for simple work, defer to matching domain skills, and share one `vlv` run when combining Vill-V skills (do not bounce back to `villv` for pattern selection). Already-dispatched nodes preserve their claim/continuation/recovery route without re-initializing.

## 1. Purpose & When to Use

Use `pipeline` when work moves through ordered stages (`A -> B -> C`) or a fan-in/fan-out DAG (`{A, B} -> C -> D`) where downstream stages require upstream outputs or gates.

**When NOT to use:**
- Independent subtasks with no ordering — use [parallel-work](../parallel-work/SKILL.md).
- Iterative refinement against a critic — use [review-loop](../review-loop/SKILL.md) (or compose it as a stage).

## 2. Roles & Topology

| Conceptual Role | `vlv` Node State | Responsibility |
| :--- | :--- | :--- |
| **Coordinator** | `active` parent (`root` on `depth=1`, container on `depth>=2`) | Register DAG, inspect `vlv next`, dispatch ready stages, apply `retry` / `amend` / `cancel` |
| **Stage Worker** | `active` child | Execute one stage (or propose a sub-DAG on `depth=1`) and publish `outputs` in `report done` |

```text
stage_a ──┐
          ├──(--after stage_a --after stage_b)──▶ stage_c ──▶ stage_d (verifier)
stage_b ──┘
```

## 3. DAG Registration, `next --explain` & Dynamic `amend`

1. **Repeatable `--after <id>`**:
   Spawn stages under an `active` parent with repeatable single-value `--after` flags (`--attempt "$PARENT_ATTEMPT"` required for non-`root` parents, optional for `root`):
   ```sh
   vlv --state "$STATE" spawn "$PARENT" --attempt "$PARENT_ATTEMPT" \
     --after "$STAGE_A" --after "$STAGE_B" --contract stage_c.json --key "stage-c" --as "$PARENT"
   ```
   `vlv next "$PARENT"` marks a stage `ready_to_start` only when all `--after` dependencies are `done` and `own_open_asks(parent) == 0`.
2. **`next --explain` diagnostics**:
   `vlv next` returns `explain.blockers[]` **only when `--explain` is passed** (included even when empty; omitted without `--explain`). When a stage sits in `waiting_deps` or `needs_action`, run `vlv --state "$STATE" next "$PARENT" --explain`:
   - `waiting_deps`: upstream stage is `pending`, `active`, or `failed` (check `vlv tree` for upstream `open_asks`; a `failed` upstream still blocks downstream `--after` stages without marking them `broken_dep`).
   - `needs_action` (`failed`): stage itself failed; `retry` it (or `cancel` + downstream `amend --drop-after`).
   - `needs_action` (`broken_dep`): an upstream `--after` dependency was `cancelled`.
   - **Negative-result downstream lock**: an upstream `best-of-n` / `hypothesis-testing` container that reported `failed` (zero qualifiers) locks downstream `--after` stages out of `ready_to_start`.
3. **Artifact handoff (`outputs` -> `inputs`) & dynamic `amend`**:
   Record upstream `last_report.outputs` (via `vlv show "$STAGE_A"`) into downstream `contract.inputs` per the single-body convention in [execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop); share cross-stage caveats via `note add ... --scope run`. Note that **`--after` tracks `done` status only, NOT domain acceptance**: when downstream stages require accepted output, point `--after` at the accepting node or verify acceptance in the parent before dispatching — **never** treat a reviewer or checker reaching `done` as approval. Only `target.parent_id` or `root` may call `amend`:
   - **Contract amendment (`pending | active | failed`)**: `--contract` bumps `contract_version += 1` and logs an `events` snapshot (cannot relax `runs.max_depth`; see [cli-reference.md §2](../villv/references/cli-reference.md#2-commands--non-obvious-semantics)). If an `active` stage hits `CONFLICT` on `report done` from a `contract_version` mismatch (`expected_contract_version` after `amend`), it MUST inspect `vlv show` and verify/update work against amended criteria before re-reporting with the new `contract_version`; for other `CONFLICT` causes (`expected_attempt` lease loss -> stop turn immediately; `sqlite_error` -> retry with backoff), follow [execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop)'s `CONFLICT` classification.
   - **Pure dependency repair (`pending | failed` only)**: `--drop-after` / `--add-after` without `--contract` runs drops then idempotent adds + `DEPENDENCY_CYCLE` check **without** bumping `contract_version`:
     ```sh
     vlv --state "$STATE" amend "$STAGE_C" --attempt "$PARENT_ATTEMPT" \
       --drop-after "$OLD_STAGE" --add-after "$NEW_STAGE" --as "$PARENT"
     ```

## 4. Unbroken `--after` Recovery & `depth=1` vs. `depth>=2`

1. **`failed` stage (`fail --target-attempt` + `retry`)**:
   If a live host unit hangs or crashes, stop it first, `vlv fail "$STAGE_B" --target-attempt "$STAGE_B_ATTEMPT"` to fence the **target's** attempt and reject stale callbacks, then `vlv retry "$STAGE_B" ... --as "$PARENT"` (unlike `fail --target-attempt`, `--attempt` on `retry`, `amend`, and `cancel` validates only the **actor**, not target identity). `retry` verifies `max_retries` and `active` ancestors, resets `failed -> pending`, increments **both `retry_count += 1` and `attempt += 1`**, and preserves every downstream `--after "$STAGE_B"` link. Dispatch `vlv resume "$STAGE_B" --attempt <new_attempt> --as "$STAGE_B"`.
2. **Open `ask` (same node ID, never a replacement)**:
   A stage calling `vlv ask` stays `active` (pinning `asks.attempt`) and ends its turn. After `root` calls `vlv answer` and `own_blockers_empty` holds, `vlv next` reports `just_unblocked: true`; the parent (with `own_open_asks(parent) == 0`) dispatches `vlv resume "$STAGE_B" --attempt <current_attempt> --as "$STAGE_B"` on the **same logical node ID**, where answered asks return in `data.asks` (distinguished across attempts by `ask.attempt`). Never spawn a replacement node with a new ID, or downstream `--after` edges remain stranded on the abandoned node.
3. **`depth=1` Flat Planner vs. `depth>=2` Nesting**:
   - **`depth=1` (`init --max-depth 1`)**: `root` is the sole `spawn` caller. A planner returns the proposed sub-DAG in `report done` (`outputs`/`summary`); `root` reads `vlv show "$PLANNER"` and spawns execution stages `--after "$PLANNER"`.
   - **`depth>=2` nesting**: An intermediate container spawns and converges its own sub-DAG only when both preconditions in [adapters.md §1](../villv/adapters.md#1-topology-contract) hold.

## 5. Human Asks, Verification & Circuit Breakers

- **Human asks**: Use the gate owner required by the domain. A dedicated gate stage can ask while independent siblings proceed. If the coordinator asks directly, account for the [parent dispatch restriction](../villv/references/execution.md#goal-continuity) first.
- **Verification & negative-result locks**: Attach an independent verifier (`--after` upstream stages, heterogeneous model) prior to irreversible actions or final synthesis. When an upstream stage or container finishes `failed`, downstream `--after` stages remain locked; the coordinator inspects `show` to `retry`, `amend`, spawn recovery, or `ask`.
- **Circuit breakers**: `vlv` enforces `max_depth`, `max_children`, `max_retries`, and `DEPENDENCY_CYCLE` across `spawn`, `amend`, and `retry` ([cli-reference.md §4](../villv/references/cli-reference.md#4-budgets--scheduling-predicates)). Cap retries by failure class; workers request topology changes via `escalations` or `ask` rather than mutating the DAG directly.

## 6. Composability

Any stage can host [parallel-work](../parallel-work/SKILL.md), [review-loop](../review-loop/SKILL.md), [best-of-n](../best-of-n/SKILL.md), or [hypothesis-testing](../hypothesis-testing/SKILL.md) (nested on `depth >= 2`, flattened directly under `root` on `depth=1`).
