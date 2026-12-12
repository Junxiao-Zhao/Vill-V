# Vill-V Harness Adapters & Topology Rules

`villv` keeps [SKILL.md](SKILL.md) and `patterns/*.md` runtime-agnostic. Use [Quick Start](SKILL.md#1-quick-start--entry-routing)'s launcher (`--state <dir>`, `--as <actor>` except `init`) and `[villv recovery]`; see [Dispatch Brief Forwarding](SKILL.md#dispatch-brief-forwarding).

## 1. Topology Contract

- **Default `depth=1` Flat Planner (`init --max-depth 1`)**: `root` is sole `spawn` caller. For decomposition, `root` spawns a depth-1 planner (`spawn <root> --goal "..." --as <root>`, returning flat `node_id` and `brief`), which runs `report <planner> --file <plan.json>` (`"status":"done"`) or `--status done --summary "..."` (`--attempt`/`--contract-version`) and exits `done`. `root` reads `show <planner>` (flat `data.last_report`) and spawns depth-1 children (`--after <planner>` if needed).
- **Opt-in `depth>=2` Nesting Preconditions** (BOTH required; else `depth=1`):
  1. **Capacity yield**: Waiting containers end turn cleanly while `active` so descendants run without slot deadlock.
  2. **Deep-ask surfacing & parent re-scan**: Deep `ask`s never raise `needs_attention` on ancestors (`root` checks `tree --run <run_id>` `data.open_asks[]` using `ask_id`), **AND** branch completion or `root` `answer` triggers parents to re-run `next` (`just_unblocked`/`needs_attention` -> `resume`).

## 2. State/Host Boundary & Continuation Modes

`vlv` stores **zero host handles** (blind to processes, streams, external edits):

- **Host owns**: launch, live IDs, concurrency caps, kill/stop, workspace isolation, parent callbacks, live messaging (where supported).
- **`vlv` owns**: SQLite WAL (`user_version=2`), DAG edges, `--attempt`/`--contract-version` CAS fences, `vlv next`.
- **Equivalence & wakeup**: Subagents, top-level threads, and CLI sessions mix freely. **Native callback**: await wakeup. **No native callback**: agree in brief on proactive notify + optional low-frequency fallback.
- **5 continuation & recovery cases** (never copy `attempt` from `show` or `next` for writes):
  1. **Normal child callback (intact context)**: Start with `vlv next <self>` (no mandatory `show` or `show --full` re-read). Verify `parent_id == <self>`, `parent_status == "active"`, matching host unit, and own `attempt == parent_attempt` (non-`root` stops writing if lost/mismatched). Re-read on demand: if `parent_contract_version` changed, run `show <self>` and verify work; if `parent_latest_external_note_id` changed, inspect note indices / fetch relevant topics via `note list` (always look up expected rulings explicitly by topic and breaker ID); inspect `show <child>` + referenced artifacts when verifying child completion.
  2. **Compaction / cold recovery**: Retain `[villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>`. Recover read-only via `vlv show <id>` (run `vlv tree` if ID lost; use `show --full` only when child reports, `recent_events`, or `subtree_asks_summary` are needed), re-establish the `latest_external_note_id` baseline, and fetch required topics via `note list --node <id> --topic <topic>` (`show`/`resume` return `NoteIndex` without `content` even when `omitted_notes == 0`). Non-`root` stops writing if own `attempt` is lost or differs from `show`'s `attempt`.
  3. **In-place continuation after parent adjudication**: `active` unit continues in the same session/thread, **keeps its `attempt`**, and **never calls `resume`**. Explicitly read `ruling:<key>` via `vlv note list --node <self> --topic "ruling:<key>"` and verify **`breaker_note_id` AND target node** (`node_id` or `target_node_id`), **even if `latest_external_note_id` is unchanged**. Run `show <self>` if the parent amended the contract (`contract_version` bumped).
  4. **Fresh claim or crash takeover**: Parent confirms the previous host unit exited first (stop/kill if live; `vlv fail` stops nothing). New unit claims via CAS `vlv resume <c> --attempt <verified_attempt> --as <c>` and uses only the returned `attempt` and `contract_version` (fetching needed note bodies via `note list`).
  5. **Human answer**: `root` records `vlv answer <ask_id> ... --as <root>` and continues directly **without calling `resume`**. Non-`root` nodes wait for `just_unblocked: true` -> parent CAS `resume <c> --attempt <c.attempt>`, then match the awaited answer in `data.asks[]` by `ask_id` and the attempt that opened the ask. `ask.attempt` records that asking attempt, not the new `data.attempt` returned by `resume` (`answer` does not change `latest_external_note_id`).
- **Proactive notification rule**:
  - Routine info goes in `vlv note add`. For mandatory contract changes, commit `vlv amend --contract` **first** (routine amendments need no separate notification).
  - When an update materially affects in-flight work and proactive notification is needed and authorized on a host supporting mid-turn delivery: (1) persist the message via `vlv note add` **first** (yielding `topic` and `note_id`), then (2) notify the affected currently running authorized unit with `node_id`, `topic`, `note_id`, and suggested action.
  - Delivery does **NOT** prove read, halt, or acceptance. Do NOT spawn a task for messaging or call `resume` to receive a notice (preserves `attempt`). To halt immediately, stop via the host and confirm exit. Without real-time notify, wait for existing callbacks/queries; ordinary leaves do not poll.
- **Parent reconciliation**: Before dispatching from `next <parent>`, wait if live in host and check `parent_open_asks == 0` (DB-enforced on `spawn`/`resume`).

## 3. Harness Capability Matrix & Mappings

| Harness | Spawn Unit | `max-depth` | Native Callback | Stop / Kill | Human | Notes |
|:---|:---|:---:|:---|:---|:---|:---|
| **T3 Code** | `delegate_task` (`mode:"async"`; `isolation:"worktree"\|"shared"`) | `1` (`>=2` nested) | Auto wakeup on done/error/turn end (`waiting_for_children`) | `task_cancel` (`t3_thread_interrupt` for `t3_thread_launch`) | `root` | See T3 notes below. |
| **Claude Code** | `Agent` (`run_in_background:true`/fg) | `1` | Background notice / fg return | Host stop/interrupt | `root` | No subagent chat; `Agent` under `depth=1`. `SendMessage` (`to`) live reuse only. |
| **Codex CLI** | `spawn_agent` + `wait_agent` | `1` | `wait_agent` return | Host close/interrupt | `root` | Keep `max-depth 1` to avoid slot deadlock. |
| **Antigravity** | `invoke_subagent` | `1` (`>=2` if verified) | Auto message to parent | `manage_subagents` (`kill`/`kill_all`) | `root` | Async notify; never poll; end turn on `open_asks`. |

*T3 Code operational notes*:
1. Call `orchestrator_capabilities` once per thread before the first `delegate_task`; use native async callbacks, never poll `task_status`.
2. **Same-project delegation (isolated or shared)**: Native subagents use their host-native wait and stop tools with the agent handle. `delegate_task(mode:"async", isolation:"worktree"|"shared")` uses T3 native callbacks (`waiting_for_children`) and stops via `task_cancel` with the `taskId` (never `t3_thread_interrupt` on a `childThreadId`); it supports `target.environmentId` for linked remote environments.
3. **Base `HEAD` & branch**: `isolation:"worktree"` branches from target `HEAD` on an auto-named branch; ensure clean base commit first, then rename (`git checkout -b <branch>`).
4. **Nested (`depth>=2`)**: Brief MUST authorize `orchestrator_capabilities` once and nested `delegate_task(mode:"async", isolation:"shared")` in same worktree; T3 tracks `waiting_for_children`.
5. **In-place continuation**: Continue the same logical worker node on a finished `childThreadId` in the same worktree/branch via `t3_thread_send(mode:"auto")` only for authorized in-place continuation (e.g., post-adjudication/rebase), yielding `taskId` with native wakeup (keeps `attempt`, refreshes via `show`/`note list` per §2; fresh review/re-check rounds still use a new `delegate_task`). Proactive live notices apply only to currently running authorized units where mid-turn delivery is supported; otherwise wait for the existing callback instead of launching a new task to deliver a note.
6. **Local cross-project constraint & `t3_thread_launch`**: Local cross-project delegation CANNOT be done by only swapping `target.projectId` on `delegate_task`, and `create_threads` inherits the current workspace. Use `t3_thread_launch` ONLY when the user explicitly requests/authorizes an independent top-level thread, specifying target project, workspace, and approved base (`workspaceStrategy`, e.g., `baseRef` / `startFromOrigin` / `repositories`). Agree in the brief on proactive `t3_thread_send` completion/blocked notifications (optional low-frequency `schedule_task` monitor applies ONLY here; stop via `t3_thread_interrupt`).
7. **Remote handoff**: Move/continue current thread onto linked remote environment via `t3_thread_handoff` (distinct from `delegate_task` and `t3_thread_launch`).

*Cross-harness rules*: `--as <actor>` on writes (except `init`); answer asks in `root` (`answer <ask_id> ... --as <root_id>`). **Read-only Reviewer / Judge sandbox**: Reviewers/Judges run `vlv resume`, `vlv note list`, and `vlv report` and write a single-body persistent report outside temporary worktrees, so sandboxes MUST allow writes to `--state <dir>` AND the assigned persistent report path while keeping the reviewed target read-only.

## 4. Concrete Flows

### Flow A: Flat Plan-then-Execute

1. `root` (`n1`): `init --goal "<goal>" --max-depth 1`, `spawn n1 --goal "..." --as n1` -> returns flat `node_id` (`n2`) and `brief`; dispatch `resume n2 --attempt 0 --as n2`.
2. `n2` writes any long plan artifact to its assigned persistent path, writes `report.json` (concise `summary` + persistent path in `outputs`), and runs `report n2 --file report.json --attempt 1 --contract-version 1 --as n2` (`"status":"done"`).
3. `root` reads `show n2` (flat `data.last_report`) + referenced artifact, spawns `n3`, `n4`, ... (`--after n2` if needed), checks `next n1`, and dispatches.

### Flow B: Nested Container & Deep-Ask Unblock

1. `root` (`n1`) spawns `n2` (`max_depth>=2`) -> `resume n2 --attempt 0`; `n2` spawns `n3` -> `resume n3 --attempt 0`, ends turn (`active`).
2. `n3` calls `ask n3 --attempt 1 --question "..." --as n3` (returns `ask_id`, e.g., `ask_1`), stays `active`, ends turn (fires `init --notify` if set). `next n2`: `n3` in `active[]` shows `own_open_asks:1`, `just_unblocked:false`, `needs_attention:false`; `n2.needs_attention` is `false`.
3. `root` checks `tree --run <run_id>`, surfaces `ask_1` from `data.open_asks[]` (`ask_id`, `node_id`, `attempt`), ends turn if idle. Human answers; `root` runs `answer ask_1 --text "..." --as n1` (`answer` does not change `latest_external_note_id` / `parent_latest_external_note_id`). When `own_blockers_empty(n3)` holds, `just_unblocked(n3)=true` raises `needs_attention:true` on `n2`.
4. `root` (`next n1`: `n2` `needs_attention:true`, not live) -> `resume n2 --attempt <n2.attempt>`. `n2` (`next n2`: `n3` `just_unblocked:true`, `parent_open_asks==0`, not live) -> `resume n3 --attempt 1` (returns `data.attempt=2` and `ask_1` in flat `data.asks[]` with `status:"answered"` and `ask.attempt=1`, resetting `just_unblocked(n3)`). Match `ask_1` by its `ask_id` and asking attempt `1`, not by comparing `ask.attempt` with the new `data.attempt`.

### Flow C: Normal Turn-End Callback, Parent-Adjudication Handoff & Crash Takeover

On wake without terminal `report`, verify host callback unit identity & target attempt, then separate normal turn-end vs crash before mutating `vlv`:

**Normal turn-end callback (NOT a crash):**
1. **Open asks first**: Check `next <parent>` (`active[]` `own_open_asks` / `subtree_open_asks`) or `show <c>` (`data.asks[]` `status=="open"`). If open: keep `c` `active`, escalate to `root` (`tree --run <run_id>`), **never** `fail` (cancels asks).
2. **Parent-adjudication handoff**: Check for unadjudicated `breaker:<key>` on `c` via `vlv note list --node <c> --scope subtree --topic "breaker:<key>"` (descendant `subtree` notes do NOT change `parent_latest_external_note_id`, and `show` returns `NoteIndex` without `content`; match `"attempt"==c.attempt` and verify no `ruling:<key>` cites its `note_id` as `breaker_note_id`; review rules: [patterns/review-loop.md](patterns/review-loop.md#6-parent-adjudication--human-escalation)). Never treat as crash/missing report.
   - **Verify path & eligibility BEFORE writing `ruling:<key>`** (`c` not live, `parent_open_asks==0`):
     - **Branch 2a — In-place continuation**: Any `active` node (`has_children` `true`/`false`) on hosts supporting §2 in-place mode. Write `ruling:<key>` citing `breaker_note_id`, continue session; worker keeps `attempt` (never calls `resume`), explicitly reads `ruling:<key>` via `note list` & verifies `breaker_note_id` + target node even if `latest_external_note_id` is unchanged, and runs `show <c>` if contract was amended (`contract_version` bumped).
     - **Branch 2b — Fresh dispatch (`vlv resume`)**: ONLY if `c` meets Parent Re-Dispatch Rule (`has_children==true`, `resumable==true`, `just_unblocked || needs_attention`). Write `ruling:<key>` citing `breaker_note_id`, dispatch CAS `resume <c> --attempt <c.attempt> --as <c>`.
     - **Branch 2c — Childless replacement (fresh-only hosts, if authorized)**: `resume` is ineligible on childless `active` nodes and `note add` rejects `subtree` on `cancelled` nodes, so run in exact order: (1) confirm old unit exited & `parent_open_asks==0`; (2) **write `ruling:<key>` FIRST** while `c` is `active`; (3) `cancel <c>` (Flow D), saving `affected_dependents`; (4) spawn replacement(s) with the adjudicated scope (passing the old node ID and/or prior `note_id`s in `inputs` if the replacement needs to read prior subtree notes, since sibling nodes do not inherit them); (5) rewire needed `affected_dependents` in **one atomic `amend --drop-after <OLD> --add-after <NEW>`** (or `--drop-after`/`cancel`), avoiding `NOT_FOUND`/early unblock. *(In `review-loop`, childless nodes without handback do not yield on breakers.)*
     - **Transient gate unmet**: If `parent_open_asks>0` or Branch 2b eligibility is unmet, write no `ruling:<key>` yet; revisit next reconciliation.
   - **Canonical `ruling:<key>` mount rule**: `actor==root` mounts `--scope subtree` on `c` (`--topic "ruling:<key>"`, citing `"breaker_note_id"`). Non-`root` parent mounts `--scope subtree` on `parent` (`actor==target`; `c` inherits via ancestor lookup) with `"target_node_id":"<c>"` & `"breaker_note_id"`.
   - **Deferred claim reuse (`NOT_READY`)**: If Branch 2b's `resume` returns `NOT_READY` (e.g., parent opened an ask), re-dispatch `resume <c> --attempt <c.attempt>` once re-dispatchable, reusing `ruling:<key>`. After `c` continues/claims/is replaced, later wakes skip that ruled `breaker_note_id` to steps 3–4.
3. **Waiting container**: Await child callbacks; re-dispatch per [Parent Re-Dispatch Rule](SKILL.md#parent-re-dispatch-rule).
4. **Active leaf (`has_children==false`, 0 open asks, no unadjudicated `breaker:<key>` matching `c.attempt`, no report)**: Check `just_unblocked` in `next <parent>` first (re-dispatch if `true`); else escalate failure to `root` (`ask` or `show <c>` in `root`).

**Host-confirmed abnormal exit / timeout (Crash Takeover)** — strictly for crashes, errors, or timeouts:
- **Prerequisite**: Confirm old unit `c` exited (kill via §3 if live; `vlv fail` stops nothing).
- **Target vs. actor attempt fences**: `fail --target-attempt <failed_attempt>` validates the **target** node's attempt against stale callbacks (`CONFLICT` `expected_target_attempt` -> discard stale callback); `--attempt` on `cancel`, `retry`, and `amend` validates the **actor** only, not target unit identity.
- **Leaf (`pending | active`, zero `pending | active` descendants)**:
  1. `fail <c> [--attempt <p_att>] --target-attempt <failed_attempt> --reason "..." --as <parent>` (bind `--target-attempt` to failed run; reconcile live units + `show <c>` if uncertain).
  2. `retry <c> [--attempt <p_att>] --reason "..." --as <parent>` (`retry_count+=1`, `attempt+=1`).
  3. Read new `attempt` from `next <parent>` (`ready_to_start[]`), dispatch `resume <c> --attempt <new_attempt>`.
- **Crashed `active` container with `pending | active` descendants** (live units, unclaimed `pending`, or ask-waiting `active`): Do **NOT** `fail` (`ACTIVE_DESCENDANTS` unless `--cascade` discards work). Confirm old unit exited, read `c.attempt` in `next <parent>`, dispatch CAS `resume <c> --attempt <c.attempt> --as <c>` (`attempt+=1`, fences zombies with `CONFLICT` `expected_attempt`), inspect `next <c>`.

### Flow D: Safe Early Pruning

1. **Stop host units first**: Kill live units in subtree via §3 and confirm exit.
2. **Cancel in `vlv`**: `cancel <target> [--attempt <a_att>] --reason "..." --as <ancestor>` (`--attempt` fences actor only; cascades `cancelled`, closes subtree `open` asks, returns `cancelled_nodes`, `cancelled_asks`, `affected_dependents`).
3. **Handle `affected_dependents`**: Check `affected_dependents` (`broken_dep` in `next`'s `needs_action[]`, with `unsatisfied_deps`); `amend --drop-after`/`--add-after` to rewire salvaged dependents, or `cancel` them.
