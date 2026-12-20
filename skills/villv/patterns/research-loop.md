# Research loop

Use this when the evidence from one round determines what to investigate next, including whether to stop. For a search that requires a winner, see [explore](explore.md). For repeated checks of one revision at a time, see [review-loop](review-loop.md).

## Decide what another round would change

Start with a question, the evidence needed to answer it, and an agreed stopping condition. Include time or budget for evaluating the evidence and delivering the result.

After each round, inspect the evidence against the original criteria. Keep three decisions separate.

| Question | Example |
| --- | --- |
| Did the task deliver what its contract required? | A completed comparison can report that neither option improved latency. |
| What does the evidence support? | A measured regression counts against an option. A missing measurement leaves the question open. |
| What will the project adopt? | Two options may qualify even when the project can use only one. |

Continue only when an affordable next step could change a decision. Name the gap, the new evidence to seek and the prior result it builds on. Otherwise report the findings, unresolved gaps and reason for stopping. Preserve negative results. When the agreed deliverable is an assessment, zero selections can be a successful outcome. Never lower the bar to fill a quota.

## Connect to Vill-V

- Give independently executable work a node. Record known key upstream files/versions in `contract.inputs` and deliverables in `report.outputs` (loading a path does not prove usage or decision impact). When reproducibility matters, keep reported originals intact and save later revisions to a new path citing the prior source (domain owns versioning; no global file manifest or reverse index). Inspect the matching report and files before adopting them. A `done` dependency can unblock [a pipeline](pipeline.md) even if the finding is negative. Create decision-dependent work after evaluation.
- A valid negative finding can be `done`. Use `retry` only for a failed execution of the same task when another attempt is justified and affordable. A revised hypothesis or a check prompted by new evidence is new work. Keep the earlier result and link it. Count costs from actual usage, never from `attempt`.
- On recovery, reconcile the reported attempt and its artifacts with the project's record before repeating work or applying a result again. Use the [parent lifecycle](../SKILL.md#dedicated-container-vs-inline-coordinator-lifecycle) to close the node or return to the enclosing workflow.

## Adapt to the project

Choose or override the round structure, roles, evidence rules, visibility and stopping policy in the domain skill. Use the project's own records and budget within the user's authorization and CLI limits. There is no required research schema or second ledger.

Follow single-owner claim rules in [dispatch brief forwarding](../SKILL.md#dispatch-brief-forwarding) and [the host boundary](../adapters.md#2-statehost-boundary--continuation-modes) (direct worker loop vs. script-held claims where evaluators return only artifacts).

Idea selection can end with a shortlist, an explanation of why no eligible material entered review, or an explanation after completed blind review that zero candidates qualified. Experiments and writing are separate assignments with their own acceptance criteria. Pass the approved evidence onward only when that work is requested.
