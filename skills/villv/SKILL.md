---
name: villv
description: Entry point for the Vill-V multi-agent orchestration family and already-dispatched vlv worker briefs (Load skill villv.). Choose or combine parallel-work, pipeline, review-loop, best-of-n, hypothesis-testing, research-loop and stewardship for durable task state, staged dependencies, independent checks or ongoing coordination across goals. Reflexivity is for explicit requests to review selected runs. Skip initialization for simple tasks one agent can complete directly.
---

# Vill-V — Multi-Agent Orchestration Family

`villv` is the sole family entry point; `vlv` owns durable task state and agents drive the host harness.

## 1. Entry Routing (Dispatched Nodes vs. Fresh Root Start)

- **Already-dispatched node (first check — takes strict priority)**: If dispatched via a `vlv spawn` brief (`Load skill villv.` with node ID and `--attempt`), continuing an `active` node in place, executing a script-held claim, or recovering from compaction (`[villv recovery]`): **do NOT call `vlv init` and do NOT re-route into pattern selection.** Go directly to [`references/execution.md` §§1–2](references/execution.md#1-launcher--entry-routing) (routine leaves stop after §2; parent containers also read [§3](references/execution.md#3-parent--root-scheduling-loop) and [`adapters.md`](adapters.md)).

- **Fresh top-level (`root`) conversation start**:
  1. **Simple work stays in place**: If one agent can finish directly without durable tracking, parallel splits, or multi-round gates, work normally with **zero `vlv init`**.
  2. **Domain skills take priority**: Follow the matching domain skill's entry and precedence rules. For ongoing goals that span batches or workflows, use [stewardship](../stewardship/SKILL.md) to coordinate them while each domain retains its own gates.
  3. **Select or combine family skills**: Pick the matching sibling skill below (or combine multiple skills inside **one** shared `vlv` run/`--state` without bouncing back to `villv` to re-select).
  4. **Direct-report appointment boundary**: When delegating hierarchically, specify goal, resources/inputs, scope boundaries, and acceptance criteria, and appoint only your own direct reports — never pre-assign lower-layer roles beneath a direct lead.

## 2. Skill Family Routing

Check first whether zero selections can satisfy delivery: use [`research-loop`](../research-loop/SKILL.md) when a justified negative result is valid and evidence steers the next step or stop, vs. [`best-of-n`](../best-of-n/SKILL.md) or [`hypothesis-testing`](../hypothesis-testing/SKILL.md) when delivery requires a winning/validated solution.

| Skill | Choose When | Not For |
| :--- | :--- | :--- |
| [`parallel-work`](../parallel-work/SKILL.md) | Multiple disjoint slices worked independently and synthesized into one output by a single owner | Ordered `--after` handoffs or competing candidates |
| [`pipeline`](../pipeline/SKILL.md) | Ordered multi-stage handoffs linked by real input, dependency, or acceptance gates (`--after`) | Independent slices with no stage dependencies |
| [`review-loop`](../review-loop/SKILL.md) | One object undergoing independent review, revision, and bounded re-verification with a decision ledger | Open-ended exploration or independent option scoring |
| [`best-of-n`](../best-of-n/SKILL.md) | Independent candidates scored against one rubric to pick a winner (zero-qualifying fails) | Shared dead-end boards or valid negative exits |
| [`hypothesis-testing`](../hypothesis-testing/SKILL.md) | Competing hypotheses sharing findings and dynamic dead-end pruning when delivery requires validated solution(s) | Independent scoring or valid zero-selection exits |
| [`research-loop`](../research-loop/SKILL.md) | Evidence steers the next round or stopping point; a justified zero-selection/negative result satisfies `done` | Work requiring a winning candidate to succeed |
| [`stewardship`](../stewardship/SKILL.md) | Goals outlast individual batches and the coordinator must revisit priorities, permissions and paused work | One fixed split, a known sequence, or a single research question |
| [`reflexivity`](../reflexivity/SKILL.md) | Explicit request only: review user-selected Vill-V run records, falsify assumptions, and distill or revise domain skills | Live task orchestration, unrequested history scanning, or implicit invocation |

## 3. Shared Protocol & Reference Routing (Load on Demand)

Routine leaf ops (`resume`, `report`, `ask`, `note add`, `note list` for required topics or `omitted_notes > 0`, `amend` `CONFLICT` on `report done`) and own-ledger `--supersedes` in [`review-loop`](../review-loop/SKILL.md) do NOT need [`references/cli-reference.md`](references/cli-reference.md).

| Role / Trigger | Load |
| :--- | :--- |
| Routine leaf worker | [`references/execution.md` §§1–2](references/execution.md#1-launcher--entry-routing) (stop after §2) |
| `root` / parent (topology, host map, notify, handoff, crash, prune) | [`references/execution.md` §§1–3](references/execution.md#1-launcher--entry-routing) and [`adapters.md`](adapters.md) |
| Version/schema matrix, 16 commands, `show --full`/`--brief`, `trace`, `resource`, note-hint edges, flags, axioms, errors | [`references/cli-reference.md`](references/cli-reference.md) |
