# Vill-V

Vill-V is a family of skills for coordinating AI agents across threads and sessions. Describe the outcome you want and how to judge it. Your agent can divide the work, decide which steps can run together, and verify the results.

Your host runs the agents. The `vlv` CLI records assignments, dependencies, decisions, and reports in a local SQLite database. After an interruption or context reset, an agent can check what finished, what needs your input, and where to continue.

[Installation](#installation) · [Skill family](#skill-family) · [CLI quick start](#cli-quick-start) · [Trace viewer](#trace-viewer)

## Quick Start

After [installation](#installation), give your agent a task in plain language. If your host needs an explicit skill name, ask it to use `villv`. For a simple task, the agent can answer directly without starting a run.

### Audit eight modules and deliver one report

> Audit these eight modules independently. Group duplicate findings by root cause.
> Have a fresh reviewer challenge the evidence before you send me the final report.

With the [`parallel-work`](skills/villv/references/topologies.md#parallel-work) topology mode, one lead assigns non-overlapping groups of modules, checks coverage, and merges duplicate findings. The lead can then use [review-loop](skills/review-loop/SKILL.md) in the same run to check the report, resolve objections, and verify revisions.

### Investigate an idea that might fail

> Can we cut CI time by 20% with dependency caching? Try at most three experiments
> against the same baseline. If nothing works, tell me what you ruled out.

With `research-loop`, each result informs the next experiment. The agent can stop early if another test would not change the decision. A report showing why no option met the target is a valid outcome.

### Keep several goals moving

> Finish the catalog in batches and audit each area independently. Prepare fixes as you find problems.
> I will approve each production change. Keep cataloging while I review.

With [stewardship](skills/stewardship/SKILL.md), the coordinator checks all outstanding goals whenever work returns. If a batch needs a tool fix, it records who will resume that batch and what evidence will unblock it. A callback about the tool is a reason to revisit the catalog.

### Turn repeated work into a skill

> Use `$reflexivity` to review the three [traces](#trace-viewer) I've attached from our last CI investigations.
> Which checks actually needed to wait? Draft a skill for the next investigation.

Suppose data preparation started after the build in all three runs. Did it have to? If the task records show that preparation used only a fixed dataset, the next team can prepare data while the build runs. Only the benchmark needs both outputs.

`reflexivity` runs on explicit request and uses only the material you select. It can draft a new skill, suggest a small change to an existing one, or explain why the evidence warrants no change. You decide what to adopt.

## Skill Family

[villv](skills/villv/SKILL.md) helps an agent choose or combine the four companion skills and the four [topology modes](skills/villv/references/topologies.md). You can also invoke a skill directly. If a domain skill already covers the task, it takes priority and can reuse these skills.

```mermaid
flowchart TB
    entry["villv"] -->|Coordinate work| work["stewardship<br/>topologies: parallel-work, pipeline"]
    entry -->|Evaluate results| assess["review-loop<br/>topologies: best-of-n"]
    entry -->|Investigate| explore["research-loop<br/>topologies: hypothesis-testing"]
    work --> state[("vlv · Shared run state")]
    assess --> state
    explore --> state
    state -.->|Selected traces, on request| retro["reflexivity"]
    retro -.->|If the evidence supports a change| draft["New or revised domain skill"]
```

| Skill | Use it when |
| :--- | :--- |
| [villv](skills/villv/SKILL.md) | You need help choosing a workflow, or a dispatched worker needs to claim its assignment. |
| [review-loop](skills/review-loop/SKILL.md) | One draft or change needs independent review and a limited number of revisions. |
| [research-loop](skills/research-loop/SKILL.md) | Evidence guides the next round and a negative result is a valid outcome. |
| [stewardship](skills/stewardship/SKILL.md) | Ongoing goals need coordination as findings, approvals or available resources change the plan. |
| [reflexivity](skills/reflexivity/SKILL.md) | You explicitly ask to extract or revise a workflow from selected runs. |

The four topology modes live in [skills/villv/references/topologies.md](skills/villv/references/topologies.md) (not separate skill directories):

| Topology mode | Use it when |
| :--- | :--- |
| [parallel-work](skills/villv/references/topologies.md#parallel-work) | Independent tasks contribute to one deliverable that a single owner integrates. |
| [pipeline](skills/villv/references/topologies.md#pipeline) | A step needs a specific input or approval from an earlier step. |
| [best-of-n](skills/villv/references/topologies.md#best-of-n) | You need one winner from independent candidates judged by the same criteria. |
| [hypothesis-testing](skills/villv/references/topologies.md#hypothesis-testing) | You need a verified solution and investigators can share clues to rule out competing explanations. |

### How the team works

- **Delegate one level at a time.** Each lead assigns work only to direct reports, specifying the goal, inputs, boundaries, and acceptance criteria. A lead who takes on a subtask decides how to divide it further.
- **Keep one shared run.** Agents combine skills in the same state directory. A worker claims its assigned task, and the parent checks the report against the agreed criteria. The [execution protocol](skills/villv/references/execution.md) explains how to recover that context.
- **Test a rule before reusing it.** Let the team choose a structure for the first task. Across similar runs, look for evidence that a particular role or handoff changed the outcome. Check the proposed rule against counterexamples and try it on a case held out of the review. One-time permissions stay with the original run.

## Installation

Current paired release: **`0.1.0-beta.7`** (`vlv` binary + `skills/` family, SQLite `user_version = 5`).

> **Before upgrading or overwriting an existing install,** keep a copy of the previous launcher/binary pair and leave existing runs in their original `--state <dir>`. Start v5 in a fresh state directory using the orthogonal routing policy with `quota_groups`, `models`, `roles` and `slots`. This applies when moving from v4 or from an unpublished v5 build. See the [resource policy example](skills/villv/references/cli-reference.md#resource-pool-commands-vlv-resource). Beta.7 reads v3 and v4 runs without migrating them. For writes, use the paired Beta.4 binaries for v3 and Beta.5 or Beta.6 binaries for v4. `0.1.0-beta.1` runs (schema v2) still require their preserved Beta.1 pair. See [CLI reference §1](skills/villv/references/cli-reference.md#1-version-launcher--environment-variables) for compatibility and legacy continuation.

Download the standalone CLI from [Releases](https://github.com/Junxiao-Zhao/Vill-V/releases). Choose Linux, macOS or Windows and `amd64` (x86-64) or `arm64` (AArch64). Rename it to `vlv` (`vlv.exe` on Windows). On Linux and macOS run `chmod +x vlv`. For agent integration, get the matching `skills/` directory separately from the same tag.

Building from source requires Git and Rust/Cargo. The launcher uses POSIX `sh` (`bin/vlv`) or Windows PowerShell 7.3+ `pwsh` (`bin/vlv.ps1`). The [CLI quick start](#cli-quick-start) uses Bash and `jq`. The [trace comparison](skills/reflexivity/scripts/compare.py) and [Directly-Follows Graph](skills/reflexivity/scripts/dfg.py) scripts and the integration suite that exercises them require Python 3 and its standard library.

Build the CLI from the [source repository](https://github.com/Junxiao-Zhao/Vill-V) and check that the launcher finds it.

```bash
git clone https://github.com/Junxiao-Zhao/Vill-V.git
cd Vill-V
cargo build --release --locked
export VLV_BIN="$PWD/target/release/vlv"
export VLV="$PWD/skills/villv/bin/vlv"
"$VLV" --version
"$VLV" show --help
"$VLV" trace --help
"$VLV" resource --help
"$VLV" resource acquire --help
```

Confirm `--version` prints `0.1.0-beta.7`, `show --help` lists `--brief`, `trace --help` lists `--run` and `--html`, `resource acquire --help` lists `--wait`, and `resource --help` lists `set`, `status`, `acquire`, `release`, `cooldown`, and `recover`. After exporting `VLV_BIN` and `VLV` above, you can run the [CLI quick start](#cli-quick-start) from any directory in the same shell.

Run the local checks with the Rust `rustfmt` and `clippy` components and Python 3 on `PATH`.

```bash
cargo fmt --all -- --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked
```

To make the family available to your agent, complete both steps.

1. Copy or symlink all five directories inside [`skills/`](skills/) side by side into your host's skills directory. The family shares the launcher, execution protocol, governance, and topology modes in `villv/`. Keep the directory names intact so relative links resolve.
2. Make the matching `vlv` binary available on the host's `PATH` or set `VLV_BIN` in the host's environment. See [CLI reference §1](skills/villv/references/cli-reference.md#1-version-launcher--environment-variables) for lookup order and compatibility.

Skill discovery varies by host. To check for a suitable workflow at the start of every session, you can add that instruction to your host's startup guidance. Vill-V leaves host settings and hooks untouched. `reflexivity` requires an explicit request (`allow_implicit_invocation: false`).

## CLI Quick Start

To see what agents do behind the scenes, run this example in Bash with `jq` and the variables exported during [installation](#installation). One shell plays both parent and worker in a temporary state directory.

When a separate worker will claim the task, forward `$BRIEF` verbatim after step 3. Let that worker perform steps 4 and 5, then continue at step 6 when it reports back. See [dispatch brief forwarding](skills/villv/references/execution.md#dispatch-brief-forwarding) and [continuation modes](skills/villv/adapters.md#2-statehost-boundary--continuation-modes) for re-dispatch and script-held claims.

```bash
set -euo pipefail
STATE="$(mktemp -d)/state"

# 1. Initialize run (flat depth 1; see adapters.md for nesting)
INIT="$("$VLV" --state "$STATE" init --goal "Smoke test" --max-depth 1)"
ROOT_ID="$(jq -er '.data.node_id' <<<"$INIT")"
RUN_ID="$(jq -er '.data.run_id' <<<"$INIT")"

# 2. Spawn child and capture its dynamic receipt
SPAWN="$("$VLV" --state "$STATE" spawn "$ROOT_ID" \
  --goal "Compute 2 + 3" --scope "read-only" --acceptance "summary is 2 + 3 = 5" \
  --key "slice-1" --as "$ROOT_ID")"
CHILD_ID="$(jq -er '.data.node_id' <<<"$SPAWN")"
EXPECTED_ATTEMPT="$(jq -er '.data.attempt' <<<"$SPAWN")"
BRIEF="$(jq -er '.data.brief' <<<"$SPAWN")"

# 3. Verify readiness via next (also confirm contract/contract_version, ownership, and no live host unit)
"$VLV" --state "$STATE" next "$ROOT_ID" | jq -e --arg id "$CHILD_ID" \
  '.data.parent_open_asks == 0 and any(.data.ready_to_start[]; .node_id == $id)' >/dev/null

# 4. Child claims once via CAS resume (never call init from a child)
RESUME="$("$VLV" --state "$STATE" resume "$CHILD_ID" --attempt "$EXPECTED_ATTEMPT" --as "$CHILD_ID")"
ATTEMPT="$(jq -er '.data.attempt' <<<"$RESUME")"
CONTRACT_VERSION="$(jq -er '.data.contract_version' <<<"$RESUME")"

# 5. Child reports done with attempt and contract_version from resume
"$VLV" --state "$STATE" report "$CHILD_ID" \
  --status done --summary "2 + 3 = 5" \
  --attempt "$ATTEMPT" --contract-version "$CONTRACT_VERSION" \
  --as "$CHILD_ID" | jq -e '.ok and .data.status == "done"' >/dev/null

# 6. Parent checks last_report against acceptance, then verifies can_report_done
"$VLV" --state "$STATE" show "$CHILD_ID" \
  | jq -e '.data.status == "done" and .data.last_report_attempt == .data.attempt and .data.last_report.summary == "2 + 3 = 5"' >/dev/null
"$VLV" --state "$STATE" next "$ROOT_ID" | jq -e '.data.can_report_done == true' >/dev/null

# 7. Parent closes root and queries terminal run state (--all includes done runs)
"$VLV" --state "$STATE" report "$ROOT_ID" \
  --status done --summary "Verified child summary" --as "$ROOT_ID" \
  | jq -e '.ok and .data.status == "done"' >/dev/null
"$VLV" --state "$STATE" tree --run "$RUN_ID" --all | jq '{runs: .data.runs, status_counts: .data.status_counts}'
```

## Harness Support

Vill-V is decoupled from any specific agent harness: `vlv` stores zero host handles, so it works with **any** harness that can run shell commands and dispatch or resume agent sessions. Ready-made capability mappings are included for **T3 Code**, **Claude Code**, **Codex CLI**, and **Antigravity**.

- Use `init --max-depth 1` when `root` dispatches and accepts workers directly.
- When stage leads dispatch workers and accept their results, prefer nested dispatch if [both nesting preconditions](skills/villv/adapters.md#1-topology-contract) hold. Use `init --max-depth <n>` with `n > 1` to cover the deepest planned node. Check concurrency limits for the dispatch method you will use.

See [adapters.md](skills/villv/adapters.md) for harness mappings, topology rules, continuation modes, and recovery flows (Flows A–D).

## Trace Viewer

Discover runs in a state directory (including completed ones) with:

```bash
"$VLV" --state "$STATE" tree --all
```

Export a read-only JSON trace snapshot or a self-contained offline HTML report:

```bash
"$VLV" --state "$STATE" trace --run "$RUN_ID"
"$VLV" --state "$STATE" trace --run "$RUN_ID" --html "$STATE/trace.html"
```

For a `$reflexivity` review, save the first command's JSON output and select the snapshots you want to compare. The `--html` command writes a new offline report and prints an export receipt. It requires no Python or network access and never overwrites an existing file.

Both JSON and HTML exports include full task text, notes, asks, and local paths. Protect them with the same permissions as the original state database.

Built-in `vlv trace --run <run_id> [--html <file>]` replaces the retired standalone Python script; see [CLI reference §2](skills/villv/references/cli-reference.md#2-commands--non-obvious-semantics).

## Documentation

- [skills/villv/SKILL.md](skills/villv/SKILL.md) — Sole family entry point, entry routing, and skill selection index.
- [skills/villv/references/execution.md](skills/villv/references/execution.md) — Shared `vlv` execution protocol: launcher, entry/claim/recovery, worker loop, and parent scheduling loop.
- [skills/villv/references/governance.md](skills/villv/references/governance.md) — Shared governance: mandate, alignment checklist, ownership, in-run hardening, `breaker:` → audit → `ruling:` protocol, and human escalation.
- [skills/villv/references/topologies.md](skills/villv/references/topologies.md) — Topology modes (`parallel-work`, `pipeline`, `best-of-n`, `hypothesis-testing`).
- [skills/villv/adapters.md](skills/villv/adapters.md) — Harness mappings, topology contract, and Flows A–D.
- [skills/villv/references/cli-reference.md](skills/villv/references/cli-reference.md) — [Versions & launcher (§1)](skills/villv/references/cli-reference.md#1-version-launcher--environment-variables), [commands & semantics (§2)](skills/villv/references/cli-reference.md#2-commands--non-obvious-semantics), [resource pools (`vlv resource`)](skills/villv/references/cli-reference.md#resource-pool-commands-vlv-resource), [budgets & predicates (§4)](skills/villv/references/cli-reference.md#4-budgets--scheduling-predicates), and [envelopes, warnings & errors (§5)](skills/villv/references/cli-reference.md#5-json-envelopes-warnings-error-codes--exit-codes).

## Development

Enable automatic formatting once per clone with `git config --local core.hooksPath .githooks` (Bash and `rustfmt` required). The hook formats staged Rust content and leaves working files untouched, so `git diff` may show formatting differences after a commit. Run `cargo fmt --all` before staging to keep both copies in sync. Path-limited commits such as `git commit -- src/lib.rs` stop if a selected file still needs formatting.

GitHub Actions runs `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` on pushes and pull requests.

Pushing a tag matching the CLI version (for example, `v0.1.0-beta.7`) also builds and checks all six binaries before publishing a [GitHub Release](https://github.com/Junxiao-Zhao/Vill-V/releases). Tags with a prerelease suffix create prereleases.

## License

Licensed under the **MIT + NO CLAUDE License (MITNC-1.0)** (`LicenseRef-MITNC-1.0`). See [`LICENSE`](LICENSE) for full terms.
