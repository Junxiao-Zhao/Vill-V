# Vill-V Harness Adapters & Topology Rules

Keeps [SKILL.md](SKILL.md), [references/execution.md](references/execution.md), and sibling pattern skills runtime-agnostic. Use [Launcher & Entry Routing](references/execution.md#1-launcher--entry-routing)'s launcher (`--state <dir>`, `--as <actor>` except `init`) and `[villv recovery]`; see [Dispatch Brief Forwarding](references/execution.md#dispatch-brief-forwarding).

## 1. Topology Contract

- **Nested**: Size `init --max-depth <n>` for the deepest planned node, counting `root` as 0. This ceiling cannot be raised. Allow each lead to split and accept its own work, even in sequential stages. Use [nested dispatch](#3-harness-capability-matrix--mappings) when leads need children and the host supports both conditions below. Otherwise combine roles inline only as the [mandate](references/execution.md#mandate-and-decisions) permits.
  1. **Capacity yield**: waiting containers end turn cleanly while `active` so descendants run without slot deadlock.
  2. **Deep-ask surfacing & parent re-scan**: deep `ask`s never raise `needs_attention` on ancestors (`root` checks `tree --run <run_id>` `data.open_asks[]` by `ask_id`), **and** branch completion or `root` `answer` triggers parents to re-run `next` (`just_unblocked`/`needs_attention` -> `resume`).
- **Flat** (`--max-depth 1`): Use [Flow A](#flow-a-flat-plan-then-execute) for single-level leaves, explicit flat requests or unavailable nesting. If a child cannot return and continue via [Flow C](#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover), keep decisions inline only within the mandate.
- **Concurrency**: Respect user and host limits. Share a global WIP budget across branches using `vlv next` and `vlv resource status`. Scale a repeated method only after a pilot meets its agreed acceptance criteria on the final output, including any required review; pilot scope never automatically extends. Drain work before expanding when startup queues or downstream bottlenecks build up.
- **Node granularity**: Dedicated node when needing independent acceptance, `--after` dependencies, independent recovery/retry, or distinct claim ownership; group ordinary work inline.

## 2. State/Host Boundary & Continuation Modes

`vlv` stores **zero host handles** (blind to processes, streams, external edits):

- **`vlv` owns**: durable task state, DAG edges, `--attempt`/`--contract-version` CAS fences, `vlv next`.
- **Host owns**: launch, live IDs, exit confirmation, concurrency caps, kill/stop, read/sandbox isolation, callbacks, live messaging (where supported).
- **Domain owns**: material prep, anonymized input trimming, adoption criteria, business ledgers.
- **Host info & cost**: Reuse existing host info on callbacks; completion counts and `attempt` ≠ actual usage/cost accounting.
- **Direct vs. script-held claim** (one owner per `--as <id>`, `--attempt`, `--contract-version`):
  - **Direct**: worker claims via `resume` ([Dispatch Brief Forwarding](references/execution.md#dispatch-brief-forwarding)) and runs `report` under write fences and user authorization.
  - **Script-held**: script alone runs `resume`, verifies outputs, and runs `report`. Invoked workers/evaluators receive only permitted inputs and return artifacts—never pass `data.brief`, `--state`, claim commands, or unauthorized review history.
  - **Anonymization vs. isolation**: scripts enforce material scope/anonymization; host runtime enforces read/sandbox isolation (`vlv` note `scope` is query visibility only).
- **Return path**: Use the host's callback or wait mechanism. If neither exists, the parent must arrange follow-up checks of host and `vlv` state before dispatch or keep it inline within the mandate.
- **5 continuation & recovery cases** (never copy `attempt` from `show`/`next` for writes):
  1. **Normal child callback (intact context)**: Start with `vlv next <self>`; verify `parent_id`, `parent_status == "active"`, host unit, and `attempt == parent_attempt` (non-`root` stops on mismatch). Refresh `show <self>` if `parent_contract_version` changed, `note list` if `parent_latest_external_note_id` changed, and `show <child>` + required artifacts on completion ([read stop rule](references/execution.md#3-parent--root-scheduling-loop)).
  2. **Compaction / cold recovery**: Retain `[villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>`. Recover read-only via `vlv show <id>` (`tree` if ID lost; `--full` only for history/batch reports), reset `latest_external_note_id`, fetch required topics via `note list`, and keep original `attempt` only if credentials match `show` (and after Case 3 checks if resuming from adjudication); else stop writing.
  3. **In-place continuation after adjudication**: `active` unit continues in same session/thread, **keeps `attempt`**, **never calls `resume`**. Verify `ruling:<key>` (`breaker_note_id` AND target node) even if `latest_external_note_id` is unchanged, and refresh `show <self>` if `contract_version` bumped.
  4. **Adjudicated handoff vs. crash takeover**: See [Flow C](#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) (Branch 2b same-node handoff vs. leaf `fail -> retry -> resume` vs. crashed-container replacement `resume`); new unit claims once via CAS `resume` and writes only with returned `attempt`/`contract_version`.
  5. **Human answer**: `root` records `vlv answer` and continues without `resume`. Non-`root` waits for `just_unblocked: true` -> parent dispatches with verified `c.attempt`; new worker runs CAS `resume` once, matching `data.asks[]` by `ask_id` and asking `ask.attempt` (`answer` does not change `latest_external_note_id`).
- **Warm host thread on a fresh node**: For follow-up rework/refresh after a terminal `done` node, `spawn` a fresh node (`--after <done_node>`) and dispatch its `data.brief` to the warm thread (must claim via `resume` and report strictly under the new node ID).
- **Ledger reads**: Query the current ledger's mount when only one is needed; reuse both bodies from one `note list` response if already present after matching `node_id`, `scope`, `topic`, and `note_id` (raise `--limit` to `total_matching` on truncation; pass `--include-superseded` for required historical IDs).
- **Parent to child**: Direct messages to your own children are for dispatch, continuation, changes in authority or necessary interruptions only. Record routine policy, routing, quota and progress in `vlv note` (`--supersedes` for one active version). Use `amend --contract` for contract changes. Pull updates on callbacks (`parent_latest_external_note_id`) or before dispatch. Never wake workers for broadcasts or acknowledgments.
- If an authority change or interruption needs a message, record it first and send only the target, note or contract reference and action. Delivery proves neither read nor halt. For an immediate halt, stop leaves before enclosing containers via the host and confirm exit.
- **Parent reconciliation & start evidence**: Wait if live in host and verify `parent_open_asks == 0` before dispatching from `next`. A dispatch receipt confirms submission only; timeout alone proves neither quota exhaustion nor exit. Confirm exit before replacing a unit ([Flow C](#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover)).
- **Shared resource pools**: Configure via `vlv resource set` (`root`) and follow [execution.md §3](references/execution.md#3-parent--root-scheduling-loop) (`select --acquire` before launch, `release --all` on launch failure, `cooldown`/`recover` for quota exhaustion, auto-release on terminal states). Honor role capability floors (pause rather than degrading protected roles on `RESOURCE_EXHAUSTED`) while keeping unaffected work moving.
- Match delayed notices to the current assignment, attempt and revision before acting. A late notice must not reopen an answered gate or repeat completed work.

## 3. Harness Capability Matrix & Mappings

| Harness | Spawn Unit | `max-depth` | Native Callback | Stop / Kill | Human | Notes |
|:---|:---|:---:|:---|:---|:---|:---|
| **T3 Code** | `delegate_task` (`mode:"async"`; `isolation:"worktree"\|"shared"`) | `>=2` (nested default; `1` flat fallback) | Auto wakeup (`waiting_for_children`) | `task_cancel` (`t3_thread_interrupt` for `t3_thread_launch`) | `root` | See T3 notes below. |
| **Claude Code** | `Agent` (`run_in_background:true`/fg) | `1` | Background notice / fg return | Host stop/interrupt | `root` | `Agent` under `depth=1`; `SendMessage` (`to`) live reuse only. |
| **Codex CLI (native)** | `spawn_agent` + `wait_agent` | `1` | `wait_agent` return | Host close/interrupt | `root` | Use depth 1 when waiting holds a slot. |
| **Antigravity** | `invoke_subagent` | `1` (`>=2` if verified) | Auto message to parent | `manage_subagents` (`kill`/`kill_all`) | `root` | Async notify; never poll; end turn on `open_asks`. |

*T3 Code notes*:
1. With Codex inside T3 Code, check whether `delegate_task` can run stage leads before ruling out nesting; neither native `spawn_agent` slots nor `maxBatchThreads` determine `delegate_task` concurrency. Call `orchestrator_capabilities` once per thread before first `delegate_task`; rely on callbacks (never poll `task_status`).
2. **Same-project**: `delegate_task(mode:"async", isolation:"worktree"|"shared")` stops via `task_cancel(taskId)` (never `t3_thread_interrupt` on `childThreadId`) and supports `target.environmentId` for linked remotes. Native subagents use native wait/stop tools.
3. **Base `HEAD` & branch**: `isolation:"worktree"` branches from target `HEAD` on an auto-named branch; commit clean base first, then `git checkout -b <branch>`.
4. **Nested (`depth>=2`)**: Forward `data.brief` verbatim; put authorization for `orchestrator_capabilities` (once) and nested `delegate_task(mode:"async", isolation:"shared")` in the same worktree in the **outer delegation message** (never modify `data.brief`).
5. **Continuation & reuse**: Continue same logical node on a finished `childThreadId` (same worktree/branch) via `t3_thread_send(mode:"auto")` only for authorized in-place continuation (keeps `attempt`; refresh per §2; fresh review rounds use new `delegate_task`). Or reuse it for a **new** follow-up node per §2 with the new `data.brief`.
6. **Cross-project & remote**: `delegate_task` cannot swap only `target.projectId`, and `create_threads` inherits workspace. Use `t3_thread_launch` only when user-authorized for an independent top-level thread (set project, workspace, `workspaceStrategy` and arrange the return path per §2; stop via `t3_thread_interrupt`). Move current thread to a linked remote via `t3_thread_handoff`.
7. **Quota reset**: With explicit scheduling permission and a known reset, request one wakeup using `schedule_task` with `schedule: {type:"once", runAt}`, `bindToCurrentThread: true` and a prompt to recheck quota and authority. Scheduling guarantees neither delivery nor capacity.

*Cross-harness*: `--as <actor>` on writes (except `init`); answer asks in `root`. **Direct-claim reviewer/judge sandbox**: allow writes to `--state <dir>` and assigned persistent report path outside temp worktrees; keep reviewed target read-only. **Script-held blind evaluators**: follow [§2](#2-statehost-boundary--continuation-modes) (no `--state` or claim commands; permitted inputs and output artifact only).

## 4. Concrete Flows

### Flow B: Nested Container & Deep-Ask Unblock

1. With `init --max-depth 2`, `root` (`n1`) spawns `n2` (`--max-depth 1`) and dispatches its `brief` verbatim after [precondition checks](references/execution.md#dispatch-brief-forwarding) (`resume n2 --attempt 0`); `n2` spawns `n3`, does the same (`resume n3 --attempt 0`), and ends turn (`active`).
2. `n3` runs `ask n3 --attempt 1 --question "..." --as n3` (`<ask_id>` from `data.ask_id`), stays `active`, ends turn (`init --notify` if set). `next n2`: `n3` has `own_open_asks:1`, `just_unblocked:false`, `needs_attention:false`; `n2.needs_attention` is `false`.
3. `root` checks `tree --run <run_id>`, surfaces `<ask_id>` (`data.open_asks[]`: `ask_id`, `node_id`, `attempt`), ends turn if idle. After human reply, `root` runs `answer <ask_id> --text "..." --as n1` (`latest_external_note_id` unchanged); when `own_blockers_empty(n3)`, `just_unblocked(n3)=true` raises `needs_attention:true` on `n2`.
4. `root` (`next n1`: `n2` `needs_attention:true`, not live) -> `resume n2 --attempt <n2.attempt>`. `n2` (`next n2`: `n3` `just_unblocked:true`, `parent_open_asks==0`, not live) -> `resume n3 --attempt 1` (returns `data.attempt=2`, `<ask_id>` in `data.asks[]` with `status:"answered"`, `ask.attempt=1`; resets `just_unblocked`). Match by `ask_id` and asking `attempt` `1`, not `data.attempt`.

### Flow A: Flat Plan-then-Execute

1. `root` (`n1`, flat fallback / single-layer leaves only): `init --goal "<goal>" --max-depth 1`, `spawn n1 --goal "..." --as n1` -> `n2` + `brief`; verify [initial-dispatch preconditions](references/execution.md#dispatch-brief-forwarding) via `next n1` and forward `brief` verbatim (`resume n2 --attempt 0 --as n2`).
2. `n2` writes plan to persistent path, writes `report.json` (`summary` + path in `outputs`), runs `report n2 --file report.json --attempt 1 --contract-version 1 --as n2` (`"status":"done"`).
3. `root` reads `show n2` (`data.last_report`) + artifact, spawns `n3`, `n4`, ... (`--after n2` if needed), checks `next n1`, and dispatches under the same preconditions.

### Flow C: Normal Turn-End Callback, Parent-Adjudication Handoff & Crash Takeover

When a child returns without a terminal report, verify the host unit and attempt first. `next` does not inspect notes.

**Normal turn-end (NOT a crash):**
1. **Open asks first**: Check `next <parent>` (`own_open_asks`/`subtree_open_asks`) or `show <c>` (`data.asks[]` `status=="open"`). If open: keep `c` `active`, escalate to `root` (`tree --run <run_id>`), **never** `fail` (cancels asks).
2. **Parent adjudication**: Fetch `breaker:<key>` with `vlv note list --node <c> --scope subtree` even if the parent's hint is unchanged. Match the child's own mount and current attempt. Treat a breaker without a ruling or an unapplied ruling after `NOT_READY` as a handoff. Apply [review rules](../review-loop/SKILL.md#6-parent-adjudication--human-escalation) for formal reviews.
   - If the decision exceeds your grant, relay its evidence to your parent with your own breaker and attempt, referencing the child's. At the user boundary follow [human escalation](references/execution.md#human-escalation--mutation-triggers). Return the decision one edge at a time, matching each local target and breaker.
   - **Verify eligibility BEFORE writing `ruling:<key>`** (`c` not live, `parent_open_asks==0`):
     - **Branch 2a — In-place continuation**: Any `active` node on hosts supporting §2 in-place mode. Mount `ruling:<key>` citing `breaker_note_id`, continue session; worker keeps `attempt` (never `resume`), reads `ruling:<key>` + verifies `breaker_note_id` and target node even if `latest_external_note_id` is unchanged, and runs `show <c>` if `contract_version` bumped.
     - **Branch 2b — Same-node handoff (`vlv resume`)**: Both `has_children==true` and `false`, ONLY when all 4 hold: (1) old unit **confirmed exited**; (2) **task identity unchanged**; (3) `parent_open_asks==0` and `c` has **0 open asks/blockers** (open ask -> `NOT_READY`); (4) parent verified `c`'s target identity, prior `attempt`, and `breaker:<key>`. Parent mounts `ruling:<key>` (or reuses existing after `NOT_READY`) and dispatches with verified `attempt` (never claims first); new direct worker runs CAS `resume <c> --attempt <verified_attempt> --as <c>` once (`attempt += 1`, `retry_count` unchanged, warns `RECLAIMED_ACTIVE_NODE` without `just_unblocked`/`needs_attention`; late writes fail `CONFLICT` `expected_attempt` while `active` or `INVALID_STATUS` once terminal). New unit verifies `ruling:<key>` and uses returned `attempt`/`contract_version`. **Forbidden**: dispatching on `resumable==true` alone, ordinary-wait takeover, bypassing `max_retries`/masking crashes.
     - **Branch 2c — Replacement / split (`cancel -> spawn -> amend`)**: (`note add` rejects `subtree` on `cancelled`.) Order: (1) confirm exit & `parent_open_asks==0`; (2) **write `ruling:<key>` FIRST** while `c` is `active`; (3) `cancel <c>` (Flow D), saving `affected_dependents`; (4) `spawn` replacement(s) (pass old node ID/`note_id`s in `inputs` if needed); (5) rewire `affected_dependents` in **one atomic `amend --drop-after <OLD> --add-after <NEW>`** (or `--drop-after`/`cancel`). *(In `review-loop`, nodes without authorized handback/handoff do not yield on breakers.)*
     - **Transient gate unmet**: Write no `ruling:<key>` yet; revisit next reconciliation.
   - **Mount rule for `ruling:<key>`**: `actor==root` mounts `--scope subtree` on `c` (`--topic "ruling:<key>"`, citing `"breaker_note_id"` and prior `"attempt"` on handoff). Non-`root` parent mounts `--scope subtree` on `parent` (`actor==target`; `c` inherits) with `"target_node_id":"<c>"`, `"breaker_note_id"`, and prior `"attempt"` on handoff.
   - **Deferred reuse (`NOT_READY`)**: If Branch 2b `resume` returns `NOT_READY`, keep `(target, attempt)` pending under step 2; once blockers clear, verify and reuse the existing `ruling:<key>` on re-dispatch. Once `c` continues/claims/is replaced, skip that `breaker_note_id` to steps 3–4.
3. **Waiting container**: Follow the [Parent Re-Dispatch Rule](references/execution.md#parent-re-dispatch-rule).
4. **Active leaf** (`has_children==false`, 0 open asks, no unadjudicated `breaker:<key>` for `c.attempt`, no report): re-dispatch if `just_unblocked` in `next <parent>`; else escalate failure to `root`.

**Host-confirmed abnormal exit / timeout (Crash Takeover)**:
- Before retry or takeover, check [resource availability](#2-statehost-boundary--continuation-modes) and the user's fallback authorization.
- Confirm `c` exited (kill via §3 if live; `vlv fail` stops nothing). `fail --target-attempt <failed_attempt>` fences **target** (`CONFLICT` `expected_target_attempt` -> discard stale callback); `--attempt` on `cancel`/`retry`/`amend` fences **actor** only.
- **Leaf (`pending | active`, zero `pending | active` descendants)**:
  1. `fail <c> [--attempt <p_att>] --target-attempt <failed_attempt> --reason "..." --as <parent>` (check `show <c>` if uncertain).
  2. `retry <c> [--attempt <p_att>] --reason "..." --as <parent>` (`retry_count+=1`, `attempt+=1`).
  3. Read new `attempt` from `next <parent>` (`ready_to_start[]`), dispatch `resume <c> --attempt <new_attempt>`.
- **Crashed `active` container with `pending | active` descendants**: Do **NOT** `fail` (`ACTIVE_DESCENDANTS` unless `--cascade` discards work). Parent confirms only direct child `c` exited (no grandchild reads, `next <c>`/`show <c>` recovery, or worktree audit), reads `c.attempt` from `next <parent>`, and dispatches takeover CAS `resume <c> --attempt <c.attempt> --as <c>` (`attempt+=1`, fences zombies with `CONFLICT` `expected_attempt`); **resumed `c`** runs `next <c>` and recovers its descendants and worktree.

### Flow D: Safe Early Pruning

1. **Stop host units first**: Kill live units in subtree via §3 and confirm exit.
2. **Cancel in `vlv`**: `cancel <target> [--attempt <a_att>] --reason "..." --as <ancestor>` (actor fence only; cascades `cancelled`, closes subtree `open` asks, returns `cancelled_nodes`, `cancelled_asks`, `affected_dependents`).
3. **Handle `affected_dependents`**: Find `broken_dep` in `next`'s `needs_action[]` (`unsatisfied_deps`); `amend --drop-after`/`--add-after` to rewire salvaged dependents, or `cancel` them.
