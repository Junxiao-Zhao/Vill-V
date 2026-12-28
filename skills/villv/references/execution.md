# Vill-V Shared Execution Protocol

`vlv` stores task state. The host owns execution, liveness, isolation, callbacks and artifacts. Routine workers stop after §2.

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
   - [Check host support](../adapters.md#1-topology-contract) and choose enough depth at `init` (immutable). Check `tree`/`show` for existing work. Without `--new-run`, a candidate run causes `ACTIVE_RUN_EXISTS`.
   - Use slots and WIP for concurrency. Set `--max-children` only for a cumulative budget. The tightest ancestor cap limits each parent's direct children, including finished work except `cancelled`. Allow for revisions and fresh reviewers.

## 2. Core Task Model & Worker Loop

### Mandate and decisions

- The user delegates to `root`. Reuse granted decisions in the contract, plan or note. State outcome, acceptance evidence, scope, resources and authority. Distinguish investigation, implementation, publication and merge. Clarify only material gaps.
- **Mandate alignment on request.** Use this when the user asks to agree on goals or permissions, check the brief for omissions, or see a plan for confirmation before starting. This includes requests to stop at the former `Human Gate #1`. `root` checks project evidence read-only, briefs the user and waits for confirmation before `init`, dispatch or changes, even if no questions remain. Direct starts skip alignment and retain required gates.
  - Separate facts and requirements from assumptions. Restate the outcome, scope, exclusions and constraints. Challenge faulty premises, flag gaps, conflicts and feasibility risks, and offer simpler options.
  - Justify a tentative split, roles, model tiers and concurrency budget. Show the planned numeric `--max-depth` for `vlv init` and the deepest delegation chain (`root` at 0). Leave each lead's methods and staffing open.
  - Distinguish delivery from proof of acceptance. Clarify push and merge rights. Recommend an option with reasons for each material decision left to the user.
- Direct only your own children. Pass on binding limits, verified facts, inputs and counterexamples. Delegate no more authority than you hold. Leave the child's method, split and staffing to the child. Never steer its solution through suggestions, file lists or invented acceptance criteria. Justify constraints by user instructions, governing rules, safety, established contracts or real coordination needs. Accept any solution meeting those requirements.
- Decide within your grant. Refer unresolved disputes (including challenges to your own design) and decisions outside it to your immediate parent with evidence and impact. Each parent decides or relays one level up, preserving the question and options. Only `root` consults the user. Never substitute an agent ruling for required approval.
- **Child to parent**: Use `vlv` state and host callbacks. Never message or wake an ancestor directly, even on request. Parents must not solicit such messages, including progress updates.
- For a blocking decision, stay `active`. A child writes a `subtree` note on itself (`breaker:<key>`, include `attempt` and issue) and ends its turn for [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover). Ensure a return and continuation path first. A note alone cannot wake anyone.

### Worker actions

- **States**: `pending` (`resume --attempt <expected>`) -> `active` (working, waiting on children, or paused on `open` ask) -> `done` | `cancelled` (terminal) or `failed` (ancestor `retry`: `attempt += 1` -> `pending`; failed `root` self-`retry` -> `active`).
- **Contract** (`deny_unknown_fields`): `goal` (required, non-blank), `scope`, `acceptance`, `budget` (`max_depth`, `max_children`, `max_retries`), `inputs`.
- **Flat payloads & `NoteIndex`** (`--notes-limit 10` default):
  - `init`/`spawn`/`resume`/`show` return flat `data` (no `node` wrapper); `show --full` expands child reports, note bodies, `recent_events`, `subtree_asks_summary`.
  - Default `show`/`resume` omit note `content` **even when `omitted_notes == 0`**. Fetch required topics via `vlv note list --node <self> --topic "<tag>"` (raise `--limit` to `total_matching` if truncated).
  - `latest_external_note_id` / `parent_latest_external_note_id`: newest non-superseded visible note not authored by this node (insertion order, or `null`); session-local hint only (no cursor, ACK, or wakeup; edges: [`cli-reference.md` §2](cli-reference.md#2-commands--non-obvious-semantics)).
- **`report` & artifacts** (`vlv report --help` for flags):
  - Put sources and versions in `contract.inputs`, deliverables in `report.outputs`, and a concise verdict in `summary`. Keep long reports once per attempt outside disposable worktrees, e.g. `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/`. Preserve originals and link revisions when reproducibility matters.
  - With `--file`, put outstanding parent decisions in `escalations` and caveats or deferred items in `followups`. Report `done` only if the assignment stands without the decision. It satisfies `--after`, so gate decision-dependent work on actual acceptance.
  - Non-`root` `done`: needs `--attempt` + `--contract-version`; blocked by subtree open asks or `pending | active | failed` descendants. On `CONFLICT` `expected_contract_version` after `amend`, run `show <self>`, align work, and re-report with the new `contract_version`.
  - Non-`root` `failed`: needs `--attempt` (`--contract-version` ignored); allowed with `own_open_asks > 0` (auto-cancels them); blocked by `pending | active` descendants. `root`: `--attempt` optional; omit `--contract-version` on `done`.
- **Human input**: Reserve `vlv ask` for human decisions. The active gate owner (default `root`) records the ask and stays `active`. Follow-up asks are allowed. Non-root owners yield. Never report failure while awaiting input. See [human escalation](#human-escalation--mutation-triggers).
- **`note add` / `note list`** (`vlv note <subcmd> --help`):
  - `--content` is a literal string (`--content -` stores `-`; only file flags read stdin). Non-`root` (`active`) mounts **only on itself**; `active` `root` mounts on any `pending | active | failed` node. Only `root` or original author may `--supersedes` (same `run_id`, `scope`, mount `node_id`).
  - Default write `--scope run` (run-wide); `--scope subtree` limits visibility to mount `<node>` and descendants. `note list` without `--node` returns `run` notes only (`--scope subtree` needs `--node`); with `--node <id>` (when `--scope` is omitted), returns `run` + `subtree` notes on `<id>` and ancestors (never descendants).
- **Write fences & `CONFLICT`**: Terminal actors (`done | cancelled`) reject writes (only `active` `root` may supersede a `run`-scoped note on a terminal mount). `pending` non-`root` allows only `resume`. Non-`root` writes need `active` + `--attempt <n>`; with `own_open_asks > 0`, allow only `ask`, `note add <self>`, `report <self> --status failed`, `resource release`, `resource cooldown`, or `resource recover`. `fail --target-attempt <n>` fences the target; `--attempt` on `cancel`/`retry`/`amend` fences the **actor** only. On `CONFLICT` (exit `5`), check `details`: `expected_attempt` -> lease expired, stop turn; `expected_target_attempt` -> discard stale `fail`; `expected_contract_version` -> `show`, align, re-submit. Busy/locked and all other errors: [`cli-reference.md` §5](cli-reference.md#5-json-envelopes-warnings-error-codes--exit-codes).

*Routine leaf workers stop here.*

## 3. Parent & Root Scheduling Loop

- **`spawn`** (`vlv spawn --help`): needs `active` parent + `own_open_asks == 0`; returns flat `node_id, run_id, parent_id, status, attempt, contract_version, idempotent_reused, brief` (child starts `pending`, `attempt=0`, `contract_version=1`).
- **`vlv next [<parent>] [--explain]`** returns parent metadata, global non-root active WIP (`run_active_nodes`), `can_report_done`, and `ready_to_start`, `active`, `needs_action`, `waiting_deps`. Use `--explain` for `explain.blockers[]`. Parent asks suppress readiness.
- **Pre-dispatch resource leasing & health (`vlv resource`, `vlv resource --help`)**: When pools are configured, acquire leases **before** launching the host unit:
  1. **Select & lease atomically**: `vlv resource select --role <role> --acquire --for <child> [--also <slot>]... [--exclude* ...] --as <parent>` (adding `--attempt <n>` for non-`root`; named slots only: `vlv resource acquire`). On `RESOURCE_EXHAUSTED`/`CAPACITY_EXHAUSTED`/`RESOURCE_COOLDOWN` (exit `3`), zero leases are written — wait, reroute within policy, or pause (`on_exhausted`). When `select` returns a non-null `recommended_effort`, explicitly map it onto the host's effort parameter on dispatch (unless `selected.options` pins it — resource prerequisites take precedence — or you override for concrete complexity); never silently omit effort. Any driver/container exercising parent adjudication and every reviewer must run at effort **at least `high`** (raise to `high` if `recommended_effort` is lower). Match each task or slice's actual difficulty and risk to the corresponding difficulty-tiered role/model rather than routing all tasks of the same responsibility to one model.
  2. **Rollback & auto-release**: If host launch fails after acquisition, immediately run `vlv resource release --all --for <child> --as <parent>` (adding `--attempt <n>` for non-`root`). Terminal transitions (`report`, `fail`, `cancel`, `retry`) release leases atomically.
  3. **Quota cooldown & recovery**: On confirmed quota exhaustion, any `active` node calls `vlv resource cooldown` (`--for` or `--until`). After expiry (`probing` caps concurrent leases at `1` across the scope), once the single probe succeeds, call `vlv resource recover`. Check global WIP and pool health via `run_active_nodes` or `vlv resource status`.
- **Callbacks**: Reconcile via [adapters §2](../adapters.md#2-statehost-boundary--continuation-modes), starting with `vlv next <self>`. For each finished child, read `show <child>` and inspect the actual output against acceptance. Always read formal review reports. Stop once evidence suffices. For gaps, check primary receipts before targeted excerpts or `--full`. Mark missing evidence unverified.
- **Acceptance**: Recheck affected claims on the final version after integration, generation or changes in assumptions. Before accepting or dispatching dependent work, account for every escalation and material follow-up in the existing record. Resolve with evidence, accept with limits, decline with reasons or relay upward. Hold affected decisions until resolved. Neither `done` nor `can_report_done` checks these obligations.

### Goal Continuity

Before changing scope, opening a gate, waiting or closing, compare delivery to the original goal and subsequent decisions. Recover obscured commitments from the plan or `vlv trace --run <run_id>`.

- Carry unfinished commitments through contract changes. For a pause, leave the reason, responsible owner, resumption condition, explicit pause barrier (so late callbacks or resource resets do not auto-resume dispatch) and how the owner will learn of resumption in the contract, an existing plan or a note. On callbacks and recovery, check whether those conditions now hold.
- Advance independent, authorized work before waiting. An open ask on a parent blocks its own `spawn` and direct children's `resume`, even for pending children without dependencies. Account for that before opening the ask. Respect mandatory gates and keep handling unblocked work.
- Identify the blocker and next wakeup before yielding. Escalate missing wakeups. Close only after verifying delivery, explicit cancellation or agreed handoff for every outcome and satisfying the [node lifecycle](#dedicated-container-vs-inline-coordinator-lifecycle).

### Parent Re-Dispatch Rule

Reconcile live host units with `vlv next` every turn (`resumable == true` alone never authorizes dispatch):
1. If `c` is live, follow the return path in adapters §2.
2. No live unit, `c.resumable == true`, AND `own_open_asks(parent) == 0`: parent may re-dispatch with verified `c.attempt` (never claims first; new direct worker runs `vlv --as <c> resume <c> --attempt <c.attempt>` once) ONLY if:
   - **Shared (`has_children` `true`/`false`)**: adjudicated same-node handoff meeting all [`adapters.md` Flow C Branch 2b](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) checks (`next` does not read notes).
   - **`has_children == true`**: `just_unblocked || needs_attention`, unhandled child report, or confirmed container crash takeover.
   - **`has_children == false`**: `just_unblocked` (ordinary wait stays paused; leaf crashes use `fail --target-attempt -> retry -> resume`).

### Dispatch Brief Forwarding

Each claim (`--as <id>`, `--attempt`, `--contract-version`) has one owner:
- **Direct worker (initial)**: Use saved `spawn` `data.brief`; if lost or the saved brief points to a previous launcher, recover read-only via the current paired `vlv show <id> --brief` (`null` if non-`pending`; check `show --help` / pin matching `VLV_BIN` if missing). Before forwarding `data.brief` **verbatim**, verify all four hold: `parent_open_asks == 0`, `next` lists the node in `ready_to_start`, parent-child ownership and current `contract`/`contract_version` match, and no live host unit exists. Put host-allowed nested dispatch authorization in the **outer delegation message** (never edit `data.brief`). If `data.brief` is `null` (e.g., `IDEMPOTENT_REUSE_NON_PENDING`), skip dispatch and reconcile via `next`/`show`. Never guess `--key`, hand-craft claim commands, or treat read as claim.
- **Script-held claim**: script alone runs `resume`/verify/`report`; blind evaluators never get `data.brief`, `--state`, or claim commands ([`adapters.md` §2](../adapters.md#2-statehost-boundary--continuation-modes)).

On re-dispatch, pass the verified current `attempt` from `vlv next` (never a stale brief).

### Dedicated Container vs. Inline Coordinator Lifecycle

Whole-node gates (`can_report_done: true`, `report done`/`failed`) apply only when closing the reporting node itself:
- **Dedicated container / `root` closing run**: verify `can_report_done: true` before `report done`; on terminal failure, stop live units and `vlv cancel` non-terminal descendants ([`adapters.md` Flow D](../adapters.md#flow-d-safe-early-pruning)) before `report failed`.
- **Inline coordinator**: do NOT wait on whole-parent `can_report_done` or `report` the enclosing parent; converge only pattern children, keep parent `active`, pass outcomes forward, and record state via `note add` if needed.

### Human Escalation & Mutation Triggers

- **Only `root` presents open asks.** Read the original questions and options from `data.open_asks[]` in `vlv tree --run <run_id>`. Preserve them when asking the user. Prefer the harness's native question tool only when running in its main thread. If the tool is unavailable or `root` runs in a child thread, use plain text. If only open asks block progress, **end the turn cleanly** while awaiting a reply.
- **Only `root` records the user's actual reply.** Run `vlv answer <ask_id> --text "<t>" [--option "<o>"] ... --as <root_id>` (`vlv answer --help`; include `--option` only when selected). The `root` never calls `resume` on itself.
- **Mutations**: `amend` (contract `contract_version += 1` or `--drop-after`/`--add-after`: [`cli-reference.md` §2](cli-reference.md#2-commands--non-obvious-semantics)); `fail --target-attempt <n>` + `retry` (leaf crash; containers with `pending | active` descendants use replacement `resume`: [`adapters.md` Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover)); `cancel` (stop live units first, prune subtree, repair `affected_dependents`: [`adapters.md` Flow D](../adapters.md#flow-d-safe-early-pruning)).
