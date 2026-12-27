---
name: stewardship
description: Coordinate ongoing work across several goals when new findings, approvals, interruptions or resource limits change what can proceed. Use to keep rolling batches moving, resume paused work and carry commitments across handoffs. For one fixed split, a known sequence or a single investigation, use the corresponding focused skill.
---

# Stewardship

Keep the user's goals moving as the work changes. For example, an audit can finish while its findings still need decisions and the next batch of records is ready to prepare.

Use the [shared execution protocol](../villv/references/execution.md) and [host capabilities](../villv/adapters.md) in one run with one root. A dispatched worker keeps its assignment. The coordinating agent owns the overall outcome. Domain skills still govern their own work, approval rules and acceptance checks.

## Agree on the work

Start from the user's instructions. Capture the outcomes, evidence of completion, limits and delegated decisions in the root contract or a referenced plan. Reuse explicit choices already made for this task. Clarify only missing decisions that affect the work.

Distinguish permission to investigate, implement, publish and merge. Record agreed concurrency (WIP) limits, resource constraints, scarce-pool protection, role capability floors (which roles may degrade and which must pause when no eligible resource remains), permitted alternatives and conditions for using them. A routing preference grants no additional authority. Keep decisions scoped to the work they cover, even when the user answers several questions together.

Validate ambitious deadlines or throughput targets against end-to-end delivery evidence from a small slice before scaling. When a target conflicts with available capacity, downstream bottlenecks or quality gates, challenge it directly with evidence and offer realistic alternatives (narrow scope, relax the schedule or adjust non-core constraints) rather than over-dispatching and hoping. If an aggressive target stands, agree on a rate or budget stop-loss up front.

## Organize around outcomes

- Give each independent outcome an owner. Delegate and issue instructions only to direct reports, leaving their internal split to them; never send skip-level directives to lower layers. Keep small decisions inline. Use [parallel-work](../parallel-work/SKILL.md) for independent pieces and [pipeline](../pipeline/SKILL.md) for real prerequisites.
- Match container cost to lifecycle. For high-fan-out or long-running batch coordination, keep the long-lived dispatcher lightweight and spawn single-use high-capability leaves for complex planning, cross-document judgment or adjudication instead of running every callback turn on the most expensive tier.
- Prove one end-to-end slice before ramping up in waves. Allocate explicit shares of the global concurrency budget across direct leads so sibling branches cannot multiply fan-out independently.
- Keep the overall goal in view when a lead finishes a batch. Accept the actual artifact and version, then decide what that evidence enables. For a rolling assignment, prepare the next eligible batch while the current one is in review only if inputs, permissions and downstream capacity allow it.
- Give shared outputs a single integrator. When another branch finds a changed baseline, send the evidence to its owner and recheck the affected conclusions before using them. Keep unrelated work moving.

## Decide within the mandate

Resolve new situations within the user's delegation. Record a material decision, its authority and its effect in the existing domain record or a `vlv note` (using `--supersedes` for evolving policies). Propagate routine policy or routing updates through notes for pull-on-callback rather than waking active or idle threads; reserve urgent direct notifications for immediate stops or blocking hazards, sending only a minimal pointer to the updated note without asking for ACK replies. For a [review breaker](../review-loop/SKILL.md#6-parent-adjudication--human-escalation), use the existing parent ruling procedure.

For work beyond the mandate, narrow or defer it, or bring the necessary decision to the user. Respect mandatory escalations. A finding can justify preparing a proposal without authorizing the fix. Reserve `vlv ask` and `vlv answer` for human decisions.

## Allocate limited resources

Use the [dispatch and recovery rules](../villv/adapters.md#2-statehost-boundary--continuation-modes) and manage pool policy, slots, and health with `vlv resource` ([CLI reference](../villv/references/cli-reference.md#resource-pool-commands-vlv-resource)). Prefer deterministic scripts before launching a model. Pick the minimum sufficient tier and explicit effort options matched to each task's actual difficulty and risk rather than assigning one model to every task of the same responsibility, defaulting to maximum effort, or omitting effort settings; escalate a single node when concrete complexity or review evidence warrants it, and keep any driver exercising parent adjudication and every reviewer at effort **at least `high`**. Reserve scarce quota pools (`quota_class: "scarce"`) for top-level coordination and irreplaceable work, not `O(N)` fan-out leaves or high-turn batch dispatchers.

Before dispatching a unit, acquire its resource and required slots atomically via `vlv resource select --role <role> --acquire --for <child> [--also <slot>] --as <parent>`, and roll back with `vlv resource release --all --for <child> --as <parent>` if the host fails to launch. Track global WIP via `run_active_nodes` (on every `vlv next`) and `vlv resource status`. On confirmed quota exhaustion, record a scoped cooldown via `vlv resource cooldown` (`resource`, `quota-group`, or `provider`); after expiry, `probing` caps the scope at `1` active lease until the probe succeeds and `vlv resource recover` restores full capacity.

When an eligible execution path is unproven, start with a real assignment. Confirm it started before expanding the batch. A direct worker's claim is evidence it reached the protocol. A script-held claim needs separate evidence from the host.

Apply backpressure on congestion or disruption: when launches queue up, downstream review or merge queues back up, or quota burns rapidly, freeze new upstream fan-out and drain in-flight work to deliverable checkpoints first. Retain verified work, reduce parallelism or reorder independent work. Use a fallback only within the agreed triggers, limits and role capability floors, preserving required reviewer independence (`--exclude` / `--exclude-model`) against the actual authors. Never degrade a protected role (such as substantive plan or code review) below its capability floor; if `RESOURCE_EXHAUSTED` leaves no eligible resource, pause the affected work and identify the next reassessment trigger.

When pausing a workstream, stop active leaves before their enclosing containers and record an explicit pause barrier in the plan or a `vlv note` so late callbacks or resource resets do not automatically resume dispatch.

## Reconcile before yielding

At each wake, apply the [shared goal check](../villv/references/execution.md#goal-continuity) across all goals, including those unrelated to the latest message. Prioritize work that unblocks other tasks, then use spare capacity for independent work. Follow the user's priorities and limits.

For example, if indexing paused until a new extractor was validated, inspect that validation when it arrives. Resume indexing if it passed, or record the remaining obstacle. A separate release awaiting approval does not change the indexing goal.

At a handoff or stop, account for the outcomes delivered, the ones still open, the next owner and what will let them proceed. A pause is not completion.
