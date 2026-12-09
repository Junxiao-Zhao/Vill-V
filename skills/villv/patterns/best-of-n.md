# Pattern: `best-of-n`

Generate `N` independent candidate solutions in parallel, evaluate all completed candidates with a heterogeneous independent judge against an explicit `acceptance` rubric, and select the best single winner via `vlv pick`.

## 1. Purpose & When to Use

Use `best-of-n` when a single hard problem benefits from diverse independent attempts (alternative designs, algorithms, patches, or formulations) and comparative evaluation outperforms a single-shot attempt.

**When NOT to use:**
- Subtasks partition one deliverable rather than competing — use [`fan-out.md`](fan-out.md).
- Exploring many open-ended hypotheses where high failure rate is expected and you want up to `k` survivors — use [`explore.md`](explore.md).

## 2. Roles & Routing (`run.roles`)

| Role Key | Node Kind | Responsibility | Routing Principle |
| :--- | :--- | :--- | :--- |
| `orchestrator` | `thread` | Define `acceptance` rubric, spawn `N` candidates + judge, run `vlv pick` / `vlv cancel` | Persistent coordinator owning final selection and downstream handoff |
| `<candidate_role>` | `worker` | Independently produce candidate `i` and attach artifacts in `report.outputs` | Optionally diversify roles/framings across candidates via `run.roles` |
| `judge` | `worker` | Compare all candidates strictly against `acceptance`, verify claims, record `score` & winner | Strong analytical model **heterogeneous** from all candidates via `differ_from` |

## 3. Topology, Stages, Dependencies & Gathering

```text
container (--gather pick:1)
  ├── cand_1 (worker, role: cand_a) ──┐
  ├── cand_2 (worker, role: cand_b) ──┼──(after candidates settle)──▶ judge (worker, --after <done_cands>, differ_from: [<done_cands>])
  └── cand_N (worker, role: cand_c) ──┘                                   │
                                                                          ▼
                                                  parent executes: vlv pick <container> <winner>
```

1. **Container & Parallel Candidates**: Spawn the container with `--gather pick:1` and register `N` independent candidate workers (no `--after` between candidates). Encourage diversity through distinct `role` hints or `contract.inputs` framing constraints, while isolating candidate output paths (`scope` path lists) so parallel writes never collide. If a candidate fails transiently, reset it via `vlv retry <cand>`; if a candidate is permanently non-viable, cancel it via `vlv cancel <cand>`.
2. **Independent Judge (`--after` + `differ_from` Over Settled Candidates)**: Wait for candidates to settle first. Because `vlv amend` only updates a contract and cannot modify `--after` dependencies (and `cancelled` does not satisfy `--after`), register `judge` only after candidates settle (`0` `done` candidates → skip `judge` and go straight to Step 4's zero-qualifying `failed` + negative-result report; otherwise spawn `judge` with `--after <done_cand_ids...>` and `differ_from: [<done_cand_ids...>]`):
   ```json
   {
     "goal": "Evaluate completed candidates cand_1..cand_3 against acceptance rubric and rank them",
     "scope": "Read-only inspection of candidate outputs; run verification checks",
     "acceptance": "Score correctness (50), edge cases (25), simplicity (15), verification proof (10); pass >= 75",
     "budget": { "max_depth": 1 },
     "role": "judge",
     "differ_from": ["cand_1", "cand_2", "cand_3"],
     "inputs": ["cand_1/output", "cand_2/output", "cand_3/output"]
   }
   ```
   ```sh
   vlv --state "$STATE" --as "$SELF" spawn "$CONTAINER" \
     --kind worker --role judge --after "$CAND_1" "$CAND_2" "$CAND_3" \
     --contract judge.json --key "judge"
   ```
3. **Evaluation, `vlv pick`, & Cleanup**:
   - The `judge` applies this 4-step verification discipline before scoring:
     1. Run or inspect concrete acceptance tests/checks for every `done` candidate (never trust unverified self-reports).
     2. Score strictly against `contract.acceptance` weights (`report.score` = winning score), guarding against verbosity or formatting bias.
     3. Document exact strengths, defects, and disqualifying failures per candidate in `report.outputs`.
     4. Recommend either `<winner_id>` or `no_qualifying_candidate`.
   - When a winner satisfies `acceptance`, the parent records the selection and prunes any remaining redundant work:
     ```sh
     vlv --state "$STATE" --as "$SELF" pick "$CONTAINER" "$WINNER_ID"
     vlv --state "$STATE" --as "$SELF" cancel "$UNUSED_NODE" --reason "winner selected"
     ```
   - If the container contract explicitly permits synthesis, a post-pick `--after` synthesizer (or parent convergence) may port a clean secondary improvement into the winning baseline.
4. **Zero-Qualifying Path**: If `0` candidates satisfy `acceptance`, do **not** pick a weak fallback. Submit `vlv report "$CONTAINER" --file negative_report.json` with `status: "failed"`, explaining why each candidate failed; downstream `--after` nodes remain locked:
   - **When `judge` ran (`>= 1` `done` candidate, `0` passed acceptance)**: reference `"outputs": ["judge/rubric_scores.json"]`:
     ```json
     {
       "status": "failed",
       "summary": "0 of 3 candidates met acceptance threshold (>=75); see judge rubric scores.",
       "outputs": ["judge/rubric_scores.json"],
       "escalations": ["Constraints may be over-specified or missing prerequisite API"],
       "followups": []
     }
     ```
   - **When `judge` was skipped (`0` `done` candidates)**: do **not** cite nonexistent `judge/rubric_scores.json`; reference the candidate failure reports/events in `outputs`:
     ```json
     {
       "status": "failed",
       "summary": "0 of 3 candidates completed (judge skipped); see per-candidate failure reports.",
       "outputs": ["cand_1/failure_report.json", "cand_2/failure_report.json", "cand_3/failure_report.json"],
       "escalations": ["All candidates failed before evaluation; inspect candidate failure logs"],
       "followups": []
     }
     ```

## 4. Human Ask Points

- **Tie-breaker**: Call `vlv ask` if top candidates tie on acceptance criteria with competing trade-offs (e.g., latency vs. maintainability).
- **All-failed escalation**: Call `vlv ask` when all `N` candidates fail to qualify:
  - If `judge` ran (`>= 1` `done` candidate, `0` passed acceptance), present the judge's diagnostics (`judge/rubric_scores.json`).
  - If `judge` was skipped (`0` `done` candidates), present the candidate failure diagnostics instead so the human can relax constraints, supply direction, or abort.

## 5. Check & Verification Nodes

- The heterogeneous `judge` worker (`differ_from: [<cand_1>, ...]`) is the built-in verification node.
- Pair `best-of-n` with a downstream [`review-loop.md`](review-loop.md) when the winning candidate requires formal defect-free sealing before merge or release.

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: `budget.max_children` (caps `N + 1` nodes under container), `budget.max_depth`.
- **Model-enforced**:
  - Disqualify candidates lacking concrete verification evidence required by `acceptance`.
  - Refuse forced picks when `0` candidates pass acceptance; emit `status: failed` + negative-result report.

## 7. Domain Hooks & Composability

- **Domain rubrics**: Pass quantitative benchmark scripts, test suites, or grading rubrics in `judge` `contract.inputs`.
- **Composability**: Embeds cleanly as a stage in [`pipeline.md`](pipeline.md) or feeds its picked winner into [`review-loop.md`](review-loop.md).
