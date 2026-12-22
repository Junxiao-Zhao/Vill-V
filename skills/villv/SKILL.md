---
name: villv
description: High-fan-out parallel work, multi-shard audits, dependency DAGs, cross-round review loops, and resumable multi-agent workflows needing human gates. Durable task trees via vlv CLI with CAS attempt fences, shared notes, and root-only human escalation.
---

# Vill-V — Hierarchical Multi-Agent Orchestration Kernel

`villv` separates durable task state (`vlv` CLI) from host execution; agents drive the host harness.

## 1. Quick Start & Entry Routing

- **Launcher**: POSIX `<SKILL_DIR>/bin/vlv` or Windows (`pwsh` 7.3+) `<SKILL_DIR>/bin/vlv.ps1`. Pass `--state <dir>` (`VLV_STATE` fallback only) and `--as <actor>` on writes except `init` (`root` answers asks with `--as <root_id>`). Use a fresh `--state <dir>` for new runs; continue existing runs in their original dir with the paired launcher and `VLV_BIN`. Version/schema mismatch or matrix: [`cli-reference.md` §1](references/cli-reference.md#1-version-launcher--environment-variables).

Pick one route (one owner per `--as <id>`, `--attempt`, `--contract-version`):

1. **New non-`root` dispatch (`<id>`, `--attempt` in brief)**:
   - **Direct claim**: run the brief's `vlv --state <dir> --as <id> resume <id> --attempt <expected>` as your first command, once. It increments `attempt`; use only its returned `attempt` and `contract_version` for subsequent writes (if amended later, see §3). **Never call `init`.**
   - **Script-held claim**: script alone runs `resume`/`report` ([`adapters.md` §2](adapters.md#2-statehost-boundary--continuation-modes)).
2. **In-place continuation (`active` unit, same session)**: keep your `attempt` and **never re-claim (`resume`)**; refresh `show <self>` if `contract_version` changed and read notes via `note list` ([`adapters.md` §2 Case 3](adapters.md#2-statehost-boundary--continuation-modes)).
3. **Compaction / cold recovery (read-only)**:
   - Keep: `[villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>`
   - Read via `vlv show <id>` (`--full` only for history, `recent_events`, child reports, or `subtree_asks_summary`); **never `resume` to inspect or copy `attempt` from `show`/`next`**. Re-read `latest_external_note_id`.
   - Non-`root`: write only with your own `resume` `attempt`; if lost/mismatched with `show`, stop turn.
   - `root`: omits `--attempt` on writes; if `<id>`/`<run_id>` lost, run `vlv tree` (`--run`/`--all`/`--node`), then `show <id>`. **Never call `init`.**
4. **Fresh `root` launch**:
   - Before choosing depth/concurrency, [check dispatch options](adapters.md#1-topology-contract) per stage and who assigns/accepts work. Depth at `init` cannot be raised later:
     `vlv init --goal "<g>" [--max-depth <n>] [--workspace <dir>] [--max-children <n>] [--max-retries <n>] [--notify <cmd>] [--new-run] [--contract <f|->]`
   - Host controls concurrency. `--max-children` caps each parent's cumulative non-`cancelled` direct children (`pending`/`active`/`done`/`failed` all count; `cancel` frees a slot; smallest cap on that parent or its ancestors applies; [`cli-reference.md` §4](references/cli-reference.md#4-budgets--scheduling-predicates)).
   - Without `--new-run`, `init` rejects `ACTIVE_RUN_EXISTS` if an `active`/`failed` root exists; check `tree`/`show` first.

## 2. Reference Routing (Load on Demand)

Routine leaf ops (`resume`, `report`, `ask`, `note add`, `note list` for required topics or `omitted_notes > 0`, `amend` `CONFLICT` on `report done`) and own-ledger `--supersedes` in [`patterns/review-loop.md`](patterns/review-loop.md) do NOT need [`cli-reference.md`](references/cli-reference.md).

| Role / Trigger | Load |
| :--- | :--- |
| Routine leaf worker | **`SKILL.md` §§1–3 only (stop after §3)** |
| `root` / parent (topology, host map, notify, handoff, crash, prune) | [`adapters.md`](adapters.md) |
| Version/schema matrix, command shapes, `show --full`/`--brief`, `trace`, note-hint edges, flags, axioms, errors | [`references/cli-reference.md`](references/cli-reference.md) |
| Partitions, DAGs, review | [`patterns/fan-out.md`](patterns/fan-out.md), [`patterns/pipeline.md`](patterns/pipeline.md), [`patterns/review-loop.md`](patterns/review-loop.md) |
| Negative result accepted; evidence steers next step/stop | [`patterns/research-loop.md`](patterns/research-loop.md) |
| Winner required | [`patterns/best-of-n.md`](patterns/best-of-n.md) (independent) or [`patterns/explore.md`](patterns/explore.md) (shared findings) |

## 3. Core Task Model & Worker Loop

- **Boundary**: `vlv` owns durable task state (zero host handles); host owns execution units, liveness, termination, isolation, callbacks, and artifact storage.
- **States**: `pending` (`resume --attempt <expected>`) -> `active` (working, waiting on children, or paused on `open` ask) -> `done` | `cancelled` (terminal) or `failed` (ancestor `retry`: `attempt += 1` -> `pending`; failed `root` self-`retry` -> `active`).
- **Contract** (`deny_unknown_fields`): `goal` (required, non-blank), `scope`, `acceptance`, `budget` (`max_depth`, `max_children`, `max_retries`), `inputs`.
- **Flat payloads & `NoteIndex`** (`--notes-limit 10` default):
  - `init`/`spawn`/`resume`/`show` return flat `data` (no `node` wrapper); `show --full` expands child reports, note bodies, `recent_events`, `subtree_asks_summary`.
  - Default `show`/`resume` omit note `content` **even when `omitted_notes == 0`**. Fetch required topics via `vlv note list --node <self> --topic "<tag>"` (raise `--limit` to `total_matching` if truncated).
  - `latest_external_note_id` / `parent_latest_external_note_id`: newest non-superseded visible note not authored by this node (insertion order, or `null`); session-local hint only (no cursor, ACK, or wakeup; edges: [`cli-reference.md` §2](references/cli-reference.md#2-all-15-commands--flags)).
- **`report` & artifacts**:
  `vlv report <self> (--file <path|-> | --status <done|failed> --summary "<t>" [--output <s>]...) --as <self> [--attempt <n>] [--contract-version <v>]`
  - Write long reports once to a persistent path per attempt (e.g., `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/<file>.md`; CLI does not manage dirs/retention) surviving worktree cleanup. Put known key upstream files/versions in `contract.inputs`, deliverables in `report.outputs` (referencing/loading a path ≠ usage/decision impact), and a concise `summary` (no duplicate body). When reproducibility matters, preserve reported originals and save revisions to new paths citing the prior version. Parents inspect artifacts against acceptance (`status: "done"` ≠ approval).
  - Non-`root` `done`: needs `--attempt` + `--contract-version`; blocked by subtree open asks or `pending | active | failed` descendants. On `CONFLICT` `expected_contract_version` after `amend`, run `show <self>`, align work, and re-report with the new `contract_version`.
  - Non-`root` `failed`: needs `--attempt` (`--contract-version` ignored); allowed with `own_open_asks > 0` (auto-cancels them); blocked by `pending | active` descendants.
  - `root`: `--attempt` optional; omit `--contract-version` on `done`.
- **`ask`**: `vlv ask <self> [--attempt <n>] --question "<q>" [--option "<o>"]... [--context-ref "<r>"]... --as <self>`. Keeps `active` (follow-up asks allowed); end turn cleanly. **Never `report failed` while awaiting human input.**
- **`note add` / `note list`**:
  `vlv note add <node> [--attempt <n>] --content "<t>" [--scope run|subtree] [--topic "<tag>"] [--supersedes <old_id>] --as <actor>`
  `vlv note list [--run <run_id>] [--node <node_id>] [--scope run|subtree] [--topic "<tag>"] [--include-superseded] [--limit <n>]`
  - Pass text as one arg (`--content "$json"`); `--content -` stores a literal hyphen (file flags such as `--file -` and `--contract -` read stdin).
  - **Mount**: non-`root` (`active`) mounts **only on itself**; `active` `root` mounts on any `pending | active | failed` node. Only `root` or original author may `--supersedes` (same `run_id`, `scope`, mount `node_id`).
  - **Scope vs. visibility**: default write `--scope run` (visible run-wide); `--scope subtree` limits visibility to mount `<node>` and descendants. `note list` without `--node` returns `run` notes only (`--scope subtree` needs `--node`). With `--node <id>`, omitting `--scope` returns the union visible *to* `<id>` (`run` + `subtree` mounted on `<id>` or ancestors); explicit `--scope` filters that set.
- **Write fences & `CONFLICT`**: Terminal actors (`done | cancelled`) reject writes (only `active` `root` may supersede a `run`-scoped note on a terminal mount). `pending` non-`root` allows only `resume`. Non-`root` writes need `active` + `--attempt <n>`; with `own_open_asks > 0`, allow only `ask`, `note add <self>`, or `report <self> --status failed`. `fail --target-attempt <n>` fences the target; `--attempt` on `cancel`/`retry`/`amend` fences the **actor** only. On `CONFLICT` (exit `5`), check `details`: `expected_attempt` -> lease expired, stop turn; `expected_target_attempt` -> discard stale `fail`; `expected_contract_version` -> `show`, align, re-submit. Busy/locked and all other errors: [`cli-reference.md` §5](references/cli-reference.md#5-json-envelopes-warnings-error-codes--exit-codes).

## 4. Parent & Root Scheduling Loop

- **`spawn`**: `vlv spawn <parent> [--attempt <n>] (--contract <f|-> | --goal "<g>" [--scope "<s>"] [--acceptance "<a>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]) [--after <id>]... [--key <idem>] --as <parent>` — needs `active` parent + `own_open_asks == 0`; returns flat `node_id, run_id, parent_id, status, attempt, contract_version, idempotent_reused, brief` (child starts `pending`, `attempt=0`, `contract_version=1`).
- **`vlv next [<parent>] [--explain]`**: Returns `parent_id`, `parent_status`, `parent_attempt`, `parent_contract_version`, `parent_latest_external_note_id`, `parent_open_asks`, `can_report_done` (`active` parent, `0` subtree open asks, `0` `pending | active | failed` descendants), 4 direct-child buckets (`ready_to_start` withheld with `PARENT_OPEN_ASKS_BLOCKING` if `parent_open_asks > 0`; `active` with `has_children`, `own_open_asks`, `subtree_open_asks`, `resumable`, `just_unblocked`, `needs_attention`; `needs_action` for `failed`/`broken_dep`; `waiting_deps` with `unsatisfied_deps`), and `explain.blockers[]` only with `--explain`. **Verify `can_report_done: true`** — never infer completion from empty buckets.
- **Callback & read stop rule**: Start intact-context callbacks with `vlv next <self>` ([`adapters.md` §2 Case 1](adapters.md#2-statehost-boundary--continuation-modes)): check `parent_id`, `parent_status == "active"`, host unit, and `attempt == parent_attempt`; refresh `show <self>` if `parent_contract_version` changed, `note list` if `parent_latest_external_note_id` changed (query rulings by topic & breaker ID), and `show <child>` + required artifacts on completion. Stop once evidence decides the next step; on gaps/contradictions, name the missing fact, check primary artifacts/receipts, then only the targeted child snippet (`--full` only for history, `subtree_asks_summary`, or batch reports; formal reviews always read the primary report).

### Parent Re-Dispatch Rule

Reconcile live host units with `vlv next` every turn (`resumable == true` alone never authorizes dispatch):
1. Live host unit exists for `c` -> wait for callback.
2. No live unit, `c.resumable == true`, AND `own_open_asks(parent) == 0`: parent may re-dispatch with verified `c.attempt` (never claims first; new direct worker runs `vlv --as <c> resume <c> --attempt <c.attempt>` once) ONLY if:
   - **Shared (`has_children` `true`/`false`)**: adjudicated same-node handoff meeting all [`adapters.md` Flow C Branch 2b](adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) checks (`next` does not read notes).
   - **`has_children == true`**: `just_unblocked || needs_attention`, unhandled child report, or confirmed container crash takeover.
   - **`has_children == false`**: `just_unblocked` (ordinary wait stays paused; leaf crashes use `fail --target-attempt -> retry -> resume`).

### Dispatch Brief Forwarding

Each claim (`--as <id>`, `--attempt`, `--contract-version`) has one owner:
- **Direct worker (initial)**: Use saved `spawn` `data.brief`; if lost or the saved brief points to a previous launcher, recover read-only via the current paired `vlv show <id> --brief` (`null` if non-`pending`; check `show --help` / pin matching `VLV_BIN` if missing). Before forwarding `data.brief` **verbatim**, verify all four hold: `parent_open_asks == 0`, `next` lists the node in `ready_to_start`, parent-child ownership and current `contract`/`contract_version` match, and no live host unit exists. Put host-allowed nested dispatch authorization in the **outer delegation message** (never edit `data.brief`). If `data.brief` is `null` (e.g., `IDEMPOTENT_REUSE_NON_PENDING`), skip dispatch and reconcile via `next`/`show`. Never guess `--key`, hand-craft claim commands, or treat read as claim.
- **Script-held claim**: script alone runs `resume`/verify/`report`; blind evaluators never get `data.brief`, `--state`, or claim commands ([`adapters.md` §2](adapters.md#2-statehost-boundary--continuation-modes)).

On re-dispatch, pass verified current `attempt` from `vlv next` (never a stale brief); append ≤1 wakeup line only on hosts without native callbacks.

### Dedicated Container vs. Inline Coordinator Lifecycle

Whole-node gates (`can_report_done: true`, `report done`/`failed`) apply only when closing the reporting node itself:
- **Dedicated container / `root` closing run**: verify `can_report_done: true` before `report done`; on terminal failure, stop live units and `vlv cancel` non-terminal descendants ([`adapters.md` Flow D](adapters.md#flow-d-safe-early-pruning)) before `report failed`.
- **Inline coordinator**: do NOT wait on whole-parent `can_report_done` or `report` the enclosing parent; converge only pattern children, keep parent `active`, pass outcomes forward, and record state via `note add` if needed.

### Human Escalation & Mutation Triggers

- **`root`-only escalation**: Check `vlv tree --run <run_id>`. If only `open_asks` block, present them to the human, invite a reply in `root`, and **end turn cleanly**. Answer in `root` only: `vlv answer <ask_id> [--attempt <n>] --text "<t>" [--option "<o>"] [--artifact "<r>"]... [--rationale "<r>"] --as <root_id>` (`root` never calls `resume` on itself).
- **Mutations**: `amend` (contract `contract_version += 1` or `--drop-after`/`--add-after`: [`cli-reference.md` §2](references/cli-reference.md#2-all-15-commands--flags)); `fail --target-attempt <n>` + `retry` (leaf crash; containers with `pending | active` descendants use replacement `resume`: [`adapters.md` Flow C](adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover)); `cancel` (stop live units first, prune subtree, repair `affected_dependents`: [`adapters.md` Flow D](adapters.md#flow-d-safe-early-pruning)).
