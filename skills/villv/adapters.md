# Vill-V Harness Adapters & Topology Rules

`villv` keeps [SKILL.md](SKILL.md) and `patterns/*.md` independent of specific agent runtimes. Use this reference to choose a valid topology (`depth=1` vs `depth>=2`), map `vlv` scheduling to host execution tools, recover crashed units, and prune subtrees safely.

All `vlv` commands below assume the platform launcher from [SKILL.md](SKILL.md) (`<SKILL_DIR>/bin/vlv` on POSIX, `<SKILL_DIR>/bin/vlv.ps1` via PowerShell 7.3+ (`pwsh`) on Windows) with explicit `--state <dir>`.

## 1. Topology Contract (`depth=1` Flat Planner vs `depth>=2` Nesting)

### Default: `depth=1` Flat Planner (`init --max-depth 1`)

Use `depth=1` as the default topology unless the active harness satisfies both nesting preconditions below:

- `root` is the **sole** `spawn` caller (`init --max-depth 1` enforces the hard ceiling).
- When work needs decomposition, `root` spawns a depth-1 planning worker (`spawn <root> --goal "Decompose ..." --as <root>`).
- The planner reports its decomposition via `report <planner> --file <plan.json> --attempt <n> --contract-version <v> --as <planner>` (with `"status": "done"` inside `<plan.json>`) or inline `report <planner> --status done --summary "..." [--output ...] --attempt <n> --contract-version <v> --as <planner>` and exits terminal `done`.
- `root` wakes natively on the planner's completion, reads the decomposition via pure read-only `vlv --state <dir> show <planner>`, and directly spawns the depth-1 execution children under `root` (passing `--after <planner>` when useful).

### Opt-In: `depth>=2` Nesting Preconditions

Intermediate containers (`depth >= 1` calling `spawn`) are safe ONLY when the active harness satisfies **BOTH** preconditions:

1. **Capacity yield**: Waiting intermediate containers yield host execution capacity (ending their turn cleanly while `status == active`) so descendant execution units can run without starving or deadlocking concurrency slots.
2. **Deep-ask surfacing & relevant parent re-scan**:
   - Newly opened deep `ask`s surface up to `root` — because unanswered deep `ask`s do **not** raise `needs_attention` on ancestor containers, `root` discovers them via `vlv --state <dir> tree --run <run_id>` (or bare `vlv --state <dir> tree` when discovering active runs; top-level `open_asks`).
   - **AND** cross-branch completion or `root` answering a deep `ask` triggers the relevant parent scheduler(s) to re-run `vlv next` (observing `just_unblocked` / `needs_attention` propagation and dispatching `resume <container> --attempt <n>`).

**Fallback rule**: If either precondition is absent or unverified on the active harness, fall back to `depth=1` (`init --max-depth 1`).

## 2. State & Host Boundary

`vlv` stores **zero host handles** and has no visibility into host processes, token streams, or external file edits:

- **Host harness owns**: launching execution units, tracking live unit handles/IDs, enforcing concurrency limits, forcefully stopping/killing live units, isolating workspaces/worktrees, and delivering parent callbacks/wakeup on completion or abnormal exit.
- **`vlv` owns**: SQLite WAL task state (`user_version = 2`), DAG edges, `--attempt` CAS fences (blocking stale callbacks and concurrent duplicate claims), `--contract-version` fences, and `vlv next` objective scheduling facts.
- **Execution-unit equivalence & wakeup selection**: `vlv` treats all execution units identically (subagent workers, independent top-level threads, or standalone CLI/tmux sessions) and allows mixing them freely in the same tree with zero `vlv`-side special casing. Decide whether to specify a wakeup convention strictly by whether the host execution primitive delivers native parent callbacks:
  - **With native parent callback** (e.g., managed subagent/worker primitives): zero extra wakeup convention — wait for the host's native callback on turn end, completion, or failure.
  - **Without native parent callback** (e.g., independent top-level threads or standalone CLI sessions): agree on a host-level wakeup convention in the dispatch brief (such as a proactive child-to-parent notification on completion/blocker, paired with an optional low-frequency scheduled fallback check) while keeping all `vlv` commands identical.
  - **In-place session continuation vs. fresh unit dispatch**:
    - **In-place session continuation**: When a host continues a finished `active` execution unit in the same session/thread, that unit keeps its held `attempt` (never calling `vlv resume` or copying `attempt` from `show`) and runs pure read-only `vlv --state <dir> show <node>` (plus `vlv --state <dir> note list --node <node>` if `omitted_notes > 0`) to pick up new notes and any amended `contract` / `contract_version` before writing or calling `report done`.
    - **Fresh unit dispatch**: When a parent instead dispatches a new execution unit to resume or take over the node, that fresh unit claims the node via CAS `vlv --state <dir> --as <node> resume <node> --attempt <current_attempt>` (per [SKILL.md](SKILL.md) §3 and §6).
- **Parent reconciliation rule**: Before dispatching any child in `vlv next`, the parent MUST:
  1. Reconcile the host's live child list with `vlv --state <dir> next <parent>` (if a child is still live in the host, wait for its callback/wakeup rather than re-dispatching).
  2. Verify `own_open_asks(parent) == 0` before dispatching `resume <child> --attempt <c.attempt>` (the DB also enforces `own_open_asks(parent) == 0` on `spawn` and `resume`).

## 3. Harness Capability Matrix & Mappings

| Harness | Spawn Child Unit | Default `max-depth` | Native Completion Callback | Stop / Kill Live Unit | Human Channel (`root` only) | Operational Notes |
| :--- | :--- | :---: | :--- | :--- | :--- | :--- |
| **T3 Code** | `delegate_task` (`mode: "async"`; `isolation: "worktree"` for isolated checkouts, `"shared"` for nested workers) | `1` (`>=2` supported via nested `delegate_task`) | Automatic parent wakeup on child completion, error, or turn end (tracks `waiting_for_children`) | `task_cancel` (`t3_thread_interrupt` for top-level `t3_thread_launch` fallback only) | `root` conversation only | See **T3 Code operational notes** below (`orchestrator_capabilities`, `isolation: "worktree"` / `"shared"`, `t3_thread_send` continuation, and `t3_thread_launch` / `t3_thread_handoff`). |
| **Claude Code** | `Agent` (`run_in_background: true` / fg) | `1` (flat default) | Background completion notification / fg return | Host task stop / interrupt | `root` conversation only | Subagents lack direct human chat; `Agent` workers execute leaf tasks or planning reports under `depth=1`. Use `SendMessage` (`to`) only if reusing an existing live agent. |
| **Codex CLI** | `spawn_agent` + `wait_agent` | `1` (flat default) | `wait_agent` completion return | Host agent close / interrupt | `root` conversation only | Keep `max-depth 1` so `root` remains sole scheduler and avoids waiting-container slot deadlock. |
| **Antigravity** | `invoke_subagent` | `1` (or `>=2` if verified) | Automatic message back to parent | `manage_subagents` (`kill` / `kill_all`) | `root` conversation only | Subagents launch asynchronously in background and notify parent on completion or turn end. Never poll in a loop; end turn cleanly when awaiting callbacks or `open_asks`. |

*T3 Code operational notes*:
1. Call `orchestrator_capabilities` once per thread before the first `delegate_task`; rely on automatic async notifications and do not poll `task_status`.
2. **Isolated-checkout containers (default)**: Use `delegate_task(mode: "async", isolation: "worktree")` — supports cross-repo worktrees via `target.projectId` (discovered with `t3_project_list`) and cross-machine delegation via `target.environmentId`, with native automatic parent wakeup (no manual `t3_thread_send` callback or `schedule_task` fallback monitor needed).
3. **Base `HEAD` precondition & branch naming**: `isolation: "worktree"` branches from the target project's current `HEAD` on an auto-named branch; ensure the target project is on a clean desired base commit before delegating, and have the container switch/rename to its agreed branch (e.g., `git checkout -b <branch>`).
4. **Nested delegation (`depth >= 2`)**: The container's brief MUST explicitly authorize calling `orchestrator_capabilities` once and launching nested `delegate_task(mode: "async", isolation: "shared")` children inside the same worktree; T3 natively tracks `waiting_for_children`.
5. **In-place continuation**: A parent can continue a finished `childThreadId` in the same worktree/branch via `t3_thread_send(mode: "auto")` (e.g., after parent adjudication or a post-merge rebase), returning a new `taskId` with native completion wakeup (retaining the worker's existing `attempt` and refreshing state via `show` per §2).
6. **Authorized top-level fallback (`t3_thread_launch`)**: Use `t3_thread_launch` ONLY when the user explicitly requests or authorizes independent top-level threads — including when user-authorized top-level worktree threads need `workspaceStrategy` options such as an explicit `baseRef != HEAD` (`origin/main`, `startFromOrigin: true`) or multi-repo `workspaceStrategy.repositories`. Only when `t3_thread_launch` is used (lacking native parent callbacks) do proactive `t3_thread_send` callbacks plus an optional low-frequency `schedule_task` fallback monitor apply.
7. **Cross-machine thread handoff**: To move/continue the current thread itself onto a linked remote environment, use `t3_thread_handoff` (distinct from child `delegate_task` with `target.environmentId` and from `t3_thread_launch`).

*Cross-harness rules*:
- Every write command (except `init`) uses `--as <actor>` explicitly, and all human answers are entered in `root` via `vlv --state <dir> answer <ask_id> ... --as <root_id>`.
- **Read-only Reviewer / Judge sandbox access**: Logically read-only Reviewers and Judges still execute `vlv resume` and `vlv report`, so their host sandbox MUST permit writes to `--state <dir>` even when the repository/workspace is mounted read-only.

## 4. Concrete Flows

### Flow A: `depth=1` Flat Plan-then-Execute

1. `root` (`n1`) runs `vlv --state <dir> init --goal "<goal>" --max-depth 1`.
2. `root` spawns planner `n2` (`vlv --state <dir> spawn n1 --goal "Produce execution plan" --as n1`) and dispatches a child unit calling `vlv --state <dir> --as n2 resume n2 --attempt 0`.
3. `n2` inspects the codebase, writes its structured plan into `report.json`, and calls `vlv --state <dir> --as n2 report n2 --file report.json --attempt 1 --contract-version 1` (`status: "done"`).
4. `root` wakes on `n2`'s completion, reads `vlv --state <dir> show n2` (`last_report`), spawns execution nodes `n3`, `n4`, ... under `n1` (`--after n2` if desired), checks `vlv --state <dir> next n1`, and dispatches them.

### Flow B: `depth>=2` Nested Container & Deep-Ask Unblock

1. `root` (`n1`) spawns intermediate container `n2` (`max_depth >= 2`), dispatches `resume n2 --attempt 0`, and awaits callbacks.
2. `n2` spawns leaf `n3`, dispatches `resume n3 --attempt 0`, and ends its turn cleanly while staying `active`.
3. `n3` hits a human decision gate and calls `vlv --state <dir> ask n3 --attempt 1 --question "..." --as n3`, keeping `n3` `active` and ending its turn cleanly (firing `init --notify <cmd>` if configured).
   - At this point, `vlv next n2` shows `n3` in `active` with `own_open_asks: 1`, `just_unblocked: false`, `needs_attention: false`. `n2.needs_attention` remains `false` (zero false alarms).
4. `root` checks `vlv --state <dir> tree --run <run_id>`, surfaces `ask_1` from top-level `open_asks` to the human, and ends its turn cleanly if no other work is active.
5. Human answers in `root`; `root` runs `vlv --state <dir> --as n1 answer ask_1 --text "..."`.
   - Once `own_blockers_empty(n3)` holds (all open asks and blockers on `n3` are cleared), `just_unblocked(n3)` flips to `true`, which propagates `needs_attention: true` up to `n2`.
6. `root` runs `vlv --state <dir> next n1`, sees `n2` in `active` with `needs_attention: true` (and not live in host), and dispatches `resume n2 --attempt <n2.attempt>`.
7. `n2` runs `vlv --state <dir> next n2`, sees `n3` in `active` with `just_unblocked: true` (once all of `n3`'s open asks and blockers are cleared), confirms `own_open_asks(n2) == 0` and `n3` is not live in host, and dispatches `resume n3 --attempt <n3.attempt>`.
8. `n3`'s `resume` increments `n3.attempt += 1`, returns the answered `ask_1`, and resets `just_unblocked(n3)` to `false`.

### Flow C: Normal Turn-End Callback vs. Crash Takeover

A parent waking without a terminal `report` MUST distinguish two mutually exclusive callback paths before touching `vlv` state:

- **Normal turn-end callback (NOT a crash)**:
  1. Reconcile task state via `vlv --state <dir> next <parent>` (checking `own_open_asks` on the child's `active` direct-child row) or `vlv --state <dir> show <c>` (checking `data.asks` for any entry with `status == "open"`).
  2. If an open ask exists: keep the ask open, leave `c` `active`, and notify/escalate to `root` (`vlv --state <dir> tree --run <run_id>`). **Never** call `fail` on a normal turn-end waiting on an open ask (which would cancel the ask).
  3. **Parent-adjudication handoff**: Check for an **unadjudicated** parent-adjudication handoff note on `c` matching `c`'s current `attempt` (e.g., the latest non-superseded `breaker:<review_id>` note from [`patterns/review-loop.md`](patterns/review-loop.md) §4 whose recorded `attempt` equals `c.attempt` and has no matching `ruling:<review_id>` note citing its `breaker_note_id`). If one exists:
     1. Do **not** treat the turn end as a crash or missing-report failure.
     2. **Verify continuation path & eligibility BEFORE recording `ruling:<review_id>`**:
        - Confirm `c` has no live host unit and `own_open_asks(parent) == 0`.
        - **In-place session continuation** (§2): permitted for any `active` node (`has_children` `true` or `false`) when the host supports continuing the same session in place.
        - **Fresh unit dispatch (`vlv resume`)**: permitted ONLY when `c` satisfies [SKILL.md](SKILL.md) §6's Parent Re-Dispatch Rule (`c.has_children == true`, `c.resumable == true`, AND `c.just_unblocked || c.needs_attention`). *(On fresh-dispatch-only hosts, a childless node with no eligible handback path does not yield on a breaker note — see [patterns/review-loop.md](patterns/review-loop.md) §4.)*
        - If an eligibility gate is not yet met (e.g., `own_open_asks(parent) > 0`, or for fresh dispatch, `c` is not yet eligible under [SKILL.md](SKILL.md) §6's Parent Re-Dispatch Rule), leave the breaker unadjudicated (do NOT write `ruling:<review_id>` yet) and revisit it on the parent's next reconciliation once the gate clears.
     3. Once eligible, perform parent adjudication, persist `ruling:<review_id>` citing `breaker_note_id`, and immediately hand control back to `c` via in-place session continuation (§2) or fresh dispatch calling CAS `vlv --state <dir> --as <c> resume <c> --attempt <c.attempt>`.
     4. **Reuse on deferred fresh claim (`NOT_READY`)**: If a fresh unit's `resume` is later rejected with `NOT_READY` (for example, if `parent` opened its own ask before the claim ran), once [SKILL.md](SKILL.md) §6's Parent Re-Dispatch Rule again permits dispatch, re-dispatch `resume <c> --attempt <c.attempt>` reusing the existing `ruling:<review_id>` without recording a duplicate ruling. Once `c` has been continued/claimed, later clean turn-end callbacks no longer match that already-ruled `breaker_note_id` and proceed normally through the remaining Flow C branches.
  4. If `c` is a waiting container awaiting child callbacks: keep waiting and re-dispatch only per [SKILL.md](SKILL.md) §6's Parent Re-Dispatch Rule.
  5. If `c` is an `active` leaf (`has_children == false`) with zero open asks and no terminal `report`: check `just_unblocked` in `vlv --state <dir> next <parent>` first — if `just_unblocked == true` (because `root` already answered the ask before reconciliation), re-dispatch `c` per [SKILL.md](SKILL.md) §6's Parent Re-Dispatch Rule; otherwise treat the missing report as a worker protocol failure and surface it to `root` (e.g., via `vlv ask` from a non-`root` parent, or directly in `root` after inspecting `vlv show <c>`) rather than stranding `c`.
- **Host-confirmed abnormal exit or timeout (Crash Takeover)** — restricted **strictly** to process crashes, error terminations, or timeouts:
  - **Shared prerequisite (before touching `vlv` state or dispatching any replacement)**: Confirm in the host that the old unit `c` has actually terminated. If a timed-out or stuck unit is still live, stop/kill it first via §3's host primitive and confirm it has exited so two workers cannot edit the same workspace concurrently (`vlv fail` only updates task state and does not stop host processes).
  - **Leaf (or target in `pending | active` with zero `pending | active` descendants)**:
    1. After confirming the host unit for `c` has exited without a terminal `report`, mark `c` failed per [SKILL.md](SKILL.md) §6 using `--target-attempt <failed_attempt>` bound to the specific failed host execution (if the callback's originating attempt cannot be established, reconcile live host units and `show <c>` first so a late callback never fails a newer replacement attempt):
       `vlv --state <dir> fail <c> [--attempt <p_att>] --target-attempt <failed_attempt> --reason "host unit exited abnormally" --as <parent>`
    2. Reset `c` to `pending` (bumps `retry_count += 1` and `attempt += 1`):
       `vlv --state <dir> retry <c> [--attempt <p_att>] --reason "re-dispatch after host crash" --as <parent>`
    3. Read the new `attempt` from `vlv --state <dir> next <parent>` (`ready_to_start`) and dispatch a fresh unit calling `resume <c> --attempt <new_attempt>`.
  - **Crashed `active` nested container with live child work**:
    - Do **NOT** call `fail --cascade` + `retry` when you want to preserve live or completed descendant work.
    - After confirming the old container unit `c` has exited, read `c.attempt` from `vlv --state <dir> next <parent>` and dispatch a replacement unit calling CAS `vlv --state <dir> --as <c> resume <c> --attempt <c.attempt>`.
    - The replacement unit increments `c.attempt += 1` (blocking any zombie writes from the prior unit with `CONFLICT`), inspects `vlv next <c>`, and continues managing the existing subtree.

### Flow D: Safe Early Pruning (`cancel`)

1. **Stop host units first**: Terminate any live host units in the target subtree (using the host's stop/kill primitive from §3) so obsolete processes stop modifying files.
2. **Cancel in `vlv`**: Run `vlv --state <dir> cancel <target> [--attempt <a_att>] --reason "<why>" --as <ancestor>` (cascades `cancelled` to all non-terminal descendants and closes all subtree `open` asks).
3. **Handle `affected_dependents`**: Inspect `affected_dependents` in the `cancel` response (or `broken_dep` entries in `vlv next`'s `needs_action` bucket); use `amend --drop-after` / `--add-after` to rewire salvaged dependents, or `cancel` them too.

## 5. Standard Pointer & Recovery Snippets

### Dispatch Brief Forwarding

Do not hand-write custom dispatch templates: parents MUST forward `spawn`'s returned `data.brief` verbatim for the **initial dispatch** of a newly spawned `pending` child (once `vlv next` confirms it is `ready_to_start`). On re-dispatch after `retry`, unblock, or crash takeover, pass the child's verified current `attempt` from `vlv next` instead of replaying an earlier brief with a stale `--attempt`. Append at most one host-level wakeup line ONLY when the host execution primitive lacks native parent callbacks (per §2). If `data.brief` is `null` (an idempotent `--key` reuse of a child that has already left `pending`), reconcile the existing child via `vlv next` / `show` and skip dispatch.

### Compaction / Amnesia Recovery Bookmark

Retain this one-line bookmark across context compactions:

```text
[villv recovery] state_dir=<STATE_DIR> node_id=<NODE_ID> attempt=<ATTEMPT> contract_version=<CONTRACT_VERSION>
```

Recover via pure read-only inspection (never `resume` just to inspect):

- **Active worker or `root`**: `<SKILL_DIR>/bin/vlv --state <STATE_DIR> show <NODE_ID>`
- **Inspecting a known run**: `<SKILL_DIR>/bin/vlv --state <STATE_DIR> tree --run <RUN_ID>`
- **If `<NODE_ID>` / `<RUN_ID>` was lost (cold-restart recovery)**: `<SKILL_DIR>/bin/vlv --state <STATE_DIR> tree` (to locate active `run_id` / `root_node_id` / `open_asks`), then `show <NODE_ID>`.
