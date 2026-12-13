# Pattern: explore

Open-ended parallel hypothesis exploration where majority failure is expected, findings flow through the `run`-scoped knowledge board, obsolete branches are pruned via `cancel`, and zero selections trigger a mandatory negative-result failure path. See [SKILL.md](../SKILL.md) and [adapters.md](../adapters.md) for base orchestration rules.

## 1. Purpose & When to Use

Use `explore` when testing open-ended ideas or diagnostic hypotheses where most branches are expected to fail and you want up to `k` validated winners.

**When NOT to use:**
- Evidence guides later rounds and a report with no winners can satisfy the goal — use [research-loop.md](research-loop.md).
- Every child must succeed to assemble one whole — use [fan-out.md](fan-out.md).
- Scoring `N` variations of one known approach to select `1` — use [best-of-n.md](best-of-n.md).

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

1. **Branch reporting**: Spawn branches without `--after` between them. Branches write detailed evidence and dead-end findings once to persistent paths in `report.outputs` (surviving worktree cleanup) with a concise `report.summary`. Monitor progress via `vlv next "$CONTAINER"` (omits `done`), inspect each finished branch's `last_report` (`summary`, `score`, `outputs`, `followups`) via `vlv --state "$STATE" show <branch>`, and verify the actual referenced artifacts against domain `acceptance` to track up to `k` qualifying winners (**never** treat `status: "done"` alone as a qualifying winner).
2. **Real-time dead-end sharing (`--scope run`)**:
   Branches share validated data quirks, environment constraints, and failed paths using `--scope run` (default) so sibling branches receive them:
   ```sh
   vlv --state "$STATE" note add "$SELF" --attempt "$ATTEMPT" \
     --scope run --topic "<domain>" \
     --content "Approach X diverges when variance < 1e-4; skip unnormalized variants" --as "$SELF"
   ```
   `--scope subtree` is branch-local and invisible to sibling branches.
3. **Peer corrections & note recovery**:
   Only `root` or the original author (same run, mount node, and scope) may call `--supersedes` ([cli-reference.md §2](../references/cli-reference.md#2-all-14-commands--flags)). When refining or correcting a peer's note, append a **new `--scope run` note** citing the earlier note ID (never `--supersedes` another author's note). Because `resume` (and default `show`) returns `NoteIndex` entries **without `content` even when `omitted_notes == 0`**, read dead-end bodies via `vlv note list --node "$SELF" [--topic "<domain>"]` (raising `--limit` to `total_matching` if `omitted_notes > 0`) per [SKILL.md §3](../SKILL.md#3-core-task-model--worker-loop), check `latest_external_note_id` for newly visible external notes, and record adopted observations concisely in `report.summary`.

## 4. Pruning, Stop-Before-Cancel & Zero-Selection Path

1. **Immediate dead-end `cancel`**:
   When a settled branch is permanently `failed` and will not be retried, follow [adapters.md Flow D](../adapters.md#flow-d-safe-early-pruning) (stop live subtree units and confirm exit) and `vlv cancel` it **before yielding turn and before opening any own `vlv ask`** (non-`root` `cancel` fails with `NOT_READY` while `own_open_asks > 0`; hold human-gated decisions until after `root` `answer`). Cancelling preserves `last_report` while avoiding repeated `needs_attention` wakeups. Branch `ask` calls stay `active` while unblocked siblings continue.
2. **Stop ALL live subtree units before `cancel` once `k` winners qualify (or a dead-end note invalidates peers)**:
   - Purely `pending` subtrees (zero live units): call `vlv cancel` directly.
   - Any branch with live units: **FIRST stop EVERY live host execution unit across `<branch>`'s entire subtree** and confirm all jobs exited, **THEN** run `vlv cancel "$BRANCH_ID" ... --as "$CONTAINER"`.
   - Cancel ALL remaining dispensable `pending`, `active`, AND permanently `failed` branches (required for `can_report_done: true`), leaving `done` non-selected branches intact (`INVALID_STATUS` on `done`), and inspect `affected_dependents`.
   - Follow [Dedicated vs. Inline Lifecycle](../SKILL.md#dedicated-container-vs-inline-coordinator-lifecycle): pass selected winner IDs and outputs in `report done` (dedicated container) or downstream to the enclosing workflow (`active` inline coordinator).
3. **Mandatory zero-selection negative-result path**:
   If **`0`** hypotheses qualify, **never** lower the threshold or force-select a weak branch:
   - **Dedicated container**: Settle or stop-and-`cancel` `pending | active` descendants (`ACTIVE_DESCENDANTS` otherwise) and submit `vlv report "$CONTAINER" --status failed ...` (locking `--after "$CONTAINER"` and citing dead-end notes in `outputs`/`followups`). Because a `failed` node cannot call `vlv ask` (`INVALID_STATUS`), `$CONTAINER`'s **`active` parent** reads `vlv show` and calls `vlv ask`.
   - **Inline coordinator (`root` or longer-lived parent)**: `cancel` permanently `failed` branches before `vlv ask` (`NOT_READY` on non-`root` while `own_open_asks > 0`), keep the parent `active` (no `report failed`), and call `vlv ask` directly.

## 5. Human Asks, Verification & Circuit Breakers

- **Human asks**: Optional mid-exploration `vlv ask` (while `active`) to filter hypotheses/thresholds; zero-selection escalates via the `active` parent (for a `failed` dedicated container) or inline coordinator directly.
- **Independent checker**: Attach a heterogeneous checker (`--after "$EXPLORE_CONTAINER"` on dedicated container, or directly under `root` once winners are selected — never `--after "$ROOT"`). A zero-selection `failed` container keeps downstream `--after` checkers locked.
- **Circuit breakers**: `vlv` enforces `max_children` (non-`cancelled` children, so `cancel` frees slots), `max_depth`, and `max_retries` ([cli-reference.md §4](../references/cli-reference.md#4-budgets--scheduling-predicates)). Model rules prohibit lowering zero-selection thresholds and require pruning branches duplicating proven dead ends (stop all live subtree units first, then `cancel`).

## 6. Composability

Throttle scarce hardware/API contention in the host harness or serialize via `--after`. Nests in [pipeline.md](pipeline.md) (or runs directly under `root` on `depth=1` per [adapters.md §1](../adapters.md#1-topology-contract)); branches may nest [review-loop.md](review-loop.md) on `depth >= 2`.
