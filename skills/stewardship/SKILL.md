---
name: stewardship
description: Coordinate ongoing work across several goals when new findings, approvals, interruptions or resource limits change what can proceed. Use to keep rolling batches moving, resume paused work and carry commitments across handoffs. For one fixed split, a known sequence or a single investigation, use the corresponding focused skill.
---

# Stewardship

Keep the user's goals moving as the work changes. For example, an audit can finish while its findings still need decisions and the next batch of records is ready to prepare.

Use the [shared execution protocol](../villv/references/execution.md) and [host capabilities](../villv/adapters.md) in one run with one root. A dispatched worker keeps its assignment. The coordinating agent owns the overall outcome. Domain skills still govern their own work, approval rules and acceptance checks.

## Agree on the work

Start from the user's instructions. Capture the outcomes, evidence of completion, limits and delegated decisions in the root contract or a referenced plan. Reuse explicit choices already made for this task. Clarify only missing decisions that affect the work.

Distinguish permission to investigate, implement, publish and merge. Record any agreed resource limits, permitted alternatives and conditions for using them. A routing preference grants no additional authority. Keep decisions scoped to the work they cover, even when the user answers several questions together.

## Organize around outcomes

- Give each independent outcome an owner. Delegate only to direct reports, leaving their internal split to them. Keep small decisions inline. Use [parallel-work](../parallel-work/SKILL.md) for independent pieces and [pipeline](../pipeline/SKILL.md) for real prerequisites.
- Keep the overall goal in view when a lead finishes a batch. Accept the actual artifact and version, then decide what that evidence enables. For a rolling assignment, prepare the next eligible batch while the current one is in review if the inputs and permissions allow it.
- Give shared outputs a single integrator. When another branch finds a changed baseline, send the evidence to its owner and recheck the affected conclusions before using them. Keep unrelated work moving.

## Decide within the mandate

Resolve new situations within the user's delegation. Record a material decision, its authority and its effect in the existing domain record or a `vlv note`. For a [review breaker](../review-loop/SKILL.md#6-parent-adjudication--human-escalation), use the existing parent ruling procedure.

For work beyond the mandate, narrow or defer it, or bring the necessary decision to the user. Respect mandatory escalations. A finding can justify preparing a proposal without authorizing the fix. Reserve `vlv ask` and `vlv answer` for human decisions.

## Allocate limited resources

Use the [dispatch and recovery rules](../villv/adapters.md#2-statehost-boundary--continuation-modes). When an eligible execution path is unproven, start with a real assignment. Confirm it started before expanding the batch. A direct worker's claim is evidence it reached the protocol. A script-held claim needs separate evidence from the host.

On disruption, retain verified work, reduce parallelism or reorder independent work. Use a fallback only within the agreed triggers and limits. Preserve required reviewer independence against the actual authors. If no eligible resource remains, identify the affected work and the next opportunity to reassess it.

## Reconcile before yielding

At each wake, apply the [shared goal check](../villv/references/execution.md#goal-continuity) across all goals, including those unrelated to the latest message. Prioritize work that unblocks other tasks, then use spare capacity for independent work. Follow the user's priorities and limits.

For example, if indexing paused until a new extractor was validated, inspect that validation when it arrives. Resume indexing if it passed, or record the remaining obstacle. A separate release awaiting approval does not change the indexing goal.

At a handoff or stop, account for the outcomes delivered, the ones still open, the next owner and what will let them proceed. A pause is not completion.
