---
name: villv
description: Entry point for the Vill-V multi-agent orchestration family and dispatched vlv worker briefs (Load skill villv.). Combine parallel-work, pipeline, review-loop, best-of-n, hypothesis-testing, research-loop and stewardship for durable state, dependencies, independent checks or ongoing coordination. Reflexivity is for explicit run-record review. Skip init for simple single-agent tasks.
---

# Vill-V — Multi-Agent Orchestration Family

`villv` is the family entry point; `vlv` owns durable task state and agents drive the host.

## 1. Entry Routing (Dispatched Nodes vs. Fresh Root Start)

- **Already-dispatched node (first check)**: If dispatched via a `vlv spawn` brief (`Load skill villv.` with node ID and `--attempt`), continuing an `active` node in place, a script-held claim, or compaction recovery (`[villv recovery]`): **do NOT call `vlv init` or re-route into pattern selection.** Go to [`references/execution.md` §§1–2](references/execution.md#1-launcher--entry-routing); routine leaves stop after §2, parents also read [§3](references/execution.md#3-parent--root-scheduling-loop) and [`adapters.md`](adapters.md).

- **Fresh `root` start**:
  1. **Simple work stays in place**: One agent finishes directly without durable tracking or multi-round gates -> **zero `vlv init`**.
  2. **Domain skills take priority**: Follow their entry/precedence rules; for multi-batch or workflow goals use [stewardship](../stewardship/SKILL.md) while each domain keeps its gates.
  3. **Select or combine family skills**: Pick a sibling below, or combine several in **one** shared `vlv` run/`--state` without re-selecting via `villv`.
  4. **Agree on the [mandate](references/execution.md#mandate-and-decisions)** before delegating; assign only direct reports. Role overlap or replacement follows its ownership rules.

## 2. Skill Family Routing

Check whether zero selections satisfy delivery: [`research-loop`](../research-loop/SKILL.md) when a justified negative result is valid and evidence steers the next step or stop, vs. [`best-of-n`](../best-of-n/SKILL.md)/[`hypothesis-testing`](../hypothesis-testing/SKILL.md) when delivery needs a winning/validated solution.

| Skill | Choose When | Not For |
| :--- | :--- | :--- |
| [`parallel-work`](../parallel-work/SKILL.md) | Independent disjoint slices synthesized by one owner | Ordered `--after` handoffs or competing candidates |
| [`pipeline`](../pipeline/SKILL.md) | Ordered handoffs linked by input, dependency or acceptance gates (`--after`) | Independent slices with no stage dependencies |
| [`review-loop`](../review-loop/SKILL.md) | One object under independent review, revision and bounded re-verification | Open-ended exploration or independent option scoring |
| [`best-of-n`](../best-of-n/SKILL.md) | Independent candidates scored on one rubric to pick a winner (zero-qualifying fails) | Shared dead-end boards or valid negative exits |
| [`hypothesis-testing`](../hypothesis-testing/SKILL.md) | Competing hypotheses sharing findings and pruning dead ends when delivery needs validated solution(s) | Independent scoring or valid zero-selection exits |
| [`research-loop`](../research-loop/SKILL.md) | Evidence steers the next round or stop; a justified zero-selection/negative result satisfies `done` | Work requiring a winning candidate to succeed |
| [`stewardship`](../stewardship/SKILL.md) | Goals outlast batches; coordinator revisits priorities, permissions and paused work | One fixed split, known sequence or single research question |
| [`reflexivity`](../reflexivity/SKILL.md) | Explicit request only: review selected Vill-V run records, falsify assumptions, distill or revise domain skills | Live orchestration, unrequested history scans or implicit invocation |

## 3. Shared Protocol & Reference Routing (Load on Demand)

Execution §§1–2 and own-ledger [review-loop](../review-loop/SKILL.md) updates need no CLI reference.

| Role / Trigger | Load |
| :--- | :--- |
| Routine leaf worker | [`references/execution.md` §§1–2](references/execution.md#1-launcher--entry-routing) (stop at §2) |
| `root` / parent (topology, host map, callbacks, crash, prune) | [`references/execution.md` §§1–3](references/execution.md#1-launcher--entry-routing) and [`adapters.md`](adapters.md) |
| Version/schema matrix, CLI commands, `show --full`/`--brief`, `trace`, `resource`, notes, axioms, errors | [`references/cli-reference.md`](references/cli-reference.md) |
