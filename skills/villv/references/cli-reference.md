# Vill-V CLI & Protocol Reference

Authoritative reference for `vlv` flags, env/hook vars, write-fence axioms, scheduling predicates, JSON envelopes, warnings, error codes, and exit codes. Routine workflows: [../SKILL.md](../SKILL.md); host topology and Flows A–D: [../adapters.md](../adapters.md).

## 1. Version, Launcher & Environment Variables

- **CLI version**: `>=0.1.0, <0.2.0` (`0.1.0-*` pre-releases rejected).
- **Launcher & `--as`**: Run via `<SKILL_DIR>/bin/vlv --state <dir> ...` (POSIX) or `<SKILL_DIR>/bin/vlv.ps1 --state <dir> ...` (`pwsh` 7.3+); pass `--state <dir>` explicitly (`VLV_STATE` is fallback only). Pass `--as <actor>` on all writes except `init` (no actor env var exists). Only `root` records human answers (`--as <root_node_id>`).
- **Environment variables**:
  - `VLV_LAUNCHER`: Exported by `bin/vlv` / `bin/vlv.ps1` with the launcher's canonical absolute path.
  - `VLV_STATE`: Fallback `--state` dir when omitted (briefs MUST still pass `--state <dir>` explicitly).
  - `VLV_BIN`: Override binary path (`>=0.1.0, <0.2.0`, non-`0.1.0-*`; use absolute path across working dirs).
  - `VLV_NOTIFY`: Global default `vlv ask` notify command (overridden per run by `init --notify <cmd>`). Read in the **asking worker's environment** — pass `init --notify <cmd>` if the host strips child env vars.
- **Notify hook (`vlv ask`)**: Fires post-commit with a **5s timeout** (use absolute paths across worktrees) and 5 env vars: `VLV_ASK_ID`, `VLV_NODE_ID`, `VLV_RUN_ID`, `VLV_QUESTION`, `VLV_STATE`. Check `notify_triggered`, `notify_succeeded`, and `warnings` (`NOTIFY_HOOK_FAILED`); hook failure never rolls back the ask.

## 2. All 14 Commands & Flags

| Group | Command | Exact Flags |
| :--- | :--- | :--- |
| **Lifecycle & Views (5)** | `init` | `init --goal "<g>" [--workspace <dir>] [--max-depth <n>] [--max-children <n>] [--max-retries <n>] [--notify <cmd>] [--new-run] [--contract <file\|->]` |
| | `spawn` | `spawn <parent> (--contract <f\|-> \| --goal "<g>" [--scope "<s>"] [--acceptance "<a>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]) [--after <id>]... [--key <idem>] --as <parent> [--attempt <n>]` |
| | `resume` | `resume <id> --attempt <expected> [--notes-limit <n>] --as <id>` |
| | `show` | `show <id> [--notes-limit <n>]` |
| | `tree` | `tree [--run <run_id>] [--node <node_id>] [--all]` |
| **Scheduling & Transitions (6)** | `next` | `next [<parent>] [--explain]` |
| | `report` | `report <self> (--file <path\|-> \| --status <done\|failed> --summary "<t>" [--output <s>]...) --as <self> [--attempt <n>] [--contract-version <v>]` |
| | `fail` | `fail <target> [--target-attempt <n>] [--cascade] [--reason "<t>"] --as <ancestor> [--attempt <n>]` |
| | `retry` | `retry <target> [--reason "<t>"] --as <actor> [--attempt <n>]` |
| | `cancel` | `cancel <target> [--reason "<t>"] --as <actor> [--attempt <n>]` |
| | `amend` | `amend <target> [--contract <f\|->] [--expected-contract-version <v>] [--drop-after <id>]... [--add-after <id>]... --as <parent_or_root> [--attempt <n>]` |
| **HITL & Knowledge (3)** | `ask` | `ask <self> --question "<q>" [--option "<o>"]... [--context-ref "<r>"]... --as <self> [--attempt <n>]` |
| | `answer` | `answer <ask_id> [--attempt <n>] --text "<t>" [--option "<o>"] [--artifact "<r>"]... [--rationale "<r>"] --as <root>` |
| | `note` | `note add <node> --content "<t>" [--scope run\|subtree] [--topic "<tag>"] [--supersedes <id>] --as <actor> [--attempt <n>]` / `note list [--run <run_id>] [--node <node_id>] [--scope run\|subtree] [--topic "<tag>"] [--include-superseded] [--limit <n>]` |

### Command Behavioral Specifics

- **Schemas (`deny_unknown_fields`)**: `Contract`: `goal` (non-blank), `scope` (`""`), `acceptance` (`""`), `budget` (`{max_depth, max_children, max_retries}` `u32 | null`), `inputs` (`Vec<Value>`). `init` `--goal`/`--max-*` override `--contract`; `spawn` `--contract` conflicts with inline flags. `ReportPayload`: `status` (`"done" | "failed"`), `summary` (non-blank), `outputs` (`Vec<Value>`), optional `score`, `escalations`, `followups`.
- **`init`**: Fixes `runs.max_depth` if `--max-depth` is set; creates `root` (`active`, `attempt = 1`, `contract_version = 1`). Rejects `ACTIVE_RUN_EXISTS` without `--new-run` if any non-terminal run exists.
- **`spawn`**: Needs `active` parent + `own_open_asks(parent) == 0`. Repeatable `--after <id>`: same run, non-`cancelled`, acyclic. `--key <idem>`: idempotent among non-`cancelled` children of same parent (`CONFLICT` on fingerprint mismatch; `data.brief: null` + `IDEMPOTENT_REUSE_NON_PENDING` if past `pending`). Child starts `pending`, `attempt = 0`, `contract_version = 1`.
- **`resume` & `show`** (default `--notes-limit 10`): `resume` (non-`root` only; CAS `attempt += 1`; warns `RECLAIMED_ACTIVE_NODE` on active node unless `just_unblocked || needs_attention`) returns `attempt`, `contract_version`, `retry_count`, `contract`, `last_report` (`last_report_attempt`), own answered `asks`, `notes`, `omitted_notes`, direct children report summaries, and `recent_events`. Pure read-only `show` adds `status`, `deps`, untruncated own `asks`, non-`cancelled` subtree Q&A summary, and `events`.
- **`tree` & `next`**: `tree` shows non-terminal runs (`active`/`failed` roots) + top-level `open_asks` inbox; `--all` includes terminal runs; bare `tree` warns `NO_ACTIVE_RUNS` when only terminal runs exist. `next` defaults to sole active run's `root` (`0` -> empty; `>= 2` -> `AMBIGUOUS_ACTIVE_RUN`); if `P.status != active`, buckets are empty while `--explain` still returns `explain` (`in_subtree: bool` per step).
- **`report`**: Persists `last_report_json` and `last_report_attempt = node.attempt`. Non-`root` `done` needs `--attempt` + `--contract-version` (rejects subtree open asks or `pending | active | failed` descendants). Non-`root` `failed` needs `--attempt`, allows `own_open_asks > 0` (auto-cancels own open asks), and rejects `pending | active` descendants. `root` omits `--contract-version` and optional `--attempt`.
- **`fail`, `retry`, `cancel`**: `fail` (strict ancestor) marks `pending | active` non-`root` `failed`, cancels own `open` asks, and checks `--target-attempt <n>`; `--cascade` cancels `pending | active | failed` strict descendants + open asks and returns `affected_dependents` (else `ACTIVE_DESCENDANTS`). `retry` resets `failed` non-`root` -> `pending` (or `failed` `root` -> `active`), checks `max_retries`, bumps `retry_count += 1` & `attempt += 1` (never `0`), checks active ancestors and cycles. `cancel` (strict ancestor or `root` on self) cascades `cancelled` + closes subtree asks, returning `affected_dependents` (rejects `done | cancelled`).
- **`amend`**: Actor MUST be `target.parent_id` or `run.root_node_id`; needs >=1 of `--contract`, `--drop-after`, `--add-after`. `--contract` (`pending | active | failed`) bumps `contract_version += 1` + snapshots `events`; `--expected-contract-version <v>` is optimistic lock. `--drop-after` / `--add-after` (`pending | failed` only; idempotent; `--add-after` same run, non-self-loop, non-`cancelled`) run drop (`DEPENDENCY_NOT_FOUND` warning if absent) -> add -> cycle check, logging `deps_amended` **without** bumping `contract_version`. If `runs.max_depth == Some(M)`, setting `root` `max_depth` to `null` or `target.depth + new_max_depth > M` raises `BUDGET_EXCEEDED`.
- **`ask` & `answer`**: `ask` keeps `active`, sets `attempt = node.attempt`, allowed when `own_open_asks > 0`. `answer` (`root`, `active`, optional `--attempt`) rejects non-`open` asks (`CONFLICT`), leaving node statuses unchanged.
- **`note add` & `note list`**: `note add` defaults `--scope run` (`root` on non-`root` warns `ROOT_RUN_NOTE_ON_CHILD`); `--scope subtree` limits to `<target_node>` + descendants. `author_node_id` = `actor` (`actor == target` if `active`, or `actor == root`); target `pending | active | failed`. `--supersedes <old_id>` allowed ONLY for `root` or original `author_node_id`, same `run_id`, `scope`, and mount `node_id` (mismatch -> `GUARDRAIL_VIOLATION`, NOT `CONFLICT`; already superseded -> `CONFLICT`). `root` may supersede a `run`-scoped note on a `done | cancelled` mount. `note list` (default `--limit 50`): omitting `--run` and `--node` with `>= 2` active runs -> `AMBIGUOUS_ACTIVE_RUN`; omitting `--node` returns `run` notes only (`--scope subtree` requires `--node`); on `NOTES_TRUNCATED`, raise `--limit` or filter `--topic`.

## 3. Actor Admission, Write Fences & Open-Ask Axioms

1. **Mandatory `--as <actor>` & same-run**: Every write except `init` needs `--as <actor>` and `actor.run_id == target.run_id`.
2. **`done | cancelled`**: Terminal actors reject writes (`INVALID_STATUS`), except `root` calling `note add <mount> --supersedes <old_id>` on a `done | cancelled` mount for an existing `run`-scoped note.
3. **`pending` (non-`root`)**: Allows ONLY `resume <self> --attempt <expected> --as <self>` (`INVALID_STATUS` otherwise).
4. **`failed`**: Non-`root` `failed` actors reject writes; `failed` `root` allows ONLY `retry <root> --as <root>` and `cancel <root> --as <root>`.
5. **Unified write fence**: Outside `init`/`resume`, non-`root` writes require `actor.status == active` + `--attempt <n>` (missing -> `USAGE_ERROR`; mismatch -> `CONFLICT`). `root` may omit `--attempt` (validated if passed). `resume` (non-`root` only) enforces CAS `--attempt <expected>` (`USAGE_ERROR`/`CONFLICT`; match -> `attempt += 1`).
6. **Open-ask gates**:
   - **Non-`root`**: With `own_open_asks(actor) > 0`, allow ONLY `ask`, `note add <self>`, or `report <self> --status failed`; others fail `NOT_READY` (`details.open_ask_ids`).
   - **`root` self-unblock**: `root` is NOT blocked from `answer` on its own `open` ask (or `note add` / `cancel` / etc. per state rules).
   - **Parent gate (`spawn` & `resume`, ALL parents incl. `root`)**: `spawn` requires `parent.status == active && own_open_asks(parent) == 0`; `resume` requires `parent.status == active && own_open_asks(parent) == 0 && own_blockers_empty(node)`.

## 4. Budgets & Scheduling Predicates

| Budget Key | Enforcement (`BUDGET_EXCEEDED`, exit `3`) |
| :--- | :--- |
| `max_depth` | `child.depth <= min(a.depth + a.budget.max_depth)` across ancestors `a`, AND `<= runs.max_depth` if set. |
| `max_children` | Non-`cancelled` direct children of parent `< min(a.budget.max_children)` across ancestors incl. parent. |
| `max_retries` | Before `retry` increments, `retry_count < min(a.budget.max_retries)` across ancestors incl. target. |

- **`own_blockers_empty(x)`**: `own_open_asks(x) == 0` AND all `--after` deps of `x` are `done`.
- **`just_unblocked(x)`**: `x.status == active && own_blockers_empty(x)` and `EXISTS` an `answered` ask with `(node_id = x.id, attempt = x.attempt)` (resets to `false` when `resume x` increments `x.attempt += 1`).
- **`needs_attention(x)`** (bottom-up over direct children `ch` of `x`): `true` iff **`own_blockers_empty(x)`**, `x` has `>= 1` direct child, AND: (1) `∃ ch` in `ready_to_start` (`pending && own_blockers_empty(ch)`), (2) `∃ ch` in `failed` or `broken_dep` (`pending && has_cancelled_dep(ch)`), (3) `∃ ch`: `ch.status == active && (just_unblocked(ch) || needs_attention(ch))`, or (4) `∀ ch`: `ch.status IN ('done', 'cancelled')`. Gated by `own_blockers_empty(x)` to avoid false alarms; unlike `just_unblocked`, not cleared merely by `resume` advancing `attempt`.
- **`can_report_done`**: `true` iff `P.status == active`, `0` subtree open asks, and zero `pending | active | failed` descendants.
- **4 `next` buckets**: `ready_to_start` (`pending && own_blockers_empty(c)` when `parent_open_asks == 0`; includes `attempt`), `active` (`attempt`, `contract_version`, `has_children`, `own_open_asks`, `subtree_open_asks`, `resumable`, `just_unblocked`, `needs_attention`), `needs_action` (`failed`, `broken_dep` [`pending && has_cancelled_dep`]), `waiting_deps` (`pending && !own_blockers_empty && !has_cancelled_dep`).
- **Historical reports**: `last_report_attempt < attempt` means `last_report` is from a prior attempt.

## 5. JSON Envelopes, Warnings, Error Codes & Exit Codes

Commands emit one `vlv/v0.1` JSON object on stdout (compact when piped/non-TTY; pretty on TTY). Plain text occurs only for `--help`, `-h`, `help`, `--version`, `-V`, and **two non-JSON outcomes**: bare `vlv` on interactive TTY (help text, exit `2`) and launcher resolution failure (stderr diagnostic, exit `1`).

- **Success**: `{"vlv_schema": "vlv/v0.1", "ok": true, "command": "...", "data": {...}, "warnings": [...]}`
- **Failure**: `{"vlv_schema": "vlv/v0.1", "ok": false, "command": "...", "error": {"code": "...", "message": "...", "exit_code": N, "details": {...}}}`
- **Warnings**: `NOTIFY_HOOK_FAILED` (`ask`), `ROOT_RUN_NOTE_ON_CHILD` (`note add`), `NOTES_TRUNCATED` (`resume`/`show`/`note list`), `IDEMPOTENT_REUSE_NON_PENDING` (`spawn`), `RECLAIMED_ACTIVE_NODE` (`resume`), `NO_ACTIVE_RUNS` (`tree`), `PARENT_OPEN_ASKS_BLOCKING` (`next`), `DEPENDENCY_NOT_FOUND` (`amend --drop-after`).

| Error `code` | Exit | Meaning & Agent Reaction |
| :--- | :---: | :--- |
| `USAGE_ERROR` | `2` | Missing/invalid flags or `--contract`/`--file` JSON (`-` stdin). Fix syntax/input, **except** if non-`root` lost `--attempt`: end turn for parent recovery (never copy from `show`/`next`). |
| `NOT_READY` | `3` | `open_ask_ids`, unmet `--after`, or unready parent. End turn for asks (`root` answers via `tree`) or `broken_dep` (`amend --drop-after`/`cancel`). |
| `INVALID_STATUS` | `3` | Forbidden in current state (`done`/`cancelled`, or `pending` outside `resume`). Inspect `show`/`tree`. |
| `ACTIVE_DESCENDANTS` | `3` | `report`/`fail` blocked by `pending \| active` (or `failed` on `report done`) descendants in `details.active_descendants`. Wait, `cancel`, or `fail --cascade`. |
| `ACTIVE_RUN_EXISTS` | `3` | `init` without `--new-run` while active run exists. Inspect via `tree`/`show` or pass `--new-run`. |
| `BUDGET_EXCEEDED` | `3` | `max_depth`, `max_children`, `max_retries`, or `runs.max_depth` hit. Stop expanding, `cancel`, or escalate. |
| `GUARDRAIL_VIOLATION` | `3` | Actor/same-run admission failed, unauthorized `amend`/`note`, or unauthorized `--supersedes` (wrong author, cross-run, or mismatched `scope`/mount `node_id` — NOT `CONFLICT`). |
| `DEPENDENCY_CYCLE` | `3` | Cycle in `--after`/`--add-after`/`retry` (`details.cycle_nodes`). Fix flags or repair edge via `amend`. |
| `AMBIGUOUS_ACTIVE_RUN` | `3` | `next` (no `<P>`) or `note list` (no `--run`/`--node`) with `>= 2` active runs. Pass `<root_node_id>` from `details.candidate_roots` (or `--run`/`--node`). |
| `UNSUPPORTED_SCHEMA_VERSION` | `3` | Incompatible DB schema (`user_version != 2`). Use fresh `--state <dir>`. |
| `DATABASE_ERROR` | `3` | SQLite storage failure. Check path/disk health and `details`. |
| `IO_ERROR` | `3` | Filesystem error outside JSON parsing (`--state <dir>` or cwd). Fix path/permissions. |
| `NOT_FOUND` | `4` | Missing run, node, ask, or note ID. Verify via `tree`/`show`/`note list`. |
| `CONFLICT` | `5` | `details.expected_attempt` -> lease changed, **stop turn**; `details.expected_target_attempt` -> stale `fail`, **discard callback**; `details.sqlite_error` -> DB busy, **retry with backoff**. Also `--expected-contract-version`/`--contract-version` mismatch, non-`open` ask, already-superseded `<old_id>`, and `--key` collision. |

### Exit Codes

`0`: Success · `1`: Launcher resolution failure · `2`: Usage error (`USAGE_ERROR` / bare TTY `vlv`) · `3`: Rule/storage rejection (all `exit=3` codes above) · `4`: `NOT_FOUND` · `5`: `CONFLICT`
