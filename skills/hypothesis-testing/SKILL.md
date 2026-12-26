---
name: hypothesis-testing
description: Run open-ended parallel hypothesis or diagnostic exploration where most branches are expected to fail, siblings share validated dead ends in real time, obsolete branches are pruned early, and delivery requires up to k validated winners. Use when competing ideas inform each other and zero qualifiers trigger a failure escalation. Do not use when a negative or zero-selection assessment satisfies delivery (use research-loop), when every branch must succeed to build one whole (use parallel-work), when comparing N independent variants to pick one (use best-of-n), or for simple single-session checks.
---

# Hypothesis Testing

Open-ended parallel hypothesis exploration where majority failure is expected, findings flow through the `run`-scoped knowledge board, obsolete branches are pruned via `cancel`, and zero selections trigger a mandatory negative-result failure path.

> Prerequisite: Uses the shared protocol in [`../villv/references/execution.md`](../villv/references/execution.md) (launcher, claim/recovery, worker & parent loops, lifecycle) and [`../villv/adapters.md`](../villv/adapters.md) (topology & Flows A–D). At a fresh `root` start, skip `vlv init` for simple tasks, defer to matching domain skills, and share one `vlv` run when combining Vill-V skills (no recursive re-selection through `villv`). Already-dispatched nodes preserve existing claim, continuation, and recovery routes without re-initializing.

## 1. Purpose & When to Use

Use `hypothesis-testing` when testing open-ended ideas or diagnostic hypotheses where most branches are expected to fail and you want up to `k` validated winners.

**When NOT to use:**
- Evidence guides later rounds and a report with no winners can satisfy the goal — use [research-loop](../research-loop/SKILL.md).
- Every child must succeed to assemble one whole — use [parallel-work](../parallel-work/SKILL.md).
- Scoring `N` variations of one known approach to select `1` — use [best-of-n](../best-of-n/SKILL.md).

## 2. Roles & Topology

| Conceptual Role | `vlv` Node State | Responsibility |
| :--- | :--- | :--- |
| **Coordinator / Container** | `active` parent (`root` or dedicated container) | Seed branches, curate up to `k` winners, stop/cancel obsolete branches, enforce zero-selection rule |
| **Explorer Branch** | `active` child | Test one hypothesis, share dead ends via `note add --scope run`, report `score`, `outputs`, `followups` |

```text
explore_container (active, target: up to k winners)
  ├── branch_1 ──▶ failed (logged dead end via note add --scope run; cancel if k winners qualify)
  ├── branch_2 ──▶ done + meets acceptance (selected winner)
  └── branch_3 ──▶ active ──▶ stop ALL live subtree host units ──▶ vlv cancel
        └──▶ downstream --after explore_container: ready if done; LOCKED if failed
```

## 3. Shared Knowledge Board (`--scope run` vs. `--scope subtree`)

1. **Branch reporting**: Spawn branches without `--after` between them. Branches record persistent file paths for detailed evidence and dead ends in `report.outputs` with a concise `summary` ([execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop)). Monitor via `vlv next "$CONTAINER"` (omits `done`), inspect each finished branch's `last_report` (`summary`, `score`, `outputs`, `followups`) via `vlv --state "$STATE" show <branch>`, and verify referenced artifacts against domain `acceptance` to track up to `k` qualifying winners (**never** treat `status: "done"` alone as a qualifying winner).
2. **Real-time dead-end sharing (`--scope run`)**:
   Branches share validated data quirks, environment constraints, and failed paths using `--scope run` (default) so sibling branches receive them:
   ```sh
   vlv --state "$STATE" note add "$SELF" --attempt "$ATTEMPT" \
     --scope run --topic "<domain>" \
     --content "Approach X diverges when variance < 1e-4; skip unnormalized variants" --as "$SELF"
   ```
   `--scope subtree` is branch-local and invisible to sibling branches.
3. **Peer corrections & note recovery**:
   Only `root` or the original author (same run, mount node, and scope) may call `--supersedes` ([cli-reference.md §2](../villv/references/cli-reference.md#2-commands--non-obvious-semantics)). When refining or correcting a peer's note, append a **new `--scope run` note** citing the earlier note ID (never `--supersedes` another author's note). Default `resume`/`show` return note indices only; read dead-end bodies via `vlv note list --node "$SELF" [--topic "<domain>"]` and check `latest_external_note_id` per [execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop). Record adopted observations concisely in `report.summary`.

## 4. Pruning, Stop-Before-Cancel & Zero-Selection Path

1. **Immediate dead-end `cancel`**:
   When a settled branch is permanently `failed` and will not be retried, follow [adapters.md Flow D](../villv/adapters.md#flow-d-safe-early-pruning) (stop live subtree units and confirm exit) and `vlv cancel` it **before yielding turn and before opening any own `vlv ask`** (non-`root` `cancel` fails with `NOT_READY` while `own_open_asks > 0`; hold human-gated decisions until after `root` `answer`). Cancelling preserves `last_report` while avoiding repeated `needs_attention` wakeups. Branch `ask` calls stay `active` while unblocked siblings continue.
2. **Stop ALL live subtree units before `cancel` once `k` winners qualify (or a dead-end note invalidates peers)**:
   - Purely `pending` subtrees (zero live units): call `vlv cancel` directly.
   - Any branch with live units: **FIRST stop EVERY live host execution unit across `<branch>`'s entire subtree** and confirm all jobs exited, **THEN** run `vlv cancel "$BRANCH_ID" ... --as "$CONTAINER"`.
   - Cancel ALL remaining dispensable `pending`, `active`, AND permanently `failed` branches (required for `can_report_done: true`), leaving `done` non-selected branches intact (`INVALID_STATUS` on `done`), and inspect `affected_dependents`.
   - Follow [Dedicated vs. Inline Lifecycle](../villv/references/execution.md#dedicated-container-vs-inline-coordinator-lifecycle): pass selected winner IDs and outputs in `report done` (dedicated container) or downstream to the enclosing workflow (`active` inline coordinator).
3. **Mandatory zero-selection negative-result path**:
   If **`0`** hypotheses qualify, **never** lower the threshold or force-select a weak branch:
   - **Dedicated container**: Settle or stop-and-`cancel` `pending | active` descendants (`ACTIVE_DESCENDANTS` otherwise) and submit `vlv report "$CONTAINER" --status failed ...` (locking `--after "$CONTAINER"` and citing dead-end notes in `outputs`/`followups`). Because a `failed` node cannot call `vlv ask` (`INVALID_STATUS`), `$CONTAINER`'s **`active` parent** reads `vlv show` and calls `vlv ask`.
   - **Inline coordinator (`root` or longer-lived parent)**: `cancel` permanently `failed` branches before `vlv ask` (`NOT_READY` on non-`root` while `own_open_asks > 0`), keep the parent `active` (no `report failed`), and call `vlv ask` directly.

## 5. Human Asks, Verification & Circuit Breakers

- **Human asks**: Optional mid-exploration `vlv ask` (while `active`) to filter hypotheses/thresholds; zero-selection escalates via the `active` parent (for a `failed` dedicated container) or inline coordinator directly.
- **Independent checker**: Attach a heterogeneous checker (`--after "$EXPLORE_CONTAINER"` on dedicated container, or directly under `root` once winners are selected — never `--after "$ROOT"`). A zero-selection `failed` container keeps downstream `--after` checkers locked.
- **Circuit breakers**: `vlv` enforces `max_children` (non-`cancelled` children, so `cancel` frees slots), `max_depth`, and `max_retries` ([cli-reference.md §4](../villv/references/cli-reference.md#4-budgets--scheduling-predicates)). Model rules prohibit lowering zero-selection thresholds and require pruning branches duplicating proven dead ends (stop all live subtree units first, then `cancel`).

## 6. Composability

Throttle scarce hardware/API contention in the host harness or serialize via `--after`. Nests in [pipeline](../pipeline/SKILL.md) (or runs directly under `root` on `depth=1` per [adapters.md §1](../villv/adapters.md#1-topology-contract)); branches may nest [review-loop](../review-loop/SKILL.md) on `depth >= 2`.
