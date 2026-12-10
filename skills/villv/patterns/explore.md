# Pattern: `explore`

Open-ended parallel hypothesis exploration where majority failure is expected, findings flow through the shared `run`-scoped knowledge board, obsolete `pending`/`active`/`failed` branches are pruned via `cancel` before `report done`, and zero selections trigger a mandatory negative-result failure report.

## 1. Purpose & When to Use

Use `explore` when testing open-ended ideas, research directions, or diagnostic hypotheses where most branches are expected to fail and you want up to `k` validated winners.

**When NOT to use:**
- Every child must succeed to assemble one whole — use [`fan-out.md`](fan-out.md).
- You want `N` variations of one known approach scored to select `1` — use [`best-of-n.md`](best-of-n.md).

## 2. Harness-Side Execution Roles

| Conceptual Role | `vlv` Node State | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| **Coordinator / Container** | `active` parent (`root` or dedicated container) | Seed branches, curate up to `k` winners, stop/cancel obsolete branches, verify `can_report_done`, enforce zero-selection rule | Persistent decision maker judging survivors against `acceptance` |
| **Explorer Branch** | `active` child | Execute one hypothesis, share dead ends/insights via `vlv note add --scope run`, report `score`, `outputs`, and evidence | Host harness routes branches to strong experimentation models/agents |

## 3. Topology, Knowledge Board, Pruning & Convergence

```text
explore_container (active, target: up to k winners)
  ├── branch_1 (hypothesis A) ──▶ failed (wrote dead-end insight via note add --scope run)
  │     └── cancelled before container report done once k winners qualify (or kept failed on 0-selection report failed)
  ├── branch_2 (hypothesis B) ──▶ done + meets acceptance bar (selected winner)
  └── branch_3 (hypothesis C) ──▶ active ──▶ stop ALL live host units in subtree ──▶ vlv cancel (pruned once k winners selected)
        │
        ▼ (downstream --after explore_container)
  ready ONLY if explore_container finishes done; stays LOCKED if failed (0 winners)
```

1. **Container & Branch Reporting**:
   Spawn the exploration container (or run directly from `root` on `depth=1` hosts) and spawn hypothesis branches without `--after` dependencies between them. Require each completed branch to report `score`, `outputs`, and `followups`:
   ```sh
   vlv --state "$STATE" spawn "$ROOT" \
     --contract explore.json --key "explore-1" --as "$ROOT"
   ```
   ```json
   {
     "status": "done",
     "summary": "Hypothesis B passed acceptance criteria with verified score 0.86",
     "outputs": ["branches/hyp_b/result.json"],
     "score": 0.86,
     "escalations": [],
     "followups": ["Note n_note_14 captures edge case on sparse inputs"]
   }
   ```
   Track up to `k` qualifying survivors in the coordinator as branches settle in `vlv next "$CONTAINER"`.
2. **Shared Knowledge Board (`--scope run` vs. `--scope subtree`)**:
   - Branches share validated data quirks, environment constraints, and failed paths in real time using **`--scope run`** (the default scope) so sibling branches receive them:
     ```sh
     vlv --state "$STATE" note add "$SELF" --attempt "$ATTEMPT" \
       --scope run --topic "<domain>" \
       --content "Approach X diverges when input variance < 1e-4; skip variants without normalization" \
       --as "$SELF"
     ```
   - **Why `--scope run` matters**: `--scope subtree` is branch-local and visible ONLY to the mount node and its descendants — siblings in other branches cannot see `--scope subtree` notes.
   - **Peer corrections & supersession**: Follow [`../SKILL.md`](../SKILL.md) for the single authoritative `note --supersedes` authorization rule. When one branch refines or corrects another branch's finding, it appends a **new `--scope run` note** referencing the earlier note ID (never calling `--supersedes` on another author's note). Downstream consumers see applicable notes on `vlv resume` (recovering truncated notes via `vlv note list --node "$SELF"` per [`../SKILL.md`](../SKILL.md) §7) and record which observation they adopted in `report.summary`.
3. **Evaluate, Stop Live Host Jobs, `vlv cancel`, & Converge (`can_report_done: true`)**:
   Monitor progress via `vlv --state "$STATE" next "$CONTAINER"` and inspect settled branches via `vlv show <branch>` as they finish rather than waiting for every slow branch:
   - **Cancel permanently `failed` dead-end branches immediately during monitoring**: Whenever a settled branch is permanently `failed` and will not be retried, follow [`../adapters.md`](../adapters.md) Flow D (stop any still-live host execution units in its subtree and confirm they have exited first) and call `vlv cancel` on it **before yielding the container's turn** — and **before opening any own `vlv ask`** (since non-`root` `vlv cancel` is rejected with `NOT_READY` while `own_open_asks > 0`; keep decisions requiring human input after `root` records `vlv answer`). Cancelling preserves `last_report` evidence on the node while avoiding repeated `needs_attention` wakeups while other branches keep running.
   - If a branch opens a `vlv ask` (staying `active`), unblocked sibling branches continue executing; `vlv tree` surfaces the `open_ask` for `root` to `answer`.
   - Once `k` qualifying winners reach `done` — or a knowledge-board discovery invalidates remaining branches — prune all remaining dispensable non-terminal branches safely:
     1. **For purely `pending` subtrees (zero live host units)**: call `vlv cancel` directly.
     2. **For any branch with live host execution units in its subtree**: FIRST stop/terminate **every live host execution unit across `<branch>`'s entire subtree** via the host harness and confirm all underlying jobs have exited, **THEN** execute `vlv cancel`:
        ```sh
        # After stopping EVERY live host job in <branch>'s subtree & confirming all processes exited:
        vlv --state "$STATE" cancel "$BRANCH_ID" --attempt "$CONTAINER_ATTEMPT" \
          --reason "k qualifying winners selected" --as "$CONTAINER"
        ```
     3. **Cancel ALL remaining dispensable `pending`, `active`, AND permanently `failed` branches**: Because `report done` requires zero `pending | active | failed` descendants, ensure no uncancelled `failed` branches remain before calling `report done`, while leaving `done` non-selected branches intact (`cancel` on `done` fails with `INVALID_STATUS`, exit `3`).
     4. Inspect `affected_dependents` returned by `vlv cancel` if any cross-branch nodes depended on a cancelled branch.
   - Follow [`../SKILL.md`](../SKILL.md) §4's lifecycle rule: for a dedicated container (or `root` concluding the run), verify `can_report_done: true` in `vlv next "$CONTAINER"` and submit `vlv report "$CONTAINER"` (`status: "done"` with selected winner IDs and outputs); for an inline coordinator, keep the parent `active` and hand the selected winners to the enclosing workflow.
4. **Mandatory Zero-Selection Negative-Result Path**:
   If **`0`** hypotheses qualify after branches settle, **do NOT lower the threshold or force-select a weak branch**. Follow [`../SKILL.md`](../SKILL.md) §4's lifecycle rule:
   - **Dedicated container**: Ensure no `pending | active` descendants remain (`ACTIVE_DESCENDANTS`, exit `3`, otherwise; cancel any permanently `failed` branches you will not retry **before yielding or opening an ask** if you do not need them uncancelled as raw failure rows, keeping `last_report` evidence intact) and submit `vlv report "$CONTAINER" --file negative_report.json --attempt "$CONTAINER_ATTEMPT" --as "$CONTAINER"` with **`status: "failed"`** (keeping downstream `--after "$CONTAINER"` nodes locked):
     ```json
     {
       "status": "failed",
       "summary": "0 of 5 hypotheses passed acceptance; all dead ends logged to knowledge board.",
       "outputs": ["notes/negative_summary.md"],
       "escalations": ["Recommend narrowing problem scope or revising baseline assumptions"],
       "followups": ["Run-scoped notes document environment quirks for future runs"]
     }
     ```
     Because a `failed` node cannot call `vlv ask` (`INVALID_STATUS`, exit `3`), `$CONTAINER`'s **`active` parent** reads `vlv show "$CONTAINER"` and calls `vlv ask` on itself.
   - **Inline coordinator (`root` or longer-lived parent)**: Cancel permanently `failed` branches you will not retry **before** calling `vlv ask` (non-`root` `cancel` rejects with `NOT_READY` while `own_open_asks > 0`), keep the parent `active` (no `report failed`), and call `vlv ask "$SELF" [--attempt "$ATTEMPT"] --question "..." --as "$SELF"`.

## 4. Human Ask Points

- **Pre-launch / mid-exploration checkpoint**: Optionally call `vlv ask` (while `active`) to let the human filter proposed hypotheses or confirm evaluation thresholds before committing heavy compute.
- **Zero-selection checkpoint**: On a dedicated container's negative-result `failed` report, the **`active` parent** reads `vlv show` and calls `vlv ask` with the negative findings; an inline coordinator (`root` or longer-lived parent) keeps itself `active` and calls `vlv ask` directly.

## 5. Check & Verification Nodes

- Attach an independent checker (routed to a distinct model via the host harness) to audit selected winners before final adoption: pass `--after "$EXPLORE_CONTAINER"` when running inside a dedicated container node, or—when `root` hosts the exploration inline—spawn the checker directly under `root` once qualifying winners are selected (never `--after "$ROOT"`).
- When running inside a dedicated container node, a zero-selection container exits `status: failed`, keeping the downstream `--after "$EXPLORE_CONTAINER"` checker locked automatically.

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: Follow [`../SKILL.md`](../SKILL.md) §4 (`budget.max_children` limits non-`cancelled` direct children — cancelled branches free slots — alongside `budget.max_depth` and `budget.max_retries`).
- **Model-enforced**:
  - Strict enforcement of the zero-selection negative-result rule.
  - Immediate pruning of branches duplicating a proven dead end on the knowledge board (stop every live host execution unit across the branch's entire subtree first, then `vlv cancel`).

## 7. Domain Hooks & Composability

- **Host-managed resource contention**: When branches contend on scarce hardware or API limits, throttle concurrency in the host harness or serialize contended phases with `--after`.
- **Composability**: Nests inside [`pipeline.md`](pipeline.md) or domain research/exploration skills (or runs flattened under `root` on `depth=1` hosts); individual branches may internally nest [`review-loop.md`](review-loop.md) on `depth>=2` hosts.
