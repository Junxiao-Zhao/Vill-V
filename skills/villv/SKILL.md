---
name: villv
description: Entry point for the Vill-V multi-agent orchestration family and dispatched vlv worker briefs (Load skill villv.). Combine the four topology modes in references/topologies.md with review-loop, research-loop, and stewardship for durable state, dependencies, independent checks, or ongoing coordination. Reflexivity is for explicit user-selected run-record review. Skip init for simple single-agent tasks.
---

# Vill-V — Multi-Agent Orchestration Family

`villv` is the family entry point; `vlv` owns durable task state and agents drive the host.

## Four-Step Self-Routing

1. **Dispatched node, continuation, or recovery (first check)**: If dispatched via a `vlv spawn` brief (`Load skill villv.` with node ID and `--attempt`), continuing an `active` node in place, running under a script-held claim, or performing compaction recovery (`[villv recovery]`): **do NOT call `vlv init` or re-route into pattern selection.** Go to [`references/execution.md` §§1–2](references/execution.md#1-launcher--entry-routing); routine leaves stop after §2, parents also read [§3](references/execution.md#3-parent--root-scheduling-loop) and [`adapters.md`](adapters.md).
2. **External/domain skill priority, human-led scoping & simple work**: If a local, domain, or external skill already covers the task, load it first and defer to its triggers, gates, records, and acceptance; Vill-V supplies only orchestration, review, governance, or recovery where needed (see [External-Skill Handoff](references/execution.md#5-universal-external-skill-handoff)). If the user is in a human-led design or scoping interview, stay in that interview and do **not** call `vlv init`, spawn, or force a topology until decisions settle. For simple work one agent can finish directly without durable tracking or multi-round gates, work in place with **zero `vlv init`**.
3. **Mandate alignment & mode selection**: If permissions or goals are ambiguous or need alignment, apply the [5-item Mandate Alignment checklist](references/governance.md#mandate-alignment) and stop for confirmation where required. Otherwise pick or combine the outcome shape from [`references/topologies.md`](references/topologies.md) (four modes, not separate directories) and/or companion skills below in **one** shared `vlv` run/`--state` without re-selecting through `villv`. Check whether zero selections satisfy delivery (`research-loop` when a justified negative result is valid, vs. `best-of-n`/`hypothesis-testing` when delivery needs validated winner(s)). A finding alone does not authorize a fix; external-skill rules keep precedence.
4. **Delayed `vlv init` & phase-gated loading**: Call `vlv init` only **after** Step 2 handoff/settled decisions, Step 3 mandate alignment, simple-work bypass, and mode selection; size `--max-depth` for the deepest planned chain (`root` at 0) and set WIP/budget limits. Load references strictly by phase from the table below; never preload all references.

## Family Skills & Topology Modes

Topology modes live in [`references/topologies.md`](references/topologies.md): [`parallel-work`](references/topologies.md#parallel-work) (disjoint slices synthesized by one owner), [`pipeline`](references/topologies.md#pipeline) (ordered `--after` handoffs/gates), [`best-of-n`](references/topologies.md#best-of-n) (independent candidates scored to pick a winner; zero-qualifying fails), and [`hypothesis-testing`](references/topologies.md#hypothesis-testing) (shared dead-end search for up to `k` validated winners; zero-qualifying fails).

| Skill | Choose When | Not For |
| :--- | :--- | :--- |
| [`review-loop`](../review-loop/SKILL.md) | One target under independent review, revision, and bounded re-verification | Open-ended exploration or independent option scoring |
| [`research-loop`](../research-loop/SKILL.md) | Evidence steers the next round or stop; a justified zero-selection/negative result satisfies `done` | Work requiring a winning candidate to succeed |
| [`stewardship`](../stewardship/SKILL.md) | Goals outlast batches; coordinator revisits priorities, permissions, and paused work | One fixed split, known sequence, or single research question |
| [`reflexivity`](../reflexivity/SKILL.md) | Explicit request only: review user-selected Vill-V run records, falsify assumptions, distill or revise domain skills | Live orchestration, unrequested history scans, or implicit invocation |

## Phase-Gated Reference Loading (Load on Demand)

| Phase / Role | Load Only |
| :--- | :--- |
| Route, simple work, external-skill or human-led interview | `SKILL.md` only |
| Fresh `root` pre-init, mandate alignment, ownership/takeover, hardening approval, human gates | [`references/governance.md`](references/governance.md) (+ [`adapters.md` §1](adapters.md#1-topology-contract) only if host depth/nesting is unknown) |
| Topology selection, dispatch, parent scheduling | [`references/topologies.md`](references/topologies.md), [`references/execution.md` §§1–3](references/execution.md#1-launcher--entry-routing), [`adapters.md`](adapters.md) |
| Routine leaf execution | [`references/execution.md` §§1–2](references/execution.md#1-launcher--entry-routing) (stop at §2) |
| Review loop, sealing, review adjudication | [`../review-loop/SKILL.md`](../review-loop/SKILL.md), [`references/governance.md`](references/governance.md#breakers-audit-and-rulings) as needed |
| Evidence-steered investigation | [`../research-loop/SKILL.md`](../research-loop/SKILL.md) (+ governance/topologies as needed) |
| Rolling multi-goal coordination | [`../stewardship/SKILL.md`](../stewardship/SKILL.md) (+ governance/topologies) |
| Explicit retrospective on user-selected records | [`../reflexivity/SKILL.md`](../reflexivity/SKILL.md) |
| Version/schema matrix, CLI flags/schemas, `show --full`/`--brief`, `trace`, `resource`, notes, axioms, errors | [`references/cli-reference.md`](references/cli-reference.md) on demand |
