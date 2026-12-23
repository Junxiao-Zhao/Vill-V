# Vill-V Harness Adapters & Topology Rules

Keeps [SKILL.md](SKILL.md), [references/execution.md](references/execution.md), and sibling pattern skills runtime-agnostic. Use [Launcher & Entry Routing](references/execution.md#1-launcher--entry-routing)'s launcher (`--state <dir>`, `--as <actor>` except `init`) and `[villv recovery]`; see [Dispatch Brief Forwarding](references/execution.md#dispatch-brief-forwarding).

## 1. Topology Contract

- **Flat** (`init --max-depth 1`): Work accepted directly by `root`. Only `root` calls `spawn`, optionally from a worker's plan ([Flow A](#flow-a-flat-plan-then-execute)).
- **Nested** (`init --max-depth <n>`, `n > 1`): Count `root` as depth `0` and pick `n` to cover the deepest planned node. Unless the user asks for flat, prefer a lead per stage that splits work across workers and verifies their combined output, even if stages run sequentially. Choose an [available dispatch method](#3-harness-capability-matrix--mappings) meeting **both** conditions; else use flat:
  1. **Capacity yield**: waiting containers end turn cleanly while `active` so descendants run without slot deadlock.
  2. **Deep-ask surfacing & parent re-scan**: deep `ask`s never raise `needs_attention` on ancestors (`root` checks `tree --run <run_id>` `data.open_asks[]` by `ask_id`), **and** branch completion or `root` `answer` triggers parents to re-run `next` (`just_unblocked`/`needs_attention` -> `resume`).
- **Concurrency**: Tie any hard cap to a user instruction or verified limit of the chosen dispatch method. Enforce a shared global WIP budget across sibling branches rather than letting each lead multiply fan-out independently; ramp up in waves from a verified slice, and apply backpressure (freeze upstream launches, drain in-flight work) when startup queues or downstream bottlenecks build up (separate from cumulative `--max-children`).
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
- **Equivalence & wakeup**: Mix subagents, top-level threads, and CLI sessions freely. Native callback: await wakeup. No native callback: agree in brief on proactive notify + optional low-frequency fallback.
- **5 continuation & recovery cases** (never copy `attempt` from `show`/`next` for writes):
  1. **Normal child callback (intact context)**: Start with `vlv next <self>`; verify `parent_id`, `parent_status == "active"`, host unit, and `attempt == parent_attempt` (non-`root` stops on mismatch). Refresh `show <self>` if `parent_contract_version` changed, `note list` if `parent_latest_external_note_id` changed (query rulings by topic & breaker ID), and `show <child>` + required artifacts on completion. Follow the [read stop rule](references/execution.md#3-parent--root-scheduling-loop).
  2. **Compaction / cold recovery**: Retain `[villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>`. Recover read-only via `vlv show <id>` (`tree` if ID lost; `--full` only for history, `subtree_asks_summary`, or batch reports/note bodies), reset `latest_external_note_id`, fetch required topics via `note list`, and stop once state suffices (formal reviews still read the primary report). Keep original `attempt` only if valid credentials match `show` (and after Case 3 checks if resuming from adjudication); else stop writing.
  3. **In-place continuation after adjudication**: `active` unit continues in same session/thread, **keeps `attempt`**, **never calls `resume`**. Read `ruling:<key>` via `vlv note list --node <self> --topic "ruling:<key>"`, verify **`breaker_note_id` AND target node** (`node_id` or `target_node_id`) even if `latest_external_note_id` is unchanged, and run `show <self>` if `contract_version` bumped.
  4. **Adjudicated handoff vs. crash takeover**: Separate Flow C Branch 2b (same-node handoff) from Crash Takeover (`fail --target-attempt -> retry -> resume` for leaves; replacement `resume` for crashed containers with `pending | active` descendants). New unit claims via CAS `resume <c> --attempt <verified_attempt> --as <c>` and writes only with returned `attempt`/`contract_version`.
  5. **Human answer**: `root` records `vlv answer <ask_id> ... --as <root>` and continues without `resume`. Non-`root` waits for `just_unblocked: true` -> parent dispatches with verified `c.attempt` (never claims first); new direct worker runs CAS `resume <c> --attempt <c.attempt> --as <c>` once, matching `data.asks[]` by `ask_id` and asking `ask.attempt` (`answer` does not change `latest_external_note_id`).
- **Warm host thread on a fresh node**: For follow-up rework/refresh after a terminal `done` node, `spawn` a fresh node (`--after <done_node>`) and dispatch its `data.brief` to the warm thread (must claim via `resume` and report strictly under the new node ID).
- **Ledger reads**: Query the current ledger's mount when only one is needed. If both are needed and one explicit `vlv note list` response already holds both bodies, reuse them in-turn after matching each mount `node_id`, `scope`, `topic`, and `note_id`, with the same round, authorization, and disposition checks. If missing, query its mount (e.g., sibling `subtree`), raise `--limit` to `total_matching` if truncated, or use `--include-superseded` for required historical IDs.
- **Proactive notification (Pull-first, Pointer-only interrupts)**: Routine policy, routing, quota, and status updates go into `vlv note` (with `--supersedes` to keep one active truth) and contract changes use `amend --contract` first; downstream units pull updates on natural callbacks (`parent_latest_external_note_id`) or before new dispatch—**never push-wake idle or long-lived units for broadcasts or ACK replies**. Only for urgent, time-critical hazards or stops that cannot wait for a callback (where supported): (1) `note add` first (`topic`, `note_id`), (2) send direct reports only a minimal pointer (`node_id`, `topic`, `note_id`, action; never paste full policy text into messages and request no ACK). Delivery proves neither read nor halt (no messaging task or `resume`); if an immediate halt is required, stop leaves before enclosing containers via host and confirm exit. Otherwise await callbacks; ordinary leaves do not poll.
- **Parent reconciliation**: Before dispatching from `next <parent>`, wait if live in host and verify `parent_open_asks == 0`.
- **Start evidence**: A dispatch receipt confirms submission only. Use bounded start confirmation where the host offers it. A timeout alone establishes neither quota exhaustion nor termination. Before replacing a unit, confirm exit and follow [Flow C](#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover).
- **Shared resource issues**: The affected worker or its parent records a `--scope run` note for other leads when a failure affects further dispatch. Include the evidence, affected model or path, and reset time if known. Before new launches or retries, read applicable notices. Avoid the confirmed unavailable resource until reset or evidence of recovery; honor role capability floors and pause rather than degrading protected roles when no eligible resource remains. After reset, probe with one real assignment before restoring parallelism and update the notice. Keep unaffected work moving.
- **Messages**: Use a supported wakeup for a blocking decision or time-critical handoff. A queued message may wait until a later turn. Leave recoverable evidence and check its disposition at the next opportunity. Match delayed notices to the current assignment, attempt and revision before acting. A late planning notice must not reopen an answered gate or repeat completed work.

## 3. Harness Capability Matrix & Mappings

| Harness | Spawn Unit | `max-depth` | Native Callback | Stop / Kill | Human | Notes |
|:---|:---|:---:|:---|:---|:---|:---|
| **T3 Code** | `delegate_task` (`mode:"async"`; `isolation:"worktree"\|"shared"`) | `1` (`>=2` nested) | Auto wakeup (`waiting_for_children`) | `task_cancel` (`t3_thread_interrupt` for `t3_thread_launch`) | `root` | See T3 notes below. |
| **Claude Code** | `Agent` (`run_in_background:true`/fg) | `1` | Background notice / fg return | Host stop/interrupt | `root` | `Agent` under `depth=1`; `SendMessage` (`to`) live reuse only. |
| **Codex CLI (native)** | `spawn_agent` + `wait_agent` | `1` | `wait_agent` return | Host close/interrupt | `root` | Use depth 1 when waiting holds a slot. |
| **Antigravity** | `invoke_subagent` | `1` (`>=2` if verified) | Auto message to parent | `manage_subagents` (`kill`/`kill_all`) | `root` | Async notify; never poll; end turn on `open_asks`. |

*T3 Code notes*:
1. With Codex inside T3 Code, check whether `delegate_task` can run stage leads before ruling out nesting; neither native `spawn_agent` slots nor `maxBatchThreads` determine `delegate_task` concurrency. Call `orchestrator_capabilities` once per thread before first `delegate_task`; rely on callbacks (never poll `task_status`).
2. **Same-project**: `delegate_task(mode:"async", isolation:"worktree"|"shared")` stops via `task_cancel(taskId)` (never `t3_thread_interrupt` on `childThreadId`) and supports `target.environmentId` for linked remotes. Native subagents use native wait/stop tools.
3. **Base `HEAD` & branch**: `isolation:"worktree"` branches from target `HEAD` on an auto-named branch; commit clean base first, then `git checkout -b <branch>`.
4. **Nested (`depth>=2`)**: Forward `data.brief` verbatim; put authorization for `orchestrator_capabilities` (once) and nested `delegate_task(mode:"async", isolation:"shared")` in the same worktree in the **outer delegation message** (never modify `data.brief`).
5. **Continuation & reuse**: Continue same logical node on a finished `childThreadId` (same worktree/branch) via `t3_thread_send(mode:"auto")` only for authorized in-place continuation (keeps `attempt`; refresh per §2; fresh review rounds use new `delegate_task`). Or reuse it for a **new** follow-up node per §2 with the new `data.brief`.
6. **Cross-project & remote**: `delegate_task` cannot swap only `target.projectId`, and `create_threads` inherits workspace. Use `t3_thread_launch` only when user-authorized for an independent top-level thread (set project, workspace, `workspaceStrategy`, proactive `t3_thread_send`, optional low-frequency `schedule_task`; stop via `t3_thread_interrupt`). Move current thread to a linked remote via `t3_thread_handoff`.

*Cross-harness*: `--as <actor>` on writes (except `init`); answer asks in `root`. **Direct-claim reviewer/judge sandbox**: allow writes to `--state <dir>` and assigned persistent report path outside temp worktrees; keep reviewed target read-only. **Script-held blind evaluators**: follow [§2](#2-statehost-boundary--continuation-modes) (no `--state` or claim commands; permitted inputs and output artifact only).

## 4. Concrete Flows

### Flow A: Flat Plan-then-Execute

1. `root` (`n1`): `init --goal "<goal>" --max-depth 1`, `spawn n1 --goal "..." --as n1` -> `n2` + `brief`; verify [initial-dispatch preconditions](references/execution.md#dispatch-brief-forwarding) via `next n1` and forward `brief` verbatim (`resume n2 --attempt 0 --as n2`).
2. `n2` writes plan to persistent path, writes `report.json` (`summary` + path in `outputs`), runs `report n2 --file report.json --attempt 1 --contract-version 1 --as n2` (`"status":"done"`).
3. `root` reads `show n2` (`data.last_report`) + artifact, spawns `n3`, `n4`, ... (`--after n2` if needed), checks `next n1`, and dispatches under the same preconditions.

### Flow B: Nested Container & Deep-Ask Unblock

1. With `init --max-depth 2`, `root` (`n1`) spawns `n2` (`--max-depth 1`) and dispatches its `brief` verbatim after [precondition checks](references/execution.md#dispatch-brief-forwarding) (`resume n2 --attempt 0`); `n2` spawns `n3`, does the same (`resume n3 --attempt 0`), and ends turn (`active`).
2. `n3` runs `ask n3 --attempt 1 --question "..." --as n3` (`<ask_id>` from `data.ask_id`), stays `active`, ends turn (`init --notify` if set). `next n2`: `n3` has `own_open_asks:1`, `just_unblocked:false`, `needs_attention:false`; `n2.needs_attention` is `false`.
3. `root` checks `tree --run <run_id>`, surfaces `<ask_id>` (`data.open_asks[]`: `ask_id`, `node_id`, `attempt`), ends turn if idle. After human reply, `root` runs `answer <ask_id> --text "..." --as n1` (`latest_external_note_id` unchanged); when `own_blockers_empty(n3)`, `just_unblocked(n3)=true` raises `needs_attention:true` on `n2`.
4. `root` (`next n1`: `n2` `needs_attention:true`, not live) -> `resume n2 --attempt <n2.attempt>`. `n2` (`next n2`: `n3` `just_unblocked:true`, `parent_open_asks==0`, not live) -> `resume n3 --attempt 1` (returns `data.attempt=2`, `<ask_id>` in `data.asks[]` with `status:"answered"`, `ask.attempt=1`; resets `just_unblocked`). Match by `ask_id` and asking `attempt` `1`, not `data.attempt`.

### Flow C: Normal Turn-End Callback, Parent-Adjudication Handoff & Crash Takeover

On wake without terminal `report`, verify callback unit identity & target attempt, then classify normal turn-end vs. crash before mutating `vlv`:

**Normal turn-end (NOT a crash):**
1. **Open asks first**: Check `next <parent>` (`own_open_asks`/`subtree_open_asks`) or `show <c>` (`data.asks[]` `status=="open"`). If open: keep `c` `active`, escalate to `root` (`tree --run <run_id>`), **never** `fail` (cancels asks).
2. **Parent-adjudication handoff**: Check open `breaker:<key>` via `vlv note list --node <c> --scope subtree --topic "breaker:<key>"` (descendant `subtree` notes do not change `parent_latest_external_note_id`; `show` omits `content`). Match `"attempt"==c.attempt` with either no `ruling:<key>` citing its `note_id` as `breaker_note_id`, or an unexecuted `ruling:<key>` left after a Branch 2b `NOT_READY`. Review rules: [../review-loop/SKILL.md](../review-loop/SKILL.md#6-parent-adjudication--human-escalation). Never treat as crash.
   - **Verify eligibility BEFORE writing `ruling:<key>`** (`c` not live, `parent_open_asks==0`):
     - **Branch 2a — In-place continuation**: Any `active` node on hosts supporting §2 in-place mode. Mount `ruling:<key>` citing `breaker_note_id`, continue session; worker keeps `attempt` (never `resume`), reads `ruling:<key>` + verifies `breaker_note_id` and target node even if `latest_external_note_id` is unchanged, and runs `show <c>` if `contract_version` bumped.
     - **Branch 2b — Same-node handoff (`vlv resume`)**: Both `has_children==true` and `false`, ONLY when all 4 hold: (1) old unit **confirmed exited**; (2) **task identity unchanged**; (3) `parent_open_asks==0` and `c` has **0 open asks/blockers** (open ask -> `NOT_READY`); (4) parent verified `c`'s target identity, prior `attempt`, and `breaker:<key>`. Parent mounts `ruling:<key>` (or reuses existing after `NOT_READY`) and dispatches with verified `attempt` (never claims first); new direct worker runs CAS `resume <c> --attempt <verified_attempt> --as <c>` once (`attempt += 1`, `retry_count` unchanged, warns `RECLAIMED_ACTIVE_NODE` without `just_unblocked`/`needs_attention`; late writes fail `CONFLICT` `expected_attempt` while `active` or `INVALID_STATUS` once terminal). New unit verifies `ruling:<key>` and uses returned `attempt`/`contract_version`. **Forbidden**: dispatching on `resumable==true` alone, ordinary-wait takeover, bypassing `max_retries`/masking crashes.
     - **Branch 2c — Replacement / split (`cancel -> spawn -> amend`)**: (`note add` rejects `subtree` on `cancelled`.) Order: (1) confirm exit & `parent_open_asks==0`; (2) **write `ruling:<key>` FIRST** while `c` is `active`; (3) `cancel <c>` (Flow D), saving `affected_dependents`; (4) `spawn` replacement(s) (pass old node ID/`note_id`s in `inputs` if needed); (5) rewire `affected_dependents` in **one atomic `amend --drop-after <OLD> --add-after <NEW>`** (or `--drop-after`/`cancel`). *(In `review-loop`, nodes without authorized handback/handoff do not yield on breakers.)*
     - **Transient gate unmet**: Write no `ruling:<key>` yet; revisit next reconciliation.
   - **Mount rule for `ruling:<key>`**: `actor==root` mounts `--scope subtree` on `c` (`--topic "ruling:<key>"`, citing `"breaker_note_id"` and prior `"attempt"` on handoff). Non-`root` parent mounts `--scope subtree` on `parent` (`actor==target`; `c` inherits) with `"target_node_id":"<c>"`, `"breaker_note_id"`, and prior `"attempt"` on handoff.
   - **Deferred reuse (`NOT_READY`)**: If Branch 2b `resume` returns `NOT_READY`, keep `(target, attempt)` pending under step 2; once blockers clear, verify and reuse the existing `ruling:<key>` on re-dispatch. Once `c` continues/claims/is replaced, skip that `breaker_note_id` to steps 3–4.
3. **Waiting container**: Await child callbacks; re-dispatch per [Parent Re-Dispatch Rule](references/execution.md#parent-re-dispatch-rule).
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
