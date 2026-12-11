---
name: villv
description: Hierarchical multi-agent orchestration meta-skill using the vlv CLI (14 commands, 5 pure task states) for durable resumable node trees, dependency DAGs, CAS attempt write fences, shared notes, and root-only human escalation.
---

# Vill-V — Hierarchical Multi-Agent Orchestration Kernel

`villv` separates durable task orchestration state (`vlv` CLI, SQLite WAL) from execution units (host harness threads and workers). All task states, DAG dependencies, versioned contracts, structured reports, shared notes, blocking human asks, CAS `attempt` fences, and hard budget caps live in `vlv`; agents make decisions and drive the host harness.

## 1. CLI Version, Launcher & Environment

- **Required `vlv` CLI version**: `>=0.1.0, <0.2.0` (`0.1.0-*` pre-releases are rejected).
- **Mandatory invocation**: Run EVERY `vlv ...` command in this skill and in `patterns/*.md` through the loaded skill directory's platform launcher, passing `--state <dir>` explicitly (`VLV_STATE` is fallback only):
  - **POSIX**: `<SKILL_DIR>/bin/vlv --state <dir> <command> ...`
  - **Windows (PowerShell 7.3+ / `pwsh`)**: `<SKILL_DIR>/bin/vlv.ps1 --state <dir> <command> ...`
- Throughout this document and `patterns/*.md`, `vlv ...` is shorthand for the platform launcher invocation above.
- **Environment variables**:
  - `VLV_LAUNCHER`: Automatically exported by `<SKILL_DIR>/bin/vlv` and `<SKILL_DIR>/bin/vlv.ps1` with the launcher's canonical absolute path.
  - `VLV_STATE`: Fallback state directory when `--state` is omitted (dispatch briefs MUST still pass `--state <dir>` explicitly).
  - `VLV_BIN`: Explicit override path to the `vlv` binary (must satisfy `>=0.1.0, <0.2.0` and not be a `0.1.0-*` pre-release; set an absolute path when dispatching child units across working directories).
  - `VLV_NOTIFY`: Global default notification command run on `vlv ask` (overridden per run by `init --notify <cmd>`). Read in the **asking worker's environment** — pass `init --notify <cmd>` at run creation if the host strips custom env vars from child workers.
- **Explicit actor flag**: Every write command except `init` MUST pass `--as <actor>` explicitly (no actor environment variable exists). Human answers and decisions are recorded exclusively by `root` using `--as <root_node_id>`.

## 2. Pure Task State Machine & State/Host Boundary

- **Task state vs. host responsibility**:
  - **`vlv` owns pure task state (SQLite WAL, `user_version = 2`)**: node tree, DAG edges, versioned contracts, reports, shared `notes`, blocking `asks`, per-turn CAS `attempt` fences, and budget enforcement.
  - **Host harness owns execution-unit state**: launching workers/threads, host handles/IDs, liveness (actively executing vs. ended turn), concurrency caps, forceful termination of live units, external file isolation, and parent callbacks/wakeup on completion or failure.
  - `vlv` stores **zero host handles**. Stale callbacks and duplicate claims are blocked in SQLite via `--attempt` CAS fences; `vlv next` reports objective task state that the parent reconciles against the host's live child list (see [adapters.md](adapters.md)).
  - **Execution-unit equivalence & wakeup rule**: To `vlv`, every node is an identical logical task whether run by a subagent worker, an independent top-level thread, or a standalone CLI session, and they may be mixed freely in the same tree. Whether a dispatch brief needs an explicit wakeup convention depends solely on the host primitive: units with native parent callbacks need none, whereas units without native callbacks require a brief-agreed host wakeup convention and optional low-frequency fallback (see [adapters.md](adapters.md) §2).
- **5 pure task states**:
  - `pending`: Created, not yet claimed (guaranteed to have zero `pending | active` descendants).
  - `active`: In progress — whether the agent is actively executing, waiting on child callbacks, or ended its turn waiting on an `open` ask.
  - `done`: Completed (terminal).
  - `failed`: Failed (recoverable: a strict ancestor can `retry` back to `pending`, or a `failed` `root` can self-`retry` back to `active`).
  - `cancelled`: Discarded (terminal).

```text
pending ──(resume --attempt <expected>)──▶ active ──▶ done | cancelled   [Terminal]
   ▲                                          │
   │ (ancestor retry: attempt += 1)           ▼
   └─────────────────────────────────────── failed                       [Recoverable; failed root retries to active]
```

All `ask`s are blocking gates persisted in the `asks` table; creating an `ask` does NOT change the node's `status` (it stays `active`).

## 3. Entry Routing & Context Recovery

Select your entry command strictly by what you received:

1. **Dispatched non-`root` worker (node ID and expected `attempt` present in brief)**:
   - First command MUST be:
     ```sh
     vlv --state <dir> --as <id> resume <id> --attempt <expected>
     ```
   - **NEVER call `init`.**
2. **Compaction / amnesia recovery**:
   - Compaction summaries MUST retain:
     ```text
     [villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>
     ```
   - An **already-`active` worker** and **`root`** recover via **pure read-only** `show`:
     ```sh
     vlv --state <dir> show <id>
     ```
     **NEVER call `resume` just to inspect state** (`resume` is forbidden on `root`, bumps `attempt`, and emits `warning: RECLAIMED_ACTIVE_NODE` on an active non-`root` node unless `just_unblocked || needs_attention`).
   - **Attempt ownership on recovery**: A non-`root` worker MUST write ONLY using the `attempt` returned by its own successful `resume` (retained in `[villv recovery]`). **NEVER copy a newer `attempt` from `show` for writes**: if your retained `attempt` is lost or differs from `show`'s `attempt` (meaning another unit reclaimed the node), end your turn immediately without writing and let the parent handle recovery.
   - If `<id>` was lost during compaction (cold-restart identity recovery), run pure read-only `vlv --state <dir> tree` (or `tree --all`) to inspect active runs (`run_id`, `root_node_id`, `workspace`) and `open_asks`, then run `vlv --state <dir> show <id>`. When `run_id` is already known, prefer `vlv --state <dir> tree --run <run_id>` (or `tree --node <root_id>`).
   - **NEVER call `init`.**
   - **Recovery payloads (`resume` and `show`)**:
     - `resume <id> --attempt <expected> [--notes-limit <n>] --as <id>` (default `--notes-limit 10`) returns the new `attempt`, `contract_version`, `retry_count`, `contract`, `last_report` (with `last_report_attempt`), all own answered `asks`, applicable `notes`, `omitted_notes`, direct children report summaries, and `recent_events`.
     - `show <id> [--notes-limit <n>]` (default `--notes-limit 10`) returns the full read-only node state: `contract`, `status`, `attempt`, `retry_count`, `contract_version`, full `last_report` (with `last_report_attempt`), `deps`, all own `asks` (untruncated), applicable `notes`, `omitted_notes`, non-`cancelled` subtree Q&A summary, and recent `events`.
     - **Truncated notes (`omitted_notes > 0` / `NOTES_TRUNCATED`)**: Whenever `resume` or `show` reports `omitted_notes > 0` (emitting warning `NOTES_TRUNCATED`), follow §7's `note list --node <id>` recovery procedure.
     - **Distinguishing prior vs. current reports**: Compare `last_report_attempt` against your current `attempt`. When `last_report_attempt < attempt` (for example after `retry` or reclaim), `last_report` is historical context from an earlier attempt rather than a report submitted by the current turn.
3. **Fresh `root` launch (user starts directly with no node ID)**:
   - Choose `--max-depth` from the topology contract in [adapters.md](adapters.md) §1 — default to `--max-depth 1` on flat hosts (omit or raise `--max-depth` only when the active harness satisfies both `depth >= 2` nesting preconditions):
     ```sh
     vlv --state <dir> init --goal "<goal>" --max-depth 1 [--workspace <dir>] [--max-children <n>] [--max-retries <n>] [--notify <cmd>] [--new-run] [--contract <file|->]
     ```
   - Creates the run (`runs.max_depth` fixed from `--max-depth` if provided) and `root` node (`status = active`, `attempt = 1`, `contract_version = 1`).
   - Without `--new-run`, `init` rejects with `ACTIVE_RUN_EXISTS` (exit `3`) if **any** active run already exists in the database (`root.status NOT IN ('done', 'cancelled')`). Inspect the existing run with `tree` / `show`; pass `--new-run` ONLY when explicitly starting an additional run.

## 4. Minimal 5-Field Contract, Budgets, `amend` & Reports

### Contract & `spawn`

`Contract` has exactly **5 fields**:

| Field | Type / Default | Purpose |
| :--- | :--- | :--- |
| `goal` | `string` (required) | Target outcome to achieve |
| `scope` | `string` (default `""`) | Plain-text scope boundaries |
| `acceptance` | `string` (default `""`) | Concrete verification criteria |
| `budget` | `BudgetSpec` | Enforced limits: `max_depth`, `max_children`, `max_retries` (each `u32 \| null`) |
| `inputs` | `Vec<Value>` (default `[]`) | References to artifacts, files, or notes |

Submit a child contract via `--contract <file|->` (JSON file or `-` stdin) or inline `--goal "<text>" [--scope "<text>"] [--acceptance "<text>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]`:

```sh
vlv --state <dir> spawn <parent> [--attempt <n>] \
  (--contract <file|-> | --goal "<text>" [--scope "<text>"] [--acceptance "<text>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]) \
  [--after <dep_id>]... [--key <idem>] --as <parent>
```

- Callable ONLY by an `active` parent with `own_open_asks(parent) == 0` (`root` omits `--attempt`; non-`root` MUST pass `--attempt <n>`).
- `--after <id>` is repeatable single-value (e.g., `--after n2 --after n3`); all dependencies must be in the same run, non-`cancelled`, and acyclic (`DEPENDENCY_CYCLE`, exit `3`, on cycles).
- `--key <idem>` enforces idempotency among non-`cancelled` children of the same parent (`CONFLICT`, exit `5`, on contract fingerprint mismatch).
- Child starts `pending` with `attempt = 0`, `contract_version = 1`; `spawn` returns `data.brief` containing `--attempt 0`.

### Enforced Budget Keys

| Budget Key | Enforcement |
| :--- | :--- |
| `max_depth` | `child.depth <= min(a.depth + a.budget.max_depth)` across ancestors `a`, AND `<= runs.max_depth` if set (`BUDGET_EXCEEDED`, exit `3`). |
| `max_children` | Non-`cancelled` direct children of parent `< min(a.budget.max_children)` across ancestors including parent (`BUDGET_EXCEEDED`, exit `3`). |
| `max_retries` | Before incrementing on `retry`, requires `retry_count < min(a.budget.max_retries)` across ancestors including target (`BUDGET_EXCEEDED`, exit `3`). |

### Contract & Dependency Amendments (`amend`)

```sh
vlv --state <dir> amend <target> [--attempt <n>] \
  [--contract <file|->] [--expected-contract-version <v>] \
  [--drop-after <id>]... [--add-after <id>]... --as <actor>
```

- **Authorization**: `actor == target.parent_id || actor == run.root_node_id` (passed via `--as <actor>`, plus actor write fence).
- Requires at least one of `--contract`, `--drop-after`, or `--add-after`.
- `--contract` is allowed on `pending | active | failed` targets; **whenever `--contract` is passed**, `contract_version += 1` and the contract snapshot is recorded in `events`. Pass `--expected-contract-version <v>` as an optimistic lock (returns `CONFLICT`, exit `5`, if `target.contract_version` changed concurrently).
- `--drop-after` and `--add-after` (both idempotent; `--add-after` requires same run, non-self-loop, non-`cancelled`) are allowed ONLY on `pending | failed` targets, run in order drop → add → dependency cycle check (`DEPENDENCY_CYCLE`, exit `3`), and log `deps_amended` **without** bumping `contract_version`.
- If `runs.max_depth == Some(M)`, `amend` rejects setting `root`'s `max_depth` to `null` or setting `target` such that `target.depth + new_max_depth > M` (`BUDGET_EXCEEDED`, exit `3`).

### `ReportPayload` & `report`

`ReportPayload` contains: `status` (`"done" | "failed"` only), `summary` (`string`), `outputs` (`Vec<Value>`, inline via repeatable `--output <str>`), and optional `escalations`, `followups`, `score`.

Submit via **either** form:
- **File or stdin (`--file <path|->`)**:
  ```sh
  vlv --state <dir> report <self> --file <path|-> [--attempt <n>] [--contract-version <v>] --as <self>
  ```
- **Inline**:
  ```sh
  vlv --state <dir> report <self> \
    --status <done|failed> --summary "<text>" [--output <str>]... \
    [--attempt <n>] [--contract-version <v>] --as <self>
  ```

Fence & completion rules for `report`:
- **Non-`root` `report done`**: MUST pass `--attempt <n>` AND `--contract-version <v>` (missing → `USAGE_ERROR` exit `2`; mismatch → `CONFLICT` exit `5`). Pass the `contract_version` your work actually fulfilled; if `report done` returns `CONFLICT` after an `amend`, inspect the updated contract via `show`, verify or update your work against the amended criteria, and only then re-report with the new `contract_version`. Rejected if `own_open_asks > 0` (`NOT_READY`, exit `3`) or if subtree has any open ask or `pending | active | failed` descendant (`NOT_READY` / `ACTIVE_DESCENDANTS`, exit `3`).
- **Non-`root` `report failed`**: MUST pass `--attempt <n>` (does **not** check `--contract-version`). Permitted even when `own_open_asks > 0`; rejected if subtree has any `pending | active` descendant (`ACTIVE_DESCENDANTS`, exit `3`). Automatically cancels the node's own `open` asks.
- **`root`**: `--attempt` is optional (validated if explicitly passed) and `--contract-version` is not required on `report done`. Same subtree open-ask and descendant rules apply.
- **Dedicated container vs. inline coordinator lifecycle**: Whole-node gates (`can_report_done: true`, `report done`, and `report failed`) apply ONLY when closing the reporting node itself:
  - **Dedicated container (or `root` closing the entire run)**: Verify `can_report_done: true` in `vlv next` before calling `report done`; on terminal failure, settle `pending | active` descendants or stop any live host units and confirm they have exited before calling `vlv cancel` (see [adapters.md](adapters.md) Flow D), then call `report failed` (and let the active parent escalate via `vlv ask`).
  - **Inline coordinator (`root` or any longer-lived parent hosting a pattern alongside other stages)**: Do NOT wait on whole-parent `can_report_done` (which stays `false` while sibling/downstream stages remain `pending`) and do NOT call `report done` or `report failed` on the enclosing parent. Converge only the pattern's own children, keep the enclosing parent `active`, hand the outcome (or `vlv ask` while `active` on zero qualifiers) back to the enclosing workflow, and record intermediate state via `vlv note add` if needed.
- Both forms persist `last_report_json` and `last_report_attempt = node.attempt`.

## 5. Actor Admission, Write Fence & Open-Ask Gates

Every write command enforces these 6 axioms inside SQLite transactions:

1. **Mandatory `--as <actor>` & same-run admission**: Every write command except `init` requires `--as <actor>` and `actor.run_id == target.run_id`.
2. **`done | cancelled`**: Terminal actors reject all write commands (`INVALID_STATUS`, exit `3`). *(Only `root` may call `note add <mount> --supersedes <old_id>` against a `done | cancelled` mount node when superseding an existing `run`-scoped note; see §7.)*
3. **`pending` (non-`root`)**: Allows ONLY `resume <self> --attempt <expected> --as <self>`; all other writes return `INVALID_STATUS` (exit `3`).
4. **`failed`**: Non-`root` `failed` actors reject all writes; a `failed` `root` allows ONLY `retry <root> --as <root>` and `cancel <root> --as <root>`.
5. **Unified write fence**: Outside `init` and `resume`, non-`root` writes require `actor.status == active` AND mandatory `--attempt <n>` (missing → `USAGE_ERROR` exit `2`; mismatch with `actor.attempt` → `CONFLICT` exit `5`). `root` may omit `--attempt` (if passed, it is validated against `root.attempt`). Separately, `resume` (non-`root` only) enforces its own mandatory CAS `--attempt <expected>` (missing → `USAGE_ERROR` exit `2`; mismatch → `CONFLICT` exit `5`; on match, increments `attempt += 1`).
6. **Open-ask write gates**:
   - **General non-`root` gate**: When `own_open_asks(actor) > 0`, a non-`root` actor may execute ONLY `ask` (follow-up question), `note add <self>`, or `report <self> --status failed`. All other writes (`spawn`, `amend`, `fail`, `retry`, `cancel`, `report done`) fail with `NOT_READY` (exit `3`) and `details.open_ask_ids`.
   - **`root` self-unblock**: `root` is NOT blocked from calling `answer` on its own `open` ask (or `note add` / `cancel` / etc. as allowed by state rules), preventing self-deadlock.
   - **Parent open-ask gate on `spawn` & `resume` (applies to ALL parents including `root`)**: `spawn` requires `parent.status == active && own_open_asks(parent) == 0`; `resume` requires `parent.status == active && own_open_asks(parent) == 0 && own_blockers_empty(node)`. Parents must answer/clear their own open asks before spawning or dispatching `resume`.

## 6. Scheduling Truth (`vlv next`), 4 Buckets & Recovery

### `vlv next [<P>] [--explain]`

`vlv next` is the single scheduling source of truth. In one read-only transaction it evaluates subtree predicates bottom-up and returns only the **direct children** (`parent_id == P`) of `<P>` (`--explain` traces deep and cross-subtree blocking chains with `in_subtree: bool` on each chain step, and `explain` is always included even when `parent_status != active`):

- **Omitting `<P>`**: `0` active runs → empty; `1` active run → defaults to its `root`; `>= 2` active runs → `AMBIGUOUS_ACTIVE_RUN` (exit `3`, listing `candidate_roots`).
- **When `P.status != active`**: returns empty buckets.
- **Top-level fields**: `parent_id`, `parent_status`, `parent_open_asks`, and `can_report_done: bool` (`true` iff `P.status == active`, `0` open asks across the entire subtree, and zero `pending | active | failed` descendants; when `parent_open_asks > 0` withholds `ready_to_start` children, `next` emits warning `PARENT_OPEN_ASKS_BLOCKING`). **Never infer completion merely from empty scheduling buckets.**

### Pure Predicates & 4 Orthogonal Buckets

- **`just_unblocked(x)`**: `x.status == active && own_blockers_empty(x)` and `EXISTS` an `answered` ask with `(node_id = x.id, attempt = x.attempt)`. Automatically resets to `false` when `resume x` increments `x.attempt += 1`.
- **`needs_attention(x)`** (recursive bottom-up over direct children `ch` of `x`): `true` iff **`own_blockers_empty(x)`** AND `x` has direct children with at least one of:
  1. `∃ ch` in `ready_to_start` (`pending && own_blockers_empty(ch)`),
  2. `∃ ch` in `failed` or `broken_dep` (`pending && has_cancelled_dep(ch)`),
  3. `∃ ch`: `ch.status == active && (just_unblocked(ch) || needs_attention(ch))`, or
  4. `∀ ch`: `ch.status IN ('done', 'cancelled')` (all children settled, awaiting `x` to converge and report).
  Gating `needs_attention(x)` by `own_blockers_empty(x)` prevents upward false alarms while a container itself has an open ask or unmet `--after` dependency. Unlike `just_unblocked(x)`, `needs_attention(x)` is derived directly from those four child clauses and is **not** cleared merely by `resume x` advancing `x.attempt`.

| Bucket | Condition & Fields |
| :--- | :--- |
| `ready_to_start` | `c.status == pending && own_blockers_empty(c)` while `parent_open_asks == 0`; includes `attempt` (`0` initially or bumped `attempt` after `retry`) for `resume <c> --attempt <attempt>`. |
| `active` | All `c.status == active` direct children with `attempt`, `contract_version`, `has_children`, `own_open_asks`, `subtree_open_asks`, `resumable` (`own_blockers_empty(c)`), `just_unblocked`, `needs_attention`. |
| `needs_action` | `failed` (`c.status == failed`) and `broken_dep` (`c.status == pending && has_cancelled_dep(c)`). |
| `waiting_deps` | `c.status == pending && !own_blockers_empty(c) && !has_cancelled_dep(c)` (waiting on active upstream dependencies). |

### Parent Re-Dispatch Rule

Combine the host's live child list with `vlv next` on every parent turn:
1. If child `c` still has a live execution unit in the host → keep waiting for the host's native callback.
2. If the host callback has ended (no live unit for `c`), `c.resumable == true`, AND `own_open_asks(parent) == 0`:
   - `c.has_children == true`: dispatch `vlv --state <dir> --as <c> resume <c> --attempt <c.attempt>` ONLY when `c.just_unblocked || c.needs_attention` (or unhandled child report / confirmed container crash takeover).
   - `c.has_children == false`: dispatch `vlv --state <dir> --as <c> resume <c> --attempt <c.attempt>` ONLY when `c.just_unblocked` (or confirmed crash recovery).

### Dispatch Brief Forwarding

Do not hand-write custom dispatch templates: forward `spawn`'s returned `data.brief` verbatim for the **initial dispatch** of a newly spawned `pending` child (once `vlv next` confirms it is `ready_to_start`). On re-dispatch (after `retry`, unblock, or crash takeover), pass the child's verified current `attempt` from `vlv next` per the Parent Re-Dispatch Rule above rather than replaying an earlier brief with a stale `--attempt`. Append at most one host-level wakeup line ONLY when the host execution primitive lacks native parent callbacks (see [adapters.md](adapters.md)). If `data.brief` is `null` (an idempotent `--key` reuse of a child that has already left `pending`, emitted with warning `IDEMPOTENT_REUSE_NON_PENDING`), reconcile the existing child via `vlv next` / `show` and skip dispatch.

### Crash, Stale & Dependency Recovery (`fail`, `retry`, `cancel`, `amend`)

- **Mark lost/crashed child `failed` (`fail`)**:
  `vlv --state <dir> fail <target> [--attempt <actor_attempt>] [--target-attempt <n>] [--cascade] [--reason "<text>"] --as <ancestor>`
  - Strict ancestor marks a `pending | active` non-`root` descendant `failed` and cancels `target`'s own `open` asks.
  - Pass `--target-attempt <failed_attempt>` using the **attempt bound to the specific failed host execution** (NOT re-read blindly from the current `vlv next` row), so a late callback from an older attempt returns `CONFLICT` (exit `5`) instead of failing a newer replacement attempt. If a callback's originating attempt cannot be established, reconcile live host units and `show <target>` before deciding whether to call `fail`.
  - If `target` has `pending | active` descendants and `--cascade` is omitted → rejects with `ACTIVE_DESCENDANTS` (exit `3`). With `--cascade`, cancels all `pending | active | failed` strict descendants, closes their `open` asks, and returns changed nodes + cross-subtree `affected_dependents`.
- **Retry failed node (`retry`)**:
  `vlv --state <dir> retry <target> [--attempt <actor_attempt>] [--reason "<text>"] --as <actor>`
  - Strict ancestor resets `failed` non-`root` → `pending` (or `failed` `root` self-retries `failed` → `active`).
  - Verifies `retry_count < min(ancestors_including_self.budget.max_retries)`, increments `retry_count += 1` AND **`attempt += 1`** (invalidating late callbacks from earlier attempts; `attempt` never resets to `0`), checks all strict ancestors are `active`, and re-checks the dependency graph for cycles (`DEPENDENCY_CYCLE`, exit `3`).
- **Prune subtree (`cancel`)**:
  `vlv --state <dir> cancel <target> [--attempt <actor_attempt>] [--reason "<text>"] --as <actor>`
  - Strict ancestor (or `root` on itself) cascades `cancelled` to `target` and all non-terminal descendants, closes all subtree `open` asks, and returns changed nodes + cross-subtree `affected_dependents`. Rejects `done | cancelled` with `INVALID_STATUS` (exit `3`).
- **Rewire `broken_dep` (`amend`)**:
  Use `amend <node> --drop-after <cancelled_dep> [--add-after <replacement>]` on `pending | failed` nodes surfaced in `needs_action`.

## 7. Human-in-the-Loop (`ask` / `answer`) & Shared Knowledge Board (`note`)

### `root`-Only Human Escalation

- **Ask**: Any `active` node calls:
  ```sh
  vlv --state <dir> ask <self> [--attempt <n>] --question "<q>" [--option "<opt>"]... [--context-ref "<ref>"]... --as <self>
  ```
  Every `ask` is a blocking gate, keeps the node `status = active`, records `attempt = node.attempt`, and fires the notification hook after commit (global default `VLV_NOTIFY` env var, overridden per run by `init --notify <cmd>`). The hook runs with a 5-second timeout (use absolute paths across worktrees) and receives 5 env vars: `VLV_ASK_ID`, `VLV_NODE_ID`, `VLV_RUN_ID`, `VLV_QUESTION`, and `VLV_STATE`. Inspect `notify_triggered` and `notify_succeeded` in `ask`'s JSON `data` plus `warnings` (`NOTIFY_HOOK_FAILED`); hook failure never rolls back the persisted ask. Because `VLV_NOTIFY` is read in the **asking worker's environment**, configure `init --notify <cmd>` whenever a host strips custom env vars from child workers. Follow-up `ask`s are allowed even while `own_open_asks > 0`.
- **Inbox (`tree`) & zero-cost overnight suspension**: When `root` knows its run, inspect unanswered asks via `vlv --state <dir> tree --run <run_id>` (or `tree --node <root_id>`); reserve bare `vlv --state <dir> tree` for cold-restart identity recovery or inspecting all active runs (`tree --all` includes completed runs; bare `tree` emits warning `NO_ACTIVE_RUNS` when no active runs remain while terminal runs exist). Once no dispatchable or live work remains and only `open_asks` block progress, `root` presents the consolidated `open_asks` to the human, invites a reply in `root`, and **ends its turn cleanly at zero cost**.
- **Answer (`root` only)**: When the human replies, `root` (`status == active`) records:
  ```sh
  vlv --state <dir> answer <ask_id> [--attempt <n>] --text "<str>" [--option "<str>"] [--artifact "<str>"]... [--rationale "<str>"] --as <root_id>
  ```
  (`--attempt <n>` is optional for `root` and validated if passed; returns `CONFLICT`, exit `5`, if `<ask_id>` is not `open`.)
- **Propagation**: Answering leaves node statuses unchanged. Once `own_blockers_empty(x)` holds (all `open` asks on `x` are answered and all `--after` dependencies are `done`), `vlv next` reports `just_unblocked(x) = true` (raising `needs_attention` upward to ancestors). Parents dispatch per the §6 Parent Re-Dispatch Rule (`resume <x> --attempt <x.attempt>`), which advances `x.attempt += 1`, delivers the answered asks in `resume`'s payload, and resets `just_unblocked(x)` to `false` (while `needs_attention` continues reflecting the four direct-child predicates in §6). If `x` opened multiple asks in the same attempt and another ask remains `open`, `just_unblocked(x)` stays `false` until all are answered.

### Shared Knowledge Board (`note add` / `note list`)

```sh
vlv --state <dir> note add <target_node> [--attempt <n>] \
  --content "<text>" [--scope run|subtree] [--topic "<tag>"] [--supersedes <old_id>] --as <actor>

vlv --state <dir> note list [--run <run_id>] [--node <node_id>] [--scope run|subtree] [--topic "<tag>"] [--include-superseded] [--limit <n>]
```

- **Scope & `note list` defaults**: `note add` defaults to `run` (visible across the entire run; `root` adding a `run`-scoped note on a non-`root` node emits an informational warning), while `--scope subtree` limits visibility to `<target_node>` and its descendants. On `note list` (default `--limit 50`):
  - Omitting both `--run` and `--node` when `>= 2` active runs exist returns `AMBIGUOUS_ACTIVE_RUN` (exit `3`).
  - Omitting `--node` returns **`run`-scoped notes only** (pass `--node <node_id>` to inspect `subtree`-scoped notes; `--scope subtree` requires `--node`).
  - Whenever `resume` or `show` reports `omitted_notes > 0`, query `vlv --state <dir> note list --node <id> [--topic "<tag>"]` (filtering by `--topic` when known; if `note list` itself reports `omitted > 0` with warning `NOTES_TRUNCATED`, re-run with `--limit <total_matching>`).
- **Author & target**: `author_node_id` records the real `actor` (`actor == target` when `target` is `active`, OR `actor == run.root_node_id`). Target may be `pending | active | failed`.
- **Authoritative `--supersedes` rule**: `--supersedes <old_id>` is permitted ONLY for `root` or the original `author_node_id`, in the same `run_id`, with the same `scope` and mount `node_id` (unauthorized cross-author, cross-run, or mismatched `scope` / mount `node_id` returns `GUARDRAIL_VIOLATION`, exit `3`), when `<old_id>` has not already been superseded (`CONFLICT`, exit `5`). `root` may supersede a `run`-scoped note even if its mount node is `done | cancelled`. Another worker wishing to correct or refine a peer's note MUST append a new note (never `--supersedes` another author's note) or ask `root` to supersede it.

## 8. 14-Command Quick Reference, JSON Envelopes, Agent-First Errors & Exit Codes

### All 14 Commands

| Group | Command | Purpose & Exact Flags |
| :--- | :--- | :--- |
| **Lifecycle & Views (5)** | `init` | `init --goal "<g>" [--workspace <dir>] [--max-depth <n>] [--max-children <n>] [--max-retries <n>] [--notify <cmd>] [--new-run] [--contract <file\|->]` |
| | `spawn` | `spawn <parent> (--contract <f\|-> \| --goal "<g>" [--scope "<s>"] [--acceptance "<a>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]) [--after <id>]... [--key <idem>] --as <parent> [--attempt <n>]` |
| | `resume` | `resume <id> --attempt <expected> [--notes-limit <n>] --as <id>` *(non-`root` only; CAS increments `attempt += 1`, default `--notes-limit 10`)* |
| | `show` | `show <id> [--notes-limit <n>]` *(pure read-only single-node inspection & compaction recovery; default `--notes-limit 10`)* |
| | `tree` | `tree [--run <run_id>] [--node <node_id>] [--all]` *(pure read-only run overview + top-level `open_asks` inbox)* |
| **Scheduling & Transitions (6)** | `next` | `next [<parent>] [--explain]` *(4 buckets + `parent_id`, `parent_status`, `can_report_done`)* |
| | `report` | `report <self> (--file <path\|-> \| --status <done\|failed> --summary "<t>" [--output <s>]...) --as <self> [--attempt <n>] [--contract-version <v>]` |
| | `fail` | `fail <target> [--target-attempt <n>] [--cascade] [--reason "<t>"] --as <ancestor> [--attempt <n>]` |
| | `retry` | `retry <target> [--reason "<t>"] --as <actor> [--attempt <n>]` |
| | `cancel` | `cancel <target> [--reason "<t>"] --as <actor> [--attempt <n>]` |
| | `amend` | `amend <target> [--contract <f\|->] [--expected-contract-version <v>] [--drop-after <id>]... [--add-after <id>]... --as <parent_or_root> [--attempt <n>]` |
| **Human-in-the-Loop & Knowledge (3)** | `ask` | `ask <self> --question "<q>" [--option "<o>"]... [--context-ref "<r>"]... --as <self> [--attempt <n>]` |
| | `answer` | `answer <ask_id> [--attempt <n>] --text "<t>" [--option "<o>"] [--artifact "<r>"]... [--rationale "<r>"] --as <root>` |
| | `note` | `note add <node> --content "<t>" [--scope run\|subtree] [--topic "<tag>"] [--supersedes <id>] --as <actor> [--attempt <n>]` / `note list [--run <run_id>] [--node <node_id>] [--scope run\|subtree] [--topic "<tag>"] [--include-superseded] [--limit <n>]` |

### Pure JSON Envelopes

Every `vlv` command execution (success or error) outputs a single valid `vlv/v0.1` JSON object on stdout (compact single-line when piped or non-TTY; pretty-printed on interactive TTYs). Explicit informational help and version queries (`--help`, `-h`, `help`, `--version`, `-V`) output plain text; outside those informational queries, the only two non-JSON CLI outcomes are bare `vlv` on an interactive TTY (prints help text, exit `2`) and launcher binary resolution failure before invoking `vlv` (writes diagnostics to stderr, exit `1`).

- **Success**:
  `{"vlv_schema": "vlv/v0.1", "ok": true, "command": "...", "data": {...}, "warnings": [...]}`
- **Failure**:
  `{"vlv_schema": "vlv/v0.1", "ok": false, "command": "...", "error": {"code": "...", "message": "...", "exit_code": N, "details": {...}}}`

### Agent-First 3-Part Diagnostic Errors & Reactions

Every JSON error envelope returns `code`, an actionable `message` (naming the blocking fact and next action), and structured `details` so you do not need follow-up diagnostic queries:

| Error `code` | Exit | Meaning & Agent Reaction |
| :--- | :---: | :--- |
| `USAGE_ERROR` | `2` | Missing/invalid CLI flags (e.g., omitted `--attempt` or `--contract-version`) or unreadable/invalid JSON input from `--contract` / `--file` (including `-` stdin). Fix invocation syntax or input and re-run, **except** if a non-`root` worker has lost its `--attempt` credential: end turn immediately for parent recovery (never fabricate an attempt or copy one from `show`/`next`). |
| `NOT_READY` | `3` | Unanswered `open_ask_ids`, unmet `--after` dependencies, or unready parent. For `open_ask_ids`, non-`root` workers wait for `root` and end their turn cleanly while `root` inspects `tree` and calls `answer`; for unmet `--after` dependencies or an unready parent, wait for the reported blocker (or if a dependency is `cancelled` / `broken_dep`, end turn cleanly for parent `amend --drop-after` / `cancel` recovery). |
| `INVALID_STATUS` | `3` | Action forbidden in current node state (e.g., writing to `done`/`cancelled`, or `pending` calling anything other than `resume`). Inspect `show`/`tree` instead of retrying the invalid write. |
| `ACTIVE_DESCENDANTS` | `3` | `report` or `fail` blocked by `pending \| active` (or `failed` on `report done`) descendants listed in `details.active_descendants`. Wait for descendants or `cancel` / `fail --cascade` first. |
| `ACTIVE_RUN_EXISTS` | `3` | `init` called without `--new-run` while an active run already exists. Inspect existing runs via `tree` / `show`, or pass `--new-run` explicitly. |
| `BUDGET_EXCEEDED` | `3` | `max_depth`, `max_children`, `max_retries`, or `runs.max_depth` reached. Stop expanding, `cancel`, or escalate to `root` / human. |
| `GUARDRAIL_VIOLATION` | `3` | Actor/same-run admission failed, unauthorized `amend` / `note`, or unauthorized `--supersedes` (wrong author, cross-run, or mismatched `scope` / mount `node_id` — returns `GUARDRAIL_VIOLATION`, NOT `CONFLICT`). Fix actor/scope or escalate to parent/`root`. |
| `DEPENDENCY_CYCLE` | `3` | Cycle detected in `--after` / `--add-after` / `retry` dependency graph (`details.cycle_nodes`). Fix the dependency flags on a rejected `spawn` / `amend`, or repair a stored edge via `amend` when a cycle blocks `retry`. |
| `AMBIGUOUS_ACTIVE_RUN` | `3` | `vlv next` (omitting `<P>`) or `vlv note list` (omitting both `--run` and `--node`) while `>= 2` active runs exist. Pass `<root_node_id>` from `details.candidate_roots` (or `--run` / `--node`). |
| `UNSUPPORTED_SCHEMA_VERSION` | `3` | Incompatible state DB schema version (expected SQLite `user_version = 2`). Use a fresh `--state <dir>`. |
| `DATABASE_ERROR` | `3` | Unexpected SQLite storage failure. Check state path permissions/disk health and inspect `details`. |
| `IO_ERROR` | `3` | Filesystem error outside JSON input parsing (e.g., failing to create or access `--state <dir>` or resolve the working directory). Fix path/permissions and retry. |
| `NOT_FOUND` | `4` | Missing run, node, ask, or note ID. Verify IDs via `tree` / `show` / `note list`. |
| `CONFLICT` | `5` | Inspect `details` to distinguish three separate causes: (1) `details.expected_attempt`: actor's own `--attempt` lease changed (another unit claimed the node) → **stop this turn immediately**; (2) `details.expected_target_attempt`: stale `fail --target-attempt` callback → **discard the stale failure callback** (parent's own lease is intact); (3) `details.sqlite_error`: SQLite database busy/locked under concurrent writes → **retry with short backoff**. Also returned for `--expected-contract-version` mismatch on `amend`, `--contract-version` mismatch on `report done`, non-`open` ask, already-superseded `<old_id>` note, and `--key` fingerprint collision (inspect `show` / `note list`). |

### Exit Codes

- `0`: Success
- `1`: Launcher binary resolution failure (stderr diagnostic, before `vlv` runs)
- `2`: Usage error (`USAGE_ERROR`)
- `3`: Rule or storage rejection (`NOT_READY`, `INVALID_STATUS`, `ACTIVE_DESCENDANTS`, `ACTIVE_RUN_EXISTS`, `BUDGET_EXCEEDED`, `GUARDRAIL_VIOLATION`, `DEPENDENCY_CYCLE`, `AMBIGUOUS_ACTIVE_RUN`, `UNSUPPORTED_SCHEMA_VERSION`, `DATABASE_ERROR`, `IO_ERROR`)
- `4`: Not found (`NOT_FOUND`)
- `5`: Conflict (`CONFLICT`)

**References**: See [adapters.md](adapters.md) for host topology contracts, harness mappings, and recovery flows, and `patterns/` (`fan-out.md`, `pipeline.md`, `review-loop.md`, `best-of-n.md`, `explore.md`) for reusable orchestration patterns.
