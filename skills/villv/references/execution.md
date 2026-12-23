# Vill-V Shared Execution Protocol

Shared runtime-agnostic execution protocol for `villv` and sibling Vill-V skills. `villv` separates durable task state (`vlv` CLI) from host execution; agents drive the host harness.

Routine leaf workers stop after §2: routine leaf ops (`resume`, `report`, `ask`, `note add`, `note list` for required topics or `omitted_notes > 0`, `amend` `CONFLICT` on `report done`) and own-ledger `--supersedes` in [`review-loop`](../../review-loop/SKILL.md) do NOT need [`cli-reference.md`](cli-reference.md) or [`adapters.md`](../adapters.md).

## 1. Launcher & Entry Routing

- **Launcher**: POSIX `<VILLV_SKILL_DIR>/bin/vlv` or Windows (`pwsh` 7.3+) `<VILLV_SKILL_DIR>/bin/vlv.ps1`. Pass `--state <dir>` (`VLV_STATE` fallback only) and `--as <actor>` on writes except `init` (`root` answers asks with `--as <root_id>`). Use a fresh `--state <dir>` for new runs; continue existing runs in their original dir with the paired launcher and `VLV_BIN`. Version/schema mismatch or matrix: [`cli-reference.md` §1](cli-reference.md#1-version-launcher--environment-variables).

Pick one route (one owner per `--as <id>`, `--attempt`, `--contract-version`):

1. **New non-`root` dispatch (`<id>`, `--attempt` in brief)**:
   - **Direct claim**: run the brief's `vlv --state <dir> --as <id> resume <id> --attempt <expected>` as your first command, once. It increments `attempt`; use only its returned `attempt` and `contract_version` for subsequent writes (if amended later, see §2). **Never call `init`.**
   - **Script-held claim**: script alone runs `resume`/`report` ([`adapters.md` §2](../adapters.md#2-statehost-boundary--continuation-modes)).
2. **In-place continuation (`active` unit, same session)**: keep your `attempt` and **never re-claim (`resume`)**; refresh `show <self>` if `contract_version` changed and read notes via `note list` ([`adapters.md` §2 Case 3](../adapters.md#2-statehost-boundary--continuation-modes)).
3. **Compaction / cold recovery (read-only)**:
   - Keep: `[villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>`
   - Read via `vlv show <id>` (`--full` only for history, `recent_events`, child reports, or `subtree_asks_summary`); **never `resume` to inspect or copy `attempt` from `show`/`next`**. Re-read `latest_external_note_id`.
   - Non-`root`: write only with your own `resume` `attempt`; if lost/mismatched with `show`, stop turn.
   - `root`: omits `--attempt` on writes; if `<id>`/`<run_id>` lost, run `vlv tree` (`--run`/`--all`/`--node`), then `show <id>`. **Never call `init`.**
4. **Fresh `root` launch**:
   - Before choosing depth/concurrency, [check dispatch options](../adapters.md#1-topology-contract) per stage and who assigns/accepts work. Depth at `init` cannot be raised later:
     `vlv init --goal "<g>" [--max-depth <n>] [--workspace <dir>] [--max-children <n>] [--max-retries <n>] [--notify <cmd>] [--new-run] [--contract <f|->]`
   - Host controls concurrency. `--max-children` caps each parent's cumulative non-`cancelled` direct children (`pending`/`active`/`done`/`failed` all count; `cancel` frees a slot; smallest cap on that parent or its ancestors applies; [`cli-reference.md` §4](cli-reference.md#4-budgets--scheduling-predicates)).
   - Without `--new-run`, `init` rejects `ACTIVE_RUN_EXISTS` if an `active`/`failed` root exists; check `tree`/`show` first.
   - **Hierarchical delegation rule**: each manager sets goal, resources/inputs, scope/boundaries, and acceptance for its direct reports, appoints and directs only its own direct reports (no skip-level directives; cross-tree policy updates flow via `run`-scoped notes), and leaves lower-layer staffing to each direct lead.

## 2. Core Task Model & Worker Loop

- **Boundary**: `vlv` owns durable task state (zero host handles); host owns execution units, liveness, termination, isolation, callbacks, and artifact storage.
- **States**: `pending` (`resume --attempt <expected>`) -> `active` (working, waiting on children, or paused on `open` ask) -> `done` | `cancelled` (terminal) or `failed` (ancestor `retry`: `attempt += 1` -> `pending`; failed `root` self-`retry` -> `active`).
- **Contract** (`deny_unknown_fields`): `goal` (required, non-blank), `scope`, `acceptance`, `budget` (`max_depth`, `max_children`, `max_retries`), `inputs`.
- **Flat payloads & `NoteIndex`** (`--notes-limit 10` default):
  - `init`/`spawn`/`resume`/`show` return flat `data` (no `node` wrapper); `show --full` expands child reports, note bodies, `recent_events`, `subtree_asks_summary`.
  - Default `show`/`resume` omit note `content` **even when `omitted_notes == 0`**. Fetch required topics via `vlv note list --node <self> --topic "<tag>"` (raise `--limit` to `total_matching` if truncated).
  - `latest_external_note_id` / `parent_latest_external_note_id`: newest non-superseded visible note not authored by this node (insertion order, or `null`); session-local hint only (no cursor, ACK, or wakeup; edges: [`cli-reference.md` §2](cli-reference.md#2-all-15-commands--flags)).
- **`report` & artifacts**:
  `vlv report <self> (--file <path|-> | --status <done|failed> --summary "<t>" [--output <s>]...) --as <self> [--attempt <n>] [--contract-version <v>]`
  - Write long reports once to a persistent path per attempt (e.g., `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/<file>.md`; CLI does not manage dirs/retention) surviving worktree cleanup. Put known key upstream files/versions in `contract.inputs`, deliverables in `report.outputs` (referencing/loading a path ≠ usage/decision impact), and a concise `summary` (no duplicate body). When reproducibility matters, preserve reported originals and save revisions to new paths citing the prior version. Parents inspect artifacts against acceptance (`status: "done"` ≠ approval).
  - Non-`root` `done`: needs `--attempt` + `--contract-version`; blocked by subtree open asks or `pending | active | failed` descendants. On `CONFLICT` `expected_contract_version` after `amend`, run `show <self>`, align work, and re-report with the new `contract_version`.
  - Non-`root` `failed`: needs `--attempt` (`--contract-version` ignored); allowed with `own_open_asks > 0` (auto-cancels them); blocked by `pending | active` descendants.
  - `root`: `--attempt` optional; omit `--contract-version` on `done`.
- **`ask`**: `vlv ask <self> [--attempt <n>] --question "<q>" [--option "<o>"]... [--context-ref "<r>"]... --as <self>`. Stay `active` (follow-up asks allowed). Non-`root` nodes end their turn. The `root` follows [Human Escalation](#human-escalation--mutation-triggers). **Never `report failed` while awaiting human input.**
- **`note add` / `note list`**:
  `vlv note add <node> [--attempt <n>] --content "<t>" [--scope run|subtree] [--topic "<tag>"] [--supersedes <old_id>] --as <actor>`
  `vlv note list [--run <run_id>] [--node <node_id>] [--scope run|subtree] [--topic "<tag>"] [--include-superseded] [--limit <n>]`
  - Pass text as one arg (`--content "$json"`); `--content -` stores a literal hyphen (file flags such as `--file -` and `--contract -` read stdin).
  - **Mount**: non-`root` (`active`) mounts **only on itself**; `active` `root` mounts on any `pending | active | failed` node. Only `root` or original author may `--supersedes` (same `run_id`, `scope`, mount `node_id`).
  - **Scope vs. visibility**: default write `--scope run` (visible run-wide); `--scope subtree` limits visibility to mount `<node>` and descendants. `note list` without `--node` returns `run` notes only (`--scope subtree` needs `--node`). With `--node <id>`, omitting `--scope` returns the union visible *to* `<id>` (`run` + `subtree` mounted on `<id>` or ancestors); explicit `--scope` filters that set.
- **Write fences & `CONFLICT`**: Terminal actors (`done | cancelled`) reject writes (only `active` `root` may supersede a `run`-scoped note on a terminal mount). `pending` non-`root` allows only `resume`. Non-`root` writes need `active` + `--attempt <n>`; with `own_open_asks > 0`, allow only `ask`, `note add <self>`, `report <self> --status failed`, `resource release`, `resource cooldown`, or `resource recover`. `fail --target-attempt <n>` fences the target; `--attempt` on `cancel`/`retry`/`amend` fences the **actor** only. On `CONFLICT` (exit `5`), check `details`: `expected_attempt` -> lease expired, stop turn; `expected_target_attempt` -> discard stale `fail`; `expected_contract_version` -> `show`, align, re-submit. Busy/locked and all other errors: [`cli-reference.md` §5](cli-reference.md#5-json-envelopes-warnings-error-codes--exit-codes).

*Routine leaf workers stop here.*

## 3. Parent & Root Scheduling Loop

- **`spawn`**: `vlv spawn <parent> [--attempt <n>] (--contract <f|-> | --goal "<g>" [--scope "<s>"] [--acceptance "<a>"] [--max-depth <n>] [--max-children <n>] [--max-retries <n>]) [--after <id>]... [--key <idem>] --as <parent>` — needs `active` parent + `own_open_asks == 0`; returns flat `node_id, run_id, parent_id, status, attempt, contract_version, idempotent_reused, brief` (child starts `pending`, `attempt=0`, `contract_version=1`).
- **`vlv next [<parent>] [--explain]`**: Returns `parent_id`, `parent_status`, `parent_attempt`, `parent_contract_version`, `parent_latest_external_note_id`, `parent_open_asks`, `run_active_nodes` (global count of non-`root` `active` nodes across the run for WIP visibility), `can_report_done` (`active` parent, `0` subtree open asks, `0` `pending | active | failed` descendants), 4 direct-child buckets (`ready_to_start` withheld with `PARENT_OPEN_ASKS_BLOCKING` if `parent_open_asks > 0`; `active` with `has_children`, `own_open_asks`, `subtree_open_asks`, `resumable`, `just_unblocked`, `needs_attention`; `needs_action` for `failed`/`broken_dep`; `waiting_deps` with `unsatisfied_deps`), and `explain.blockers[]` only with `--explain`. **Verify `can_report_done: true`** — never infer completion from empty buckets.
- **Pre-dispatch resource leasing & health (`vlv resource`)**: When resource pools are configured, acquire leases **before** launching the host unit:
  1. **Select & lease atomically**: `vlv resource select --role <role> --acquire --for <child> [--also <slot>]... [--exclude <res_id>]... [--exclude-model <model>]... --as <parent> [--attempt <p_att>]` (for named slots only, use `vlv resource acquire <slot>... --for <child>`). On `RESOURCE_EXHAUSTED` / `CAPACITY_EXHAUSTED` / `RESOURCE_COOLDOWN` (exit `3`), zero leases are written — wait, reroute within role policy, or pause (`on_exhausted`). When `select` returns a non-null `recommended_effort`, explicitly map it onto the host's effort parameter on dispatch (unless `selected.options` already pins that parameter — resource prerequisites take precedence — or you explicitly override it for concrete task complexity); never omit the effort parameter and silently fall back to a provider's high-cost default.
  2. **Rollback on host launch failure**: if the host rejects or fails to launch the unit after acquisition, release the pre-dispatch leases with `vlv resource release --all --for <child> --as <parent> [--attempt <p_att>]`.
  3. **Quota cooldown & recovery**: on confirmed quota exhaustion, any `active` node calls `vlv resource cooldown <target> [--scope auto|resource|quota-group|provider] (--until <RFC3339> | --for <dur>) --reason "<t>" --as <actor> [--attempt <n>]`. After expiry (`probing` state caps concurrent leases at `1` across the scope), once the single probe succeeds, call `vlv resource recover <target> [--scope ...] --as <actor> [--attempt <n>]`.
  4. **Auto-release & global load**: `report`, `fail`, `cancel`, and `retry` release leases atomically in the same transaction (`released_leases[]`). Check global WIP and pool health via `run_active_nodes` (on every `vlv next`) or `vlv resource status`.
- **Callback & read stop rule**: Start intact-context callbacks with `vlv next <self>` ([`adapters.md` §2 Case 1](../adapters.md#2-statehost-boundary--continuation-modes)): check `parent_id`, `parent_status == "active"`, host unit, and `attempt == parent_attempt`; refresh `show <self>` if `parent_contract_version` changed, `note list` if `parent_latest_external_note_id` changed (query rulings by topic & breaker ID), and `show <child>` + required artifacts on completion. Stop once evidence decides the next step; on gaps/contradictions, name the missing fact, check primary artifacts/receipts, then only the targeted child snippet (`--full` only for history, `subtree_asks_summary`, or batch reports; formal reviews always read the primary report).

### Goal Continuity

Before changing scope, opening a gate, waiting or closing, compare the original assignment and subsequent user decisions with the work actually delivered. If an amendment obscures the original goal, consult the referenced plan or the contract events in `vlv trace --run <run_id>`. Even `can_report_done: true` cannot detect an omitted batch or an unmet acceptance criterion.

- Carry unfinished commitments through contract changes. For a pause, leave the reason, responsible owner, resumption condition, explicit pause barrier (so late callbacks or resource resets do not auto-resume dispatch) and how the owner will learn of resumption in the contract, an existing plan or a note. On callbacks and recovery, check whether those conditions now hold.
- Advance independent, authorized work before waiting. An open ask on a parent blocks its own `spawn` and direct children's `resume`, even for pending children without dependencies. Account for that before opening the ask. Respect mandatory gates and keep handling unblocked work.
- When yielding, identify the actual blocker and next wakeup. If no wakeup exists, tell the user what must restart the work. Close successfully only after verifying delivery, explicit cancellation or an agreed handoff for each entrusted outcome, as well as the [node lifecycle](#dedicated-container-vs-inline-coordinator-lifecycle).

### Parent Re-Dispatch Rule

Reconcile live host units with `vlv next` every turn (`resumable == true` alone never authorizes dispatch):
1. Live host unit exists for `c` -> wait for callback.
2. No live unit, `c.resumable == true`, AND `own_open_asks(parent) == 0`: parent may re-dispatch with verified `c.attempt` (never claims first; new direct worker runs `vlv --as <c> resume <c> --attempt <c.attempt>` once) ONLY if:
   - **Shared (`has_children` `true`/`false`)**: adjudicated same-node handoff meeting all [`adapters.md` Flow C Branch 2b](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) checks (`next` does not read notes).
   - **`has_children == true`**: `just_unblocked || needs_attention`, unhandled child report, or confirmed container crash takeover.
   - **`has_children == false`**: `just_unblocked` (ordinary wait stays paused; leaf crashes use `fail --target-attempt -> retry -> resume`).

### Dispatch Brief Forwarding

Each claim (`--as <id>`, `--attempt`, `--contract-version`) has one owner:
- **Direct worker (initial)**: Use saved `spawn` `data.brief`; if lost or the saved brief points to a previous launcher, recover read-only via the current paired `vlv show <id> --brief` (`null` if non-`pending`; check `show --help` / pin matching `VLV_BIN` if missing). Before forwarding `data.brief` **verbatim**, verify all four hold: `parent_open_asks == 0`, `next` lists the node in `ready_to_start`, parent-child ownership and current `contract`/`contract_version` match, and no live host unit exists. Put host-allowed nested dispatch authorization in the **outer delegation message** (never edit `data.brief`). If `data.brief` is `null` (e.g., `IDEMPOTENT_REUSE_NON_PENDING`), skip dispatch and reconcile via `next`/`show`. Never guess `--key`, hand-craft claim commands, or treat read as claim.
- **Script-held claim**: script alone runs `resume`/verify/`report`; blind evaluators never get `data.brief`, `--state`, or claim commands ([`adapters.md` §2](../adapters.md#2-statehost-boundary--continuation-modes)).

On re-dispatch, pass verified current `attempt` from `vlv next` (never a stale brief); append ≤1 wakeup line only on hosts without native callbacks.

### Dedicated Container vs. Inline Coordinator Lifecycle

Whole-node gates (`can_report_done: true`, `report done`/`failed`) apply only when closing the reporting node itself:
- **Dedicated container / `root` closing run**: verify `can_report_done: true` before `report done`; on terminal failure, stop live units and `vlv cancel` non-terminal descendants ([`adapters.md` Flow D](../adapters.md#flow-d-safe-early-pruning)) before `report failed`.
- **Inline coordinator**: do NOT wait on whole-parent `can_report_done` or `report` the enclosing parent; converge only pattern children, keep parent `active`, pass outcomes forward, and record state via `note add` if needed.

### Human Escalation & Mutation Triggers

- **Only `root` presents open asks.** Read the original questions and options from `data.open_asks[]` in `vlv tree --run <run_id>`. Preserve them when asking the user. Prefer the harness's native question tool only when running in its main thread. If the tool is unavailable or `root` runs in a child thread, use plain text. If only open asks block progress, **end the turn cleanly** while awaiting a reply.
- **Only `root` records the user's actual reply.** Run `vlv answer <ask_id> [--attempt <n>] --text "<t>" [--option "<o>"] [--artifact "<r>"]... [--rationale "<r>"] --as <root_id>` for the matching ask. Include `--option` only when the user selected one. The `root` never calls `resume` on itself.
- **Mutations**: `amend` (contract `contract_version += 1` or `--drop-after`/`--add-after`: [`cli-reference.md` §2](cli-reference.md#2-all-15-commands--flags)); `fail --target-attempt <n>` + `retry` (leaf crash; containers with `pending | active` descendants use replacement `resume`: [`adapters.md` Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover)); `cancel` (stop live units first, prune subtree, repair `affected_dependents`: [`adapters.md` Flow D](../adapters.md#flow-d-safe-early-pruning)).
