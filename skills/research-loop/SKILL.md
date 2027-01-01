---
name: research-loop
description: Run iterative evidence-steered investigation where each round decides what to check next or when to stop, and a well-supported negative or zero-selection finding is a valid done outcome. Use for open-ended evaluation, experiments, or idea selection without a forced winner quota. Do not use when delivery requires at least one validated winner (use the hypothesis-testing or best-of-n topology modes), for repeated critique and revision of one artifact (use review-loop), or for simple single-session questions.
---

# Research loop

Use this when the evidence from one round determines what to investigate next, including whether to stop. For a search that requires a winner, see the [`hypothesis-testing`](../villv/references/topologies.md#hypothesis-testing) or [`best-of-n`](../villv/references/topologies.md#best-of-n) topology modes. For repeated checks of one revision at a time, see [review-loop](../review-loop/SKILL.md).

> Prerequisite: Uses the shared protocol in [`../villv/references/execution.md`](../villv/references/execution.md) (launcher, claim/recovery, worker & parent loops, lifecycle) and [`../villv/adapters.md`](../villv/adapters.md) (topology & Flows A–D). At a fresh `root` start, skip `vlv init` for simple tasks, defer to matching domain skills, and share one `vlv` run when combining Vill-V skills (no recursive re-selection through `villv`). Already-dispatched nodes preserve existing claim, continuation, and recovery routes without re-initializing.

## Decide what another round would change

Start with a question, the evidence needed to answer it, and an agreed stopping condition. Include time or budget for evaluating the evidence and delivering the result.

After each round, inspect the evidence against the original criteria. Keep three decisions separate.

| Question | Example |
| --- | --- |
| Did the task deliver what its contract required? | A completed comparison can report that neither option improved latency. |
| What does the evidence support? | A measured regression counts against an option. A missing measurement leaves the question open. |
| What will the project adopt? | Two options may qualify even when the project can use only one. |

Continue only when an affordable next step could change a decision, prioritizing checks that could falsify or overturn the current conclusion. Name the gap, the evidence that would change the decision, and the prior result it builds on. Otherwise stop and report the findings, unresolved gaps (including what new evidence is needed when existing evidence cannot distinguish competing explanations), and reason for stopping. When downstream or combined checks could bias an upstream judgment, record the independent conclusion (input versions, criteria, result, and limitations) in the existing artifact first; save later corrections as separate revisions noting their impact rather than overwriting the original judgment. Preserve negative results; when the agreed deliverable is an assessment, zero selections can be a successful outcome. Never lower the bar to fill a quota.

## Connect to Vill-V

- Give independently executable work a node and order stages by actual input dependencies: fixed-input preparation or baseline work may run in parallel, while work consuming new upstream conclusions waits until those independent conclusions are recorded (registration/claim timestamps do not establish execution order). Record key upstream files/versions in `contract.inputs` and deliverables in `report.outputs`, preserving reported originals per [execution.md §2](../villv/references/execution.md#2-core-task-model--worker-loop). Inspect the matching report and files before adopting them. A `done` dependency can unblock a [pipeline](../villv/references/topologies.md#pipeline) even if the finding is negative. Create decision-dependent work after evaluation.
- A valid negative finding can be `done`. Use `retry` only for a failed execution of the same task when another attempt is justified and affordable. A revised hypothesis or a check prompted by new evidence is new work. Keep the earlier result and link it. Count costs from actual usage, never from `attempt`.
- On recovery, reconcile the reported attempt and its artifacts with the project's record before repeating work or applying a result again. Use the [parent lifecycle](../villv/references/execution.md#dedicated-container-vs-inline-coordinator-lifecycle) to close the node or return to the enclosing workflow.

## Adapt to the project

Choose or override the round structure, roles, evidence rules, visibility and stopping policy in the domain skill. Use the project's own records and budget within the user's authorization and CLI limits. There is no required research schema or second ledger.

Follow single-owner claim rules in [dispatch brief forwarding](../villv/references/execution.md#dispatch-brief-forwarding) and [the host boundary](../villv/adapters.md#2-statehost-boundary--continuation-modes) (direct worker loop vs. script-held claims where evaluators return only artifacts).

Idea selection can end with a shortlist, an explanation of why no eligible material entered review, or an explanation after completed blind review that zero candidates qualified. Experiments and writing are separate assignments with their own acceptance criteria. Pass the approved evidence onward only when that work is requested.
