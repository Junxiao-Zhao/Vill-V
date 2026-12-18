# Vill-V Harness Adapters & Topology Rules

`villv` keeps [SKILL.md](SKILL.md) and `patterns/*.md` runtime-agnostic. Use [Quick Start](SKILL.md#1-quick-start--entry-routing)'s launcher (`--state <dir>`, `--as <actor>` except `init`) and `[villv recovery]`; see [Dispatch Brief Forwarding](SKILL.md#dispatch-brief-forwarding).

## 1. Topology Contract

- **Default `depth=1` Flat Planner (`init --max-depth 1`)**: `root` is sole `spawn` caller. For decomposition, `root` spawns a depth-1 planner (`spawn <root> --goal "..." --as <root>`, returning flat `node_id` and `brief`), which runs `report <planner> --file <plan.json>` (`"status":"done"`) or `--status done --summary "..."` (`--attempt`/`--contract-version`) and exits `done`. `root` reads `show <planner>` (flat `data.last_report`) and spawns depth-1 children (`--after <planner>` if needed).
- **Opt-in `depth>=2` Nesting Preconditions** (BOTH required; else `depth=1`):
  1. **Capacity yield**: Waiting containers end turn cleanly while `active` so descendants run without slot deadlock.
  2. **Deep-ask surfacing & parent re-scan**: Deep `ask`s never raise `needs_attention` on ancestors (`root` checks `tree --run <run_id>` `data.open_asks[]` using `ask_id`), **AND** branch completion or `root` `answer` triggers parents to re-run `next` (`just_unblocked`/`needs_attention` -> `resume`).
- **Node granularity**: Give work its own node when it needs independent acceptance, `--after` dependencies, independent recovery/retry, or distinct claim ownership; coordinate ordinary grouping inline in the parent/`root` without forcing extra nodes.

## 2. State/Host Boundary & Continuation Modes

`vlv` stores **zero host handles** (blind to processes, streams, external edits):

- **`vlv` owns**: SQLite WAL (`user_version=3`), DAG edges, `--attempt`/`--contract-version` CAS fences, `vlv next`.
- **Host owns**: launch, live IDs, exit confirmation, concurrency caps, kill/stop, filesystem/tool read isolation & sandbox, parent callbacks, live messaging (where supported).
- **Domain owns**: material preparation, anonymized input trimming, adoption criteria, and business ledgers.
- **Host info & cost accounting**: Reuse existing host state/info on callback checks; neither host completion counts nor `attempt` substitutes for actual usage/cost accounting.
- **Direct claim vs. script-held claim** (one owner per `--as <id>`, `--attempt`, `--contract-version`):
  - **Direct claim**: Worker claims via `resume` per [Dispatch Brief Forwarding](SKILL.md#dispatch-brief-forwarding) and runs `report` under existing write fences and user authorization.
  - **Script-held claim**: Domain script alone runs `resume`, verifies outputs, and runs `report`. Invoked workers/evaluators receive only permitted inputs and return artifacts—never pass `data.brief`, `--state`, claim commands, or unauthorized review history.
  - **Anonymization vs. isolation**: Domain scripts enforce **material scope/anonymization**; the **host runtime enforces read/sandbox isolation** (`vlv` note `scope` controls query visibility only, not identity isolation).
- **Equivalence & wakeup**: Subagents, top-level threads, and CLI sessions mix freely. **Native callback**: await wakeup. **No native callback**: agree in brief on proactive notify + optional low-frequency fallback.
- **5 continuation & recovery cases** (never copy `attempt` from `show` or `next` for writes):
  1. **Normal child callback (intact context)**: Start with `vlv next <self>` (no `show` re-read); verify `parent_id == <self>`, `parent_status == "active"`, host unit, and own `attempt == parent_attempt` (non-`root` stops writing on mismatch). Re-read on demand: `show <self>` if `parent_contract_version` changed; `note list` if `parent_latest_external_note_id` changed (query expected rulings by topic & breaker ID); `show <child>` + artifacts on child completion.
  2. **Compaction / cold recovery**: Retain `[villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>`. Recover read-only via `vlv show <id>` (`tree` if ID lost; `show --full` only when deep history/reports are needed), reset `latest_external_note_id`, and fetch required topics via `note list` (`show`/`resume` omit `content` even when `omitted_notes == 0`). Keep original `attempt` ONLY if the session still holds valid credentials matching `show` (and, if resuming from parent adjudication, after verifying target, `breaker`, and `ruling` per Case 3); if credentials are lost or mismatched, stop writing.
  3. **In-place continuation after parent adjudication**: `active` unit continues in the same session/thread, **keeps `attempt`**, and **never calls `resume`**. Read `ruling:<key>` via `vlv note list --node <self> --topic "ruling:<key>"` and verify **`breaker_note_id` AND target node** (`node_id` or `target_node_id`), even if `latest_external_note_id` is unchanged; run `show <self>` if `contract_version` bumped.
  4. **Parent-adjudicated handoff vs. crash takeover**: Separate parent-adjudicated same-node handoff (Flow C Branch 2b: confirmed exit, unchanged task identity, 0 open asks/blockers, mounted `ruling:<key>`) from crash takeover (Flow C Crash Takeover: `fail --target-attempt -> retry -> resume` for leaves, or replacement `resume` for crashed containers with `pending | active` descendants). New unit claims via CAS `vlv resume <c> --attempt <verified_attempt> --as <c>` and writes ONLY with returned `attempt` and `contract_version` (fetching notes via `note list`).
  5. **Human answer**: `root` records `vlv answer <ask_id> ... --as <root>` and continues directly without `resume`. Non-`root` nodes wait for `just_unblocked: true` -> parent CAS `resume <c> --attempt <c.attempt>`, matching the answer in `data.asks[]` by `ask_id` and asking `ask.attempt` (`answer` does not change `latest_external_note_id`).
- **Warm host thread on a fresh node**: Because `vlv` separates host threads from immutable terminal nodes, when a prior node is already terminal `done` and needs follow-up rework or refresh, the parent may `spawn` a fresh child node (`--after <done_node>`) and dispatch the new node's `data.brief` to the existing warm host thread (explicitly instructing it to claim via `resume` and report strictly under the new node ID, never writing as the terminal node).
- **Ledger reads on callback and recovery**. If acceptance needs only the current ledger, query its mount. If acceptance needs both ledgers and one explicit `vlv note list` response already contains both bodies, reuse them within this turn after matching each mount `node_id`, `scope`, `topic`, and expected `note_id`. Apply the same round, authorization, and disposition checks. For a missing record, query its mount if the first node cannot see it (e.g., a sibling's `subtree` note), raise `--limit` to `total_matching` if the page was truncated, or use `--include-superseded` for a required historical ID.
- **Proactive notification**: Routine info -> `vlv note add`; mandatory contract changes -> `vlv amend --contract` **first**. For material authorized mid-turn updates (where supported): (1) `vlv note add` **first** (`topic`, `note_id`), then (2) notify the live authorized unit with `node_id`, `topic`, `note_id`, and action. Delivery proves neither read nor halt (do NOT spawn a messaging task or call `resume`); to halt immediately, stop via host and confirm exit. Otherwise await callbacks; ordinary leaves do not poll.
- **Parent reconciliation**: Before dispatching from `next <parent>`, wait if live in host and check `parent_open_asks == 0` (DB-enforced on `spawn`/`resume`).

## 3. Harness Capability Matrix & Mappings

| Harness | Spawn Unit | `max-depth` | Native Callback | Stop / Kill | Human | Notes |
|:---|:---|:---:|:---|:---|:---|:---|
| **T3 Code** | `delegate_task` (`mode:"async"`; `isolation:"worktree"\|"shared"`) | `1` (`>=2` nested) | Auto wakeup on done/error/turn end (`waiting_for_children`) | `task_cancel` (`t3_thread_interrupt` for `t3_thread_launch`) | `root` | See T3 notes below. |
| **Claude Code** | `Agent` (`run_in_background:true`/fg) | `1` | Background notice / fg return | Host stop/interrupt | `root` | No subagent chat; `Agent` under `depth=1`. `SendMessage` (`to`) live reuse only. |
| **Codex CLI** | `spawn_agent` + `wait_agent` | `1` | `wait_agent` return | Host close/interrupt | `root` | Keep `max-depth 1` to avoid slot deadlock. |
| **Antigravity** | `invoke_subagent` | `1` (`>=2` if verified) | Auto message to parent | `manage_subagents` (`kill`/`kill_all`) | `root` | Async notify; never poll; end turn on `open_asks`. |

*T3 Code operational notes*:
1. Call `orchestrator_capabilities` once per thread before the first `delegate_task`; rely on native async callbacks (never poll `task_status`).
2. **Same-project delegation**: Native subagents use host-native wait/stop tools. `delegate_task(mode:"async", isolation:"worktree"|"shared")` uses T3 callbacks (`waiting_for_children`), stops via `task_cancel(taskId)` (never `t3_thread_interrupt` on `childThreadId`), and supports `target.environmentId` for linked remotes.
3. **Base `HEAD` & branch**: `isolation:"worktree"` branches from target `HEAD` on an auto-named branch; ensure clean base commit first, then `git checkout -b <branch>`.
4. **Nested (`depth>=2`)**: Brief MUST authorize `orchestrator_capabilities` once and nested `delegate_task(mode:"async", isolation:"shared")` in same worktree.
5. **In-place continuation & warm-thread reuse**: Continue the same logical node on a finished `childThreadId` in the same worktree/branch via `t3_thread_send(mode:"auto")` only for authorized in-place continuation (e.g., post-adjudication/rebase while `active`; keeps `attempt`, refreshes via `show`/`note list` per §2; fresh review rounds still use new `delegate_task`), or reuse a finished `childThreadId` for a **new** `vlv` refresh/follow-up node per §2 (forwarding the new node's `data.brief` so it claims strictly under the new node ID). Live notices apply only to running authorized units; otherwise await callbacks.
6. **Cross-project (`t3_thread_launch`) & remote (`t3_thread_handoff`)**: Local cross-project delegation CANNOT swap only `target.projectId` on `delegate_task`, and `create_threads` inherits workspace. Use `t3_thread_launch` ONLY when user-authorized for an independent top-level thread (specify target project, workspace, `workspaceStrategy` e.g. `baseRef`/`startFromOrigin`/`repositories`, proactive `t3_thread_send` notify, optional low-frequency `schedule_task`; stop via `t3_thread_interrupt`). Move/continue current thread on a linked remote via `t3_thread_handoff`.

*Cross-harness rules*: `--as <actor>` on writes (except `init`); answer asks in `root` (`answer <ask_id> ... --as <root_id>`). **Direct-claim Reviewer / Judge sandbox**: Direct-claim reviewers/judges run `vlv resume`, `vlv note list`, and `vlv report` and write a single-body persistent report outside temporary worktrees, so sandboxes MUST allow writes to `--state <dir>` AND the assigned persistent report path while keeping the reviewed target read-only. For **script-held blind evaluators**, follow [§2](#2-statehost-boundary--continuation-modes) (no `--state <dir>` access or claim commands; allow reading only permitted/anonymized inputs and writing the designated output artifact).

## 4. Concrete Flows

### Flow A: Flat Plan-then-Execute

1. `root` (`n1`): `init --goal "<goal>" --max-depth 1`, `spawn n1 --goal "..." --as n1` -> `node_id` (`n2`) and `brief`; dispatch `resume n2 --attempt 0 --as n2`.
2. `n2` writes long plan to persistent path, writes `report.json` (`summary` + persistent path in `outputs`), runs `report n2 --file report.json --attempt 1 --contract-version 1 --as n2` (`"status":"done"`).
3. `root` reads `show n2` (`data.last_report`) + artifact, spawns `n3`, `n4`, ... (`--after n2` if needed), checks `next n1`, and dispatches.

### Flow B: Nested Container & Deep-Ask Unblock

1. `root` (`n1`) spawns `n2` (`max_depth>=2`) -> `resume n2 --attempt 0`; `n2` spawns `n3` -> `resume n3 --attempt 0`, ends turn (`active`).
2. `n3` calls `ask n3 --attempt 1 --question "..." --as n3` (taking `<ask_id>` from `data.ask_id`, e.g. `ask1`), stays `active`, ends turn (`init --notify` if set). `next n2`: `n3` shows `own_open_asks:1`, `just_unblocked:false`, `needs_attention:false`; `n2.needs_attention` is `false`.
3. `root` checks `tree --run <run_id>`, surfaces `<ask_id>` (`data.open_asks[]`: `ask_id`, `node_id`, `attempt`), ends turn if idle. Human answers; `root` runs `answer <ask_id> --text "..." --as n1` (unchanged `latest_external_note_id`). When `own_blockers_empty(n3)` holds, `just_unblocked(n3)=true` raises `needs_attention:true` on `n2`.
4. `root` (`next n1`: `n2` `needs_attention:true`, not live) -> `resume n2 --attempt <n2.attempt>`. `n2` (`next n2`: `n3` `just_unblocked:true`, `parent_open_asks==0`, not live) -> `resume n3 --attempt 1` (returns `data.attempt=2`, `<ask_id>` in `data.asks[]` with `status:"answered"` and `ask.attempt=1`, resetting `just_unblocked`). Match `<ask_id>` by `ask_id` and asking `attempt` `1`, not `data.attempt`.

### Flow C: Normal Turn-End Callback, Parent-Adjudication Handoff & Crash Takeover

On wake without terminal `report`, verify host callback unit identity & target attempt, then separate normal turn-end vs crash before mutating `vlv`:

**Normal turn-end callback (NOT a crash):**
1. **Open asks first**: Check `next <parent>` (`active[]` `own_open_asks` / `subtree_open_asks`) or `show <c>` (`data.asks[]` `status=="open"`). If open: keep `c` `active`, escalate to `root` (`tree --run <run_id>`), **never** `fail` (cancels asks).
2. **Parent-adjudication handoff**: Check for an open `breaker:<key>` on `c` via `vlv note list --node <c> --scope subtree --topic "breaker:<key>"` (descendant `subtree` notes do NOT change `parent_latest_external_note_id`, and `show` returns `NoteIndex` without `content`; match `"attempt"==c.attempt` where either no `ruling:<key>` cites its `note_id` as `breaker_note_id`, OR an existing `ruling:<key>` for this target and `attempt` has not yet been executed because an earlier Branch 2b `resume` returned `NOT_READY`; review rules: [patterns/review-loop.md](patterns/review-loop.md#6-parent-adjudication--human-escalation)). Never treat as crash/missing report.
   - **Verify pre-mount eligibility BEFORE writing `ruling:<key>`** (`c` not live, `parent_open_asks==0`):
     - **Branch 2a — In-place continuation**: Any `active` node (`has_children` `true`/`false`) on hosts supporting §2 in-place mode. Write `ruling:<key>` citing `breaker_note_id`, continue session; worker keeps `attempt` (never calls `resume`), reads `ruling:<key>` via `note list` & verifies `breaker_note_id` + target node even if `latest_external_note_id` is unchanged, and runs `show <c>` if `contract_version` bumped.
     - **Branch 2b — Parent-adjudicated same-node handoff (`vlv resume`)**: Eligible for **both** containers (`has_children==true`) and childless `active` nodes (`has_children==false`) ONLY when ALL 4 pre-mount checks hold: (1) old host unit is **confirmed exited** (never launch while live/unknown); (2) **task identity is unchanged**; (3) `parent_open_asks==0` and node `c` has **0 open asks or blockers** (open ask returns `NOT_READY`); (4) parent verified `c`'s target identity, prior `attempt`, and matching `breaker:<key>`. Once eligible, mount `ruling:<key>` per the canonical mount rule below (or verify and reuse the existing `ruling:<key>` after a prior `NOT_READY`), then dispatch CAS `resume <c> --attempt <verified_attempt> --as <c>` once: `attempt` increments to `attempt+1`, `retry_count` is unchanged, and CLI warns `RECLAIMED_ACTIVE_NODE` when neither `just_unblocked` nor `needs_attention` is set. While `c` remains `active` at the new `attempt`, stale `resume`/late `report` fail with `CONFLICT` (`expected_attempt`); once terminal (`done`/`cancelled`), late writes fail with `INVALID_STATUS`. New unit verifies `ruling:<key>` against prior execution and writes ONLY with returned `attempt`/`contract_version`. **Forbidden**: dispatching on `resumable==true` alone, ordinary-wait takeover, or bypassing `max_retries`/masking crashes.
     - **Branch 2c — Explicit node replacement / split (`cancel -> spawn -> amend`)**: When replacing/splitting the task (`note add` rejects `subtree` on `cancelled`), run in exact order: (1) confirm exit & `parent_open_asks==0`; (2) **write `ruling:<key>` FIRST** while `c` is `active`; (3) `cancel <c>` (Flow D), saving `affected_dependents`; (4) `spawn` replacement(s) with adjudicated scope (pass old node ID/`note_id`s in `inputs` if prior subtree notes are needed); (5) rewire `affected_dependents` in **one atomic `amend --drop-after <OLD> --add-after <NEW>`** (or `--drop-after`/`cancel`). *(In `review-loop`, nodes without authorized handback/handoff do not yield on breakers.)*
     - **Transient gate unmet**: If `parent_open_asks>0` or any pre-mount check above is unmet, write no `ruling:<key>` yet; revisit next reconciliation.
   - **Canonical `ruling:<key>` mount rule**: `actor==root` mounts `--scope subtree` on `c` (`--topic "ruling:<key>"`, citing `"breaker_note_id"` and prior `"attempt"` on handoff). Non-`root` parent mounts `--scope subtree` on `parent` (`actor==target`; `c` inherits via ancestor lookup) with `"target_node_id":"<c>"`, `"breaker_note_id"`, and prior `"attempt"` on handoff.
   - **Deferred claim reuse (`NOT_READY`)**: If Branch 2b's `resume` returns `NOT_READY` (e.g., parent opened an ask), keep that `(target, attempt)` pending under step 2; once blockers clear, verify the existing `ruling:<key>` and re-dispatch `resume <c> --attempt <c.attempt>` reusing it. Confirm execution from host callbacks and claim progress; once `c` continues/claims/is replaced, later wakes skip that ruled `breaker_note_id` to steps 3–4.
3. **Waiting container**: Await child callbacks; re-dispatch per [Parent Re-Dispatch Rule](SKILL.md#parent-re-dispatch-rule).
4. **Active leaf (`has_children==false`, 0 open asks, no unadjudicated `breaker:<key>` matching `c.attempt`, no report)**: Check `just_unblocked` in `next <parent>` first (re-dispatch if `true`); else escalate failure to `root` (`ask` or `show <c>` in `root`).

**Host-confirmed abnormal exit / timeout (Crash Takeover)** — strictly for crashes, errors, or timeouts:
- **Prerequisite**: Confirm old unit `c` exited (kill via §3 if live; `vlv fail` stops nothing).
- **Target vs. actor attempt fences**: `fail --target-attempt <failed_attempt>` fences the **target** attempt (`CONFLICT` `expected_target_attempt` -> discard stale callback); `--attempt` on `cancel`/`retry`/`amend` fences the **actor** only.
- **Leaf (`pending | active`, zero `pending | active` descendants)**:
  1. `fail <c> [--attempt <p_att>] --target-attempt <failed_attempt> --reason "..." --as <parent>` (bind `--target-attempt` to failed run; reconcile live units + `show <c>` if uncertain).
  2. `retry <c> [--attempt <p_att>] --reason "..." --as <parent>` (`retry_count+=1`, `attempt+=1`).
  3. Read new `attempt` from `next <parent>` (`ready_to_start[]`), dispatch `resume <c> --attempt <new_attempt>`.
- **Crashed `active` container with `pending | active` descendants** (live units, unclaimed `pending`, or ask-waiting `active`): Do **NOT** `fail` (`ACTIVE_DESCENDANTS` unless `--cascade` discards work). Confirm old unit exited, read `c.attempt` in `next <parent>`, dispatch CAS `resume <c> --attempt <c.attempt> --as <c>` (`attempt+=1`, fences zombies with `CONFLICT` `expected_attempt`), inspect `next <c>`.

### Flow D: Safe Early Pruning

1. **Stop host units first**: Kill live units in subtree via §3 and confirm exit.
2. **Cancel in `vlv`**: `cancel <target> [--attempt <a_att>] --reason "..." --as <ancestor>` (`--attempt` fences actor only; cascades `cancelled`, closes subtree `open` asks, returns `cancelled_nodes`, `cancelled_asks`, `affected_dependents`).
3. **Handle `affected_dependents`**: Check `affected_dependents` (`broken_dep` in `next`'s `needs_action[]`, with `unsatisfied_deps`); `amend --drop-after`/`--add-after` to rewire salvaged dependents, or `cancel` them.
