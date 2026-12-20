---
name: villv
description: Use for high-fan-out parallel work, large multi-shard/multi-repo reading or audits that would pollute the main context, multi-stage dependency DAGs, cross-round review loops, or long-running resumable multi-agent workflows needing human gates. Orchestrates durable SQLite task trees via the vlv CLI (0.1.0-beta.2) with CAS attempt write fences, shared notes, and root-only human escalation.
---

# Vill-V — Hierarchical Multi-Agent Orchestration Kernel

`villv` separates durable task state (`vlv` CLI `0.1.0-beta.2`, `vlv_schema: "vlv/v0.1.0-beta.1"`, SQLite WAL `user_version = 3`) from host execution; agents decide and drive the host harness.

## 1. Quick Start & Entry Routing

- **CLI & Launcher**: Requires exact `vlv` **`0.1.0-beta.2`** (`bin/vlv` / `bin/vlv.ps1` reject `0.1.0`, `0.1.0-beta.1`, and other versions; `VLV_BIN` fails fast; `PATH` skips mismatches). New runs use a fresh `--state <dir>` (`user_version = 3`, no v2 migration; v2 DBs reject with `UNSUPPORTED_SCHEMA_VERSION` — continue `0.1.0-beta.1` runs in their original `--state <dir>` using the paired Beta.1 launcher and `VLV_BIN`). Invoke via launcher with `--state <dir>` (`VLV_STATE` fallback only), `--as <actor>` on writes except `init` (`root` answers asks: `--as <root_id>`):
  - **POSIX / Windows (`pwsh` 7.3+)**: `<SKILL_DIR>/bin/vlv` or `vlv.ps1` `--state <dir> <command> ...` (written `vlv ...` below).

Select your entry strictly by claim ownership and what you received (one owner per `--as <id>`, `--attempt`, `--contract-version`):

1. **Dispatched non-`root` worker (`<id>` and `--attempt` in brief)**:
   - Direct-claim worker claims with the brief or expected `--attempt` for this dispatch ([Dispatch Brief Forwarding](#dispatch-brief-forwarding)). First command MUST be `vlv --state <dir> --as <id> resume <id> --attempt <expected>`. **NEVER call `init`.** (Script-held claims keep `resume`/`report` in the script; see [`adapters.md`](adapters.md#2-statehost-boundary--continuation-modes).)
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
   - The host limits concurrent worker execution. Set `--max-children` to cap each parent's non-`cancelled` direct children. `pending`, `active`, `done`, and `failed` all count. A successful cancellation frees a slot. Each parent's cap is the smallest `max_children` set on that parent or its ancestors ([`cli-reference.md` §4](references/cli-reference.md#4-budgets--scheduling-predicates)).
   - Without `--new-run`, `init` rejects with `ACTIVE_RUN_EXISTS` if any candidate run exists (root status `active` or `failed`); inspect existing runs via `tree` / `show` and pass `--new-run` ONLY when explicitly starting an additional run.

## 2. Reference Routing (Load on Demand)

Routine worker ops (`resume`, `report`, `ask`, `note add`, `note list` for contract-required topics or `omitted_notes > 0`, `amend` `CONFLICT` on `report done`) and own-ledger `--supersedes` in [`patterns/review-loop.md`](patterns/review-loop.md) do NOT trigger [`references/cli-reference.md`](references/cli-reference.md).

| Role & Trigger | Load Reference |
| :--- | :--- |
| Routine leaf worker (`resume`, work, `report`, `ask`, `note`, `note list`, `amend` `CONFLICT`) | **`SKILL.md` only (stop here)** |
| `root` / parent: topology (`depth=1` vs `>=2`), host mapping, proactive notify, turn-end/breaker handoff, crash takeover, pruning | [`adapters.md`](adapters.md) |
| Full 15-command output shapes, `show --full`/`--brief`, `latest_external_note_id` edge cases, unfamiliar flags, 6 axioms, predicates, or errors/warnings | [`references/cli-reference.md`](references/cli-reference.md) |
| Patterns (load active stage only: partitions, DAGs, review) | [`patterns/fan-out.md`](patterns/fan-out.md), [`patterns/pipeline.md`](patterns/pipeline.md), [`patterns/review-loop.md`](patterns/review-loop.md) |
| First check if zero selections satisfy delivery: contract accepts negative result and evidence decides next step or stop | [`patterns/research-loop.md`](patterns/research-loop.md) |
| Winner required | [`patterns/best-of-n.md`](patterns/best-of-n.md) for independent candidates or [`patterns/explore.md`](patterns/explore.md) for shared findings that steer peers |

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
  - `init`, `spawn`, `resume`, `show` return **flat** `data` (no `node` wrapper); `show --full` expands child reports, note bodies, `recent_events`, and `subtree_asks_summary` ([`cli-reference.md`](references/cli-reference.md#2-all-14-commands--flags)).
  - **NO note bodies in default views**: `show` and `resume` return `NoteIndex` **without `content` even when `omitted_notes == 0`**. Fetch contract-required topics via `vlv note list --node <self> --topic "<tag>"` (raise `--limit` to `total_matching` if `omitted_notes > 0`).
  - **`latest_external_note_id` / `parent_latest_external_note_id`**: Session-local hint (same-run visible non-superseded notes excluding self-authored, newest `rowid DESC`, or `null`; no read cursor, ACK, or wakeup; edge cases in [`cli-reference.md`](references/cli-reference.md#2-all-14-commands--flags)).
- **`report` & Single-Body Artifact Convention**:
  `vlv report <self> (--file <path|-> | --status <done|failed> --summary "<t>" [--output <s>]...) --as <self> [--attempt <n>] [--contract-version <v>]`
  - **Long reports / artifacts**: Write long bodies once to a persistent path per attempt (e.g., `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/<file>.md`; CLI manages neither dirs nor retention) surviving worktree cleanup. Record known key upstream files/versions in `contract.inputs` and deliverables in `report.outputs` (loading a path ≠ usage/decision impact) with concise `summary` (no full-body duplicates). When reproducibility matters, preserve reported originals and save revisions to new paths citing the prior version (domain owns versioning; no global manifest/reverse index). Parents inspect artifacts against acceptance (never equate `status: "done"` with approval).
  - **Non-`root` `done`**: requires `--attempt <n>` + `--contract-version <v>`. On `CONFLICT` after `amend`, run `show <self>`, verify/update work against amended criteria, re-report with new `contract_version`. Blocked by subtree open asks or `pending | active | failed` descendants.
  - **Non-`root` `failed`**: requires `--attempt <n>` (`--contract-version` ignored). Allowed with `own_open_asks > 0` (auto-cancels own open asks); blocked by `pending | active` descendants.
  - **`root`**: `--attempt` optional; `--contract-version` not required on `done`.
- **`ask`**: `vlv ask <self> [--attempt <n>] --question "<q>" [--option "<o>"]... [--context-ref "<r>"]... --as <self>`. Keeps `active` (follow-up asks allowed when `own_open_asks > 0`), ends turn cleanly. **NEVER `report failed` when awaiting human input.**
- **`note add` / `note list`**:
  `vlv note add <node> [--attempt <n>] --content "<t>" [--scope run|subtree] [--topic "<tag>"] [--supersedes <old_id>] --as <actor>`
  Pass the text itself as one argument, e.g. `--content "$json"`. `--content -` stores a literal hyphen. Only file inputs such as `report --file -` read stdin.
  `vlv note list [--run <run_id>] [--node <node_id>] [--scope run|subtree] [--topic "<tag>"] [--include-superseded] [--limit <n>]`
  `--scope run` (default) is run-wide; `--scope subtree` limits to `<node>` + descendants (`note list` without `--node` returns `run` notes only). Only `root` or original author may `--supersedes` on same `run_id`, `scope`, and mount `node_id`; peers append new notes.
- **Write fences & `CONFLICT`**: Terminal actors (`done | cancelled`) reject writes (only an `active` `root` may supersede an existing `run`-scoped note on a `done | cancelled` mount); `pending` non-`root` allows only `resume`; non-`root` writes require `active` + `--attempt <n>`; with `own_open_asks > 0`, non-`root` may run only `ask`, `note add <self>`, or `report <self> --status failed`. `fail --target-attempt <n>` fences the target; `--attempt <n>` on `cancel`/`retry`/`amend` fences the **actor** only. On `CONFLICT` (exit `5`), check `details`: `expected_attempt` -> stop turn; `expected_target_attempt` -> discard stale `fail`; `expected_contract_version` -> `show`, align, re-submit; `sqlite_error` (SQLite busy/locked) -> brief backoff with bounded command retries (separate from `vlv retry` / `max_retries`). All 14 errors: [`references/cli-reference.md`](references/cli-reference.md#5-json-envelopes-warnings-error-codes--exit-codes).

## 4. Parent & Root Scheduling Loop

- **`spawn`**: `vlv spawn <parent> [--attempt <n>] (--contract <f|-> | --goal "<g>" [--scope "<s>"] [--acceptance "<a>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]) [--after <id>]... [--key <idem>] --as <parent>`
  Requires `parent.status == active && own_open_asks(parent) == 0`. Returns flat `node_id, run_id, parent_id, status, attempt, contract_version, idempotent_reused, brief` (child starts `pending`, `attempt = 0`, `contract_version = 1`).
- **`vlv next [<parent>] [--explain]`**: Single scheduling truth returning `parent_id`, `parent_status`, `parent_attempt`, `parent_contract_version`, `parent_latest_external_note_id`, `parent_open_asks`, `can_report_done` (`active` parent, `0` subtree open asks, `0` `pending | active | failed` descendants), 4 direct-child buckets, and `explain.blockers[]` only when `--explain` is passed:
  - `ready_to_start`: `pending`, empty blockers (withheld with `PARENT_OPEN_ASKS_BLOCKING` if `parent_open_asks > 0`).
  - `active`: `attempt`, `contract_version`, `has_children`, `own_open_asks`, `subtree_open_asks`, `resumable`, `just_unblocked`, `needs_attention`.
  - `needs_action`: `failed` (no `unsatisfied_deps`) and `broken_dep` (`pending` with `cancelled` dep + `unsatisfied_deps`).
  - `waiting_deps`: `pending` awaiting active/non-cancelled deps (`unsatisfied_deps`).
  - **Never infer completion from empty buckets** — verify `can_report_done: true` (non-`active` or missing runs return `can_report_done: false` and empty buckets).
- **Normal Callback Loop**: Start intact-context callbacks with `vlv next <self>` ([`adapters.md` §2 Case 1](adapters.md#2-statehost-boundary--continuation-modes)): check `parent_id`, `parent_status == "active"`, host unit, and `attempt == parent_attempt`; run `show <self>` if `parent_contract_version` changed and `note list` if `parent_latest_external_note_id` changed (query rulings by topic & breaker ID); then process open asks, child completions (`show <child>` + required artifacts), or dispatch. **Read stop rule**: start with `next`, default `show`, and required primary artifacts; stop once evidence decides the next step. On gaps/contradictions, name the missing fact first, check primary artifacts/receipts, then read only the targeted child-session snippet needed (`--full` only for history, `subtree_asks_summary`, or batch child reports; formal reviews always read the primary report file).

### Parent Re-Dispatch Rule

Reconcile live host units with `vlv next` every parent turn (`resumable == true` alone NEVER authorizes dispatch):
1. Live host unit exists for `c` -> wait for host callback.
2. No live unit for `c`, `c.resumable == true`, AND `own_open_asks(parent) == 0`: dispatch `vlv --as <c> resume <c> --attempt <c.attempt>` ONLY when one holds:
   - **Shared (both `has_children` `true` and `false`)**: parent-adjudicated same-node handoff meeting ALL preconditions in [`adapters.md` Flow C Branch 2b](adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) (`vlv next` does not inspect notes to set `just_unblocked`/`needs_attention`).
   - **`has_children == true`**: `c.just_unblocked || c.needs_attention`, unhandled child report, or confirmed container crash takeover.
   - **`has_children == false`**: `c.just_unblocked` (ordinary wait stays paused; leaf crashes still use `fail --target-attempt -> retry -> resume`).

### Dispatch Brief Forwarding

Each claim (`--as <id>`, `--attempt`, `--contract-version`) has a single owner:
- **Direct worker (initial dispatch)**: Prefer the saved `spawn` receipt (`data.brief`). If lost, recover read-only via `vlv show <id> --brief` (`data.brief` for `pending`, `null` otherwise; check `show --help` / pin `VLV_BIN` on older `0.1.0-beta.2` builds). Brief generation ≠ dispatch authorization: verify current `contract`/`contract_version`, parent-child ownership, `next` `ready_to_start` (no unmet deps or `parent_open_asks > 0`), and no live host unit before forwarding verbatim. If `data.brief` is `null` (e.g., non-`pending` or `IDEMPOTENT_REUSE_NON_PENDING`), skip dispatch and reconcile via `next`/`show`. Never guess `--key`, hand-craft claim commands, or treat read as claim.
- **Script-held claim**: Only the script runs `resume`, verifies outputs, and runs `report`; blind evaluators never receive `data.brief`, `--state`, or claim commands ([`adapters.md`](adapters.md#2-statehost-boundary--continuation-modes)).

On re-dispatch (`retry`, unblock, adjudicated handoff, crash takeover), pass the verified current `attempt` from `vlv next` under existing takeover rules (not a stale brief); append <=1 wakeup line ONLY on hosts without native callbacks.

### Dedicated Container vs. Inline Coordinator Lifecycle

Whole-node gates (`can_report_done: true`, `report done`/`failed`) apply ONLY when closing the reporting node itself:
- **Dedicated container / `root` closing run**: check `can_report_done: true` before `report done`; on terminal failure, settle/stop live units and `vlv cancel` non-terminal descendants ([`adapters.md`](adapters.md#flow-d-safe-early-pruning)) before `report failed`.
- **Inline coordinator (`root` or parent hosting a pattern alongside other stages)**: do NOT wait on whole-parent `can_report_done` or call `report` on the enclosing parent; converge only pattern children, keep parent `active`, pass outcomes forward, record state via `note add` if needed.

### Human Escalation & Mutation Triggers

- **`root`-Only Human Escalation (`tree` & `answer`)**: Inspect `vlv tree --run <run_id>`. When only `open_asks` block progress, present them to the human, invite a reply in `root`, and **end turn cleanly at zero cost**. Record replies in `root` only: `vlv answer <ask_id> [--attempt <n>] --text "<t>" [--option "<o>"] [--artifact "<r>"]... [--rationale "<r>"] --as <root_id>` (`root` never calls `resume` on itself).
- **Recovery & Mutation Triggers**:
  - `amend`: update `contract` (`contract_version += 1`) or repair `broken_dep` (`--drop-after` / `--add-after`); [`references/cli-reference.md`](references/cli-reference.md#2-all-14-commands--flags).
  - `fail --target-attempt <failed_attempt>` + `retry`: recover leaf crash (`retry` bumps `retry_count += 1`, `attempt += 1`; crashed containers with `pending | active` descendants use replacement `resume`); [`adapters.md`](adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover).
  - `cancel`: stop live host units first, prune non-terminal subtree, repair `affected_dependents`; [`adapters.md`](adapters.md#flow-d-safe-early-pruning).
