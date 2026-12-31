# Vill-V Shared Execution Protocol

`vlv` stores task state; the host owns execution, liveness, isolation, callbacks and artifacts. Routine workers stop at §2.

## 1. Launcher & Entry Routing

- **Launcher**: POSIX `<VILLV_SKILL_DIR>/bin/vlv` or Windows `<VILLV_SKILL_DIR>/bin/vlv.ps1` (`pwsh` 7.3+). Pass `--state <dir>` (`VLV_STATE` fallback only) and `--as <actor>` except `init` (`root` answers with `--as <root_id>`). New runs use fresh `--state`; existing runs continue in place with paired launcher/`VLV_BIN`. Version/schema: [`cli-reference.md` §1](cli-reference.md#1-version-launcher--environment-variables).

Pick one route (one owner per `--as <id>`, `--attempt`, `--contract-version`):

1. **New non-`root` dispatch (`<id>`, `--attempt` in brief)**:
   - **Direct claim**: run brief's `vlv --state <dir> --as <id> resume <id> --attempt <expected>` first, once; later writes use its `attempt`/`contract_version` (amended: §2). **Never call `init`.**
   - **Script-held claim**: script alone runs `resume`/`report` ([`adapters.md` §2](../adapters.md#2-statehost-boundary--continuation-modes)).
2. **In-place continuation (`active`, same session)**: keep `attempt`, **never `resume`**; refresh `show <self>` if `contract_version` changed; notes via `note list` ([`adapters.md` §2 Case 3](../adapters.md#2-statehost-boundary--continuation-modes)).
3. **Compaction / cold recovery (read-only)**:
   - Keep: `[villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>`
   - Read via `vlv show <id>` (`--full` only for history, `recent_events`, child reports, `subtree_asks_summary`); **never `resume` to inspect or copy `attempt` from `show`/`next`**; re-read `latest_external_note_id`.
   - Non-`root`: write only with your own `resume` `attempt`; if lost/mismatched with `show`, stop turn.
   - `root`: omits `--attempt` on writes; if `<id>`/`<run_id>` lost, run `vlv tree` (`--run`/`--all`/`--node`), then `show <id>`. **Never call `init`.**
4. **Fresh `root` launch**:
   - [Check host support](../adapters.md#1-topology-contract) and set enough depth at `init` (immutable). Check `tree`/`show`; without `--new-run` a candidate run causes `ACTIVE_RUN_EXISTS`.
   - Use WIP and real limits for concurrency; set `--max-children` only for a cumulative budget. Tightest ancestor cap limits direct children, counting finished work except `cancelled`; leave room for revisions/fresh reviews.

## 2. Core Task Model & Worker Loop

### Mandate and decisions

- The user delegates to `root`. Reuse grants in contract, plan or note. State scope, goal, acceptance evidence and resources. Distinguish authority to investigate, implement, publish and merge; clarify only material gaps.
- **Mandate alignment on request.** When asked to align goals or permissions, check the brief for gaps; present a plan for confirmation or stop at former `Human Gate #1` (`root` checks evidence read-only and briefs the user); wait for confirmation before `init`, dispatch or changes even without gaps. Direct starts skip alignment but retain required gates.
  - Separate facts, requirements and assumptions. Challenge faulty premises; flag gaps, conflicts, feasibility risks and simpler options; explain effects on behavior, responsibilities, compatibility or acceptance.
  - Justify the tentative split, roles, model tiers and concurrency budget. Show planned numeric `--max-depth` for `vlv init` and deepest delegation chain (`root` at 0).
  - State goals, scope, exclusions, constraints and push/merge rights. Distinguish delivery from proof of acceptance; justify a recommendation per material user decision.
- Delegate only to your own children within grant; share goal, contribution, binding limits, inputs, facts and counterexamples. Leave methods, split and staffing to them; never steer via suggestions, files or invented criteria. Justify limits by user instructions, rules, safety, contracts or coordination needs; accept any compliant solution.
- **Ownership**: Assign accountable independent leads at first dispatch for sustained work; state rework/final-delivery owners and honor the agreed split. Grants permit combined roles or responsible replacement; taking over an independent duty or departing the default needs the prospective taker's immediate parent's decision (user for `root`), with insufficient authority passed up; no blanket gate. Depth/host limits and busy resources grant no authority. Recheck remaining owners at transition, interruption, closure and expansion; pilot scope never automatically extends.
- Plan approval does not confirm every inference, nor do plans, code and tests on one premise independently prove it. Settle facts with independent evidence or a minimal authorized probe; before dropping a premise or constraint, show necessary behavior stays covered even if unstated.
- Correct errors within grant. Refer unresolved disputes (including challenges to your own design) and decisions beyond it to your parent with evidence, impact and options; each parent decides or relays intact one level up. Only `root` consults the user for choices no contract or grant settles. Never replace required approval with an agent ruling.
- **Child to parent**: Use `vlv` state and host callbacks. Never message or wake an ancestor directly, even on request. Parents must not solicit such messages, including progress updates.
- For a blocking decision, stay `active`. A child writes a self `subtree` note (`breaker:<key>`, with `attempt` and issue) and ends turn for [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover). Ensure a return/continuation path first; a note alone cannot wake anyone.

### Worker actions

- **States**: `pending` (`resume --attempt <expected>`) -> `active` (working, waiting on children, or paused on `open` ask) -> `done` | `cancelled` (terminal) or `failed` (ancestor `retry`: `attempt += 1` -> `pending`; failed `root` self-`retry` -> `active`).
- **Contract** (`deny_unknown_fields`): `goal` (required, non-blank), `scope`, `acceptance`, `budget` (`max_depth`, `max_children`, `max_retries`), `inputs`.
- **Flat payloads & `NoteIndex`** (`--notes-limit 10` default):
  - `init`/`spawn`/`resume`/`show` return flat `data` (no `node` wrapper); `show --full` expands child reports, note bodies, `recent_events`, `subtree_asks_summary`.
  - Default `show`/`resume` omit note `content` **even when `omitted_notes == 0`**; fetch topics via `vlv note list --node <self> --topic "<tag>"` (raise `--limit` to `total_matching` if truncated).
  - `latest_external_note_id`/`parent_latest_external_note_id`: newest non-superseded visible note not authored by this node (insertion order or `null`); session-local hint only (no cursor, ACK or wakeup; edges: [`cli-reference.md` §2](cli-reference.md#2-commands--non-obvious-semantics)).
- **`report` & artifacts** (`vlv report --help` for flags):
  - Put sources/versions in `contract.inputs`, deliverables in `report.outputs`, and a concise verdict in `summary`. Keep decisive counterexamples, disputes, material uncertainty and sources in summaries; for long reports reference them. Store long reports once per attempt outside disposable worktrees (e.g. `$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/`); keep originals and link revisions.
  - With `--file`, put outstanding parent decisions in `escalations` and caveats/deferred items in `followups`. Report `done` only if the assignment stands without the decision; it satisfies `--after`, so gate decision-dependent work on actual acceptance.
  - Non-`root` `done`: needs `--attempt` + `--contract-version`; blocked by subtree open asks or `pending | active | failed` descendants. On `CONFLICT` `expected_contract_version` after `amend`, `show <self>`, align, and re-report with new `contract_version`.
  - Non-`root` `failed`: needs `--attempt` (`--contract-version` ignored); allowed with `own_open_asks > 0` (auto-cancels them); blocked by `pending | active` descendants. `root`: `--attempt` optional; omit `--contract-version` on `done`.
- **Human input**: Reserve `vlv ask` for human decisions. The active gate owner (default `root`) records it and stays `active`; follow-up asks allowed. Non-root owners yield. Never report failure while awaiting input. See [human escalation](#human-escalation--mutation-triggers).
- **`note add` / `note list`** (`vlv note <subcmd> --help`):
  - `--content` is literal (`--content -` stores `-`; stdin only via file flags). Non-`root` (`active`) mounts **only on itself**; active `root` mounts on any `pending | active | failed` node. Only `root` or original author may `--supersedes` (same `run_id`, `scope`, mount `node_id`).
  - Default write `--scope run`; `--scope subtree` scopes to mount `<node>` and descendants. `note list` without `--node` returns `run` notes only (`--scope subtree` needs `--node`); with `--node <id>` (no `--scope`) returns `run` + `subtree` notes on `<id>` and ancestors, never descendants.
- **Write fences & `CONFLICT`**: Terminal actors reject writes (active `root` may supersede a `run`-scoped note on a terminal mount); `pending` non-`root` only `resume`; failed non-`root` none; failed `root` only self `retry`/`cancel`. Non-`root` writes need `active` + `--attempt` (`root` optional, validated). With `own_open_asks > 0`, non-`root` allows only `ask`, self `note add`/`report --status failed`, `resource release`/`cooldown`/`recover`. `fail --target-attempt` fences target; `--attempt` on `cancel`/`retry`/`amend` fences actor only. On `CONFLICT` (exit `5`), inspect `details`: `expected_attempt` -> lease expired, stop turn; `expected_target_attempt` -> discard stale `fail`; `expected_contract_version` -> `show`, align, re-submit. Other errors: [`cli-reference.md` §5](cli-reference.md#5-json-envelopes-warnings-error-codes--exit-codes).

*Routine leaf workers stop here.*

## 3. Parent & Root Scheduling Loop

- **`spawn`** (`vlv spawn --help`): needs `active` parent + `own_open_asks == 0`; returns flat `node_id, run_id, parent_id, status, attempt, contract_version, idempotent_reused, brief` (child `pending`, `attempt=0`, `contract_version=1`).
- **`vlv next [<parent>] [--explain]`** returns parent metadata, global non-root active WIP (`run_active_nodes`), `can_report_done`, and `ready_to_start`, `active`, `needs_action`, `waiting_deps`; `--explain` adds `explain.blockers[]`. Parent asks suppress readiness.
- **Pre-dispatch resource leasing & health (`vlv resource`, `vlv resource --help`)**: When pools exist, acquire leases **before** host launch:
  1. **Atomic selection**: `vlv resource select --role <role> --acquire --for <child> [--also <slot>]... [--exclude* ...] --as <parent>` (non-`root` adds `--attempt <n>`); slots alone: `vlv resource acquire`. `RESOURCE_EXHAUSTED`/`CAPACITY_EXHAUSTED`/`RESOURCE_COOLDOWN` (exit `3`) write no leases; follow `on_exhausted` (wait, reroute in policy or pause). Map non-null `recommended_effort` to host effort unless `selected.options` pins it or complexity warrants override; respect prerequisites. Require **at least `high`** for reviewers and adjudicating drivers/containers; raise lower recommendations. Match role and model to slice difficulty and risk.
  2. **Rollback & auto-release**: If host launch fails after acquisition, immediately run `vlv resource release --all --for <child> --as <parent>` (non-`root` adds `--attempt <n>`). Terminal transitions (`report`, `fail`, `cancel`, `retry`) release leases atomically.
  3. **Quota cooldown & recovery**: On confirmed quota exhaustion, any `active` node calls `vlv resource cooldown` (`--for`/`--until`). After expiry (`probing` caps concurrent leases at `1`/scope), call `vlv resource recover` once the probe succeeds. Check WIP/pool health via `run_active_nodes`/`vlv resource status`. Under low quota, cap WIP explicitly and prefer a small checkpoint and temporary run-only policy; per-resource capacity is not an aggregate throttle. Restore speed only after confirmed quota, keeping later restrictions.
  4. **WIP, waiting & limits**: Use global WIP (`run_active_nodes`) and real limits, not prescribed slot counts; keep generic hardware slots (`heavy-build`), scarce resources for leaves, and room for required children. Waiting never auto-returns model leases. After other work, a live applicant may run atomic `acquire --wait`/`select --acquire --wait` (check `--help`); omit `--wait` for immediate default. One wait has a 15-minute retry budget; at most two consecutive calls with reassessment. A qualified transient bundle may wait even with `escalate`; no eligible resource or out-of-budget wait fails fast. Follow `on_exhausted` on failure/timeout without weakening qualifications. No automatic wakeup; use callbacks/recovery when unsupported. Respect user stops; decide only within mandate.
- **Callbacks**: Start with `vlv next <self>` per [adapters §2](../adapters.md#2-statehost-boundary--continuation-modes). Read `show <child>`, verify finished outputs against acceptance; always read formal review reports. For gaps, check receipts before excerpts or `--full`; stop when evidence suffices, marking missing unverified.
- **Acceptance**: When splitting, ask what could still fail if every part succeeds; own those checks. Reverify affected claims on the final version after integration, generation or assumption changes. Before acceptance or dependent work, account for every escalation and material follow-up in the record; resolve with evidence, accept with limits, decline with reasons or relay upward, holding affected decisions. Neither `done` nor `can_report_done` checks these.

### Goal Continuity

Before changing scope, opening a gate, waiting or closing, compare delivery to the original goal and later decisions; recover obscured commitments from the plan or `vlv trace --run <run_id>`.

- Carry unfinished commitments through contract changes. For a pause, leave reason, owner, resumption condition, explicit pause barrier (so late callbacks or resource resets do not auto-resume dispatch), and how the owner learns of resumption in the contract, plan or note; recheck on callbacks/recovery.
- Advance independent, authorized work before waiting. An open ask on a parent blocks its `spawn` and direct children's `resume`, even pending children without dependencies; account before asking. Respect mandatory gates and keep handling unblocked work.
- Identify the blocker and next wakeup before yielding; escalate missing wakeups. Close only after verifying delivery, explicit cancellation or agreed handoff for every outcome and satisfying the [node lifecycle](#dedicated-container-vs-inline-coordinator-lifecycle).

### Parent Re-Dispatch Rule

Reconcile live host units with `vlv next` every turn (`resumable == true` alone never authorizes dispatch):
1. If `c` is live, follow the return path in adapters §2.
2. No live unit, `c.resumable == true`, AND `own_open_asks(parent) == 0`: parent may re-dispatch with verified `c.attempt` (never claims first; new direct worker runs `vlv --as <c> resume <c> --attempt <c.attempt>` once) ONLY if:
   - **Shared (`has_children` `true`/`false`)**: adjudicated same-node handoff meeting all [`adapters.md` Flow C Branch 2b](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover) checks (`next` does not read notes).
   - **`has_children == true`**: `just_unblocked || needs_attention`, unhandled child report, or confirmed container crash takeover.
   - **`has_children == false`**: `just_unblocked` (ordinary wait stays paused; leaf crashes use `fail --target-attempt -> retry -> resume`).

### Dispatch Brief Forwarding

Each claim (`--as <id>`, `--attempt`, `--contract-version`) has one owner:
- **Direct worker (initial)**: Use saved `spawn` `data.brief`; if lost or pointing to an old launcher, recover via paired `vlv show <id> --brief` (`null` if non-`pending`; check `show --help`/pin matching `VLV_BIN`). Before forwarding it **verbatim**, verify: `parent_open_asks == 0`, `next` lists it in `ready_to_start`, parent-child ownership and `contract`/`contract_version` match, no live host unit. Put host-allowed nested dispatch authorization in the **outer delegation message** (never edit `data.brief`). If `null` (e.g. `IDEMPOTENT_REUSE_NON_PENDING`), skip and reconcile via `next`/`show`. Never guess `--key`, hand-craft claims, or treat read as claim.
- **Script-held claim**: script alone runs `resume`/verify/`report`; blind evaluators get no `data.brief`, `--state` or claim commands ([`adapters.md` §2](../adapters.md#2-statehost-boundary--continuation-modes)).

On re-dispatch, pass the verified current `attempt` from `vlv next` (never a stale brief).

### Dedicated Container vs. Inline Coordinator Lifecycle

Whole-node gates (`can_report_done: true`, `report done`/`failed`) apply only when closing the reporting node itself:
- **Dedicated container / `root` closing run**: verify `can_report_done: true` before `report done`; on terminal failure, stop live units and `vlv cancel` non-terminal descendants ([`adapters.md` Flow D](../adapters.md#flow-d-safe-early-pruning)) before `report failed`.
- **Inline coordinator**: don't wait on whole-parent `can_report_done` or `report` the enclosing parent; converge pattern children, keep parent `active`, pass outcomes forward, and record state via `note add` if needed.

### Human Escalation & Mutation Triggers

- **Only `root` presents open asks.** Read questions/options from `data.open_asks[]` in `vlv tree --run <run_id>` and preserve them. Prefer the harness's native question tool only in its main thread; else (unavailable or `root` in a child thread) use plain text. If only open asks block progress, **end the turn cleanly** while awaiting reply.
- **Only `root` records the user's actual reply.** Run `vlv answer <ask_id> --text "<t>" [--option "<o>"] ... --as <root_id>` (`vlv answer --help`; `--option` only when selected). `root` never calls `resume` on itself.
- **Mutations**: `amend` (contract `contract_version += 1` or `--drop-after`/`--add-after`: [`cli-reference.md` §2](cli-reference.md#2-commands--non-obvious-semantics)); `fail --target-attempt <n>` + `retry` (leaf crash; containers with live descendants use replacement `resume`: [`adapters.md` Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover)); `cancel` (stop live units first, prune subtree, repair `affected_dependents`: [`adapters.md` Flow D](../adapters.md#flow-d-safe-early-pruning)).
