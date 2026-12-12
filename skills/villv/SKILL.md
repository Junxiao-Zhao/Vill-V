---
name: villv
description: Hierarchical multi-agent orchestration meta-skill using the vlv CLI (0.1.0-beta.1, 14 commands / 15 JSON command shapes, 5 pure task states) for durable resumable node trees, dependency DAGs, CAS attempt write fences, shared notes, and root-only human escalation.
---

# Vill-V — Hierarchical Multi-Agent Orchestration Kernel

`villv` separates durable task state (`vlv` CLI, `vlv_schema: "vlv/v0.1.0-beta.1"`, SQLite WAL `user_version = 2`) from host execution units. Task states, DAG edges, versioned contracts, reports, shared notes, blocking asks, CAS `attempt` fences, and budgets live in `vlv`; agents decide and drive the host harness.

## 1. Quick Start & Entry Routing

- **CLI & Launcher**: Requires exact `vlv` **`0.1.0-beta.1`** (`bin/vlv` and `bin/vlv.ps1` reject `0.1.0` and all other versions; `VLV_BIN` fails fast on mismatch; `PATH` skips mismatches and falls back). Invoke via the skill launcher with explicit `--state <dir>` (`VLV_STATE` fallback only):
  - **POSIX**: `<SKILL_DIR>/bin/vlv --state <dir> <command> ...`
  - **Windows (`pwsh` 7.3+)**: `<SKILL_DIR>/bin/vlv.ps1 --state <dir> <command> ...`
  - Below, `vlv ...` uses that launcher. Pass `--as <actor>` on writes except `init`. Only `root` answers asks (`--as <root_id>`).

Select your entry strictly by what you received:

1. **Dispatched non-`root` worker (`<id>` and `--attempt` in brief)**:
   - First command MUST be `vlv --state <dir> --as <id> resume <id> --attempt <expected>`. **NEVER call `init`.**
2. **Compaction / cold recovery**:
   - Retain in compaction summaries:
     ```text
     [villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>
     ```
   - Recover read-only via `vlv show <id>` (`--full` only when deep history, `recent_events`, `direct_children` reports, or `subtree_asks_summary` are needed; **NEVER `resume` just to inspect**; **NEVER copy `attempt` from `show`/`next` for writes**). Re-establish your `latest_external_note_id` baseline.
   - **Non-`root`**: write ONLY with your own `resume` `attempt`. If lost or different from `show`'s `attempt`, end turn without writing.
   - **`root`**: omits `--attempt` on writes and continues after `show` / `tree`. If `<id>` or `<run_id>` was lost, inspect `vlv tree` (`--run <run_id>`, `--all`, or `--node <root_id>`), then `show <id>`. **NEVER call `init`.**
3. **Fresh `root` launch (no node ID)**:
   - Read [`adapters.md`](adapters.md#1-topology-contract) for `--max-depth` (default `1` unless both nesting preconditions hold), then run:
     `vlv init --goal "<g>" --max-depth 1 [--workspace <dir>] [--max-children <n>] [--max-retries <n>] [--notify <cmd>] [--new-run] [--contract <f|->]`
   - Without `--new-run`, `init` rejects with `ACTIVE_RUN_EXISTS` if any active run exists; inspect existing runs via `tree` / `show` and pass `--new-run` ONLY when explicitly starting an additional run.

## 2. Reference Routing (Load on Demand)

Routine worker ops (`resume`, `report`, `ask`, `note add`, `note list` for contract-required topics or `omitted_notes > 0`, `amend` `CONFLICT` on `report done`) and own-ledger `--supersedes` in [`patterns/review-loop.md`](patterns/review-loop.md) do NOT trigger [`references/cli-reference.md`](references/cli-reference.md).

| Role & Trigger | Load Reference |
| :--- | :--- |
| Routine leaf worker (`resume`, work, `report`, `ask`, `note`, `note list`, `amend` `CONFLICT`) | **`SKILL.md` only (stop here)** |
| `root` / parent: topology (`depth=1` vs `>=2`), host mapping, proactive notify, turn-end/breaker handoff, crash takeover, pruning | [`adapters.md`](adapters.md) |
| Full 15-command output shapes, `show --full`, `latest_external_note_id` edge cases, unfamiliar flags, 6 axioms, predicates, or errors/warnings | [`references/cli-reference.md`](references/cli-reference.md) |
| Patterns (load active stage only) | [`patterns/fan-out.md`](patterns/fan-out.md), [`patterns/pipeline.md`](patterns/pipeline.md), [`patterns/review-loop.md`](patterns/review-loop.md), [`patterns/best-of-n.md`](patterns/best-of-n.md), [`patterns/explore.md`](patterns/explore.md) |

## 3. Core Task Model & Worker Loop

- **Boundary**: `vlv` owns SQLite task state (zero host handles); host owns execution units, liveness, termination, isolation, callbacks, and artifact storage.
- **5 states**: `pending` (unclaimed), `active` (working, waiting on children, or paused on `open` ask), `done` (terminal), `failed` (ancestor `retry` -> `pending`; failed `root` self-`retry` -> `active`), `cancelled` (terminal).

```text
pending ──(resume --attempt <expected>)──▶ active ──▶ done | cancelled   [Terminal]
   ▲                                          │
   │ (ancestor retry: attempt += 1)           ▼
   └─────────────────────────────────────── failed                       [Recoverable; failed root retries to active]
```

- **5-field `Contract`** (`deny_unknown_fields`): `goal` (required, non-blank), `scope`, `acceptance`, `budget` (`max_depth`, `max_children`, `max_retries`), `inputs`.
- **Flat Payloads & `NoteIndex` Rule** (default `--notes-limit 10`):
  - `init`, `spawn`, `resume`, and `show` return **flat** fields in `data` (canonical keys `node_id`, `run_id`, `ask_id`, `note_id`, `event_seq`; no `node` wrapper or legacy aliases).
  - `resume` (`parent_id` non-null, `status: "active"`, `attempt >= 1`) returns `attempt`, `contract_version`, `contract`, `last_report` (`last_report_attempt < attempt` = prior attempt), own answered `asks[]` only (retaining `ask.attempt`), `direct_children[]` (`Child` summaries), `notes[]` (`NoteIndex`), `omitted_notes`, and `latest_external_note_id`.
  - `show <id>` (all 5 statuses, `attempt >= 0`, nullable `parent_id`, all own `asks[]`, plus `depth`, timestamps, `deps[]`) defaults to `Child` summaries and `NoteIndex`; `show <id> --full` expands `direct_children[]` (`+ last_report, last_report_attempt`), `notes[]` (`+ content`), `recent_events[]` (max `5`), and `subtree_asks_summary`.
  - **NO note bodies in default views**: Default `show` and `resume` return `NoteIndex` **without `content` even when `omitted_notes == 0`**. Contract-required topics MUST be fetched via `vlv note list --node <self> --topic "<tag>"` (raise `--limit` to `total_matching` if `omitted_notes > 0`).
  - **`latest_external_note_id` / `parent_latest_external_note_id`**: Session-local change hint (computed relative to the target node from same-run visible non-superseded notes excluding self-authored notes, newest by `rowid DESC`, or `null`; no read cursor, ACK, or wakeup). All 6 edge cases & boundaries: [`references/cli-reference.md`](references/cli-reference.md#2-all-14-commands--flags).
- **`report` & Single-Body Artifact Convention**:
  `vlv report <self> (--file <path|-> | --status <done|failed> --summary "<t>" [--output <s>]...) --as <self> [--attempt <n>] [--contract-version <v>]`
  - **Long reports / artifacts**: Write long bodies once to an assigned persistent path per attempt (e.g., `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/<file>.md` — skill convention only; CLI does not create dirs, copy, scan, or manage retention) surviving temporary checkout cleanup. Submit a concise `summary` + persistent absolute path(s) in `outputs` without duplicating full bodies in `summary`, replies, or notes. Parents MUST inspect referenced artifacts against acceptance (never equate reviewer `status: "done"` with approval).
  - **Non-`root` `done`**: requires `--attempt <n>` + `--contract-version <v>`. On `CONFLICT` after `amend`, run `show <self>`, verify/update work against amended criteria, re-report with new `contract_version`. Blocked by subtree open asks or `pending | active | failed` descendants.
  - **Non-`root` `failed`**: requires `--attempt <n>` (`--contract-version` ignored). Allowed with `own_open_asks > 0` (auto-cancels own open asks); blocked by `pending | active` descendants.
  - **`root`**: `--attempt` optional; `--contract-version` not required on `done`.
- **`ask`**: `vlv ask <self> [--attempt <n>] --question "<q>" [--option "<o>"]... [--context-ref "<r>"]... --as <self>`. Keeps `active` (follow-up asks allowed when `own_open_asks > 0`), ends turn cleanly. **NEVER `report failed` when awaiting human input.**
- **`note add` / `note list`**:
  `vlv note add <node> [--attempt <n>] --content "<t>" [--scope run|subtree] [--topic "<tag>"] [--supersedes <old_id>] --as <actor>`
  `vlv note list [--run <run_id>] [--node <node_id>] [--scope run|subtree] [--topic "<tag>"] [--include-superseded] [--limit <n>]`
  `--scope run` (default) is run-wide; `--scope subtree` limits to `<node>` + descendants (`note list` without `--node` returns `run` notes only). Only `root` or original author may `--supersedes` on same `run_id`, `scope`, and mount `node_id`; peers append new notes.
- **Write fences & `CONFLICT`**: `done | cancelled` reject writes (except `root` superseding a `run`-scoped note on a terminal mount); `pending` non-`root` allows only `resume`; non-`root` writes require `active` + `--attempt <n>`; when `own_open_asks > 0`, non-`root` may run only `ask`, `note add <self>`, or `report <self> --status failed`. `fail --target-attempt <n>` fences the target against stale callbacks, whereas `--attempt <n>` on `cancel`, `retry`, and `amend` validates the **actor** only. On `CONFLICT` (exit `5`), check `details`: `expected_attempt` -> stop turn; `expected_target_attempt` -> discard stale `fail`; `expected_contract_version` -> `show`, align work, re-submit; `sqlite_error` -> retry with backoff. All 14 errors: [`references/cli-reference.md`](references/cli-reference.md#5-json-envelopes-warnings-error-codes--exit-codes).

## 4. Parent & Root Scheduling Loop

- **`spawn`**: `vlv spawn <parent> [--attempt <n>] (--contract <f|-> | --goal "<g>" [--scope "<s>"] [--acceptance "<a>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]) [--after <id>]... [--key <idem>] --as <parent>`
  Requires `parent.status == active && own_open_asks(parent) == 0`. Returns flat `node_id, run_id, parent_id, status, attempt, contract_version, idempotent_reused, brief`. Child starts `pending` (`attempt = 0`, `contract_version = 1`). On `IDEMPOTENT_REUSE_NON_PENDING` (`brief: null`), reconcile via `next`/`show` and skip dispatch.
- **`vlv next [<parent>] [--explain]`**: Single scheduling truth returning `parent_id`, `parent_status`, `parent_attempt`, `parent_contract_version`, `parent_latest_external_note_id`, `parent_open_asks`, `can_report_done` (`active` parent, `0` subtree open asks, `0` `pending | active | failed` descendants), 4 direct-child buckets, and `explain.blockers[]` only when `--explain` is passed:
  - `ready_to_start`: `pending`, empty blockers (withheld with `PARENT_OPEN_ASKS_BLOCKING` if `parent_open_asks > 0`).
  - `active`: `attempt`, `contract_version`, `has_children`, `own_open_asks`, `subtree_open_asks`, `resumable`, `just_unblocked`, `needs_attention`.
  - `needs_action`: `failed` (no `unsatisfied_deps`) and `broken_dep` (`pending` with `cancelled` dep + `unsatisfied_deps`).
  - `waiting_deps`: `pending` awaiting active/non-cancelled deps (`unsatisfied_deps`).
  - **Never infer completion from empty buckets** — verify `can_report_done: true` (non-`active` or missing runs return `can_report_done: false` and empty buckets).
- **Normal Callback Loop**: When context is intact, start parent callbacks with `vlv next <self>` (no mandatory `show` / `show --full` re-read): confirm `parent_id == <self>`, `parent_status == "active"`, and host unit match; check own `attempt == parent_attempt` (non-`root` stops writing on mismatch); if `parent_contract_version` changed -> run `show <self>` and verify work; if `parent_latest_external_note_id` changed -> inspect note indices / fetch relevant topics (always query expected rulings explicitly by topic & breaker ID); then process open asks, child completions (`show <child>` + referenced artifacts on demand), or dispatch.

### Parent Re-Dispatch Rule

Reconcile live host units with `vlv next` every parent turn:
1. Live host unit exists for `c` -> wait for host callback.
2. No live unit for `c`, `c.resumable == true`, AND `own_open_asks(parent) == 0`:
   - `c.has_children == true`: dispatch `vlv --as <c> resume <c> --attempt <c.attempt>` ONLY if `c.just_unblocked || c.needs_attention` (or unhandled child report / confirmed container crash takeover).
   - `c.has_children == false`: dispatch `vlv --as <c> resume <c> --attempt <c.attempt>` ONLY if `c.just_unblocked` (or confirmed crash recovery).

### Dispatch Brief Forwarding

Forward `spawn`'s `data.brief` verbatim for initial dispatch once `vlv next` shows `ready_to_start` (never hand-write templates). On re-dispatch (`retry`, unblock, crash takeover), pass the verified current `attempt` from `vlv next` rather than a stale brief. Append <=1 wakeup line ONLY on hosts without native callbacks ([`adapters.md`](adapters.md#2-statehost-boundary--continuation-modes)). Skip if `data.brief` is `null`.

### Dedicated Container vs. Inline Coordinator Lifecycle

Whole-node gates (`can_report_done: true`, `report done`/`failed`) apply ONLY when closing the reporting node itself:
- **Dedicated container / `root` closing run**: check `can_report_done: true` before `report done`; on terminal failure, settle/stop live units and `vlv cancel` non-terminal descendants ([`adapters.md`](adapters.md#flow-d-safe-early-pruning)) before `report failed`.
- **Inline coordinator (`root` or parent hosting a pattern alongside other stages)**: do NOT wait on whole-parent `can_report_done` or call `report` on the enclosing parent; converge only pattern children, keep parent `active`, pass outcomes forward, record state via `note add` if needed.

### Human Escalation & Mutation Triggers

- **`root`-Only Human Escalation (`tree` & `answer`)**: Inspect `vlv tree --run <run_id>`. When only `open_asks` block progress, present them to the human, invite a reply in `root`, and **end turn cleanly at zero cost**. Record replies in `root` only: `vlv answer <ask_id> [--attempt <n>] --text "<t>" [--option "<o>"] [--artifact "<r>"]... [--rationale "<r>"] --as <root_id>` (`root` never calls `resume` on itself).
- **Recovery & Mutation Triggers**:
  - `amend`: update `contract` (`contract_version += 1`) or repair `broken_dep` (`--drop-after` / `--add-after`); [`references/cli-reference.md`](references/cli-reference.md#2-all-14-commands--flags).
  - `fail --target-attempt <failed_attempt>` + `retry`: recover leaf crash (`retry` bumps `retry_count += 1`, `attempt += 1`; `--attempt` fences actor only; crashed containers with `pending | active` descendants use replacement `resume`); [`adapters.md`](adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover).
  - `cancel`: stop live host units first, prune non-terminal subtree (`--attempt` fences actor only), repair `affected_dependents`; [`adapters.md`](adapters.md#flow-d-safe-early-pruning).
