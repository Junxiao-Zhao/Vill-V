# Vill-V

**Vill-V** (`0.1.0-beta.2`, skill/crate **`villv`**, CLI binary **`vlv`**) is a harness-agnostic **hierarchical multi-agent orchestration meta-skill** paired with a **single-binary Rust state CLI** backed by SQLite WAL (`user_version = 3`).

As a **Pure Task State Machine**, `vlv` separates **durable task state** (5 pure task states, minimal 5-field contracts, budgets, `--after` DAGs, shared notes, `asks`, `--attempt` CAS fences, and `--contract-version` fences) from **host agent execution** (liveness, handles, termination, concurrency, persistent artifact storage, and model routing), enabling clean recovery across crashes, context compaction, and heterogeneous agent harnesses.

## Repository & Skill Layout

```text
.
├── Cargo.toml / src/              # Rust crate (`villv`, binary `vlv`, SQLite WAL, `user_version = 3`)
├── README.md
└── skills/
    └── villv/                     # `npx skills` installable skill package
        ├── SKILL.md               # Pure task state machine kernel (default worker entry)
        ├── adapters.md            # Harness mappings, recovery cases, Flows A–D
        ├── references/
        │   └── cli-reference.md   # Full 15-command output shapes, axioms & error details
        ├── bin/
        │   ├── vlv                # POSIX launcher (`sh`, executable)
        │   └── vlv.ps1            # Windows PowerShell launcher (PowerShell 7.3+ / pwsh)
        └── patterns/              # Composable orchestration patterns
            ├── fan-out.md
            ├── pipeline.md
            ├── review-loop.md
            ├── best-of-n.md
            ├── explore.md
            └── research-loop.md
```

## Architecture Highlights

- **Pure Task State Machine (`SKILL.md` & `references/cli-reference.md`)**:
  - **5 pure task states**: `pending`, `active`, `done`, `failed`, and `cancelled` (`vlv` does not store execution liveness or host handles).
  - **14 orthogonal commands (15 JSON `command` shapes)**: `init`, `spawn`, `resume`, `show` (default, `--full`, & opt-in `--brief`), `tree`, `next`, `report`, `fail`, `retry`, `cancel`, `amend`, `ask`, `answer`, and `note add|list`.
  - **Unified primary keys & flat payloads**: Canonical output keys are `node_id`, `run_id`, `ask_id`, `note_id`, and `event_seq` (`init`/`spawn`/`resume`/`show` return flat `data` with no `node` wrapper or legacy aliases). Default `show` and `resume` return `Child` summaries and `NoteIndex` without `content` (even when `omitted_notes == 0`; fetch required bodies via `note list`), while `show --full` expands child reports, note bodies, `recent_events`, and `subtree_asks_summary`.
  - **Minimal 5-field `Contract`**: `goal`, `scope` (plain string), `acceptance`, `budget` (`max_depth`, `max_children`, `max_retries`), and `inputs`.
  - **CAS & write fences**: Every write except `init` requires `--as <actor>` (same run). Non-`root` `resume` requires CAS `--attempt <expected>` (`attempt += 1` on match); other non-`root` writes require `actor.status == active` and `--attempt <n>`; non-`root` `report done` also requires `--contract-version <v>`. `fail --target-attempt <n>` fences the target against stale callbacks, while `--attempt <n>` on `cancel`, `retry`, and `amend` validates the actor only.
  - **`own_open_asks` gate & `root`-only human interaction**: Blocking `ask` keeps the asking node `active`, surfaces in `vlv tree` `open_asks`, restricts non-`root` writes while open, and is answered exclusively by `root` (`answer ... --as <root_id>`). Once all open asks and blockers on the node clear (`own_blockers_empty`), `vlv next` sets `just_unblocked` until `resume` advances `attempt`.
  - **`vlv next` scheduling truth**: Returns `parent_attempt`, `parent_contract_version`, and `parent_latest_external_note_id` for single-query callback change awareness alongside `can_report_done: bool` and 4 orthogonal buckets (`ready_to_start`, `active`, `needs_action` [`failed` + `broken_dep`], `waiting_deps`), with `explain.blockers[]` added only when `--explain` is passed.
- **Composable patterns and artifacts**. Choose a [pattern](#pattern-library) for the current stage. Write long reports once to persistent paths in `report.outputs`. Parents inspect the referenced artifacts against the project's acceptance criteria before adopting a result.
- **Single-Binary State Store (`vlv`)**: Uses bundled SQLite in WAL mode (`synchronous = NORMAL`: survives process crashes, though it does not guarantee the very last committed transaction on sudden OS/machine power loss) with 6 core business tables (`runs`, `nodes`, `node_deps`, `asks`, `notes`, `events`, plus `id_counters`) at `user_version = 3` (reads existing v3 databases in place; rejects incompatible schema versions such as v2 with `UNSUPPORTED_SCHEMA_VERSION`, with no in-place migration). Every command execution outputs a single valid JSON object on stdout (`"vlv_schema": "vlv/v0.1.0-beta.1"`, `ok`, `command`, with `data` and `warnings` on success or `error` on failure; compact single-line when piped or non-TTY, pretty-printed on interactive TTYs; default `show` and `show --full` stay compatible with the frozen `v0.1.0-beta.1` schema, while opt-in `show --brief` adds `data.brief` and is verified separately), Agent-First 3-part diagnostic errors (`code`, actionable `message`, structured `details`), and fixed exit codes. Explicit informational help and version queries (`--help`, `-h`, `help`, `--version`, `-V`) return plain text; outside those queries, the only two non-JSON outcomes are bare `vlv` on an interactive TTY (prints help, exit `2`) and launcher binary resolution failure before invoking `vlv` (writes diagnostics to stderr, exit `1`):
  - `0` — Success
  - `1` — Launcher binary resolution failure (writes diagnostics to stderr before `vlv` runs)
  - `2` — Usage error (`USAGE_ERROR`, including missing mandatory `--attempt` or `--contract-version`)
  - `3` — Rule or storage rejection (`NOT_READY`, `INVALID_STATUS`, `ACTIVE_DESCENDANTS`, `ACTIVE_RUN_EXISTS`, `BUDGET_EXCEEDED`, `GUARDRAIL_VIOLATION`, `DEPENDENCY_CYCLE`, `AMBIGUOUS_ACTIVE_RUN`, `UNSUPPORTED_SCHEMA_VERSION`, `DATABASE_ERROR`, `IO_ERROR`)
  - `4` — Not found (`NOT_FOUND`, with `details.path` or entity-specific `run_id` / `node_id` / `ask_id` / `note_id`)
  - `5` — Conflict (`CONFLICT`: `details.expected_attempt` lease change, stale `fail` `details.expected_target_attempt`, `details.expected_contract_version` mismatch, non-`open` `ask`, superseded `note`, `--key` collision, or transient SQLite busy/locked in `details.sqlite_error`)

## Installation

### 1. Install the `villv` Skill

```bash
npx skills add <owner>/villv
```

All commands in [skills/villv/SKILL.md](skills/villv/SKILL.md) and `patterns/*.md` invoke `<SKILL_DIR>/bin/vlv` (POSIX) or `<SKILL_DIR>/bin/vlv.ps1` (Windows, requiring PowerShell 7.3+ `pwsh`) with `--state <dir>`, so workflows run reliably from any working directory even when `vlv` is not on `PATH`.

### 2. Build or Point to the `vlv` Binary (`0.1.0-beta.2`)

Build `vlv` locally from source:

```bash
# Build release binary and point VLV_BIN at it
cargo build --release
export VLV_BIN=/path/to/villv/target/release/vlv

# Or install onto PATH (~/.cargo/bin)
cargo install --path . --force
```

### Verify the Binary & Launcher

Confirm that the launcher resolves your built `vlv` binary (`vlv 0.1.0-beta.2`) and initializes a clean state directory:

```bash
<SKILL_DIR>/bin/vlv --version
<SKILL_DIR>/bin/vlv --state /tmp/vlv-smoke init --goal "smoke check"
```

If the launcher resolves a different `vlv` binary on `PATH` or via `VLV_BIN`, pin `VLV_BIN` directly to your local build:

```bash
export VLV_BIN=/path/to/villv/target/release/vlv
```

Because opt-in `show <id> --brief` keeps CLI version `0.1.0-beta.2`, run `<SKILL_DIR>/bin/vlv show --help` to confirm `--brief` is supported on an existing install (or pin `VLV_BIN` to the updated build); older `0.1.0-beta.2` builds continue using saved `spawn` receipts.

### Launcher Lookup Order & Environment Variables

`bin/vlv` and `bin/vlv.ps1` (PowerShell 7.3+ `pwsh` on Windows) accept **exact version `0.1.0-beta.2`** (preserving valid SemVer build metadata and `--version` prefix while rejecting `0.1.0`, `0.1.0-beta.1`, and all other versions), suppress `--version` noise so stdout stays clean JSON, export `VLV_LAUNCHER` (canonical absolute path to the launcher), forward `vlv` JSON output cleanly, and preserve exit codes verbatim:

1. **`VLV_BIN`**: Explicit binary path override. Must exist, be a regular executable file, not resolve to the launcher itself, and pass `--version` matching exact `0.1.0-beta.2`; otherwise fails fast to stderr with specific diagnostics and exits `1`.
2. **`PATH` scan**: First executable `vlv` (`vlv.exe` on Windows) on `PATH` (skipping the launcher itself and any version mismatches such as `0.1.0` or `0.1.0-beta.1`) matching exact `0.1.0-beta.2`.
3. **Local Cargo build outputs & Cargo bin**: `<repo_root>/target/release/vlv`, `<repo_root>/target/debug/vlv`, and `${CARGO_HOME:-$HOME/.cargo}/bin/vlv` (with `.exe` on Windows).
4. **Fallback error**: Prints `cargo install --path .`, `cargo build --release`, and `VLV_BIN` instructions to stderr and exits `1`.

Runtime environment variables:
- `VLV_STATE`: Fallback state directory when `--state` is omitted (dispatch briefs always pass `--state <dir>` explicitly).
- `VLV_BIN`: Explicit binary path override for `vlv`.
- `VLV_NOTIFY`: Global default notification command executed on `vlv ask` (overridden per run by `init --notify <cmd>`). Read in the asking worker's environment — pass `init --notify <cmd>` when a host strips custom env vars from child workers.
- `VLV_LAUNCHER`: Exported automatically by the launcher to the child `vlv` process.

> **Note:** Write commands require explicit `--as <actor>` (except `init`); there is no actor environment-variable fallback and no network binary downloader.

### Version Pairing & Continuing Existing `0.1.0-beta.1` (v2) Runs

`0.1.0-beta.1` (`user_version = 2`) and `0.1.0-beta.2` (`user_version = 3`) are strictly isolated in both directions: each version's launcher (`bin/vlv` / `bin/vlv.ps1`) accepts only its own exact `vlv` binary version, and each `vlv` binary rejects the other's database schema with `UNSUPPORTED_SCHEMA_VERSION` (exit `3`). There is no automatic version switching or in-place v2-to-v3 migration.

- **New `0.1.0-beta.2` runs**: Use the `0.1.0-beta.2` launcher and `0.1.0-beta.2` binary with a fresh `--state <dir>` (initializes `user_version = 3`).
- **Continuing active `0.1.0-beta.1` (v2) runs**: Keep each existing run in its original `--state <dir>` and invoke the preserved `0.1.0-beta.1` launcher paired with a preserved `0.1.0-beta.1` binary (kept in a separate build/skill path if `PATH` or `~/.cargo/bin/vlv` is upgraded to `0.1.0-beta.2`):

```bash
# POSIX: pair the Beta.1 launcher and Beta.1 binary against the existing v2 state directory
VLV_BIN=/path/to/beta1/vlv /path/to/beta1/skills/villv/bin/vlv --state /path/to/v2-state tree
```

```powershell
# Windows (pwsh 7.3+): pair the Beta.1 launcher and Beta.1 binary against the existing v2 state directory
$env:VLV_BIN = 'C:\path\to\beta1\vlv.exe'
& 'C:\path\to\beta1\skills\villv\bin\vlv.ps1' --state C:\path\to\v2-state tree
```

If an external caller or script resolves the launcher via `VLV_LAUNCHER`, set `VLV_LAUNCHER` to the Beta.1 launcher path alongside `VLV_BIN` for that v2 run.

## Quick Start

> The inline `resume`/`report` flow below illustrates **direct worker claim ownership** on initial dispatch (the dispatched worker receives `spawn`'s `data.brief` and runs `resume`/`report` itself). For re-dispatch or **script-held claims**—where a domain script owns `resume`, output verification, and `report`—see [skills/villv/SKILL.md](skills/villv/SKILL.md#dispatch-brief-forwarding) and [skills/villv/adapters.md](skills/villv/adapters.md#2-statehost-boundary--continuation-modes).

```bash
# 1. Initialize a run outside any temporary worktree (default --max-depth 1 for flat hosts; see adapters.md for depth>=2)
<SKILL_DIR>/bin/vlv --state /path/to/state init \
  --goal "Deliver feature X" --max-depth 1 --workspace /path/to/workspace

# 2. Spawn a child worker under <root_node_id> (contract file or inline --goal/--scope/--acceptance)
<SKILL_DIR>/bin/vlv --state /path/to/state spawn n1 \
  --contract child.json --key "task-1" --as n1

# 3. Inside the dispatched child (e.g. n2), always claim via CAS resume first (never call init)
<SKILL_DIR>/bin/vlv --state /path/to/state resume n2 --attempt 0 --as n2

# 4. Inspect scheduling buckets, node details (default or --full), or open_asks across active runs
<SKILL_DIR>/bin/vlv --state /path/to/state next --explain
<SKILL_DIR>/bin/vlv --state /path/to/state show n2
<SKILL_DIR>/bin/vlv --state /path/to/state show n1 --full
<SKILL_DIR>/bin/vlv --state /path/to/state tree

# 5. Report completion from n2 with mandatory --attempt and --contract-version
<SKILL_DIR>/bin/vlv --state /path/to/state report n2 \
  --status done --summary "Implemented and verified slice 1" \
  --output "src/slice_1.rs" --attempt 1 --contract-version 1 --as n2
```

## Pattern Library

Before choosing a pattern, check whether zero selections can satisfy the contract. Use [research-loop](skills/villv/patterns/research-loop.md) when zero selections can complete delivery and the evidence determines what to investigate next or when to stop.

| Pattern | Type | Summary |
| :--- | :--- | :--- |
| [fan-out.md](skills/villv/patterns/fan-out.md) | Generic | Parallel disjoint plain-text `scope` slices, `subtree`/`run` notes, `next` 4-bucket convergence (`can_report_done: true`) |
| [pipeline.md](skills/villv/patterns/pipeline.md) | Generic | Repeatable `--after` DAGs, `next --explain`, dynamic `amend`, unbroken `fail`/`retry` & `ask`/`answer`/`resume` recovery |
| [review-loop.md](skills/villv/patterns/review-loop.md) | Generic | Fresh reviewer loop, single `review-ledger` note, persistent single-body review artifact, refusal right, breakers & domain overrides |
| [best-of-n.md](skills/villv/patterns/best-of-n.md) | Generic | Parallel `N` candidates + independent judge (`--after` `done` candidates), `cancel` cleanup (`pending`/`active`/`failed`), zero-qualifying path |
| [explore.md](skills/villv/patterns/explore.md) | Generic | Parallel hypotheses with shared findings that steer peers or prune dead ends, `can_report_done`, negative-result `failed` guard |
| [research-loop.md](skills/villv/patterns/research-loop.md) | Generic | Use evidence to choose the next question or stop. An assessment can succeed with no selections. |

Domain skills can combine patterns and keep their own scripts, evidence records and decision rules.

## Harness Support

`villv` supports **T3 Code**, **Claude Code**, **Codex CLI**, and **Antigravity** with a clean state-vs-host boundary: `vlv` owns SQLite WAL task state and `--attempt` CAS fences, while the host harness owns worker execution liveness, handles, process termination, concurrency, proactive notifications, and external file isolation.

- **`depth=1` flat planner (default)**: Use `init --max-depth 1` where `root` is the sole `spawn` caller; planning workers return decompositions via `report done`, and `root` inspects `show` and spawns execution nodes with `--after`.
- **`depth>=2` nesting**: Enable nested containers only when the host harness both allows waiting containers to yield execution capacity to descendants and surfaces deep `open_asks` / cross-branch completions to notify ancestor schedulers for `vlv next`.

See [skills/villv/adapters.md](skills/villv/adapters.md) for exact tool mappings, topology preconditions, proactive notification rules, and recovery flows.
