---
name: stewardship
description: Coordinate ongoing work across several goals when new findings, approvals, interruptions or resource limits change what can proceed. Use to keep rolling batches moving, resume paused work and carry commitments across handoffs. For one fixed split, a known sequence or a single investigation, use the corresponding focused skill.
---

# Stewardship

Keep the user's goals moving as the work changes. For example, an audit can finish while its findings still need decisions and the next batch of records is ready to prepare.

Use the [shared execution protocol](../villv/references/execution.md), [shared governance](../villv/references/governance.md), and [host capabilities](../villv/adapters.md) in one run with one root. A dispatched worker keeps its assignment. The coordinating agent owns the overall outcome. Domain skills still govern their own work, approval rules and acceptance checks.

## Agree on the work

Use the [shared mandate](../villv/references/governance.md#mandate-and-decisions) and [mandate alignment checklist](../villv/references/governance.md#mandate-alignment) for each outcome. Record what counts as delivery and what still requires acceptance. Apply each grant only to the work it covers, even when several decisions came in one reply. Carry forward agreed resource limits, capability floors and permitted alternatives.

Validate ambitious deadlines or throughput targets against end-to-end delivery evidence from a small slice before scaling. When a target conflicts with available capacity, downstream bottlenecks or quality gates, challenge it directly with evidence and offer realistic alternatives (narrow scope, relax the schedule or adjust non-core constraints) rather than over-dispatching and hoping. If an aggressive target stands, agree on a rate or budget stop-loss up front.

## Organize around outcomes

- Assign each independent outcome to a direct lead. Follow [delegation and ownership](../villv/references/governance.md#delegation-and-ownership) for combined roles and takeovers. Use the [`parallel-work`](../villv/references/topologies.md#parallel-work) mode for independent pieces and [`pipeline`](../villv/references/topologies.md#pipeline) for real prerequisites.
- Keep mechanical dispatch lightweight. A lead who may adjudicate needs at least `high` effort. Delegate costly analysis as needed without transferring decision authority by implication.
- Apply the [pilot and WIP rules](../villv/adapters.md#1-topology-contract) across leads. If the pilot keeps missing the same defect, suspend expansion until a revised check catches the known failures and the final pilot passes.
- Track delivered, awaiting acceptance and accepted work separately in the existing record. Reconcile against the actual target version. Prepare other eligible work only when dependencies, authority and capacity permit.
- Give shared outputs a single integrator. When another branch finds a changed baseline, send the evidence to its owner and recheck the affected conclusions before using them. Keep unrelated work moving.

## Decide within the mandate

Record material decisions, authority and effects in the existing domain record or a `vlv note`. Use `--supersedes` for evolving policies. Follow [notification rules](../villv/adapters.md#2-statehost-boundary--continuation-modes), [breakers, audit, and rulings](../villv/references/governance.md#breakers-audit-and-rulings), and [human escalation](../villv/references/governance.md#human-escalation). (Apply `review-loop` only when the current work uses an independent review loop.) A finding alone does not authorize a fix. Narrow or defer work outside your mandate, or refer the decision to your parent.

## In-run hardening

When **the same verified cause is observed at least twice (`>= 2` times)**, consider in-run hardening—preferring a deterministic check or script over added prose. Do not add new gates or mechanisms for one-off failures.

- **Independent script verification**: An independent person or agent (not the author) must verify any proposed check or script against both the original observed failure (must catch/reject it) and a valid good control (must accept/pass it).
- **Approval & record**: Follow [governance: in-run hardening](../villv/references/governance.md#in-run-hardening) for distinct proposer/approver approval and required record fields before adopting the change.

## Allocate limited resources

Use the [shared scheduling loop](../villv/references/execution.md#3-parent--root-scheduling-loop) for leases, rollback, cooldown and recovery. Prefer deterministic scripts for routine tasks. Choose the lowest sufficient role and explicit effort per assignment. Reserve scarce pools for irreplaceable work, away from bulk fan-out and high-turn dispatchers.

When an eligible execution path is unproven, start with a real assignment. Confirm it started before expanding the batch. A direct worker's claim is evidence it reached the protocol. A script-held claim needs separate evidence from the host.

When launches queue up, downstream reviews or merges back up, or quota burns rapidly, pause new fan-out and drain in-flight work to delivery checkpoints. Retain verified work, reduce parallelism or reorder independent tasks. Fallbacks must respect the agreed triggers, capability floors and domain review rules. If no qualified resource remains, pause affected work and name the next reassessment trigger.

When pausing a workstream, stop active leaves before their enclosing containers and record an explicit pause barrier in the plan or a `vlv note` so late callbacks or resource resets do not automatically resume dispatch.

## Reconcile before yielding

At each wake, apply the [shared goal check](../villv/references/execution.md#goal-continuity) across all goals, including those unrelated to the latest message. Prioritize work that unblocks other tasks, then use spare capacity for independent work. Follow the user's priorities and limits.

For example, if indexing paused until a new extractor was validated, inspect that validation when it arrives. Resume indexing if it passed, or record the remaining obstacle. A separate release awaiting approval does not change the indexing goal.

At handoff, recovery, pilot expansion or closure, confirm who owns each remaining outcome, rework and delivery per [delegation and ownership](../villv/references/governance.md#delegation-and-ownership). Preserve the agreed scope and resumption conditions. A pause is not completion.
