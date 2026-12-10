# Pattern: `best-of-n`

Generate `N` independent candidate solutions in parallel, evaluate all `done` candidates with an independent heterogeneous judge against an explicit `acceptance` rubric, select one winner or emit a zero-qualifying negative report, and satisfy Route A's `can_report_done` convergence gate.

## 1. Purpose & When to Use

Use `best-of-n` when a single hard problem benefits from diverse independent attempts (alternative designs, algorithms, patches, or formulations) and comparative evaluation outperforms a single-shot attempt.

**When NOT to use:**
- Subtasks partition one deliverable rather than competing — use [`fan-out.md`](fan-out.md).
- Exploring many open-ended hypotheses where majority failure is expected and you want up to `k` survivors — use [`explore.md`](explore.md).

## 2. Harness-Side Execution Roles

| Conceptual Role | `vlv` Node State | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| **Coordinator / Container** | `active` parent (`root` or dedicated container) | Define `acceptance` rubric, spawn `N` candidates + judge, `cancel` dispensable non-terminal candidates, verify `can_report_done`, submit final `report` | Persistent coordinator owning final selection and downstream handoff |
| **Candidate Worker** | `active` child | Independently produce candidate `i` within isolated output paths and attach artifacts in `report` `outputs` | Optionally diversify approaches/models across candidates via host harness |
| **Independent Judge** | `active` child (`--after` settled `done` candidates) | Compare all `done` candidates strictly against `acceptance`, verify claims, record `score` & winner recommendation | Host harness routes to a strong analytical model **heterogeneous** from the candidates |

## 3. Topology, Stages, Dependencies & Convergence

```text
container (active)
  ├── cand_1 (done)   ──┐
  ├── cand_2 (done)   ──┼──(--after cand_1 --after cand_2)──▶ judge (done)
  └── cand_3 (failed) ─(must be cancelled before container report done)
                                                                  │
                                                                  ▼
                     stop live units + cancel pending/active/failed losers (keep done losers intact)
                     verify can_report_done: true in vlv next -> container report done
```

1. **Container & Parallel Candidates**:
   Spawn `N` independent candidate workers under `$CONTAINER` (no `--after` between candidates). Isolate candidate output locations in each candidate's plain-text `scope` and diversify framing via `inputs` or host model routing.
   - Monitor candidates via `vlv --state "$STATE" next "$CONTAINER"`.
   - If a candidate fails transiently, reset it via `vlv retry "$CAND" [--attempt "$CONTAINER_ATTEMPT"] --reason "<cause>" --as "$CONTAINER"` and dispatch `vlv resume "$CAND" --attempt <new_attempt> --as "$CAND"`.
   - If a candidate is permanently non-viable early, stop its live host job (if any) and call `vlv cancel "$CAND" [--attempt "$CONTAINER_ATTEMPT"] --reason "non-viable" --as "$CONTAINER"`.
2. **Independent Judge (Repeatable `--after` Over Settled `done` Candidates)**:
   Wait for candidates to settle first.
   - If **`0` candidates reach `done`**: skip `judge` and jump straight to Step 4's Zero-Qualifying Path.
   - If **`>= 1` candidate reaches `done`**: spawn `judge` with repeatable single-value `--after` flags referencing **only** the `done` candidates (never include `failed` or `cancelled` IDs in `--after`, or `judge` will stay in `waiting_deps` / `needs_action`), and route `judge` to a heterogeneous model via the host harness:
   ```json
   {
     "goal": "Evaluate completed candidates cand_1 and cand_2 against acceptance rubric and rank them",
     "scope": "Read-only inspection of candidate outputs; run verification checks",
     "acceptance": "Score correctness (50), edge cases (25), simplicity (15), verification proof (10); pass >= 75",
     "budget": { "max_depth": 0, "max_children": 0, "max_retries": 1 },
     "inputs": ["cand_1/output", "cand_2/output"]
   }
   ```
   ```sh
   vlv --state "$STATE" spawn "$CONTAINER" --attempt "$CONTAINER_ATTEMPT" \
     --after "$CAND_1" --after "$CAND_2" \
     --contract judge.json --key "judge" --as "$CONTAINER"
   ```
3. **Evaluation, `cancel` Cleanup & Winning Path (`can_report_done: true`)**:
   - The `judge` applies this 4-step verification discipline before scoring:
     1. Run or inspect concrete acceptance tests/checks for every `done` candidate (never trust unverified self-reports).
     2. Score strictly against `contract.acceptance` weights (`report.score` = winning score), guarding against verbosity or formatting bias.
     3. Document exact strengths, defects, and disqualifying failures per candidate in `report.outputs`.
     4. Recommend either `<winner_id>` or `no_qualifying_candidate`.
   - When a winner satisfies `acceptance`:
     1. **Stop any still-live host execution units** belonging to dispensable candidates via the host harness.
     2. **Cancel ALL remaining non-terminal dispensable candidates** — explicitly including **`pending`, `active`, AND permanently `failed` candidates** (because any remaining `failed` descendant prevents `can_report_done: true` and causes `report done` to fail):
        ```sh
        vlv --state "$STATE" cancel "$DISPENSABLE_CAND" \
          --attempt "$CONTAINER_ATTEMPT" --reason "winner selected" --as "$CONTAINER"
        ```
     3. **Leave `done` non-winning candidates intact** — never call `vlv cancel` on a `done` node (`cancel` on `done` fails with `INVALID_STATUS`, exit `3`).
     4. Inspect `affected_dependents` returned in `vlv cancel`'s JSON `data` in case any external dependency pointed at a cancelled candidate.
     5. Follow [`../SKILL.md`](../SKILL.md) §4's lifecycle rule:
        - **Dedicated container (or `root` concluding the entire run)**: verify `can_report_done: true` in `vlv --state "$STATE" next "$CONTAINER"`, then submit `report done` recording the selected winner ID, score, and winning outputs:
          ```sh
          # Dedicated container (or root concluding the entire run):
          vlv --state "$STATE" report "$CONTAINER" --file winner_report.json \
            --attempt "$CONTAINER_ATTEMPT" --contract-version "$CONTRACT_VER" --as "$CONTAINER"
          ```
        - **Inline coordinator (`root` or longer-lived parent with other stages/verifiers remaining)**: converge only this pattern's candidate/judge children, keep the parent `active` (do not wait on whole-parent `can_report_done` or call `report done`), and hand the selected winner to the enclosing workflow.
     - If the container contract explicitly permits synthesis, a post-judge `--after "$JUDGE"` synthesizer (or parent convergence before `report done`) may port a clean secondary improvement into the winning baseline.
4. **Zero-Qualifying Path**:
   If **`0` candidates reach `done`** (judge skipped) OR **`0` candidates pass `acceptance`** (after judge ran), do **NOT** select a weak fallback. Follow [`../SKILL.md`](../SKILL.md) §4's lifecycle rule:
   - **Case A — Dedicated Container (closing this node)**:
     1. Settle or stop-and-cancel any remaining `pending | active` descendants first (`vlv report --status failed` rejects with `ACTIVE_DESCENDANTS`, exit `3`, if any descendant is still `pending` or `active`; `failed` descendants may remain as failure evidence or be cancelled).
     2. Submit `vlv report "$CONTAINER" --file negative_report.json --attempt "$CONTAINER_ATTEMPT" --as "$CONTAINER"` with `status: "failed"`, keeping downstream `--after "$CONTAINER"` nodes locked automatically:
        - **When `judge` ran (`>= 1` `done` candidate, `0` passed acceptance)**: cite `judge` diagnostics (e.g., `"outputs": ["judge/rubric_scores.json"]`):
          ```json
          {
            "status": "failed",
            "summary": "0 of 3 candidates met acceptance threshold (>=75); see judge rubric scores.",
            "outputs": ["judge/rubric_scores.json"],
            "escalations": ["Constraints may be over-specified or missing prerequisite API"],
            "followups": []
          }
          ```
        - **When `judge` was skipped (`0` `done` candidates)**: do **NOT** cite nonexistent `judge/rubric_scores.json`; cite the candidate failure reports:
          ```json
          {
            "status": "failed",
            "summary": "0 of 3 candidates completed (judge skipped); see per-candidate failure reports.",
            "outputs": ["cand_1/failure_report.json", "cand_2/failure_report.json", "cand_3/failure_report.json"],
            "escalations": ["All candidates failed before evaluation; inspect candidate failure logs"],
            "followups": []
          }
          ```
     3. **Who calls `vlv ask`**: A `failed` node CANNOT call `vlv ask` (`INVALID_STATUS`, exit `3`). Instead, `$CONTAINER`'s **`active` parent** reads `vlv show "$CONTAINER"` and calls `vlv ask` on itself to present the negative findings to the human.
   - **Case B — Inline Coordinator (`root` or longer-lived parent keeping control)**:
     - Do NOT call `report failed` on the enclosing parent; keep it `active`, call `vlv ask "$SELF" [--attempt "$ATTEMPT"] --question "..." --as "$SELF"` while still `active`, and let the enclosing workflow `retry`, `amend`, spawn a new wave, or conclude `failed` after `root` records `vlv answer`.

## 4. Human Ask Points

- **Tie-breaker**: If top candidates tie on acceptance criteria with competing trade-offs (e.g., latency vs. maintainability), the `active` orchestrator calls `vlv ask` and `root` persists `vlv answer` before cancelling non-winners and converging.
- **All-failed escalation**:
  - Dedicated container reports `failed` first, and its **`active` parent** reads `vlv show` and calls `vlv ask`.
  - Inline coordinator (`root` or longer-lived parent) keeps itself `active` and calls `vlv ask` directly.
  - Present `judge` rubric diagnostics when `judge` ran, or candidate failure diagnostics when `judge` was skipped.

## 5. Check & Verification Nodes

- The heterogeneous `judge` worker (`--after` settled `done` candidates) is the built-in verification node.
- Pair `best-of-n` with a downstream [`review-loop.md`](review-loop.md) when the winning candidate requires formal defect-free sealing before adoption: pass `--after "$CONTAINER"` when running inside a dedicated container node, or—when `root` hosts the candidates inline—spawn the downstream reviewer/checker directly under `root` once the winning candidate is selected (never `--after "$ROOT"`).

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: Follow [`../SKILL.md`](../SKILL.md) §4 (`budget.max_children` limits non-`cancelled` direct children, plus `budget.max_depth` and `budget.max_retries`).
- **Model-enforced**:
  - Disqualify candidates lacking concrete verification evidence required by `acceptance`.
  - Refuse forced selection when `0` candidates pass acceptance; follow the Zero-Qualifying Path above.

## 7. Domain Hooks & Composability

- **Domain rubrics**: Pass quantitative benchmark scripts, test suites, or grading rubrics in `judge` `contract.inputs`.
- **Composability**: Embeds cleanly as a stage in [`pipeline.md`](pipeline.md) or feeds its selected winner into [`review-loop.md`](review-loop.md) (on `depth=1` hosts, `root` spawns the `N` candidates and `judge` directly).
