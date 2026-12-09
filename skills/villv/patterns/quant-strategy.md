# Pattern: `quant-strategy`

End-to-end quantitative strategy research pipeline combining knowledge-board data hygiene, resource-throttled `explore` (`pick:m`), heterogeneous out-of-sample auditing, and structured negative-result reporting.

## 1. Purpose & When to Use

Use `quant-strategy` when discovering, backtesting, and validating candidate trading strategies from raw market data and backtest pipelines, where multiple-testing bias, data leakage, survivorship bias, and scarce data/compute slots must be controlled.

**When NOT to use:**
- Executing a deterministic bugfix or refactor to an existing backtest engine — use [`fan-out.md`](fan-out.md) or [`mr-delivery.md`](mr-delivery.md).
- Tuning `N` variations of one fixed signal with zero open-ended hypothesis search — use [`best-of-n.md`](best-of-n.md).

## 2. Roles & Routing (`run.roles`)

Configure `run.roles` via `vlv init --roles roles.json` without hardcoding specific vendor model IDs inside template briefs:

| Role Key | Node Kind | Responsibility | Selection & Routing Principle |
| :--- | :--- | :--- | :--- |
| `orchestrator` | `thread` (root) | Manage DAG, enforce lease hygiene, `vlv pick`/`cancel`, handle zero-pick reports | Persistent coordinator tracking experiment budget, resource leases, and audit readiness |
| `data_engineer` | `worker` | Fetch, align, clean market data; publish `vlv note` caveats | Strong data-engineering & pipeline validation capability |
| `researcher` | `worker` | Read data notes and formulate `k` testable economic hypotheses | Strong quantitative domain reasoning & hypothesis design |
| `strategist` | `worker` (per hypothesis) | Implement strategy, run in-sample backtest, log `score` & iterate | Fast code + quantitative experimentation capability |
| `auditor` | `worker` (fresh) | Audit `vlv` event/trial history, leakage, costs, and OOS walk-forward | Strong analytical model **heterogeneous** from selected `strategist`s (`differ_from`) |
| `reporter` | `worker` | Compile validated strategies, audit verdict, caveats, and notes | Clear technical & risk synthesis capability |

```json
{
  "orchestrator": "<coordinator_model_hint>",
  "data_engineer": "<data_pipeline_model_hint>",
  "researcher": "<quant_research_model_hint>",
  "strategist": "<fast_experimentation_model_hint>",
  "auditor": "<heterogeneous_analytical_auditor_hint>",
  "reporter": "<technical_synthesis_model_hint>"
}
```

## 3. Topology, Stages, Dependencies & Gathering

```text
orchestrator (root thread)
  ├── data_prep (worker) ──▶ vlv note add --scope data (issues, survivorship, pipeline quirks)
  ├── hypothesis_gen (worker, --after data_prep) ──▶ k hypotheses + acceptance bars
  ├── [optional] ask (human filters hypotheses & confirms cost/slippage/risk assumptions)
  ├── explore_container (pattern: explore, --gather pick:m, --after hypothesis_gen)
  │     ├── hyp_1 (parent/container, budget.max_rounds.iterate: 3)
  │     │     └── hyp_1_r1..r3 (worker, role: strategist, --round iterate; brackets fetch/run with vlv lease)
  │     ├── hyp_2 (parent/container, budget.max_rounds.iterate: 3)
  │     └── hyp_k (parent/container, budget.max_rounds.iterate: 3)
  │   ──[if 0 picked: container reports failed + negative-result report; orchestrator outputs summary; audit/report stay locked]
  ├── independent_audit (fresh worker, --after explore_container, role: auditor, differ_from: [winning_strategist_iteration_ids...])
  └── final_report (worker, --after independent_audit)
```

### Stage-by-Stage Execution
1. **Stage 1 — `data_prep` (`worker`)**:
   - Fetch, align, and clean market data, bracketing rate-limited vendor calls with `vlv lease data_api` / `vlv release data_api`.
   - Record every data-quality issue, survivorship gap, missing bar, corporate-action anomaly, or pipeline quirk immediately on the knowledge board:
     ```sh
     vlv --state "$STATE" --as "$SELF" note add --scope data \
       --text "Universe lacks delisted tickers prior to 2021-Q2; survivorship bias on small-cap backtests"
     ```
   - When a data artifact is later corrected or refined, post a replacement note with `--supersedes <old_note_id>`.
2. **Stage 2 — `hypothesis_gen` (`worker`, `--after data_prep`)**:
   - Read active notes via `vlv --state "$STATE" note list --scope data` and emit `k` testable hypotheses, each declaring economic rationale, universe/horizon, signal specification, and quantitative acceptance thresholds (net Sharpe, max drawdown, turnover, minimum trade count).
3. **Stage 3 — Optional Human Checkpoint (`--after hypothesis_gen`)**:
   - Call `vlv ask` so the human can filter hypotheses and confirm transaction-cost, slippage, borrow/funding, and leverage assumptions before launching parallel backtests; record approval via `vlv answer <ask_id>`.
4. **Stage 4 — `explore_container` (`pattern: explore`, `--gather pick:m`, `--after` prior stage)**:
   - Spawn `explore_container` (`--kind thread --gather pick:m`) and register one hypothesis parent/container (`hyp_1`, carrying `"budget": { "max_rounds.iterate": 3 }`) per approved hypothesis, referencing `data_prep` outputs and active notes in `contract.inputs`. Because `vlv` counts `max_rounds.<loop>` across direct children spawned with `--round <loop>` under their round parent, spawn each backtest/refinement iteration as a `strategist` worker under `$HYP_1` with `--round iterate`:
     ```json
     {
       "goal": "Implement and in-sample backtest hypothesis H1",
       "scope": { "description": "Only modify strategies/hyp_1; read-only on shared data", "paths": ["strategies/hyp_1"] },
       "acceptance": "In-sample net Sharpe >= 1.5, maxDD <= 15%, trades >= 120 after configured costs",
       "budget": { "max_rounds.iterate": 3, "max_depth": 2 },
       "role": "orchestrator",
       "inputs": ["data/clean_bars.parquet", "notes/scope:data"]
     }
     ```
     ```sh
     # Inside $EXPLORE_ID: register hypothesis parent thread
     vlv --state "$STATE" --as "$EXPLORE_ID" spawn "$EXPLORE_ID" \
       --kind thread --role orchestrator --contract hyp_1.json --key "hyp-1"
     # Inside $HYP_1: register each backtest iteration under max_rounds.iterate
     vlv --state "$STATE" --as "$HYP_1" spawn "$HYP_1" \
       --kind worker --role strategist --round iterate --contract hyp_1_r1.json --key "hyp-1-r1"
     ```
   - Each `strategist` iteration implements its signal, runs in-sample backtests, logs `report.score`, trial count (`vlv event "$SELF" trial --data '{"trials": 4}'`), and diagnostics, and posts newly discovered pipeline pitfalls via `vlv note add`.
   - **Resource Slot Discipline (`vlv lease` / `vlv release`)**: Acquire `data_api`, `backtest_slot`, or `gpu` **strictly** around the rate-limited fetch or heavy backtest command, and release immediately afterward — **never** hold slots across coding or analysis (and never mask `vlv release` failures with `|| true`):
     ```sh
     if vlv --state "$STATE" --as "$SELF" lease backtest_slot; then
       if python3 run_backtest.py --config hyp_1.json; then rc=0; else rc=$?; fi
       if vlv --state "$STATE" --as "$SELF" release backtest_slot; then rel_rc=0; else rel_rc=$?; fi
       if [ "$rc" -ne 0 ]; then
         [ "$rel_rc" -ne 0 ] && printf 'error: release backtest_slot failed (rc=%d)\n' "$rel_rc" >&2
         (exit "$rc")
       else
         (exit "$rel_rc")
       fi
     else
       lease_rc=$?
       (exit "$lease_rc")
     fi
     ```
     - Slots auto-release when the holder reaches a terminal state (`done`/`cancelled`) or exits `failed`/`blocked`.
     - If a lease times out, `vlv` marks it `"待核实"` (pending verification) rather than silently freeing it; `orchestrator` MUST inspect via harness/host process checks that the timed-out fetch or backtest has actually exited before reclaiming/releasing, preventing silent GPU or API-limit collisions.
   - `orchestrator` monitors via `vlv wait`, picks up to `m` qualifying hypothesis containers (`vlv pick <explore_container> <hyp_container>`), and prunes redundant unpicked branches following [`explore.md`](explore.md)'s subtree-stop rule: cancel directly via `vlv cancel <branch>` only when the subtree is purely `pending` with zero running nodes; otherwise FIRST stop every active harness job across the entire subtree (confirming both `hyp_*` containers and any running `strategist` iteration descendants have exited) before calling `vlv cancel <branch>` so held resource leases (e.g., `backtest_slot`) are never freed prematurely.
   - **Zero-Selection Path**: If `0` candidates pass acceptance, `explore_container` reports `status: "failed"` with a structured negative-result report (hypotheses tested, failure causes, dead ends). Downstream `independent_audit` and `final_report` stay **locked**, and `orchestrator` outputs the negative-result summary directly (or escalates via `vlv ask`).
5. **Stage 5 — `independent_audit` (`worker`, `--after explore_container`)**:
   - Spawn a **fresh** heterogeneous `auditor` (`role: auditor`) reading `vlv export` / event logs and `vlv note list` to execute the §5 adversarial audit. While `vlv pick` selects the winning `hyp_*` `orchestrator` containers, `differ_from` MUST list the **specific `strategist` iteration child node IDs** that produced the winning strategy versions (e.g., `["hyp_2_r2", "hyp_4_r1"]`), not the `orchestrator` containers:
     ```json
     {
       "goal": "Adversarial audit of picked strategies for leakage, multiple-testing bias, and OOS validity",
       "scope": "Read-only on picked code and full vlv log; execute held-out OOS runner",
       "acceptance": "OOS net Sharpe >= 0.8, zero look-ahead leaks, trial-adjusted significance verified",
       "budget": { "max_depth": 1 },
       "role": "auditor",
       "differ_from": ["hyp_2_r2", "hyp_4_r1"],
       "inputs": ["vlv_export.json", "data/heldout_oos.parquet"]
     }
     ```
6. **Stage 6 — `final_report` (`worker`, `--after independent_audit`)**:
   - Compiles validated strategies, audit pass/fail verdict, capacity/cost sensitivity, risk caveats, and active knowledge-board notes into `report.outputs`.

## 4. Human Ask Points (`vlv ask` / `vlv answer`)

- **Post-hypothesis checkpoint (recommended)**: Filter hypotheses and confirm execution-cost, slippage, and risk assumptions before consuming backtest capacity.
- **Zero-selection or audit-rejection escalation**: Call `vlv ask` when `explore_container` finishes `failed` (0 picks) or `independent_audit` rejects all picked strategies so the human decides whether to adjust constraints, expand data, or terminate.

## 5. Check & Verification Nodes

`independent_audit` (`worker`, `--after explore_container`, `role: auditor`, `differ_from: [<winning_strategist_iteration_ids...>]` — the specific `strategist` child nodes that produced the picked strategy versions, not the `hyp_*` `orchestrator` containers) runs automatically whenever `>= 1` strategy is picked:
- **Multiple-testing / p-hacking audit**: Count total trials, parameter sweeps, and failed sibling branches from `vlv` events to assess overfitting risk (deflated metrics, parameter-plateau stability).
- **Leakage & survivorship audit**: Verify feature timestamps precede execution timestamps (zero look-ahead) and cross-check against `vlv note list --scope data`.
- **Execution realism**: Stress-test slippage, commissions, market impact, and liquidity/turnover capacity.
- **Out-of-sample (OOS) / walk-forward validation**: Run held-out OOS or rolling walk-forward evaluation; block promotion on OOS collapse or risk-limit breach.

## 6. Circuit Breakers

- **Tool-enforced (`vlv`)**: `budget.max_rounds.iterate` (caps in-sample tweaking per hypothesis), `budget.max_children` (caps explored hypotheses), resource lease limits (`data_api`, `backtest_slot` / `gpu`).
- **Model-enforced**:
  - **Zero-selection halt**: Emit `status: "failed"` + negative-result report; never relax thresholds post-hoc to force a pick.
  - **Leakage / OOS failure**: Any confirmed look-ahead leak or OOS/walk-forward collapse marks the candidate rejected in `independent_audit`.
  - **Undocumented sweep inflation**: Reject strategies exceeding budgeted `iterate` sweeps via hidden inner grid searches.

## 7. Domain Hooks & Composability

- **Domain hooks**: Market data fetchers, vectorized/event-driven backtest runners, and resource slots (`data_api`, `backtest_slot`, `gpu`) wired via `contract.inputs`.
- **Composability**: Nests [`pipeline.md`](pipeline.md) (staged DAG) and [`explore.md`](explore.md) (`pick:m` exploration + knowledge board + negative-result rule), and optionally nests [`review-loop.md`](review-loop.md) inside `strategist` or `independent_audit` for signal code verification.
