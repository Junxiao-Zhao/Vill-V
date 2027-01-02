# Vill-V Shared Execution Protocol

`vlv` owns durable state; the host owns execution, liveness, isolation, callbacks, and artifacts. Leaves stop at §2. Flags, schemas, and conflict errors: `vlv <cmd> --help`.

## 1. Launcher & Entry Routing

- **Launcher**: `<VILLV_SKILL_DIR>/bin/vlv` (`bin/vlv.ps1`, `pwsh` 7.3+); pass `--state <dir>` (`VLV_STATE` fallback) and `--as <actor>` except `init`. Fresh `--state` for new runs; paired launcher/`VLV_BIN` for existing runs ([`cli-reference.md`](cli-reference.md#1-version-launcher--environment-variables)).
- **Route** (one owner per `--as <id>`, `--attempt`, `--contract-version`): (1) **New non-`root` dispatch**: Direct worker runs brief's `resume` once (never `init`), keeping returned `attempt`/`contract_version`; script-held claims let only the script call `resume`/`report` ([`adapters.md` §2](../adapters.md#2-statehost-boundary--continuation-modes)). (2) **In-place continuation (`active`)**: Keep `attempt`, never `resume`; refresh `show` on version change, read notes via `note list`. (3) **Cold or compaction recovery (read-only)**: Keep `[villv recovery] state_dir=<dir> node_id=<id> attempt=<n> contract_version=<v>`. Inspect via `show <id>` (`tree` if `root` lost ID); never `resume` to inspect or copy `attempt` from `show`/`next`. Non-`root` writes only with its own `resume` `attempt` (stop if lost/mismatched); `root` omits `--attempt`. Never `init`. (4) **Fresh `root`**: Follow [`SKILL.md`](../SKILL.md#four-step-self-routing) and verify [host nesting](../adapters.md#1-topology-contract) before initializing.

## 2. Core Task Model & Worker Loop

- **Governance**: Mandate, alignment, ownership/takeover, hardening (`proposer != approver`), `breaker:` → 3-field audit → `ruling:`, and escalation live in [`governance.md`](governance.md).
- **Note bodies**: Default `show`/`resume` omit note bodies even when `omitted_notes == 0`. Fetch required bodies via `vlv note list` (hint and scope rules: [`cli-reference.md` §2](cli-reference.md#2-commands--non-obvious-semantics)).
- **Artifacts & `report`**: Sources → `inputs`, deliverables → `outputs`, concise verdict/counterexamples/uncertainty → `summary`. Store long reports once per attempt outside worktrees (`$STATE/artifacts/$RUN_ID/$NODE_ID/$ATTEMPT/`); link revisions without overwriting originals. Put open decisions in `escalations`, caveats in `followups`; report `done` with outstanding decisions only if the assignment stands independently (`done` satisfies `--after`).
- **Stale owner & amended contract**: If your contract was amended before reporting, inspect current state with `show`, align work to the updated contract, and re-report. If another owner claimed or replaced your assignment, stop writing and end the turn. Syntax, gates, and conflict codes: `vlv <cmd> --help` and [`cli-reference.md` §§3, 5](cli-reference.md#3-actor-admission-write-fences--open-ask-axioms).

*Routine leaf workers stop here.*

## 3. Parent & Root Scheduling Loop

- **Spawn & inspect**: Keep the parent active and free of open asks when spawning; inspect readiness, blockers, and active load with `vlv next` (syntax and fields: `vlv next --help`, [`cli-reference.md` §2](cli-reference.md#2-commands--non-obvious-semantics)).
- **Resource policy & lease**: Discovery order: **task instructions → `$VLV_ROUTING_FILE` → `~/.agents/villv-routing.json` → live host catalog**. Authorized `root` publishes the run policy (`vlv resource set`); nested parents reuse it when present. Acquire before launch with `resource acquire --role <role> --for <child>` and optional `--slot` flags. On failed launch release the actual leased targets for that holder. Terminal actions release automatically. Use cooldown/probe/recover for quota exhaustion ([`cli-reference.md`](cli-reference.md#resource-pool-commands-vlv-resource)).
- **Waiting & effort**: After independent work, a live caller may use opt-in waiting for genuinely transient contention (max 2×15m, reassessing between waits; no auto wakeup; eligibility and exclusions: [`cli-reference.md`](cli-reference.md#resource-pool-commands-vlv-resource)). Use the returned effective effort and options, and verify the host settings match task complexity; keep reviewers and adjudicating drivers/containers **≥ `high`** and match role/model to risk ([`governance.md`](governance.md#delegation-and-ownership)).
- **Callbacks & acceptance**: Start with `vlv next <self>` (`adapters.md` §2); inspect `show <child>` and artifacts against acceptance (always read formal review reports; stop when evidence suffices, marking gaps unverified). Own cross-part checks, reverify after integration/gen/assumption changes, and account for escalations/follow-ups (`done`/`can_report_done` check protocol only).

### Goal Continuity

- Compare delivery to original goal and later decisions before scope changes, gates, waits, or closeout (plan or `vlv trace --run <run_id>`). Carry unfinished commitments across contract changes. On pause, record reason, owner, resumption condition, explicit pause barrier (blocking auto-resume on late callbacks/resets), and return/wakeup path; recheck on callbacks/recovery.
- Advance independent work before waiting. A parent's open ask blocks its `spawn` and direct children's `resume` (even pending dep-free children). Identify blocker and next wakeup before yielding; escalate missing wakeups. Close per [lifecycle](#dedicated-container-vs-inline-coordinator-lifecycle).
- On verified abnormal closeout evidence already in hand (e.g. retries, unresolved breakers, failed/aborted branches, unsealed review), live `root` may add one optional line suggesting an explicitly user-selected [`reflexivity`](../../reflexivity/SKILL.md) retrospective — no auto-launch or scan.

### Parent Re-Dispatch Rule

Reconcile live host units with `vlv next` every turn (`resumable` alone never dispatches): if `c` is live, follow `adapters.md` §2. With no live unit, `c.resumable == true`, and `own_open_asks(parent) == 0`, dispatch with verified `c.attempt` (parent never claims first; new direct worker runs `resume` once) **only** for: (1) adjudicated handoff per [`governance.md`](governance.md#breakers-audit-and-rulings) and `adapters.md` Flow C 2b (`next` omits notes); (2) container (`has_children == true`): `just_unblocked || needs_attention`, unhandled report, or confirmed crash takeover; (3) leaf (`has_children == false`): `just_unblocked` only (ordinary waits stay paused; leaf crashes: `fail -> retry -> resume`).

### Dispatch Brief Forwarding

- **Direct worker**: Forward `data.brief` verbatim (`show <id> --brief` if lost/stale; skip if `null` and reconcile). Verify `parent_open_asks == 0`, `ready_to_start`, ownership, contract/version, and no live unit. Put nested dispatch auth in the outer message (never edit `data.brief`). Never guess `--key`, hand-craft claims, or treat read as claim. Re-dispatch passes verified `attempt` from `vlv next`.
- **Script-held claim**: Script alone runs `resume`/verify/`report`; blind evaluators get no `data.brief`, `--state`, or claim commands (`adapters.md` §2).

### Dedicated Container vs. Inline Coordinator Lifecycle

- **Dedicated container / closing `root`**: Verify `can_report_done: true` before `report done`; on terminal failure, stop live units and `cancel` non-terminal descendants ([`adapters.md` Flow D](../adapters.md#flow-d-safe-early-pruning)) before `report failed`.
- **Inline coordinator**: Skip whole-parent `can_report_done` and parent `report`; converge children, keep parent `active`, pass outcomes forward, and record state via `note add` if needed.
- **Escalation & mutations**: Ask/answer rules: [`governance.md`](governance.md#human-escalation). `amend`, `fail`/`retry`, `cancel`: `cli-reference.md` §2 and `adapters.md` Flows C–D.

## 4. Pre-build & Acceptance Guardrails

- **Probe & reuse**: Settle the riskiest assumption via independent evidence or smallest authorized probe (clean leftovers). Reuse existing capability; skip speculative layers/checks and drop unjustified ones.
- **Mandate & tests**: Verify the grant, scope and acceptance evidence before acting. Follow [mandate alignment](governance.md#mandate-alignment) when triggered. Define positive and single-variable negative controls first. Revise checks only with independent evidence and preserve coverage.
- **Gates & convergence**: Seal required independent review and verify final integrated behavior. Keep attempt-scoped evidence outside worktrees, run shared generators/build/tests once at convergence, and stop on missing authority or failing gates instead of degrading checks.

## 5. Universal External-Skill Handoff

- First-entry priority and open human-led scoping bypass live in [`SKILL.md` Step 2](../SKILL.md#four-step-self-routing). Once decisions settle, hand off goal, scope, acceptance, constraints, authority, artifacts, and open questions into one shared `vlv` run.
- Reuse the external skill's single record/ledger (no duplicate ledger). Domain gates remain binding and confer no extra authority, auto-run, publish, or merge right.
