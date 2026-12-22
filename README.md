# Vill-V

Vill-V helps agents split work, track dependencies, and resume interrupted tasks. The `villv` skill guides the host, and the `vlv` CLI stores task state.

Source repository: `https://github.com/Junxiao-Zhao/Vill-V` (Rust crate at repo root, skill family at `skills/`).

## Installation

Current paired release: **`0.1.0-beta.4`** (`vlv` binary + `skills/` family).

> **Before upgrading or overwriting an existing install:** keep a copy of the previous launcher/binary pair and leave existing runs in their original `--state <dir>`. `0.1.0-beta.2` and `0.1.0-beta.3` runs (schema v3) continue in place under the `0.1.0-beta.4` pair; `0.1.0-beta.1` runs (schema v2) still require their preserved Beta.1 pair. See [CLI reference §1](skills/villv/references/cli-reference.md#1-version-launcher--environment-variables) for compatibility and legacy continuation.

**Dependencies**: Git, Rust/Cargo, and POSIX `sh` (`bin/vlv`) or Windows PowerShell 7.3+ `pwsh` (`bin/vlv.ps1`). Optional: `bash` and `jq` (Quick Start); Python 3 stdlib (only for `skills/reflexivity/scripts/compare.py`).

Build from source and verify the pairing:

```bash
git clone https://github.com/Junxiao-Zhao/Vill-V.git
cd Vill-V
cargo build --release --locked
export VLV_BIN="$PWD/target/release/vlv"
export VLV="$PWD/skills/villv/bin/vlv"
"$VLV" --version
"$VLV" show --help
"$VLV" trace --help
```

Confirm `--version` prints `0.1.0-beta.4`, `show --help` lists `--brief`, and `trace --help` lists `--run` and `--html`. After exporting `VLV_BIN` and `VLV` above, you can switch to any directory and run Quick Start verbatim.

To install the skill family, copy or symlink `skills/villv/` and the 7 sibling skill directories (`parallel-work`, `pipeline`, `review-loop`, `best-of-n`, `hypothesis-testing`, `research-loop`, and explicit-request-only `reflexivity` with `allow_implicit_invocation: false`) side-by-side into your agent's skills root so all relative `../villv/...` and `../<member>/SKILL.md` links resolve cleanly. The 6 standalone pattern skills depend on the sibling `villv/` directory (launcher `bin/vlv`, `references/execution.md`, `adapters.md`, and `references/cli-reference.md`); `reflexivity` uses `bin/vlv`, `references/execution.md`, and `references/cli-reference.md`. Build or install the matching `vlv` binary separately and place it on `PATH` or point `VLV_BIN` to it. (For lookup order, environment variables, SQLite details, and schema rules, see [CLI reference §1](skills/villv/references/cli-reference.md#1-version-launcher--environment-variables).)

> **Optional host startup guidance:** If you want deterministic per-session entry checks (keeping simple tasks inline, deferring to matching domain skills, or selecting a Vill-V family skill), add a lightweight note to your own host startup instructions. Vill-V does not modify host configs or hooks and does not guarantee every host auto-loads skills from descriptions alone.

## Quick Start

**Prerequisites**: `bash`, `jq`, and `VLV_BIN`/`VLV` exported in [Installation](#installation). This single-shell POSIX example runs a flat direct-claim loop in an isolated temp directory using real command receipts; on multi-agent hosts, forward `$BRIEF` verbatim instead of claiming inline (for re-dispatch or script-held claims, see [execution.md](skills/villv/references/execution.md#dispatch-brief-forwarding) and [adapters.md](skills/villv/adapters.md#2-statehost-boundary--continuation-modes)).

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

## Skill Family

Check first whether zero selections can satisfy delivery: use [research-loop](skills/research-loop/SKILL.md) when a negative result is valid and evidence steers the next step or stop.

| Skill | Choose When |
| :--- | :--- |
| [villv](skills/villv/SKILL.md) | Sole family entry point and `vlv spawn` worker brief target; routes fresh starts and hosts shared execution protocol & launcher |
| [parallel-work](skills/parallel-work/SKILL.md) | Disjoint slices running in parallel and synthesized into one output by a single owner |
| [pipeline](skills/pipeline/SKILL.md) | Ordered stages linked by real input, dependency, or acceptance gates (`--after`) |
| [review-loop](skills/review-loop/SKILL.md) | One object undergoing independent review, revision, and bounded re-verification with a decision ledger |
| [best-of-n](skills/best-of-n/SKILL.md) | Independent candidates scored against one rubric to pick a winner |
| [hypothesis-testing](skills/hypothesis-testing/SKILL.md) | Competing hypotheses sharing findings and dynamic dead-end pruning when delivery requires validated solution(s) |
| [research-loop](skills/research-loop/SKILL.md) | Evidence steers the next round or stopping point (zero selections allowed) |
| [reflexivity](skills/reflexivity/SKILL.md) | Explicit request only: review user-selected Vill-V run records, falsify assumptions, and distill or revise domain skills |

## Harness Support

Supports **T3 Code**, **Claude Code**, **Codex CLI**, and **Antigravity**.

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

`--html` writes a new self-contained offline HTML file (no Python or network required), emits a JSON export receipt on stdout, and never overwrites existing files. Both JSON and HTML exports include full task text, notes, asks, and local paths — handle exported files with the same permissions as the raw state DB.

The standalone `tools/vlv-trace-html.py` script has been retired; see [Migrating from tools/vlv-trace-html.py](skills/villv/references/cli-reference.md#migrating-from-toolsvlv-trace-htmlpy) for before/after commands and flag changes.

## Documentation

- [skills/villv/SKILL.md](skills/villv/SKILL.md) — Sole family entry point, entry routing, and skill selection index.
- [skills/villv/references/execution.md](skills/villv/references/execution.md) — Shared `vlv` execution protocol: launcher, entry/claim/recovery, worker loop, and parent scheduling loop.
- [skills/villv/adapters.md](skills/villv/adapters.md) — Harness mappings, topology contract, and Flows A–D.
- [skills/villv/references/cli-reference.md](skills/villv/references/cli-reference.md) — [Versions & launcher (§1)](skills/villv/references/cli-reference.md#1-version-launcher--environment-variables), [commands & output shapes (§2)](skills/villv/references/cli-reference.md#2-all-15-commands--flags), [budgets & predicates (§4)](skills/villv/references/cli-reference.md#4-budgets--scheduling-predicates), and [envelopes, warnings & errors (§5)](skills/villv/references/cli-reference.md#5-json-envelopes-warnings-error-codes--exit-codes).
