# Vill-V Shared Governance

Sole normative source for Vill-V mandate, ownership, hardening approval, universal `breaker:` → 3-field audit → `ruling:` protocol, and human escalation. Host execution mechanics live in [`../adapters.md`](../adapters.md); shared task execution and scheduling live in [`execution.md`](execution.md); review-specific rules and ruling taxonomy live in [`../../review-loop/SKILL.md`](../../review-loop/SKILL.md).

## Mandate and decisions

- The user delegates to `root`. Reuse grants from the contract, plan, note, or domain record. State scope, goal, acceptance evidence, and resources. Distinguish authority to investigate, implement, publish, and merge; clarify only material gaps.
- Route, role, or prior-run grants never confer permission. Planning authority ends at the plan.
- Separate facts, requirements, and assumptions. Plan approval does not confirm every inference, nor do plans, code, and tests built on one premise independently prove it. Settle facts with independent evidence or a minimal authorized probe; before dropping a premise or constraint, show that necessary behavior stays covered even if unstated.
- Correct errors within grant. Refer unresolved disputes (including challenges to your own design) and decisions beyond grant to your parent with evidence, impact, and options; each parent decides within grant or relays intact one edge up. Only `root` consults the user for choices no contract or grant settles. Never replace required approval with an agent ruling.

## Mandate alignment

Apply this checklist when asked to align permissions or goals, check for gaps, submit a plan for approval, on an unclear fresh `root` or domain handoff, whenever grants or constraints change, or when stopping at the former `Human Gate #1`. `root` checks evidence read-only, briefs the user, and waits for confirmation before `vlv init`, dispatch, or edits. Direct starts retain required gates.

1. **Goal & acceptance evidence**: State the original goal, deliverables, proof of acceptance, and the distinction between delivery and acceptance.
2. **Scope & authority**: State included and excluded work, authority to investigate, implement, publish, merge, or approve merges, and explicit stops.
3. **Constraints & redlines**: State user hard constraints, repository or domain governance, compatibility/security/data rules, and prohibited actions.
4. **Split, roles, depth & budget**: Justify the planned split, role/model/effort tiers, numeric `vlv init --max-depth` and deepest delegation chain (`root` at 0), and concurrency/WIP/fallback budgets.
5. **Facts, assumptions, risks & decisions**: Separate facts, requirements, and assumptions. Challenge faulty premises; flag gaps, conflicts, feasibility risks, and simpler options. Explain effects on behavior, responsibilities, compatibility, or acceptance, and justify a recommendation per material user decision.

## Delegation and ownership

- Delegate only to direct children within grant. Share goal, contribution, binding limits, inputs, facts, and counterexamples. Leave methods, split, and staffing to them; never steer via suggestions, files, or invented criteria. Justify limits by user instructions, rules, safety, contracts, or coordination needs; accept any compliant solution.
- Keep adjudicating drivers/containers and independent reviewers at effort at least `high`; raise lower resource-policy recommendations.
- **Ownership**: Assign leads for independent, sustained outcomes from first dispatch, and name who owns rework and delivery. Honor approved role combinations and replacements. Recheck ownership at handoff, interruption, closure, and expansion. Pilot grants do not extend automatically. Depth, host, and resource limits confer no authority.
- **Takeover & split changes**: Before an ungranted takeover or departure from the agreed split, the proposed taker must obtain a ruling from their immediate parent (the user for `root`) using [breakers, audit, and rulings](#breakers-audit-and-rulings). Escalate authority gaps.

## In-run hardening

Applies when any node proposes mid-run hardening beyond the approved contract or mandate: adding or changing checks, gates, schemas, defaults, policy/prose rules, acceptance criteria, scope expansion, or a new mechanism.

- **Proposer and approver must be distinct (`proposer != approver`)**: A proposer may never approve its own proposal.
- A child proposer requires a ruling from its immediate parent or `root` with the 3-field evidence audit below. A `root` proposer requires human confirmation unless the original grant explicitly delegated that bounded decision to a named, different approver. Domain skills retain their own approval gates.
- Record `proposer_node_id`, `approver_node_id`, decision, basis, and affected contract or acceptance in the existing record or `ruling:<key>`/note. Do not silently harden self-authored promises, checks, or dead-end claims. One-time or pilot approvals never extend automatically.

## Breakers, audit, and rulings

Host liveness, CAS `resume`, and `cancel -> spawn -> amend` mechanics live in [`../adapters.md` Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover). Owning skills define domain-specific payloads and ruling types.

- **Breaker creation**: For a blocking decision, stay `active`, confirm a return/continuation path first, write a self `subtree` note `breaker:<key>` carrying `attempt`, issue, question/options, and evidence/refs (superseding your prior active breaker for that key when updating), then end the turn for Flow C. A note alone cannot wake anyone.
- **Parent receipt & relay**: Fetch `breaker:<key>` via `vlv note list --node <c> --scope subtree` even if the parent's hint is unchanged; match the child's own mount and current `attempt`. Handle open asks first per [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover). If the decision exceeds your grant, relay evidence one edge up with your own `breaker:<key>` and `attempt` referencing the child's. At the user boundary follow [human escalation](#human-escalation). Return decisions one edge at a time, matching each local target and breaker.
- **Host eligibility & branch transitions**: Host exit confirmation, open-ask blocking, verified matching, branch selection (2a/2b/2c), transient gates, and `NOT_READY` deferred reuse live solely in [`../adapters.md` Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover); write `ruling:<key>` only once Flow C clears those gates.
- **Mandatory 3-field evidence audit**: Record direct evidence for all three checks in every `ruling:<key>` before deciding:
  1. `baseline_delta`: Trace added state, references, fields, error codes, and unrelated functions to the requirements driving them. Compare with the simplest viable baseline. Line counts alone are insufficient.
  2. `domain_drift_audit`: Do repeated blockers concern the original problem? Did an upstream plan or split misassign responsibility? Stop patching secondary problems caused by an added mechanism and revisit its premise.
  3. `defensive_creep_audit`: Inspect actual sources. Check disputed premises against user decisions, established contracts, or independent counterexamples. Justify retaining or narrowing each constraint. Keep protections needed for correctness even if unstated. Prefer removal or narrowing, including reviewer proposals, where required behavior remains covered.
- **Ruling content & limits**: `ruling:<key>` includes the decision/conditions, all three audit fields, `target_node_id`, `attempt` (prior attempt on handoff), and `breaker_note_id` (plus `proposer_node_id`/`approver_node_id` for hardening rulings). Ruling types are owned by the requesting skill (e.g. review rulings in [`review-loop` §6](../../review-loop/SKILL.md#6-parent-adjudication--human-escalation); ownership/takeover/split approve, deny, or replace; hardening approve, deny, or narrow). Never replace required human approval with an agent ruling, bypass `max_retries`, mask crashes, or take over an ordinary wait.
- **Mount**: `actor == root` mounts `--scope subtree` on `<c>` (`--topic "ruling:<key>"`, citing `breaker_note_id` and prior `attempt` on handoff). Non-`root` parent mounts `--scope subtree` on `<parent>` (`actor == target`; `<c>` inherits) with `"target_node_id": "<c>"`, `"breaker_note_id"`, and prior `"attempt"` on handoff. Inline `root` exceptions are defined by the owning skill (e.g. `review-loop` §6). Deferred reuse after `NOT_READY` and skipping applied breakers follow [Flow C](../adapters.md#flow-c-normal-turn-end-callback-parent-adjudication-handoff--crash-takeover).

## Human escalation

- **Mandatory human decisions** (no automatic waivers; user approval cannot bypass repository protections): changes to user requirements or agreed acceptance criteria; weakening checks or skipping independent review; verified in-scope `Blocker`/`High` after authority runs out; repeated nonconvergence or no further round allowed; continuing beyond authorized limits; unplanned cross-repo edits; relaxing a hard quality gate or a missing pre-delivery hook; uncovered actions that must proceed; and domain triggers ([`review-loop` §7](../../review-loop/SKILL.md#7-domain-hooks--composability)). Otherwise decide, seal if eligible, or close unsealed within grant.
- **Ask & relay discipline**: Reserve `vlv ask` for human decisions; never create synthetic asks for delegated rulings. The active gate owner (default `root`) opens `vlv ask` with rounds/record, breaker/ruling refs, findings, rebuttals, and options including narrowing, and stays `active` (follow-up asks allowed). Non-`root` owners yield and never report failure while awaiting input. Relay required decisions intact one edge at a time.
- **Root presentation & answers**: Only `root` presents open asks. Read `data.open_asks[]` from `vlv tree --run <run_id>` and preserve questions/options. Prefer the harness's native question tool only in its main thread; otherwise (unavailable or `root` in a child thread) use plain text. If only open asks block progress, end the turn cleanly. Only `root` records the actual user reply via `vlv answer <ask_id> --text "<t>" [--option "<o>"] ... --as <root_id>` (`--option` only when selected); `root` never calls `resume` on itself. Non-`root` resumes via [parent re-dispatch](execution.md#parent-re-dispatch-rule), matching ask ID and asking `attempt`.
- **Child to parent**: Use `vlv` state and host callbacks. Never message or wake an ancestor directly, even on request. Parents must not solicit progress messages. Identify the blocker and next wakeup before yielding; escalate missing wakeups.
