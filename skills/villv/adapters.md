# Vill-V Harness Adapters & Topology Rules

`villv` keeps [SKILL.md](SKILL.md) and `patterns/*.md` runtime-agnostic. Use [Quick Start](SKILL.md#1-quick-start--entry-routing)'s launcher (`--state <dir>`, `--as <actor>` except `init`) and `[villv recovery]`; see [Dispatch Brief Forwarding](SKILL.md#dispatch-brief-forwarding).

## 1. Topology Contract

- **Default `depth=1` Flat Planner (`init --max-depth 1`)**: `root` is sole `spawn` caller. For decomposition, `root` spawns a depth-1 planner (`spawn <root> --goal "..." --as <root>`), which runs `report <planner> --file <plan.json>` (`"status":"done"`) or `--status done --summary "..."` (`--attempt`/`--contract-version`) and exits `done`. `root` reads `show <planner>` and spawns depth-1 children (`--after <planner>` if needed).
- **Opt-in `depth>=2` Nesting Preconditions** (BOTH required; else `depth=1`):
  1. **Capacity yield**: Waiting containers end turn cleanly while `active` so descendants run without slot deadlock.
  2. **Deep-ask surfacing & parent re-scan**: Deep `ask`s never raise `needs_attention` on ancestors (`root` checks `tree --run <run_id>`/`tree` `open_asks`), **AND** branch completion or `root` `answer` triggers parents to re-run `next` (`just_unblocked`/`needs_attention` -> `resume`).

## 2. State/Host Boundary & Continuation Modes

`vlv` stores **zero host handles** (blind to processes, streams, external edits):

- **Host owns**: launch, live IDs, concurrency caps, kill/stop, workspace isolation, parent callbacks.
- **`vlv` owns**: SQLite WAL (`user_version=2`), DAG edges, `--attempt`/`--contract-version` CAS fences, `vlv next`.
- **Equivalence & wakeup**: Subagents, top-level threads, and CLI sessions mix freely. **Native callback**: await wakeup. **No native callback**: agree in brief on proactive notify + optional low-frequency fallback.
- **Continuation modes**:
  - *In-place*: `active` unit continues in same session/thread, keeps `attempt` (never calls `resume` or copies `attempt` from `show`), runs `show <node>` (`note list --node <node>` if `omitted_notes>0`) for new notes & amended `contract`/`contract_version`.
  - *Fresh dispatch*: New unit claims via CAS `resume <node> --attempt <current_attempt>` ([Parent Re-Dispatch Rule](SKILL.md#parent-re-dispatch-rule)).
- **Parent reconciliation**: Before dispatching from `next <parent>`, wait if live in host and check `own_open_asks(parent)==0` (DB-enforced on `spawn`/`resume`).

## 3. Harness Capability Matrix & Mappings

| Harness | Spawn Unit | `max-depth` | Native Callback | Stop / Kill | Human | Notes |
|:---|:---|:---:|:---|:---|:---|:---|
| **T3 Code** | `delegate_task` (`mode:"async"`; `isolation:"worktree"\|"shared"`) | `1` (`>=2` nested) | Auto wakeup on done/error/turn end (`waiting_for_children`) | `task_cancel` (`t3_thread_interrupt` for `t3_thread_launch`) | `root` | See T3 notes below. |
| **Claude Code** | `Agent` (`run_in_background:true`/fg) | `1` | Background notice / fg return | Host stop/interrupt | `root` | No subagent chat; `Agent` under `depth=1`. `SendMessage` (`to`) live reuse only. |
| **Codex CLI** | `spawn_agent` + `wait_agent` | `1` | `wait_agent` return | Host close/interrupt | `root` | Keep `max-depth 1` to avoid slot deadlock. |
| **Antigravity** | `invoke_subagent` | `1` (`>=2` if verified) | Auto message to parent | `manage_subagents` (`kill`/`kill_all`) | `root` | Async notify; never poll; end turn on `open_asks`. |

*T3 Code operational notes*:
1. Call `orchestrator_capabilities` once per thread before first `delegate_task`; use async notices, never poll `task_status`.
2. **Isolated containers (default)**: `delegate_task(mode:"async", isolation:"worktree")` supports `target.projectId` (`t3_project_list`) & `target.environmentId` with native wakeup (no `t3_thread_send` callback or `schedule_task` monitor).
3. **Base `HEAD` & branch**: `isolation:"worktree"` branches from target `HEAD` on auto-named branch; ensure clean base commit first, then rename (`git checkout -b <branch>`).
4. **Nested (`depth>=2`)**: Brief MUST authorize `orchestrator_capabilities` once and nested `delegate_task(mode:"async", isolation:"shared")` in same worktree; T3 tracks `waiting_for_children`.
5. **In-place continuation**: Continue finished `childThreadId` in same worktree/branch via `t3_thread_send(mode:"auto")` (post-adjudication/rebase), yielding `taskId` with native wakeup (keeps `attempt`, refreshes via `show` per §2).
6. **Top-level fallback (`t3_thread_launch`)**: ONLY when user requests/authorizes independent top-level threads — incl. `workspaceStrategy` (`baseRef!=HEAD` e.g. `origin/main`, `startFromOrigin:true`, or `workspaceStrategy.repositories`). Proactive `t3_thread_send` callbacks and optional low-frequency `schedule_task` monitors apply ONLY here.
7. **Remote handoff**: Move/continue current thread onto linked remote environment via `t3_thread_handoff` (distinct from `delegate_task` `target.environmentId` & `t3_thread_launch`).

*Cross-harness rules*: `--as <actor>` on writes (except `init`); answer asks in `root` (`answer <ask_id> ... --as <root_id>`). **Read-only Reviewer / Judge sandbox**: Reviewers/Judges run `vlv resume` and `vlv report`, so sandboxes MUST allow writes to `--state <dir>` even when workspace is read-only.

## 4. Concrete Flows

### Flow A: Flat Plan-then-Execute

1. `root` (`n1`): `init --goal "<goal>" --max-depth 1`, `spawn n1 --goal "..." --as n1` (`n2`), dispatch `resume n2 --attempt 0 --as n2`.
2. `n2` writes `report.json`, runs `report n2 --file report.json --attempt 1 --contract-version 1 --as n2` (`"status":"done"`).
3. `root` reads `show n2`, spawns `n3`, `n4`, ... (`--after n2` if needed), checks `next n1`, dispatches.

### Flow B: Nested Container & Deep-Ask Unblock

1. `root` (`n1`) spawns `n2` (`max_depth>=2`) -> `resume n2 --attempt 0`; `n2` spawns `n3` -> `resume n3 --attempt 0`, ends turn (`active`).
2. `n3` calls `ask n3 --attempt 1 --question "..." --as n3`, stays `active`, ends turn (fires `init --notify`). `next n2`: `n3` shows `own_open_asks:1`, `just_unblocked:false`, `needs_attention:false`; `n2.needs_attention` is `false`.
3. `root` checks `tree --run <run_id>`, surfaces `ask_1` (`open_asks`), ends turn if idle. Human answers; `root` runs `answer ask_1 --text "..." --as n1`. When `own_blockers_empty(n3)` holds, `just_unblocked(n3)=true` raises `needs_attention:true` on `n2`.
4. `root` (`next n1`: `n2` `needs_attention:true`, not live) -> `resume n2 --attempt <n2.attempt>`. `n2` (`next n2`: `n3` `just_unblocked:true`, `own_open_asks(n2)==0`, not live) -> `resume n3 --attempt <n3.attempt>` (`n3.attempt+=1`, returns `ask_1`, resets `just_unblocked(n3)`).

### Flow C: Normal Turn-End Callback, Parent-Adjudication Handoff & Crash Takeover

On wake without terminal `report`, separate two paths before mutating `vlv`:

**Normal turn-end callback (NOT a crash):**
1. **Open asks first**: Check `next <parent>` (`own_open_asks`) or `show <c>` (`data.asks` `status=="open"`). If open: keep `c` `active`, escalate to `root` (`tree --run <run_id>`), **never** `fail` (cancels asks).
2. **Parent-adjudication handoff**: Check for unadjudicated `breaker:<key>` on `c` (`"attempt"==c.attempt`, no `ruling:<key>` citing `breaker_note_id`; review rules: [patterns/review-loop.md](patterns/review-loop.md#6-parent-adjudication--human-escalation)). Never treat as crash/missing report.
   - **Verify path & eligibility BEFORE writing `ruling:<key>`** (`c` not live, `own_open_asks(parent)==0`):
     - **Branch 2a — In-place continuation**: Any `active` node (`has_children` `true`/`false`) on hosts supporting §2 in-place mode. Write `ruling:<key>` citing `breaker_note_id`, continue session; worker keeps `attempt`, reads `ruling:<key>` (`note list`), refreshes `contract`/`contract_version` (`show`).
     - **Branch 2b — Fresh dispatch (`vlv resume`)**: ONLY if `c` meets Parent Re-Dispatch Rule (`has_children==true`, `resumable==true`, `just_unblocked || needs_attention`). Write `ruling:<key>` citing `breaker_note_id`, dispatch CAS `resume <c> --attempt <c.attempt> --as <c>`.
     - **Branch 2c — Childless replacement (fresh-only hosts, if authorized)**: `resume` is ineligible on childless `active` nodes and `note add` rejects `subtree` on `cancelled` nodes, so run in exact order: (1) confirm old unit exited & `own_open_asks(parent)==0`; (2) **write `ruling:<key>` FIRST** while `c` is `active`; (3) `cancel <c>` (Flow D), saving `affected_dependents`; (4) spawn replacement(s) with the adjudicated scope (passing the old node ID and/or prior note IDs in inputs if the replacement needs to read prior subtree notes, since sibling nodes do not inherit them); (5) rewire needed `affected_dependents` in **one atomic `amend --drop-after <OLD> --add-after <NEW>`** (or `--drop-after`/`cancel`), avoiding `NOT_FOUND`/early unblock. *(In `review-loop`, childless nodes without handback do not yield on breakers.)*
     - **Transient gate unmet**: If `own_open_asks(parent)>0` or Branch 2b eligibility is unmet, write no `ruling:<key>` yet; revisit next reconciliation.
   - **Canonical `ruling:<key>` mount rule**: `actor==root` mounts `--scope subtree` on `c` (`--topic "ruling:<key>"`, citing `"breaker_note_id"`). Non-`root` parent mounts `--scope subtree` on `parent` (`actor==target`; `c` inherits via ancestor lookup) with `"target_node_id":"<c>"` & `"breaker_note_id"`.
   - **Deferred claim reuse (`NOT_READY`)**: If Branch 2b's `resume` returns `NOT_READY` (e.g., parent opened an ask), re-dispatch `resume <c> --attempt <c.attempt>` once re-dispatchable, reusing `ruling:<key>`. After `c` continues/claims/is replaced, later wakes skip that ruled `breaker_note_id` to steps 3–4.
3. **Waiting container**: Await child callbacks; re-dispatch per [Parent Re-Dispatch Rule](SKILL.md#parent-re-dispatch-rule).
4. **Active leaf (`has_children==false`, 0 open asks, no unadjudicated `breaker:<key>` matching `c.attempt`, no report)**: Check `just_unblocked` in `next <parent>` first (re-dispatch if `true`); else escalate failure to `root` (`ask` or `show <c>` in `root`).

**Host-confirmed abnormal exit / timeout (Crash Takeover)** — strictly for crashes, errors, or timeouts:
- **Prerequisite**: Confirm old unit `c` exited (kill via §3 if live; `vlv fail` stops nothing).
- **Leaf (`pending | active`, zero `pending | active` descendants)**:
  1. `fail <c> [--attempt <p_att>] --target-attempt <failed_attempt> --reason "..." --as <parent>` (bind `--target-attempt` to failed run; reconcile live units + `show <c>` if uncertain).
  2. `retry <c> [--attempt <p_att>] --reason "..." --as <parent>` (`retry_count+=1`, `attempt+=1`).
  3. Read new `attempt` from `next <parent>` (`ready_to_start`), dispatch `resume <c> --attempt <new_attempt>`.
- **Crashed `active` container with `pending | active` descendants** (live units, unclaimed `pending`, or ask-waiting `active`): Do **NOT** `fail` (`ACTIVE_DESCENDANTS` unless `--cascade` discards work). Confirm old unit exited, read `c.attempt` in `next <parent>`, dispatch CAS `resume <c> --attempt <c.attempt> --as <c>` (`attempt+=1`, fences zombies with `CONFLICT`), inspect `next <c>`.

### Flow D: Safe Early Pruning

1. **Stop host units first**: Kill live units in subtree via §3.
2. **Cancel in `vlv`**: `cancel <target> [--attempt <a_att>] --reason "..." --as <ancestor>` (cascades `cancelled`, closes subtree `open` asks).
3. **Handle `affected_dependents`**: Check `affected_dependents` (`broken_dep` in `next`'s `needs_action`); `amend --drop-after`/`--add-after` to rewire salvaged dependents, or `cancel` them.
