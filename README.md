# Vill-V

**Vill-V** (skill/crate **`villv`**, CLI binary **`vlv`**) is a harness-agnostic **hierarchical multi-agent orchestration meta-skill** paired with a **single-binary Rust state CLI** backed by SQLite WAL.

It separates **durable orchestration state** (node tree, contracts, budgets, `--after` DAGs, `all`/`pick:k` gathering, shared notes, resource leases, and human-in-the-loop asks/decisions) from **agent execution**, enabling clean recovery across crashes, context compaction, and heterogeneous agent harnesses.

## Repository & Skill Layout

```text
.
├── Cargo.toml / src/              # Rust crate (`villv`, binary `vlv`, SQLite WAL)
├── README.md
└── skills/
    └── villv/                     # `npx skills` installable skill package
        ├── SKILL.md               # Domain-agnostic orchestration kernel
        ├── adapters.md            # Harness mappings, degradation & timeout guidance
        ├── bin/
        │   ├── vlv                # POSIX launcher (`sh`, executable)
        │   └── vlv.ps1            # Windows PowerShell launcher (PS 5.1+ / 7+)
        └── patterns/              # Composable orchestration templates (7 patterns)
            ├── fan-out.md
            ├── pipeline.md
            ├── review-loop.md
            ├── best-of-n.md
            ├── explore.md
            ├── mr-delivery.md
            └── quant-strategy.md
```

## Architecture Highlights

- **Domain-agnostic kernel (`SKILL.md`)**: Defines `thread` vs. `worker` node kinds, 9-field contracts, 3 tool-enforced budgets (`max_depth`, `max_children`, `max_rounds.<loop>`), unbroken `--after` recovery (`blocked` same-ID `resume` & `failed` `retry`), and direct human escalation.
- **Composable templates (`patterns/*.md`)**: Express topologies, role routing hints (`run.roles`), review/exploration loops, and domain rules without modifying `vlv` itself.
- **Single-binary state store (`vlv`)**: Uses bundled SQLite in WAL mode with short `BEGIN IMMEDIATE` write transactions + `busy_timeout`, single-JSON-object stdout (`vlv_schema`, `warnings`, `next_actions`), and fixed exit codes (`0` success/wait timeout, `2` usage, `3` rule rejection, `4` not found, `5` conflict). Designed for single-host multi-process orchestration.

## Installation

### 1. Install the `villv` Skill

```bash
npx skills add <owner>/villv
```

All commands in [skills/villv/SKILL.md](skills/villv/SKILL.md) and `patterns/*.md` invoke `<SKILL_DIR>/bin/vlv` (POSIX) or `<SKILL_DIR>/bin/vlv.ps1` (Windows) with `--state <dir>`, so workflows run reliably from any working directory even when `vlv` is not on `PATH`.

### 2. Build or Point to the `vlv` Binary (`>=0.1.0, <0.2.0`)

> **Note:** Precompiled GitHub Releases binaries are **not published yet**, and the launcher scripts deliberately do **not** hardcode an unconfirmed default GitHub repository. Build `vlv` locally from source until official releases are published.

```bash
# Option A: build release binary and point VLV_BIN at it
cargo build --release
export VLV_BIN=/path/to/villv/target/release/vlv

# Option B: install onto PATH (~/.cargo/bin)
cargo install --path .
```

### Launcher Lookup Order & Environment Variables

`bin/vlv` and `bin/vlv.ps1` validate semver `>=0.1.0, <0.2.0` (rejecting `0.1.0-*` pre-releases) across all steps, suppress `--version` output so stdout stays clean JSON, and preserve `vlv` exit codes and arguments verbatim:

1. **`VLV_BIN`**: Explicit binary path override. Must exist, be executable, not resolve to the launcher itself, and pass `--version` (`>=0.1.0, <0.2.0`); fails fast to stderr otherwise.
2. **`PATH` scan**: First executable `vlv` on `PATH` (skipping the launcher itself) matching `>=0.1.0, <0.2.0`.
3. **Local cache**: `${XDG_CACHE_HOME:-$HOME/.cache}/villv/bin/v0.1.0/<target>/vlv` on POSIX, or `%LOCALAPPDATA%\villv\bin\v0.1.0\<target>\vlv.exe` on Windows.
4. **Explicit release download (pinned `0.1.0`)**: Triggered **only** when `VLV_RELEASE_BASE_URL` (takes precedence) or `VLV_REPO` (`owner/repo`) is set. Downloads `vlv-v0.1.0-<target>[.exe]` and `.sha256`, verifies SHA-256 atomically, validates `--version`, and caches it. Supported targets: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-pc-windows-msvc`.
5. **Fallback error**: Prints `cargo install` / `cargo build --release` + `VLV_BIN` (or `VLV_RELEASE_BASE_URL` / `VLV_REPO`) instructions to stderr and exits non-zero.

Additional runtime env vars: `VLV_STATE` (fallback when `--state` is omitted; briefs always pass `--state` explicitly) and `VLV_ACTOR` (fallback for `--as <self_node_id>`).

Example explicit release/mirror configuration (once release artifacts are hosted):
```bash
# Option 1: explicit base URL (takes precedence over VLV_REPO)
export VLV_RELEASE_BASE_URL="https://example.internal/villv/releases/v0.1.0"

# Option 2: GitHub owner/repo shorthand (expands to .../releases/download/v0.1.0)
export VLV_REPO="<owner>/villv"
```

## Quick Start

```bash
# 1. Initialize a run outside any temporary worktree
<SKILL_DIR>/bin/vlv --state /path/to/state init --goal "Deliver feature X" --roles roles.json

# 2. Spawn a child worker using <root_node_id> (e.g., n1) from init's data.root_node_id
<SKILL_DIR>/bin/vlv --state /path/to/state spawn <root_node_id> --kind worker --contract child.json

# 3. Inside the dispatched child, always resume first (never call init)
<SKILL_DIR>/bin/vlv --state /path/to/state resume <node_id> --model <model_id>

# 4. Inspect ready / blocked nodes or export human-readable state
<SKILL_DIR>/bin/vlv --state /path/to/state next --explain
<SKILL_DIR>/bin/vlv --state /path/to/state export --human
```

## Pattern Library

| Pattern | Type | Summary |
| :--- | :--- | :--- |
| [fan-out.md](skills/villv/patterns/fan-out.md) | Generic | Parallel decomposition (`gather: all`) with sibling path-overlap warnings and convergence |
| [pipeline.md](skills/villv/patterns/pipeline.md) | Generic | Multi-stage `--after` DAGs, artifact handoff, `retry` recovery, nested patterns |
| [review-loop.md](skills/villv/patterns/review-loop.md) | Generic | Bounded `max_rounds.<loop>` review cycles with heterogeneous `differ_from` reviewers |
| [best-of-n.md](skills/villv/patterns/best-of-n.md) | Generic | Parallel `N` candidates + independent judge (`differ_from`) + `gather: pick:1` |
| [explore.md](skills/villv/patterns/explore.md) | Generic | `gather: pick:k` search, `vlv note` sharing, `cancel` pruning, negative-result `failed` guard |
| [mr-delivery.md](skills/villv/patterns/mr-delivery.md) | Domain | Multi-MR delivery: Human Gates, parallel MR threads, plan/code review loops, serial Merge Queue |
| [quant-strategy.md](skills/villv/patterns/quant-strategy.md) | Domain | Data prep, hypothesis gen, `pick:m` backtest exploration w/ resource leases, OOS audit |

## Harness Support

`villv` supports **T3 Code**, **Claude Code**, **Codex CLI**, and **Antigravity**, degrading gracefully when persistent top-level threads, worker nesting, or background shell notifications are unavailable (via `vlv next` relay dispatch, logical `vlv resume`, and foreground `vlv wait`). See [skills/villv/adapters.md](skills/villv/adapters.md) for exact tool mappings, degradation rules, and timeout/verification status.
