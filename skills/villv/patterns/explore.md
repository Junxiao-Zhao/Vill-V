# Pattern: `explore`

Open-ended parallel hypothesis exploration under a `--gather pick:k` container where majority failure is expected, findings flow through the shared knowledge board, and zero selections trigger a mandatory negative-result failure report.

## 1. Purpose & When to Use

Use `explore` when testing open-ended ideas, research directions, or diagnostic hypotheses where most branches are expected to fail and you want up to `k` validated winners.

**When NOT to use:**
- Every child must succeed to assemble one whole — use [`fan-out.md`](fan-out.md).
- You want `N` variations of one known approach scored to pick `1` — use [`best-of-n.md`](best-of-n.md).

## 2. Roles & Routing (`run.roles`)

| Role Key | Node Kind | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| `orchestrator` | `thread` | Seed branches, curate knowledge board, run `vlv pick` / `vlv cancel`, enforce zero-pick rule | Persistent decision maker judging survivors against `acceptance` |
| `explorer` | `worker` (or `thread`) | Execute one hypothesis, record dead ends/insights via `vlv note add`, report `score` & evidence | Strong domain experimentation capability; diversify roles across branches if helpful |

## 3. Topology, Stages, Dependencies & Gathering

```text
explore_container (--gather pick:k)
  ├── branch_1 (hypothesis A) ──▶ failed (writes dead-end insight via vlv note add)
  ├── branch_2 (hypothesis B) ──▶ done + meets bar ──▶ vlv pick <explore_container> branch_2
  └── branch_M (hypothesis C) ──▶ running ──▶ stop ALL running units in subtree via harness ──▶ vlv cancel (pruned once k winners picked)
        │
        ▼ (downstream --after explore_container)
  unlocks ONLY if container finishes done (>=1 picked); stays LOCKED if failed (0 picked)
```

1. **Container & Completion Rule (`--gather pick:k`)**: Spawn the container with `--gather pick:k` (`k >= 1`), and require each branch to submit `report.score`, `outputs`, and `followups`:
   ```sh
   vlv --state "$STATE" --as "$SELF" spawn "$ROOT" \
     --kind thread --role orchestrator --gather pick:2 --contract explore.json --key "explore-1"
   ```
   ```json
   {
     "status": "done",
     "summary": "Hypothesis B passed acceptance criteria with verified score 0.86",
     "outputs": ["branches/hyp_b/result.json"],
     "score": 0.86,
     "escalations": [],
     "followups": ["Note #14 captures edge case on sparse inputs"]
   }
   ```
   The container may finish when **either**:
   - `k` children are marked selected via `vlv --state "$STATE" --as "$SELF" pick <container> <child>`, **OR**
   - All children have reached a terminal or `failed` state.
2. **Shared Knowledge Board (`vlv note`)**:
   - Branches share validated data quirks, environment constraints, and failed paths in real time so siblings avoid repeating dead ends:
     ```sh
     vlv --state "$STATE" --as "$SELF" note add "$SELF" --scope "<domain>" \
       --content "Approach X diverges when input variance < 1e-4; skip variants without normalization"
     ```
   - Inspect omitted notes on demand via `vlv --state "$STATE" note list --scope "<domain>"` whenever `vlv resume` reports `omitted_notes > 0`.
   - When a later branch corrects or refines an earlier note, supersede it via `--supersedes <old_note_id>`. Contradictory observations remain side-by-side in the board (no tool-enforced `disputed` state); downstream consumers evaluate both notes and record which conclusion they adopted and why in their `report.summary`.
3. **Wait, Evaluate, Pick, & Prune (`vlv cancel`)**:
   - Loop on `vlv --state "$STATE" wait "$CONTAINER" --since "$CURSOR" --timeout <T>`, advancing `--since` with `next_cursor` (paginate if `has_more: true`). Evaluate each finished branch as it lands rather than waiting for every slow branch:
     - If a branch blocks on `vlv ask`, siblings continue unblocked; `vlv wait` surfaces the inbox immediately.
     - If a branch passes `acceptance` (verified `score` and evidence), pick it right away:
       ```sh
       vlv --state "$STATE" --as "$SELF" pick "$CONTAINER" "$WINNER_ID"
       ```
     - Once `k` strong winners are picked — or a knowledge-board discovery invalidates remaining unpicked branches — prune redundant branches safely:
       - **Purely `pending` subtrees (zero running nodes)**: cancel directly via `vlv cancel <branch>`.
       - **Branches with any `running` execution unit in their subtree**: FIRST terminate/stop **every running execution unit across `<branch>`'s entire subtree** (both the branch node itself and any independently dispatched running descendants) via the harness and confirm all underlying jobs/processes have exited, **THEN** execute `vlv cancel <branch>` so resource leases across the subtree are never freed while an old job is still running:
         ```sh
         # After stopping EVERY running harness job in <branch>'s subtree & confirming all processes exited:
         vlv --state "$STATE" --as "$SELF" cancel "$BRANCH_ID" --reason "k qualifying winners already picked"
         ```
       `vlv cancel` updates node status, cascades across the branch's entire subtree, and immediately frees held resource slots for every descendant without terminating external harness jobs or consuming `max_rounds` budget.
4. **Mandatory Zero-Selection Negative-Result Rule (§5.4)**:
   - If **0** candidates meet the acceptance criteria after all branches conclude, **do NOT lower the threshold or force-pick a weak branch**.
   - The explore container MUST submit `vlv report "$CONTAINER" --file negative_report.json` with **`status: "failed"`** and a structured negative-result report documenting hypotheses tested, failure causes, and dead ends:
     ```json
     {
       "status": "failed",
       "summary": "0 of 5 hypotheses passed acceptance; all dead ends logged to knowledge board.",
       "outputs": ["notes/negative_summary.md"],
       "escalations": ["Recommend narrowing problem scope or revising baseline assumptions"],
       "followups": ["Note IDs #12, #15 document environment quirks for future runs"]
     }
     ```
   - Downstream nodes wired via `--after <explore_container>` remain **locked**, leaving the parent/human to decide whether to spawn a new wave, `amend` constraints, or stop.

## 4. Human Ask Points

- **Pre-launch / mid-exploration checkpoint**: Optionally call `vlv ask` to let the human filter proposed hypotheses or confirm evaluation thresholds before committing heavy compute.
- **Zero-selection checkpoint**: When the container terminates `failed` with a negative-result report, call `vlv ask` with the negative findings so the human chooses next steps (unless bounded auto-replan was pre-authorized).

## 5. Check & Verification Nodes

- Attach an independent checker (`--after <explore_container>`, `differ_from: [<picked_children...>]`) downstream of the explore container to audit selected winners before final adoption.
- Because a zero-selection container exits `status: failed`, the downstream checker stays locked automatically when nothing qualifies.

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: `budget.max_children` (caps total explored branches), `budget.max_rounds.<loop>` (caps per-branch refinement rounds), `budget.max_depth`.
- **Model-enforced**:
  - Strict enforcement of the zero-selection `failed` + negative-result report rule.
  - Immediate pruning of branches duplicating a proven dead end on the knowledge board (stop every `running` execution unit across the branch's entire subtree via the harness and confirm all jobs/processes exited first, then `vlv cancel`; only `pending` subtrees with zero running nodes may call `vlv cancel` directly).

## 7. Domain Hooks & Composability

- **Resource slots**: When branches contend on scarce hardware or API limits, require branches to hold `vlv lease <node> <slot>` / `vlv release <node> <slot>` strictly around the contended execution step.
- **Composability**: Nests inside [`pipeline.md`](pipeline.md) or domain research/exploration workflow skills; individual branches may internally nest [`review-loop.md`](review-loop.md) or bounded iterative refinement.
